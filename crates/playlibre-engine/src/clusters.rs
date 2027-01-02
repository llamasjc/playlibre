//! Parts that keep still are drawn merged, like the reference platform's clusters.
//!
//! A big map has tens of thousands of parts, and every one drawn on its own
//! costs the CPU and the graphics driver a little each frame. The reference platform merges
//! parts that don't move into one mesh per area; this does the same: once a
//! part has kept still for a while, it joins a merged mesh with the other
//! still parts near it of the same surface material and see-through-ness, whatever their colour
//! or size (the colour goes on each corner of the mesh and the texture's
//! scale into its texture coordinates), and its own entity is hidden. When
//! any part of a cluster moves or changes, the cluster breaks up at once
//! (its parts draw on their own again) and forms again once they are still.

use bevy::asset::RenderAssetUsages;
use bevy::camera::primitives::Aabb;
use bevy::ecs::entity::{EntityHashMap, EntityHashSet};
use bevy::math::{Affine3A, DMat2, DVec2};
use bevy::mesh::{Indices, PrimitiveTopology, VertexAttributeValues};
use bevy::prelude::*;
use bevy::tasks::{AsyncComputeTaskPool, Task, block_on, poll_once};
use playlibre_instance::Material;
use std::sync::Arc;

use crate::part_changes::{ANCHOR, FILE, LOOK, MATERIAL, MESH, PICTURE, PLACE, PartChanges, SHAPE, SURFACE};
use crate::view::{
    MaterialTextures, PartAnchored, PartAppearance, PartLink, PartMeshFile, PartMeshTexture, TEXTURE_STUDS,
    face_size, material_for, visibility_for,
};

type FastMap<K, V> = bevy::platform::collections::HashMap<K, V>;

/// The side of the cube a cluster covers, in studs.
const CELL: f32 = 64.0;
const ANCHORED_CELL: f32 = 256.0;
const SHADOW_CELL: f32 = 64.0;
/// Frames a part keeps still before it joins a cluster.
const CALM_FRAMES: u32 = 90;
const ANCHORED_CALM_FRAMES: u32 = 20;
const MAX_MEMBERS: usize = 4096;
/// How often still parts are gathered into clusters, in frames.
const CHECK_EVERY: u32 = 30;
/// Parts whose mesh has more corners than this keep their own (shared) mesh.
const MAX_VERTICES: usize = 200;
/// A group needs this many parts to be worth merging.
const MIN_MEMBERS: usize = 3;
/// Newcomers that are less than one in this many of a cluster's parts don't
/// have it merged again until it is `WAIT_FRAMES` old.
const FEW: usize = 20;
const WAIT_FRAMES: u32 = 300;
/// The other parts of a cluster that breaks up are merged again at once,
/// unless it was younger than this: then something in it keeps changing.
const SETTLED_FRAMES: u32 = 60;
/// At most this many parts are merged in one check, so a big map clusters
/// over a few frames instead of in one long one.
const BUDGET: usize = 6000;
/// Handing parts over to be merged stops for the frame after this long (the
/// rest goes on next frame).
const MERGE_TIME: std::time::Duration = std::time::Duration::from_micros(300);
/// Frames a cluster stays hidden before it is despawned: despawning one
/// that was still drawn made the other clusters blink out for a frame.
const RETIRE_FRAMES: u32 = 3;
/// A new cluster stays hidden, its parts (or the cluster it replaces)
/// drawn instead, until the graphics card has its mesh, then takes over in
/// one frame: hiding the parts at once made whole areas blink out, and
/// drawing both made them flicker as the two fought. It takes over after
/// this many frames however things stand.
const SWAP_FRAMES: u32 = 30;
const PARK_FRAMES: u32 = 3;

static COUNTS: [std::sync::atomic::AtomicUsize; 3] = [const { std::sync::atomic::AtomicUsize::new(0) }; 3];

/// Parts in the view, parts merged, clusters.
pub(crate) fn counts() -> (usize, usize, usize) {
    let get = |i: usize| COUNTS[i].load(std::sync::atomic::Ordering::Relaxed);
    (get(0), get(1), get(2))
}

static CHURN: [std::sync::atomic::AtomicUsize; 2] = [const { std::sync::atomic::AtomicUsize::new(0) }; 2];

/// Clusters formed and broken up since the last call.
pub(crate) fn take_churn() -> (usize, usize) {
    let take = |i: usize| CHURN[i].swap(0, std::sync::atomic::Ordering::Relaxed);
    (take(0), take(1))
}

/// A surface: the material, how shiny (rounded), whether it casts a
/// shadow, and how see-through it is (rounded).
type Surface = (Material, u16, bool, u16);
type Key = (IVec3, bool, u16, Surface);

fn surface(look: &PartAppearance) -> Option<Surface> {
    // Parts whose glow or look depends on their colour keep their own material.
    let own = matches!(look.material, Material::CrackedLava | Material::ForceField | Material::Glass);
    let round = |x: f32| (x.clamp(0.0, 1.0) * 100.0).round() as u16;
    (!own).then(|| (look.material, round(look.reflectance), look.shadow, round(look.transparency)))
}

#[derive(Component)]
pub struct InCluster;

pub(crate) type Seen = bevy::ecs::query::Allow<InCluster>;
pub(crate) type Parts = (With<PartLink>, Seen);

/// A merged mesh standing in for its member parts.
#[derive(Component)]
pub struct Cluster {
    key: Key,
    members: Vec<Entity>,
    /// The frame it was made.
    formed: u32,
}

/// How long a part has kept still.
#[derive(Clone, Copy, Default)]
struct Calm {
    /// The frame it last changed.
    since: u32,
    /// How many times it broke its cluster (restless parts wait longer).
    restless: u32,
    anchored: bool,
}

#[derive(Resource, Default)]
pub(crate) struct Clusters {
    /// Counted 60 times a second (see [`Beat`](crate::beat::Beat)).
    frame: u32,
    calm: EntityHashMap<Calm>,
    member_of: EntityHashMap<Entity>,
    by_key: FastMap<Key, Entity>,
    /// A white material for each surface; the parts' colours are on the mesh.
    materials: FastMap<Surface, Handle<StandardMaterial>>,
    plain: Option<Handle<StandardMaterial>>,
    /// Parts whose visibility something else looks after.
    kept_apart: Vec<Entity>,
    /// New clusters still showing alongside their parts, with the cluster
    /// each replaces and the frame they take over.
    swaps: Vec<Swap>,
    /// Clusters hidden and waiting to be despawned, with the frame they go.
    retired: Vec<(Entity, u32)>,
    hidden: Vec<(Entity, u32)>,
    /// The parts not in a cluster: few of them, once a map has settled.
    loose: EntityHashSet,
    /// The ones being looked over for clusters, and how far it got.
    looking: Vec<Entity>,
    look_at: usize,
    /// The corners and triangles of the meshes parts are merged from.
    sources: FastMap<AssetId<Mesh>, Arc<Source>>,
    /// Still parts found so far by area and surface.
    groups: FastMap<Key, Vec<Entity>>,
    /// Groups found last time round, waiting to be merged.
    ready: Vec<(Key, Vec<Entity>)>,
    /// The parts whose sides hid some of a cluster's, by cluster, and the
    /// other way round: a change to one breaks the cluster up.
    leans: EntityHashMap<Vec<Entity>>,
    leaners: EntityHashMap<Vec<Entity>>,
    /// Solid blocks that joined clusters, by area, for hiding other
    /// clusters' sides against.
    solid: FastMap<IVec3, EntityHashMap<(Transform, Vec3, Vec3)>>,
}

