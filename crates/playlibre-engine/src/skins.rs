use std::collections::HashMap;
use std::sync::Arc;

use bevy::asset::RenderAssetUsages;
use bevy::camera::primitives::Aabb;
use bevy::camera::visibility::NoAutoAabb;
use bevy::mesh::skinning::{SkinnedMesh, SkinnedMeshInverseBindposes};
use bevy::mesh::{Indices, PrimitiveTopology, VertexAttributeValues};
use bevy::prelude::*;
use playlibre_instance::skin::{self, Follow};
use playlibre_instance::{CFrame, InstanceId, Rotation};

use crate::view::{EngineState, PartAppearance, PartEntities, PartLink, PartMeshFile};

#[derive(Debug, Clone, PartialEq)]
pub struct SkinModel {
    pub positions: Vec<Vec3>,
    pub normals: Vec<Vec3>,
    pub uvs: Vec<[f32; 2]>,
    pub joints: Vec<[u16; 4]>,
    pub weights: Vec<[f32; 4]>,
    pub indices: Vec<u32>,
    pub rough: Vec<Vec<u32>>,
    pub bones: Vec<(String, CFrame)>,
    pub parents: Vec<Option<u16>>,
    pub size: Vec3,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Slots {
    pub bones: Vec<u16>,
    pub near: Vec<u16>,
    pub far: Vec<u16>,
    pub far_used: Vec<bool>,
}

const SMALL_BONE: f32 = 0.1;

fn pv(v: playlibre_instance::Vec3) -> Vec3 {
    Vec3::new(v.x, v.y, v.z)
}

fn iv(v: Vec3) -> playlibre_instance::Vec3 {
    playlibre_instance::Vec3::new(v.x, v.y, v.z)
}

pub fn parse_skinned(bytes: &[u8]) -> Option<SkinModel> {
    use rbx_mesh::mesh::{Bone4, Envelope4, Face2, Lod3, Mesh, Subset4, Vertex2};
    let mesh = rbx_mesh::read_mesh_versioned(std::io::Cursor::new(bytes)).ok()?;
    type Parts<'a> =
        (&'a [Vertex2], &'a [Envelope4], &'a [Face2], &'a [Lod3], &'a [Bone4], &'a [u8], &'a [Subset4]);
    let (vertices, envelopes, faces, lods, bones, names, subsets): Parts = match &mesh {
        Mesh::V4(m) => (&m.vertices, &m.envelopes, &m.faces, &m.lods, &m.bones, &m.bone_names, &m.subsets),
        Mesh::V5(m) => (&m.vertices, &m.envelopes, &m.faces, &m.lods, &m.bones, &m.bone_names, &m.subsets),
        _ => return None,
    };
    if bones.is_empty() || envelopes.len() != vertices.len() || vertices.is_empty() {
        return None;
    }
    let end = match lods {
        [_, next, ..] if (next.0 as usize) <= faces.len() && next.0 > 0 => next.0 as usize,
        _ => faces.len(),
    };
    let (mut lo, mut hi) = (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY));
    for v in vertices {
        lo = lo.min(Vec3::from_array(v.pos));
        hi = hi.max(Vec3::from_array(v.pos));
    }
    if !lo.is_finite() || !hi.is_finite() {
        return None;
    }
    let centre = (lo + hi) / 2.0;
    let name_at = |pos: u32| -> String {
        let rest = names.get(pos as usize..).unwrap_or_default();
        let len = rest.iter().position(|b| *b == 0).unwrap_or(rest.len());
        String::from_utf8_lossy(&rest[..len]).into_owned()
    };
    let parents: Vec<Option<u16>> =
        bones.iter().map(|b| b.parent.get().filter(|p| (*p as usize) < bones.len())).collect();
    let bones: Vec<(String, CFrame)> = bones
        .iter()
        .map(|b| {
            let c = &b.cframe;
            let rot = Rotation {
                x: playlibre_instance::Vec3::new(c.r00, c.r10, c.r20),
                y: playlibre_instance::Vec3::new(c.r01, c.r11, c.r21),
                z: playlibre_instance::Vec3::new(c.r02, c.r12, c.r22),
            };
            (name_at(b.bone_name_pos), CFrame::new(iv(Vec3::new(c.x, c.y, c.z) - centre), rot))
        })
        .collect();
    let mut joints = vec![[0u16; 4]; vertices.len()];
    let mut weights = vec![[0f32; 4]; vertices.len()];
    for s in subsets {
        let from = s.vertices_offset as usize;
        let to = (from + s.vertices_len as usize).min(vertices.len());
        for i in from..to {
            let e = &envelopes[i];
            let total: f32 = e.weights.iter().map(|w| f32::from(*w)).sum();
            for k in 0..4 {
                let id = s.bones.get(e.bones[k] as usize).and_then(|b| b.get());
                if let Some(id) = id.filter(|id| (*id as usize) < bones.len())
                    && total > 0.0
                {
                    joints[i][k] = id;
                    weights[i][k] = f32::from(e.weights[k]) / total;
                }
            }
        }
    }
    for w in &mut weights {
        if w.iter().sum::<f32>() <= 0.0 {
            *w = [1.0, 0.0, 0.0, 0.0];
        }
    }
    let mut indices = Vec::with_capacity(end * 3);
    for f in &faces[..end] {
        let ids = [f.0[0].0, f.0[1].0, f.0[2].0];
        if ids.iter().all(|&i| (i as usize) < vertices.len()) {
            indices.extend(ids);
        }
    }
    let mut rough: Vec<Vec<u32>> = Vec::new();
    for pair in lods.windows(2).skip(1) {
        let (from, to) = (pair[0].0 as usize, pair[1].0 as usize);
        if from >= to || to > faces.len() {
            break;
        }
        let list: Vec<u32> = faces[from..to]
            .iter()
            .map(|f| [f.0[0].0, f.0[1].0, f.0[2].0])
            .filter(|ids| ids.iter().all(|&i| (i as usize) < vertices.len()))
            .flatten()
            .collect();
        let before = rough.last().map_or(indices.len(), Vec::len);
        if list.is_empty() || list.len() * 5 > before * 4 {
            break;
        }
        rough.push(list);
    }
    Some(SkinModel {
        positions: vertices.iter().map(|v| Vec3::from_array(v.pos) - centre).collect(),
        normals: vertices.iter().map(|v| Vec3::from_array(v.norm).normalize_or(Vec3::Y)).collect(),
        uvs: vertices.iter().map(|v| v.tex).collect(),
        joints,
        weights,
        indices,
        rough,
        bones,
        parents,
        size: hi - lo,
    })
}

pub fn load(name: &str) -> Option<SkinModel> {
    let name = name.trim();
    let name = name.strip_suffix(crate::view::NATURAL).unwrap_or(name);
    let lower = name.to_ascii_lowercase();
    let bytes = if crate::pictures::asset_id(name).is_some() {
        crate::pictures::bytes_for_kind(name, &["mesh"])?
    } else if lower.ends_with(".mesh") || lower.starts_with("rbxasset://") {
        crate::pictures::bytes_for(name)?
    } else {
        return None;
    };
    if !bytes.starts_with(b"version 4") && !bytes.starts_with(b"version 5") {
        return None;
    }
    parse_skinned(&bytes)
}

impl SkinModel {
    pub fn rest(&self, scale: Vec3) -> Vec<CFrame> {
        self.bones.iter().map(|(_, cf)| CFrame::new(iv(pv(cf.pos) * scale), cf.rot)).collect()
    }

