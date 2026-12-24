//! Grass and leaves that sway in the workspace's GlobalWind.

use std::collections::{HashMap, HashSet};

use bevy::asset::RenderAssetUsages;
use bevy::mesh::morph::{MeshMorphWeights, MorphAttributes};
use bevy::mesh::{Indices, PrimitiveTopology};
use bevy::prelude::*;
use playlibre_instance::voxels::{CHUNK_STUDS, Voxels};
use playlibre_instance::{InstanceTree, Material, Property, PropertyValue};

use crate::view::{CameraRig, EngineSet, EngineState, GraphicsQuality, PartAppearance, PartLink};
use crate::wind::global_wind;

pub(crate) fn build(app: &mut App) {
    app.init_resource::<Grass>()
        .init_resource::<Leaves>()
        .add_systems(Update, (sync_grass, sway_grass, sway_leaves).chain().after(EngineSet::Sync));
}

fn strength(wind: Vec3) -> f32 {
    (wind.length() / 30.0).min(1.5)
}

fn hash(a: u32, b: u32) -> f32 {
    let mut h = a.wrapping_mul(0x9E37_79B9) ^ b.wrapping_mul(0x85EB_CA6B);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2C1B_3C6D);
    h ^= h >> 12;
    h = h.wrapping_mul(0x297A_2D39);
    h ^= h >> 15;
    (h & 0x00FF_FFFF) as f32 / 0x0100_0000 as f32
}

const BLADES_PER_STUD: f32 = 1.6;
const GROUPS: usize = 2;
const MOST_BLADES: usize = 24_000;

struct Blades {
    positions: Vec<[f32; 3]>,
    normals: Vec<[f32; 3]>,
    colors: Vec<[f32; 4]>,
    indices: Vec<u32>,
    bends: Vec<(usize, Vec3)>,
}

fn blades(voxels: &Voxels, chunk: (i32, i32, i32)) -> Option<Mesh> {
    if !voxels.cells_in_chunk(chunk).iter().any(|(_, m)| *m == Material::Grass) {
        return None;
    }
    let faces = crate::terrain_view::smooth_faces(voxels, chunk).remove(&Material::Grass)?;
    let mut out = Blades {
        positions: Vec::new(),
        normals: Vec::new(),
        colors: Vec::new(),
        indices: Vec::new(),
        bends: Vec::new(),
    };
    for (t, tri) in faces.indices.as_chunks::<3>().0.iter().enumerate() {
        let [a, b, c] = [0, 1, 2].map(|i| Vec3::from(faces.positions[tri[i] as usize]));
        let cross = (b - a).cross(c - a);
        let area = cross.length() * 0.5;
        let normal = cross.normalize_or_zero();
        if normal.y < 0.55 || area <= 0.0 {
            continue;
        }
        let seed = a.x.to_bits() ^ a.z.to_bits().rotate_left(13) ^ a.y.to_bits().rotate_left(7);
        let count = (area * BLADES_PER_STUD + hash(seed, t as u32)) as u32;
        for k in 0..count {
            if out.bends.len() >= MOST_BLADES {
                break;
            }
            let r = |n: u32| hash(seed, k * 8 + n);
            let (mut u, mut v) = (r(0), r(1));
            if u + v > 1.0 {
                (u, v) = (1.0 - u, 1.0 - v);
            }
            let root = a + (b - a) * u + (c - a) * v;
            let turn = r(2) * std::f32::consts::TAU;
            let side = Vec3::new(turn.cos(), 0.0, turn.sin());
            let height = 0.7 + r(3) * 0.9;
            let width = 0.12 + r(4) * 0.12;
            let lean = Vec3::new(r(5) - 0.5, 0.0, r(6) - 0.5) * height * 0.4;
            let shade = 0.85 + r(7) * 0.25;
            let first = out.positions.len() as u32;
            out.positions.push((root - side * width).into());
            out.positions.push((root + side * width).into());
            out.positions.push((root + Vec3::Y * height + lean).into());
            for _ in 0..3 {
                out.normals.push(normal.into());
            }
            out.colors.push([0.45 * shade, 0.5 * shade, 0.45 * shade, 1.0]);
            out.colors.push([0.45 * shade, 0.5 * shade, 0.45 * shade, 1.0]);
            out.colors.push([shade * 1.05, shade * 1.1, shade, 1.0]);
            out.indices.extend([first, first + 1, first + 2]);
            let group = usize::from(r(9) < 0.5);
            out.bends.push((group, Vec3::new(height * (0.8 + r(0) * 0.4), -0.15 * height, 0.0)));
        }
    }
    if out.bends.is_empty() {
        return None;
    }
    let vertices = out.positions.len();
    let mut targets = vec![MorphAttributes::default(); GROUPS * 2 * vertices];
    for target in 0..GROUPS * 2 {
        let (group, along_z) = (target / 2, target % 2 == 1);
        for (blade, (g, bend)) in out.bends.iter().enumerate() {
            if *g != group {
                continue;
            }
            let push = if along_z { Vec3::new(0.0, bend.y, bend.x) } else { *bend };
            targets[target * vertices + blade * 3 + 2].position = push;
        }
    }
    let mut mesh = Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::RENDER_WORLD)
        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, out.positions)
        .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, out.normals)
        .with_inserted_attribute(Mesh::ATTRIBUTE_COLOR, out.colors)
        .with_inserted_indices(Indices::U32(out.indices));
    mesh.set_morph_targets(targets);
    Some(mesh)
}