struct Swap {
    cluster: Entity,
    old: Option<Entity>,
    stage: Stage,
}

/// How far a new cluster is.
enum Stage {
    /// Its mesh is being put together, away from the frame: a big cluster
    /// takes several milliseconds. The material is for when it's done.
    /// (Dropping the task, when a part of it changes, calls it off.)
    Merging(Task<Option<Merged>>, Handle<StandardMaterial>),
    /// On its way to the graphics card, waited for until this frame.
    Sending(AssetId<Mesh>, u32),
}

impl Clusters {
    /// Keeps a part out of clusters for a good while: something else shows
    /// and hides it.
    pub(crate) fn keep_apart(&mut self, part: Entity) {
        self.kept_apart.push(part);
    }

    pub(crate) fn merged(&self, part: Entity) -> bool {
        self.member_of.contains_key(&part)
    }
}

/// Any change to how a part is drawn.
const CHANGES: u16 = PLACE | MESH | MATERIAL | LOOK | SHAPE | FILE | PICTURE | SURFACE | ANCHOR;

type PartView<'a> = (
    &'a Transform,
    &'a Mesh3d,
    &'a PartAppearance,
    &'a PartMeshFile,
    &'a PartMeshTexture,
    &'a mut Visibility,
    Has<PartAnchored>,
    Has<InCluster>,
);

