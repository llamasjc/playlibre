use bevy::asset::RenderAssetUsages;
use bevy::ecs::entity::EntityHashMap;
use bevy::mesh::{Indices, MeshTag, PrimitiveTopology};
use bevy::prelude::*;
use bevy::tasks::{AsyncComputeTaskPool, Task, block_on, poll_once};
use playlibre_avatar::{
    ARM_SIZE, ARM_TOP, EYE_AT, EYE_SIZE, HEAD_AT, HEAD_SIZE, HIP, LEG_SIZE, SHOULDER, TORSO_AT,
};
use playlibre_instance::{
    ClassKind, InstanceId, InstanceTree, Material, NormalId, PartShape, Property, PropertyValue,
};
use playlibre_script::names::character as names;

use crate::clothes::{Layer, Limb};
use crate::part_changes::{FILE, LOOK, MATERIAL, PartChanges, SHAPE, SURFACE};
use crate::view::{
    EngineState, MaterialTextures, PartAppearance, PartEntities, PartGeometry, PartMeshFile, PartMeshTexture,
    PartMeshes, SharedMaterials,
};

type FastMap<K, V> = bevy::platform::collections::HashMap<K, V>;
type FastSet<K> = bevy::platform::collections::HashSet<K>;

const SCAN_EVERY: u32 = 10;
const CHECK_EVERY: u32 = 30;
const NEAR: f32 = 110.0;
const FAR: f32 = 90.0;

#[derive(Component)]
pub(crate) struct Dressed;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Role {
    Head,
    Torso,
    LeftArm,
    RightArm,
    LeftLeg,
    RightLeg,
}

impl Role {
    const ALL: [Role; 6] =
        [Role::Head, Role::Torso, Role::LeftArm, Role::RightArm, Role::LeftLeg, Role::RightLeg];

    fn rest(self) -> (Vec3, Vec3) {
        let v = |p: playlibre_instance::Vec3| Vec3::new(p.x, p.y, p.z);
        let arm = v(SHOULDER) - Vec3::new(0.0, ARM_SIZE.y * 0.5 - ARM_TOP, 0.0);
        let leg = v(HIP) - Vec3::new(0.0, LEG_SIZE.y * 0.5, 0.0);
        let flip = |p: Vec3| Vec3::new(-p.x, p.y, p.z);
        match self {
            Role::Head => (v(HEAD_AT), v(HEAD_SIZE)),
            Role::Torso => (v(TORSO_AT), v(playlibre_avatar::TORSO_SIZE)),
            Role::LeftArm => (flip(arm), v(ARM_SIZE)),
            Role::RightArm => (arm, v(ARM_SIZE)),
            Role::LeftLeg => (flip(leg), v(LEG_SIZE)),
            Role::RightLeg => (leg, v(LEG_SIZE)),
        }
    }

    fn limb(self) -> Option<(Limb, Layer)> {
        match self {
            Role::Head => None,
            Role::Torso => Some((Limb::Torso, Layer::Shirt)),
            Role::LeftArm => Some((Limb::LeftArm, Layer::Shirt)),
            Role::RightArm => Some((Limb::RightArm, Layer::Shirt)),
            Role::LeftLeg => Some((Limb::LeftLeg, Layer::Pants)),
            Role::RightLeg => Some((Limb::RightLeg, Layer::Pants)),
        }
    }

    fn covered(self, layers: &[(Layer, String, [u8; 3])]) -> bool {
        layers.iter().any(|(layer, ..)| match (layer, self) {
            (_, Role::Head) => false,
            (_, Role::Torso) => true,
            (Layer::Shirt, Role::LeftArm | Role::RightArm) => true,
            (Layer::Pants, Role::LeftLeg | Role::RightLeg) => true,
            _ => false,
        })
    }

    fn bevel(self) -> f32 {
        if self == Role::Head { 0.14 } else { 0.09 }
    }
}

type Outfit = Vec<(Layer, String, [u8; 3])>;

enum Dress {
    Ready(Handle<StandardMaterial>),
    Making(Task<Option<(Vec<u8>, u32, u32)>>),
    Failed(u64),
}

struct Body {
    head: InstanceId,
    limbs: [InstanceId; 5],
    eyes: [InstanceId; 2],
    hats: Vec<InstanceId>,
    clothes: Vec<InstanceId>,
    plan: Option<Plan>,
    due: u32,
    far: bool,
}

type Shown = (Entity, [Handle<Mesh>; 2], Handle<StandardMaterial>, MeshTag);

#[derive(Clone)]
struct Plan {
    shown: Vec<Shown>,
    hidden: Vec<Entity>,
    clothed: bool,
}

#[derive(Resource, Default)]
pub(crate) struct Bodies {
    frame: u32,
    structure: Option<u64>,
    scanned: u32,
    bodies: FastMap<InstanceId, Body>,
    owner: EntityHashMap<InstanceId>,
    meshes: FastMap<(Vec<i32>, bool), Handle<Mesh>>,
    outfits: FastMap<Outfit, Dress>,
    pub(crate) clothed: FastSet<InstanceId>,
    pub(crate) generation: u32,
}

type Member<'a> = (
    &'a Transform,
    &'a PartAppearance,
    &'a PartGeometry,
    &'a PartMeshFile,
    &'a PartMeshTexture,
    Has<crate::surfaces::SurfaceShown>,
    &'a mut Mesh3d,
    &'a mut MeshMaterial3d<StandardMaterial>,
    Option<&'a mut MeshTag>,
    &'a mut Visibility,
    Has<Dressed>,
);

fn plain(look: &PartAppearance) -> bool {
    crate::tint::tinted(look) && matches!(look.material, Material::Plastic | Material::SmoothPlastic)
}

