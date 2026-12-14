//! Far models drawn as one picture each.

use std::any::TypeId;
use std::f32::consts::TAU;
use std::sync::atomic::{AtomicUsize, Ordering};

use bevy::camera::visibility::{
    RenderLayers, VisibilitySystems, VisibleEntities, check_visibility_cpu_culling,
};
use bevy::camera::{ClearColorConfig, RenderTarget, ScalingMode};
use bevy::core_pipeline::tonemapping::Tonemapping;
use bevy::light::{NotShadowCaster, NotShadowReceiver};
use bevy::prelude::*;
use bevy::render::render_resource::TextureFormat;
use playlibre_instance::{ClassKind, InstanceId, InstanceTree};

use crate::clusters::Cluster;
use crate::view::{
    CameraRig, EngineState, PartAppearance, PartEntities, PartLink, PartMeshFile, PartMeshTexture,
    PartSurface,
};

type FastMap<K, V> = bevy::platform::collections::HashMap<K, V>;
type FastSet<K> = bevy::platform::collections::HashSet<K>;

const VIEWS: usize = 8;
const SIDE: u32 = 64;
const LAYER: usize = 7;
const MIN_PARTS: usize = 8;
const MAX_RADIUS: f32 = 64.0;
const FAR: f32 = 30.0;
const MIN_AWAY: f32 = 150.0;
const CALM_FRAMES: u32 = 120;
const GATHER_EVERY: u32 = 60;
const SHOT_FRAMES: u32 = 4;
const MOST: usize = 400;

static COUNTS: [AtomicUsize; 2] = [const { AtomicUsize::new(0) }; 2];

pub(crate) fn counts() -> (usize, usize) {
    (COUNTS[0].load(Ordering::Relaxed), COUNTS[1].load(Ordering::Relaxed))
}

#[derive(Component)]
pub(crate) struct ShotCamera;

#[derive(Resource, Default)]
pub(crate) struct Impostors {
    frame: u32,
    calm_since: FastMap<Entity, u32>,
    group_of: FastMap<Entity, InstanceId>,
    regrouped: Vec<Entity>,
    groups: FastMap<InstanceId, Group>,
    shot: Option<Shot>,
    hidden: FastSet<Entity>,
    quad: Option<Handle<Mesh>>,
}

impl Impostors {
    pub(crate) fn group_of(&self, part: Entity) -> Option<InstanceId> {
        self.group_of.get(&part).copied()
    }

    pub(crate) fn take_regrouped(&mut self) -> Vec<Entity> {
        std::mem::take(&mut self.regrouped)
    }
}

struct Group {
    members: Vec<Entity>,
    center: Vec3,
    radius: f32,
    picture: Option<Picture>,
    shown: bool,
}

struct Picture {
    entity: Entity,
    materials: Vec<Handle<StandardMaterial>>,
    view: usize,
}

struct Shot {
    group: InstanceId,
    members: Vec<Entity>,
    entities: Vec<Entity>,
    images: Vec<Handle<Image>>,
    at: u32,
}

pub(crate) fn build(app: &mut App) {
    app.init_resource::<Impostors>().add_systems(
        PostUpdate,
        leave_out.in_set(VisibilitySystems::CheckVisibility).after(check_visibility_cpu_culling),
    );
}

type Changes = Or<(
    Changed<Transform>,
    Changed<MeshMaterial3d<StandardMaterial>>,
    Changed<PartAppearance>,
    Changed<PartMeshFile>,
    Changed<PartMeshTexture>,
    Changed<PartSurface>,
)>;

type PartItem = (
    &'static GlobalTransform,
    &'static Mesh3d,
    &'static MeshMaterial3d<StandardMaterial>,
    &'static PartAppearance,
    Has<crate::surfaces::SurfaceShown>,
    Option<&'static bevy::mesh::MeshTag>,
);