#[allow(clippy::too_many_arguments)]
pub(crate) fn cluster_parts(
    mut commands: Commands,
    mut state: ResMut<Clusters>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    textures: Res<MaterialTextures>,
    part_meshes: Option<Res<crate::view::PartMeshes>>,
    surfaced: Query<(), With<crate::surfaces::SurfaceShown>>,
    mut removed: RemovedComponents<PartLink>,
    mut parts: Query<PartView, Parts>,
    changes: Res<PartChanges>,
    clusters: Query<&Cluster>,
    mut shown: Query<&mut Visibility, (With<Cluster>, Without<PartLink>)>,
    ready: Res<crate::ready::MeshesReady>,
    beat: Res<crate::beat::Beat>,
) {
    let _timed = crate::view::TimedSync::merging();
    let state = &mut *state;
    state.frame = state.frame.wrapping_add(u32::from(beat.due()));
    let frame = state.frame;
    let mut broken: Vec<Entity> = Vec::new();
    let mut touched: Vec<Entity> = Vec::new();
    for gone in removed.read() {
        touched.push(gone);
        state.calm.remove(&gone);
        state.loose.remove(&gone);
        if let Some(cluster) = state.member_of.remove(&gone) {
            broken.push(cluster);
        }
    }
    for entity in changes.of(CHANGES) {
        touched.push(entity);
        let Ok((.., anchored, _)) = parts.get(entity) else { continue };
        let member = state.member_of.get(&entity);
        let calm = state.calm.entry(entity).or_default();
        calm.anchored = anchored;
        let again = calm.since == frame; // (In the list twice.)
        calm.since = frame;
        match member {
            Some(_) if again => {}
            Some(cluster) => {
                calm.restless += 1;
                broken.push(*cluster);
            }
            None => {
                state.loose.insert(entity);
            }
        }
    }
    for entity in std::mem::take(&mut state.kept_apart) {
        touched.push(entity);
        // Shown or hidden by something else (first person): it draws on its own.
        let calm = state.calm.entry(entity).or_default();
        calm.since = frame;
        calm.restless += 10;
        if let Some(cluster) = state.member_of.get(&entity) {
            broken.push(*cluster);
        }
    }
    for entity in touched {
        for cluster in state.leaners.get(&entity).into_iter().flatten() {
            if clusters.get(*cluster).is_ok_and(|c| state.by_key.get(&c.key) == Some(cluster)) {
                broken.push(*cluster);
            }
        }
    }
    broken.sort_unstable();
    broken.dedup();
    for cluster in broken {
        dissolve(&mut commands, state, &mut parts, &clusters, &ready, cluster);
    }

    let mut due: Vec<Swap> = Vec::new();
    for mut swap in std::mem::take(&mut state.swaps) {
        if let Stage::Merging(task, material) = &mut swap.stage {
            if !task.is_finished() {
                state.swaps.push(swap);
                continue;
            }
            let Some((mesh, aabb, pieces, far)) = block_on(poll_once(task)).flatten() else {
                // Nothing of it to draw: its parts stay as they are.
                let cluster = swap.cluster;
                state.swaps.push(swap);
                dissolve(&mut commands, state, &mut parts, &clusters, &ready, cluster);
                continue;
            };
            let mesh = meshes.add(mesh);
            let id = mesh.id();
            ready.ask(id);
            commands.entity(swap.cluster).insert((Mesh3d(mesh), MeshMaterial3d(material.clone()), aabb));
            if let Some(far) = far {
                commands.entity(swap.cluster).insert(far);
            }
            if pieces.len() > 1 {
                let plain =
                    state.plain.get_or_insert_with(|| materials.add(StandardMaterial::default())).clone();
                for (piece, aabb) in pieces {
                    commands.spawn((
                        Mesh3d(meshes.add(piece)),
                        MeshMaterial3d(plain.clone()),
                        aabb,
                        Transform::IDENTITY,
                        Visibility::Inherited,
                        bevy::camera::visibility::RenderLayers::layer(crate::view::SHADOW_LAYER),
                        ChildOf(swap.cluster),
                    ));
                }
                commands.entity(swap.cluster).insert(bevy::light::NotShadowCaster);
            }
            swap.stage = Stage::Sending(id, frame + SWAP_FRAMES);
            state.swaps.push(swap);
            continue;
        }
        match &swap.stage {
            Stage::Sending(mesh, at) if ready.take(*mesh) || frame >= *at => {
                ready.forget(*mesh);
                due.push(swap);
            }
            _ => state.swaps.push(swap),
        }
    }
    for swap in due {
        if let Ok(mut visibility) = shown.get_mut(swap.cluster) {
            *visibility = Visibility::Visible;
        }
        if let Ok(cluster) = clusters.get(swap.cluster) {
            for member in &cluster.members {
                if state.member_of.get(member) == Some(&swap.cluster)
                    && let Ok(mut item) = parts.get_mut(*member)
                {
                    *item.5 = Visibility::Hidden;
                    if !item.7 {
                        state.hidden.push((*member, frame + PARK_FRAMES));
                    }
                }
            }
        }
        if let Some(old) = swap.old {
            retire(&mut commands, state, old);
        }
    }
    let hidden = std::mem::take(&mut state.hidden);
    let mut parked = Vec::new();
    for (part, at) in hidden {
        if frame < at {
            state.hidden.push((part, at));
        } else if state.member_of.contains_key(&part)
            && parts.get(part).is_ok_and(|item| *item.5 == Visibility::Hidden)
        {
            parked.push(part);
        }
    }
    if !parked.is_empty() {
        // In one go, which is much quicker than one at a time.
        commands.queue(move |world: &mut World| {
            parked.retain(|part| world.get_entity(*part).is_ok());
            world.insert_batch(parked.into_iter().map(|part| (part, InCluster)));
        });
    }
    let retired = std::mem::take(&mut state.retired);
    for (old, at) in retired {
        if frame >= at {
            commands.entity(old).despawn();
            for part in state.leans.remove(&old).unwrap_or_default() {
                if let Some(list) = state.leaners.get_mut(&part) {
                    list.retain(|c| *c != old);
                    if list.is_empty() {
                        state.leaners.remove(&part);
                    }
                }
            }
        } else {
            state.retired.push((old, at));
        }
    }

    // New clusters are looked for at the same pace however fast frames come.
    if !beat.due() {
        count(state, &changes);
        return;
    }
    if state.look_at >= state.looking.len() {
        let groups = std::mem::take(&mut state.groups);
        state.ready.extend(groups);
        state.looking.clear();
        state.looking.extend(state.loose.iter().copied());
        state.look_at = 0;
    }
    let end = (state.look_at + state.looking.len() / CHECK_EVERY as usize + 1).min(state.looking.len());
    for i in state.look_at..end {
        let entity = state.looking[i];
        if state.member_of.contains_key(&entity) || !calm(state, entity, frame) {
            continue;
        }
        let Ok((transform, mesh, look, file, texture, visibility, anchored, _)) = parts.get(entity) else {
            continue;
        };
        let surface =
            surface(look).filter(|_| file.0.is_empty() && texture.0.is_empty() && !surfaced.contains(entity));
        let Some(surface) = surface else {
            // Never merged as it is; a change brings it back.
            state.loose.remove(&entity);
            continue;
        };
        if *visibility == Visibility::Hidden {
            continue;
        }
        if !meshes.get(&mesh.0).is_some_and(|m| m.count_vertices() <= MAX_VERTICES)
            || part_meshes.as_ref().is_some_and(|m| m.is_rough(&mesh.0))
        {
            continue;
        }
        let cell = cell(transform, anchored);
        let mut slot = 0;
        loop {
            let group = state.groups.entry((cell, anchored, slot, surface)).or_default();
            if group.len() < MAX_MEMBERS {
                group.push(entity);
                break;
            }
            slot += 1;
        }
    }
    state.look_at = end;

    let began = web_time::Instant::now();
    let mut done = 0;
    while done < BUDGET && (done == 0 || began.elapsed() < MERGE_TIME) {
        let Some((key, mut members)) = state.ready.pop() else {
            break;
        };
        // (Any of them may have changed since the group was put together.)
        members.retain(|m| {
            !state.member_of.contains_key(m)
                && calm(state, *m, frame)
                && !surfaced.contains(*m)
                && parts.get(*m).is_ok_and(|(place, _, look, file, texture, shown, anchored, _)| {
                    surface(look) == Some(key.3)
                        && file.0.is_empty()
                        && texture.0.is_empty()
                        && *shown != Visibility::Hidden
                        && (cell(place, anchored), anchored) == (key.0, key.1)
                })
        });
        if members.is_empty() {
            continue;
        }
        // Parts already merged here are merged again with the newcomers;
        // the old cluster stays until the new one takes over.
        let old = state.by_key.get(&key).copied();
        if let Some(old) = old {
            let Ok(cluster) = clusters.get(old) else {
                continue;
            };
            if state.swaps.iter().any(|s| s.cluster == old) {
                continue;
            }
            // A few newcomers to a big cluster wait for more to join them.
            let few = members.len() * FEW < cluster.members.len();
            if few && frame.wrapping_sub(cluster.formed) < WAIT_FRAMES {
                continue;
            }
            members.extend(cluster.members.iter().copied());
        } else if members.len() < MIN_MEMBERS {
            continue;
        }
        done += members.len();
        // A see-through wall shows the sides inside it.
        let hide_inner = key.3.3 == 0;
        let block = part_meshes.as_ref().map(|m| &m.block);
        let mut solid = Vec::new();
        let pieces = members.iter().filter_map(|m| {
            let (transform, mesh, look, _, _, _, anchored, _) = parts.get(*m).ok()?;
            let source = match state.sources.get(&mesh.0.id()) {
                Some(source) => source.clone(),
                None => {
                    let source = Arc::new(Source::of(meshes.get(&mesh.0)?)?);
                    state.sources.insert(mesh.0.id(), source.clone());
                    source
                }
            };
            let is_block = hide_inner && Some(&mesh.0) == block;
            if is_block && anchored && look.transparency == 0.0 {
                solid.push((*m, *transform));
            }
            Some(Piece {
                place: *transform,
                source,
                block: is_block,
                colour: look.color.to_linear().to_f32_array(),
                repeat: look.texture_repeat,
            })
        });
        let pieces: Vec<Piece> = pieces.collect();
        let (walls, leans) = match block {
            Some(block) if hide_inner => walls_near(state, &pieces, &members, block, &parts, frame),
            _ => Default::default(),
        };
        for (part, place) in solid {
            let (lo, hi) = reach(&place);
            state.solid.entry(cell(&place, true)).or_default().insert(part, (place, lo, hi));
        }
        let surface = key.3;
        let material = state
            .materials
            .entry(surface)
            .or_insert_with(|| {
                let white = PartAppearance {
                    color: Color::WHITE,
                    transparency: f32::from(surface.3) / 100.0,
                    material: surface.0,
                    texture_repeat: 1.0,
                    reflectance: f32::from(surface.1) / 100.0,
                    shadow: surface.2,
                };
                let mut material = material_for(&white, &textures);
                // Neon is unlit in its own colour, which is on the mesh; a
                // white glow would wash it out.
                if surface.0 == Material::Neon {
                    material.emissive = LinearRgba::BLACK;
                }
                materials.add(material)
            })
            .clone();
        let split =
            key.1 && surface.2 && materials.get(&material).is_some_and(|m| m.alpha_mode == AlphaMode::Opaque);
        let far = (key.1 && surface.3 == 0 && surface.0 != Material::Neon).then_some(key.0);
        let textured = materials.get(&material).is_none_or(|m| {
            m.base_color_texture.is_some()
                || m.normal_map_texture.is_some()
                || m.metallic_roughness_texture.is_some()
                || m.emissive_texture.is_some()
                || m.occlusion_texture.is_some()
                || m.depth_map.is_some()
        });
        let task = AsyncComputeTaskPool::get_or_init(bevy::tasks::TaskPool::default)
            .spawn(async move { merge(&pieces, &walls, split, far, textured) });
        let mut cluster =
            commands.spawn((Transform::IDENTITY, Visibility::Hidden, crate::near_first::Spread));
        if !surface.2 {
            cluster.insert(bevy::light::NotShadowCaster);
        }
        let cluster = cluster.id();
        for member in &members {
            state.member_of.insert(*member, cluster);
            state.loose.remove(member);
        }
        for part in &leans {
            state.leaners.entry(*part).or_default().push(cluster);
        }
        if !leans.is_empty() {
            state.leans.insert(cluster, leans);
        }
        commands.entity(cluster).insert(Cluster { key, members, formed: frame });
        state.by_key.insert(key, cluster);
        state.swaps.push(Swap { cluster, old, stage: Stage::Merging(task, material) });
        CHURN[0].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
    count(state, &changes);
}

/// Still, anchored, solid blocks in clusters near `pieces` and outside
/// them, whatever their surface, whose sides may hide theirs: their places,
/// and the parts.
fn walls_near(
    state: &mut Clusters,
    pieces: &[Piece],
    members: &[Entity],
    block: &Handle<Mesh>,
    parts: &Query<PartView, Parts>,
    frame: u32,
) -> (Vec<Affine3A>, Vec<Entity>) {
    let (mut lo, mut hi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
    let mut cells = Vec::new();
    for piece in pieces.iter().filter(|p| p.block) {
        let (a, b) = reach(&piece.place);
        lo = lo.min(a);
        hi = hi.max(b);
        let c = cell(&piece.place, true);
        for x in -1..=1 {
            for y in -1..=1 {
                for z in -1..=1 {
                    cells.push(c + IVec3::new(x, y, z));
                }
            }
        }
    }
    cells.sort_unstable_by_key(|c| c.to_array());
    cells.dedup();
    let ours: EntityHashSet = members.iter().copied().collect();
    let (mut walls, mut leans, mut stale) = (Vec::new(), Vec::new(), Vec::new());
    for c in cells {
        let Some(found) = state.solid.get(&c) else { continue };
        for (part, (place, a, b)) in found {
            if (*a - hi).max_element() > 0.05 || (lo - *b).max_element() > 0.05 || ours.contains(part) {
                continue;
            }
            let still = parts.get(*part).is_ok_and(|(now, mesh, look, file, texture, shown, anchored, _)| {
                anchored
                    && now == place
                    && mesh.0 == *block
                    && look.transparency == 0.0
                    && file.0.is_empty()
                    && texture.0.is_empty()
                    && (*shown != Visibility::Hidden || state.member_of.contains_key(part))
            });
            if !still {
                stale.push((c, *part));
            } else if calm(state, *part, frame) {
                walls.push(place.compute_affine());
                leans.push(*part);
            }
        }
    }
    for (c, part) in stale {
        if let Some(found) = state.solid.get_mut(&c) {
            found.remove(&part);
        }
    }
    (walls, leans)
}

/// The corners of the box round a block.
fn reach(place: &Transform) -> (Vec3, Vec3) {
    let m = Mat3::from_quat(place.rotation) * Mat3::from_diagonal(place.scale * 0.5);
    let half = m.x_axis.abs() + m.y_axis.abs() + m.z_axis.abs();
    (place.translation - half, place.translation + half)
}

fn count(state: &Clusters, changes: &PartChanges) {
    use std::sync::atomic::Ordering::Relaxed;
    COUNTS[0].store(changes.parts, Relaxed);
    COUNTS[1].store(state.member_of.len(), Relaxed);
    COUNTS[2].store(state.by_key.len(), Relaxed);
}

/// The area a part is in.
fn cell(place: &Transform, anchored: bool) -> IVec3 {
    let size = if anchored { ANCHORED_CELL } else { CELL };
    (place.translation / size).floor().as_ivec3()
}

/// Whether a part kept still long enough to join a cluster.
fn calm(state: &Clusters, entity: Entity, frame: u32) -> bool {
    let calm = state.calm.get(&entity).copied().unwrap_or_default();
    let base = if calm.anchored { ANCHORED_CALM_FRAMES } else { CALM_FRAMES };
    frame.wrapping_sub(calm.since) >= base * (1 + 4 * calm.restless.min(10))
}

/// Breaks a cluster up: its parts draw on their own again.
fn dissolve(
    commands: &mut Commands,
    state: &mut Clusters,
    parts: &mut Query<PartView, Parts>,
    clusters: &Query<&Cluster>,
    ready: &crate::ready::MeshesReady,
    cluster: Entity,
) {
    let Ok(found) = clusters.get(cluster) else {
        return;
    };
    CHURN[1].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    if let Some(at) = state.swaps.iter().position(|s| s.cluster == cluster) {
        let swap = state.swaps.remove(at);
        if let Stage::Sending(mesh, _) = swap.stage {
            ready.forget(mesh);
        }
        if let Some(old) = swap.old {
            retire(commands, state, old);
        }
    }
    if state.by_key.get(&found.key) == Some(&cluster) {
        state.by_key.remove(&found.key);
    }
    for member in &found.members {
        if state.member_of.get(member) == Some(&cluster) {
            state.member_of.remove(member);
            state.loose.insert(*member);
        }
        if let Ok(mut item) = parts.get_mut(*member) {
            if *item.5 == Visibility::Hidden {
                *item.5 = visibility_for(item.2);
            }
            if item.7 {
                commands.entity(*member).queue_silenced(unpark);
            }
        }
    }
    if state.frame.wrapping_sub(found.formed) >= SETTLED_FRAMES {
        state.ready.push((found.key, found.members.clone()));
    }
    retire(commands, state, cluster);
}

fn unpark(mut part: EntityWorldMut) {
    part.remove::<InCluster>();
    if let Some(place) = part.get::<Transform>().copied()
        && let Some(mut global) = part.get_mut::<GlobalTransform>()
    {
        global.set_if_neq(place.into());
    }
    if let Some(mut v) = part.get_mut::<Visibility>() {
        v.set_changed();
    }
    let mesh = part.get::<Mesh3d>().map(|m| m.id());
    let aabb = mesh.and_then(|id| {
        part.world().resource::<Assets<Mesh>>().get(id).and_then(bevy::camera::primitives::MeshAabb::get_aabb)
    });
    if let Some(aabb) = aabb
        && let Some(mut old) = part.get_mut::<Aabb>()
    {
        old.set_if_neq(aabb);
    }
}

fn retire(commands: &mut Commands, state: &mut Clusters, cluster: Entity) {
    commands.entity(cluster).insert(Visibility::Hidden);
    state.retired.push((cluster, state.frame + RETIRE_FRAMES));
}

/// A side of a block, for finding the sides that touch another block's.
struct Side {
    member: usize,
    centre: Vec3,
    /// Half the side's width and height, as directions along it.
    across: Vec3,
    up: Vec3,
}

/// A side's plane: which way it faces and how far along that it is,
/// rounded so sides on the same plane land together.
fn plane_key(normal: Vec3, centre: Vec3) -> (IVec3, i64) {
    let n = (normal * 1000.0).round().as_ivec3();
    (n, (normal.dot(centre) * 100.0).round() as i64)
}

/// The six sides of a block: which way each faces, its middle, half its
/// width and height as directions along it, and its axis and sign.
fn box_sides(affine: &Affine3A) -> impl Iterator<Item = (Vec3, Vec3, Vec3, Vec3, usize, f32)> {
    let centre = Vec3::from(affine.translation);
    let axes = [affine.matrix3.x_axis, affine.matrix3.y_axis, affine.matrix3.z_axis].map(Vec3::from);
    (0..3).flat_map(move |k| {
        let half = axes[k] * 0.5;
        let normal = half.try_normalize();
        let (across, up) = (axes[(k + 1) % 3] * 0.5, axes[(k + 2) % 3] * 0.5);
        [1.0, -1.0]
            .into_iter()
            .filter_map(move |sign| normal.map(|n| (n * sign, centre + half * sign, across, up, k, sign)))
    })
}

/// Every side of each block member, by plane.
fn block_sides(boxes: &[Option<Affine3A>]) -> FastMap<(IVec3, i64), Vec<Side>> {
    let mut sides: FastMap<(IVec3, i64), Vec<Side>> = FastMap::default();
    for (member, affine) in boxes.iter().enumerate() {
        let Some(affine) = affine else { continue };
        for (normal, centre, across, up, ..) in box_sides(affine) {
            sides.entry(plane_key(normal, centre)).or_default().push(Side { member, centre, across, up });
        }
    }
    sides
}

const FINE: f64 = 10000.0;
/// Strips left round a covered part of a side thinner than this are dropped.
const SLIVER: i64 = 100;

/// A block's side laid flat: the two ways its edges run (the same for
/// every side with parallel edges) and where it lies along them.
struct Flat {
    a: Vec3,
    b: Vec3,
    axes: (IVec3, IVec3),
    rect: [i64; 4],
}

fn flat(centre: Vec3, across: Vec3, up: Vec3) -> Option<Flat> {
    let (mut a, mut b) = (canonical(across.try_normalize()?), canonical(up.try_normalize()?));
    let (mut ha, mut hb) = (f64::from(across.length()), f64::from(up.length()));
    if q_dir(a).to_array() > q_dir(b).to_array() {
        std::mem::swap(&mut a, &mut b);
        std::mem::swap(&mut ha, &mut hb);
    }
    let c = centre.as_dvec3();
    let (s, t) = (c.dot(a.as_dvec3()), c.dot(b.as_dvec3()));
    let q = |v: f64| (v * FINE).round() as i64;
    Some(Flat { a, b, axes: (q_dir(a), q_dir(b)), rect: [q(s - ha), q(s + ha), q(t - hb), q(t + hb)] })
}

type FlatKey = ((IVec3, i64), (IVec3, IVec3));

/// Every side of each block member laid flat, by plane and the way its edges run.
fn block_flats(boxes: &[Option<Affine3A>]) -> FastMap<FlatKey, Vec<(usize, [i64; 4])>> {
    let mut flats: FastMap<FlatKey, Vec<(usize, [i64; 4])>> = FastMap::default();
    for (member, affine) in boxes.iter().enumerate() {
        let Some(affine) = affine else { continue };
        for (normal, centre, across, up, ..) in box_sides(affine) {
            if let Some(f) = flat(centre, across, up) {
                flats.entry((plane_key(normal, centre), f.axes)).or_default().push((member, f.rect));
            }
        }
    }
    flats
}

/// Takes `hole` out of `rects`.
fn cut(rects: &mut Vec<[i64; 4]>, hole: [i64; 4]) {
    let mut out = Vec::with_capacity(rects.len() + 3);
    for r in rects.drain(..) {
        let [s0, s1, t0, t1] = r;
        let (h0, h1, v0, v1) = (hole[0].max(s0), hole[1].min(s1), hole[2].max(t0), hole[3].min(t1));
        if h0 >= h1 || v0 >= v1 {
            out.push(r);
            continue;
        }
        if v0 - t0 >= SLIVER {
            out.push([s0, s1, t0, v0]);
        }
        if t1 - v1 >= SLIVER {
            out.push([s0, s1, v1, t1]);
        }
        if h0 - s0 >= SLIVER {
            out.push([s0, h0, v0, v1]);
        }
        if s1 - h1 >= SLIVER {
            out.push([h1, s1, v0, v1]);
        }
    }
    *rects = out;
}

/// Whether the triangle `corners` (facing `normal`) of `member` is covered
/// by another block's side pressed flat against it, facing it: then it
/// can't be seen from anywhere.
fn covered(
    sides: &FastMap<(IVec3, i64), Vec<Side>>,
    member: usize,
    corners: [Vec3; 3],
    normal: Vec3,
) -> bool {
    let centre = (corners[0] + corners[1] + corners[2]) / 3.0;
    let Some(facing) = sides.get(&plane_key(-normal, centre)) else {
        return false;
    };
    const SLACK: f32 = 0.01;
    facing.iter().any(|side| {
        side.member != member
            && corners.iter().all(|p| {
                let off = *p - side.centre;
                let inside = |half: Vec3| {
                    let len = half.length();
                    len > 0.0 && off.dot(half / len).abs() <= len + SLACK
                };
                inside(side.across) && inside(side.up) && off.dot(-normal).abs() <= SLACK
            })
    })
}

/// Whether all of a block's side is covered (see [`covered`]).
fn side_covered(
    sides: &FastMap<(IVec3, i64), Vec<Side>>,
    member: usize,
    normal: Vec3,
    centre: Vec3,
    across: Vec3,
    up: Vec3,
) -> bool {
    let corners = [centre - across - up, centre + across - up, centre + across + up, centre - across + up];
    covered(sides, member, [corners[0], corners[1], corners[2]], normal)
        && covered(sides, member, [corners[0], corners[2], corners[3]], normal)
}

/// A mesh parts are merged from, copied out so merging needs nothing of the
/// world's.
struct Source {
    points: Vec<Vec3>,
    normals: Option<Vec<[f32; 3]>>,
    uvs: Option<Vec<[f32; 2]>>,
    triangles: Vec<[u32; 3]>,
}

impl Source {
    fn of(mesh: &Mesh) -> Option<Self> {
        let Some(VertexAttributeValues::Float32x3(points)) = mesh.attribute(Mesh::ATTRIBUTE_POSITION) else {
            return None;
        };
        let indices: Vec<u32> = match mesh.indices() {
            Some(list) => list.iter().map(|i| i as u32).collect(),
            None => (0..points.len() as u32).collect(),
        };
        Some(Self {
            points: points.iter().copied().map(Vec3::from_array).collect(),
            normals: match mesh.attribute(Mesh::ATTRIBUTE_NORMAL) {
                Some(VertexAttributeValues::Float32x3(n)) if n.len() == points.len() => Some(n.clone()),
                _ => None,
            },
            uvs: match mesh.attribute(Mesh::ATTRIBUTE_UV_0) {
                Some(VertexAttributeValues::Float32x2(uv)) if uv.len() == points.len() => Some(uv.clone()),
                _ => None,
            },
            triangles: indices.as_chunks::<3>().0.to_vec(),
        })
    }
}

/// One part to merge.
struct Piece {
    place: Transform,
    source: Arc<Source>,
    /// A block whose sides may be left out where nothing can see them.
    block: bool,
    colour: [f32; 4],
    repeat: f32,
}

/// One mesh of all the members, placed where they are, each corner in its
/// part's colour. The sides of the ones marked `block` pressed against
/// another block's side or a `walls` block's (a wall built of bricks, a
/// floor of tiles) are left out or cut back: nothing can see them, and they
/// were often most of a wall's triangles. Block sides on one plane of one
/// colour, whose textures line up, are joined into as few rectangles as
/// they make. Without `textured`, corners have no texture places.
fn merge(
    pieces: &[Piece],
    walls: &[Affine3A],
    split: bool,
    far: Option<IVec3>,
    textured: bool,
) -> Option<Merged> {
    let mut positions = Vec::<[f32; 3]>::new();
    let mut normals = Vec::<[f32; 3]>::new();
    let mut uvs = Vec::<[f32; 2]>::new();
    let mut colours = Vec::<[f32; 4]>::new();
    let mut indices = Vec::<u32>::new();
    let (mut lo, mut hi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
    let mut boxes: Vec<Option<Affine3A>> =
        pieces.iter().map(|p| p.block.then(|| p.place.compute_affine())).collect();
    let any_block = boxes.iter().any(Option::is_some);
    if any_block {
        boxes.extend(walls.iter().copied().map(Some));
    }
    let (sides, flats) =
        if any_block { (block_sides(&boxes), block_flats(&boxes)) } else { Default::default() };
    let mut faces: FastMap<FaceKey, (Face, Vec<[i64; 4]>)> = FastMap::default();
    let mut placed: Vec<Vec3> = Vec::new();
    let mut kept: Vec<u32> = Vec::new();
    let mut remap: Vec<u32> = Vec::new();
    let mut shadow = Shadow::default();
    for (index, piece) in pieces.iter().enumerate() {
        let Source { points, normals: normals_in, uvs: uvs_in, triangles } = &*piece.source;
        let affine = piece.place.compute_affine();
        let turn = Mat3::from(affine.matrix3).inverse().transpose();
        let (colour, repeat, size) = (piece.colour, piece.repeat, piece.place.scale);
        placed.clear();
        placed.extend(points.iter().map(|p| affine.transform_point3(*p)));
        let uv_of = |i: usize| match uvs_in {
            Some(uv) => {
                let times = match normals_in {
                    Some(n) if repeat == 0.0 => face_size(size, Vec3::from_array(n[i])) / TEXTURE_STUDS,
                    _ => Vec2::splat(repeat),
                };
                Vec2::from_array(uv[i]) * times
            }
            None => Vec2::ZERO,
        };
        if let Some(block) = &boxes[index] {
            for (normal, centre, across, up, k, sign) in box_sides(block) {
                let Some(f) = flat(centre, across, up) else { continue };
                if side_covered(&sides, index, normal, centre, across, up) {
                    continue;
                }
                let mut rects = vec![f.rect];
                if let Some(facing) = flats.get(&(plane_key(-normal, centre), f.axes)) {
                    for (other, hole) in facing {
                        if *other != index {
                            cut(&mut rects, *hole);
                        }
                    }
                }
                if rects.len() > 1 {
                    join(&mut rects);
                    if rects.len() > 1 {
                        rects = vec![f.rect];
                    }
                }
                if rects.is_empty() {
                    continue;
                }
                let mut facing = Vec3::ZERO;
                facing[k] = sign;
                let lay = textured
                    .then(|| match normals_in {
                        Some(n) => texture_lay(&placed, n, facing, f.a, f.b, &uv_of),
                        None => None,
                    })
                    .flatten();
                let key = face_key(normal, centre, &f, colour, lay.as_ref());
                let face = Face { normal, depth: f64::from(normal.dot(centre)), a: f.a, b: f.b, colour, lay };
                faces.entry(key).or_insert_with(|| (face, Vec::new())).1.extend(rects);
            }
            if split {
                shadow.block(&sides, index, block);
            }
            continue;
        }
        kept.clear();
        for t in triangles {
            kept.extend(t);
            if split {
                shadow.triangles.push(t.map(|i| placed[i as usize]));
            }
        }
        if kept.is_empty() {
            continue;
        }
        // Only the corners the kept triangles use.
        remap.clear();
        remap.resize(points.len(), u32::MAX);
        for &i in &kept {
            let i = i as usize;
            if remap[i] == u32::MAX {
                remap[i] = positions.len() as u32;
                let p = placed[i];
                lo = lo.min(p);
                hi = hi.max(p);
                positions.push(p.to_array());
                normals.push(match normals_in {
                    Some(n) => (turn * Vec3::from_array(n[i])).normalize_or_zero().to_array(),
                    None => [0.0, 1.0, 0.0],
                });
                uvs.push(uv_of(i).to_array());
                colours.push(colour);
            }
            indices.push(remap[i]);
        }
    }
    for (face, mut rects) in faces.into_values() {
        join(&mut rects);
        let (n, a, b) = (face.normal.as_dvec3(), face.a.as_dvec3(), face.b.as_dvec3());
        let base = n * face.depth;
        let front = face.a.cross(face.b).dot(face.normal) > 0.0;
        for [s0, s1, t0, t1] in rects {
            let st =
                [(s0, t0), (s1, t0), (s1, t1), (s0, t1)].map(|(s, t)| (s as f64 / FINE, t as f64 / FINE));
            let shift = face.lay.as_ref().map(|lay| lay.at(st[0]).floor()).unwrap_or_default();
            let first = positions.len() as u32;
            for (s, t) in st {
                let p = (base + a * s + b * t).as_vec3();
                lo = lo.min(p);
                hi = hi.max(p);
                positions.push(p.to_array());
                normals.push(face.normal.to_array());
                uvs.push(
                    face.lay
                        .as_ref()
                        .map(|lay| (lay.at((s, t)) - shift).as_vec2())
                        .unwrap_or_default()
                        .to_array(),
                );
                colours.push(face.colour);
            }
            let order: [u32; 6] = if front { [0, 1, 2, 0, 2, 3] } else { [0, 2, 1, 0, 3, 2] };
            indices.extend(order.map(|i| first + i));
        }
    }
    if positions.is_empty() {
        return None;
    }
    let shadow = if split { shadow.pieces() } else { Vec::new() };
    let far = far.map(|cell| {
        let tones: Vec<[u8; 4]> = colours
            .iter()
            .map(|c| Color::LinearRgba(LinearRgba::from_f32_array(*c)).to_srgba().to_u8_array())
            .collect();
        let triangles = indices.as_chunks::<3>().0;
        let rough = crate::far::simplify(
            &positions.iter().copied().map(Vec3::from_array).collect::<Vec<_>>(),
            &tones,
            triangles,
            crate::far::NEAR_GRID,
            true,
            crate::far::NEAR_AREA,
        );
        crate::far::FarShape { cell, rough: Arc::new(rough), lo, hi }
    });
    let mut mesh = Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::RENDER_WORLD);
    mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, positions);
    mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, normals);
    if textured {
        mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, uvs);
    }
    mesh.insert_attribute(Mesh::ATTRIBUTE_COLOR, colours);
    mesh.insert_indices(Indices::U32(indices));
    crate::view::pack_mesh(&mut mesh);
    Some((mesh, Aabb::from_min_max(lo, hi), shadow, far))
}

