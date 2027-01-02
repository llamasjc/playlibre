use bevy::asset::RenderAssetUsages;
use bevy::camera::primitives::Aabb;
use bevy::camera::visibility::VisibilityRange;
use bevy::light::NotShadowCaster;
use bevy::mesh::{Indices, PrimitiveTopology};
use bevy::prelude::*;
use bevy::tasks::{AsyncComputeTaskPool, Task, block_on, poll_once};
use std::sync::Arc;

use crate::clusters::Cluster;

type FastMap<K, V> = bevy::platform::collections::HashMap<K, V>;

pub(crate) const NEAR_GRID: f32 = 1.5;
const FAR_GRID: f32 = 4.0;
pub(crate) const NEAR_AREA: f32 = 0.05;
const FAR_AREA: f32 = 1.0;
const CHECK_EVERY: u32 = 30;
const STABLE: u8 = 2;
const SEND_FRAMES: u32 = 10;
const SLACK: f32 = 0.9;
const FADE: f32 = 0.4;
const BAND: f32 = 256.0;

#[derive(Default)]
pub(crate) struct Rough {
    pub points: Vec<Vec3>,
    pub colours: Vec<[u8; 4]>,
    pub triangles: Vec<[u32; 3]>,
}

#[derive(Component, Clone)]
pub(crate) struct FarShape {
    pub cell: IVec3,
    pub rough: Arc<Rough>,
    pub lo: Vec3,
    pub hi: Vec3,
}

pub(crate) fn simplify(
    points: &[Vec3],
    colours: &[[u8; 4]],
    triangles: &[[u32; 3]],
    grid: f32,
    by_colour: bool,
    area: f32,
) -> Rough {
    let mut slot: FastMap<(IVec3, u32), u32> = FastMap::default();
    let mut sums: Vec<(Vec3, [u32; 4], u32)> = Vec::new();
    let remap: Vec<u32> = points
        .iter()
        .zip(colours)
        .map(|(p, c)| {
            let tone = if by_colour {
                u32::from(c[0] >> 3) | u32::from(c[1] >> 3) << 5 | u32::from(c[2] >> 3) << 10
            } else {
                0
            };
            let key = ((*p / grid).floor().as_ivec3(), tone);
            let i = *slot.entry(key).or_insert_with(|| {
                sums.push((Vec3::ZERO, [0; 4], 0));
                sums.len() as u32 - 1
            });
            let s = &mut sums[i as usize];
            s.0 += *p;
            for k in 0..4 {
                s.1[k] += u32::from(c[k]);
            }
            s.2 += 1;
            i
        })
        .collect();
    let points: Vec<Vec3> = sums.iter().map(|s| s.0 / s.2 as f32).collect();
    let colours: Vec<[u8; 4]> = sums.iter().map(|s| s.1.map(|c| (c / s.2) as u8)).collect();
    let mut seen = bevy::platform::collections::HashSet::<[u32; 3]>::default();
    let mut kept = Vec::new();
    for t in triangles {
        let t = t.map(|i| remap[i as usize]);
        if t[0] == t[1] || t[1] == t[2] || t[0] == t[2] {
            continue;
        }
        let [a, b, c] = t.map(|i| points[i as usize]);
        if (b - a).cross(c - a).length() * 0.5 < area {
            continue;
        }
        let mut key = t;
        key.sort_unstable();
        if seen.insert(key) {
            kept.push(t);
        }
    }
    let mut used = vec![u32::MAX; points.len()];
    let mut out = Rough::default();
    for t in &mut kept {
        for i in t.iter_mut() {
            if used[*i as usize] == u32::MAX {
                used[*i as usize] = out.points.len() as u32;
                out.points.push(points[*i as usize]);
                out.colours.push(colours[*i as usize]);
            }
            *i = used[*i as usize];
        }
    }
    out.triangles = kept;
    out
}

type Corner = ([u32; 3], [u32; 3], [u8; 4]);