    fn reaches(&self, rest: &[CFrame], scale: Vec3, lift: f32) -> Vec<f32> {
        let mut reaches = vec![0.0f32; rest.len()];
        for ((p, joints), weights) in self.positions.iter().zip(&self.joints).zip(&self.weights) {
            for (j, w) in joints.iter().zip(weights) {
                if *w > 0.0
                    && let Some(rest) = rest.get(*j as usize)
                {
                    let far = (*p * scale).distance(pv(rest.pos)) + lift;
                    reaches[*j as usize] = reaches[*j as usize].max(far);
                }
            }
        }
        reaches
    }

    pub fn slots(&self, reaches: &[f32], scale: Vec3) -> Slots {
        let n = self.bones.len();
        let mut weighted = vec![false; n];
        for (j, w) in self.joints.iter().zip(&self.weights) {
            for (j, w) in j.iter().zip(w) {
                if *w > 0.0 && (*j as usize) < n {
                    weighted[*j as usize] = true;
                }
            }
        }
        let small = (self.size * scale).max_element() * SMALL_BONE;
        let fold = |b: usize| -> usize {
            let mut at = b;
            for _ in 0..n {
                if reaches.get(at).copied().unwrap_or(0.0) >= small {
                    break;
                }
                match self.parents.get(at).copied().flatten() {
                    Some(p) if p as usize != at => at = p as usize,
                    _ => break,
                }
            }
            at
        };
        let to: Vec<usize> = (0..n).map(|b| if weighted[b] { fold(b) } else { b }).collect();
        let mut needed = vec![false; n];
        for b in 0..n {
            if weighted[b] {
                needed[b] = true;
                needed[to[b]] = true;
            }
        }
        if !needed.iter().any(|x| *x) && n > 0 {
            needed[0] = true;
        }
        let bones: Vec<u16> = (0..n).filter(|b| needed[*b]).map(|b| b as u16).collect();
        let mut slot = vec![0u16; n];
        for (i, b) in bones.iter().enumerate() {
            slot[*b as usize] = i as u16;
        }
        let mut far_used = vec![false; bones.len()];
        for b in 0..n {
            if weighted[b] {
                far_used[slot[to[b]] as usize] = true;
            }
        }
        Slots { near: slot.clone(), far: (0..n).map(|b| slot[to[b]]).collect(), bones, far_used }
    }