fn q(x: f32) -> i32 {
    (x * 1000.0).round() as i32
}

fn linear(c: Color) -> [f32; 3] {
    let c = c.to_linear();
    [c.red, c.green, c.blue]
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn dress_bodies(
    engine: NonSend<EngineState>,
    entities: Res<PartEntities>,
    mut bodies: ResMut<Bodies>,
    mut changes: ResMut<PartChanges>,
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut images: ResMut<Assets<Image>>,
    textures: Option<Res<MaterialTextures>>,
    mut shared: ResMut<SharedMaterials>,
    part_meshes: Option<Res<PartMeshes>>,
    mut clusters: ResMut<crate::clusters::Clusters>,
    mut parts: Query<Member, crate::clusters::Parts>,
    cameras: Query<(&GlobalTransform, &Camera, &Projection), Without<crate::view::PartLink>>,
) {
    let _timed = crate::view::TimedSync::dressing();
    let (Some(textures), Some(part_meshes)) = (textures, part_meshes) else { return };
    let state = &mut *bodies;
    state.frame = state.frame.wrapping_add(1);
    let frame = state.frame;
    let tree = engine.tree.borrow();
    let mut gone: Vec<Plan> = Vec::new();

    let structure = tree.workspace_structure();
    if state.structure != Some(structure) && frame.wrapping_sub(state.scanned) >= SCAN_EVERY {
        state.structure = Some(structure);
        state.scanned = frame;
        let found = scan(&tree);
        let old: Vec<InstanceId> = state.bodies.keys().copied().collect();
        for model in old {
            let same = found.get(&model).is_some_and(|b| {
                let now = &state.bodies[&model];
                b.head == now.head
                    && b.limbs == now.limbs
                    && b.eyes == now.eyes
                    && b.hats == now.hats
                    && b.clothes == now.clothes
            });
            if !same && let Some(body) = state.bodies.remove(&model) {
                gone.extend(body.plan);
            }
        }
        for (model, mut body) in found {
            if !state.bodies.contains_key(&model) {
                body.due = frame;
                state.bodies.insert(model, body);
            }
        }
    }

    for entity in changes.of(LOOK | SHAPE | FILE | SURFACE | MATERIAL) {
        if let Some(model) = state.owner.get(&entity)
            && let Some(body) = state.bodies.get_mut(model)
        {
            body.due = frame;
        }
    }

    let arrivals = crate::pictures::arrivals();
    for (outfit, dress) in state.outfits.iter_mut() {
        match dress {
            Dress::Making(task) if task.is_finished() => {
                *dress = match block_on(poll_once(task)).flatten().and_then(|(pixels, w, h)| {
                    crate::pictures::view_from_pixels(
                        pixels,
                        w,
                        h,
                        crate::pictures::sharp_sampler(false),
                        false,
                    )
                }) {
                    Some(image) => {
                        let image = images.add(image);
                        Dress::Ready(materials.add(StandardMaterial {
                            base_color_texture: Some(image),
                            perceptual_roughness: 0.85,
                            ..default()
                        }))
                    }
                    None => Dress::Failed(arrivals),
                };
                for body in state.bodies.values_mut() {
                    if !body.clothes.is_empty() {
                        body.due = frame;
                    }
                }
            }
            Dress::Failed(at) if *at != arrivals => {
                *dress = Dress::Making(make_outfit(outfit.clone()));
            }
            _ => {}
        }
    }

    let models: Vec<InstanceId> = state.bodies.keys().copied().collect();
    for model in models {
        let due = {
            let body = &state.bodies[&model];
            body.due == frame || frame.wrapping_sub(body.due) >= CHECK_EVERY
        };
        if !due {
            continue;
        }
        let plan = {
            let body = &state.bodies[&model];
            plan(
                &tree,
                body,
                &entities,
                &parts,
                &mut state.meshes,
                &mut state.outfits,
                &mut meshes,
                &mut materials,
                &textures,
                &mut shared,
            )
        };
        let body = state.bodies.get_mut(&model).expect("listed");
        body.due = frame;
        let before: Vec<Entity> = body.plan.iter().flat_map(members).collect();
        let after: Vec<Entity> = plan.iter().flat_map(members).collect();
        for e in &after {
            if !before.contains(e) {
                commands.entity(*e).try_insert(Dressed);
                clusters.keep_apart(*e);
            }
            state.owner.insert(*e, model);
        }
        let now = plan.as_ref().is_some_and(|p| p.clothed);
        if now != state.clothed.contains(&model) {
            if now {
                state.clothed.insert(model);
            } else {
                state.clothed.remove(&model);
            }
            state.generation = state.generation.wrapping_add(1);
        }
        let dropped: Vec<Entity> = before.into_iter().filter(|e| !after.contains(e)).collect();
        if !dropped.is_empty() {
            gone.push(Plan { shown: Vec::new(), hidden: dropped, clothed: false });
        }
        body.plan = plan;
    }
    let held: FastSet<InstanceId> = state.bodies.keys().copied().collect();
    let before = state.clothed.len();
    state.clothed.retain(|m| held.contains(m));
    if state.clothed.len() != before {
        state.generation = state.generation.wrapping_add(1);
    }

    for plan in gone {
        for e in members(&plan) {
            if state.owner.get(&e).is_some_and(|m| {
                state.bodies.get(m).and_then(|b| b.plan.as_ref()).is_some_and(|p| members(p).any(|x| x == e))
            }) {
                continue;
            }
            state.owner.remove(&e);
            let Ok((_, look, shape, .., mut mesh, _, _, mut visibility, dressed)) = parts.get_mut(e) else {
                continue;
            };
            if !dressed {
                continue;
            }
            let wanted = part_meshes.get(shape.0);
            if mesh.0 != wanted {
                mesh.0 = wanted;
            }
            visibility.set_if_neq(crate::view::visibility_for(look));
            commands.entity(e).try_remove::<Dressed>();
            changes.note(e, LOOK | SHAPE);
        }
    }

    let eyes: Vec<(Vec3, f32)> = cameras
        .iter()
        .filter(|(_, camera, _)| camera.is_active)
        .filter_map(|(at, camera, projection)| {
            let Projection::Perspective(p) = projection else { return None };
            let high = camera.physical_viewport_size()?.y as f32;
            Some((at.translation(), high / (2.0 * (p.fov * 0.5).tan())))
        })
        .collect();
    for body in state.bodies.values_mut() {
        let Some(plan) = &body.plan else { continue };
        if let Some((e, ..)) = plan.shown.first()
            && let Ok((at, ..)) = parts.get(*e)
        {
            let tall = eyes
                .iter()
                .map(|(eye, scale)| {
                    5.0 * at.scale.y / HEAD_SIZE.y * scale / eye.distance(at.translation).max(0.1)
                })
                .fold(0.0, f32::max);
            body.far = if body.far { tall < NEAR } else { tall < FAR };
        }
        let lod = usize::from(body.far);
        for (e, mesh, material, tag) in &plan.shown {
            let Ok((.., mut m, mut mat, now, _, _)) = parts.get_mut(*e) else { continue };
            if m.0 != mesh[lod] {
                m.0 = mesh[lod].clone();
            }
            if mat.0 != *material {
                mat.0 = material.clone();
            }
            match now {
                Some(mut now) if now.value != tag.value => *now = tag.clone(),
                Some(_) => {}
                None => {
                    commands.entity(*e).try_insert(tag.clone());
                }
            }
        }
        for e in &plan.hidden {
            if let Ok((.., mut visibility, _)) = parts.get_mut(*e) {
                visibility.set_if_neq(Visibility::Hidden);
            }
        }
    }

    if frame.is_multiple_of(300) {
        state.meshes.retain(|_, h| crate::view::in_use(h));
        state.outfits.retain(|_, d| !matches!(d, Dress::Ready(h) if !crate::view::in_use(h)));
    }
}

fn members(plan: &Plan) -> impl Iterator<Item = Entity> + '_ {
    plan.shown.iter().map(|s| s.0).chain(plan.hidden.iter().copied())
}