fn mesh_of(rough: &Rough) -> Option<(Mesh, Aabb)> {
    if rough.triangles.is_empty() {
        return None;
    }
    let mut positions = Vec::new();
    let mut normals = Vec::new();
    let mut colours = Vec::new();
    let mut indices = Vec::with_capacity(rough.triangles.len() * 3);
    let mut slot: FastMap<Corner, u32> = FastMap::default();
    let (mut lo, mut hi) = (Vec3::MAX, Vec3::MIN);
    for t in &rough.triangles {
        let [a, b, c] = t.map(|i| rough.points[i as usize]);
        let normal = (b - a).cross(c - a).normalize_or_zero();
        let mut sum = [0u32; 4];
        for i in t {
            for k in 0..4 {
                sum[k] += u32::from(rough.colours[*i as usize][k]);
            }
        }
        let tone = sum.map(|s| (s / 3) as u8);
        let [r, g, b2, a2] = tone;
        for p in [a, b, c] {
            lo = lo.min(p);
            hi = hi.max(p);
            let key = (
                p.to_array().map(f32::to_bits),
                (normal * 64.0).round().as_ivec3().to_array().map(|v| v as u32),
                tone,
            );
            let i = *slot.entry(key).or_insert_with(|| {
                positions.push(p.to_array());
                normals.push(normal.to_array());
                colours.push(Color::srgba_u8(r, g, b2, a2).to_linear().to_f32_array());
                positions.len() as u32 - 1
            });
            indices.push(i);
        }
    }
    let mut mesh = Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::RENDER_WORLD);
    mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, positions);
    mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, normals);
    mesh.insert_attribute(Mesh::ATTRIBUTE_COLOR, colours);
    mesh.insert_indices(Indices::U32(indices));
    crate::view::pack_mesh(&mut mesh);
    Some((mesh, Aabb::from_min_max(lo, hi)))
}

type Made = [Option<(Mesh, Aabb)>; 2];

fn join(parts: Vec<Arc<Rough>>) -> Made {
    let mut all = Rough::default();
    for part in &parts {
        let base = all.points.len() as u32;
        all.points.extend_from_slice(&part.points);
        all.colours.extend_from_slice(&part.colours);
        all.triangles.extend(part.triangles.iter().map(|t| t.map(|i| i + base)));
    }
    let rougher = simplify(&all.points, &all.colours, &all.triangles, FAR_GRID, false, FAR_AREA);
    [mesh_of(&all), mesh_of(&rougher)]
}

struct Area {
    members: Vec<Entity>,
    seen: Vec<Entity>,
    stable: u8,
    making: Option<(Vec<Entity>, Vec3, Vec3, Task<Made>)>,
    meshes: [Option<Entity>; 2],
    lo: Vec3,
    hi: Vec3,
    from: u32,
    level: u8,
    fade: Option<(u8, f32)>,
}

#[derive(Resource, Default)]
pub(crate) struct FarAreas {
    frame: u32,
    areas: FastMap<IVec3, Area>,
    material: Option<Handle<StandardMaterial>>,
    old: Vec<(Entity, u32)>,
}

fn fade_in(d: f32, t: f32) -> VisibilityRange {
    let x = d - t * BAND;
    VisibilityRange { start_margin: x..x + BAND, end_margin: d + 2.0 * BAND..d + 3.0 * BAND, use_aabb: false }
}

fn fade_out(d: f32, t: f32) -> VisibilityRange {
    let x = d - t * BAND;
    VisibilityRange { start_margin: -2.0..-1.0, end_margin: x..x + BAND, use_aabb: false }
}

fn step(t: f32) -> f32 {
    ((t * 16.0).ceil() / 16.0).clamp(1.0 / 16.0, 1.0)
}

fn set_range(
    commands: &mut Commands,
    entity: Entity,
    now: Option<&VisibilityRange>,
    want: Option<VisibilityRange>,
) {
    if now == want.as_ref() {
        return;
    }
    match want {
        Some(range) => commands.entity(entity).insert(range),
        None => commands.entity(entity).remove::<VisibilityRange>(),
    };
}

