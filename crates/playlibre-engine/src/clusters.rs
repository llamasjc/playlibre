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
use bevy::math::Affine3A;
use bevy::mesh::{Indices, PrimitiveTopology, VertexAttributeValues};
use bevy::prelude::*;
use playlibre_instance::Material;

use crate::view::{
    MaterialTextures, PartAnchored, PartAppearance, PartLink, PartMeshFile, PartMeshTexture, material_for,
    visibility_for,
};

type FastMap<K, V> = bevy::platform::collections::HashMap<K, V>;
type FastSet<K> = bevy::platform::collections::HashSet<K>;

/// The side of the cube a cluster covers, in studs.
const CELL: f32 = 64.0;
const ANCHORED_CELL: f32 = 256.0;
/// Frames a part keeps still before it joins a cluster.
const CALM_FRAMES: u32 = 90;
const ANCHORED_CALM_FRAMES: u32 = 20;
const MAX_MEMBERS: usize = 4096;
/// How often still parts are gathered into clusters, in frames.
const CHECK_EVERY: u32 = 15;
/// Parts whose mesh has more corners than this keep their own (shared) mesh.
const MAX_VERTICES: usize = 200;
/// A group needs this many parts to be worth merging.
const MIN_MEMBERS: usize = 3;
/// At most this many parts are merged in one check, so a big map clusters
/// over a few frames instead of in one long one.
const BUDGET: usize = 6000;
/// Merging stops for the frame after this long (the rest goes on next frame).
const MERGE_TIME: std::time::Duration = std::time::Duration::from_millis(2);
/// Frames a cluster stays hidden before it is despawned: despawning one
/// that was still drawn made the other clusters blink out for a frame.
const RETIRE_FRAMES: u32 = 3;
/// A new cluster stays hidden, its parts (or the cluster it replaces)
/// drawn instead, until the graphics card has its mesh, then takes over in
/// one frame: hiding the parts at once made whole areas blink out, and
/// drawing both made them flicker as the two fought. It takes over after
/// this many frames however things stand.
const SWAP_FRAMES: u32 = 30;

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

/// A merged mesh standing in for its member parts.
#[derive(Component)]
pub struct Cluster {
    key: Key,
    members: Vec<Entity>,
}

#[derive(Resource, Default)]
pub(crate) struct Clusters {
    frame: u32,
    /// The frame each part last changed.
    calm_since: FastMap<Entity, u32>,
    /// How many times each part broke its cluster (restless parts wait longer).
    restless: FastMap<Entity, u32>,
    member_of: FastMap<Entity, Entity>,
    by_key: FastMap<Key, Entity>,
    /// A white material for each surface; the parts' colours are on the mesh.
    materials: FastMap<Surface, Handle<StandardMaterial>>,
    /// Parts whose visibility something else looks after.
    kept_apart: Vec<Entity>,
    /// New clusters still showing alongside their parts, with the cluster
    /// each replaces and the frame they take over.
    swaps: Vec<Swap>,
    /// Clusters hidden and waiting to be despawned, with the frame they go.
    retired: Vec<(Entity, u32)>,
    /// The parts being looked over for clusters, and how far it got.
    looking: Vec<Entity>,
    look_at: usize,
    /// Still parts found so far by area and surface.
    groups: FastMap<Key, Vec<Entity>>,
    anchored: FastSet<Entity>,
    /// Groups found last time round, waiting to be merged.
    ready: Vec<(Key, Vec<Entity>)>,
}