#[derive(Resource, Default)]
struct Grass {
    terrain: Option<playlibre_instance::InstanceId>,
    version: (u64, u64),
    revision: u64,
    eye: Option<Vec3>,
    wanted: Vec<(i32, i32, i32)>,
    drawn: HashMap<(i32, i32, i32), (u64, Option<Entity>)>,
    material: Option<Handle<StandardMaterial>>,
}

fn grass_reach(quality: Option<&GraphicsQuality>) -> f32 {
    match quality {
        Some(q) if q.is_phone() => 90.0,
        Some(q) => 120.0 + 100.0 * q.particles(),
        None => 200.0,
    }
}

fn print(voxels: &Voxels, c: (i32, i32, i32)) -> u64 {
    let mut p = 0u64;
    for d in [(0, 0, 0), (1, 0, 0), (-1, 0, 0), (0, 1, 0), (0, -1, 0), (0, 0, 1), (0, 0, -1)] {
        p = p.rotate_left(9) ^ voxels.chunk_fingerprint((c.0 + d.0, c.1 + d.1, c.2 + d.2));
    }
    p
}

fn middle(c: (i32, i32, i32)) -> Vec3 {
    (Vec3::new(c.0 as f32, c.1 as f32, c.2 as f32) + 0.5) * CHUNK_STUDS
}

#[allow(clippy::too_many_arguments)]
fn sync_grass(
    engine: NonSend<EngineState>,
    mut commands: Commands,
    mut grass: ResMut<Grass>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    cameras: Query<&GlobalTransform, With<CameraRig>>,
    quality: Option<Res<GraphicsQuality>>,
) {
    let grass = &mut *grass;
    let tree = engine.tree.borrow();
    let terrain = tree.terrain();
    let decorated = terrain
        .is_some_and(|t| matches!(tree.get_extra(t, "Decoration"), Ok(Some(PropertyValue::Bool(true)))));
    let empty = Voxels::default();
    let voxels = terrain.filter(|_| decorated).and_then(|t| tree.voxels(t).ok()).unwrap_or(&empty);
    if terrain != grass.terrain || voxels.is_empty() {
        for (_, (_, e)) in grass.drawn.drain() {
            if let Some(e) = e {
                commands.entity(e).despawn();
            }
        }
        grass.terrain = terrain;
        grass.wanted.clear();
        grass.eye = None;
        if voxels.is_empty() {
            return;
        }
    }
    let revision = terrain.and_then(|t| tree.revision(t).ok()).unwrap_or(0);
    let colour = match terrain.and_then(|t| tree.get_extra(t, "MaterialColor.Grass").ok().flatten()) {
        Some(PropertyValue::Color3(c)) => Color::srgb(c.r, c.g, c.b),
        _ => crate::terrain_view::terrain_color(Material::Grass),
    };
    let material = match &grass.material {
        Some(m) => {
            if revision != grass.revision
                && let Some(mut mat) = materials.get_mut(m)
            {
                mat.base_color = colour;
            }
            m.clone()
        }
        None => {
            let m = materials.add(StandardMaterial {
                base_color: colour,
                perceptual_roughness: 0.9,
                double_sided: true,
                cull_mode: None,
                ..default()
            });
            grass.material = Some(m.clone());
            m
        }
    };
    grass.revision = revision;
    let Some(eye) = cameras.iter().next().map(|t| t.translation()) else { return };
    let reach = grass_reach(quality.as_deref());
    let version = voxels.mark();
    let moved = grass.eye.is_none_or(|e| e.distance_squared(eye) > 16.0 * 16.0);
    if moved || version != grass.version {
        grass.eye = Some(eye);
        let near = reach + CHUNK_STUDS;
        let mut wanted: Vec<(i32, i32, i32)> =
            voxels.chunks().filter(|c| middle(*c).distance_squared(eye) < near * near).collect();
        wanted.sort_by(|a, b| middle(*b).distance_squared(eye).total_cmp(&middle(*a).distance_squared(eye)));
        let keep: HashSet<(i32, i32, i32)> = wanted.iter().copied().collect();
        let far = (near * 1.3) * (near * 1.3);
        let changed = version != grass.version;
        grass.drawn.retain(|c, (p, e)| {
            let stay = (keep.contains(c) || middle(*c).distance_squared(eye) < far)
                && (!changed || *p == print(voxels, *c));
            if !stay && let Some(e) = e {
                commands.entity(*e).despawn();
            }
            stay
        });
        wanted.retain(|c| !grass.drawn.contains_key(c));
        grass.wanted = wanted;
        grass.version = version;
    }
    let started = web_time::Instant::now();
    while let Some(chunk) = grass.wanted.pop() {
        let entity = blades(voxels, chunk).map(|mesh| {
            commands
                .spawn((
                    Mesh3d(meshes.add(mesh)),
                    MeshMaterial3d(material.clone()),
                    Transform::IDENTITY,
                    MeshMorphWeights::Value { weights: vec![0.0; GROUPS * 2] },
                    GrassChunk(middle(chunk)),
                    bevy::light::NotShadowCaster,
                ))
                .id()
        });
        grass.drawn.insert(chunk, (print(voxels, chunk), entity));
        if started.elapsed() > std::time::Duration::from_millis(3) {
            break;
        }
    }
}