/// How a texture lies on a plane: its place at a point `(s, t)` along the
/// plane's two edge directions.
struct Lay {
    origin: DVec2,
    along: DMat2,
}

impl Lay {
    fn at(&self, (s, t): (f64, f64)) -> DVec2 {
        self.origin + self.along * DVec2::new(s, t)
    }
}

/// How the texture lies on the side of a block facing `facing` (in the
/// block's own space), from three of the side's corners.
fn texture_lay(
    placed: &[Vec3],
    normals: &[[f32; 3]],
    facing: Vec3,
    a: Vec3,
    b: Vec3,
    uv_of: &impl Fn(usize) -> Vec2,
) -> Option<Lay> {
    let (a, b) = (a.as_dvec3(), b.as_dvec3());
    let on: Vec<usize> =
        (0..placed.len()).filter(|&i| Vec3::from_array(normals[i]).dot(facing) > 0.99).collect();
    let st = |i: usize| {
        let p = placed[i].as_dvec3();
        DVec2::new(p.dot(a), p.dot(b))
    };
    let &first = on.first()?;
    let p0 = st(first);
    for (x, &i) in on.iter().enumerate().skip(1) {
        for &j in &on[x + 1..] {
            let span = DMat2::from_cols(st(i) - p0, st(j) - p0);
            if span.determinant().abs() < 1e-6 {
                continue;
            }
            let u0 = uv_of(first).as_dvec2();
            let turn = DMat2::from_cols(uv_of(i).as_dvec2() - u0, uv_of(j).as_dvec2() - u0);
            let along = turn * span.inverse();
            return Some(Lay { origin: u0 - along * p0, along });
        }
    }
    None
}

