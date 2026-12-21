//! Skips drawing parts and clusters wholly hidden behind big blocks.

use std::any::TypeId;
use std::sync::atomic::{AtomicUsize, Ordering};

use bevy::camera::primitives::Aabb;
use bevy::camera::visibility::{
    NoFrustumCulling, VisibilitySystems, VisibleEntities, check_visibility_cpu_culling,
};
use bevy::math::{Affine3A, Vec3A};
use bevy::prelude::*;
use bevy::tasks::{ComputeTaskPool, ParallelSlice};
use playlibre_instance::{Material, PartShape};

use crate::clusters::{Cluster, Clusters};
use crate::view::{
    CameraRig, GraphicsQuality, PartAppearance, PartGeometry, PartLink, PartMeshFile, PartSurface,
};

/// Blocks whose second longest side is shorter than this don't hide things.
const MIN_SIDE: f32 = 4.0;
/// How often the blocks that might hide things are looked for, in frames.
const GATHER_EVERY: u32 = 30;

static HIDDEN: AtomicUsize = AtomicUsize::new(0);

/// Parts and clusters left out last frame for being behind something.
pub fn hidden() -> usize {
    HIDDEN.load(Ordering::Relaxed)
}

#[derive(Resource)]
pub struct Occlusion {
    pub on: bool,
    width: usize,
    height: usize,
    levels: Vec<(usize, usize, Vec<f32>)>,
    corners: Vec<f32>,
    candidates: Vec<Candidate>,
    picked: Vec<(f32, Entity)>,
    frame: u32,
}

impl Default for Occlusion {
    fn default() -> Self {
        Self {
            on: true,
            width: 0,
            height: 0,
            levels: Vec::new(),
            corners: Vec::new(),
            candidates: Vec::new(),
            picked: Vec::new(),
            frame: 0,
        }
    }
}

/// A block big enough to hide things, as it was when last gathered: where
/// it is and how big, to rank it each frame without looking it up. The
/// ones ranked highest are looked up again (where they are now, whether
/// they are still opaque and shown) before they are drawn.
#[derive(Clone, Copy)]
struct Candidate {
    entity: Entity,
    center: Vec3A,
    radius: f32,
    /// Its two longest sides multiplied.
    area: f32,
}

pub(crate) fn build(app: &mut App) {
    app.init_resource::<Occlusion>().add_systems(
        PostUpdate,
        cull.in_set(VisibilitySystems::CheckVisibility).after(check_visibility_cpu_culling),
    );
}

type Blocker = (
    &'static GlobalTransform,
    &'static PartAppearance,
    &'static InheritedVisibility,
    &'static PartGeometry,
    &'static PartMeshFile,
    Option<&'static PartSurface>,
);

type Shown = (Or<(With<PartLink>, With<Cluster>)>, Without<NoFrustumCulling>);

fn opaque_block(
    geometry: &PartGeometry,
    file: &PartMeshFile,
    surface: Option<&PartSurface>,
    look: &PartAppearance,
) -> bool {
    geometry.0 == PartShape::Block
        && file.0.is_empty()
        && surface.is_none_or(|s| s.0.is_none())
        && look.transparency < 0.01
        && !matches!(look.material, Material::Glass | Material::ForceField)
}

struct Eye {
    view: Affine3A,
    sx: f32,
    sy: f32,
    near: f32,
}

impl Eye {
    fn rect(&self, world: &Affine3A, center: Vec3A, half: Vec3A) -> Option<([f32; 4], f32)> {
        let m = self.view * *world;
        let c = m.transform_point3a(center);
        let axes = [m.matrix3.x_axis * half.x, m.matrix3.y_axis * half.y, m.matrix3.z_axis * half.z];
        let mut r = [f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY];
        let mut nearest = f32::INFINITY;
        for k in 0..8 {
            let s = |b: usize| if k & (1 << b) != 0 { 1.0 } else { -1.0 };
            let p = c + axes[0] * s(0) + axes[1] * s(1) + axes[2] * s(2);
            let z = -p.z;
            if z <= self.near {
                return None;
            }
            let (x, y) = (self.sx * p.x / z, self.sy * p.y / z);
            r = [r[0].min(x), r[1].min(y), r[2].max(x), r[3].max(y)];
            nearest = nearest.min(z);
        }
        Some((r, nearest))
    }