    pub fn joints_for(&self, map: &[u16]) -> Vec<[u16; 4]> {
        self.joints.iter().map(|j| j.map(|b| map.get(b as usize).copied().unwrap_or(0))).collect()
    }

    pub fn to_mesh(&self, scale: Vec3, lift: f32) -> Mesh {
        self.to_mesh_at(scale, lift, 0)
    }

    pub fn level(&self, level: usize) -> &[u32] {
        match level {
            0 => &self.indices,
            n => self.rough.get(n - 1).or(self.rough.last()).unwrap_or(&self.indices),
        }
    }

    pub fn to_mesh_at(&self, scale: Vec3, lift: f32, level: usize) -> Mesh {
        let positions: Vec<[f32; 3]> = self
            .positions
            .iter()
            .zip(&self.normals)
            .map(|(p, n)| (*p * scale + *n * lift).to_array())
            .collect();
        let normals: Vec<[f32; 3]> = self
            .normals
            .iter()
            .map(|n| (*n / scale.max(Vec3::splat(1e-4))).normalize_or(Vec3::Y).to_array())
            .collect();
        Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::default())
            .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, positions)
            .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, normals)
            .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, self.uvs.clone())
            .with_inserted_attribute(
                Mesh::ATTRIBUTE_JOINT_INDEX,
                VertexAttributeValues::Uint16x4(self.joints.clone()),
            )
            .with_inserted_attribute(Mesh::ATTRIBUTE_JOINT_WEIGHT, self.weights.clone())
            .with_inserted_indices(Indices::U32(self.level(level).to_vec()))
    }
}

const LEVEL_AT: [f32; 2] = [15.0, 40.0];

pub fn level_for(ratio: f32, levels: usize, now: usize) -> usize {
    let wanted =
        LEVEL_AT.iter().enumerate().filter(|(i, at)| ratio > **at * if now > *i { 0.9 } else { 1.1 }).count();
    wanted.min(levels)
}

enum File {
    Loading(bevy::tasks::Task<Option<SkinModel>>),
    Ready(Option<Arc<SkinModel>>),
}

#[derive(Component)]
pub(crate) struct SkinJoint;

#[derive(Component)]
pub(crate) struct SkinDrawn;