#[allow(clippy::too_many_arguments)]
pub(crate) fn update(
    mut commands: Commands,
    engine: NonSend<EngineState>,
    entities: Res<PartEntities>,
    mut state: ResMut<Impostors>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut images: ResMut<Assets<Image>>,
    mut removed: RemovedComponents<PartLink>,
    changed: Query<Entity, (With<PartLink>, Changes)>,
    remeshed: Query<Entity, (With<PartLink>, Changed<Mesh3d>)>,
    parts: Query<PartItem, With<PartLink>>,
    clusters: Query<(Entity, &Cluster)>,
    eyes: Query<&GlobalTransform, With<CameraRig>>,
    mut pictures: Query<
        (&mut Transform, &mut MeshMaterial3d<StandardMaterial>, &mut Visibility),
        Without<PartLink>,
    >,
) {
    let state = &mut *state;
    state.frame = state.frame.wrapping_add(1);
    let frame = state.frame;

    let mut spoiled: Vec<InstanceId> = Vec::new();
    for gone in removed.read() {
        state.calm_since.remove(&gone);
        if let Some(group) = state.group_of.remove(&gone) {
            spoiled.push(group);
        }
    }
    for part in &changed {
        state.calm_since.insert(part, frame);
        if let Some(group) = state.group_of.get(&part) {
            spoiled.push(*group);
        }
    }
    for part in &remeshed {
        state.calm_since.insert(part, frame);
    }
    for group in spoiled {
        if let Some(group) = state.groups.get_mut(&group) {
            forget(&mut commands, group);
        }
        if state.shot.as_ref().is_some_and(|s| s.group == group) {
            end_shot(&mut commands, state);
        }
    }

    if frame.is_multiple_of(GATHER_EVERY) {
        gather(&mut commands, state, &engine.tree.borrow(), &entities, &parts);
    }

    if let Some(shot) = &state.shot
        && frame.wrapping_sub(shot.at) >= SHOT_FRAMES
    {
        let group = shot.group;
        let shot_images = shot.images.clone();
        let members = shot.members.clone();
        end_shot(&mut commands, state);
        if let Some(found) = state.groups.get_mut(&group)
            && found.members == members
        {
            let quad = state.quad.get_or_insert_with(|| meshes.add(quad_mesh())).clone();
            let materials: Vec<_> = shot_images
                .into_iter()
                .map(|image| {
                    materials.add(StandardMaterial {
                        base_color_texture: Some(image),
                        alpha_mode: AlphaMode::Mask(0.5),
                        perceptual_roughness: 1.0,
                        reflectance: 0.1,
                        ..default()
                    })
                })
                .collect();
            let entity = commands
                .spawn((
                    Mesh3d(quad),
                    MeshMaterial3d(materials[0].clone()),
                    Transform::from_translation(found.center),
                    Visibility::Hidden,
                    NotShadowCaster,
                    NotShadowReceiver,
                ))
                .id();
            found.picture = Some(Picture { entity, materials, view: 0 });
        }
    }

    let Some(eye) = eyes.iter().next().map(GlobalTransform::translation) else {
        return;
    };
    let mut pictured = 0;
    let mut nearest: Option<(f32, InstanceId)> = None;
    let mut shown_groups: FastSet<InstanceId> = FastSet::default();
    state.hidden.clear();
    for (id, group) in &mut state.groups {
        let away = eye.distance(group.center);
        let switch = (group.radius * FAR).max(MIN_AWAY);
        let Some(picture) = &mut group.picture else {
            if state.shot.is_none()
                && away > switch * 0.75
                && nearest.is_none_or(|(d, _)| away < d)
                && group
                    .members
                    .iter()
                    .all(|m| frame.wrapping_sub(state.calm_since.get(m).copied().unwrap_or(0)) >= CALM_FRAMES)
            {
                nearest = Some((away, *id));
            }
            continue;
        };
        pictured += 1;
        group.shown = away > switch || (group.shown && away > switch * 0.9);
        let Ok((mut transform, mut material, mut visibility)) = pictures.get_mut(picture.entity) else {
            continue;
        };
        if !group.shown {
            if *visibility != Visibility::Hidden {
                *visibility = Visibility::Hidden;
            }
            continue;
        }
        shown_groups.insert(*id);
        state.hidden.extend(group.members.iter().copied());
        let to = eye - group.center;
        let yaw = to.x.atan2(to.z);
        let view = ((yaw / (TAU / VIEWS as f32)).round() as i32).rem_euclid(VIEWS as i32) as usize;
        if picture.view != view || material.0 != picture.materials[view] {
            picture.view = view;
            material.0 = picture.materials[view].clone();
        }
        let side = group.radius * 2.0;
        *transform = Transform {
            translation: group.center,
            rotation: Quat::from_rotation_y(yaw),
            scale: Vec3::new(side, side, 1.0),
        };
        if *visibility != Visibility::Visible {
            *visibility = Visibility::Visible;
        }
    }
    if !shown_groups.is_empty() {
        for (entity, cluster) in &clusters {
            if cluster.group().is_some_and(|g| shown_groups.contains(&g)) {
                state.hidden.insert(entity);
            }
        }
    }
    if let Some((_, id)) = nearest
        && pictured < MOST
    {
        start_shot(&mut commands, state, id, &parts, &mut materials, &mut images);
    }
    COUNTS[0].store(pictured, Ordering::Relaxed);
    COUNTS[1].store(shown_groups.len(), Ordering::Relaxed);
}