/// Sides that may be joined: on one plane, with the same edge directions,
/// colour and texture lie (the texture's place at the plane's origin is
/// taken whole turns off, as the texture repeats).
type FaceKey = (IVec3, i64, (IVec3, IVec3), [u32; 4], [i64; 6]);

struct Face {
    normal: Vec3,
    depth: f64,
    a: Vec3,
    b: Vec3,
    colour: [f32; 4],
    lay: Option<Lay>,
}

fn face_key(normal: Vec3, centre: Vec3, f: &Flat, colour: [f32; 4], lay: Option<&Lay>) -> FaceKey {
    let lay = lay.map_or([0; 6], |lay| {
        let turns = |v: f64| ((v - v.floor()) * 8192.0).round() as i64 % 8192;
        let q = |v: f64| (v * 100_000.0).round() as i64;
        let m = lay.along.to_cols_array();
        [turns(lay.origin.x), turns(lay.origin.y), q(m[0]), q(m[1]), q(m[2]), q(m[3])]
    });
    let depth = (f64::from(normal.dot(centre)) * FINE).round() as i64;
    (q_dir(normal), depth, f.axes, colour.map(f32::to_bits), lay)
}

type Merged = (Mesh, Aabb, Vec<(Mesh, Aabb)>, Option<crate::far::FarShape>);