fn scan(tree: &InstanceTree) -> FastMap<InstanceId, Body> {
    let mut found = FastMap::default();
    for humanoid in tree.descendants_of_class(tree.workspace(), ClassKind::Humanoid) {
        let Some(model) = tree.parent(humanoid).ok().flatten() else { continue };
        if found.contains_key(&model) {
            continue;
        }
        let Some((head, l)) = crate::character::find_rig(tree, model) else { continue };
        let physical = |id: InstanceId| tree.class(id).is_ok_and(|c| c.is_physical());
        let mut hats = Vec::new();
        let mut clothes = Vec::new();
        for &child in tree.children(model).unwrap_or(&[]) {
            if Layer::of(tree, child).is_some() {
                clothes.push(child);
            }
            if tree.class(child) != Ok(ClassKind::Accessory) {
                continue;
            }
            for &part in tree.children(child).unwrap_or(&[]) {
                if physical(part)
                    && matches!(
                        tree.get_attribute(part, names::HEAD_OFFSET),
                        Ok(Some(PropertyValue::Vec3(_)))
                    )
                {
                    hats.push(part);
                }
            }
        }
        let limbs = [l.torso, l.left_arm, l.right_arm, l.left_leg, l.right_leg];
        if !std::iter::once(head).chain(limbs).chain([l.left_eye, l.right_eye]).all(physical) {
            continue;
        }
        found.insert(
            model,
            Body {
                head,
                limbs,
                eyes: [l.left_eye, l.right_eye],
                hats,
                clothes,
                plan: None,
                due: 0,
                far: false,
            },
        );
    }
    found
}