#[derive(Component)]
struct GrassChunk(Vec3);

fn sway_grass(
    engine: NonSend<EngineState>,
    time: Res<Time>,
    mut chunks: Query<(&GrassChunk, &mut MeshMorphWeights)>,
) {
    let wind = crate::view::to_bevy(global_wind(&engine.tree.borrow()));
    let flat = Vec3::new(wind.x, 0.0, wind.z);
    let s = strength(flat);
    let dir = flat.normalize_or_zero();
    let t = time.elapsed_secs();
    for (chunk, mut weights) in &mut chunks {
        let MeshMorphWeights::Value { weights } = &mut *weights else { continue };
        let phase = chunk.0.dot(dir) * 0.06;
        for group in 0..GROUPS {
            let gust = (t * (1.6 + 0.6 * s) - phase + group as f32 * 1.9).sin();
            let lean = s * (0.35 + 0.2 * gust);
            let want = [dir.x * lean, dir.z * lean];
            for (i, w) in want.into_iter().enumerate() {
                let slot = &mut weights[group * 2 + i];
                if (*slot - w).abs() > 1e-4 {
                    *slot = w;
                }
            }
        }
    }
}

#[derive(Resource, Default)]
struct Leaves {
    frame: u32,
    grassy: HashSet<Entity>,
    swaying: HashMap<Entity, (Transform, Transform, f32)>,
}

fn leafy(tree: &InstanceTree, id: playlibre_instance::InstanceId, look: &PartAppearance) -> bool {
    if !matches!(look.material, Material::LeafyGrass | Material::Grass) {
        return false;
    }
    if tree.get_bool(id, Property::Anchored) != Some(true) {
        return false;
    }
    let Some(size) = tree.get_vec3(id, Property::Size) else { return false };
    let widest = size.x.max(size.z);
    size.y >= widest * 0.3 && size.x.max(size.y).max(size.z) <= 60.0
}