fn forget(commands: &mut Commands, group: &mut Group) {
    if let Some(picture) = group.picture.take() {
        commands.entity(picture.entity).despawn();
    }
    group.shown = false;
}

fn end_shot(commands: &mut Commands, state: &mut Impostors) {
    if let Some(shot) = state.shot.take() {
        for entity in shot.entities {
            commands.entity(entity).despawn();
        }
    }
}

fn start_shot(
    commands: &mut Commands,
    state: &mut Impostors,
    id: InstanceId,
    parts: &Query<PartItem, With<PartLink>>,
    materials: &mut Assets<StandardMaterial>,
    images: &mut Assets<Image>,
) {
    let Some(group) = state.groups.get(&id) else {
        return;
    };
    let layer = RenderLayers::layer(LAYER);
    let mut entities = Vec::new();
    let mut unlit: FastMap<AssetId<StandardMaterial>, Handle<StandardMaterial>> = FastMap::default();
    for member in &group.members {
        let Ok((transform, mesh, material, look, _, tag)) = parts.get(*member) else {
            continue;
        };
        if look.transparency >= 1.0 {
            continue;
        }
        let flat = unlit
            .entry(material.0.id())
            .or_insert_with(|| {
                let mut copy = materials.get(&material.0).cloned().unwrap_or_default();
                copy.unlit = true;
                materials.add(copy)
            })
            .clone();
        let mut shot = commands.spawn((
            Mesh3d(mesh.0.clone()),
            MeshMaterial3d(flat),
            transform.compute_transform(),
            layer.clone(),
            NotShadowCaster,
            NotShadowReceiver,
        ));
        if let Some(tag) = tag {
            shot.insert(tag.clone());
        }
        entities.push(shot.id());
    }
    let side = group.radius * 2.0;
    let mut shot_images = Vec::with_capacity(VIEWS);
    for k in 0..VIEWS {
        let image = images.add(Image::new_target_texture(SIDE, SIDE, TextureFormat::Rgba8UnormSrgb, None));
        let angle = k as f32 * TAU / VIEWS as f32;
        let from = group.center + Vec3::new(angle.sin(), 0.0, angle.cos()) * (group.radius + 1.0);
        entities.push(
            commands
                .spawn((
                    Camera3d::default(),
                    Camera {
                        order: -20 - k as isize,
                        clear_color: ClearColorConfig::Custom(Color::NONE),
                        ..default()
                    },
                    RenderTarget::Image(image.clone().into()),
                    Projection::Orthographic(OrthographicProjection {
                        scaling_mode: ScalingMode::Fixed { width: side, height: side },
                        near: 0.0,
                        far: side + 2.0,
                        ..OrthographicProjection::default_3d()
                    }),
                    Msaa::Off,
                    Tonemapping::None,
                    bevy::core_pipeline::tonemapping::DebandDither::Disabled,
                    layer.clone(),
                    ShotCamera,
                    Transform::from_translation(from).looking_at(group.center, Vec3::Y),
                ))
                .id(),
        );
        shot_images.push(image);
    }
    state.shot = Some(Shot {
        group: id,
        members: group.members.clone(),
        entities,
        images: shot_images,
        at: state.frame,
    });
}