#[allow(clippy::too_many_arguments)]
fn plan(
    tree: &InstanceTree,
    body: &Body,
    entities: &PartEntities,
    parts: &Query<Member, crate::clusters::Parts>,
    cache: &mut FastMap<(Vec<i32>, bool), Handle<Mesh>>,
    outfits: &mut FastMap<Outfit, Dress>,
    meshes: &mut Assets<Mesh>,
    materials: &mut Assets<StandardMaterial>,
    textures: &MaterialTextures,
    shared: &mut SharedMaterials,
) -> Option<Plan> {
    let entity = |id: InstanceId| entities.0.get(&id).copied();
    let simple = |id: InstanceId, block: bool| -> Option<(Entity, PartAppearance, PartShape)> {
        let e = entity(id)?;
        let (_, look, shape, file, texture, surfaced, ..) = parts.get(e).ok()?;
        let ok = plain(look)
            && file.0.is_empty()
            && texture.0.is_empty()
            && !surfaced
            && (!block || shape.0 == PartShape::Block)
            && crate::view::mesh_look(tree, id).is_none();
        ok.then_some((e, *look, shape.0))
    };
    let size = |id: InstanceId| {
        let s = tree.get_vec3(id, Property::Size)?;
        Some(Vec3::new(s.x, s.y, s.z))
    };
    let (head_e, head_look, _) = simple(body.head, true)?;
    let head_size = size(body.head)?;
    let mut core = vec![(Role::Head, head_e, head_look, head_size)];
    for (role, id) in Role::ALL[1..].iter().zip(body.limbs) {
        let (e, look, _) = simple(id, true)?;
        core.push((*role, e, look, size(id)?));
    }
    let k = head_size.y / HEAD_SIZE.y;
    if !k.is_finite() || k <= 0.0 {
        return None;
    }

    let outfit: Outfit = body
        .clothes
        .iter()
        .filter_map(|&id| {
            let layer = Layer::of(tree, id)?;
            let picture = layer.picture(tree, id)?;
            let t = Layer::tint(tree, id);
            let byte = |x: f32| (x.clamp(0.0, 1.0) * 255.0).round() as u8;
            Some((layer, picture, [byte(t.r), byte(t.g), byte(t.b)]))
        })
        .collect();
    let mut outfit = outfit;
    outfit.sort_by_key(|(layer, ..)| *layer as u8);
    let dressed = if outfit.is_empty() {
        None
    } else {
        match outfits.entry(outfit.clone()).or_insert_with(|| Dress::Making(make_outfit(outfit.clone()))) {
            Dress::Ready(h) => Some(h.clone()),
            _ => return None,
        }
    };

    let mut hidden = Vec::new();
    let mut face = Vec::new();
    for (i, eye) in body.eyes.iter().enumerate() {
        let Some(e) = entity(*eye) else { continue };
        let Ok((_, look, ..)) = parts.get(e) else { continue };
        if look.transparency >= 0.999 {
            continue;
        }
        if let Some((e, look, _)) = simple(*eye, true) {
            face.push((i, linear(look.color)));
            hidden.push(e);
        }
    }
    let mut hats = Vec::new();
    for &id in &body.hats {
        let Some((e, look, shape)) = simple(id, false) else { continue };
        let Some(s) = size(id) else { continue };
        let attribute = |name| match tree.get_attribute(id, name) {
            Ok(Some(PropertyValue::Vec3(v))) => v,
            _ => playlibre_instance::Vec3::ZERO,
        };
        let o = attribute(names::HEAD_OFFSET);
        let offset = Vec3::new(o.x, o.y, o.z) * k;
        let turn = crate::physics::orientation_quat(attribute(names::HEAD_ORIENTATION));
        hats.push(Hat { shape, size: s, offset, turn, color: linear(look.color) });
        hidden.push(e);
    }

    let mut shown = Vec::new();
    for (role, e, look, s) in core {
        let mesh = if role == Role::Head {
            let mut key = vec![-1, q(s.x), q(s.y), q(s.z), q(k)];
            for (i, c) in &face {
                key.extend([*i as i32, q(c[0]), q(c[1]), q(c[2])]);
            }
            for h in &hats {
                key.extend([1000 + h.shape as i32]);
                key.extend(
                    [h.size, h.offset, Vec3::new(h.turn.x, h.turn.y, h.turn.z), Vec3::from(h.color)]
                        .iter()
                        .flat_map(|v| [q(v.x), q(v.y), q(v.z)]),
                );
                key.push(q(h.turn.w));
            }
            [true, false].map(|near| {
                cache
                    .entry((key.clone(), near))
                    .or_insert_with(|| meshes.add(head_mesh(s, k, &face, &hats, near)))
                    .clone()
            })
        } else {
            let key = vec![role as i32, q(s.x), q(s.y), q(s.z)];
            [true, false].map(|near| {
                cache
                    .entry((key.clone(), near))
                    .or_insert_with(|| meshes.add(limb_mesh(role, s, near)))
                    .clone()
            })
        };
        let worn = dressed.as_ref().filter(|_| role.covered(&outfit));
        let (material, tag) = match worn {
            Some(m) => (m.clone(), crate::tint::dressed_tag(&look)),
            None if role == Role::Head => {
                (shared.get(&look, textures, materials), crate::tint::dressed_tag(&look))
            }
            None => (shared.get(&look, textures, materials), crate::tint::tag(&look)),
        };
        shown.push((e, mesh, material, tag));
    }
    Some(Plan { shown, hidden, clothed: dressed.is_some() })
}

struct Hat {
    shape: PartShape,
    size: Vec3,
    offset: Vec3,
    turn: Quat,
    color: [f32; 3],
}

#[derive(Default)]
struct Build {
    pos: Vec<[f32; 3]>,
    nor: Vec<[f32; 3]>,
    uv: Vec<[f32; 2]>,
    col: Vec<[f32; 4]>,
    idx: Vec<u32>,
}

impl Build {
    fn vertex(&mut self, p: Vec3, n: Vec3, uv: [f32; 2], c: [f32; 4]) -> u32 {
        self.pos.push(p.to_array());
        self.nor.push(n.to_array());
        self.uv.push(uv);
        self.col.push(c);
        (self.pos.len() - 1) as u32
    }

    fn triangle(&mut self, a: u32, b: u32, c: u32, out: Vec3) {
        let p = |i: u32| Vec3::from(self.pos[i as usize]);
        let n = (p(b) - p(a)).cross(p(c) - p(a));
        if n.dot(out) >= 0.0 { self.idx.extend([a, b, c]) } else { self.idx.extend([a, c, b]) }
    }

    fn mesh(self) -> Mesh {
        Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::default())
            .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, self.pos)
            .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, self.nor)
            .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, self.uv)
            .with_inserted_attribute(Mesh::ATTRIBUTE_COLOR, self.col)
            .with_inserted_indices(Indices::U32(self.idx))
    }
}

const SIDES: [(NormalId, Vec3, Vec3, Vec3); 6] = [
    (NormalId::Right, Vec3::X, Vec3::Z, Vec3::Y),
    (NormalId::Left, Vec3::NEG_X, Vec3::Z, Vec3::Y),
    (NormalId::Top, Vec3::Y, Vec3::X, Vec3::Z),
    (NormalId::Bottom, Vec3::NEG_Y, Vec3::X, Vec3::Z),
    (NormalId::Back, Vec3::Z, Vec3::X, Vec3::Y),
    (NormalId::Front, Vec3::NEG_Z, Vec3::X, Vec3::Y),
];