    fn sphere_rect(&self, center: Vec3A, radius: f32) -> Option<([f32; 4], f32)> {
        let c = self.view.transform_point3a(center);
        let z = -c.z;
        let (near, far) = (z - radius, z + radius);
        if near <= self.near {
            return None;
        }
        let span = |v: f32, scale: f32| {
            let lo = (v - radius) / if v - radius < 0.0 { near } else { far };
            let hi = (v + radius) / if v + radius > 0.0 { near } else { far };
            (scale * lo, scale * hi)
        };
        let (x0, x1) = span(c.x, self.sx);
        let (y0, y1) = span(c.y, self.sy);
        Some(([x0, y0, x1, y1], near))
    }
}

impl Occlusion {
    fn resize(&mut self, width: usize, height: usize) {
        if (self.width, self.height) == (width, height) {
            return;
        }
        (self.width, self.height) = (width, height);
        self.corners = vec![f32::INFINITY; (width + 1) * (height + 1)];
        self.levels.clear();
        let (mut w, mut h) = (width, height);
        loop {
            self.levels.push((w, h, vec![f32::INFINITY; w * h]));
            if w == 1 && h == 1 {
                break;
            }
            (w, h) = (w.div_ceil(2), h.div_ceil(2));
        }
    }

    fn draw(&mut self, eye: &Eye, world: &Affine3A) {
        let m = eye.view * *world;
        let c = m.translation;
        let mut units = [Vec3A::ZERO; 3];
        let mut half = [0.0; 3];
        let mut from = [0.0; 3];
        for (k, axis) in [m.matrix3.x_axis, m.matrix3.y_axis, m.matrix3.z_axis].into_iter().enumerate() {
            let length = axis.length();
            if length < 1e-4 {
                return;
            }
            units[k] = axis / length;
            half[k] = length * 0.5;
            from[k] = -c.dot(units[k]);
        }
        if (0..3).all(|k| from[k].abs() < half[k]) {
            return;
        }
        let (w, h) = (self.width, self.height);
        let (i0, j0, i1, j1) = match eye.rect(world, Vec3A::ZERO, Vec3A::splat(0.5)) {
            Some((r, _)) => {
                let col = |x: f32| ((x + 1.0) * 0.5 * w as f32).clamp(0.0, w as f32);
                let row = |y: f32| ((1.0 - y) * 0.5 * h as f32).clamp(0.0, h as f32);
                (
                    col(r[0]).floor() as usize,
                    row(r[3]).floor() as usize,
                    col(r[2]).ceil() as usize,
                    row(r[1]).ceil() as usize,
                )
            }
            None => (0, 0, w, h),
        };
        if i0 >= i1 || j0 >= j1 {
            return;
        }
        let stride = w + 1;
        let du = units.map(|n| 2.0 * n.x / (eye.sx * w as f32));
        let dv = units.map(|n| -2.0 * n.y / (eye.sy * h as f32));
        let base = units.map(|n| -n.x / eye.sx + n.y / eye.sy - n.z);
        for j in j0..=j1 {
            let row = &mut self.corners[j * stride..(j + 1) * stride];
            for (i, corner) in row.iter_mut().enumerate().take(i1 + 1).skip(i0) {
                let (mut enter, mut exit) = (f32::NEG_INFINITY, f32::INFINITY);
                for k in 0..3 {
                    let dk = base[k] + du[k] * i as f32 + dv[k] * j as f32;
                    if dk.abs() < 1e-7 {
                        if from[k].abs() > half[k] {
                            exit = f32::NEG_INFINITY;
                        }
                        continue;
                    }
                    let inv = 1.0 / dk;
                    let a = (-half[k] - from[k]) * inv;
                    let b = (half[k] - from[k]) * inv;
                    enter = enter.max(a.min(b));
                    exit = exit.min(a.max(b));
                }
                *corner = if enter <= exit && enter >= eye.near { enter } else { f32::INFINITY };
            }
        }
        let depth = &mut self.levels[0].2;
        for j in j0..j1 {
            for i in i0..i1 {
                let at = j * stride + i;
                let d = self.corners[at]
                    .max(self.corners[at + 1])
                    .max(self.corners[at + stride])
                    .max(self.corners[at + stride + 1]);
                let px = &mut depth[j * w + i];
                if d < *px {
                    *px = d;
                }
            }
        }
    }