fn sway_leaves(
    engine: NonSend<EngineState>,
    time: Res<Time>,
    changes: Res<crate::part_changes::PartChanges>,
    mut leaves: ResMut<Leaves>,
    looks: Query<&PartAppearance, crate::clusters::Seen>,
    mut parts: Query<(&PartLink, &PartAppearance, &mut Transform), crate::clusters::Seen>,
) {
    let leaves = &mut *leaves;
    for e in changes.of(crate::part_changes::LOOK) {
        if looks.get(e).is_ok_and(|look| matches!(look.material, Material::LeafyGrass | Material::Grass)) {
            leaves.grassy.insert(e);
        } else {
            leaves.grassy.remove(&e);
        }
    }
    let tree = engine.tree.borrow();
    let wind = crate::view::to_bevy(global_wind(&tree));
    let flat = Vec3::new(wind.x, 0.0, wind.z);
    let s = strength(flat);
    if s <= 0.0 {
        for (e, (rest, _, _)) in leaves.swaying.drain() {
            if let Ok((_, _, mut t)) = parts.get_mut(e) {
                *t = rest;
            }
        }
        return;
    }
    leaves.frame = leaves.frame.wrapping_add(1);
    if leaves.frame % 30 == 1 {
        let mut now = HashMap::new();
        let grassy = &mut leaves.grassy;
        grassy.retain(|e| looks.contains(*e));
        for (e, (link, look, t)) in grassy.iter().filter_map(|e| Some((*e, parts.get(*e).ok()?))) {
            if !leafy(&tree, link.0, look) {
                continue;
            }
            let kept = leaves.swaying.remove(&e);
            now.insert(
                e,
                kept.unwrap_or_else(|| {
                    (*t, *t, hash(link.0.to_bits() as u32, (link.0.to_bits() >> 32) as u32))
                }),
            );
        }
        for (e, (rest, _, _)) in leaves.swaying.drain() {
            if let Ok((_, _, mut t)) = parts.get_mut(e) {
                *t = rest;
            }
        }
        leaves.swaying = now;
    }
    let axis = Vec3::Y.cross(flat.normalize_or_zero());
    let t = time.elapsed_secs();
    leaves.swaying.retain(|e, (rest, swayed, phase)| {
        let Ok((_, _, mut now)) = parts.get_mut(*e) else { return false };
        if *now != *swayed {
            *rest = *now;
        }
        let wave = (t * (1.1 + 0.4 * s) + *phase * std::f32::consts::TAU).sin();
        let angle = s * (0.03 + 0.025 * wave);
        let pivot = rest.translation - Vec3::Y * rest.scale.y * 0.5;
        let turn = Quat::from_axis_angle(axis, angle);
        let mut next = *rest;
        next.translation = pivot + turn * (rest.translation - pivot);
        next.rotation = turn * rest.rotation;
        *now = next;
        *swayed = next;
        true
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grass_grows_on_grass_tops_only() {
        let mut v = Voxels::default();
        let axes = [
            playlibre_instance::Vec3::new(1.0, 0.0, 0.0),
            playlibre_instance::Vec3::new(0.0, 1.0, 0.0),
            playlibre_instance::Vec3::new(0.0, 0.0, 1.0),
        ];
        v.fill_block(
            playlibre_instance::Vec3::new(32.0, 8.0, 32.0),
            axes,
            playlibre_instance::Vec3::new(48.0, 8.0, 48.0),
            Some(Material::Grass),
        );
        v.fill_block(
            playlibre_instance::Vec3::new(-32.0, 8.0, -32.0),
            axes,
            playlibre_instance::Vec3::new(48.0, 8.0, 48.0),
            Some(Material::Rock),
        );
        let grown: Vec<Mesh> = v.chunks().filter_map(|c| blades(&v, c)).collect();
        assert!(!grown.is_empty());
        for mesh in &grown {
            let vertices = mesh.count_vertices();
            assert_eq!(mesh.get_morph_targets().map(|t| t.len()), Some(vertices * GROUPS * 2));
        }
        let rock =
            v.chunks().filter(|c| middle(*c).x < 0.0 && middle(*c).z < 0.0).filter_map(|c| blades(&v, c));
        assert_eq!(rock.count(), 0);
    }

    /// Bushes that stand still long enough are drawn as pieces of a cluster.
    #[test]
    fn bushes_in_a_cluster_sway_once_the_wind_blows() {
        use playlibre_instance::{ClassKind, InstanceTree, PropertyValue, Vec3 as V3};
        let mut tree = InstanceTree::new();
        let ws = tree.workspace();
        let bush = tree.create(ClassKind::Part, "Bush").unwrap();
        tree.set(bush, Property::Anchored, PropertyValue::Bool(true)).unwrap();
        tree.set(bush, Property::Size, PropertyValue::Vec3(V3::new(4.0, 4.0, 4.0))).unwrap();
        tree.set_parent(bush, Some(ws)).unwrap();
        let mut app = App::new();
        app.world_mut().register_disabling_component::<crate::clusters::InCluster>();
        app.insert_non_send(EngineState::new(tree))
            .init_resource::<Time>()
            .init_resource::<Leaves>()
            .init_resource::<crate::part_changes::PartChanges>()
            .add_systems(Update, (crate::part_changes::note_changes, sway_leaves).chain());
        let look = PartAppearance {
            color: Color::WHITE,
            transparency: 0.0,
            material: Material::LeafyGrass,
            texture_repeat: 1.0,
            reflectance: 0.0,
            shadow: true,
        };
        let drawn = app.world_mut().spawn((PartLink(bush), look, Transform::default())).id();
        let mut changes = app.world_mut().resource_mut::<crate::part_changes::PartChanges>();
        changes.note(drawn, crate::part_changes::LOOK);
        app.update();
        app.world_mut().entity_mut(drawn).insert(crate::clusters::InCluster);
        for _ in 0..40 {
            app.update();
        }
        let tree = app.world().non_send::<EngineState>().tree.clone();
        let wind = PropertyValue::Vec3(V3::new(20.0, 0.0, 0.0));
        tree.borrow_mut().set_extra(ws, "GlobalWind", Some(wind)).unwrap();
        for _ in 0..40 {
            app.update();
        }
        assert_ne!(app.world().get::<Transform>(drawn).unwrap().rotation, Quat::IDENTITY);
    }
}
