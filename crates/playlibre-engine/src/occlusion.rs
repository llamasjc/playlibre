//! Skips drawing parts, clusters and terrain wholly hidden behind big blocks,
//! wedges or hills.
//!
//! What is hidden stays so while the camera is in the [`Room`] it was looked
//! from, as the blocks are drawn a little smaller than they are: whatever is
//! behind those from the middle of the room is behind the real ones from all
//! over it. Until the camera leaves the room only what moved is looked at.

use std::any::TypeId;
use std::sync::atomic::{AtomicUsize, Ordering};

use bevy::camera::primitives::Aabb;
use bevy::camera::visibility::{NoFrustumCulling, VisibilitySystems, VisibleEntities};
use bevy::math::{Affine3A, Vec3A};
use bevy::prelude::*;
use bevy::tasks::{ComputeTaskPool, ParallelSlice};
use playlibre_instance::{Material, PartShape};

use crate::clusters::{Cluster, Clusters};
use crate::hills::Hills;
use crate::seen::{Room, Seen};
use crate::terrain_view::{TerrainLevel, TerrainWater};
use crate::view::{
    CameraRig, GraphicsQuality, PartAppearance, PartGeometry, PartLink, PartMeshFile, PartSurface,
};

/// Blocks whose second longest side is shorter than this don't hide things.
const MIN_SIDE: f32 = 4.0;
/// How often the blocks that might hide things are looked for, in frames.
const GATHER_EVERY: u32 = 60;
/// What came into view or went behind something is drawn for this many frames
/// at most before everything is looked at again.
const LOOK_EVERY: u32 = 30;
/// How many frames culling rests for after hiding next to nothing.
const REST: u32 = 8;
/// Next to nothing: fewer than one in this many of the things in view.
const WORTH: usize = 64;
const SPECK: f32 = 1.0 / 360.0;

static HIDDEN: AtomicUsize = AtomicUsize::new(0);

/// Parts and clusters left out last frame for being behind something.
pub fn hidden() -> usize {
    HIDDEN.load(Ordering::Relaxed)
}

#[derive(Resource)]
pub struct Occlusion {
    pub on: bool,
    pub specks: bool,
    width: usize,
    height: usize,
    /// One over how far away what was drawn is, zero where nothing was: in
    /// this form a flat face is a plain slope across the picture. Each level
    /// is half the size of the one before and keeps the farthest.
    levels: Vec<(usize, usize, Vec<f32>)>,
    /// Scratch rows for [`Occlusion::draw`], one entry for each corner.
    enter: Vec<f32>,
    exit: Vec<f32>,
    above: Vec<f32>,
    below: Vec<f32>,
    candidates: Vec<Candidate>,
    /// The score of the last one that was picked.
    cut: f32,
    /// The view and the blocks `levels` was drawn from.
    drawn: (Eye, Vec<Shape>),
    /// The blocks to draw this frame.
    blocks: Vec<Shape>,
    /// What was hidden last frame, sorted.
    hidden: Vec<Entity>,
    /// The blocks `drawn` has, to see whether they are still there.
    walls: Vec<(Entity, Shape)>,
    /// What the hidden things were looked at from.
    from: From,
    frame: u32,
    /// The frames when blocks are next gathered and ranked, and when culling
    /// is next done at all.
    gather_at: u32,
    cull_at: u32,
    look_at: u32,
}

/// A block, cut by a plane for a wedge: what is past `d` along `n` is left out.
#[derive(Clone, Copy, PartialEq)]
struct Shape {
    block: Affine3A,
    cut: Option<(Vec3A, f32)>,
}

impl Shape {
    fn block(block: Affine3A) -> Self {
        Self { block, cut: None }
    }

    fn wedge(block: Affine3A) -> Self {
        let n = (block.matrix3.inverse().transpose() * Vec3A::new(0.0, 1.0, -1.0)).normalize_or_zero();
        Self { block, cut: Some((n, n.dot(block.translation))) }
    }
}

#[derive(Clone, Copy, Default, PartialEq)]
struct From {
    eye: Eye,
    /// [`View::looks`] and [`Hills::version`] then.
    looks: Option<(Entity, u32)>,
    hills: u32,
    hilly: bool,
    at: Vec3A,
    slack: f32,
    speck: f32,
}