fn lines(h: f32, r: f32) -> Vec<f32> {
    let mut out = vec![-h];
    if r > 0.0 {
        out.push(-h + r);
    }
    if r > 0.0 {
        out.push(h - r);
    }
    out.push(h);
    out.dedup_by(|a, b| (*a - *b).abs() < 1e-5);
    out
}

fn rounded_box(
    b: &mut Build,
    size: Vec3,
    r: f32,
    place: &dyn Fn(Vec3, Vec3) -> (Vec3, Vec3),
    uv: &dyn Fn(NormalId, Vec3) -> [f32; 2],
    color: &dyn Fn(Vec3, Vec3) -> [f32; 4],
) {
    let h = size * 0.5;
    let r = r.min(h.min_element() * 0.45).max(0.0);
    let inner = h - Vec3::splat(r);
    for (face, n, u, v) in SIDES {
        let hn = h.dot(n.abs());
        let (lu, lv) = (lines(h.dot(u), r), lines(h.dot(v), r));
        let first = b.pos.len() as u32;
        for &a in &lu {
            for &c in &lv {
                let flat = n * hn + u * a + v * c;
                let core = flat.clamp(-inner, inner);
                let d = flat - core;
                let normal = if d.length_squared() > 1e-10 { d.normalize() } else { n };
                let at = core + normal * r;
                let (p, nn) = place(at, normal);
                b.vertex(p, nn, uv(face, flat), color(at, normal));
            }
        }
        let rows = lv.len() as u32;
        for i in 0..lu.len() as u32 - 1 {
            for j in 0..rows - 1 {
                let at = |i: u32, j: u32| first + i * rows + j;
                let out = place(n * hn * 2.0, n).1;
                b.triangle(at(i, j), at(i + 1, j), at(i + 1, j + 1), out);
                b.triangle(at(i, j), at(i + 1, j + 1), at(i, j + 1), out);
            }
        }
    }
}

fn template_uv(limb: Limb, layer: Layer, size: Vec3, face: NormalId, p: Vec3) -> [f32; 2] {
    let Some((_, [u, v, w, h])) = crate::clothes::Shape::of(layer, limb)
        .map_or_else(Vec::new, crate::clothes::Shape::pieces)
        .into_iter()
        .find(|(f, _)| *f == face)
    else {
        return [0.0, 0.0];
    };
    let (normal, up) = match face {
        NormalId::Right => (Vec3::X, Vec3::Y),
        NormalId::Left => (Vec3::NEG_X, Vec3::Y),
        NormalId::Back => (Vec3::Z, Vec3::Y),
        NormalId::Front => (Vec3::NEG_Z, Vec3::Y),
        NormalId::Top => (Vec3::Y, Vec3::NEG_Z),
        NormalId::Bottom => (Vec3::NEG_Y, Vec3::Z),
    };
    let right = up.cross(normal);
    let extent = |axis: Vec3| (size * axis).abs().element_sum();
    let a = (p.dot(right) / extent(right)).clamp(-0.5, 0.5);
    let c = (p.dot(up) / extent(up)).clamp(-0.5, 0.5);
    let (x, y) = (u + w * (a + 0.5), v + h * (0.5 - c));
    let (ex, ey) = (0.75 / 585.0, 0.75 / 559.0);
    let (lo_x, hi_x) = (u.min(u + w) + ex, u.max(u + w) - ex);
    let (lo_y, hi_y) = (v.min(v + h) + ey, v.max(v + h) - ey);
    [x.clamp(lo_x, hi_x), y.clamp(lo_y, hi_y)]
}

fn shade(role: Role, at: Vec3, n: Vec3) -> f32 {
    let (centre, _) = role.rest();
    let p = centre + at;
    let mut near = 0.0;
    for other in Role::ALL {
        if other == role {
            continue;
        }
        let (c, s) = other.rest();
        let closest = p.clamp(c - s * 0.5, c + s * 0.5);
        let to = closest - p;
        let d = to.length();
        let facing = if d < 1e-4 { 1.0 } else { n.dot(to / d).max(0.0) };
        near += facing * (-d / 0.35).exp();
    }
    let ao = 1.0 - 0.42 * f32::min(near, 1.0);
    let low = 0.88 + 0.12 * ((p.y + 2.0) / 4.5).clamp(0.0, 1.0);
    let under = if n.y < -0.5 { 0.8 } else { 1.0 };
    (ao * low * under).clamp(0.45, 1.0)
}

fn limb_mesh(role: Role, size: Vec3, near: bool) -> Mesh {
    let mut b = Build::default();
    let (_, rest) = role.rest();
    let scale = size / rest;
    let place = |p: Vec3, n: Vec3| (p / size, (n * size).normalize());
    let uv = |face: NormalId, p: Vec3| match role.limb() {
        Some((limb, layer)) => {
            let [x, y] = template_uv(limb, layer, size, face, p);
            [x, if layer == Layer::Pants { 0.5 + y * 0.5 } else { y * 0.5 }]
        }
        None => [0.0, 0.0],
    };
    let color = |p: Vec3, n: Vec3| {
        let s = shade(role, p / scale, n);
        [s, s, s, 1.0]
    };
    let r = if near { role.bevel() * scale.min_element() } else { 0.0 };
    rounded_box(&mut b, size, r, &place, &uv, &color);
    b.mesh()
}