struct Swap {
    cluster: Entity,
    mesh: AssetId<Mesh>,
    old: Option<Entity>,
    at: u32,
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
type Changes = Or<(
    Changed<Transform>,
    Changed<Mesh3d>,
    Changed<MeshMaterial3d<StandardMaterial>>,
    Changed<PartAppearance>,
    Changed<PartMeshFile>,
    Changed<PartMeshTexture>,
    Changed<crate::view::PartSurface>,
    Changed<PartAnchored>,
)>;

type PartView<'a> = (
    Entity,
    &'a Transform,
    &'a Mesh3d,
    &'a MeshMaterial3d<StandardMaterial>,
    &'a PartAppearance,
    &'a PartMeshFile,
    &'a PartMeshTexture,
    &'a mut Visibility,
    Has<PartAnchored>,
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
    mut parts: Query<PartView, With<PartLink>>,
    moved: Query<Entity, (With<PartLink>, Changes)>,
    clusters: Query<&Cluster>,
    mut shown: Query<&mut Visibility, (With<Cluster>, Without<PartLink>)>,
    ready: Res<crate::ready::MeshesReady>,
) {
    let _timed = crate::view::TimedSync(web_time::Instant::now());
    let state = &mut *state;
    state.frame = state.frame.wrapping_add(1);
    let frame = state.frame;
    let mut broken: Vec<Entity> = Vec::new();
    for gone in removed.read() {
        state.anchored.remove(&gone);
        state.calm_since.remove(&gone);
        state.restless.remove(&gone);
        if let Some(cluster) = state.member_of.remove(&gone) {
            broken.push(cluster);
        }
    }
    for entity in &moved {
        if parts.get(entity).is_ok_and(|p| p.8) {
            state.anchored.insert(entity);
        } else {
            state.anchored.remove(&entity);
        }
        state.calm_since.insert(entity, frame);
        if let Some(cluster) = state.member_of.get(&entity) {
            broken.push(*cluster);
            *state.restless.entry(entity).or_default() += 1;
        }
    }
    for entity in std::mem::take(&mut state.kept_apart) {
        // Shown or hidden by something else (first person): it draws on its own.
        state.calm_since.insert(entity, frame);
        *state.restless.entry(entity).or_default() += 10;
        if let Some(cluster) = state.member_of.get(&entity) {
            broken.push(*cluster);
        }
    }
    broken.sort_unstable();
    broken.dedup();
    for cluster in broken {
        dissolve(&mut commands, state, &mut parts, &clusters, &ready, cluster);
    }

    let due: Vec<Swap> = {
        let (due, waiting) =
            std::mem::take(&mut state.swaps).into_iter().partition(|s| ready.take(s.mesh) || frame >= s.at);
        state.swaps = waiting;
        due
    };
    for swap in due {
        ready.forget(swap.mesh);
        if let Ok(mut visibility) = shown.get_mut(swap.cluster) {
            *visibility = Visibility::Visible;
        }
        if let Ok(cluster) = clusters.get(swap.cluster) {
            for member in &cluster.members {
                if state.member_of.get(member) == Some(&swap.cluster)
                    && let Ok(mut item) = parts.get_mut(*member)
                {
                    *item.7 = Visibility::Hidden;
                }
            }
        }
        if let Some(old) = swap.old {
            retire(&mut commands, state, old);
        }
    }
    let retired = std::mem::take(&mut state.retired);
    for (old, at) in retired {
        if frame >= at {
            commands.entity(old).despawn();
        } else {
            state.retired.push((old, at));
        }
    }

    if state.look_at >= state.looking.len() {
        let groups = std::mem::take(&mut state.groups);
        state.ready.extend(groups);
        state.looking.clear();
        state.looking.extend(parts.iter().map(|p| p.0));
        state.look_at = 0;
    }
    let end = (state.look_at + state.looking.len() / CHECK_EVERY as usize + 1).min(state.looking.len());
    for i in state.look_at..end {
        let entity = state.looking[i];
        if state.member_of.contains_key(&entity) || !calm(state, entity, frame) {
            continue;
        }
        let Ok((_, transform, mesh, _, look, file, texture, visibility, anchored)) = parts.get(entity) else {
            continue;
        };
        if *visibility == Visibility::Hidden
            || !file.0.is_empty()
            || !texture.0.is_empty()
            || surfaced.contains(entity)
        {
            continue;
        }
        let Some(surface) = surface(look) else {
            continue;
        };
        if !meshes.get(&mesh.0).is_some_and(|m| m.count_vertices() <= MAX_VERTICES)
            || part_meshes.as_ref().is_some_and(|m| mesh.0 == m.ball_far || mesh.0 == m.cylinder_far)
        {
            continue;
        }
        let size = if anchored { ANCHORED_CELL } else { CELL };
        let cell = (transform.translation / size).floor().as_ivec3();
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
        members.retain(|m| {
            !state.member_of.contains_key(m)
                && calm(state, *m, frame)
                && parts.get(*m).is_ok_and(|p| *p.7 != Visibility::Hidden)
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
            members.extend(cluster.members.iter().copied());
        } else if members.len() < MIN_MEMBERS {
            continue;
        }
        done += members.len();
        // A see-through wall shows the sides inside it.
        let hide_inner = key.3.3 == 0;
        let block = part_meshes.as_ref().map(|m| &m.block);
        let Some((mesh, aabb)) = merge(&meshes, &parts, &members, block, hide_inner) else {
            continue;
        };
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
        let mesh = meshes.add(mesh);
        ready.ask(mesh.id());
        let mesh_id = mesh.id();
        let mut cluster = commands.spawn((
            Mesh3d(mesh),
            MeshMaterial3d(material),
            Transform::IDENTITY,
            Visibility::Hidden,
            aabb,
        ));
        if !surface.2 {
            cluster.insert(bevy::light::NotShadowCaster);
        }
        let cluster = cluster.id();
        for member in &members {
            state.member_of.insert(*member, cluster);
        }
        commands.entity(cluster).insert(Cluster { key, members });
        state.by_key.insert(key, cluster);
        state.swaps.push(Swap { cluster, mesh: mesh_id, old, at: frame + SWAP_FRAMES });
        CHURN[0].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
    use std::sync::atomic::Ordering::Relaxed;
    COUNTS[0].store(parts.iter().count(), Relaxed);
    COUNTS[1].store(state.member_of.len(), Relaxed);
    COUNTS[2].store(state.by_key.len(), Relaxed);
}

/// Whether a part kept still long enough to join a cluster.
fn calm(state: &Clusters, entity: Entity, frame: u32) -> bool {
    let since = state.calm_since.get(&entity).copied().unwrap_or(0);
    let base = if state.anchored.contains(&entity) { ANCHORED_CALM_FRAMES } else { CALM_FRAMES };
    let wait = base * (1 + 4 * state.restless.get(&entity).copied().unwrap_or(0).min(10));
    frame.wrapping_sub(since) >= wait
}

/// Breaks a cluster up: its parts draw on their own again.
fn dissolve(
    commands: &mut Commands,
    state: &mut Clusters,
    parts: &mut Query<PartView, With<PartLink>>,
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
        ready.forget(swap.mesh);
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
        }
        if let Ok(mut item) = parts.get_mut(*member)
            && *item.7 == Visibility::Hidden
        {
            *item.7 = visibility_for(item.4);
        }
    }
    retire(commands, state, cluster);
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

/// Every side of each block member, by plane.
fn block_sides(boxes: &[Option<Affine3A>]) -> FastMap<(IVec3, i64), Vec<Side>> {
    let mut sides: FastMap<(IVec3, i64), Vec<Side>> = FastMap::default();
    for (member, affine) in boxes.iter().enumerate() {
        let Some(affine) = affine else { continue };
        let centre = Vec3::from(affine.translation);
        let axes = [affine.matrix3.x_axis, affine.matrix3.y_axis, affine.matrix3.z_axis].map(Vec3::from);
        for k in 0..3 {
            let half = axes[k] * 0.5;
            let Some(normal) = half.try_normalize() else { continue };
            let (across, up) = (axes[(k + 1) % 3] * 0.5, axes[(k + 2) % 3] * 0.5);
            for sign in [1.0, -1.0] {
                let (normal, centre) = (normal * sign, centre + half * sign);
                sides.entry(plane_key(normal, centre)).or_default().push(Side { member, centre, across, up });
            }
        }
    }
    sides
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

/// One mesh of all the members, placed where they are, each corner in its
/// part's colour. Where `hide_inner`, the sides of blocks pressed against
/// another block's side (a wall built of bricks, a floor of tiles) are
/// left out: nothing can see them, and they were often most of a wall's
/// triangles.
fn merge(
    meshes: &Assets<Mesh>,
    parts: &Query<PartView, With<PartLink>>,
    members: &[Entity],
    block: Option<&Handle<Mesh>>,
    hide_inner: bool,
) -> Option<(Mesh, Aabb)> {
    let mut positions = Vec::<[f32; 3]>::new();
    let mut normals = Vec::<[f32; 3]>::new();
    let mut uvs = Vec::<[f32; 2]>::new();
    let mut colours = Vec::<[f32; 4]>::new();
    let mut indices = Vec::<u32>::new();
    let (mut lo, mut hi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
    let boxes: Vec<Option<Affine3A>> = members
        .iter()
        .map(|member| {
            let (_, transform, mesh, ..) = parts.get(*member).ok()?;
            (hide_inner && Some(&mesh.0) == block).then(|| transform.compute_affine())
        })
        .collect();
    let sides = if boxes.iter().any(Option::is_some) { block_sides(&boxes) } else { FastMap::default() };
    let mut placed: Vec<Vec3> = Vec::new();
    let mut kept: Vec<u32> = Vec::new();
    let mut remap: Vec<u32> = Vec::new();
    for (index, member) in members.iter().enumerate() {
        let Ok((_, transform, mesh, _, look, ..)) = parts.get(*member) else {
            continue;
        };
        let Some(mesh) = meshes.get(&mesh.0) else {
            continue;
        };
        let Some(VertexAttributeValues::Float32x3(points)) = mesh.attribute(Mesh::ATTRIBUTE_POSITION) else {
            continue;
        };
        let affine = transform.compute_affine();
        let turn = Mat3::from(affine.matrix3).inverse().transpose();
        placed.clear();
        placed.extend(points.iter().map(|p| affine.transform_point3(Vec3::from_array(*p))));
        kept.clear();
        let all: Vec<u32> = match mesh.indices() {
            Some(list) => list.iter().map(|i| i as u32).collect(),
            None => (0..points.len() as u32).collect(),
        };
        for t in all.as_chunks::<3>().0 {
            let corners = t.map(|i| placed[i as usize]);
            if boxes[index].is_some() {
                let normal = (corners[1] - corners[0]).cross(corners[2] - corners[0]).normalize_or_zero();
                if normal != Vec3::ZERO && covered(&sides, index, corners, normal) {
                    continue;
                }
            }
            kept.extend(t);
        }
        if kept.is_empty() {
            continue;
        }
        // Only the corners the kept triangles use.
        remap.clear();
        remap.resize(points.len(), u32::MAX);
        let normals_in = match mesh.attribute(Mesh::ATTRIBUTE_NORMAL) {
            Some(VertexAttributeValues::Float32x3(n)) if n.len() == points.len() => Some(n),
            _ => None,
        };
        let uvs_in = match mesh.attribute(Mesh::ATTRIBUTE_UV_0) {
            Some(VertexAttributeValues::Float32x2(uv)) if uv.len() == points.len() => Some(uv),
            _ => None,
        };
        let colour = look.color.to_linear().to_f32_array();
        let repeat = look.texture_repeat;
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
                uvs.push(match uvs_in {
                    Some(uv) => [uv[i][0] * repeat, uv[i][1] * repeat],
                    None => [0.0, 0.0],
                });
                colours.push(colour);
            }
            indices.push(remap[i]);
        }
    }
    if positions.is_empty() {
        return None;
    }
    let mut mesh = Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::RENDER_WORLD);
    mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, positions);
    mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, normals);
    mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, uvs);
    mesh.insert_attribute(Mesh::ATTRIBUTE_COLOR, colours);
    mesh.insert_indices(Indices::U32(indices));
    crate::view::pack_mesh(&mut mesh);
    Some((mesh, Aabb::from_min_max(lo, hi)))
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
}