struct View {
    part: InstanceId,
    file: String,
    model: Arc<SkinModel>,
    drawn: Entity,
    joints: Vec<Entity>,
    slots: Slots,
    far: bool,
    follows: Vec<Follow>,
    rig: skin::Rig,
    now: Vec<CFrame>,
    rest: Vec<CFrame>,
    reaches: Vec<f32>,
    tag: Option<bevy::mesh::MeshTag>,
    shadow: bool,
    scale: Vec3,
    lift: f32,
    mesh: Handle<Mesh>,
    level: usize,
    bound: (Option<InstanceId>, u64),
}

#[derive(Resource, Default)]
pub(crate) struct Skins {
    files: HashMap<String, File>,
    views: HashMap<Entity, View>,
    waiting: std::collections::HashSet<Entity>,
    frame: u64,
}

impl Skins {
    fn find(&mut self, name: &str) -> Option<Option<Arc<SkinModel>>> {
        match self.files.get(name) {
            Some(File::Ready(m)) => return Some(m.clone()),
            Some(File::Loading(_)) => return None,
            None => {}
        }
        let owned = name.to_owned();
        let pool = bevy::tasks::AsyncComputeTaskPool::get_or_init(bevy::tasks::TaskPool::default);
        self.files.insert(name.to_owned(), File::Loading(pool.spawn(async move { load(&owned) })));
        None
    }

    fn poll(&mut self) -> bool {
        let mut arrived = false;
        for file in self.files.values_mut() {
            if let File::Loading(task) = file
                && task.is_finished()
            {
                let made = bevy::tasks::block_on(bevy::tasks::poll_once(task)).flatten();
                *file = File::Ready(made.map(Arc::new));
                arrived = true;
            }
        }
        arrived
    }
}

fn cframe_of(t: &Transform) -> CFrame {
    let m = Mat3::from_quat(t.rotation);
    CFrame::new(iv(t.translation), Rotation { x: iv(m.x_axis), y: iv(m.y_axis), z: iv(m.z_axis) })
}

fn to_transform(cf: CFrame) -> Transform {
    let m = Mat3::from_cols(pv(cf.rot.x), pv(cf.rot.y), pv(cf.rot.z));
    Transform::from_translation(pv(cf.pos)).with_rotation(Quat::from_mat3(&m).normalize())
}

fn to_mat(cf: CFrame) -> Mat4 {
    to_transform(cf).to_matrix()
}

fn bound(tree: &playlibre_instance::InstanceTree, part: InstanceId) -> (Option<InstanceId>, u64) {
    let wearer = skin::wearer(tree, part);
    (wearer, tree.watch_descendants(wearer.unwrap_or(part)))
}