#[derive(Default)]
struct Shadow {
    sides: FastMap<(IVec3, i64, IVec3, IVec3), Vec<[i64; 4]>>,
    triangles: Vec<[Vec3; 3]>,
}

const GRID: f32 = 1000.0;

impl Shadow {
    fn block(&mut self, sides: &FastMap<(IVec3, i64), Vec<Side>>, member: usize, affine: &Affine3A) {
        for (normal, centre, across, up, ..) in box_sides(affine) {
            let (Some(a), Some(b)) = (across.try_normalize(), up.try_normalize()) else { continue };
            let (a, b) = (canonical(a), canonical(b));
            if side_covered(sides, member, normal, centre, across, up) {
                continue;
            }
            let (s, t) = (centre.dot(a), centre.dot(b));
            let (ds, dt) = (across.length(), up.length());
            let q = |v: f32| (v * GRID).round() as i64;
            let key = (plane_key(normal, centre).0, q(normal.dot(centre)), q_dir(a), q_dir(b));
            self.sides.entry(key).or_default().push([q(s - ds), q(s + ds), q(t - dt), q(t + dt)]);
        }
    }

    fn pieces(mut self) -> Vec<(Mesh, Aabb)> {
        for ((n, d, a, b), mut rects) in std::mem::take(&mut self.sides) {
            join(&mut rects);
            let (n, a, b) = (n.as_vec3() / 1000.0, a.as_vec3() / 1000.0, b.as_vec3() / 1000.0);
            let (n, a, b) = (n.normalize(), a.normalize(), b.normalize());
            let base = n * (d as f32 / GRID);
            let at = |s: i64, t: i64| base + a * (s as f32 / GRID) + b * (t as f32 / GRID);
            let turn = a.cross(b).dot(n) > 0.0;
            for [s0, s1, t0, t1] in rects {
                let mut c = [at(s0, t0), at(s1, t0), at(s1, t1), at(s0, t1)];
                if !turn {
                    c.reverse();
                }
                self.triangles.push([c[0], c[1], c[2]]);
                self.triangles.push([c[0], c[2], c[3]]);
            }
        }
        shadow_pieces(&self.triangles)
    }
}