fn gather(
    commands: &mut Commands,
    state: &mut Impostors,
    tree: &InstanceTree,
    entities: &PartEntities,
    parts: &Query<PartItem, With<PartLink>>,
) {
    struct Stats {
        count: usize,
        min: Vec3,
        max: Vec3,
        unfit: bool,
    }
    let mut chains: FastMap<InstanceId, Vec<InstanceId>> = FastMap::default();
    let mut stats: FastMap<InstanceId, Stats> = FastMap::default();
    let mut found: Vec<(Entity, Vec<InstanceId>)> = Vec::new();
    for (&id, &entity) in &entities.0 {
        let Ok((transform, _, _, _, surfaced, _)) = parts.get(entity) else {
            continue;
        };
        let Ok(Some(parent)) = tree.parent(id) else {
            continue;
        };
        let chain = models_above(tree, parent, &mut chains);
        if chain.is_empty() {
            continue;
        }
        let t = transform.compute_transform();
        let reach = Vec3::splat(0.5 * t.scale.length());
        for model in &chain {
            let s = stats.entry(*model).or_insert_with(|| Stats {
                count: 0,
                min: Vec3::INFINITY,
                max: Vec3::NEG_INFINITY,
                unfit: tree.find_first_child_of_class(*model, ClassKind::Humanoid).ok().flatten().is_some(),
            });
            s.count += 1;
            s.min = s.min.min(t.translation - reach);
            s.max = s.max.max(t.translation + reach);
            s.unfit |= surfaced;
        }
        found.push((entity, chain));
    }
    let fits = |s: &Stats| !s.unfit && s.count >= MIN_PARTS && (s.max - s.min).length() * 0.5 <= MAX_RADIUS;
    let mut group_of: FastMap<Entity, InstanceId> = FastMap::default();
    let mut members: FastMap<InstanceId, Vec<Entity>> = FastMap::default();
    for (entity, chain) in found {
        if let Some(model) = chain.iter().rev().find(|m| stats.get(*m).is_some_and(fits)) {
            group_of.insert(entity, *model);
            members.entry(*model).or_default().push(entity);
        }
    }
    for (entity, group) in &state.group_of {
        if group_of.get(entity) != Some(group) {
            state.regrouped.push(*entity);
        }
    }
    for entity in group_of.keys() {
        if !state.group_of.contains_key(entity) {
            state.regrouped.push(*entity);
        }
    }
    state.group_of = group_of;

    let mut old = std::mem::take(&mut state.groups);
    for (id, mut list) in members {
        list.sort_unstable();
        let Some(s) = stats.get(&id) else {
            continue;
        };
        let center = (s.min + s.max) * 0.5;
        let radius = ((s.max - s.min).length() * 0.5).max(0.5);
        let group = match old.remove(&id) {
            Some(mut kept) if kept.members == list && kept.center.distance(center) < 0.01 => {
                kept.radius = radius;
                kept
            }
            Some(mut stale) => {
                forget(commands, &mut stale);
                Group { members: list, center, radius, picture: None, shown: false }
            }
            None => Group { members: list, center, radius, picture: None, shown: false },
        };
        state.groups.insert(id, group);
    }
    for (id, mut gone) in old {
        forget(commands, &mut gone);
        if state.shot.as_ref().is_some_and(|s| s.group == id) {
            end_shot(commands, state);
        }
    }
    state.calm_since.retain(|e, _| state.group_of.contains_key(e));
}

fn models_above(
    tree: &InstanceTree,
    at: InstanceId,
    memo: &mut FastMap<InstanceId, Vec<InstanceId>>,
) -> Vec<InstanceId> {
    if let Some(chain) = memo.get(&at) {
        return chain.clone();
    }
    let chain = match tree.class(at) {
        Ok(ClassKind::Workspace) | Err(_) => Vec::new(),
        Ok(class) => {
            let mut chain = Vec::new();
            if class == ClassKind::Model {
                chain.push(at);
            }
            if let Ok(Some(parent)) = tree.parent(at) {
                chain.extend(models_above(tree, parent, memo));
            }
            chain
        }
    };
    memo.insert(at, chain.clone());
    chain
}

fn quad_mesh() -> Mesh {
    let mut mesh = Mesh::from(Rectangle::new(1.0, 1.0));
    let up = Vec3::new(0.0, 0.5, 1.0).normalize().to_array();
    mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, vec![up; 4]);
    mesh
}

fn leave_out(state: Res<Impostors>, mut cameras: Query<&mut VisibleEntities, With<CameraRig>>) {
    if state.hidden.is_empty() {
        return;
    }
    for mut visible in &mut cameras {
        visible.get_mut(TypeId::of::<Mesh3d>()).retain(|e| !state.hidden.contains(e));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parts_go_with_their_outermost_small_model() {
        let mut tree = InstanceTree::new();
        let ws = tree.workspace();
        let town = tree.create(ClassKind::Model, "Town").unwrap();
        tree.set_parent(town, Some(ws)).unwrap();
        let house = tree.create(ClassKind::Model, "House").unwrap();
        tree.set_parent(house, Some(town)).unwrap();
        let folder = tree.create(ClassKind::Folder, "Bits").unwrap();
        tree.set_parent(folder, Some(house)).unwrap();
        let mut memo = FastMap::default();
        assert_eq!(models_above(&tree, folder, &mut memo), vec![house, town]);
        assert_eq!(models_above(&tree, ws, &mut memo), Vec::<InstanceId>::new());
    }
}