    fn shrink(&mut self) {
        for l in 1..self.levels.len() {
            let (done, rest) = self.levels.split_at_mut(l);
            let (pw, ph, prev) = &done[l - 1];
            let (w, h, next) = &mut rest[0];
            for y in 0..*h {
                let (y0, y1) = (2 * y, (2 * y + 1).min(ph - 1));
                for x in 0..*w {
                    let (x0, x1) = (2 * x, (2 * x + 1).min(pw - 1));
                    next[y * *w + x] = prev[y0 * pw + x0]
                        .max(prev[y0 * pw + x1])
                        .max(prev[y1 * pw + x0])
                        .max(prev[y1 * pw + x1]);
                }
            }
        }
    }

    fn behind(&self, r: [f32; 4], nearest: f32) -> bool {
        let (w, h) = (self.width as f32, self.height as f32);
        if r[2] < -1.0 || r[0] > 1.0 || r[3] < -1.0 || r[1] > 1.0 {
            return false;
        }
        let col = |x: f32| ((x + 1.0) * 0.5 * w).clamp(0.0, w - 1.0) as usize;
        let row = |y: f32| ((1.0 - y) * 0.5 * h).clamp(0.0, h - 1.0) as usize;
        let (mut x0, mut x1, mut y0, mut y1) = (col(r[0]), col(r[2]), row(r[3]), row(r[1]));
        let mut level = 0;
        while (x1 - x0 > 3 || y1 - y0 > 3) && level + 1 < self.levels.len() {
            (x0, x1, y0, y1) = (x0 / 2, x1 / 2, y0 / 2, y1 / 2);
            level += 1;
        }
        let (lw, _, depth) = &self.levels[level];
        for y in y0..=y1 {
            for x in x0..=x1 {
                let d = depth[y * lw + x];
                if d + 0.05 + d * 1e-3 >= nearest {
                    return false;
                }
            }
        }
        true
    }
}