fn head_mesh(size: Vec3, k: f32, face: &[(usize, [f32; 3])], hats: &[Hat], near: bool) -> Mesh {
    let mut b = Build::default();
    let unit = |p: Vec3, n: Vec3| (p / size, (n * size).normalize());
    let color = |p: Vec3, n: Vec3| {
        let s = shade(Role::Head, p / k, n);
        [s, s, s, 0.0]
    };
    let r = if near { Role::Head.bevel() * k } else { 0.0 };
    rounded_box(&mut b, size, r, &unit, &|_, _| [0.0, 0.0], &color);

    let front = -size.z * 0.5;
    let rest = Vec3::new(EYE_AT.x - HEAD_AT.x, EYE_AT.y - HEAD_AT.y, 0.0);
    for (i, c) in face {
        let side = if *i == 0 { -1.0 } else { 1.0 };
        let middle = Vec3::new(rest.x * side, rest.y, 0.0) * k;
        let radius = Vec2::new(EYE_SIZE.x * 0.5, EYE_SIZE.y * 0.5) * k;
        let sides = if near { 20 } else { 6 };
        disc(&mut b, &unit, middle, radius, front - 0.006 * k, sides, [c[0], c[1], c[2], 1.0]);
        if near {
            let spark = middle + Vec3::new(0.035, 0.07, 0.0) * k;
            disc(
                &mut b,
                &unit,
                spark,
                Vec2::splat(0.042 * k),
                front - 0.011 * k,
                10,
                [0.92, 0.92, 0.92, 1.0],
            );
        }
    }
    if near && let Some((_, c)) = face.first() {
        smile(&mut b, &unit, k, front - 0.006 * k, [c[0], c[1], c[2], 1.0]);
    }

    for hat in hats {
        let place = |p: Vec3, n: Vec3| unit(hat.offset + hat.turn * p, hat.turn * n);
        let color = |_: Vec3, n: Vec3| {
            let s = if n.y < -0.5 { 0.8 } else { 1.0 };
            [hat.color[0] * s, hat.color[1] * s, hat.color[2] * s, 1.0]
        };
        let fine = if near { 2 } else { 1 };
        match hat.shape {
            PartShape::Ball => sphere(&mut b, hat.size.min_element() * 0.5, 6 * fine, &place, &color),
            PartShape::Cylinder => cylinder(&mut b, hat.size, 12 * fine, &place, &color),
            PartShape::Wedge => wedge(&mut b, hat.size, &place, &color),
            PartShape::Block => {
                let r = if near { (hat.size.min_element() * 0.2).min(0.05) } else { 0.0 };
                rounded_box(&mut b, hat.size, r, &place, &|_, _| [0.0, 0.0], &color);
            }
        }
    }
    b.mesh()
}

fn disc(
    b: &mut Build,
    unit: &dyn Fn(Vec3, Vec3) -> (Vec3, Vec3),
    at: Vec3,
    radius: Vec2,
    z: f32,
    n: u32,
    c: [f32; 4],
) {
    let count = n;
    let out = Vec3::NEG_Z;
    let (p, n) = unit(Vec3::new(at.x, at.y, z), out);
    let middle = b.vertex(p, n, [0.0, 0.0], c);
    for i in 0..count {
        let a = std::f32::consts::TAU * i as f32 / count as f32;
        let (p, n) = unit(Vec3::new(at.x + radius.x * a.cos(), at.y + radius.y * a.sin(), z), out);
        b.vertex(p, n, [0.0, 0.0], c);
    }
    for i in 0..count {
        b.triangle(middle, middle + 1 + i, middle + 1 + (i + 1) % count, n);
    }
}

fn smile(b: &mut Build, unit: &dyn Fn(Vec3, Vec3) -> (Vec3, Vec3), k: f32, z: f32, c: [f32; 4]) {
    const N: u32 = 12;
    let (centre, radius, width) = (Vec2::new(0.0, -0.04) * k, 0.2 * k, 0.028 * k);
    let first = b.pos.len() as u32;
    for i in 0..=N {
        let a = (-145.0 + 110.0 * i as f32 / N as f32).to_radians();
        let dir = Vec2::new(a.cos(), a.sin());
        let taper = 1.0 - 0.5 * ((i as f32 / N as f32) * 2.0 - 1.0).powi(2).sqrt();
        for r in [radius - width * taper, radius + width * taper] {
            let p = centre + dir * r;
            let (p, n) = unit(Vec3::new(p.x, p.y, z), Vec3::NEG_Z);
            b.vertex(p, n, [0.0, 0.0], c);
        }
    }
    let out = unit(Vec3::ZERO, Vec3::NEG_Z).1;
    for i in 0..N {
        let at = first + i * 2;
        b.triangle(at, at + 1, at + 3, out);
        b.triangle(at, at + 3, at + 2, out);
    }
}

fn sphere(
    b: &mut Build,
    radius: f32,
    rings: u32,
    place: &dyn Fn(Vec3, Vec3) -> (Vec3, Vec3),
    color: &dyn Fn(Vec3, Vec3) -> [f32; 4],
) {
    let (rings, segments) = (rings, rings * 2);
    let first = b.pos.len() as u32;
    for i in 0..=rings {
        let t = std::f32::consts::PI * i as f32 / rings as f32;
        for j in 0..=segments {
            let a = std::f32::consts::TAU * j as f32 / segments as f32;
            let n = Vec3::new(t.sin() * a.cos(), t.cos(), t.sin() * a.sin());
            let (p, nn) = place(n * radius, n);
            b.vertex(p, nn, [0.0, 0.0], color(n * radius, n));
        }
    }
    for i in 0..rings {
        for j in 0..segments {
            let at = |i: u32, j: u32| first + i * (segments + 1) + j;
            let out = Vec3::from(b.nor[at(i, j) as usize]) + Vec3::from(b.nor[at(i + 1, j + 1) as usize]);
            b.triangle(at(i, j), at(i + 1, j), at(i + 1, j + 1), out);
            b.triangle(at(i, j), at(i + 1, j + 1), at(i, j + 1), out);
        }
    }
}