fn canonical(v: Vec3) -> Vec3 {
    let first = [v.x, v.y, v.z].into_iter().find(|c| c.abs() > 1e-4).unwrap_or(1.0);
    if first < 0.0 { -v } else { v }
}

fn q_dir(v: Vec3) -> IVec3 {
    (v * 1000.0).round().as_ivec3()
}

fn join(rects: &mut Vec<[i64; 4]>) {
    loop {
        let before = rects.len();
        for (along, across) in [([0, 1], [2, 3]), ([2, 3], [0, 1])] {
            rects.sort_unstable_by_key(|r| (r[across[0]], r[across[1]], r[along[0]]));
            let mut out: Vec<[i64; 4]> = Vec::with_capacity(rects.len());
            for r in rects.drain(..) {
                if let Some(last) = out.last_mut()
                    && last[across[0]] == r[across[0]]
                    && last[across[1]] == r[across[1]]
                    && last[along[1]] == r[along[0]]
                {
                    last[along[1]] = r[along[1]];
                    continue;
                }
                out.push(r);
            }
            *rects = out;
        }
        if rects.len() == before {
            return;
        }
    }
}

fn shadow_pieces(triangles: &[[Vec3; 3]]) -> Vec<(Mesh, Aabb)> {
    struct Cell {
        points: Vec<[f32; 3]>,
        lo: Vec3,
        hi: Vec3,
    }
    let mut cells: FastMap<IVec3, Cell> = FastMap::default();
    for corners in triangles {
        let at = ((corners[0] + corners[1] + corners[2]) / (3.0 * SHADOW_CELL)).floor().as_ivec3();
        let cell = cells.entry(at).or_insert_with(|| Cell {
            points: Vec::new(),
            lo: Vec3::splat(f32::MAX),
            hi: Vec3::splat(f32::MIN),
        });
        for p in corners {
            cell.points.push(p.to_array());
            cell.lo = cell.lo.min(*p);
            cell.hi = cell.hi.max(*p);
        }
    }
    cells
        .into_values()
        .map(|cell| {
            let mut mesh = Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::RENDER_WORLD);
            mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, cell.points);
            (mesh, Aabb::from_min_max(cell.lo, cell.hi))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(at: Vec3, size: Vec3) -> Option<Affine3A> {
        Some(Transform::from_translation(at).with_scale(size).compute_affine())
    }

    /// The triangle at the middle of `member`'s side facing `normal`.
    fn side_triangle(b: &Affine3A, normal: Vec3) -> [Vec3; 3] {
        let (u, v) = (normal.any_orthonormal_pair().0 * 0.2, normal.any_orthonormal_pair().1 * 0.2);
        let c = b.transform_point3(normal * 0.5);
        [c - u - v, c + u - v, c + v]
    }

    #[test]
    fn sides_pressed_together_are_hidden_and_others_kept() {
        // A 2-wide brick, a 1-wide one against its right, and a big floor below both.
        let boxes = vec![
            block(Vec3::ZERO, Vec3::new(2.0, 1.0, 1.0)),
            block(Vec3::new(1.5, 0.0, 0.0), Vec3::ONE),
            block(Vec3::new(0.0, -1.0, 0.0), Vec3::new(10.0, 1.0, 10.0)),
        ];
        let sides = block_sides(&boxes);
        let hidden = |member: usize, normal: Vec3| {
            let b = boxes[member].unwrap();
            // A triangle at the very edge of the side, so all of it counts.
            let corners = side_triangle(&b, normal);
            covered(&sides, member, corners, normal)
        };
        assert!(hidden(0, Vec3::X), "the long brick's right side is against the short one");
        assert!(hidden(1, Vec3::NEG_X), "and the short one's left against it");
        assert!(hidden(0, Vec3::NEG_Y) && hidden(1, Vec3::NEG_Y), "both bottoms are on the floor");
        assert!(hidden(2, Vec3::Y), "the floor right under the long brick is hidden");
        let open_floor = [Vec3::new(4.0, -0.5, 4.0), Vec3::new(4.2, -0.5, 4.0), Vec3::new(4.0, -0.5, 3.8)];
        assert!(!covered(&sides, 2, open_floor, Vec3::Y), "the floor's top shows round them");
        let half_under = [Vec3::new(0.9, -0.5, 0.0), Vec3::new(1.2, -0.5, 0.0), Vec3::new(0.9, -0.5, -0.2)];
        assert!(!covered(&sides, 2, half_under, Vec3::Y), "a triangle only partly under one brick shows");
        assert!(!hidden(0, Vec3::Y) && !hidden(1, Vec3::X) && !hidden(0, Vec3::Z), "open sides show");
        // A gap, however small to the eye, keeps both sides.
        let apart = vec![block(Vec3::ZERO, Vec3::ONE), block(Vec3::new(1.05, 0.0, 0.0), Vec3::ONE)];
        let sides = block_sides(&apart);
        let corners = side_triangle(&apart[0].unwrap(), Vec3::X);
        assert!(!covered(&sides, 0, corners, Vec3::X));
    }

    #[test]
    fn wall_shadow_is_one_rectangle_a_side() {
        let boxes: Vec<_> = (0..20)
            .map(|i| {
                block(Vec3::new((i % 5) as f32 * 3.0, (i / 5) as f32 * 2.0, 0.0), Vec3::new(3.0, 2.0, 1.0))
            })
            .collect();
        let sides = block_sides(&boxes);
        let mut shadow = Shadow::default();
        for (i, b) in boxes.iter().enumerate() {
            shadow.block(&sides, i, b.as_ref().unwrap());
        }
        let mut rects: Vec<usize> = shadow
            .sides
            .values_mut()
            .map(|r| {
                join(r);
                r.len()
            })
            .collect();
        rects.sort();
        assert_eq!(rects, vec![1; 6]);
        let mut gap = vec![[0, 1000, 0, 1000], [1000, 2000, 0, 1000], [2500, 3000, 0, 1000]];
        join(&mut gap);
        assert_eq!(gap.len(), 2);
    }

    fn brick(at: Vec3, size: Vec3, colour: [f32; 4]) -> Piece {
        let source = Arc::new(Source::of(&crate::view::block_mesh()).unwrap());
        Piece {
            place: Transform::from_translation(at).with_scale(size),
            source,
            block: true,
            colour,
            repeat: 0.0,
        }
    }

    const GREY: [f32; 4] = [0.5, 0.5, 0.5, 1.0];

    fn triangles(merged: &Merged) -> usize {
        merged.0.indices().unwrap().len() / 3
    }

    /// The area of the merged mesh's triangles that face `normal`.
    fn area_facing(merged: &Merged, normal: Vec3) -> f32 {
        let Some(VertexAttributeValues::Float32x3(p)) = merged.0.attribute(Mesh::ATTRIBUTE_POSITION) else {
            panic!()
        };
        let i: Vec<usize> = merged.0.indices().unwrap().iter().collect();
        i.chunks(3)
            .map(|t| {
                let [a, b, c] = [t[0], t[1], t[2]].map(|k| Vec3::from(p[k]));
                let n = (b - a).cross(c - a);
                if n.normalize().dot(normal) > 0.99 { n.length() / 2.0 } else { 0.0 }
            })
            .sum()
    }

    #[test]
    fn a_wall_of_one_colour_is_one_rectangle_a_side() {
        let pieces: Vec<_> = (0..20)
            .map(|i| {
                brick(
                    Vec3::new((i % 5) as f32 * 3.0, (i / 5) as f32 * 2.0, 0.0),
                    Vec3::new(3.0, 2.0, 1.0),
                    GREY,
                )
            })
            .collect();
        let merged = merge(&pieces, &[], false, None, false).unwrap();
        assert_eq!(triangles(&merged), 12);
        assert!(merged.0.attribute(Mesh::ATTRIBUTE_UV_0).is_none());
        assert!((area_facing(&merged, Vec3::Z) - 15.0 * 8.0).abs() < 1e-3);
        assert!((area_facing(&merged, Vec3::NEG_Y) - 15.0).abs() < 1e-3);
    }

    #[test]
    fn a_side_half_under_a_block_is_cut_back() {
        let red = [1.0, 0.0, 0.0, 1.0];
        let floor = brick(Vec3::new(0.0, -1.0, 0.0), Vec3::new(4.0, 1.0, 4.0), GREY);
        let top = brick(Vec3::new(1.0, 0.0, 0.0), Vec3::new(2.0, 1.0, 4.0), red);
        let merged = merge(&[floor, top], &[], false, None, false).unwrap();
        assert!((area_facing(&merged, Vec3::Y) - 16.0).abs() < 1e-3, "half the floor and the block's top");
        assert!((area_facing(&merged, Vec3::NEG_Y) - 16.0).abs() < 1e-3, "only the floor's bottom");
        // Under a block in the middle, the floor's top stays whole.
        let floor = brick(Vec3::new(0.0, -1.0, 0.0), Vec3::new(4.0, 1.0, 4.0), GREY);
        let top = brick(Vec3::ZERO, Vec3::ONE, red);
        let merged = merge(&[floor, top], &[], false, None, false).unwrap();
        assert!((area_facing(&merged, Vec3::Y) - 17.0).abs() < 1e-3);
    }

    #[test]
    fn walls_outside_the_cluster_hide_sides_too() {
        let pieces = [brick(Vec3::ZERO, Vec3::ONE, GREY), brick(Vec3::new(5.0, 0.0, 0.0), Vec3::ONE, GREY)];
        let floor =
            Transform::from_xyz(0.0, -1.0, 0.0).with_scale(Vec3::new(20.0, 1.0, 20.0)).compute_affine();
        let merged = merge(&pieces, &[floor], false, None, false).unwrap();
        assert_eq!(area_facing(&merged, Vec3::NEG_Y), 0.0);
        assert_eq!(triangles(&merged), 20);
    }

    #[test]
    fn textures_join_only_where_they_line_up() {
        let wide = [8.0, 16.0].map(|x| brick(Vec3::new(x, 0.0, 0.0), Vec3::new(8.0, 2.0, 2.0), GREY));
        let merged = merge(&wide, &[], false, None, true).unwrap();
        assert_eq!(triangles(&merged), 12);
        let narrow = [3.0, 6.0].map(|x| brick(Vec3::new(x, 0.0, 0.0), Vec3::new(3.0, 2.0, 2.0), GREY));
        let merged = merge(&narrow, &[], false, None, true).unwrap();
        assert_eq!(triangles(&merged), 20);
        assert!(merged.0.attribute(Mesh::ATTRIBUTE_UV_0).is_some());
    }

    #[test]
    fn a_texture_lies_on_a_side_as_on_the_part() {
        let piece = brick(Vec3::new(3.0, 1.0, -2.0), Vec3::new(5.0, 2.0, 3.0), GREY);
        let affine = piece.place.compute_affine();
        let Source { points, normals, uvs, .. } = &*piece.source;
        let (normals, uvs) = (normals.as_ref().unwrap(), uvs.as_ref().unwrap());
        let placed: Vec<Vec3> = points.iter().map(|p| affine.transform_point3(*p)).collect();
        let uv_of = |i: usize| {
            Vec2::from(uvs[i]) * face_size(piece.place.scale, Vec3::from(normals[i])) / TEXTURE_STUDS
        };
        for (_, centre, across, up, k, sign) in box_sides(&affine) {
            let f = flat(centre, across, up).unwrap();
            let mut facing = Vec3::ZERO;
            facing[k] = sign;
            let lay = texture_lay(&placed, normals, facing, f.a, f.b, &uv_of).unwrap();
            for i in (0..placed.len()).filter(|&i| Vec3::from(normals[i]).dot(facing) > 0.99) {
                let p = placed[i].as_dvec3();
                let at = lay.at((p.dot(f.a.as_dvec3()), p.dot(f.b.as_dvec3())));
                assert!((at - uv_of(i).as_dvec2()).length() < 1e-5);
            }
        }
    }
}