fn cull(
    mut state: ResMut<Occlusion>,
    quality: Option<Res<GraphicsQuality>>,
    clusters: Res<Clusters>,
    mut cameras: Query<(&Camera, &GlobalTransform, &mut VisibleEntities), With<CameraRig>>,
    parts: Query<(Entity, &PartGeometry, &PartMeshFile, &GlobalTransform), With<PartLink>>,
    blockers: Query<Blocker, With<PartLink>>,
    shapes: Query<(&GlobalTransform, &Aabb), Shown>,
) {
    let _timed = crate::view::TimedSync(web_time::Instant::now());
    let state = &mut *state;
    let Some((camera, at, mut visible)) = cameras.iter_mut().find(|c| c.0.is_active) else {
        return;
    };
    let p = camera.clip_from_view();
    if !state.on || p.w_axis.w != 0.0 || p.z_axis.x.abs() > 1e-4 || p.z_axis.y.abs() > 1e-4 {
        HIDDEN.store(0, Ordering::Relaxed);
        return;
    }
    let eye = Eye { view: at.affine().inverse(), sx: p.x_axis.x, sy: p.y_axis.y, near: p.w_axis.z.max(0.01) };
    let small = cfg!(target_arch = "wasm32") || quality.as_ref().is_some_and(|q| q.is_phone());
    // Coarse on purpose: drawing the blocks into it is most of this
    // system's time, and it grows with the number of cells.
    let width = if small { 48 } else { 64 };
    let height = ((width as f32 * eye.sx / eye.sy).round() as usize).clamp(16, 128);
    state.resize(width, height);

    if state.frame.is_multiple_of(GATHER_EVERY) {
        state.candidates.clear();
        for (entity, geometry, file, transform) in &parts {
            let mut sides = transform.scale().abs().to_array();
            sides.sort_unstable_by(f32::total_cmp);
            if geometry.0 == PartShape::Block && file.0.is_empty() && sides[1] >= MIN_SIDE {
                state.candidates.push(Candidate {
                    entity,
                    center: transform.translation_vec3a(),
                    radius: transform.radius_vec3a(Vec3A::splat(0.5)),
                    area: sides[1] * sides[2],
                });
            }
        }
    }
    state.frame = state.frame.wrapping_add(1);

    // Rank every candidate from what was gathered (cheap), then look up only
    // the best ones until enough are found that can still hide things.
    let most = if small { 24 } else { 48 };
    let eye_at = at.translation_vec3a();
    let mut ranked: Vec<(f32, usize)> = Vec::with_capacity(state.candidates.len().min(4096));
    for (k, c) in state.candidates.iter().enumerate() {
        let z = -eye.view.transform_point3a(c.center).z;
        if z + c.radius <= eye.near {
            continue;
        }
        if let Some((r, _)) = eye.sphere_rect(c.center, c.radius)
            && (r[2] < -1.0 || r[0] > 1.0 || r[3] < -1.0 || r[1] > 1.0)
        {
            continue;
        }
        let away = (c.center - eye_at).length().max(1.0);
        ranked.push((c.area / (away * away), k));
    }
    let take = (most * 3).min(ranked.len());
    if ranked.len() > take {
        ranked.select_nth_unstable_by(take, |a, b| b.0.total_cmp(&a.0));
        ranked.truncate(take);
    }
    ranked.sort_unstable_by(|a, b| b.0.total_cmp(&a.0));
    state.picked.clear();
    for (score, k) in ranked {
        if state.picked.len() >= most {
            break;
        }
        let entity = state.candidates[k].entity;
        let Ok((transform, look, inherited, geometry, file, surface)) = blockers.get(entity) else {
            continue;
        };
        if !opaque_block(geometry, file, surface, look) || !(inherited.get() || clusters.merged(entity)) {
            continue;
        }
        let center = transform.translation_vec3a();
        let radius = transform.radius_vec3a(Vec3A::splat(0.5));
        if -eye.view.transform_point3a(center).z + radius <= eye.near {
            continue;
        }
        state.picked.push((score, entity));
    }

    state.levels[0].2.fill(f32::INFINITY);
    if state.picked.is_empty() {
        HIDDEN.store(0, Ordering::Relaxed);
        return;
    }
    let picked = std::mem::take(&mut state.picked);
    for &(_, entity) in &picked {
        if let Ok((transform, ..)) = blockers.get(entity) {
            state.draw(&eye, &transform.affine());
        }
    }
    state.picked = picked;
    state.shrink();

    let list = visible.get_mut(TypeId::of::<Mesh3d>());
    let before = list.len();
    let state = &*state;
    let shown = |entity: &Entity| {
        let Ok((transform, aabb)) = shapes.get(*entity) else {
            return true;
        };
        let world = transform.affine();
        let center = world.transform_point3a(aabb.center);
        let radius = transform.radius_vec3a(aabb.half_extents);
        let Some((r, nearest)) = eye.sphere_rect(center, radius) else {
            return true;
        };
        if state.behind(r, nearest) {
            return false;
        }
        if radius < 8.0 {
            return true;
        }
        match eye.rect(&world, aabb.center, aabb.half_extents) {
            Some((r, nearest)) => !state.behind(r, nearest),
            None => true,
        }
    };
    // Short lists are quicker here than handed to the other threads, which
    // are often busy with other systems.
    let keep: Vec<bool> = if list.len() < 4096 {
        list.iter().map(shown).collect()
    } else {
        list.par_chunk_map(ComputeTaskPool::get(), 1024, |_, chunk| {
            chunk.iter().map(shown).collect::<Vec<_>>()
        })
        .concat()
    };
    let mut at = 0;
    list.retain(|_| {
        at += 1;
        keep[at - 1]
    });
    HIDDEN.store(before - list.len(), Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn eye() -> Eye {
        Eye { view: Affine3A::IDENTITY, sx: 1.0, sy: 16.0 / 9.0, near: 0.1 }
    }

    fn wall(z: f32, size: Vec3) -> Affine3A {
        Affine3A::from_scale_rotation_translation(size, Quat::IDENTITY, Vec3::new(0.0, 0.0, z))
    }

    fn occlusion() -> Occlusion {
        let mut o = Occlusion::default();
        o.resize(128, 72);
        o
    }

    fn hides(o: &Occlusion, e: &Eye, world: Affine3A) -> bool {
        let (r, nearest) = e.rect(&world, Vec3A::ZERO, Vec3A::splat(0.5)).unwrap();
        o.behind(r, nearest)
    }

    #[test]
    fn a_wall_hides_what_is_behind_it() {
        let (e, mut o) = (eye(), occlusion());
        o.draw(&e, &wall(-20.0, Vec3::new(60.0, 40.0, 2.0)));
        o.shrink();
        assert!(hides(&o, &e, wall(-60.0, Vec3::splat(4.0))));
        assert!(hides(&o, &e, wall(-200.0, Vec3::splat(30.0))));
        assert!(!hides(&o, &e, wall(-10.0, Vec3::splat(4.0))));
        assert!(!hides(&o, &e, wall(-20.0, Vec3::new(60.0, 40.0, 2.0))));
    }

    #[test]
    fn what_shows_past_the_edge_is_kept() {
        let (e, mut o) = (eye(), occlusion());
        o.draw(&e, &wall(-20.0, Vec3::new(10.0, 10.0, 2.0)));
        o.shrink();
        let peeking = Affine3A::from_scale_rotation_translation(
            Vec3::splat(4.0),
            Quat::IDENTITY,
            Vec3::new(15.0, 0.0, -60.0),
        );
        assert!(!hides(&o, &e, peeking));
        let big = wall(-80.0, Vec3::new(60.0, 4.0, 4.0));
        assert!(!hides(&o, &e, big));
    }

    #[test]
    fn a_turned_block_hides_only_behind_itself() {
        let (e, mut o) = (eye(), occlusion());
        let turned = Affine3A::from_scale_rotation_translation(
            Vec3::new(40.0, 30.0, 3.0),
            Quat::from_rotation_y(0.7),
            Vec3::new(0.0, 0.0, -30.0),
        );
        o.draw(&e, &turned);
        o.shrink();
        assert!(hides(&o, &e, wall(-90.0, Vec3::splat(2.0))));
        assert!(!hides(
            &o,
            &e,
            Affine3A::from_scale_rotation_translation(
                Vec3::splat(2.0),
                Quat::IDENTITY,
                Vec3::new(0.0, 0.0, -25.0)
            )
        ));
    }

    #[test]
    fn standing_in_a_block_hides_nothing() {
        let (e, mut o) = (eye(), occlusion());
        o.draw(&e, &wall(0.0, Vec3::splat(20.0)));
        o.shrink();
        assert!(!hides(&o, &e, wall(-60.0, Vec3::splat(4.0))));
    }

    #[test]
    fn a_wall_reaching_behind_the_camera_still_hides() {
        let (e, mut o) = (eye(), occlusion());
        let side = Affine3A::from_scale_rotation_translation(
            Vec3::new(2.0, 40.0, 200.0),
            Quat::IDENTITY,
            Vec3::new(-6.0, 0.0, 0.0),
        );
        o.draw(&e, &side);
        o.shrink();
        let behind_it = Affine3A::from_scale_rotation_translation(
            Vec3::splat(3.0),
            Quat::IDENTITY,
            Vec3::new(-20.0, 0.0, -40.0),
        );
        assert!(hides(&o, &e, behind_it));
        assert!(!hides(&o, &e, wall(-40.0, Vec3::splat(3.0))));
    }
}