impl Default for Occlusion {
    fn default() -> Self {
        Self {
            on: true,
            specks: cfg!(target_arch = "wasm32"),
            width: 0,
            height: 0,
            levels: Vec::new(),
            enter: Vec::new(),
            exit: Vec::new(),
            above: Vec::new(),
            below: Vec::new(),
            candidates: Vec::new(),
            cut: 0.0,
            drawn: (Eye::default(), Vec::new()),
            blocks: Vec::new(),
            hidden: Vec::new(),
            walls: Vec::new(),
            from: From::default(),
            frame: 0,
            gather_at: 0,
            cull_at: 0,
            look_at: 0,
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
    app.init_resource::<Occlusion>()
        .init_resource::<Hills>()
        .add_systems(PostUpdate, cull.in_set(VisibilitySystems::CheckVisibility));
}

type Blocker = (
    &'static GlobalTransform,
    &'static PartAppearance,
    &'static InheritedVisibility,
    &'static PartGeometry,
    &'static PartMeshFile,
    Option<&'static PartSurface>,
);

type Shown =
    (Or<(With<PartLink>, With<Cluster>, With<TerrainLevel>, With<TerrainWater>)>, Without<NoFrustumCulling>);

fn opaque_block(
    geometry: &PartGeometry,
    file: &PartMeshFile,
    surface: Option<&PartSurface>,
    look: &PartAppearance,
) -> bool {
    matches!(geometry.0, PartShape::Block | PartShape::Wedge)
        && file.0.is_empty()
        && surface.is_none_or(|s| s.0.is_none())
        && look.transparency < 0.01
        && !matches!(look.material, Material::Glass | Material::ForceField)
}

#[derive(Clone, Copy, Default, PartialEq)]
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
        for row in [&mut self.enter, &mut self.exit, &mut self.above, &mut self.below] {
            *row = vec![0.0; width + 1];
        }
        self.levels.clear();
        self.drawn.1.clear();
        let (mut w, mut h) = (width, height);
        loop {
            self.levels.push((w, h, vec![0.0; w * h]));
            if w == 1 && h == 1 {
                break;
            }
            (w, h) = (w.div_ceil(2), h.div_ceil(2));
        }
    }

    fn draw(&mut self, eye: &Eye, world: &Affine3A, cut: Option<(Vec3A, f32)>) {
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
        // How far along each of the block's axes the view ray through the
        // corner of a cell goes for each step into the view.
        let du = units.map(|n| 2.0 * n.x / (eye.sx * w as f32));
        let dv = units.map(|n| -2.0 * n.y / (eye.sy * h as f32));
        let base = units.map(|n| -n.x / eye.sx + n.y / eye.sy - n.z);
        // Where the ray crosses the plane of each face, as one over the
        // depth: that is a slope over the cells, so no divisions below. The
        // ray enters the block at the farthest face turned to the eye and
        // leaves it at the nearest of the others.
        let (mut fronts, mut backs) = ([[0.0f32; 3]; 4], [[0.0f32; 3]; 7]);
        let (mut front_count, mut back_count) = (0, 0);
        for k in 0..3 {
            for side in [-half[k], half[k]] {
                let away = from[k] + side;
                let scale = -1.0 / if away.abs() < 1e-6 { 1e-6f32.copysign(side) } else { away };
                let slope = [base[k] * scale, du[k] * scale, dv[k] * scale];
                if (away > 0.0) == (side < 0.0) && away.abs() >= 1e-6 {
                    fronts[front_count] = slope;
                    front_count += 1;
                } else {
                    backs[back_count] = slope;
                    back_count += 1;
                }
            }
        }
        if let Some((n, d)) = cut {
            let on = eye.view.transform_point3a(n * d);
            let n = (eye.view.matrix3.inverse().transpose() * n).normalize_or_zero();
            let d = n.dot(on);
            if d.abs() < 1e-6 {
                return;
            }
            let slope = [
                (-n.x / eye.sx + n.y / eye.sy - n.z) / d,
                2.0 * n.x / (eye.sx * w as f32) / d,
                -2.0 * n.y / (eye.sy * h as f32) / d,
            ];
            if d < 0.0 {
                fronts[front_count] = slope;
                front_count += 1;
            } else {
                backs[back_count] = slope;
                back_count += 1;
            }
        }
        let closest = 1.0 / eye.near;
        let (enter, exit) = (&mut self.enter[i0..=i1], &mut self.exit[i0..=i1]);
        let (mut above, mut below) = (&mut self.above[i0..=i1], &mut self.below[i0..=i1]);
        // Plain loops over whole rows, so the compiler can do several
        // corners at once.
        for j in j0..=j1 {
            enter.fill(f32::INFINITY);
            exit.fill(0.0);
            for [start, across, down] in &fronts[..front_count] {
                let start = start + down * j as f32;
                for (i, enter) in enter.iter_mut().enumerate() {
                    let at = start + across * (i0 as i32 + i as i32) as f32;
                    *enter = if at < *enter { at } else { *enter };
                }
            }
            for [start, across, down] in &backs[..back_count] {
                let start = start + down * j as f32;
                for (i, exit) in exit.iter_mut().enumerate() {
                    let at = start + across * (i0 as i32 + i as i32) as f32;
                    *exit = if at > *exit { at } else { *exit };
                }
            }
            for ((corner, enter), exit) in below.iter_mut().zip(enter.iter()).zip(exit.iter()) {
                *corner = if (*enter >= *exit) & (*enter <= closest) { *enter } else { 0.0 };
            }
            if j > j0 {
                let row = &mut self.levels[0].2[(j - 1) * w + i0..(j - 1) * w + i1];
                let cells = above.iter().zip(&above[1..]).zip(below.iter().zip(&below[1..]));
                for (px, ((a, b), (c, d))) in row.iter_mut().zip(cells) {
                    let ab = if a < b { *a } else { *b };
                    let cd = if c < d { *c } else { *d };
                    let far = if ab < cd { ab } else { cd };
                    *px = if far > *px { far } else { *px };
                }
            }
            std::mem::swap(&mut above, &mut below);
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
                        .min(prev[y0 * pw + x1])
                        .min(prev[y1 * pw + x0])
                        .min(prev[y1 * pw + x1]);
                }
            }
        }
    }

    /// Whether it is wholly behind the blocks or the hills last looked at.
    fn hides(&self, hills: &Hills, shapes: &Query<(&GlobalTransform, &Aabb), Shown>, entity: Entity) -> bool {
        let Ok((transform, aabb)) = shapes.get(entity) else { return false };
        let world = transform.affine();
        let center = world.transform_point3a(aabb.center);
        let radius = transform.radius_vec3a(aabb.half_extents);
        let from = &self.from;
        if radius < from.speck * (center.distance(from.at) - from.slack) {
            return true;
        }
        if self.from.hilly && hills.hide(center, world.matrix3.abs() * aabb.half_extents) {
            return true;
        }
        let eye = &self.from.eye;
        let Some((r, nearest)) = eye.sphere_rect(center, radius) else { return false };
        self.behind(r, nearest)
            || radius >= 8.0
                && eye
                    .rect(&world, aabb.center, aabb.half_extents)
                    .is_some_and(|(r, nearest)| self.behind(r, nearest))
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
        // Behind by a little more than rounding could be out.
        let least = 1.001 / (nearest - 0.05).max(1e-6);
        for y in y0..=y1 {
            for x in x0..=x1 {
                if depth[y * lw + x] <= least {
                    return false;
                }
            }
        }
        true
    }
}