fn cylinder(
    b: &mut Build,
    size: Vec3,
    sides: u32,
    place: &dyn Fn(Vec3, Vec3) -> (Vec3, Vec3),
    color: &dyn Fn(Vec3, Vec3) -> [f32; 4],
) {
    let (half, radius) = (size.x * 0.5, size.y.min(size.z) * 0.5);
    let first = b.pos.len() as u32;
    for i in 0..=sides {
        let a = std::f32::consts::TAU * i as f32 / sides as f32;
        let n = Vec3::new(0.0, a.cos(), a.sin());
        for x in [-half, half] {
            let at = Vec3::new(x, 0.0, 0.0) + n * radius;
            let (p, nn) = place(at, n);
            b.vertex(p, nn, [0.0, 0.0], color(at, n));
        }
    }
    for i in 0..sides {
        let at = first + i * 2;
        let out = place(Vec3::ZERO, Vec3::from(b.nor[at as usize])).1;
        b.triangle(at, at + 1, at + 3, out);
        b.triangle(at, at + 3, at + 2, out);
    }
    for x in [-half, half] {
        let n = Vec3::new(x.signum(), 0.0, 0.0);
        let (p, nn) = place(Vec3::new(x, 0.0, 0.0), n);
        let middle = b.vertex(p, nn, [0.0, 0.0], color(Vec3::new(x, 0.0, 0.0), n));
        for i in 0..sides {
            let a = std::f32::consts::TAU * i as f32 / sides as f32;
            let at = Vec3::new(x, a.cos() * radius, a.sin() * radius);
            let (p, nn) = place(at, n);
            b.vertex(p, nn, [0.0, 0.0], color(at, n));
        }
        for i in 0..sides {
            b.triangle(middle, middle + 1 + i, middle + 1 + (i + 1) % sides, nn);
        }
    }
}

fn wedge(
    b: &mut Build,
    size: Vec3,
    place: &dyn Fn(Vec3, Vec3) -> (Vec3, Vec3),
    color: &dyn Fn(Vec3, Vec3) -> [f32; 4],
) {
    let h = size * 0.5;
    let c = |x: f32, y: f32, z: f32| Vec3::new(x * h.x, y * h.y, z * h.z);
    let slope = Vec3::new(0.0, h.z, -h.y).normalize();
    let faces: [(Vec3, Vec<Vec3>); 5] = [
        (Vec3::NEG_Y, vec![c(-1., -1., -1.), c(1., -1., -1.), c(1., -1., 1.), c(-1., -1., 1.)]),
        (Vec3::Z, vec![c(-1., -1., 1.), c(1., -1., 1.), c(1., 1., 1.), c(-1., 1., 1.)]),
        (slope, vec![c(-1., -1., -1.), c(1., -1., -1.), c(1., 1., 1.), c(-1., 1., 1.)]),
        (Vec3::X, vec![c(1., -1., -1.), c(1., -1., 1.), c(1., 1., 1.)]),
        (Vec3::NEG_X, vec![c(-1., -1., -1.), c(-1., -1., 1.), c(-1., 1., 1.)]),
    ];
    for (n, corners) in faces {
        let first = b.pos.len() as u32;
        for at in &corners {
            let (p, nn) = place(*at, n);
            b.vertex(p, nn, [0.0, 0.0], color(*at, n));
        }
        let out = place(Vec3::ZERO, n).1;
        b.triangle(first, first + 1, first + 2, out);
        if corners.len() == 4 {
            b.triangle(first, first + 2, first + 3, out);
        }
    }
}

fn make_outfit(outfit: Outfit) -> Task<Option<(Vec<u8>, u32, u32)>> {
    AsyncComputeTaskPool::get().spawn(async move { compose(&outfit) })
}

struct Picture {
    w: u32,
    h: u32,
    px: Vec<u8>,
}

impl Picture {
    fn read(name: &str) -> Option<Picture> {
        let ([w, h], px) = crate::pictures::decode_png(&crate::pictures::bytes_for(name)?)?;
        Some(Picture { w: w as u32, h: h as u32, px })
    }

    fn at(&self, x: f32, y: f32) -> [f32; 4] {
        let x = (x * self.w as f32 - 0.5).clamp(0.0, self.w as f32 - 1.0);
        let y = (y * self.h as f32 - 0.5).clamp(0.0, self.h as f32 - 1.0);
        let (x0, y0) = (x.floor() as u32, y.floor() as u32);
        let (x1, y1) = ((x0 + 1).min(self.w - 1), (y0 + 1).min(self.h - 1));
        let (fx, fy) = (x - x0 as f32, y - y0 as f32);
        let p = |x: u32, y: u32| {
            let i = ((y * self.w + x) * 4) as usize;
            let a = self.px[i + 3] as f32;
            [self.px[i] as f32 * a, self.px[i + 1] as f32 * a, self.px[i + 2] as f32 * a, a]
        };
        let mut out = [0.0; 4];
        for (q, w) in [
            (p(x0, y0), (1.0 - fx) * (1.0 - fy)),
            (p(x1, y0), fx * (1.0 - fy)),
            (p(x0, y1), (1.0 - fx) * fy),
            (p(x1, y1), fx * fy),
        ] {
            for c in 0..4 {
                out[c] += q[c] * w;
            }
        }
        if out[3] > 0.0 {
            let a = out[3];
            for c in out.iter_mut().take(3) {
                *c /= a;
            }
        }
        out
    }
}