type CameraQuery<'w, 's> = Query<
    'w,
    's,
    (&'static GlobalTransform, &'static Camera, &'static Projection),
    (With<crate::view::CameraRig>, Without<SkinJoint>),
>;

type PartQuery<'w, 's> = Query<
    'w,
    's,
    (
        &'static PartLink,
        &'static PartMeshFile,
        &'static PartAppearance,
        &'static Transform,
        &'static mut Visibility,
    ),
    crate::clusters::Seen,
>;

type JointQuery<'w, 's> = Query<
    'w,
    's,
    (&'static mut Transform, &'static mut GlobalTransform),
    (With<SkinJoint>, Without<PartLink>),
>;

type DrawnQuery<'w, 's> = Query<
    'w,
    's,
    (&'static mut MeshMaterial3d<StandardMaterial>, &'static mut Visibility, &'static mut Aabb),
    (With<SkinDrawn>, Without<PartLink>),
>;

#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_skins(
    engine: NonSend<EngineState>,
    entities: Res<PartEntities>,
    mut skins: ResMut<Skins>,
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut bindposes: ResMut<Assets<SkinnedMeshInverseBindposes>>,
    mut parts: PartQuery,
    changes: Res<crate::part_changes::PartChanges>,
    part_materials: Query<
        (&MeshMaterial3d<StandardMaterial>, Option<&bevy::mesh::MeshTag>),
        crate::clusters::Parts,
    >,
    mut joints: JointQuery,
    mut drawn: DrawnQuery,
    cameras: CameraQuery,
    quality: Option<Res<crate::view::GraphicsQuality>>,
) {
    let _timed = crate::view::TimedSync::dressing();
    let skins = &mut *skins;
    skins.frame += 1;
    let arrived = skins.poll();
    let tree = engine.tree.borrow();
    let mut look: Vec<Entity> = changes.of(crate::part_changes::FILE).collect();
    if arrived {
        look.extend(skins.waiting.drain());
    }
    let gone: Vec<Entity> = skins
        .views
        .iter()
        .filter(|(e, v)| parts.get(**e).map_or(true, |(_, f, ..)| f.0 != v.file))
        .map(|(e, _)| *e)
        .collect();
    for e in gone {
        if let Some(v) = skins.views.remove(&e) {
            commands.entity(v.drawn).despawn();
            for j in v.joints {
                commands.entity(j).despawn();
            }
            look.push(e);
        }
    }
    for entity in look {
        if skins.views.contains_key(&entity) {
            continue;
        }
        let Ok((link, file, _, transform, _)) = parts.get(entity) else { continue };
        if file.0.is_empty() {
            continue;
        }
        let model = match skins.find(&file.0) {
            None => {
                skins.waiting.insert(entity);
                continue;
            }
            Some(None) => continue,
            Some(Some(m)) => m,
        };
        if model.bones.is_empty() {
            continue;
        }
        let part = link.0;
        let scale = transform.scale / model.size.max(Vec3::splat(1e-4));
        let lift = skin::layer_lift(&tree, part).unwrap_or(0.0);
        let rest = model.rest(scale);
        let reaches = model.reaches(&rest, scale, lift);
        let slots = model.slots(&reaches, scale);
        let mut made = model.to_mesh(scale, lift);
        made.insert_attribute(
            Mesh::ATTRIBUTE_JOINT_INDEX,
            VertexAttributeValues::Uint16x4(model.joints_for(&slots.near)),
        );
        let mesh = meshes.add(made);
        let inverse = bindposes.add(SkinnedMeshInverseBindposes::from(
            slots.bones.iter().map(|b| to_mat(rest[*b as usize]).inverse()).collect::<Vec<_>>(),
        ));
        let joint_list: Vec<Entity> = slots
            .bones
            .iter()
            .map(|_| commands.spawn((SkinJoint, Transform::IDENTITY, GlobalTransform::IDENTITY)).id())
            .collect();
        let material = part_materials.get(entity).map(|m| m.0.0.clone()).unwrap_or_default();
        let drawn = commands
            .spawn((
                SkinDrawn,
                Mesh3d(mesh.clone()),
                MeshMaterial3d(material),
                SkinnedMesh { inverse_bindposes: inverse, joints: joint_list.clone() },
                Transform::IDENTITY,
                Visibility::Hidden,
                (Aabb::default(), NoAutoAabb),
            ))
            .id();
        let names: Vec<String> = model.bones.iter().map(|(n, _)| n.clone()).collect();
        let follows = skin::bind(&tree, part, &names);
        skins.views.insert(
            entity,
            View {
                part,
                file: file.0.clone(),
                model,
                drawn,
                joints: joint_list,
                slots,
                far: false,
                rig: skin::Rig::new(&tree, &follows),
                follows,
                now: Vec::new(),
                rest,
                reaches,
                tag: None,
                shadow: true,
                scale,
                lift,
                mesh,
                level: 0,
                bound: bound(&tree, part),
            },
        );
    }

    let camera = cameras.iter().next();
    let eye = camera
        .filter(|_| quality.as_ref().is_some_and(|q| q.lean()))
        .map(|(t, ..)| crate::thin::Eye::new(iv(t.translation()), iv(*t.forward())));
    let looking =
        camera.map(|(t, c, lens)| (t.translation(), crate::view::detail_scale(c, lens, quality.as_deref())));
    let turn = skins.frame % 60;
    let mut hide: Vec<Entity> = Vec::new();
    for (entity, view) in skins.views.iter_mut() {
        let now = bound(&tree, view.part);
        if view.bound != now || entity.to_bits() % 60 == turn {
            let names: Vec<String> = view.model.bones.iter().map(|(n, _)| n.clone()).collect();
            let follows = skin::bind(&tree, view.part, &names);
            let rig = skin::Rig::new(&tree, &follows);
            if !rig.same_as(&view.rig) {
                view.rig = rig;
            }
            view.follows = follows;
            view.bound = now;
            let lift = skin::layer_lift(&tree, view.part).unwrap_or(0.0);
            if lift != view.lift
                && let Some(mut m) = meshes.get_mut(&view.mesh)
            {
                view.lift = lift;
                *m = view.model.to_mesh_at(view.scale, lift, view.level);
                let map = if view.far { &view.slots.far } else { &view.slots.near };
                m.insert_attribute(
                    Mesh::ATTRIBUTE_JOINT_INDEX,
                    VertexAttributeValues::Uint16x4(view.model.joints_for(map)),
                );
                view.reaches = view.model.reaches(&view.rest, view.scale, lift);
            }
        }
        let Ok((_, _, appearance, transform, _)) = parts.get(*entity) else { continue };
        let appearance = *appearance;
        let mut refold = false;
        if let Some((at, scale)) = looking {
            let ratio = at.distance(transform.translation) * scale / transform.scale.max_element().max(0.1);
            let level = level_for(ratio, view.model.rough.len(), view.level);
            if level != view.level
                && let Some(mut m) = meshes.get_mut(&view.mesh)
            {
                view.level = level;
                m.insert_indices(Indices::U32(view.model.level(level).to_vec()));
            }
            let far = eye.is_some() && level_for(ratio, 1, usize::from(view.far)) == 1;
            if far != view.far
                && view.slots.near != view.slots.far
                && let Some(mut m) = meshes.get_mut(&view.mesh)
            {
                view.far = far;
                let map = if far { &view.slots.far } else { &view.slots.near };
                m.insert_attribute(
                    Mesh::ATTRIBUTE_JOINT_INDEX,
                    VertexAttributeValues::Uint16x4(view.model.joints_for(map)),
                );
                view.rig.forget();
                refold = true;
            }
        }
        let part_cf = cframe_of(transform);
        let part_at = |id: InstanceId| -> Option<CFrame> {
            let e = entities.0.get(&id)?;
            parts.get(*e).ok().map(|(_, _, _, t, _)| cframe_of(t))
        };
        let due = refold
            || eye.is_none_or(|e| {
                crate::thin::due(skins.frame, entity.to_bits(), e.every(part_cf.pos, 4.0))
                    || view.now.is_empty()
            });
        if due && view.rig.pose(&tree, part_cf, &view.rest, &part_at, &mut view.now) {
            let (mut lo, mut hi) = (Vec3::INFINITY, Vec3::NEG_INFINITY);
            for (cf, reach) in view.now.iter().zip(&view.reaches) {
                if *reach > 0.0 {
                    lo = lo.min(pv(cf.pos) - *reach);
                    hi = hi.max(pv(cf.pos) + *reach);
                }
            }
            for (i, (j, b)) in view.joints.iter().zip(&view.slots.bones).enumerate() {
                if view.far && !view.slots.far_used[i] {
                    continue;
                }
                let Some(cf) = view.now.get(*b as usize) else { continue };
                if let Ok((mut t, mut g)) = joints.get_mut(*j) {
                    let fresh = to_transform(*cf);
                    t.set_if_neq(fresh);
                    g.set_if_neq(GlobalTransform::from(fresh));
                }
            }
            match drawn.get_mut(view.drawn) {
                Ok((_, _, mut aabb)) if lo.is_finite() && hi.is_finite() => {
                    *aabb = Aabb::from_min_max(lo, hi);
                }
                Ok(_) => {}
                Err(_) => view.rig.forget(),
            }
        }
        let layered = view.lift > 0.0;
        let shown = appearance.transparency < 0.999;
        if !layered && shown {
            for f in &view.follows {
                if let Follow::Part(p) = f
                    && let Some(e) = entities.0.get(p)
                {
                    hide.push(*e);
                }
            }
        }
        hide.push(*entity);
        let (base, tag) =
            part_materials.get(*entity).map(|(m, t)| (m.0.clone(), t.cloned())).unwrap_or_default();
        if let Ok((mut m, mut v, _)) = drawn.get_mut(view.drawn) {
            if m.0 != base {
                m.0 = base;
            }
            let wanted = if shown { Visibility::Inherited } else { Visibility::Hidden };
            v.set_if_neq(wanted);
        }
        if view.tag != tag {
            match &tag {
                Some(tag) => commands.entity(view.drawn).insert(tag.clone()),
                None => commands.entity(view.drawn).remove::<bevy::mesh::MeshTag>(),
            };
            view.tag = tag;
        }
        if view.shadow != appearance.shadow {
            view.shadow = appearance.shadow;
            if view.shadow {
                commands.entity(view.drawn).remove::<bevy::light::NotShadowCaster>();
            } else {
                commands.entity(view.drawn).insert(bevy::light::NotShadowCaster);
            }
        }
    }
    for e in hide {
        if let Ok((_, _, _, _, mut v)) = parts.get_mut(e) {
            v.set_if_neq(Visibility::Hidden);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn far_skins_use_rougher_levels() {
        assert_eq!(level_for(5.0, 2, 0), 0);
        assert_eq!(level_for(20.0, 2, 0), 1);
        assert_eq!(level_for(100.0, 2, 0), 2);
        assert_eq!(level_for(100.0, 1, 0), 1);
        assert_eq!(level_for(15.5, 2, 0), 0);
        assert_eq!(level_for(14.0, 2, 1), 1);
        assert_eq!(level_for(13.0, 2, 1), 0);
    }

    #[test]
    fn rough_levels_come_from_the_file() {
        let model = SkinModel {
            positions: vec![Vec3::ZERO; 4],
            normals: vec![Vec3::Y; 4],
            uvs: vec![[0.0; 2]; 4],
            joints: vec![[0; 4]; 4],
            weights: vec![[1.0, 0.0, 0.0, 0.0]; 4],
            indices: vec![0, 1, 2, 1, 2, 3],
            rough: vec![vec![0, 1, 3]],
            bones: vec![("Root".into(), CFrame::IDENTITY)],
            parents: vec![None],
            size: Vec3::ONE,
        };
        assert_eq!(model.level(0).len(), 6);
        assert_eq!(model.level(1), [0, 1, 3]);
        assert_eq!(model.level(5).len(), 3);
        let mesh = model.to_mesh_at(Vec3::ONE, 0.0, 1);
        assert_eq!(mesh.indices().map(|i| i.len()), Some(3));
    }

    #[test]
    fn far_skins_fold_small_bones_and_drop_unused_ones() {
        let at = |x: f32| CFrame::new(iv(Vec3::new(x, 0.0, 0.0)), Rotation::IDENTITY);
        let model = SkinModel {
            positions: vec![Vec3::new(-1.0, 0.0, 0.0), Vec3::new(1.0, 1.0, 0.0), Vec3::new(1.6, 0.0, 0.0)],
            normals: vec![Vec3::Y; 3],
            uvs: vec![[0.0; 2]; 3],
            joints: vec![[0; 4], [1, 0, 0, 0], [2, 0, 0, 0]],
            weights: vec![[1.0, 0.0, 0.0, 0.0]; 3],
            indices: vec![0, 1, 2],
            rough: vec![],
            bones: vec![
                ("Root".into(), at(0.0)),
                ("Arm".into(), at(1.0)),
                ("Finger".into(), at(1.5)),
                ("Spare".into(), at(0.0)),
            ],
            parents: vec![None, Some(0), Some(1), Some(0)],
            size: Vec3::splat(4.0),
        };
        let rest = model.rest(Vec3::ONE);
        let slots = model.slots(&model.reaches(&rest, Vec3::ONE, 0.0), Vec3::ONE);
        assert_eq!(slots.bones, [0, 1, 2]);
        assert_eq!(slots.near, [0, 1, 2, 0]);
        assert_eq!(slots.far, [0, 1, 1, 0]);
        assert_eq!(slots.far_used, [true, true, false]);
        assert_eq!(model.joints_for(&slots.far)[2], [1, 0, 0, 0]);
    }
}