/// `shape` as something that hides, from wherever the eye is within `slack`
/// of `from`, whatever it hides from there.
fn inset(shape: &Shape, from: Vec3A, slack: f32) -> Option<Shape> {
    if slack <= 0.0 {
        return Some(*shape);
    }
    let Some((n, d)) = shape.cut else { return inset_block(&shape.block, from, slack).map(Shape::block) };
    let block = &shape.block;
    let axes = [block.matrix3.x_axis, block.matrix3.y_axis, block.matrix3.z_axis];
    let half = axes.map(|axis| axis.length() * 0.5);
    if half.iter().any(|h| *h <= slack * 2.0) {
        return None;
    }
    let units: [Vec3A; 3] = std::array::from_fn(|k| axes[k] / (half[k] * 2.0));
    let away = from - block.translation;
    if !(0..3).any(|k| units[k].dot(away).abs() - half[k] > slack * 1.01) && n.dot(from) - d <= slack * 1.01 {
        return None;
    }
    // Every line through it from near `from` goes through the wedge within
    // `slack` of where it does from `from`.
    let axes: [Vec3A; 3] = std::array::from_fn(|k| units[k] * (half[k] - slack) * 2.0);
    let matrix3 = bevy::math::Mat3A::from_cols(axes[0], axes[1], axes[2]);
    Some(Shape { block: Affine3A { matrix3, translation: block.translation }, cut: Some((n, d - slack)) })
}

fn inset_block(block: &Affine3A, from: Vec3A, slack: f32) -> Option<Affine3A> {
    let axes = [block.matrix3.x_axis, block.matrix3.y_axis, block.matrix3.z_axis];
    let half = axes.map(|axis| axis.length() * 0.5);
    if half.iter().any(|h| *h < 1e-4) {
        return None;
    }
    let units: [Vec3A; 3] = std::array::from_fn(|k| axes[k] / (half[k] * 2.0));
    let away = from - block.translation;
    let along = units.map(|n| n.dot(away));
    // (Nothing hides what is behind it from in there.)
    if !(0..3).any(|k| along[k].abs() - half[k] > slack * 1.01) {
        return None;
    }
    // A line from the eye to something behind it goes through a thick block at
    // most `slack` from where it went before.
    if half.iter().all(|h| *h > slack * 4.0) {
        let axes: [Vec3A; 3] = std::array::from_fn(|k| units[k] * (half[k] - slack) * 2.0);
        let matrix3 = bevy::math::Mat3A::from_cols(axes[0], axes[1], axes[2]);
        return Some(Affine3A { matrix3, translation: block.translation });
    }
    // Of a thin one only the face turned to the eye is taken. The line crosses
    // that further away the more it slants.
    let mut best: Option<(f32, usize, [f32; 3])> = None;
    for k in 0..3 {
        let height = along[k].abs() - half[k];
        if height <= slack * 1.01 {
            continue;
        }
        let sides = [(k + 1) % 3, (k + 2) % 3];
        let far = sides.map(|i| along[i].abs() + half[i]);
        let less = slack * (1.0 + far[0].hypot(far[1]) / height);
        let mut left = half;
        for i in sides {
            left[i] -= less;
        }
        if sides.iter().any(|i| left[*i] <= 0.0) {
            continue;
        }
        left[k] = 0.001;
        let worth = left[sides[0]] * left[sides[1]] * height;
        if best.is_none_or(|b| b.0 < worth) {
            best = Some((worth, k, left));
        }
    }
    let (_, k, left) = best?;
    let axes: [Vec3A; 3] = std::array::from_fn(|i| units[i] * left[i] * 2.0);
    let face = units[k] * half[k].copysign(along[k]);
    let matrix3 = bevy::math::Mat3A::from_cols(axes[0], axes[1], axes[2]);
    Some(Affine3A { matrix3, translation: block.translation + face })
}

#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct Blockers<'w, 's> {
    parts: Query<'w, 's, Blocker, crate::clusters::Parts>,
    clusters: Res<'w, Clusters>,
}