fn compose(outfit: &Outfit) -> Option<(Vec<u8>, u32, u32)> {
    let read: Vec<(Layer, Picture, [u8; 3])> = outfit
        .iter()
        .map(|(layer, name, tint)| Some((*layer, Picture::read(name)?, *tint)))
        .collect::<Option<_>>()?;
    let (w, h) = read
        .iter()
        .filter(|(l, ..)| *l != Layer::TShirt)
        .map(|(_, p, _)| (p.w, p.h))
        .max()
        .unwrap_or((585, 559));
    let (w, h) = (w.max(585), h.max(559));
    let mut out = vec![0u8; (w * h * 8) as usize];
    let mut rects: Vec<[u32; 4]> = Vec::new();
    for (layer, picture, tint) in &read {
        let pieces: Vec<([f32; 4], u32)> = match layer {
            Layer::TShirt => vec![([231.0 / 585.0, 74.0 / 559.0, 128.0 / 585.0, 128.0 / 559.0], 0)],
            _ => Limb::ALL
                .iter()
                .flat_map(|l| {
                    let low = matches!(l, Limb::LeftLeg | Limb::RightLeg);
                    crate::clothes::Shape::of(*layer, *l)
                        .map_or_else(Vec::new, crate::clothes::Shape::pieces)
                        .into_iter()
                        .map(move |(_, c)| (c, if low { h } else { 0 }))
                })
                .collect(),
        };
        for ([u, v, pw, ph], below) in pieces {
            let (u0, u1) = (u.min(u + pw), u.max(u + pw));
            let (v0, v1) = (v.min(v + ph), v.max(v + ph));
            let rect = [
                (u0 * w as f32).round() as u32,
                (v0 * h as f32).round() as u32 + below,
                ((u1 * w as f32).round() as u32).min(w),
                ((v1 * h as f32).round() as u32).min(h) + below,
            ];
            rects.push(rect);
            for y in rect[1]..rect[3] {
                for x in rect[0]..rect[2] {
                    let (fx, fy) = ((x as f32 + 0.5) / w as f32, ((y - below) as f32 + 0.5) / h as f32);
                    let (sx, sy) = match layer {
                        Layer::TShirt => ((fx - u0) / (u1 - u0), (fy - v0) / (v1 - v0)),
                        _ => (fx, fy),
                    };
                    let src = picture.at(sx, sy);
                    let a = src[3] / 255.0;
                    if a <= 0.0 {
                        continue;
                    }
                    let i = ((y * w + x) * 4) as usize;
                    let da = out[i + 3] as f32 / 255.0;
                    let oa = a + da * (1.0 - a);
                    for c in 0..3 {
                        let s = src[c] * tint[c] as f32 / 255.0;
                        let d = out[i + c] as f32;
                        out[i + c] =
                            ((s * a + d * da * (1.0 - a)) / oa.max(1e-6)).round().clamp(0.0, 255.0) as u8;
                    }
                    out[i + 3] = (oa * 255.0).round() as u8;
                }
            }
        }
    }
    for [x0, y0, x1, y1] in rects {
        if x1 <= x0 || y1 <= y0 {
            continue;
        }
        for y in y0.saturating_sub(1)..(y1 + 1).min(h * 2) {
            for x in x0.saturating_sub(1)..(x1 + 1).min(w) {
                if (x0..x1).contains(&x) && (y0..y1).contains(&y) {
                    continue;
                }
                let (sx, sy) = (x.clamp(x0, x1 - 1), y.clamp(y0, y1 - 1));
                let (i, j) = (((y * w + x) * 4) as usize, ((sy * w + sx) * 4) as usize);
                if out[i + 3] == 0 {
                    let px: [u8; 4] = out[j..j + 4].try_into().ok()?;
                    out[i..i + 4].copy_from_slice(&px);
                }
            }
        }
    }
    Some((out, w, h * 2))
}

#[cfg(test)]
mod tests {
    use super::*;

    use bevy::mesh::VertexAttributeValues;

    #[test]
    fn rounded_boxes_are_closed_and_face_out() {
        let mesh = limb_mesh(Role::Torso, Vec3::new(2.2, 1.8, 1.1), true);
        let Some(VertexAttributeValues::Float32x3(pos)) = mesh.attribute(Mesh::ATTRIBUTE_POSITION) else {
            panic!("positions")
        };
        let Some(Indices::U32(idx)) = mesh.indices() else { panic!("indices") };
        let mut volume = 0.0;
        for t in idx.chunks(3) {
            let [a, b, c] = [t[0], t[1], t[2]].map(|i| Vec3::from(pos[i as usize]));
            volume += a.dot(b.cross(c)) / 6.0;
        }
        assert!(volume > 0.9 && volume <= 1.0, "{volume}");
        for p in pos {
            assert!(p.iter().all(|c| c.abs() <= 0.5 + 1e-5));
        }
    }

    #[test]
    fn sides_touching_another_limb_are_darker() {
        let (centre, size) = Role::RightArm.rest();
        let inner = shade(Role::RightArm, Vec3::new(-size.x * 0.5, 0.3, 0.0), Vec3::NEG_X);
        let outer = shade(Role::RightArm, Vec3::new(size.x * 0.5, 0.3, 0.0), Vec3::X);
        assert!(centre.x > 0.0 && inner < outer - 0.2, "{inner} {outer}");
    }

    #[test]
    fn clothes_map_into_their_template_pieces() {
        let size = Vec3::new(2.2, 1.8, 1.1);
        let [x, y] =
            template_uv(Limb::Torso, Layer::Shirt, size, NormalId::Front, Vec3::new(0.0, 0.0, -0.55));
        assert!((x - (231.0 + 64.0) / 585.0).abs() < 1e-3 && (y - (74.0 + 64.0) / 559.0).abs() < 1e-3);
        let [x, _] =
            template_uv(Limb::Torso, Layer::Shirt, size, NormalId::Front, Vec3::new(-1.1, 0.0, -0.55));
        assert!(x < 359.0 / 585.0 && x > 357.0 / 585.0, "{x}");
    }
}