fn fogged((near, far): (f32, f32), end: f32) -> (f32, f32) {
    (near.min(end * 0.6), far.min(end))
}

fn level(at: f32, now: u8, (near, far): (f32, f32)) -> u8 {
    let up = |d: f32, on: bool| if on { at >= d * SLACK } else { at >= d };
    if up(far, now >= 2) {
        2
    } else if up(near, now >= 1) {
        1
    } else {
        0
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn far_detail(
    mut commands: Commands,
    mut state: ResMut<FarAreas>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    clusters: Query<(Entity, &FarShape, &Visibility, Option<&VisibilityRange>), With<Cluster>>,
    mut drawn: Query<(&mut Visibility, Option<&VisibilityRange>), Without<Cluster>>,
    quality: Option<Res<crate::view::GraphicsQuality>>,
    fog: Option<Res<crate::view::FogEnd>>,
    cameras: Query<&GlobalTransform, With<crate::view::CameraRig>>,
    beat: Res<crate::beat::Beat>,
    time: Res<Time>,
) {
    let state = &mut *state;
    state.frame = state.frame.wrapping_add(u32::from(beat.due()));
    let frame = state.frame;
    let reach = quality.as_ref().map_or((400.0, 1000.0), |q| q.far_detail());
    let reach = fog.map_or(reach, |f| fogged(reach, f.0));

    if beat.due() && frame.is_multiple_of(CHECK_EVERY) {
        let mut found: FastMap<IVec3, Vec<(Entity, &FarShape)>> = FastMap::default();
        for (entity, shape, shown, _) in &clusters {
            if *shown == Visibility::Visible {
                found.entry(shape.cell).or_default().push((entity, shape));
            }
        }
        state.areas.retain(|cell, area| {
            if found.contains_key(cell) || area.making.is_some() {
                return true;
            }
            for mesh in area.meshes.iter().flatten() {
                commands.entity(*mesh).despawn();
            }
            false
        });
        for (cell, mut list) in found {
            list.sort_unstable_by_key(|(e, _)| *e);
            let now: Vec<Entity> = list.iter().map(|(e, _)| *e).collect();
            let area = state.areas.entry(cell).or_insert_with(|| Area {
                members: Vec::new(),
                seen: Vec::new(),
                stable: 0,
                making: None,
                meshes: [None; 2],
                lo: Vec3::ZERO,
                hi: Vec3::ZERO,
                from: u32::MAX,
                level: 0,
                fade: None,
            });
            if now == area.members || area.making.is_some() {
                area.stable = 0;
                continue;
            }
            if now == area.seen {
                area.stable = area.stable.saturating_add(1);
            } else {
                area.seen.clone_from(&now);
                area.stable = 0;
            }
            if area.stable < STABLE {
                continue;
            }
            let (lo, hi) =
                list.iter().fold((Vec3::MAX, Vec3::MIN), |(lo, hi), (_, s)| (lo.min(s.lo), hi.max(s.hi)));
            let parts: Vec<Arc<Rough>> = list.iter().map(|(_, s)| s.rough.clone()).collect();
            let task = AsyncComputeTaskPool::get_or_init(bevy::tasks::TaskPool::default)
                .spawn(async move { join(parts) });
            area.making = Some((now, lo, hi, task));
        }
    }

    let material = state
        .material
        .get_or_insert_with(|| {
            materials.add(StandardMaterial {
                perceptual_roughness: 1.0,
                reflectance: 0.2,
                double_sided: true,
                cull_mode: None,
                ..default()
            })
        })
        .clone();
    state.old.retain(|(old, at)| {
        if frame < *at {
            return true;
        }
        commands.entity(*old).despawn();
        false
    });
    for area in state.areas.values_mut() {
        let Some((_, _, _, task)) = &mut area.making else { continue };
        if !task.is_finished() {
            continue;
        }
        let Some((members, lo, hi, task)) = area.making.take() else { continue };
        let made = block_on(poll_once(task)).unwrap_or([None, None]);
        for (k, made) in made.into_iter().enumerate() {
            if let Some(old) = area.meshes[k].take() {
                state.old.push((old, frame + SEND_FRAMES));
            }
            let Some((mesh, aabb)) = made else { continue };
            let shown =
                if usize::from(area.level) == k + 1 { Visibility::Visible } else { Visibility::Hidden };
            area.meshes[k] = Some(
                commands
                    .spawn((
                        Mesh3d(meshes.add(mesh)),
                        MeshMaterial3d(material.clone()),
                        aabb,
                        Transform::IDENTITY,
                        shown,
                        NotShadowCaster,
                        crate::near_first::Spread,
                    ))
                    .id(),
            );
        }
        if area.meshes == [None, None] {
            area.level = 0;
        }
        area.members = members;
        area.lo = lo;
        area.hi = hi;
        area.from = area.from.min(frame + SEND_FRAMES);
    }

    let eyes: Vec<Vec3> = cameras.iter().map(GlobalTransform::translation).collect();
    let d = eyes.first().map(|eye| eye.length());
    let dt = time.delta_secs() / FADE;
    for area in state.areas.values_mut() {
        if let Some((_, t)) = &mut area.fade {
            *t += dt;
            if *t >= 1.0 || d.is_none() {
                area.fade = None;
            }
        }
        if area.fade.is_none() {
            let near = eyes
                .iter()
                .map(|eye| eye.clamp(area.lo, area.hi).distance(*eye))
                .fold(f32::INFINITY, f32::min);
            let mut want = if frame >= area.from { level(near, area.level, reach) } else { 0 };
            if want == 2 && area.meshes[1].is_none() {
                want = 1;
            }
            if want == 1 && area.meshes[0].is_none() {
                want = 0;
            }
            if want != area.level {
                area.fade = d.map(|_| (area.level, 0.0));
                area.level = want;
            }
        }
        for (k, mesh) in area.meshes.iter().enumerate() {
            let Some(mesh) = mesh else { continue };
            let Ok((mut shown, range)) = drawn.get_mut(*mesh) else { continue };
            let at = k as u8 + 1;
            let (show, want) = match (area.fade, d) {
                (Some((_, t)), Some(d)) if at == area.level => (true, Some(fade_in(d, step(t)))),
                (Some((from, t)), Some(d)) if at == from => (true, Some(fade_out(d, step(t)))),
                _ => (at == area.level, None),
            };
            set_range(&mut commands, *mesh, range, want);
            shown.set_if_neq(if show { Visibility::Visible } else { Visibility::Hidden });
        }
    }

    for (entity, shape, _, range) in &clusters {
        let want = match state.areas.get(&shape.cell) {
            Some(a) if a.members.binary_search(&entity).is_ok() => match (a.fade, d) {
                (Some((0, t)), Some(d)) if a.level > 0 => Some(fade_out(d, step(t))),
                (Some((from, t)), Some(d)) if from > 0 && a.level == 0 => Some(fade_in(d, step(t))),
                _ if a.level > 0 => Some(VisibilityRange::abrupt(0.0, 0.0)),
                _ => None,
            },
            _ => None,
        };
        set_range(&mut commands, entity, range, want);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cube(at: Vec3, size: f32) -> (Vec<Vec3>, Vec<[u32; 3]>) {
        let mut points = Vec::new();
        for i in 0..8 {
            let c = Vec3::new((i & 1) as f32, ((i >> 1) & 1) as f32, ((i >> 2) & 1) as f32);
            points.push(at + (c - 0.5) * size);
        }
        let faces = [[0, 1, 3, 2], [4, 6, 7, 5], [0, 4, 5, 1], [2, 3, 7, 6], [0, 2, 6, 4], [1, 5, 7, 3]];
        let mut triangles = Vec::new();
        for f in faces {
            triangles.push([f[0], f[1], f[2]]);
            triangles.push([f[0], f[2], f[3]]);
        }
        (points, triangles)
    }

    #[test]
    fn small_things_go() {
        let (points, triangles) = cube(Vec3::new(10.3, 10.3, 10.3), 0.2);
        let colours = vec![[255; 4]; points.len()];
        let rough = simplify(&points, &colours, &triangles, NEAR_GRID, true, NEAR_AREA);
        assert!(rough.triangles.is_empty());
    }

    #[test]
    fn big_things_stay() {
        let (points, triangles) = cube(Vec3::new(0.5, 0.5, 0.5), 8.0);
        let colours = vec![[200, 10, 10, 255]; points.len()];
        let rough = simplify(&points, &colours, &triangles, NEAR_GRID, true, NEAR_AREA);
        assert_eq!(rough.triangles.len(), 12);
        let (mesh, aabb) = mesh_of(&rough).unwrap();
        assert_eq!(mesh.count_vertices(), 24);
        assert!((Vec3::from(aabb.half_extents) - Vec3::splat(4.0)).length() < 1e-3);
    }

    #[test]
    fn rougher_is_smaller() {
        let mut all = Rough::default();
        for x in 0..20 {
            for z in 0..20 {
                let (points, triangles) = cube(Vec3::new(x as f32, 0.0, z as f32), 1.0);
                let base = all.points.len() as u32;
                all.colours.extend(points.iter().map(|_| [(x * 10) as u8, 100, (z * 10) as u8, 255]));
                all.points.extend(points);
                all.triangles.extend(triangles.iter().map(|t| t.map(|i| i + base)));
            }
        }
        let near = simplify(&all.points, &all.colours, &all.triangles, NEAR_GRID, true, NEAR_AREA);
        let far = simplify(&near.points, &near.colours, &near.triangles, FAR_GRID, false, FAR_AREA);
        assert!(near.triangles.len() <= all.triangles.len());
        assert!(
            far.triangles.len() * 4 < all.triangles.len(),
            "{} of {}",
            far.triangles.len(),
            all.triangles.len()
        );
        assert!(!far.triangles.is_empty());
    }

    fn dither(d: f32, r: &VisibilityRange) -> i32 {
        let (x, y, z, w) = (r.start_margin.start, r.start_margin.end, r.end_margin.start, r.end_margin.end);
        let (offset, lo, hi) = if d >= z { (0, z, w) } else { (-16, x, y) };
        offset + (((d - lo) / (hi - lo) * 16.0).round() as i32).clamp(0, 16)
    }

    fn drawn(level: i32, threshold: i32) -> bool {
        level == 0
            || !(level <= -16 || level >= 16)
                && !(level >= 0 && level + threshold >= 16 || level < 0 && 1 + level + threshold <= 0)
    }

    #[test]
    fn fades_cover_every_pixel_once() {
        for d in [12.0, 300.0, 2500.0, 9000.0] {
            for i in 0..=16 {
                let t = step(i as f32 / 16.0);
                for lag in [-3.0, 0.0, 3.0] {
                    let (a, b) = (dither(d + lag, &fade_in(d, t)), dither(d + lag, &fade_out(d, t)));
                    for threshold in 0..16 {
                        let shown = [drawn(a, threshold), drawn(b, threshold)];
                        assert!(shown[0] != shown[1], "d {d} t {t} lag {lag} threshold {threshold}");
                    }
                }
            }
        }
    }

    #[test]
    fn fog_brings_rough_levels_in() {
        assert_eq!(fogged((250.0, 620.0), f32::INFINITY), (250.0, 620.0));
        assert_eq!(fogged((250.0, 620.0), 300.0), (180.0, 300.0));
        assert_eq!(fogged((250.0, 620.0), 1000.0), (250.0, 620.0));
    }

    #[test]
    fn levels_hold_near_the_line() {
        let reach = (200.0, 500.0);
        assert_eq!(level(100.0, 0, reach), 0);
        assert_eq!(level(210.0, 0, reach), 1);
        assert_eq!(level(190.0, 1, reach), 1);
        assert_eq!(level(170.0, 1, reach), 0);
        assert_eq!(level(600.0, 0, reach), 2);
        assert_eq!(level(460.0, 2, reach), 2);
        assert_eq!(level(440.0, 2, reach), 1);
    }
}