impl Blockers<'_, '_> {
    /// Where the block is, if it still hides what is behind it.
    fn at(&self, entity: Entity) -> Option<Shape> {
        let (transform, look, inherited, geometry, file, surface) = self.parts.get(entity).ok()?;
        let hides =
            opaque_block(geometry, file, surface, look) && (inherited.get() || self.clusters.merged(entity));
        hides.then(|| match geometry.0 {
            PartShape::Wedge => Shape::wedge(transform.affine()),
            _ => Shape::block(transform.affine()),
        })
    }
}

type Rig = (Entity, &'static Camera, &'static GlobalTransform, &'static mut VisibleEntities);

#[allow(clippy::too_many_arguments)]
pub(crate) fn cull(
    mut state: ResMut<Occlusion>,
    mut hills: ResMut<Hills>,
    seen: Option<Res<Seen>>,
    quality: Option<Res<GraphicsQuality>>,
    mut cameras: Query<Rig, With<CameraRig>>,
    parts: Query<(Entity, &PartGeometry, &PartMeshFile, &GlobalTransform), crate::clusters::Parts>,
    blockers: Blockers,
    shapes: Query<(&GlobalTransform, &Aabb), Shown>,
) {
    let _timed = crate::view::TimedSync::hiding();
    let state = &mut *state;
    let Some((camera_id, camera, at, mut visible)) = cameras.iter_mut().find(|c| c.1.is_active) else {
        return;
    };
    let view = seen.as_ref().and_then(|seen| seen.view(camera_id));
    let mesh = TypeId::of::<Mesh3d>();
    // (Showing everything is always right.)
    let show_all = |state: &mut Occlusion, visible: &mut Mut<VisibleEntities>| {
        if !state.hidden.is_empty()
            && let Some(view) = view
            && !view.changed()
        {
            let list = visible.get_mut(mesh);
            list.clear();
            list.extend_from_slice(view.meshes());
        }
        state.hidden.clear();
        state.from = From::default();
        HIDDEN.store(0, Ordering::Relaxed);
    };
    let p = camera.clip_from_view();
    if !state.on || p.w_axis.w != 0.0 || p.z_axis.x.abs() > 1e-4 || p.z_axis.y.abs() > 1e-4 {
        show_all(state, &mut visible);
        return;
    }
    // While there is next to nothing to hide it is only looked into now and then.
    state.frame += 1;
    if state.frame < state.cull_at {
        return;
    }
    let room = view.and_then(|view| view.room());
    let near = p.w_axis.z.max(0.01);
    let (eye, middle, slack) = match room {
        Some(Room { at, reach, slack, .. }) => {
            (Eye { view: at.inverse(), sx: 1.0 / reach.x, sy: 1.0 / reach.y, near }, *at, *slack)
        }
        None => {
            let at = at.affine();
            (Eye { view: at.inverse(), sx: p.x_axis.x, sy: p.y_axis.y, near }, at, 0.0)
        }
    };
    let looks = view.map(|view| (camera_id, view.looks()));
    let speck = if state.specks { SPECK / p.y_axis.y } else { 0.0 };
    let from =
        |hills: u32, hilly: bool| From { eye, looks, hills, hilly, at: middle.translation, slack, speck };
    let resting = looks.is_some()
        && state.frame < state.look_at
        && state.from == from(hills.version(), state.from.hilly)
        && !(state.from.hilly && hills.inside(at.translation_vec3a()))
        && state.walls.iter().all(|(entity, was)| blockers.at(*entity) == Some(*was));
    if let Some(view) = view.filter(|_| resting) {
        let before = state.hidden.len();
        for &entity in seen.iter().flat_map(|seen| seen.stirred()) {
            if let Ok(n) = state.hidden.binary_search(&entity)
                && !state.hides(&hills, &shapes, entity)
            {
                state.hidden.remove(n);
            }
        }
        if view.changed() || state.hidden.len() != before {
            leave_out(view.meshes(), &mut state.hidden, visible.get_mut(mesh));
            HIDDEN.store(state.hidden.len(), Ordering::Relaxed);
        }
        return;
    }
    let small = cfg!(target_arch = "wasm32") || quality.as_ref().is_some_and(|q| q.is_phone());
    // Coarse on purpose: drawing the blocks into it is most of this
    // system's time, and it grows with the number of cells.
    let width = if small { 48 } else { 64 };
    let height = ((width as f32 * eye.sx / eye.sy).round() as usize).clamp(16, 128);
    state.resize(width, height);

    if state.frame >= state.gather_at {
        state.gather_at = state.frame + GATHER_EVERY;
        state.candidates.clear();
        for (entity, geometry, file, transform) in &parts {
            let wedge = geometry.0 == PartShape::Wedge;
            if !(wedge || geometry.0 == PartShape::Block) || !file.0.is_empty() {
                continue;
            }
            let m = transform.affine().matrix3;
            let mut sides = [m.x_axis, m.y_axis, m.z_axis].map(|axis| axis.length());
            sides.sort_unstable_by(f32::total_cmp);
            if sides[1] >= MIN_SIDE {
                state.candidates.push(Candidate {
                    entity,
                    center: transform.translation_vec3a(),
                    radius: transform.radius_vec3a(Vec3A::splat(0.5)),
                    area: sides[1] * sides[2] * if wedge { 0.5 } else { 1.0 },
                });
            }
        }
    }
    // Rank every candidate from what was gathered (cheap), then look up only
    // the best ones until enough are found that can still hide things.
    let most = if small { 24 } else { 48 };
    let take = most * 3;
    let mut ranked: Vec<(f32, Entity)> = Vec::with_capacity(take * 4);
    // Most score far below the ones picked last time, which is quicker
    // to see than whether they are in view.
    let mut cut = state.cut * 0.5;
    loop {
        for c in &state.candidates {
            let score = c.area / (c.center - middle.translation).length_squared().max(1.0);
            if score < cut {
                continue;
            }
            let z = -eye.view.transform_point3a(c.center).z;
            if z + c.radius <= eye.near {
                continue;
            }
            if let Some((r, _)) = eye.sphere_rect(c.center, c.radius)
                && (r[2] < -1.0 || r[0] > 1.0 || r[3] < -1.0 || r[1] > 1.0)
            {
                continue;
            }
            ranked.push((score, c.entity));
        }
        if ranked.len() >= take || cut == 0.0 {
            break;
        }
        // The view changed a lot: look over them all.
        ranked.clear();
        cut = 0.0;
    }
    if ranked.len() > take {
        ranked.select_nth_unstable_by(take, |a, b| b.0.total_cmp(&a.0));
        state.cut = ranked[take].0;
        ranked.truncate(take);
    } else {
        state.cut = 0.0;
    }
    ranked.sort_unstable_by(|a, b| b.0.total_cmp(&a.0));
    state.blocks.clear();
    state.walls.clear();
    for (_, entity) in ranked {
        if state.blocks.len() >= most {
            break;
        }
        let Some(block) = blockers.at(entity) else { continue };
        let Some(shape) = inset(&block, middle.translation, slack) else { continue };
        let radius = shape.block.matrix3.mul_vec3a(Vec3A::splat(0.5)).length();
        if -eye.view.transform_point3a(shape.block.translation).z + radius <= eye.near {
            continue;
        }
        state.blocks.push(shape);
        state.walls.push((entity, block));
    }
    let corners = [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)]
        .map(|(x, y)| middle.transform_vector3a(Vec3A::new(x / eye.sx, y / eye.sy, -1.0)));
    let ranges = hills.drawn;
    let hilly = hills.look(middle.translation, slack, corners, ranges);
    state.look_at = state.frame + LOOK_EVERY;
    state.from = from(hills.version(), hilly);
    if state.blocks.is_empty() && !hilly && speck == 0.0 {
        state.cull_at = state.frame + REST;
        show_all(state, &mut visible);
        return;
    }
    // The same blocks from the same place look the same.
    if state.drawn.0 != eye || state.drawn.1 != state.blocks {
        state.levels[0].2.fill(0.0);
        let blocks = std::mem::take(&mut state.blocks);
        for block in &blocks {
            state.draw(&eye, &block.block, block.cut);
        }
        state.shrink();
        state.blocks = std::mem::replace(&mut state.drawn.1, blocks);
        state.drawn.0 = eye;
    }

    let mut hidden = std::mem::take(&mut state.hidden);
    let all = view.map_or_else(|| visible.get(mesh), |view| view.meshes());
    let (state_ref, hills) = (&*state, &*hills);
    let behind = |entity: &Entity| state_ref.hides(hills, &shapes, *entity);
    let before = std::mem::take(&mut hidden);
    // Short lists are quicker here than handed to the other threads, which
    // are often busy with other systems.
    if all.len() < 4096 {
        hidden.extend(all.iter().copied().filter(behind));
    } else {
        hidden = all
            .par_chunk_map(ComputeTaskPool::get(), 1024, |_, chunk| {
                chunk.iter().copied().filter(behind).collect::<Vec<_>>()
            })
            .concat();
    }
    if hidden.len() * WORTH <= all.len() {
        state.cull_at = state.frame + REST;
        hidden.clear();
    }
    if hidden != before || view.is_none_or(|view| view.changed()) {
        let mut kept = Vec::with_capacity(all.len());
        leave_out(all, &mut hidden, &mut kept);
        *visible.get_mut(mesh) = kept;
    }
    HIDDEN.store(hidden.len(), Ordering::Relaxed);
    state.hidden = hidden;
}

/// Puts what is in `all` but not in `hidden` into `out`, and leaves only what
/// is in `all` in `hidden`. (Both are sorted.)
fn leave_out(all: &[Entity], hidden: &mut Vec<Entity>, out: &mut Vec<Entity>) {
    out.clear();
    let (mut n, mut kept) = (0, 0);
    for entity in all {
        while n < hidden.len() && hidden[n] < *entity {
            n += 1;
        }
        if n < hidden.len() && hidden[n] == *entity {
            hidden[kept] = *entity;
            (n, kept) = (n + 1, kept + 1);
        } else {
            out.push(*entity);
        }
    }
    hidden.truncate(kept);
}

#[cfg(test)]
mod tests {
    use bevy::camera::CameraProjection;
    use bevy::camera::primitives::Frustum;
    use bevy::camera::visibility::VisibilityClass;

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

    /// Every cell of the drawn depths is what a ray through each of its four
    /// corners gives, for blocks at all angles, near, far and off the edges.
    #[test]
    fn depths_match_rays_through_the_corners() {
        let (e, mut o) = (eye(), occlusion());
        let mut turn = 0.3f32;
        for n in 0..200 {
            turn += 0.7;
            let world = Affine3A::from_scale_rotation_translation(
                Vec3::new(
                    1.0 + (n % 7) as f32 * 9.0,
                    2.0 + (n % 5) as f32 * 7.0,
                    0.5 + (n % 3) as f32 * 20.0,
                ),
                if n % 4 == 0 {
                    Quat::IDENTITY
                } else {
                    Quat::from_euler(EulerRot::XYZ, turn, turn * 0.37, 0.1)
                },
                Vec3::new(
                    (n % 11) as f32 * 6.0 - 30.0,
                    (n % 13) as f32 * 3.0 - 18.0,
                    5.0 - (n % 17) as f32 * 6.0,
                ),
            );
            let wedge = n % 2 == 1;
            let shape = if wedge { Shape::wedge(world) } else { Shape::block(world) };
            o.levels[0].2.fill(0.0);
            o.draw(&e, &world, shape.cut);
            if world.inverse().transform_point3a(Vec3A::ZERO).abs().max_element() < 0.5 {
                assert!(o.levels[0].2.iter().all(|w| *w == 0.0), "the eye is in block {n}");
                continue;
            }
            let back = world.inverse();
            // How far into the view the ray through a corner meets the block,
            // made a little bigger or smaller to allow for rounding.
            let start = back.transform_point3a(Vec3A::ZERO);
            let ray = |i: usize, j: usize, side: f32| {
                let (x, y) = (i as f32 / 128.0 * 2.0 - 1.0, 1.0 - j as f32 / 72.0 * 2.0);
                let step = back.transform_vector3a(Vec3A::new(x / e.sx, y / e.sy, -1.0));
                let (a, b) = ((Vec3A::splat(-side) - start) / step, (Vec3A::splat(side) - start) / step);
                let (mut enter, mut exit) = (a.min(b).max_element(), a.max(b).min_element());
                if wedge {
                    let (at, by) = (start.y - start.z, step.y - step.z);
                    let edge = (side - 0.5) * 2.0;
                    if by > 0.0 {
                        exit = exit.min((edge - at) / by);
                    } else if by < 0.0 {
                        enter = enter.max((edge - at) / by);
                    } else if at > edge {
                        return f32::INFINITY;
                    }
                }
                if enter <= exit && enter >= e.near { enter } else { f32::INFINITY }
            };
            for j in 0..72 {
                for i in 0..128 {
                    let cell = |side| {
                        ray(i, j, side).max(ray(i + 1, j, side)).max(ray(i, j + 1, side)).max(ray(
                            i + 1,
                            j + 1,
                            side,
                        ))
                    };
                    let (near, far) = (cell(0.5005), cell(0.4995));
                    let got = 1.0 / o.levels[0].2[j * 128 + i];
                    assert!(
                        got >= near * 0.999 && got <= far * 1.001,
                        "block {n}, cell {i} {j}: {got} is not from {near} to {far}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_wall_hides_what_is_behind_it() {
        let (e, mut o) = (eye(), occlusion());
        o.draw(&e, &wall(-20.0, Vec3::new(60.0, 40.0, 2.0)), None);
        o.shrink();
        assert!(hides(&o, &e, wall(-60.0, Vec3::splat(4.0))));
        assert!(hides(&o, &e, wall(-200.0, Vec3::splat(30.0))));
        assert!(!hides(&o, &e, wall(-10.0, Vec3::splat(4.0))));
        assert!(!hides(&o, &e, wall(-20.0, Vec3::new(60.0, 40.0, 2.0))));
    }

    #[test]
    fn what_shows_past_the_edge_is_kept() {
        let (e, mut o) = (eye(), occlusion());
        o.draw(&e, &wall(-20.0, Vec3::new(10.0, 10.0, 2.0)), None);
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
        o.draw(&e, &turned, None);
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
    fn a_wedge_hides_only_below_its_slope() {
        let (e, mut o) = (eye(), occlusion());
        let ramp = Affine3A::from_scale_rotation_translation(
            Vec3::new(60.0, 40.0, 40.0),
            Quat::from_rotation_y(std::f32::consts::PI),
            Vec3::new(0.0, 0.0, -60.0),
        );
        o.draw(&e, &ramp, Shape::wedge(ramp).cut);
        o.shrink();
        let at = |y: f32| {
            Affine3A::from_scale_rotation_translation(
                Vec3::splat(2.0),
                Quat::IDENTITY,
                Vec3::new(0.0, y, -150.0),
            )
        };
        assert!(hides(&o, &e, at(-30.0)));
        assert!(!hides(&o, &e, at(60.0)));
    }

    #[test]
    fn standing_in_a_block_hides_nothing() {
        let (e, mut o) = (eye(), occlusion());
        o.draw(&e, &wall(0.0, Vec3::splat(20.0)), None);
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
        o.draw(&e, &side, None);
        o.shrink();
        let behind_it = Affine3A::from_scale_rotation_translation(
            Vec3::splat(3.0),
            Quat::IDENTITY,
            Vec3::new(-20.0, 0.0, -40.0),
        );
        assert!(hides(&o, &e, behind_it));
        assert!(!hides(&o, &e, wall(-40.0, Vec3::splat(3.0))));
    }

    fn lens() -> PerspectiveProjection {
        PerspectiveProjection { fov: 1.2, aspect_ratio: 16.0 / 9.0, near: 0.1, far: 1000.0, ..default() }
    }

    fn world() -> App {
        let mut app = App::new();
        app.init_resource::<Occlusion>()
            .init_resource::<Hills>()
            .init_resource::<Clusters>()
            .add_systems(Update, cull);
        let mut camera = Camera::default();
        camera.computed.clip_from_view = lens().get_clip_from_view();
        app.world_mut().spawn((
            camera,
            CameraRig::default(),
            GlobalTransform::IDENTITY,
            VisibleEntities::default(),
            Frustum::default(),
        ));
        app
    }

    fn block(app: &mut App, at: Transform) -> Entity {
        part(app, at, PartShape::Block)
    }

    fn part(app: &mut App, at: Transform, shape: PartShape) -> Entity {
        let link = PartLink(playlibre_instance::InstanceTree::new().workspace());
        let look = PartAppearance {
            color: Color::WHITE,
            transparency: 0.0,
            material: Material::Plastic,
            texture_repeat: 1.0,
            reflectance: 0.0,
            shadow: true,
        };
        app.world_mut()
            .spawn((
                link,
                look,
                PartGeometry(shape),
                PartMeshFile::default(),
                GlobalTransform::from(at),
                InheritedVisibility::VISIBLE,
                ViewVisibility::default(),
                VisibilityClass([TypeId::of::<Mesh3d>()].into_iter().collect()),
                Mesh3d::default(),
                Aabb { center: Vec3A::ZERO, half_extents: Vec3A::splat(0.5) },
            ))
            .id()
    }

    /// Runs a frame with the camera there, and gives back what is drawn.
    fn frame(app: &mut App, camera: Transform, all: &[Entity]) -> Vec<Entity> {
        let mut all = all.to_vec();
        all.sort_unstable();
        let mut cameras = app.world_mut().query::<(&mut GlobalTransform, &mut VisibleEntities)>();
        let (mut at, mut visible) = cameras.single_mut(app.world_mut()).unwrap();
        *at = camera.into();
        *visible.get_mut(TypeId::of::<Mesh3d>()) = all;
        app.update();
        let (_, visible) = cameras.single(app.world()).unwrap();
        visible.get(TypeId::of::<Mesh3d>()).to_vec()
    }

    #[test]
    fn what_comes_into_view_shows_at_once() {
        let mut app = world();
        let mut all = Vec::new();
        for n in 0..40 {
            all.push(block(&mut app, Transform::from_xyz((n % 8) as f32 - 4.0, (n / 8) as f32 - 2.0, -60.0)));
        }
        // Nothing to hide them for a good while: culling rests.
        for _ in 0..50 {
            assert_eq!(frame(&mut app, Transform::IDENTITY, &all).len(), all.len());
        }
        let wall =
            block(&mut app, Transform::from_xyz(0.0, 0.0, -20.0).with_scale(Vec3::new(30.0, 30.0, 1.0)));
        all.push(wall);
        for _ in 0..GATHER_EVERY + REST {
            frame(&mut app, Transform::IDENTITY, &all);
        }
        for _ in 0..2 * GATHER_EVERY {
            assert_eq!(frame(&mut app, Transform::IDENTITY, &all), [wall]);
        }
        // One of them steps out from behind the wall, and goes back.
        let out = Transform::from_xyz(0.0, 0.0, -10.0);
        let was = *app.world().get::<GlobalTransform>(all[3]).unwrap();
        *app.world_mut().get_mut(all[3]).unwrap() = GlobalTransform::from(out);
        assert!(frame(&mut app, Transform::IDENTITY, &all).contains(&all[3]));
        *app.world_mut().get_mut(all[3]).unwrap() = was;
        for _ in 0..LOOK_EVERY {
            frame(&mut app, Transform::IDENTITY, &all);
        }
        assert_eq!(frame(&mut app, Transform::IDENTITY, &all), [wall]);
        // The camera steps past the wall, and back.
        let beside = Transform::from_xyz(60.0, 0.0, 0.0).looking_at(Vec3::new(0.0, 0.0, -60.0), Vec3::Y);
        assert_eq!(frame(&mut app, beside, &all).len(), all.len());
        for _ in 0..REST + LOOK_EVERY {
            frame(&mut app, Transform::IDENTITY, &all);
        }
        assert_eq!(frame(&mut app, Transform::IDENTITY, &all), [wall]);
        // The wall turns to glass.
        app.world_mut().get_mut::<PartAppearance>(wall).unwrap().transparency = 0.5;
        assert_eq!(frame(&mut app, Transform::IDENTITY, &all).len(), all.len());
    }

    #[test]
    fn specks_far_away_are_left_out() {
        let mut app = world();
        app.world_mut().resource_mut::<Occlusion>().specks = true;
        let near = block(&mut app, Transform::from_xyz(0.0, 0.0, -50.0));
        let far = block(&mut app, Transform::from_xyz(0.0, 0.0, -600.0));
        let big = block(&mut app, Transform::from_xyz(30.0, 0.0, -600.0).with_scale(Vec3::splat(6.0)));
        let all = [near, far, big];
        let mut drawn = Vec::new();
        for _ in 0..REST + 2 {
            drawn = frame(&mut app, Transform::IDENTITY, &all);
        }
        assert!(drawn.contains(&near) && drawn.contains(&big) && !drawn.contains(&far));
        assert!(frame(&mut app, Transform::from_xyz(0.0, 0.0, -580.0), &all).contains(&far));
    }

    /// Whatever is left out has a block between the eye and each of its
    /// corners and its middle, in every frame of a flight through a crowd of
    /// blocks where some move.
    #[test]
    fn nothing_in_plain_view_is_left_out() {
        fly(world(), 1.0);
    }

    /// The same when only what may have changed is looked at.
    #[test]
    fn nothing_in_plain_view_is_left_out_with_room() {
        for speed in [1.0, 0.1] {
            let mut app = world();
            app.init_resource::<Seen>().add_systems(Update, crate::seen::look_from_cameras.before(cull));
            fly(app, speed);
        }
    }

    fn fly(mut app: App, speed: f32) {
        let room = app.world().contains_resource::<Seen>();
        let mut seed = 7u32;
        let mut random = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as f32 / (1u32 << 24) as f32
        };
        let (mut all, mut places) = (Vec::new(), Vec::new());
        for n in 0..900 {
            let size = if n < 60 {
                Vec3::new(8.0 + 30.0 * random(), 8.0 + 30.0 * random(), 1.0 + 4.0 * random())
            } else {
                Vec3::splat(0.5 + 3.0 * random())
            };
            let at = Vec3::new(random() - 0.5, (random() - 0.5) * 0.3, random() - 0.5) * 240.0;
            let place = Transform::from_translation(at)
                .with_rotation(Quat::from_rotation_y(random() * 6.0))
                .with_scale(size);
            let shape = if n < 60 && n % 2 == 1 { PartShape::Wedge } else { PartShape::Block };
            all.push(part(&mut app, place, shape));
            places.push(place);
        }
        let (mut left_out, mut rested) = (0, 0);
        for f in 0..400 {
            let t = f as f32 * 0.01 * speed;
            // Standing still for part of the way.
            let t = if (1.0..2.0).contains(&t) { 1.0 } else { t };
            let eye = Vec3::new(110.0 * (t * 1.3).cos(), 6.0 * t.sin(), 110.0 * (t * 0.9).sin());
            let camera =
                Transform::from_translation(eye).looking_at(Vec3::new(0.0, 0.0, 20.0 * t.cos()), Vec3::Y);
            // (With the blocks that hide the others among them now and then.)
            let first = if room && f / 50 % 2 == 0 { 63 } else { 0 };
            for n in (first..all.len()).step_by(9) {
                places[n].translation.x += (f as f32 * 0.1 + n as f32).sin();
                *app.world_mut().get_mut(all[n]).unwrap() = GlobalTransform::from(places[n]);
            }
            let drawn = if room {
                let before = app.world_mut().change_tick();
                let mut cameras = app.world_mut().query::<(&mut GlobalTransform, &mut Frustum)>();
                let (mut at, mut frustum) = cameras.single_mut(app.world_mut()).unwrap();
                *at = camera.into();
                *frustum = lens().compute_frustum(&camera.into());
                app.update();
                let mut cameras = app.world_mut().query::<Ref<VisibleEntities>>();
                let visible = cameras.single(app.world()).unwrap();
                let now = app.world().read_change_tick();
                rested += usize::from(!visible.last_changed().is_newer_than(before, now));
                visible.get(TypeId::of::<Mesh3d>()).to_vec()
            } else {
                frame(&mut app, camera, &all)
            };
            for (n, entity) in all.iter().enumerate() {
                if drawn.binary_search(entity).is_ok() {
                    continue;
                }
                left_out += 1;
                for k in 0..9 {
                    let s = |b: usize| if k == 8 { 0.0 } else { (k >> b & 1) as f32 - 0.5 };
                    let spot = places[n].transform_point(Vec3::new(s(0), s(1), s(2)));
                    // Off the edge of the picture it doesn't matter.
                    let p = camera.to_matrix().inverse().transform_point3(spot);
                    let up = 0.6f32.tan() * -p.z;
                    if p.z > -0.1 || p.y.abs() > up || p.x.abs() > up * 16.0 / 9.0 {
                        continue;
                    }
                    let covered = places.iter().enumerate().any(|(other, place)| {
                        if other == n {
                            return false;
                        }
                        let back = place.to_matrix().inverse();
                        let (from, to) = (back.transform_point3(eye), back.transform_point3(spot));
                        let (a, b) = ((-0.5 - from) / (to - from), (0.5 - from) / (to - from));
                        let (mut enter, mut exit) = (a.min(b).max_element(), a.max(b).min_element());
                        if other < 60 && other % 2 == 1 {
                            let (at, by) = (from.y - from.z, (to - from).y - (to - from).z);
                            if by > 0.0 {
                                exit = exit.min(-at / by);
                            } else if by < 0.0 {
                                enter = enter.max(-at / by);
                            } else if at > 0.0 {
                                return false;
                            }
                        }
                        enter <= exit && enter > 0.0 && enter < 1.0
                    });
                    assert!(covered, "frame {f}: part {n} was left out in plain view");
                }
            }
        }
        assert!(left_out > 2000, "only {left_out} left out: this tests nothing");
        assert!(!room || speed == 1.0 || rested > 20, "the list was another one in all but {rested} frames");
    }
}
