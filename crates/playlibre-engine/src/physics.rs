//! Physics: loose parts, characters, and touches.
//!
//! Loose (unanchored) parts are real rigid bodies (see [`crate::rigid`]):
//! they fall, tumble, roll, stack and knock each other over whichever way
//! they are turned, and a model welded together moves as one solid thing.
//!
//! Characters move the way players expect instead: their root part stays
//! upright, walks up small ledges and ramps, and stops dead against walls.
//! Anchored parts can be rotated and shaped: boxes and parts turned in
//! right angles are handled as axis-aligned boxes (exact and cheap), while
//! tilted boxes and wedges use a separating-axis test and balls use a
//! sphere test, so ramps and round obstacles work. Characters shove the
//! loose parts they walk into. Every frame we also work out which pairs of
//! parts started touching, for the `Touched` event.

// A fast fixed hash: these maps are read thousands of times a step.
use bevy::platform::collections::{HashMap, HashSet};

use bevy::platform::collections::HashMap as FastMap;

use bevy::math::{EulerRot, Mat3, Quat, Vec3 as GVec3};
use playlibre_instance::{
    ClassKind, EnumValue, InstanceId, InstanceTree, PartShape, Property, PropertyValue, Vec3, floor_i32,
};
use playlibre_script::names;
use smallvec::{SmallVec, smallvec};

use crate::rigid;
pub use crate::rigid::{JointKind, JointSpec};

/// Downward acceleration, in studs per second squared.
pub const GRAVITY: f32 = 196.2;
/// Unanchored parts that fall below this height are destroyed.
pub const FALLEN_PARTS_HEIGHT: f32 = -500.0;

/// The height below which loose parts are destroyed: the workspace's
/// FallenPartsDestroyHeight, or [`FALLEN_PARTS_HEIGHT`].
pub fn fallen_parts_height(tree: &InstanceTree) -> f32 {
    tree.get_number(tree.workspace(), Property::FallenPartsDestroyHeight)
        .map_or(FALLEN_PARTS_HEIGHT, |h| h as f32)
}
/// Physics runs in ticks of this many seconds, whatever the frame rate, so
/// a game plays the same at 30 frames a second as at 240: frames add their
/// time up and a tick runs each time a whole one has gone by.
pub const TICK: f32 = 1.0 / 60.0;
/// The most ticks one frame runs. A frame slower than this (a hitch, a
/// window drag) drops the rest instead of falling further behind.
const MOST_TICKS: u32 = 8;
/// The most ticks run as one.
const MOST_JOINED: u32 = if WEB { 4 } else { 2 };
pub(crate) const WEB: bool = cfg!(target_arch = "wasm32");
/// Leftover time this close to a whole tick counts as one (frames of exactly
/// a sixtieth don't miss ticks to rounding).
const TICK_SLACK: f32 = 1e-5;

fn ticks_in(seconds: f32) -> u32 {
    (((seconds + TICK_SLACK) / TICK).floor() as u32).min(MOST_TICKS)
}

/// How much farther than it can get a character's surroundings are looked at.
const WALK_ROOM: f32 = 3.0;

type Pairs = HashSet<(InstanceId, InstanceId)>;

/// Whether either set has the pair.
pub(crate) fn together(ignored: &Pairs, passing: &Pairs, a: InstanceId, b: InstanceId) -> bool {
    let has = |pairs: &Pairs| !pairs.is_empty() && pairs.contains(&ordered(a, b));
    has(ignored) || has(passing)
}

/// How far apart two boxes may be and still count as touching.
const TOUCH_MARGIN: f32 = 0.05;
const EPS: f32 = 1e-4;
/// Worlds with at most this many parts skip the grid and compare every pair.
const BROADPHASE_MIN: usize = 64;
/// The size of a broadphase grid cell, in studs.
const CELL: f32 = 8.0;
/// Below this many parts, every part is simulated.
const NEAR_MOVERS_MIN: usize = 256;
/// Anchored parts within about this far (in studs) of a moving part take part in a step.
const MOVER_MARGIN: f32 = 8.0;
/// With at most this many moving boxes, each part found near them is checked against every one.
const FEW_BOXES: usize = 32;
/// Boxes covering more cells than this are compared with everything.
const MAX_CELLS: i64 = 64;

/// The biggest a part is along any side for the physics engine; bigger
/// (a script can ask for 1e30) breaks its shape tests. Games stay far below.
const MOST_PHYSICS_SIZE: f32 = 1.0e5;

/// How far from the middle of the world a part may be and still take part
/// in physics.
const MOST_PHYSICS_REACH: f32 = 1.0e7;

/// How many grid cells the box of cells from `a` to `b` covers, without
/// overflowing for an endless box (a NaN or infinite size makes one).
fn cells_between(a: (i32, i32, i32), b: (i32, i32, i32)) -> i64 {
    let side = |lo: i32, hi: i32| (i64::from(hi) - i64::from(lo) + 1).max(0);
    side(a.0, b.0).saturating_mul(side(a.1, b.1)).saturating_mul(side(a.2, b.2))
}
/// The size of the broadphase's coarse cells (for big boxes), in studs.
const COARSE_CELL: f32 = 64.0;
/// Characters climb onto anything whose top is at most this far above their feet.
pub const STEP_HEIGHT: f32 = 1.1;
/// Terrain is made of cell-high steps, so moving things climb those.
pub const TERRAIN_STEP: f32 = playlibre_instance::voxels::CELL + 0.05;
/// How much bigger, sideways, a character is to the loose parts it shoves
/// than to the walls that stop it, so walking into a crate pushes it.
const SHOVE_REACH: f32 = 0.15;

/// The cosine of the steepest slope a character stands on unless its
/// humanoid's MaxSlopeAngle says otherwise.
const GENTLE: f32 = 0.7;
/// The steepest slope anyone's legs reach the ground on, in degrees.
const STEEPEST: f32 = 65.0;

fn humanoid_of(tree: &InstanceTree, root: InstanceId) -> Option<(InstanceId, InstanceId)> {
    let model = tree.parent(root).ok()??;
    Some((model, tree.find_first_child_of_class(model, ClassKind::Humanoid).ok()??))
}

fn max_slope(tree: &InstanceTree, humanoid: Option<InstanceId>) -> f32 {
    let Some(humanoid) = humanoid else { return GENTLE };
    tree.extra_number(humanoid, "MaxSlopeAngle")
        .map_or(STEEPEST.to_radians().cos(), |n| (n as f32).clamp(0.0, STEEPEST).to_radians().cos())
}

/// Whether a living humanoid moves `root`.
fn walks(tree: &InstanceTree, humanoid: Option<InstanceId>) -> bool {
    humanoid.is_some_and(|h| tree.get_number(h, Property::Health).is_some_and(|hp| hp > 0.0))
}

/// How much higher than its legs reach a script made the engine's own body
/// stand, by its humanoid's `HipHeight`. (That body's root part is a box
/// round all of it, legs too.)
fn hip_raised(tree: &InstanceTree, root: InstanceId, size: Vec3) -> f32 {
    hip_raised_by(tree, humanoid_of(tree, root), size)
}

fn hip_raised_by(tree: &InstanceTree, found: Option<(InstanceId, InstanceId)>, size: Vec3) -> f32 {
    let raised = || {
        let (model, humanoid) = found?;
        let Ok(Some(PropertyValue::Number(hip))) = tree.get_extra(humanoid, "HipHeight") else {
            return None;
        };
        // (A bigger body's hips are as much higher.)
        let legs = 2.0 * size.y / crate::character::BODY_SIZE.y;
        let more = (hip as f32).min(64.0) - legs;
        (more > 0.05 && crate::character::is_body(tree, model)).then_some(more)
    };
    raised().unwrap_or(0.0)
}

/// How far a humanoid's legs reach below its root part: the reference platform's
/// `HipHeight` for an R15 rig, else the lowest of the rig's other parts.
fn hip_height(tree: &InstanceTree, root: InstanceId) -> f32 {
    hip_height_by(tree, root, humanoid_of(tree, root))
}

fn hip_height_by(tree: &InstanceTree, root: InstanceId, found: Option<(InstanceId, InstanceId)>) -> f32 {
    let Some((model, humanoid)) = found else { return 0.0 };
    let number = |name: &str| tree.extra_number(humanoid, name).map(|n| n as f32);
    let (Some(pos), Some(size)) =
        (tree.get_vec3(root, Property::Position), tree.get_vec3(root, Property::Size))
    else {
        return 0.0;
    };
    let bottom = pos.y - size.y * 0.5;
    if number("RigType") == Some(1.0)
        && let Some(hip) = number("HipHeight").filter(|h| *h > 0.0)
    {
        return hip.min(64.0);
    }
    let mut lowest = bottom;
    for &part in tree.children(model).unwrap_or_default() {
        if part == root || !tree.class(part).is_ok_and(|c| c.is_physical()) {
            continue;
        }
        let (Some(p), Some(s)) =
            (tree.get_vec3(part, Property::Position), tree.get_vec3(part, Property::Size))
        else {
            continue;
        };
        let rot =
            Mat3::from_quat(orientation_quat(tree.get_vec3(part, Property::Orientation).unwrap_or_default()));
        let reach = rot.row(1).abs().dot(GVec3::new(s.x, s.y, s.z)) * 0.5;
        lowest = lowest.min(p.y - reach);
    }
    (bottom - lowest).clamp(0.0, 64.0)
}

/// Turns an orientation in degrees (Y, then X, then Z) into a rotation.
pub fn orientation_quat(degrees: Vec3) -> Quat {
    Quat::from_euler(EulerRot::YXZ, degrees.y.to_radians(), degrees.x.to_radians(), degrees.z.to_radians())
}

/// The orientation in degrees (Y, then X, then Z) of a rotation.
pub fn degrees_of(q: Quat) -> Vec3 {
    let (y, x, z) = q.to_euler(EulerRot::YXZ);
    Vec3::new(x.to_degrees(), y.to_degrees(), z.to_degrees())
}

fn g(v: Vec3) -> GVec3 {
    GVec3::new(v.x, v.y, v.z)
}

fn l(v: GVec3) -> Vec3 {
    Vec3::new(v.x, v.y, v.z)
}

/// The exact shape a body collides with. `Body::half` is always its
/// axis-aligned bounding box.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Collider {
    /// Exactly its bounding box.
    Aabb,
    /// A box or wedge with any rotation. `half` is in the part's own axes.
    Hull {
        rotation: Mat3,
        half: GVec3,
        wedge: bool,
    },
    Sphere {
        radius: f32,
    },
    /// A cylinder along the part's X axis.
    Cylinder {
        rotation: Mat3,
        half: GVec3,
    },
    /// One convex piece of a part with a model (see
    /// [`crate::collision_shapes`]); `centre` is the part's middle.
    Convex {
        shape: u32,
        piece: u32,
        centre: GVec3,
        rotation: Mat3,
        size: GVec3,
    },
}

#[derive(Debug, Clone, Copy)]
struct Body {
    id: InstanceId,
    pos: Vec3,
    half: Vec3,
    anchored: bool,
    /// Placed from outside this step: it doesn't move, but still touches.
    held: bool,
    can_collide: bool,
    collider: Collider,
    /// How high a ledge on this body moving things climb onto without stopping.
    climb: f32,
    /// In water this step: `Some(true)` floats up, `Some(false)` hangs
    /// (characters, who swim by themselves).
    water: Option<bool>,
    /// A loose part the rigid-body simulation moves (characters don't
    /// move it themselves; it is in their way like a wall, though they shove it).
    sim: bool,
    /// Held still only because it is asleep.
    asleep: bool,
    /// For a humanoid's root that doesn't collide itself (as in most games for the reference platform
    /// rigs): how far its legs reach below it. The body is stretched down by
    /// this much so the humanoid stands on its feet, like the reference platform's hip height.
    hip: f32,
    /// The steepest ground it stands on, as the cosine of the slope.
    slope: f32,
    /// A living humanoid's root: its humanoid slows it on the ground, so
    /// its velocity is left as walking made it.
    walks: bool,
}

impl Body {
    fn min(&self) -> Vec3 {
        self.pos - self.half
    }
    fn max(&self) -> Vec3 {
        self.pos + self.half
    }
}

/// A convex shape as points plus the directions a separating axis can come from.
type Points = SmallVec<[GVec3; 2 * CYLINDER_SIDES]>;
type Axes = SmallVec<[GVec3; CYLINDER_SIDES / 2 + 1]>;

struct Hull {
    points: Points,
    normals: Axes,
    edges: Axes,
}

impl Body {
    fn hull(&self) -> Hull {
        let c = g(self.pos);
        match self.collider {
            Collider::Hull { rotation, half, wedge } => {
                let corner = |x: f32, y: f32, z: f32| c + rotation * (half * GVec3::new(x, y, z));
                let mut points = Points::new();
                for x in [-1.0, 1.0] {
                    for z in [-1.0, 1.0] {
                        points.push(corner(x, -1.0, z));
                        // A wedge only keeps its top edge at the back.
                        if !wedge || z > 0.0 {
                            points.push(corner(x, 1.0, z));
                        }
                    }
                }
                let mut normals: Axes = smallvec![rotation.x_axis, rotation.y_axis, rotation.z_axis];
                let mut edges = normals.clone();
                if wedge {
                    normals.push((rotation * GVec3::new(0.0, half.z, -half.y)).normalize_or_zero());
                    edges.push((rotation * GVec3::new(0.0, half.y, half.z)).normalize_or_zero());
                }
                Hull { points, normals, edges }
            }
            Collider::Cylinder { rotation, half } => {
                let radius = half.y.min(half.z);
                let mut points = Points::new();
                let mut normals: Axes = smallvec![rotation.x_axis];
                let mut edges: Axes = smallvec![rotation.x_axis];
                for k in 0..CYLINDER_SIDES {
                    let a = k as f32 * std::f32::consts::TAU / CYLINDER_SIDES as f32;
                    let (sin, cos) = a.sin_cos();
                    let round = rotation * GVec3::new(0.0, cos * radius, sin * radius);
                    for x in [-half.x, half.x] {
                        points.push(c + rotation.x_axis * x + round);
                    }
                    if k < CYLINDER_SIDES / 2 {
                        let mid = a + std::f32::consts::PI / CYLINDER_SIDES as f32;
                        let (s, co) = mid.sin_cos();
                        normals.push(rotation * GVec3::new(0.0, co, s));
                        edges.push(rotation * GVec3::new(0.0, -s, co));
                    }
                }
                Hull { points, normals, edges }
            }
            Collider::Convex { shape, piece, centre, rotation, size } => {
                match crate::collision_shapes::shape(shape) {
                    Some(found) => {
                        let (points, normals, edges) =
                            crate::collision_shapes::placed(found.get(piece), centre, rotation, size);
                        Hull { points, normals, edges }
                    }
                    None => Hull {
                        points: smallvec![c],
                        normals: smallvec![GVec3::Y],
                        edges: smallvec![GVec3::X],
                    },
                }
            }
            _ => {
                let h = g(self.half);
                let mut points = Points::new();
                for x in [-1.0, 1.0] {
                    for y in [-1.0, 1.0] {
                        for z in [-1.0, 1.0] {
                            points.push(c + h * GVec3::new(x, y, z));
                        }
                    }
                }
                Hull {
                    points,
                    normals: smallvec![GVec3::X, GVec3::Y, GVec3::Z],
                    edges: smallvec![GVec3::X, GVec3::Y, GVec3::Z],
                }
            }
        }
    }
}

fn project(points: &[GVec3], axis: GVec3) -> (f32, f32) {
    points.iter().fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), p| {
        let d = p.dot(axis);
        (lo.min(d), hi.max(d))
    })
}

/// The sides of the prism a cylinder collides as (an even number).
const CYLINDER_SIDES: usize = 16;

/// How to push `mover` (always a box) out of `obstacle`: the direction,
/// pointing away from the obstacle, and the depth. `None` if they are more
/// than `margin` apart.
fn penetration(mover: &Body, obstacle: &Body, margin: f32) -> Option<(GVec3, f32)> {
    if let Collider::Sphere { radius } = obstacle.collider {
        let centre = g(obstacle.pos);
        let (lo, hi) = (g(mover.min()), g(mover.max()));
        let closest = centre.clamp(lo, hi);
        let offset = closest - centre;
        let dist = offset.length();
        if dist > radius + margin {
            return None;
        }
        if dist > 1e-5 {
            return Some((offset / dist, radius - dist));
        }
        // The sphere's centre is inside the box: push out the shortest way.
        let mut best = (GVec3::Y, f32::INFINITY);
        for axis in [GVec3::X, GVec3::Y, GVec3::Z] {
            for sign in [-1.0, 1.0] {
                let n = axis * sign;
                let depth = -(g(mover.pos) - centre).dot(n) + g(mover.half).dot(axis) + radius;
                if depth < best.1 {
                    best = (n, depth);
                }
            }
        }
        return Some(best);
    }
    if let Collider::Cylinder { rotation, half } = obstacle.collider {
        return round_penetration(mover, obstacle.pos, rotation, half, margin);
    }

    let (a, b) = (mover.hull(), obstacle.hull());
    let mut axes: SmallVec<[GVec3; 24]> = a.normals.iter().chain(&b.normals).copied().collect();
    for ea in &a.edges {
        for eb in &b.edges {
            let axis = ea.cross(*eb);
            if axis.length_squared() > 1e-6 {
                axes.push(axis.normalize());
            }
        }
    }
    let between = g(mover.pos) - g(obstacle.pos);
    let mut best: Option<(GVec3, f32)> = None;
    for axis in axes {
        let (alo, ahi) = project(&a.points, axis);
        let (blo, bhi) = project(&b.points, axis);
        let overlap = ahi.min(bhi) - alo.max(blo);
        if overlap < -margin {
            return None;
        }
        if best.is_none_or(|(_, d)| overlap < d) {
            let n = if between.dot(axis) < 0.0 { -axis } else { axis };
            best = Some((n, overlap));
        }
    }
    best
}

fn round_penetration(
    mover: &Body,
    centre: Vec3,
    rotation: Mat3,
    half: GVec3,
    margin: f32,
) -> Option<(GVec3, f32)> {
    use rapier3d::glamx::{Quat as RQuat, Vec3 as RVec};
    use rapier3d::parry::{math::Pose, query, shape};
    let r = |v: GVec3| RVec::new(v.x, v.y, v.z);
    let h = g(mover.half).max(GVec3::splat(1e-3));
    let a = Pose::from_parts(r(g(mover.pos)), RQuat::IDENTITY);
    let turn = Quat::from_mat3(&rotation) * Quat::from_rotation_z(std::f32::consts::FRAC_PI_2);
    let b = Pose::from_parts(r(g(centre)), RQuat::from_xyzw(turn.x, turn.y, turn.z, turn.w));
    let radius = half.y.min(half.z).max(1e-3);
    let found = query::contact(
        &a,
        &shape::Cuboid::new(r(h)),
        &b,
        &shape::Cylinder::new(half.x.max(1e-3), radius),
        margin,
    )
    .ok()??;
    let n = GVec3::new(found.normal2.x, found.normal2.y, found.normal2.z);
    if !n.is_finite() || n.length_squared() < 0.5 {
        return None;
    }
    Some((n, -found.dist))
}

/// Up to this many movers are compared with every box instead of put in cells.
const FEW_MOVERS: usize = 8;

/// Up to this many pairs of a mover and a box are compared one by one.
const FEW_PAIRS: usize = 1 << 18;

/// Marks which boxes (`sides`: every low x, y and z, then every high) meet `a`.
fn meeting(a: &(Vec3, Vec3), sides: &[Vec<f32>; 6], hits: &mut [u8]) {
    let n = hits.len();
    let [lx, ly, lz, hx, hy, hz] = sides.each_ref().map(|side| &side[..n]);
    for j in 0..n {
        hits[j] = u8::from(
            (a.0.x <= hx[j])
                & (lx[j] <= a.1.x)
                & (a.0.y <= hy[j])
                & (ly[j] <= a.1.y)
                & (a.0.z <= hz[j])
                & (lz[j] <= a.1.z),
        );
    }
}

/// A box that meets nothing.
const NOWHERE: (Vec3, Vec3) = (
    Vec3::new(f32::INFINITY, f32::INFINITY, f32::INFINITY),
    Vec3::new(f32::NEG_INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY),
);

type Cells = FastMap<(i32, i32, i32), Vec<usize>>;

/// The cells a box covers at `size`, and how many.
fn span(lo: Vec3, hi: Vec3, size: f32) -> ((i32, i32, i32), (i32, i32, i32), i64) {
    let of = |v: f32| floor_i32(v / size);
    let (a, b) = ((of(lo.x), of(lo.y), of(lo.z)), (of(hi.x), of(hi.y), of(hi.z)));
    (a, b, cells_between(a, b))
}

/// Movers by cell, for the broad phase: small ones in fine cells, big ones
/// in coarse cells as well, and the ones too big even for those apart.
/// (A fast hash: these maps are rebuilt twice a frame.)
#[derive(Default)]
struct Grid {
    movers: Vec<usize>,
    fine: Cells,
    coarse: Cells,
    big: Vec<usize>,
    giant: Vec<usize>,
}

impl Grid {
    fn of(grown: &[(Vec3, Vec3)], movers: impl Iterator<Item = usize>) -> Self {
        let add = |grid: &mut Cells, a: (i32, i32, i32), b: (i32, i32, i32), i| {
            for x in a.0..=b.0 {
                for y in a.1..=b.1 {
                    for z in a.2..=b.2 {
                        grid.entry((x, y, z)).or_default().push(i);
                    }
                }
            }
        };
        let mut grid = Grid { movers: movers.collect(), ..Grid::default() };
        if grid.movers.len() <= FEW_MOVERS {
            return grid;
        }
        for &i in &grid.movers {
            let (lo, hi) = grown[i];
            let (a, b, cells) = span(lo, hi, COARSE_CELL);
            if cells > MAX_CELLS {
                grid.giant.push(i);
                continue;
            }
            add(&mut grid.coarse, a, b, i);
            let (a, b, cells) = span(lo, hi, CELL);
            if cells > MAX_CELLS {
                grid.big.push(i);
            } else {
                add(&mut grid.fine, a, b, i);
            }
        }
        grid
    }
}

fn touching(a: &Body, b: &Body) -> bool {
    if !overlaps(a, b, TOUCH_MARGIN) {
        return false;
    }
    match (a.collider, b.collider) {
        (Collider::Aabb, Collider::Aabb) => true,
        (Collider::Aabb, _) => penetration(a, b, TOUCH_MARGIN).is_some(),
        (_, Collider::Aabb) => penetration(b, a, TOUCH_MARGIN).is_some(),
        // Two anchored shapes never get here; touches need something that moves.
        _ => true,
    }
}

fn overlaps(a: &Body, b: &Body, margin: f32) -> bool {
    let (amin, amax, bmin, bmax) = (a.min(), a.max(), b.min(), b.max());
    amin.x < bmax.x + margin
        && amax.x > bmin.x - margin
        && amin.y < bmax.y + margin
        && amax.y > bmin.y - margin
        && amin.z < bmax.z + margin
        && amax.z > bmin.z - margin
}

fn axis(v: Vec3, i: usize) -> f32 {
    [v.x, v.y, v.z][i]
}

fn set_axis(v: &mut Vec3, i: usize, value: f32) {
    match i {
        0 => v.x = value,
        1 => v.y = value,
        _ => v.z = value,
    }
}

/// The bodies a part with a model collides as: one per convex piece if it
/// stays put, or one hull round it all if it moves.
fn mesh_bodies(
    pos: Vec3,
    size: Vec3,
    orientation: Vec3,
    shape: u32,
    whole: bool,
) -> Vec<(Vec3, Vec3, Collider)> {
    let Some(found) = crate::collision_shapes::shape(shape) else { return Vec::new() };
    let rotation = Mat3::from_quat(orientation_quat(orientation));
    let (centre, size) = (g(pos), g(size));
    let pieces: Vec<u32> =
        if whole { vec![crate::collision_shapes::WHOLE] } else { (0..found.pieces.len() as u32).collect() };
    pieces
        .into_iter()
        .filter_map(|piece| {
            let (points, ..): (Points, Axes, Axes) =
                crate::collision_shapes::placed(found.get(piece), centre, rotation, size);
            let lo = points.iter().copied().reduce(GVec3::min)?;
            let hi = points.iter().copied().reduce(GVec3::max)?;
            let collider = Collider::Convex { shape, piece, centre, rotation, size };
            Some((l((lo + hi) * 0.5), l((hi - lo) * 0.5), collider))
        })
        .collect()
}

/// The collision shape for a part's `MeshId`, if it has a model.
fn mesh_shape(tree: &InstanceTree, id: InstanceId) -> Option<u32> {
    // (Borrowed: this is asked for every part, twice a step.)
    let mesh = tree.get_str(id, Property::MeshId)?;
    if mesh.trim().is_empty() {
        return None;
    }
    if tree.children(id).is_ok_and(|c| c.iter().any(|c| tree.class(*c) == Ok(ClassKind::SpecialMesh))) {
        return None;
    }
    crate::collision_shapes::for_mesh(mesh)
}

/// Picks the cheapest exact collider for an anchored part.
fn collider_for(size: Vec3, shape: PartShape, orientation: Vec3) -> (Vec3, Collider) {
    let rotation = Mat3::from_quat(orientation_quat(orientation));
    let local_half = g(size * 0.5);
    // World bounding box of the rotated box.
    let abs = Mat3::from_cols(rotation.x_axis.abs(), rotation.y_axis.abs(), rotation.z_axis.abs());
    let bounds = l(abs * local_half);
    if shape == PartShape::Ball {
        let radius = size.x.min(size.y).min(size.z) * 0.5;
        return (Vec3::new(radius, radius, radius), Collider::Sphere { radius });
    }
    let wedge = shape == PartShape::Wedge;
    let right_angles = rotation.to_cols_array().iter().all(|v| {
        let a = v.abs();
        a < 1e-4 || (a - 1.0).abs() < 1e-4
    });
    if shape == PartShape::Cylinder {
        let radius = local_half.y.min(local_half.z);
        let along = rotation.x_axis;
        let reach = |a: f32| a.abs() * local_half.x + radius * (1.0 - a * a).max(0.0).sqrt();
        let bounds = Vec3::new(reach(along.x), reach(along.y), reach(along.z));
        return (bounds, Collider::Cylinder { rotation, half: local_half });
    }
    if right_angles && !wedge {
        (bounds, Collider::Aabb)
    } else {
        (bounds, Collider::Hull { rotation, half: local_half, wedge })
    }
}

/// What happened during a step.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct StepResult {
    /// Pairs that started touching this step. Each pair appears once.
    pub touches: Vec<(InstanceId, InstanceId)>,
    /// Pairs that stopped touching this step.
    pub untouches: Vec<(InstanceId, InstanceId)>,
    /// Unanchored parts that fell out of the world (the caller destroys them).
    pub fell: Vec<InstanceId>,
}

#[derive(Debug)]
struct Index(std::cell::RefCell<playlibre_instance::geometry::PartIndex>);

impl Default for Index {
    fn default() -> Self {
        Self(std::cell::RefCell::new(playlibre_instance::geometry::PartIndex::marking(|tree, part| {
            is_truss(tree, part) || is_water(tree, part)
        })))
    }
}

impl std::ops::Deref for Index {
    type Target = std::cell::RefCell<playlibre_instance::geometry::PartIndex>;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

fn is_truss(tree: &InstanceTree, part: InstanceId) -> bool {
    matches!(
        tree.extras(part).map(|e| e.get(names::STAND_IN)),
        Ok(Some(PropertyValue::String(class))) if class == names::TRUSS_PART
    )
}

fn is_water(tree: &InstanceTree, part: InstanceId) -> bool {
    tree.get_bool(part, Property::CanCollide) == Some(false)
        && matches!(
            tree.get_enum(part, Property::Material),
            Some(EnumValue::Material(playlibre_instance::Material::Water))
        )
}

/// The lists a broadphase fills, kept from step to step.
#[derive(Debug, Default)]
struct Broad {
    near: Vec<Vec<usize>>,
    grown: Vec<(Vec3, Vec3)>,
    movers: Vec<usize>,
    listened: Vec<usize>,
    sides: [Vec<f32>; 6],
    hits: Vec<u8>,
    seen: Vec<usize>,
    found: Vec<usize>,
}

/// Physics state that isn't stored in the tree, such as velocities.
#[derive(Debug, Default)]
pub struct Physics {
    velocities: HashMap<InstanceId, Vec3>,
    /// How fast moving parts spin, in radians per second about each world axis.
    spins: HashMap<InstanceId, Vec3>,
    grounded: HashSet<InstanceId>,
    /// What each walking character stands on, and how fast it fell there.
    stood_on: Vec<(InstanceId, InstanceId, f32)>,
    /// How fast what each of them stands on carries them along.
    grounds: HashMap<InstanceId, Vec3>,
    /// What each of them stood on after the last tick, and how fast they sink with it.
    standing: HashMap<InstanceId, (InstanceId, f32)>,
    /// Anchored parts whose velocity a script just changed.
    stirred: Vec<InstanceId>,
    /// Moving parts that were in water last step.
    wet: HashSet<InstanceId>,
    /// Characters holding on to something they climb: gravity leaves them be.
    climbing: HashSet<InstanceId>,
    contacts: HashSet<(InstanceId, InstanceId)>,
    spare_contacts: HashSet<(InstanceId, InstanceId)>,
    broad: Broad,
    ids: HashSet<InstanceId>,
    /// Parts moved by something else (a weld) that stand still in a step.
    carried: HashSet<InstanceId>,
    /// Eyes and hats the engine puts on a posed body's head each step (see
    /// [`set_on_heads`](Self::set_on_heads)): carried too, whatever the welds say.
    on_heads: HashSet<InstanceId>,
    /// Each standing humanoid's hip height, measured when first seen (so
    /// swinging legs don't make it bob).
    hips: HashMap<InstanceId, f32>,
    /// Where the world's parts are, so a big map's far-off parts are skipped
    /// without looking at each of them every step.
    index: Index,
    /// Parts placed from outside for the next step (a character another
    /// computer moves): they stay put but still touch things.
    held: HashSet<InstanceId>,
    /// Pairs that pass through each other and never touch (parts of one assembly).
    ignored: HashSet<(InstanceId, InstanceId)>,
    /// The same, and parts held still, only until the assemblies are next set or kept.
    passing: HashSet<(InstanceId, InstanceId)>,
    stopped: HashSet<InstanceId>,
    /// Characters held in their place on an assembly, by its root: they don't push it.
    riders: HashSet<(InstanceId, InstanceId)>,
    /// Parts a spinner turns, or a vehicle seat drives, this step: they
    /// slide over what they rest on instead of being held back by it.
    driven: HashSet<InstanceId>,
    /// Parts welded to a root, and where on the root they sit (position
    /// and rotation in the root's frame).
    welded: HashMap<InstanceId, (InstanceId, (Vec3, Quat))>,
    /// Loose parts as rigid bodies.
    rigid: rigid::Rigid,
    /// Hinges, ropes and springs joining parts.
    joints: Vec<JointSpec>,
    /// Collision groups that pass through each other, and each part's group.
    groups: Groups,
    /// Where steps have spent their time, for the speed report.
    timing: PhysicsTiming,
    /// Loose parts that have stood still, and those asleep: like the reference platform, a
    /// part at rest is left out of the simulation (and costs nothing) until
    /// something moves it or comes near it.
    rest: HashMap<InstanceId, Rest>,
    /// Which turn of the slow round of waking sleeping parts this step is.
    since_wake_all: u32,
    /// How far the tree's log of moved parts has been read (and its epoch),
    /// to wake sleeping parts near anything that moved or went away.
    moved_read: (u64, usize),
    /// The terrain's version last step.
    terrain_version: u64,
    /// Time handed to [`Physics::step`] that hasn't been simulated yet
    /// (less than a tick).
    behind: f32,
    /// Where each part the last tick moved was before it and after it, so
    /// frames between ticks can draw it part of the way along.
    blends: HashMap<InstanceId, Blend>,
    /// The parts whose touches anything hears; `None` for every part.
    heard: Option<HashSet<InstanceId>>,
    /// The parts `heard` was made from, as they were given, and the list before.
    heard_list: (Vec<InstanceId>, Vec<InstanceId>),
    /// Parts heard from this step on: what they already touch doesn't fire.
    newly_heard: HashSet<InstanceId>,
    /// Sleeping parts by cell, rebuilt only when a part falls asleep somewhere
    /// new (parts woken since are still listed, and skipped).
    sleep_grid: SleepGrid,
    leans: HashMap<InstanceId, Vec<Lean>>,
    gravity: Option<f32>,
    rules_changed: bool,
    ticks: u64,
    /// The root of the character played here. It walks in every step, for
    /// the time that step covers, so it answers the keys at once instead of
    /// at the next tick; see [`walk`](Self::walk).
    own: Option<InstanceId>,
    /// `own`, once it has walked in the step being run.
    walked: Option<InstanceId>,
    /// Where `own` last walked to.
    walked_to: Option<(InstanceId, Vec3)>,
    floors: std::cell::RefCell<HashMap<InstanceId, (u64, playlibre_instance::Material)>>,
}

type Sleeper = (InstanceId, Vec3, Vec3);

type Lean = (InstanceId, bool, u64);

fn lean(tree: &InstanceTree, id: InstanceId) -> Option<Lean> {
    use std::hash::{Hash, Hasher};
    if !tree.exists(id) || tree.is_destroyed(id).unwrap_or(true) {
        return None;
    }
    let mut group = std::collections::hash_map::DefaultHasher::new();
    tree.get_str(id, Property::CollisionGroup).hash(&mut group);
    Some((id, tree.get_bool(id, Property::CanCollide) != Some(false), group.finish()))
}

#[derive(Debug, Default)]
struct SleepGrid {
    cells: FastMap<(i32, i32, i32), Vec<Sleeper>>,
    /// Ones too big for cells (a script can make a part endlessly big),
    /// looked at by every moved part instead.
    huge: Vec<Sleeper>,
    /// The box round all of them.
    span: Option<(Vec3, Vec3)>,
    dirty: bool,
}

const SLEEP_CELL: f32 = 16.0;

fn is_sail(tree: &InstanceTree, id: InstanceId) -> bool {
    matches!(
        tree.get_enum(id, Property::Material),
        Some(EnumValue::Material(playlibre_instance::Material::Fabric))
    )
}

/// Whether the workspace has fluid forces on (`FluidForces` set to
/// Experimental): then air pushes on every loose part's faces.
pub(crate) fn fluid_forces_on(tree: &InstanceTree) -> bool {
    match tree.get_extra(tree.workspace(), "FluidForces") {
        Ok(Some(PropertyValue::Number(n))) => n == 1.0,
        Ok(Some(PropertyValue::String(s))) => s.ends_with("Experimental"),
        _ => false,
    }
}

fn sleep_cell(v: Vec3) -> (i32, i32, i32) {
    (floor_i32(v.x / SLEEP_CELL), floor_i32(v.y / SLEEP_CELL), floor_i32(v.z / SLEEP_CELL))
}

/// Where a part the last tick moved was before that tick and after it
/// (position, rotation).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Blend {
    pub before: (Vec3, Quat),
    pub after: (Vec3, Quat),
}

impl Blend {
    /// Where to draw it `a` of the way from the tick before to the last
    /// one, as the move from where it is after the last tick: the new
    /// middle, and the turn about the old middle.
    pub fn at(&self, a: f32) -> (Vec3, Quat) {
        let a = a.clamp(0.0, 1.0);
        let (from, to) = (g(self.before.0), g(self.after.0));
        let pos = l(from.lerp(to, a));
        let turn = self.before.1.slerp(self.after.1, a) * self.after.1.inverse();
        (pos, turn)
    }
}

/// How still a loose part has been: where it last was, and for how many
/// steps it hasn't moved.
#[derive(Debug, Clone, Copy)]
struct Rest {
    pos: Vec3,
    orientation: Vec3,
    still: u32,
    /// Whether it was on something when last simulated.
    grounded: bool,
    /// The terrain round it when it fell asleep.
    terrain: u64,
    /// In [`Physics::sleep_grid`] where it is now.
    listed: bool,
}

/// Steps a part must stand still before it falls asleep.
const SLEEP_STEPS: u32 = 20;
/// How far a part may drift (studs, degrees) and still count as still.
const STILL_MOVE: f32 = 0.05;
const STILL_TURN: f32 = 1.0;
/// Below this speed (studs or radians a second) a part on something is
/// settling: the solver leaves resting parts a little speed it never uses.
const REST_SPEED: f32 = 0.5;
/// Every so many steps each sleeping part wakes for a moment, in case what
/// it rested on went away without moving (made CanCollide false).
const WAKE_ALL_STEPS: u32 = 600;
/// At most about this many wake in one step of that round. Fewer sleeping
/// parts wake together and less often, so the steps between have nothing
/// loose to work out at all.
const WAKE_TOGETHER: usize = 16;
/// How many steps a part woken by that round stays awake if nothing moves it.
const PEEK_STEPS: u32 = 4;

/// Where physics steps spent their time (seconds, summed over `steps`), and
/// how much they had to do: for the speed report.
#[derive(Debug, Default, Clone)]
pub struct PhysicsTiming {
    pub steps: u32,
    /// Finding the parts near anything that moves, and reading them.
    pub gather: f64,
    /// Finding which boxes could meet.
    pub broadphase: f64,
    /// Walking characters.
    pub characters: f64,
    /// Loose parts (the rigid body solver).
    pub loose: f64,
    /// Touched and TouchEnded.
    pub touches: f64,
    /// Bodies looked at, moving ones, and loose parts, summed over steps.
    pub bodies: u64,
    pub movers: u64,
}

/// Whether two orientations (in degrees) are more than [`STILL_TURN`] apart.
/// One lying flat can be written in two ways, half a turn apart in each angle.
fn turned(a: Vec3, b: Vec3) -> bool {
    (a - b).length() > STILL_TURN
        && orientation_quat(a).angle_between(orientation_quat(b)).to_degrees() > STILL_TURN
}

/// How many turns the `sleepers` wake in, and whose turn it is on `step` of
/// a round of [`WAKE_ALL_STEPS`] (nobody's on most steps when there are few).
fn wake_turn(sleepers: usize, step: u32) -> (u32, Option<u32>) {
    let turns = [20, 60, 120, 300].into_iter().find(|t| sleepers <= *t as usize * WAKE_TOGETHER);
    let turns = turns.unwrap_or(WAKE_ALL_STEPS);
    let every = WAKE_ALL_STEPS / turns;
    (turns, step.is_multiple_of(every).then_some(step / every))
}

/// Which collision groups pass through each other, and which group each
/// part is in (parts in the default group aren't listed).
#[derive(Debug, Default)]
pub(crate) struct Groups {
    /// Pairs of group numbers that don't collide (each pair in order), the
    /// numbers being places in `names`.
    apart: HashSet<(u32, u32)>,
    /// The groups named in those pairs.
    names: HashMap<String, u32>,
    /// The group number of each part in this step that is in one of them.
    of: HashMap<InstanceId, u32>,
}

impl Groups {
    /// Sets which pairs of group names pass through each other.
    fn set(&mut self, pairs: impl IntoIterator<Item = (String, String)>) -> bool {
        let (mut names, mut apart) = (HashMap::new(), HashSet::new());
        for (a, b) in pairs {
            let next = names.len() as u32;
            let a = *names.entry(a).or_insert(next);
            let next = names.len() as u32;
            let b = *names.entry(b).or_insert(next);
            apart.insert((a.min(b), a.max(b)));
        }
        if names == self.names && apart == self.apart {
            return false;
        }
        (self.names, self.apart) = (names, apart);
        true
    }

    /// Whether `a` and `b` pass through each other for being in groups
    /// that don't collide.
    pub(crate) fn apart(&self, a: InstanceId, b: InstanceId) -> bool {
        if self.apart.is_empty() {
            return false;
        }
        let default = self.names.get(playlibre_instance::DEFAULT_COLLISION_GROUP).copied();
        let (Some(ga), Some(gb)) =
            (self.of.get(&a).copied().or(default), self.of.get(&b).copied().or(default))
        else {
            return false;
        };
        self.apart.contains(&(ga.min(gb), ga.max(gb)))
    }

    /// Notes the group of each of `parts` (the ones in this step).
    fn refresh(&mut self, tree: &InstanceTree, parts: impl Iterator<Item = InstanceId>) {
        self.of.clear();
        if self.apart.is_empty() {
            return;
        }
        let default = playlibre_instance::DEFAULT_COLLISION_GROUP;
        for part in parts {
            if let Some(g) = tree.get_str(part, Property::CollisionGroup)
                && g != default
            {
                // A group no rule names collides with everything.
                let n = self.names.get(g).copied().unwrap_or(u32::MAX);
                self.of.insert(part, n);
            }
        }
    }
}

fn ordered(a: InstanceId, b: InstanceId) -> (InstanceId, InstanceId) {
    if a <= b { (a, b) } else { (b, a) }
}

impl Physics {
    /// Where steps spent their time since the last call.
    pub fn take_timing(&mut self) -> PhysicsTiming {
        std::mem::take(&mut self.timing)
    }

    pub fn velocity(&self, id: InstanceId) -> Vec3 {
        self.velocities.get(&id).copied().unwrap_or_default()
    }

    pub fn set_velocity(&mut self, id: InstanceId, velocity: Vec3) {
        if velocity.length() > 0.05 {
            self.wake(id);
        }
        self.velocities.insert(id, velocity);
    }

    /// How fast `id` spins, in radians per second about each world axis.
    pub fn angular_velocity(&self, id: InstanceId) -> Vec3 {
        self.spins.get(&id).copied().unwrap_or_default()
    }

    pub fn set_angular_velocity(&mut self, id: InstanceId, spin: Vec3) {
        if spin.length() > 0.05 {
            self.wake(id);
        }
        if spin == Vec3::ZERO {
            self.spins.remove(&id);
        } else {
            self.spins.insert(id, spin);
        }
    }

    /// How fast what `id` stands on carries it along.
    pub fn ground_velocity(&self, id: InstanceId) -> Vec3 {
        self.grounds.get(&id).copied().unwrap_or_default()
    }

    /// What `id` stood on after the last tick.
    pub(crate) fn standing_on(&self, id: InstanceId) -> Option<InstanceId> {
        self.standing.get(&id).map(|(part, _)| *part)
    }

    /// Says how fast what `id` stands on carries it, for a part moved from outside.
    pub(crate) fn set_ground(&mut self, id: InstanceId, v: Vec3) {
        if v.x != 0.0 || v.z != 0.0 {
            self.grounds.insert(id, v);
        } else {
            self.grounds.remove(&id);
        }
        if let Some((_, sink)) = self.standing.get_mut(&id) {
            *sink = (-v.y).max(0.0);
        }
    }

    /// Every character something carries along, and how fast.
    pub fn ground_velocities(&self) -> &HashMap<InstanceId, Vec3> {
        &self.grounds
    }

    /// Gives an anchored part a velocity or a spin: what touches it is
    /// carried along.
    pub fn set_belt(&mut self, tree: &mut InstanceTree, id: InstanceId, name: &str, v: Vec3) {
        let v = (v != Vec3::ZERO).then_some(PropertyValue::Vec3(v));
        if tree.get_extra(id, name).ok().flatten() == v {
            return;
        }
        let _ = tree.set_extra(id, name, v);
        self.stirred.push(id);
        self.stirred.extend(self.welded.iter().filter(|(_, (root, _))| *root == id).map(|(part, _)| *part));
    }

    /// How an anchored part moves what touches it, if it does.
    fn belt_of(&self, tree: &InstanceTree, id: InstanceId) -> Option<rigid::Belt> {
        let root = self.welded.get(&id).map_or(id, |(root, _)| *root);
        let extras = tree.extras(root).ok()?;
        let read = |name: &str| match extras.get(name) {
            Some(PropertyValue::Vec3(v)) => Some(*v),
            _ => None,
        };
        let (v, spin) = (read(names::BELT), read(names::BELT_SPIN));
        if v.is_none() && spin.is_none() || tree.get_bool(root, Property::Anchored) != Some(true) {
            return None;
        }
        Some((v.unwrap_or_default(), spin.unwrap_or_default(), tree.get_vec3(root, Property::Position)?))
    }

    /// How fast `part`'s surface moves at `at`.
    pub(crate) fn surface_velocity(&self, tree: &InstanceTree, part: InstanceId, at: Vec3) -> Vec3 {
        if let Some((v, spin, middle)) = self.belt_of(tree, part) {
            return v + spin.cross(at - middle);
        }
        let root = self.welded.get(&part).map_or(part, |(root, _)| *root);
        if tree.get_bool(root, Property::Anchored) != Some(false)
            || tree.name(root) == Ok(names::character::ROOT_PART)
        {
            return Vec3::ZERO;
        }
        let middle = tree.get_vec3(root, Property::Position).unwrap_or_default();
        self.velocity(root) + self.angular_velocity(root).cross(at - middle)
    }

    /// Spins `id` on behalf of something that keeps turning it (a spinner),
    /// so for the next step it turns freely over what it rests on.
    pub fn drive_spin(&mut self, id: InstanceId, spin: Vec3) {
        self.set_angular_velocity(id, spin);
        self.driven.insert(id);
    }

    /// Lets `id` slide freely over what it rests on for the next step,
    /// because something else steers it (a vehicle seat).
    pub fn glide(&mut self, id: InstanceId) {
        self.driven.insert(id);
    }

    /// Every spinning part's angular velocity.
    pub fn angular_velocities(&self) -> &HashMap<InstanceId, Vec3> {
        &self.spins
    }

    /// Every moving part's velocity.
    pub fn velocities(&self) -> &HashMap<InstanceId, Vec3> {
        &self.velocities
    }

    /// Only touches of these parts are looked for from the next step on
    /// (both parts of a pair must be out of it to skip the pair). Without
    /// this every touch is found, which costs most of a step when many
    /// loose parts rest on each other and nothing listens.
    pub fn hear_touches(&mut self, parts: impl IntoIterator<Item = InstanceId>) {
        let mut list = std::mem::take(&mut self.heard_list.1);
        list.clear();
        list.extend(parts);
        if self.heard.is_some() && list == self.heard_list.0 {
            self.heard_list.1 = list;
            return;
        }
        let parts: HashSet<InstanceId> = list.iter().copied().collect();
        self.heard_list.1 = std::mem::replace(&mut self.heard_list.0, list);
        if let Some(old) = &self.heard {
            self.newly_heard.extend(parts.difference(old).copied());
        }
        self.heard = Some(parts);
    }

    /// Sets which parts are carried by welds (they act as anchored during a
    /// step) and which pairs of parts belong together and ignore each other.
    pub fn set_assemblies(
        &mut self,
        carried: impl IntoIterator<Item = InstanceId>,
        together: impl IntoIterator<Item = (InstanceId, InstanceId)>,
    ) {
        self.carried = carried.into_iter().collect();
        self.ignored = together.into_iter().map(|(a, b)| ordered(a, b)).collect();
        self.keep_assemblies();
    }

    /// Goes on with the assemblies last set.
    pub fn keep_assemblies(&mut self) {
        self.passing.clear();
        self.stopped.clear();
        let (carried, on_heads) = (&self.carried, &self.on_heads);
        let moves = |id: &InstanceId| !carried.contains(id) && !on_heads.contains(id);
        self.velocities.retain(|id, _| moves(id));
        self.spins.retain(|id, _| moves(id));
    }

    /// Sets the eyes and hats that sit on bodies' heads (a script's copy of
    /// a character, unanchored and held up by its joints): they have no
    /// joints of their own, so they are carried with the head instead of
    /// falling, and keep no speed.
    pub fn set_on_heads(&mut self, parts: impl IntoIterator<Item = InstanceId>) {
        let parts: HashSet<InstanceId> = parts.into_iter().collect();
        for id in &parts {
            self.velocities.remove(id);
            self.spins.remove(id);
        }
        self.on_heads = parts;
    }

    /// Says which parts are welded to which roots, and where on the root
    /// each sits, so a loose welded model moves as one solid body.
    pub fn set_welds(&mut self, welded: HashMap<InstanceId, (InstanceId, (Vec3, Quat))>) {
        self.welded = welded;
    }

    pub(crate) fn move_welds(
        &mut self,
        moved: impl IntoIterator<Item = (InstanceId, (InstanceId, (Vec3, Quat)))>,
    ) {
        self.welded.extend(moved);
    }

    pub fn jointed(&self) -> HashSet<InstanceId> {
        self.joints.iter().flat_map(|j| [j.part0, j.part1]).collect()
    }

    /// The pairs of parts that joints hold.
    pub(crate) fn joined_pairs(&self) -> impl Iterator<Item = (InstanceId, InstanceId)> + '_ {
        self.joints.iter().map(|j| (j.part0, j.part1))
    }

    /// Sets the joints (hinges, ropes, springs) between parts.
    pub fn set_joints(&mut self, joints: Vec<JointSpec>) {
        self.joints = joints;
    }

    /// Sets which held characters stand on which assembly (its root), and don't push it.
    pub(crate) fn set_riders(&mut self, riders: impl IntoIterator<Item = (InstanceId, InstanceId)>) {
        self.riders = riders.into_iter().collect();
    }

    /// Lets `a` and `b` pass through each other for the next step.
    pub fn pass_through(&mut self, a: InstanceId, b: InstanceId) {
        if a != b {
            self.passing.insert(ordered(a, b));
        }
    }

    /// Also holds `id` still for the next step, passing through `together`.
    pub fn carry(&mut self, id: InstanceId, together: &[InstanceId]) {
        self.velocities.remove(&id);
        self.spins.remove(&id);
        self.stopped.insert(id);
        for &other in together {
            self.passing.insert(ordered(id, other));
        }
    }

    /// Whether `id` is held still by something else this step (a weld or a hinge).
    pub fn is_carried(&self, id: InstanceId) -> bool {
        self.carried.contains(&id) || self.on_heads.contains(&id) || self.stopped.contains(&id)
    }

    fn ignores(&self, a: InstanceId, b: InstanceId) -> bool {
        together(&self.ignored, &self.passing, a, b) || self.groups.apart(a, b)
    }

    /// Sets which collision groups pass through each other: pairs of group
    /// names (in any order).
    pub fn set_collision_rules(&mut self, apart: impl IntoIterator<Item = (String, String)>) {
        self.rules_changed |= self.groups.set(apart);
    }

    /// Keeps `id` where it is for the next step (something else moved it
    /// there), while it still touches what it overlaps.
    pub fn hold(&mut self, id: InstanceId) {
        self.wake(id);
        self.held.insert(id);
    }

    /// Works out what a character moved by its own player's computer is on
    /// or in. It is held here, so the step never looks at that itself, and
    /// without this it would always seem to be falling.
    pub(crate) fn feel_ground(&mut self, tree: &InstanceTree, model: InstanceId, root: InstanceId) {
        let (Some(pos), Some(size)) =
            (tree.get_vec3(root, Property::Position), tree.get_vec3(root, Property::Size))
        else {
            return;
        };
        let wet = self.water_at(tree, pos);
        let legs = if tree.get_bool(root, Property::CanCollide) == Some(false) {
            hip_height(tree, root)
        } else {
            hip_raised(tree, root, size)
        };
        // Where it stands arrives rounded, a little late and between steps.
        const SLACK: f32 = 0.35;
        let down = Vec3::new(0.0, -(size.y * 0.5 + legs + SLACK), 0.0);
        let (x, z) = (size.x * 0.4, size.z * 0.4);
        let keep = |id: InstanceId| {
            tree.get_bool(id, Property::CanCollide) != Some(false)
                && !tree.is_descendant_of(id, model).unwrap_or(false)
        };
        let rising = self.velocity(root).y > 10.0;
        let grounded = !rising
            && [(0.0, 0.0), (x, z), (-x, z), (x, -z), (-x, -z)]
                .into_iter()
                .any(|(x, z)| self.raycast(tree, pos + Vec3::new(x, 0.0, z), down, keep).is_some());
        let reach = Vec3::new(1.5, 2.5, 1.5);
        let climbing = !grounded
            && (-2.0..40.0).contains(&self.velocity(root).y)
            && self
                .climbable_near(tree, pos - reach, pos + reach)
                .is_some_and(|(_, top)| top.y > pos.y - reach.y);
        for (set, on) in
            [(&mut self.grounded, grounded), (&mut self.wet, wet), (&mut self.climbing, climbing)]
        {
            if on {
                set.insert(root);
            } else {
                set.remove(&root);
            }
        }
    }

    /// Whether `id` is holding on to something it climbs.
    pub fn is_climbing(&self, id: InstanceId) -> bool {
        self.climbing.contains(&id)
    }

    /// Holds `id` on to (or lets it go of) something it climbs.
    pub fn set_climbing(&mut self, id: InstanceId, climbing: bool) {
        if climbing {
            self.climbing.insert(id);
        } else {
            self.climbing.remove(&id);
        }
    }

    /// Brings where the parts are up to date for [`raycast`](Self::raycast).
    pub(crate) fn look_again(&self, tree: &InstanceTree) {
        self.index.borrow_mut().refresh(tree);
    }

    pub fn raycast(
        &self,
        tree: &InstanceTree,
        origin: Vec3,
        direction: Vec3,
        keep: impl Fn(InstanceId) -> bool,
    ) -> Option<playlibre_instance::geometry::RayHit> {
        playlibre_instance::geometry::raycast_indexed(tree, &self.index.borrow(), origin, direction, keep)
    }

    /// The box (low and high corners) of a climbable part, a truss, that
    /// overlaps the box from `lo` to `hi`, if there is one.
    pub fn climbable_near(&self, tree: &InstanceTree, lo: Vec3, hi: Vec3) -> Option<(Vec3, Vec3)> {
        let near = self.index.borrow().marked_near(lo, hi);
        near.into_iter()
            .filter(|part| is_truss(tree, *part))
            .filter_map(|part| playlibre_instance::geometry::Region::of_part(tree, part))
            .map(|region| region.bounds())
            .find(|(a, b)| {
                a.x <= hi.x && b.x >= lo.x && a.y <= hi.y && b.y >= lo.y && a.z <= hi.z && b.z >= lo.z
            })
    }

    /// Whether `id` was in terrain water during the last step.
    pub fn is_in_water(&self, id: InstanceId) -> bool {
        self.wet.contains(&id)
    }

    /// Whether `p` is in terrain water or in a water part.
    pub fn water_at(&self, tree: &InstanceTree, p: Vec3) -> bool {
        if tree.terrain().and_then(|t| tree.voxels(t).ok()).is_some_and(|v| v.water_at(p)) {
            return true;
        }
        let point = playlibre_instance::geometry::Region::Ball { center: p, radius: 0.0 };
        self.index
            .borrow()
            .marked_near(p, p)
            .into_iter()
            .filter(|part| is_water(tree, *part))
            .filter_map(|part| playlibre_instance::geometry::Region::of_part(tree, part))
            .any(|region| region.overlaps(point))
    }

    fn mark_wet(&self, tree: &InstanceTree, bodies: &mut [Body]) {
        for body in bodies.iter_mut().filter(|b| !b.anchored && !b.held) {
            if self.water_at(tree, body.pos) {
                body.water = Some(tree.name(body.id) != Ok(names::character::ROOT_PART));
            }
        }
    }

    pub(crate) fn floor_of(
        &self,
        root: InstanceId,
        find: impl FnOnce() -> playlibre_instance::Material,
    ) -> playlibre_instance::Material {
        if let Some((at, m)) = self.floors.borrow().get(&root)
            && *at == self.ticks
        {
            return *m;
        }
        let m = find();
        self.floors.borrow_mut().insert(root, (self.ticks, m));
        m
    }

    /// Whether `id` ended the last step resting on something.
    pub fn is_grounded(&self, id: InstanceId) -> bool {
        self.grounded.contains(&id) || (self.asleep(id) && self.rest.get(&id).is_some_and(|r| r.grounded))
    }

    fn collect_bodies(
        &self,
        tree: &InstanceTree,
        parts: &[InstanceId],
        dt: f32,
        gravity: f32,
        everything: bool,
    ) -> Vec<Body> {
        let ears = self.ears(tree, parts);
        let mut bodies = self.part_bodies(tree, parts, ears.as_deref());
        // Loose things in water float (or, for characters, hang there).
        self.mark_wet(tree, &mut bodies);
        self.add_terrain(tree, &mut bodies, dt, gravity, everything);
        bodies
    }

    /// `bodies` after a tick, for touches: loose parts the tick moved or
    /// put to sleep are read again, and terrain is found near everything.
    fn recollect_bodies(&self, tree: &InstanceTree, bodies: Vec<Body>, dt: f32, gravity: f32) -> Vec<Body> {
        let terrain = tree.terrain();
        let mut again = Vec::new();
        let mut out = Vec::with_capacity(bodies.len());
        // Where a body can be now, whichever way it turned.
        let room = |body: &Body| {
            let pos = self.blends.get(&body.id).filter(|_| body.sim).map_or(body.pos, |b| b.after.0);
            let r = body.half.length() + (pos - body.pos).length() + 1.0;
            (body.pos - Vec3::new(r, r, r), body.pos + Vec3::new(r, r, r))
        };
        // With few parts heard, loose ones away from all of those are left out.
        let listeners: Option<Vec<(Vec3, Vec3)>> =
            self.heard.as_ref().filter(|h| terrain.is_none_or(|t| !h.contains(&t))).and_then(|heard| {
                let found: Vec<_> =
                    bodies.iter().filter(|b| heard.contains(&b.id)).take(FEW_BOXES + 1).map(room).collect();
                (found.len() <= FEW_BOXES).then_some(found)
            });
        let alone = |body: &Body| {
            let (lo, hi) = room(body);
            listeners.as_ref().is_some_and(|all| {
                !all.iter().any(|(a, b)| {
                    lo.x <= b.x && a.x <= hi.x && lo.y <= b.y && a.y <= hi.y && lo.z <= b.z && a.z <= hi.z
                })
            })
        };
        for body in bodies {
            if Some(body.id) == terrain {
                continue;
            }
            if body.sim && (self.blends.contains_key(&body.id) || self.asleep(body.id)) {
                if again.last() != Some(&body.id) && !alone(&body) {
                    again.push(body.id);
                }
                continue;
            }
            out.push(body);
        }
        let mut redone = self.part_bodies(tree, &again, None);
        self.mark_wet(tree, &mut redone);
        out.append(&mut redone);
        self.add_terrain(tree, &mut out, dt, gravity, true);
        out
    }

    /// Terrain cells near anything that moves, as boxes (runs of cells merged).
    /// Only near characters, unless `everything` (for touches).
    fn add_terrain(
        &self,
        tree: &InstanceTree,
        bodies: &mut Vec<Body>,
        dt: f32,
        gravity: f32,
        everything: bool,
    ) {
        let Some(terrain) = tree.terrain() else { return };
        let Ok(voxels) = tree.voxels(terrain) else { return };
        if voxels.is_empty() {
            return;
        }
        let mut seen = HashSet::new();
        let mut found = Vec::new();
        for body in bodies.iter().filter(|b| !b.anchored && (everything || !b.sim)) {
            let v = self.velocity(body.id);
            let reach = (v.length() + gravity.abs() * dt) * dt + TERRAIN_STEP + 1.0;
            let r = Vec3::new(reach, reach, reach);
            for (lo, hi) in voxels.boxes_in(body.min() - r, body.max() + r) {
                let key = (lo.x.to_bits(), lo.y.to_bits(), lo.z.to_bits(), hi.x.to_bits());
                if seen.insert(key) {
                    found.push(Body {
                        id: terrain,
                        pos: (lo + hi) * 0.5,
                        half: (hi - lo) * 0.5,
                        anchored: true,
                        held: false,
                        can_collide: true,
                        collider: Collider::Aabb,
                        climb: TERRAIN_STEP,
                        water: None,
                        sim: false,
                        asleep: false,
                        hip: 0.0,
                        slope: GENTLE,
                        walks: false,
                    });
                }
            }
        }
        bodies.extend(found);
    }

    /// The parts worth simulating: everything that moves, and the anchored
    /// parts near something that moves. A big map's thousands of anchored
    /// parts far from every mover can't touch anything this step.
    /// Whether `id` is a loose part asleep (at rest, left out of steps).
    fn asleep(&self, id: InstanceId) -> bool {
        // A welded group sleeps and wakes as one, as its root does.
        if self.rest.is_empty() {
            return false;
        }
        let root = self.welded.get(&id).map_or(id, |(r, _)| *r);
        self.rest.get(&root).is_some_and(|r| r.still >= SLEEP_STEPS)
    }

    /// A loose part settling, moved a hair by the solver: it wakes nothing.
    fn settling(&self, id: InstanceId) -> bool {
        self.velocity(id).length() < REST_SPEED && self.spins.get(&id).is_none_or(|v| v.length() < REST_SPEED)
    }

    fn only_ticked(&self, tree: &InstanceTree, id: InstanceId) -> bool {
        let Some(pos) = tree.get_vec3(id, Property::Position) else { return false };
        self.blends.get(&id).is_some_and(|b| b.after.0 == pos)
            || self.walked_to.is_some_and(|(own, at)| own == id && at == pos)
    }

    /// Wakes `id`'s welded group (something pushed it).
    fn wake(&mut self, id: InstanceId) {
        let root = self.welded.get(&id).map_or(id, |(r, _)| *r);
        if let Some(r) = self.rest.get_mut(&root) {
            r.still = 0;
        }
    }

    /// A hash of the terrain under and round `pos` (a part `r` studs
    /// across), to tell when it is dug out from under a sleeping part.
    fn terrain_print(voxels: Option<&playlibre_instance::voxels::Voxels>, pos: Vec3, r: f32) -> u64 {
        use playlibre_instance::voxels::{CHUNK, cell_at};
        let Some(voxels) = voxels.filter(|v| !v.is_empty()) else { return 0 };
        let below = playlibre_instance::voxels::CELL;
        let (lo, hi) = (cell_at(pos - Vec3::new(r, r + below, r)), cell_at(pos + Vec3::new(r, r, r)));
        let chunk =
            |c: (i32, i32, i32)| (c.0.div_euclid(CHUNK), c.1.div_euclid(CHUNK), c.2.div_euclid(CHUNK));
        // Added up, as the chunks come in any order.
        let mut print = 0u64;
        for key in voxels.chunks_between(chunk(lo), chunk(hi)) {
            let place = [key.0, key.1, key.2]
                .into_iter()
                .fold(1u64, |h, v| (h ^ u64::from(v as u32)).wrapping_mul(0x100_0000_01b3));
            print = print
                .wrapping_add((voxels.chunk_fingerprint(key) ^ place).wrapping_mul(0x9e37_79b9_7f4a_7c15));
        }
        print
    }

    /// Wakes sleeping parts that something else moved or pushed (a script
    /// set where they are or how fast they go), and now and then all of
    /// them.
    fn wake_moved(&mut self, tree: &InstanceTree) {
        // A few each step, in turn, so they don't all wake at once.
        self.since_wake_all = (self.since_wake_all + 1) % WAKE_ALL_STEPS;
        let (epoch, moved) = tree.moved_since(self.moved_read.1);
        let stirred = std::mem::take(&mut self.stirred);
        // Parts that touch nothing (belt items, effects) wake nothing however
        // many move: thousands of them each frame woke every sleeping part.
        let sleepers = self.rest.values().filter(|r| r.still >= SLEEP_STEPS).count();
        let asleep = sleepers > 0;
        let (turns, turn) = wake_turn(sleepers, self.since_wake_all);
        let bounds = |id: InstanceId, grow: f32| {
            let pos = tree.get_vec3(id, Property::Position)?;
            let r = tree.get_vec3(id, Property::Size)?.length() * 0.5 + grow;
            Some((pos - Vec3::new(r, r, r), pos + Vec3::new(r, r, r)))
        };
        if asleep && self.sleep_grid.dirty {
            let grid = &mut self.sleep_grid;
            grid.cells.clear();
            grid.huge.clear();
            grid.span = None;
            grid.dirty = false;
            for (id, r) in self.rest.iter_mut().filter(|(_, r)| r.still >= SLEEP_STEPS) {
                r.listed = true;
                let Some((lo, hi)) = bounds(*id, 0.0) else { continue };
                grid.span =
                    Some(grid.span.map_or((lo, hi), |(a, b)| (l(g(a).min(g(lo))), l(g(b).max(g(hi))))));
                let (a, b) = (sleep_cell(lo), sleep_cell(hi));
                if cells_between(a, b) > 512 {
                    grid.huge.push((*id, lo, hi));
                    continue;
                }
                for x in a.0..=b.0 {
                    for y in a.1..=b.1 {
                        for z in a.2..=b.2 {
                            grid.cells.entry((x, y, z)).or_default().push((*id, lo, hi));
                        }
                    }
                }
            }
        }
        let span = self.sleep_grid.span;
        let near = |id: InstanceId| {
            let (Some((lo, hi)), Some((a, b))) = (bounds(id, 1.0), span) else { return true };
            lo.x <= b.x && a.x <= hi.x && lo.y <= b.y && a.y <= hi.y && lo.z <= b.z && a.z <= hi.z
        };
        let moved: Vec<InstanceId> = moved
            .iter()
            .chain(&stirred)
            .take(if asleep { usize::MAX } else { 0 })
            .copied()
            .filter(|id| match self.rest.get(id) {
                Some(r) => r.still >= SLEEP_STEPS || !self.settling(*id),
                None => match tree.is_destroyed(*id) {
                    Ok(false) => {
                        tree.get_bool(*id, Property::CanCollide) != Some(false)
                            && near(*id)
                            && !(self.settling(*id) && self.only_ticked(tree, *id))
                    }
                    _ => !(self.settling(*id) && self.only_ticked(tree, *id)),
                },
            })
            .collect();
        let gravity = tree.get_number(tree.workspace(), Property::Gravity).map_or(GRAVITY, |g| g as f32);
        let regravitied = self.gravity.replace(gravity).is_some_and(|g| g != gravity);
        let all = epoch != self.moved_read.0
            || moved.len() > 16384
            || regravitied
            || std::mem::take(&mut self.rules_changed);
        let mut woken = Vec::new();
        if !all && asleep {
            let grid = &self.sleep_grid;
            let mut seen = HashSet::new();
            for id in &moved {
                if !seen.insert(*id) {
                    continue;
                }
                // Moved, turned, resized, unanchored or destroyed by
                // something else: it wakes, and so does what is round it.
                if let Some(r) = self.rest.get(id).filter(|r| r.still >= SLEEP_STEPS) {
                    let changed = tree.is_destroyed(*id).unwrap_or(true)
                        || tree.get_bool(*id, Property::Anchored) != Some(false)
                        || tree
                            .get_vec3(*id, Property::Position)
                            .is_none_or(|p| (p - r.pos).length() > STILL_MOVE)
                        || tree.get_vec3(*id, Property::Orientation).is_none_or(|o| turned(o, r.orientation));
                    if !changed {
                        continue;
                    }
                    woken.push(*id);
                }
                let Some((lo, hi)) = bounds(*id, 1.0) else { continue };
                let meets = |(s, slo, shi): &&Sleeper| {
                    *s != *id
                        && slo.x <= hi.x
                        && lo.x <= shi.x
                        && slo.y <= hi.y
                        && lo.y <= shi.y
                        && slo.z <= hi.z
                        && lo.z <= shi.z
                };
                woken.extend(grid.huge.iter().filter(meets).map(|(s, ..)| *s));
                let (a, b) = (sleep_cell(lo), sleep_cell(hi));
                if cells_between(a, b) > 512 {
                    // Something huge moved or went: each sleeping part is looked at.
                    for list in grid.cells.values() {
                        woken.extend(list.iter().filter(meets).map(|(s, ..)| *s));
                    }
                    continue;
                }
                for x in a.0..=b.0 {
                    for y in a.1..=b.1 {
                        for z in a.2..=b.2 {
                            if let Some(list) = grid.cells.get(&(x, y, z)) {
                                woken.extend(list.iter().filter(meets).map(|(s, ..)| *s));
                            }
                        }
                    }
                }
            }
        }
        self.moved_read = (tree.moved_epoch(), tree.moved_len());
        // The terrain changed: those it was dug out from under wake.
        let voxels = tree.terrain().and_then(|t| tree.voxels(t).ok());
        let version = voxels.map_or(0, |v| v.version());
        let terrain_changed = version != self.terrain_version;
        self.terrain_version = version;
        woken.extend(self.held.iter().copied());
        woken.extend(self.joints.iter().flat_map(|j| [j.part0, j.part1]));
        let woken: HashSet<InstanceId> = woken.into_iter().collect();
        let mut wake = Vec::new();
        self.rest.retain(|id, r| {
            if r.still < SLEEP_STEPS {
                return tree.exists(*id) && !tree.is_destroyed(*id).unwrap_or(true);
            }
            let check = all || terrain_changed;
            let (pos, orientation) = if check || woken.contains(id) {
                let (Some(pos), Some(orientation)) =
                    (tree.get_vec3(*id, Property::Position), tree.get_vec3(*id, Property::Orientation))
                else {
                    return false;
                };
                (pos, orientation)
            } else {
                (r.pos, r.orientation)
            };
            if woken.contains(id)
                || all
                || (terrain_changed && {
                    let size = tree.get_vec3(*id, Property::Size).unwrap_or_default();
                    Self::terrain_print(voxels, pos, size.length() * 0.5) != r.terrain
                })
            {
                r.still = 0;
                r.listed = false;
                r.pos = pos;
                r.orientation = orientation;
                wake.push(*id);
            } else if turn == Some((id.to_bits() % u64::from(turns)) as u32) {
                match self.leans.get(id) {
                    Some(leans) => {
                        let same = leans.iter().all(|was| {
                            lean(tree, was.0).as_ref() == Some(was)
                                && (was.0 == *id || !together(&self.ignored, &self.passing, *id, was.0))
                        });
                        if !same {
                            r.still = 0;
                            r.listed = false;
                            wake.push(*id);
                        }
                    }
                    None => r.still = SLEEP_STEPS - PEEK_STEPS,
                }
            }
            true
        });
        if self.leans.len() > self.rest.len() {
            let rest = &self.rest;
            self.leans.retain(|id, _| rest.contains_key(id));
        }
        // (A part of a welded group wakes the whole group.)
        for id in wake {
            self.wake(id);
        }
    }

    fn wake_sails(&mut self, tree: &InstanceTree) {
        let sails: Vec<InstanceId> = {
            let mut index = self.index.borrow_mut();
            index.refresh(tree);
            index.loose().filter(|id| self.asleep(*id) && is_sail(tree, *id)).collect()
        };
        for id in sails {
            self.wake(id);
        }
    }

    /// Wakes sleeping parts that something moving is about to run into, so
    /// they get pushed instead of standing like a wall.
    fn wake_in_the_way(&mut self, tree: &InstanceTree, parts: &[InstanceId]) {
        if self.rest.is_empty() {
            return;
        }
        let (sleepers, awake): (Vec<InstanceId>, Vec<InstanceId>) = parts
            .iter()
            .copied()
            .filter(|id| tree.get_bool(*id, Property::Anchored) == Some(false))
            .partition(|id| self.asleep(*id));
        if sleepers.is_empty() {
            return;
        }
        let bounds = |id: InstanceId, grow: f32| {
            let pos = tree.get_vec3(id, Property::Position)?;
            let r = tree.get_vec3(id, Property::Size)?.length() * 0.5 + grow;
            Some((pos - Vec3::new(r, r, r), pos + Vec3::new(r, r, r)))
        };
        let fast: Vec<(Vec3, Vec3)> = awake
            .into_iter()
            .filter_map(|id| {
                let root = self.welded.get(&id).map_or(id, |(r, _)| *r);
                let speed = self.velocity(root).length();
                (speed > REST_SPEED || self.held.contains(&id))
                    .then(|| bounds(id, speed * 0.1 + 0.5))
                    .flatten()
            })
            .collect();
        for id in sleepers {
            let Some((lo, hi)) = bounds(id, 0.0) else { continue };
            if fast.iter().any(|(a, b)| {
                lo.x <= b.x && a.x <= hi.x && lo.y <= b.y && a.y <= hi.y && lo.z <= b.z && a.z <= hi.z
            }) {
                self.wake(id);
            }
        }
    }

    /// Notes which loose parts moved this step: those that didn't for long
    /// enough fall asleep.
    fn note_rest(&mut self, tree: &InstanceTree, bodies: &[Body]) {
        let voxels = tree.terrain().and_then(|t| tree.voxels(t).ok());
        // (Welded groups stay awake for now: their parts are put back on
        // their root after each step, which a sleeping root would upset.)
        let mut roots: HashSet<InstanceId> = self.welded.values().map(|(r, _)| *r).collect();
        // Nor do parts joined by hinges, ropes or springs.
        roots.extend(self.joints.iter().flat_map(|j| [j.part0, j.part1]));
        let mut last = None;
        for body in bodies
            .iter()
            .filter(|b| b.sim && !b.held && !roots.contains(&b.id) && !self.welded.contains_key(&b.id))
        {
            // (A part that is several bodies has them in a row.)
            if last.replace(body.id) == Some(body.id) {
                continue;
            }
            let Some((pos, orientation)) = tree.pose(body.id) else { continue };
            let fast = self.velocity(body.id).length() > REST_SPEED
                || self.spins.get(&body.id).is_some_and(|v| v.length() > REST_SPEED);
            let grounded = self.grounded.contains(&body.id);
            let r = self.rest.entry(body.id).or_insert(Rest {
                pos,
                orientation,
                still: 0,
                grounded,
                terrain: 0,
                listed: false,
            });
            r.grounded = grounded;
            // A sleeper having its turn to wake is a new body to the solver,
            // which often nudges it off what it rests on at first: only how
            // far it went counts then, or it would be up five times as long.
            let nudged = r.listed && r.still == SLEEP_STEPS - PEEK_STEPS;
            if (fast && !nudged) || (pos - r.pos).length() > STILL_MOVE || turned(orientation, r.orientation)
            {
                *r = Rest { pos, orientation, still: 0, grounded, terrain: 0, listed: false };
            } else {
                r.still = (r.still + 1).min(SLEEP_STEPS);
                if r.still == SLEEP_STEPS {
                    let leans =
                        self.rigid.touching(body.id).filter(|(on, terrain)| !on.is_empty() || *terrain);
                    let leans = leans.and_then(|(on, _)| {
                        std::iter::once(body.id)
                            .chain(on)
                            .map(|id| lean(tree, id))
                            .collect::<Option<Vec<_>>>()
                    });
                    match leans {
                        Some(leans) => self.leans.insert(body.id, leans),
                        None => self.leans.remove(&body.id),
                    };
                    self.sleep_grid.dirty |= !r.listed;
                    self.velocities.remove(&body.id);
                    self.spins.remove(&body.id);
                    let size = tree.get_vec3(body.id, Property::Size).unwrap_or_default();
                    r.terrain = Self::terrain_print(voxels, pos, size.length() * 0.5);
                }
            }
        }
    }

    fn parts_near_movers(&self, tree: &InstanceTree) -> Vec<InstanceId> {
        let mut index = self.index.borrow_mut();
        index.refresh(tree);
        if index.len() < NEAR_MOVERS_MIN {
            return tree.descendants_of_class(tree.workspace(), ClassKind::Part);
        }
        let reach = |id: InstanceId| tree.get_vec3(id, Property::Size).map_or(0.0, |s| s.length() * 0.5);
        let movers: Vec<InstanceId> = index
            .loose()
            .filter(|id| !self.is_carried(*id) && !self.asleep(*id))
            .chain(self.held.iter().copied())
            .collect();
        // Each mover's box, grown by how far it could get in a slow frame
        // and a margin; the index looks every cell they cover up once.
        let boxes: Vec<(Vec3, Vec3)> = movers
            .iter()
            .filter_map(|id| {
                let pos = tree.get_vec3(*id, Property::Position)?;
                let hip = self.hips.get(id).copied().unwrap_or(0.0);
                let r = reach(*id) + hip + self.velocity(*id).length() * 0.1 + MOVER_MARGIN;
                Some((pos - Vec3::new(r, r, r), pos + Vec3::new(r, r, r)))
            })
            .collect();
        // The index finds whole cells of parts, and those too big for cells
        // wherever they are. With few movers, those out of reach of all of
        // them are dropped before anything more is read of them.
        // (Anchored parts only, and not what moves without a box here:
        // a weld's parts, which are found by their root's cells.)
        let mut within = Vec::new();
        if boxes.len() <= FEW_BOXES && !index.is_empty() {
            within.extend_from_slice(&boxes);
            within.extend(self.welded.keys().filter(|id| index.is_loose(**id)).filter_map(|id| {
                let pos = tree.get_vec3(*id, Property::Position)?;
                let r = reach(*id) + MOVER_MARGIN;
                Some((pos - Vec3::new(r, r, r), pos + Vec3::new(r, r, r)))
            }));
        }
        let few = !within.is_empty() && within.len() <= FEW_BOXES;
        let mut out = index.near_boxes_of(&boxes, few.then_some(within.as_slice()));
        if few {
            out.retain(|id| {
                let Some(PropertyValue::Vec3(pos)) = tree.peek(*id, Property::Position) else {
                    return false;
                };
                let r = index.reach(*id).unwrap_or_else(|| reach(*id));
                let near = within.iter().any(|(lo, hi)| {
                    pos.x + r >= lo.x
                        && pos.x - r <= hi.x
                        && pos.y + r >= lo.y
                        && pos.y - r <= hi.y
                        && pos.z + r >= lo.z
                        && pos.z - r <= hi.z
                });
                near || index.is_loose(*id)
            });
        }
        // In tree order, so steps don't depend on hashing. (What moves was
        // nearly always found with the rest.)
        let found = out.len();
        let missing = |id: &InstanceId| out.binary_search_by_key(&id.to_bits(), |o| o.to_bits()).is_err();
        // What a joint holds is needed however far away it is.
        let jointed = self.joints.iter().flat_map(|j| [j.part0, j.part1]).filter(|id| index.contains(*id));
        let more: Vec<InstanceId> =
            movers.iter().chain(&self.held).copied().chain(jointed).filter(missing).collect();
        out.extend(more);
        if out.len() > found {
            out.sort_unstable_by_key(|id| id.to_bits());
            out.dedup();
        }
        out
    }

    /// The boxes round the moving parts whose touches are heard, as
    /// [`parts_near_movers`](Self::parts_near_movers) makes them. `None`
    /// when every touch is, or there are too many to be worth comparing with.
    fn ears(&self, tree: &InstanceTree, parts: &[InstanceId]) -> Option<Vec<(Vec3, Vec3)>> {
        let heard = self.heard.as_ref()?;
        let mut boxes = Vec::new();
        for id in parts.iter().filter(|id| heard.contains(*id)) {
            let still = tree.get_bool(*id, Property::Anchored) != Some(false)
                || self.is_carried(*id)
                || self.asleep(*id);
            if still && !self.held.contains(id) {
                continue;
            }
            if boxes.len() == FEW_BOXES {
                return None;
            }
            let pos = tree.get_vec3(*id, Property::Position)?;
            let hip = self.hips.get(id).copied().unwrap_or_else(|| hip_height(tree, *id));
            let size = tree.get_vec3(*id, Property::Size)?.length() * 0.5;
            let r = size + hip + self.velocity(*id).length() * 0.1 + MOVER_MARGIN;
            boxes.push((pos - Vec3::new(r, r, r), pos + Vec3::new(r, r, r)));
        }
        Some(boxes)
    }

    /// The bodies of `parts`. With `ears`, those that can't collide or be
    /// moved, and are out of reach of anything heard, are left out.
    fn part_bodies(
        &self,
        tree: &InstanceTree,
        parts: &[InstanceId],
        ears: Option<&[(Vec3, Vec3)]>,
    ) -> Vec<Body> {
        let mut out = Vec::with_capacity(parts.len());
        let jointed = if ears.is_some() { self.jointed() } else { HashSet::new() };
        let unheard = |id: InstanceId, size: Vec3| {
            let (Some(ears), Some(heard)) = (ears, &self.heard) else { return false };
            let root = self.welded.get(&id).map(|(r, _)| *r);
            if heard.contains(&id)
                || self.held.contains(&id)
                || jointed.contains(&id)
                || root.is_some_and(|r| tree.name(r) != Ok(names::character::ROOT_PART))
            {
                return false;
            }
            let Some(pos) = tree.get_vec3(id, Property::Position) else { return false };
            let r = size.length() * 0.5;
            !ears.iter().any(|(lo, hi)| {
                pos.x + r >= lo.x
                    && pos.x - r <= hi.x
                    && pos.y + r >= lo.y
                    && pos.y - r <= hi.y
                    && pos.z + r >= lo.z
                    && pos.z - r <= hi.z
            })
        };
        for &id in parts {
            let Some(size) = tree.get_vec3(id, Property::Size) else { continue };
            let Some(anchored) = tree.get_bool(id, Property::Anchored) else { continue };
            // A sleeping part stands still like an anchored one until woken.
            let asleep = !anchored && self.asleep(id);
            let anchored = anchored || asleep || self.is_carried(id);
            if anchored && tree.get_bool(id, Property::CanCollide) == Some(false) && unheard(id, size) {
                continue;
            }
            let shape = tree.part_shape(id);
            let orientation = tree.get_vec3(id, Property::Orientation).unwrap_or_default();
            let held = self.held.contains(&id);
            let character = tree.name(id) == Ok(names::character::ROOT_PART);
            let sim = !anchored && !held && !character;
            let Some(pos) = tree.get_vec3(id, Property::Position) else { continue };
            let Some(can_collide) = tree.get_bool(id, Property::CanCollide) else { continue };
            if !character && let Some(mesh) = mesh_shape(tree, id) {
                let pieces = mesh_bodies(pos, size, orientation, mesh, sim || held);
                if !pieces.is_empty() {
                    out.extend(pieces.into_iter().map(|(pos, half, collider)| Body {
                        id,
                        pos,
                        half,
                        anchored,
                        held,
                        can_collide,
                        collider,
                        climb: STEP_HEIGHT,
                        water: None,
                        sim,
                        asleep,
                        hip: 0.0,
                        slope: GENTLE,
                        walks: false,
                    }));
                    continue;
                }
            }
            let (mut half, collider) = if character && !anchored {
                // Characters stay upright, whichever way they face.
                (size * 0.5, Collider::Aabb)
            } else {
                collider_for(size, shape, orientation)
            };
            // A humanoid stands on its legs even when its root doesn't
            // collide (the reference platform floats it at its hip height).
            let found = if character { humanoid_of(tree, id) } else { None };
            let hip = if character && !anchored && !can_collide && !held {
                self.hips.get(&id).copied().unwrap_or_else(|| hip_height_by(tree, id, found))
            } else if character && !anchored && !held {
                hip_raised_by(tree, found, size)
            } else {
                0.0
            };
            let mut pos = pos;
            if hip > 0.0 {
                pos.y -= hip * 0.5;
                half.y += hip * 0.5;
            }
            out.push(Body {
                id,
                pos,
                half,
                anchored,
                held,
                can_collide: can_collide || hip > 0.0,
                collider,
                climb: STEP_HEIGHT,
                water: None,
                sim,
                asleep,
                hip,
                slope: max_slope(tree, found.map(|f| f.1)),
                walks: !anchored && !held && walks(tree, found.map(|f| f.1)),
            });
        }
        out
    }

    /// What each part is to the rigid-body simulation this step.
    fn specs(&self, tree: &InstanceTree, bodies: &[Body]) -> Vec<rigid::Spec> {
        let dynamic: HashSet<InstanceId> =
            bodies.iter().filter(|b| b.sim && !self.is_carried(b.id)).map(|b| b.id).collect();
        let mut specs = Vec::with_capacity(bodies.len());
        let mut last = None;
        let terrain = tree.terrain();
        // Parts a joint holds need a body there, whatever they are.
        let jointed: HashSet<InstanceId> = self.joints.iter().flat_map(|j| [j.part0, j.part1]).collect();
        let fluid = fluid_forces_on(tree);
        for body in bodies {
            let id = body.id;
            // A part with a model is several bodies in a row here, but one part there.
            if last.replace(id) == Some(id) {
                continue;
            }
            if Some(id) == terrain {
                continue;
            }
            let Some(size) = tree.get_vec3(id, Property::Size) else { continue };
            let shape = tree.part_shape(id);
            let character = !body.anchored && !body.sim && !body.held;
            let orientation = tree.get_vec3(id, Property::Orientation).unwrap_or_default();
            let orientation = if character { Vec3::ZERO } else { orientation };
            let tree_anchored =
                body.asleep || (body.anchored && tree.get_bool(id, Property::Anchored) != Some(false));
            let role = if tree_anchored {
                rigid::Role::Fixed
            } else if let Some((root, offset)) = self.welded.get(&id).filter(|(r, _)| dynamic.contains(r)) {
                rigid::Role::Member { root: *root, offset: *offset }
            } else if dynamic.contains(&id) {
                rigid::Role::Dynamic
            } else {
                rigid::Role::Kinematic
            };
            // A part that doesn't collide and isn't moved by the solver
            // (a character's limbs, a decoration) would only be a sensor
            // there, and nothing reads sensors: touches are found here.
            // Leaving it out spares the solver moving it every step.
            if !body.can_collide
                && body.water.is_none()
                && matches!(role, rigid::Role::Fixed | rigid::Role::Kinematic)
                && !jointed.contains(&id)
            {
                continue;
            }
            // What it's made of; characters keep a body that walks the same on anything.
            let made_of = if character {
                playlibre_instance::physical::Physical::of_material(playlibre_instance::Material::Plastic)
            } else {
                playlibre_instance::physical::of_part(tree, id)
            };
            let weightless = matches!(role, rigid::Role::Member { .. })
                && playlibre_instance::physical::massless(tree, id);
            let belt = matches!(role, rigid::Role::Fixed | rigid::Role::Kinematic)
                .then(|| self.belt_of(tree, id))
                .flatten()
                .filter(|_| !character && !body.asleep);
            let made_of = playlibre_instance::physical::Physical {
                elasticity: if character { 0.1 } else { bounce(made_of.elasticity) },
                ..made_of
            };
            // Characters reach a little further sideways, to shove what they walk into.
            let size = if character {
                let size = Vec3::new(size.x, body.half.y * 2.0, size.z);
                size + Vec3::new(2.0 * SHOVE_REACH, 0.0, 2.0 * SHOVE_REACH)
            } else {
                size
            };
            let pos = match body.collider {
                Collider::Convex { centre, .. } => l(centre),
                _ => body.pos,
            };
            // A part a script sent off to NaN or forever (or sized so) is left
            // out of the physics engine, whose shape tests break on such
            // numbers; one too big is held to a size they still handle.
            let finite = |v: Vec3| v.x.is_finite() && v.y.is_finite() && v.z.is_finite();
            if !finite(pos) || !finite(size) || pos.length() > MOST_PHYSICS_REACH {
                continue;
            }
            let size = Vec3::new(
                size.x.clamp(0.0, MOST_PHYSICS_SIZE),
                size.y.clamp(0.0, MOST_PHYSICS_SIZE),
                size.z.clamp(0.0, MOST_PHYSICS_SIZE),
            );
            specs.push(rigid::Spec {
                id,
                role,
                pos,
                orientation,
                size,
                shape: if character { PartShape::Block } else { shape },
                mesh: if character { None } else { mesh_shape(tree, id) },
                can_collide: body.can_collide,
                floats: body.water,
                density: if weightless { 0.0 } else { made_of.density },
                friction: {
                    let root = self.welded.get(&id).map_or(id, |(r, _)| *r);
                    if self.driven.contains(&root) { rigid::GLIDES } else { made_of.friction }
                },
                elasticity: made_of.elasticity,
                weights: (made_of.friction_weight, made_of.elasticity_weight),
                belt,
                sail: !character && is_sail(tree, id),
                fluid: fluid && !character && tree.extra_bool(id, "EnableFluidForces") != Some(false),
            });
        }
        specs
    }

    /// Whether a [`step`](Self::step) of `dt` seconds would run a tick. At
    /// high frame rates most don't, and what is only for the tick (which
    /// parts are carried, movers) needn't be worked out then.
    pub(crate) fn tick_due(&self, dt: f32) -> bool {
        let dt = if dt.is_finite() { dt.max(0.0) } else { 0.0 };
        self.behind + dt + TICK_SLACK >= TICK
    }

    /// Advances the simulation by `dt` seconds, in whole [`TICK`]s: the
    /// time left over waits for the next call. Touches, ends of touches and
    /// fallen parts are gathered from every tick run.
    pub fn step(&mut self, tree: &mut InstanceTree, dt: f32) -> StepResult {
        if dt.is_finite() && dt > 0.0 {
            self.behind += dt;
        }
        let mut result = StepResult::default();
        let mut seen = (HashSet::new(), HashSet::new(), HashSet::new());
        let due = ticks_in(self.behind);
        self.walk(tree, if dt.is_finite() { dt } else { 0.0 }, due > 0);
        let mut left = due;
        while left > 0 {
            let n = left.min(MOST_JOINED);
            left -= n;
            let dt = n as f32 * TICK;
            self.behind = (self.behind - dt).max(0.0);
            // Walking characters slow on the ground once a frame, after the
            // frame's last tick (they are steered once a frame too).
            let slowing = if left == 0 { due as f32 * TICK } else { 0.0 };
            let one = self.tick(tree, dt, slowing);
            // A pair that touched and let go again within one frame still
            // fires both, in that order.
            result.touches.extend(one.touches.into_iter().filter(|p| seen.0.insert(*p)));
            result.untouches.extend(one.untouches.into_iter().filter(|p| seen.1.insert(*p)));
            result.fell.extend(one.fell.into_iter().filter(|id| seen.2.insert(*id)));
        }
        if due == MOST_TICKS {
            // Too far behind to catch up: let the rest go.
            self.behind = self.behind.min(TICK - TICK_SLACK * 2.0);
        }
        self.held.clear();
        self.driven.clear();
        self.walked = None;
        result
    }

    /// Sets the root of the character played on this computer (see `own`).
    pub fn set_own(&mut self, root: Option<InstanceId>) {
        self.own = root;
        if self.walked_to.is_some_and(|(id, _)| Some(id) != root) {
            self.walked_to = None;
        }
    }

    /// Walks the character played here on by `dt` seconds, whether or not a
    /// tick is due. Everything else is where the last tick left it.
    fn walk(&mut self, tree: &mut InstanceTree, dt: f32, tick: bool) {
        let Some(id) = self.own else { return };
        if tree.name(id) != Ok(names::character::ROOT_PART)
            || tree.get_bool(id, Property::Anchored) != Some(false)
            || self.held.contains(&id)
            || self.is_carried(id)
        {
            self.walked_to = None;
            return;
        }
        self.walked = Some(id);
        let v = self.velocity(id);
        let sinks = self.standing.get(&id).is_some_and(|(_, sink)| *sink > 0.0);
        if !tick && v == Vec3::ZERO && !sinks && self.grounded.contains(&id) {
            return; // Standing still: ticks see whether the ground is still there.
        }
        let gravity = tree.get_number(tree.workspace(), Property::Gravity).map_or(GRAVITY, |g| g as f32);
        let mut left = dt.min(MOST_TICKS as f32 * TICK);
        while left > TICK_SLACK {
            let h = left.min(MOST_JOINED as f32 * TICK);
            left -= h;
            self.walk_once(tree, id, h, gravity);
        }
        self.walked_to = tree.get_vec3(id, Property::Position).map(|at| (id, at));
    }

    fn walk_once(&mut self, tree: &mut InstanceTree, id: InstanceId, h: f32, gravity: f32) {
        let Some(mut own) = self.part_bodies(tree, &[id], None).pop() else { return };
        if own.hip > 0.0 {
            self.hips.entry(id).or_insert(own.hip);
        }
        if self.water_at(tree, own.pos) {
            own.water = Some(false);
        }
        let v = self.velocity(id);
        let far = (v.length() + gravity.abs() * h) * h + WALK_ROOM;
        let (lo, hi) = (own.min() - Vec3::new(far, far, far), own.max() + Vec3::new(far, far, far));
        let mut parts = {
            let mut index = self.index.borrow_mut();
            index.refresh(tree);
            index.near_boxes_of(&[(lo, hi)], Some(&[(lo, hi)]))
        };
        parts.retain(|p| *p != id && tree.get_bool(*p, Property::CanCollide) == Some(true));
        parts.sort_unstable_by_key(|p| p.to_bits());
        // (Other characters collide although their roots may not.)
        let others: Vec<InstanceId> =
            self.hips.keys().copied().filter(|p| *p != id && tree.exists(*p) && !parts.contains(p)).collect();
        parts.extend(others);
        let mut bodies = vec![own];
        bodies.extend(self.part_bodies(tree, &parts, None));
        self.add_terrain(tree, &mut bodies, h, gravity, false);
        // Only this character moves now.
        for body in &mut bodies[1..] {
            body.anchored = true;
        }
        self.groups.refresh(tree, bodies.iter().map(|b| b.id));
        let mut near = vec![Vec::new(); bodies.len()];
        near[0] = (1..bodies.len())
            .filter(|&i| {
                let (a, b) = (bodies[i].min(), bodies[i].max());
                a.x <= hi.x && b.x >= lo.x && a.y <= hi.y && b.y >= lo.y && a.z <= hi.z && b.z >= lo.z
            })
            .collect();
        let ground =
            tree.terrain().and_then(|t| Some((t, tree.voxels(t).ok()?))).filter(|(_, v)| !v.is_empty());
        let was_grounded: HashSet<InstanceId> = self.grounded.take(&id).into_iter().collect();
        if own.water.is_some() {
            self.wet.insert(id);
        } else {
            self.wet.remove(&id);
        }
        self.walked = None;
        self.integrate(&mut bodies, &near, h, h, gravity, ground, &was_grounded);
        self.walked = Some(id);
        let own = &bodies[0];
        let pos = Vec3::new(own.pos.x, own.pos.y + own.hip * 0.5, own.pos.z);
        if tree.get_vec3(id, Property::Position) != Some(pos) {
            let _ = tree.set(id, Property::Position, PropertyValue::Vec3(pos));
        }
        self.grounds.remove(&id);
        let stood = self.standing.remove_entry(&id).into_iter().collect();
        self.note_grounds(tree, &stood, gravity * h);
    }

    /// How many seconds the next [`step`](Self::step) of `dt` will simulate.
    pub fn due(&self, dt: f32) -> f32 {
        let dt = if dt.is_finite() { dt.max(0.0) } else { 0.0 };
        ticks_in(self.behind + dt) as f32 * TICK
    }

    /// How far (0 to 1) the time not yet simulated is into the next tick:
    /// how much of the way from [`Blend::before`] to [`Blend::after`] to draw.
    pub fn blend_amount(&self) -> f32 {
        (self.behind / TICK).clamp(0.0, 1.0)
    }

    /// What the last tick moved, for drawing between ticks.
    pub fn blends(&self) -> &HashMap<InstanceId, Blend> {
        &self.blends
    }

    /// How to draw the character `id` the player steers. It is where its
    /// last step left it, and goes on the way it is going until the next.
    pub fn steered(&self, id: InstanceId) -> Option<Blend> {
        let Some((_, at)) = self.walked_to.filter(|(own, _)| *own == id) else {
            return self.blends.get(&id).copied();
        };
        let v = self.velocity(id);
        let gone = self.behind.clamp(0.0, TICK);
        (v != Vec3::ZERO).then(|| Blend {
            before: (at - v * gone, Quat::IDENTITY),
            after: (at + v * (TICK - gone), Quat::IDENTITY),
        })
    }

    /// Everything to draw between ticks, with where it really is.
    pub fn drawn_between(&self) -> impl Iterator<Item = (InstanceId, Vec3, Blend)> + '_ {
        let own = self.walked_to.and_then(|(id, at)| Some((id, at, self.steered(id)?)));
        let others = self.blends.iter().map(|(id, b)| (*id, b.after.0, *b));
        others.filter(move |(id, ..)| own.is_none_or(|o| o.0 != *id)).chain(own)
    }

    /// Draws `rider`, a character sitting on `seat`, along with it between
    /// ticks. Call once both are where this step leaves them.
    pub fn ride(&mut self, tree: &InstanceTree, rider: InstanceId, seat: InstanceId) {
        let root = self.welded.get(&seat).map_or(seat, |(r, _)| *r);
        let Some(blend) = self.blends.get(&root).copied() else { return };
        let Some((pos, orientation)) = tree.pose(rider) else { return };
        let turn = orientation_quat(orientation);
        if self.blends.get(&rider).is_some_and(|b| b.after == (pos, turn)) {
            return;
        }
        let back = blend.before.1 * blend.after.1.inverse();
        let before = g(blend.before.0) + back * (g(pos) - g(blend.after.0));
        self.blends.insert(rider, Blend { before: (l(before), back * turn), after: (pos, turn) });
    }

    /// Parts welded to `root`, which go wherever it goes.
    pub fn welded_to(&self) -> impl Iterator<Item = (InstanceId, InstanceId)> + '_ {
        self.welded.iter().map(|(member, (root, _))| (*member, *root))
    }

    /// How far from where it is a part is drawn this frame (a part between
    /// ticks is drawn part of the way from its last place): for a camera
    /// following it.
    pub fn shown_offset(&self, tree: &InstanceTree, id: InstanceId) -> Vec3 {
        let Some(b) = self.blends.get(&id) else { return Vec3::ZERO };
        if tree.get_vec3(id, Property::Position) != Some(b.after.0) {
            return Vec3::ZERO; // moved since by something else
        }
        let (pos, _) = b.at(self.blend_amount());
        pos - b.after.0
    }

    /// Notes what characters stand on and how fast it goes along. `stood` is
    /// what they stood on before, and `fall` how much faster falling gets.
    fn note_grounds(
        &mut self,
        tree: &InstanceTree,
        stood: &HashMap<InstanceId, (InstanceId, f32)>,
        fall: f32,
    ) {
        for (id, part, fell) in std::mem::take(&mut self.stood_on) {
            let Some(at) = tree.get_vec3(id, Property::Position) else { continue };
            let v = self.surface_velocity(tree, part, at);
            // No faster than falling would.
            let most = stood.get(&id).map_or(0.0, |(_, sink)| *sink).max(fell) + fall;
            let sink = if self.belt_of(tree, part).is_some() { 0.0 } else { -v.y };
            self.standing.insert(id, (part, sink.min(most).max(0.0)));
            if v.x != 0.0 || v.z != 0.0 {
                self.grounds.insert(id, v);
            }
        }
    }

    /// One tick of `dt` seconds.
    fn tick(&mut self, tree: &mut InstanceTree, dt: f32, slowing: f32) -> StepResult {
        self.blends.clear();
        self.ticks += 1;
        let ticks = self.ticks;
        self.floors.get_mut().retain(|_, (at, _)| *at + 1 >= ticks);
        let mut clock = web_time::Instant::now();
        let mut lap = || {
            let now = web_time::Instant::now();
            let took = (now - clock).as_secs_f64();
            clock = now;
            took
        };
        let gravity = tree.get_number(tree.workspace(), Property::Gravity).map_or(GRAVITY, |g| g as f32);
        // Which parts are near anything that moves: found once a step (the
        // touch check after the move reuses it; nothing moves far in a step).
        self.wake_moved(tree);
        let wind = crate::wind::global_wind(tree);
        if wind != Vec3::ZERO {
            self.wake_sails(tree);
        }
        let parts = self.parts_near_movers(tree);
        self.wake_in_the_way(tree, &parts);
        let mut bodies = self.collect_bodies(tree, &parts, dt, gravity, false);
        let mut gather = lap();
        self.groups.refresh(tree, bodies.iter().map(|b| b.id));
        let fallen_height = fallen_parts_height(tree);
        let mut live = std::mem::take(&mut self.ids);
        live.clear();
        live.extend(bodies.iter().map(|b| b.id));
        self.velocities.retain(|id, _| live.contains(id));
        self.spins.retain(|id, _| live.contains(id));
        self.climbing.retain(|id| live.contains(id));
        self.hips.retain(|id, _| live.contains(id));
        self.ids = live;
        for body in bodies.iter().filter(|b| b.hip > 0.0) {
            self.hips.entry(body.id).or_insert(body.hip);
        }
        // An anchored part let go of keeps the velocity it was given.
        for body in bodies.iter().filter(|b| b.sim) {
            if self.velocities.contains_key(&body.id) {
                continue;
            }
            for (name, spin) in [(names::BELT, false), (names::BELT_SPIN, true)] {
                if let Ok(Some(PropertyValue::Vec3(v))) = tree.get_extra(body.id, name) {
                    let _ = tree.set_extra(body.id, name, None);
                    if spin {
                        self.spins.insert(body.id, v)
                    } else {
                        self.velocities.insert(body.id, v)
                    };
                }
            }
        }
        let was_grounded = std::mem::take(&mut self.grounded);
        self.grounded.extend(self.walked.filter(|w| was_grounded.contains(w)));
        self.wet = bodies.iter().filter(|b| b.water.is_some()).map(|b| b.id).collect();

        // Characters first, against the world as it stands.
        lap();
        // (Only walking characters use this: loose parts go to the solver.)
        let mut broad = std::mem::take(&mut self.broad);
        self.broadphase(&mut broad, &bodies, dt, gravity, true, None);
        let mut broadphase = lap();
        let ground =
            tree.terrain().and_then(|t| Some((t, tree.voxels(t).ok()?))).filter(|(_, v)| !v.is_empty());
        self.integrate(&mut bodies, &broad.near, dt, slowing, gravity, ground, &was_grounded);
        self.broad = broad;

        // Then everything loose, shoved by where the characters went.
        let characters = lap();
        let specs = self.specs(tree, &bodies);
        let voxels = tree.terrain().and_then(|t| tree.voxels(t).ok());
        let moved = self.rigid.step(
            tree,
            &specs,
            (&self.ignored, &self.passing),
            &self.riders,
            &self.groups,
            &mut self.velocities,
            &mut self.spins,
            voxels,
            &self.joints,
            gravity,
            (wind, crate::wind::air_density(tree)),
            dt,
        );

        let loose = lap();
        let mut result = StepResult::default();
        for body in &bodies {
            if body.anchored || body.held || body.sim {
                continue;
            }
            let pos = Vec3::new(body.pos.x, body.pos.y + body.hip * 0.5, body.pos.z);
            if self.walked != Some(body.id)
                && let Some(was) = tree.get_vec3(body.id, Property::Position)
                && was != pos
            {
                let turn =
                    orientation_quat(tree.get_vec3(body.id, Property::Orientation).unwrap_or_default());
                self.blends.insert(body.id, Blend { before: (was, turn), after: (pos, turn) });
                let _ = tree.set(body.id, Property::Position, PropertyValue::Vec3(pos));
            }
            if pos.y < fallen_height {
                result.fell.push(body.id);
            }
        }
        let walked = self.walked;
        self.grounds.retain(|id, _| Some(*id) == walked);
        let mut stood = std::mem::take(&mut self.standing);
        self.standing.extend(walked.and_then(|id| stood.remove_entry(&id)));
        self.note_grounds(tree, &stood, gravity * dt);
        for m in &moved {
            if self.rigid.is_grounded(m.id) {
                self.grounded.insert(m.id);
            }
            let was = tree.pose(m.id);
            if let Some((pos, orientation)) = was
                && (pos != m.pos || orientation != m.orientation)
            {
                self.blends.insert(m.id, Blend { before: (pos, m.turns.0), after: (m.pos, m.turns.1) });
            }
            if was.is_some() {
                let _ = tree.set_pose(m.id, m.pos, m.orientation);
            }
            if m.pos.y < fallen_height {
                result.fell.push(m.id);
            }
        }

        self.note_rest(tree, &bodies);

        // Touch detection, where everything is now: only pairs where something can move.
        lap();
        let heard = |id: InstanceId| self.heard.as_ref().is_none_or(|h| h.contains(&id));
        let mut bodies = if self.heard.as_ref().is_some_and(|h| h.is_empty()) {
            let mut bodies = bodies;
            bodies.retain(|b| !b.anchored);
            bodies
        } else {
            self.recollect_bodies(tree, bodies, dt, gravity)
        };
        // Welded parts move with their root, so they touch things too.
        for body in bodies.iter_mut().filter(|b| b.anchored && !b.asleep) {
            if heard(body.id)
                && let Some((root, _)) = self.welded.get(&body.id)
                && tree.get_bool(*root, Property::Anchored) == Some(false)
                && !self.asleep(*root)
            {
                (body.anchored, body.held) = (false, true);
            }
        }
        let own_body = |a: InstanceId, b: InstanceId| {
            [(a, b), (b, a)].into_iter().any(|(rider, part)| {
                self.welded.get(&rider).is_some_and(|(root, _)| {
                    tree.name(*root) == Ok(names::character::ROOT_PART)
                        && tree.parent(*root).is_ok_and(|model| {
                            model.is_some_and(|m| tree.is_descendant_of(part, m).unwrap_or(false))
                        })
                })
            })
        };
        let by_group = tree.extra_bool(tree.workspace(), "TouchesUseCollisionGroups") == Some(true);
        gather += lap();
        let mut current = std::mem::take(&mut self.spare_contacts);
        current.clear();
        if self.heard.as_ref().is_none_or(|h| !h.is_empty()) {
            let mut broad = std::mem::take(&mut self.broad);
            self.broadphase(&mut broad, &bodies, dt, gravity, false, self.heard.as_ref());
            let near = &broad.near;
            broadphase += lap();
            for (i, a) in bodies.iter().enumerate() {
                if a.anchored {
                    continue;
                }
                let a_heard = heard(a.id);
                for &j in &near[i] {
                    let b = &bodies[j];
                    if (j < i && !b.anchored) || !(a_heard || heard(b.id)) {
                        continue; // a moving pair is checked once, from the lower index
                    }
                    if together(&self.ignored, &self.passing, a.id, b.id)
                        || (by_group && self.groups.apart(a.id, b.id))
                    {
                        continue;
                    }
                    if touching(a, b) && !own_body(a.id, b.id) {
                        current.insert(ordered(a.id, b.id));
                    }
                }
            }
            self.broad = broad;
        }
        let touch_time = lap();
        let t = &mut self.timing;
        t.steps += 1;
        t.gather += gather;
        t.broadphase += broadphase;
        t.characters += characters;
        t.loose += loose;
        t.touches += touch_time;
        t.bodies += bodies.len() as u64;
        t.movers += bodies.iter().filter(|b| !b.anchored).count() as u64;
        let mut touches: Vec<_> = current
            .difference(&self.contacts)
            .filter(|(a, b)| !self.newly_heard.contains(a) && !self.newly_heard.contains(b))
            .copied()
            .collect();
        self.newly_heard.clear();
        touches.sort();
        result.touches = touches;
        // Pairs nothing looked at this step (a sleeping part on the floor)
        // still touch.
        let mut looked = std::mem::take(&mut self.ids);
        looked.clear();
        if !self.contacts.is_empty() {
            looked.extend(bodies.iter().filter(|b| !b.anchored).map(|b| b.id));
        }
        for pair in &self.contacts {
            if !looked.contains(&pair.0)
                && !looked.contains(&pair.1)
                && tree.exists(pair.0)
                && tree.exists(pair.1)
                && !tree.is_destroyed(pair.0).unwrap_or(true)
                && !tree.is_destroyed(pair.1).unwrap_or(true)
                && (self.asleep(pair.0) || self.asleep(pair.1))
            {
                current.insert(*pair);
            }
        }
        let mut untouches: Vec<_> = self.contacts.difference(&current).copied().collect();
        untouches.sort();
        result.untouches = untouches;
        self.ids = looked;
        self.spare_contacts = std::mem::replace(&mut self.contacts, current);
        result
    }

    /// For each moving body, the bodies it could meet during a step of `dt`
    /// seconds, in index order. Small worlds check everything; bigger ones
    /// put boxes (grown by how far they can move) in a grid of cells and
    /// only compare boxes that share a cell. Huge boxes, like a baseplate,
    /// are compared with everything instead of filling thousands of cells.
    /// For each mover, the bodies whose boxes could meet it this step
    /// (empty for anchored bodies). With `walkers_only`, only walking
    /// characters get theirs; other movers' lists are left empty.
    fn broadphase(
        &self,
        broad: &mut Broad,
        bodies: &[Body],
        dt: f32,
        gravity: f32,
        walkers_only: bool,
        heard: Option<&HashSet<InstanceId>>,
    ) {
        let n = bodies.len();
        let Broad { near, grown, movers, listened, sides, hits, seen, found } = broad;
        near.truncate(n);
        near.iter_mut().for_each(Vec::clear);
        near.resize_with(n, Vec::new);
        if n <= BROADPHASE_MIN {
            for (i, list) in near.iter_mut().enumerate() {
                if !bodies[i].anchored {
                    list.extend((0..n).filter(|j| *j != i));
                }
            }
            return;
        }
        // Each box grown by the most it could move this step.
        grown.clear();
        grown.extend(bodies.iter().map(|b| {
            // Walkers go through what doesn't collide.
            if walkers_only && !b.can_collide && b.anchored {
                return NOWHERE;
            }
            let reach = if b.anchored || !walkers_only {
                TOUCH_MARGIN + EPS
            } else {
                let v = self.velocity(b.id);
                (v.length() + gravity.abs() * dt) * dt + STEP_HEIGHT + TOUCH_MARGIN + 1.0
            };
            let r = Vec3::new(reach, reach, reach);
            (b.min() - r, b.max() + r)
        }));
        // Two grids: small boxes in fine cells, big ones (floors, walls) in
        // coarse cells, and only the giant ones (a baseplate) are checked
        // against everything. A map with hundreds of big floor parts would
        // otherwise compare every mover with every one of them.
        // Only movers go in the grids (fine cells for small ones, coarse
        // cells as well for big boxes to find them by); every box then looks
        // up the movers in its own cells. Most boxes are anchored and never
        // need a cell of their own, and a map with hundreds of big floor
        // parts doesn't compare every mover with every one of them.
        movers.clear();
        movers.extend(
            (0..n).filter(|i| !bodies[*i].anchored && !(walkers_only && (bodies[*i].sim || bodies[*i].held))),
        );
        if movers.is_empty() {
            return;
        }
        let is_heard = |i: usize| heard.is_none_or(|h| h.contains(&bodies[i].id));
        let meet = |a: &(Vec3, Vec3), b: &(Vec3, Vec3)| {
            a.0.x <= b.1.x
                && b.0.x <= a.1.x
                && a.0.y <= b.1.y
                && b.0.y <= a.1.y
                && a.0.z <= b.1.z
                && b.0.z <= a.1.z
        };
        listened.clear();
        listened.extend((0..n).filter(|&j| heard.is_some() && is_heard(j)));
        let hearing = movers.iter().filter(|m| is_heard(**m)).count();
        if hearing * n + (movers.len() - hearing) * listened.len() <= FEW_PAIRS {
            let side: [fn(&(Vec3, Vec3)) -> f32; 6] =
                [|b| b.0.x, |b| b.0.y, |b| b.0.z, |b| b.1.x, |b| b.1.y, |b| b.1.z];
            for (list, side) in sides.iter_mut().zip(side) {
                list.clear();
                list.extend(grown.iter().map(side));
            }
            hits.clear();
            hits.resize(n, 0);
            for &m in movers.iter() {
                let a = grown[m];
                if !is_heard(m) {
                    near[m].extend(listened.iter().copied().filter(|&j| meet(&a, &grown[j])));
                    continue;
                }
                meeting(&a, sides, hits);
                hits[m] = 0;
                // (Eight at a time: nearly all are misses.)
                for (k, eight) in hits.chunks(8).enumerate() {
                    if eight.iter().fold(0, |any, hit| any | hit) != 0 {
                        near[m].extend((0..eight.len()).filter(|i| eight[*i] != 0).map(|i| k * 8 + i));
                    }
                }
            }
            return;
        }
        let all = Grid::of(grown, movers.iter().copied());
        // A box nothing hears only needs the movers that are heard.
        let some = heard.map(|_| Grid::of(grown, movers.iter().copied().filter(|&m| is_heard(m))));
        // The last box each mover was found for, so one spanning several
        // cells is looked at once (cheaper than sorting the finds).
        seen.clear();
        seen.resize(n, usize::MAX);
        for j in 0..n {
            let grid = match &some {
                Some(some) if !is_heard(j) => some,
                _ => &all,
            };
            if grid.movers.len() <= FEW_MOVERS {
                // (Cheaper than the cells for a walking character or two.)
                for &m in &grid.movers {
                    if m != j && meet(&grown[m], &grown[j]) {
                        near[m].push(j);
                    }
                }
                continue;
            }
            if grown[j] == NOWHERE {
                continue;
            }
            let (lo, hi) = grown[j];
            found.clear();
            found.extend_from_slice(&grid.giant);
            let (a, b, cells) = span(lo, hi, CELL);
            let (cells_of, a, b) = if cells <= MAX_CELLS {
                found.extend_from_slice(&grid.big);
                (&grid.fine, a, b)
            } else {
                let (a, b, cells) = span(lo, hi, COARSE_CELL);
                if cells > MAX_CELLS {
                    // A giant box (a baseplate): every mover is a candidate.
                    for &m in grid.movers.iter().filter(|m| **m != j) {
                        if meet(&grown[m], &grown[j]) {
                            near[m].push(j);
                        }
                    }
                    continue;
                }
                (&grid.coarse, a, b)
            };
            for x in a.0..=b.0 {
                for y in a.1..=b.1 {
                    for z in a.2..=b.2 {
                        if let Some(list) = cells_of.get(&(x, y, z)) {
                            found.extend_from_slice(list);
                        }
                    }
                }
            }
            for &m in found.iter() {
                if m != j && seen[m] != j && meet(&grown[m], &grown[j]) {
                    near[m].push(j);
                }
                seen[m] = j;
            }
        }
        // Each list is in order with no repeats: boxes were taken in order,
        // each at most once for every mover.
    }

    /// Whether `body` (standing in for `bodies[i]`) would be inside
    /// something solid above its feet.
    fn blocked(
        &self,
        bodies: &[Body],
        near: &[usize],
        i: usize,
        body: &Body,
        terrain: Option<InstanceId>,
    ) -> bool {
        near.iter().any(|&j| {
            let other = &bodies[j];
            j != i
                && Some(other.id) != terrain
                && other.can_collide
                && other.max().y > body.min().y + EPS
                && overlaps(body, other, -EPS)
                && !self.ignores(body.id, other.id)
                && (other.collider == Collider::Aabb
                    || penetration(body, other, 0.0).is_some_and(|(_, d)| d > EPS))
        })
    }

    /// Moves the walking bodies (characters) on by `h` seconds. On smooth
    /// terrain (`ground`: the terrain and its cells) they walk up and down
    /// the slopes it is drawn with, not the steps of its cells.
    #[allow(clippy::too_many_arguments)]
    fn integrate(
        &mut self,
        bodies: &mut [Body],
        near: &[Vec<usize>],
        h: f32,
        slowing: f32,
        gravity: f32,
        ground: Option<(InstanceId, &playlibre_instance::voxels::Voxels)>,
        was_grounded: &HashSet<InstanceId>,
    ) {
        // Where smooth ground is under a body, if it's on terrain.
        let ground_under = |body: &Body| {
            let (_, voxels) = ground?;
            voxels.ground_height(body.pos.x, body.pos.z, body.min().y)
        };
        // A cell of terrain as a body standing at `under` meets it: a step
        // up to the next cell is cut down to the slope there.
        let terrain_box = |other: Body, under: Option<f32>| -> Option<Body> {
            let (Some((terrain, _)), Some(top)) = (ground, under) else { return Some(other) };
            if other.id != terrain || other.max().y <= top || other.max().y > top + TERRAIN_STEP {
                return Some(other);
            }
            let bottom = other.min().y;
            if top <= bottom + EPS {
                return None;
            }
            let mut cut = other;
            cut.pos.y = (top + bottom) * 0.5;
            cut.half.y = (top - bottom) * 0.5;
            Some(cut)
        };
        for i in 0..bodies.len() {
            let id = bodies[i].id;
            if bodies[i].anchored || bodies[i].held || bodies[i].sim || self.walked == Some(id) {
                continue;
            }
            let mut v = self.velocity(id);
            let before = v.y;
            match bodies[i].water {
                None if self.climbing.contains(&id) => {}
                None => v.y -= gravity * h,
                Some(floats) => {
                    if floats {
                        v.y += gravity * 0.3 * h;
                    }
                    // Water slows everything down.
                    v = v * (1.0 - 3.0 * h).max(0.0);
                }
            }
            // How far up a steep slope it gets this tick: as far as it walks.
            let mut climb = ((v.x * v.x + v.z * v.z).sqrt() + v.y.abs() + gravity * h) * h;
            let mut grounded = false;
            // Standing on a part (not terrain): no keeping to the terrain under it.
            let mut on_part = false;
            let mut stands_on = None;

            // Move one axis at a time (Y first, so standing on the floor
            // never blocks walking), pushing out of anything solid.
            for ax in [1, 0, 2] {
                // Rising and falling keep to the exact curve, so a jump
                // gets as high as it should.
                let mut speed = if ax == 1 && before != 0.0 && bodies[i].water.is_none() {
                    (before + v.y) * 0.5
                } else {
                    axis(v, ax)
                };
                let reach = (axis(bodies[i].half, ax) * 1.8).max(0.25);
                let pieces = ((speed * h).abs() / reach).ceil().clamp(1.0, 32.0) as usize;
                for _ in 0..pieces {
                    let delta = speed * h / pieces as f32;
                    if delta == 0.0 {
                        break;
                    }
                    let mut pos = bodies[i].pos;
                    let moved = axis(pos, ax) + delta;
                    set_axis(&mut pos, ax, moved);
                    bodies[i].pos = pos;
                    if !bodies[i].can_collide {
                        continue;
                    }
                    let under = ground_under(&bodies[i]);
                    for &j in &near[i] {
                        if i == j || !bodies[j].can_collide || bodies[j].collider != Collider::Aabb {
                            continue;
                        }
                        let Some(other) = terrain_box(bodies[j], under) else { continue };
                        if !overlaps(&bodies[i], &other, -EPS) || self.ignores(bodies[i].id, other.id) {
                            continue;
                        }
                        // Walk up small ledges (like the top of a ramp) instead of stopping.
                        let rise = other.max().y - bodies[i].min().y;
                        if ax != 1 && rise > 0.0 && rise <= other.climb {
                            let mut lifted = bodies[i];
                            lifted.pos.y += rise + EPS;
                            if !self.blocked(bodies, &near[i], i, &lifted, ground.map(|(t, _)| t)) {
                                bodies[i].pos = lifted.pos;
                                continue;
                            }
                        }
                        let half = axis(bodies[i].half, ax);
                        let mut pos = bodies[i].pos;
                        if delta > 0.0 {
                            let edge = axis(other.min(), ax) - half;
                            set_axis(&mut pos, ax, edge);
                        } else {
                            let edge = axis(other.max(), ax) + half;
                            set_axis(&mut pos, ax, edge);
                            if ax == 1 {
                                grounded = true;
                                on_part |= ground.is_none_or(|(terrain, _)| other.id != terrain);
                                stands_on = Some(other.id);
                            }
                        }
                        bodies[i].pos = pos;
                        set_axis(&mut v, ax, 0.0);
                        speed = 0.0;
                    }
                }
            }

            if !grounded
                && bodies[i].walks
                && bodies[i].can_collide
                && v.y <= 0.0
                && was_grounded.contains(&id)
                && !self.climbing.contains(&id)
            {
                let reach = Vec3::new(v.x, 0.0, v.z).length() * h * 1.5 + 0.05;
                let reach = reach + self.standing.get(&id).map_or(0.0, |(_, sink)| sink * h * 1.5);
                let mut lowered = bodies[i];
                lowered.pos.y -= reach;
                let mut top: Option<(f32, InstanceId)> = None;
                let mut tilted = false;
                for &j in &near[i] {
                    let other = bodies[j];
                    if i == j
                        || !other.can_collide
                        || !overlaps(&lowered, &other, -EPS)
                        || self.ignores(id, other.id)
                        || ground.is_some_and(|(terrain, _)| other.id == terrain)
                    {
                        continue;
                    }
                    if other.collider == Collider::Aabb {
                        let y = other.max().y;
                        if y <= bodies[i].min().y + EPS && top.is_none_or(|(t, _)| y > t) {
                            top = Some((y, other.id));
                        }
                    } else if penetration(&lowered, &other, 0.0).is_some_and(|(n, _)| n.y > bodies[i].slope) {
                        tilted = true;
                    }
                }
                let height = bodies[i].pos.y;
                if let Some((y, part)) = top {
                    stands_on = Some(part);
                    bodies[i].pos.y = y + bodies[i].half.y;
                    v.y = 0.0;
                    grounded = true;
                    on_part = true;
                } else if tilted {
                    bodies[i].pos = lowered.pos;
                    v.y = 0.0;
                }
                // What it was lowered by here it may climb again.
                climb += height - bodies[i].pos.y;
            }

            // Then push out of tilted and round shapes along the shortest way.
            if bodies[i].can_collide {
                for _ in 0..3 {
                    let mut pushed = false;
                    for &j in &near[i] {
                        let other = bodies[j];
                        if i == j
                            || !other.can_collide
                            || other.collider == Collider::Aabb
                            || !overlaps(&bodies[i], &other, -EPS)
                            || self.ignores(bodies[i].id, other.id)
                        {
                            continue;
                        }
                        let Some((n, depth)) = penetration(&bodies[i], &other, 0.0) else { continue };
                        if depth <= EPS {
                            continue;
                        }
                        pushed = true;
                        let mut pos = g(bodies[i].pos);
                        let mut vel = g(v);
                        let rise = other.max().y - bodies[i].min().y;
                        if n.y <= bodies[i].slope && rise > 0.0 && rise <= other.climb {
                            let mut lifted = bodies[i];
                            lifted.pos.y += rise + EPS;
                            if penetration(&lifted, &other, 0.0).is_none_or(|(_, d)| d <= EPS)
                                && !self.blocked(bodies, &near[i], i, &lifted, ground.map(|(t, _)| t))
                            {
                                bodies[i].pos = lifted.pos;
                                vel.y = vel.y.max(0.0);
                                v = l(vel);
                                grounded = true;
                                on_part = true;
                                stands_on = Some(other.id);
                                continue;
                            }
                        }
                        let slope = bodies[i].slope;
                        if n.y > slope {
                            // Standing on a gentle slope: lift straight up so we don't slide.
                            let lift = (depth / n.y).min(depth * 2.0);
                            let up = if n.y > GENTLE { lift } else { (depth / n.y).min(climb.max(0.0)) };
                            pos.y += up;
                            if n.y <= GENTLE {
                                // A steep one: only so far up, and what is
                                // left of the step doesn't happen.
                                climb -= up;
                                let out = GVec3::new(n.x, 0.0, n.z);
                                pos += out * ((depth - up * n.y).max(0.0) / out.length_squared());
                            }
                            vel.y = vel.y.max(0.0);
                            grounded = true;
                            on_part = true;
                            stands_on = Some(other.id);
                        } else {
                            pos += n * depth;
                            let into = vel.dot(n);
                            if into < 0.0 {
                                vel -= n * into;
                            }
                            if n.y > slope.min(0.3) {
                                on_part = true;
                            }
                        }
                        bodies[i].pos = l(pos);
                        v = l(vel);
                    }
                    if !pushed {
                        break;
                    }
                }
            }

            // Walking up or down a terrain slope: stay on it instead of
            // stepping up or off at every cell.
            if !on_part
                && v.y <= 0.0
                && bodies[i].can_collide
                && (grounded || was_grounded.contains(&id))
                && let Some(top) = ground_under(&bodies[i])
            {
                let drop = bodies[i].min().y - top;
                if drop.abs() > EPS && drop.abs() <= TERRAIN_STEP {
                    bodies[i].pos.y -= drop;
                    v.y = 0.0;
                    grounded = true;
                }
            }

            if grounded {
                self.grounded.insert(id);
            }
            self.stood_on.extend(stands_on.map(|part| (id, part, -before)));
            if grounded && !bodies[i].walks {
                // Ground friction, once a frame so it's the same at any frame rate.
                let damp = (1.0 - 8.0 * slowing).max(0.0);
                v.x *= damp;
                v.z *= damp;
            }
            self.velocities.insert(id, v);
        }
    }
}

/// How much a part bounces in the simulation, for the reference platform's Elasticity:
/// up to plastic's 0.5, barely (as parts on the reference platform do), then more and
/// more, to all the way back up at 1.
fn bounce(elasticity: f32) -> f32 {
    let e = elasticity.clamp(0.0, 1.0);
    if e <= 0.5 { e * 0.2 } else { 0.1 + (e - 0.5) * 1.8 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_orientation_written_another_way_has_not_turned() {
        assert!(!turned(Vec3::new(0.0, 30.0, 0.0), Vec3::new(180.0, -150.0, 180.0)));
        assert!(!turned(Vec3::new(0.0, 0.0, 179.9), Vec3::new(0.0, 0.0, -179.9)));
        assert!(turned(Vec3::new(0.0, 30.0, 0.0), Vec3::new(0.0, 35.0, 0.0)));
    }

    #[test]
    fn each_sleeper_has_one_turn_to_wake_in_a_round() {
        for sleepers in [1, 180, 2_000, 5_000, 100_000] {
            let turns = wake_turn(sleepers, 0).0;
            let mut had: Vec<u32> =
                (0..WAKE_ALL_STEPS).filter_map(|step| wake_turn(sleepers, step).1).collect();
            had.sort_unstable();
            assert_eq!(had, (0..turns).collect::<Vec<_>>());
        }
        assert_eq!((wake_turn(180, 0).0, wake_turn(100_000, 0).0), (20, 600));
    }

    fn add_part(tree: &mut InstanceTree, name: &str, pos: Vec3, size: Vec3, anchored: bool) -> InstanceId {
        let id = tree.create(ClassKind::Part, name).unwrap();
        tree.set_parent(id, Some(tree.workspace())).unwrap();
        tree.set(id, Property::Position, PropertyValue::Vec3(pos)).unwrap();
        tree.set(id, Property::Size, PropertyValue::Vec3(size)).unwrap();
        tree.set(id, Property::Anchored, PropertyValue::Bool(anchored)).unwrap();
        id
    }

    #[test]
    fn falling_is_the_same_at_any_frame_rate() {
        let fall = |fps: f32| {
            let mut tree = InstanceTree::new();
            add_part(&mut tree, "Floor", Vec3::new(0.0, -1.0, 0.0), Vec3::new(40.0, 2.0, 40.0), true);
            let ball =
                add_part(&mut tree, "Crate", Vec3::new(0.0, 30.0, 0.0), Vec3::new(2.0, 2.0, 2.0), false);
            let mut physics = Physics::default();
            physics.set_velocity(ball, Vec3::new(6.0, 0.0, 0.0));
            let mut path = Vec::new();
            for frame in 1..=(fps as usize) {
                physics.step(&mut tree, 1.0 / fps);
                if frame % (fps as usize / 10) == 0 {
                    path.push(tree.get_vec3(ball, Property::Position).unwrap());
                }
            }
            path
        };
        let (slow, fast) = (fall(30.0), fall(240.0));
        assert_eq!(slow.len(), fast.len());
        for (a, b) in slow.iter().zip(&fast) {
            assert!((a.y - b.y).abs() < 1e-3 && (a.x - b.x).abs() < 1e-3, "{a:?} at 30 fps, {b:?} at 240");
        }
    }

    #[test]
    fn frames_between_ticks_are_drawn_part_of_the_way() {
        let mut tree = InstanceTree::new();
        let ball = add_part(&mut tree, "Crate", Vec3::new(0.0, 30.0, 0.0), Vec3::new(2.0, 2.0, 2.0), false);
        let mut physics = Physics::default();
        physics.step(&mut tree, TICK);
        let was = tree.get_vec3(ball, Property::Position).unwrap();
        // Half a tick: nothing simulated, drawn on its way.
        physics.step(&mut tree, TICK * 0.5);
        assert_eq!(tree.get_vec3(ball, Property::Position).unwrap(), was);
        assert!((physics.blend_amount() - 0.5).abs() < 1e-3);
        let blend = physics.blends()[&ball];
        assert_eq!(blend.after.0, was);
        let shown = physics.shown_offset(&tree, ball);
        assert!(shown.y > 0.0, "drawn a little above where it is, as it falls: {shown:?}");
        // The other half: one more tick.
        physics.step(&mut tree, TICK * 0.5);
        assert!(tree.get_vec3(ball, Property::Position).unwrap().y < was.y);
        assert!(physics.blend_amount() < 1e-3);
        // A frame of a whole second runs only a few ticks, not sixty.
        physics.take_timing();
        physics.step(&mut tree, 1.0);
        assert_eq!(physics.take_timing().steps, MOST_TICKS / MOST_JOINED);
    }

    #[test]
    fn a_crate_falls_when_its_floor_goes() {
        let ways: [fn(&mut InstanceTree, InstanceId, InstanceId); 4] = [
            |tree, floor, _| tree.set(floor, Property::CanCollide, PropertyValue::Bool(false)).unwrap(),
            |tree, floor, _| {
                tree.set(floor, Property::Position, PropertyValue::Vec3(Vec3::new(500.0, 0.0, 0.0))).unwrap()
            },
            |tree, _, model| tree.set_parent(model, None).unwrap(),
            |tree, _, model| tree.destroy(model).unwrap(),
        ];
        for (way, go) in ways.into_iter().enumerate() {
            for big in [false, true] {
                let mut tree = InstanceTree::new();
                let model = tree.create(ClassKind::Model, "House").unwrap();
                tree.set_parent(model, Some(tree.workspace())).unwrap();
                let size = Vec3::new(40.0, 2.0, 40.0);
                let floor = add_part(&mut tree, "Floor", Vec3::new(0.0, -1.0, 0.0), size, true);
                tree.set_parent(floor, Some(model)).unwrap();
                for i in 0..if big { 400 } else { 0 } {
                    let at = Vec3::new(100.0 + i as f32 * 5.0, 0.0, 0.0);
                    add_part(&mut tree, "Post", at, Vec3::new(1.0, 1.0, 1.0), true);
                }
                let at = Vec3::new(0.0, 1.5, 0.0);
                let load = add_part(&mut tree, "Crate", at, Vec3::new(2.0, 2.0, 2.0), false);
                let mut physics = Physics::default();
                physics.step(&mut tree, TICK);
                for _ in 0..10 {
                    physics.step(&mut tree, TICK);
                }
                assert!(tree.get_vec3(load, Property::Position).unwrap().y > 0.8);
                go(&mut tree, floor, model);
                physics.set_velocity(load, Vec3::new(0.0, -1.0, 0.0));
                for _ in 0..30 {
                    physics.step(&mut tree, TICK);
                }
                let y = tree.get_vec3(load, Property::Position).unwrap().y;
                assert!(y < -5.0, "way {way}, big {big}: still at {y}");
            }
        }
    }

    #[test]
    fn a_sleeping_crate_wakes_only_when_its_floor_changes() {
        let mut tree = InstanceTree::new();
        let floor = add_part(&mut tree, "Floor", Vec3::new(0.0, -1.0, 0.0), Vec3::new(40.0, 2.0, 40.0), true);
        let load = add_part(&mut tree, "Crate", Vec3::new(0.0, 1.5, 0.0), Vec3::new(2.0, 2.0, 2.0), false);
        let mut physics = Physics::default();
        for _ in 0..60 {
            physics.step(&mut tree, TICK);
        }
        assert!(physics.asleep(load));
        physics.take_timing();
        for _ in 0..WAKE_ALL_STEPS {
            physics.step(&mut tree, TICK);
        }
        assert_eq!(physics.take_timing().movers, 0);
        tree.set(floor, Property::CanCollide, PropertyValue::Bool(false)).unwrap();
        for _ in 0..WAKE_ALL_STEPS + 60 {
            physics.step(&mut tree, TICK);
        }
        assert!(tree.get_vec3(load, Property::Position).unwrap().y < -5.0);
    }

    #[test]
    fn a_long_rope_holds_from_far_away_in_a_big_world() {
        let mut tree = InstanceTree::new();
        for i in 0..400 {
            let at = Vec3::new((i % 20) as f32 * 10.0 - 100.0, -200.0, (i / 20) as f32 * 10.0 - 100.0);
            add_part(&mut tree, "Floor", at, Vec3::new(10.0, 1.0, 10.0), true);
        }
        let hook = add_part(&mut tree, "Hook", Vec3::new(0.0, 100.0, 0.0), Vec3::new(1.0, 1.0, 1.0), true);
        let weight =
            add_part(&mut tree, "Weight", Vec3::new(0.0, 60.0, 0.0), Vec3::new(2.0, 2.0, 2.0), false);
        let mut physics = Physics::default();
        for _ in 0..240 {
            physics.set_joints(vec![JointSpec {
                id: hook,
                part0: hook,
                part1: weight,
                frame0: (Vec3::ZERO, Quat::IDENTITY),
                frame1: (Vec3::ZERO, Quat::IDENTITY),
                kind: rigid::JointKind::Rope { length: 60.0 },
            }]);
            physics.step(&mut tree, TICK);
        }
        let y = tree.get_vec3(weight, Property::Position).unwrap().y;
        assert!((38.0..45.0).contains(&y), "hangs 60 studs under the hook, not at {y}");
    }

    #[test]
    fn big_worlds_use_the_grid_and_still_collide() {
        let mut tree = InstanceTree::new();
        let floor =
            add_part(&mut tree, "Floor", Vec3::new(0.0, -0.5, 0.0), Vec3::new(500.0, 1.0, 500.0), true);
        let mut crates = Vec::new();
        for i in 0..150 {
            let (x, z) = ((i % 15) as f32 * 6.0 - 45.0, (i / 15) as f32 * 6.0 - 30.0);
            crates.push(add_part(&mut tree, "Crate", Vec3::new(x, 6.0, z), Vec3::new(2.0, 2.0, 2.0), false));
            // Scenery beside each crate, which the grid has to keep track of too.
            add_part(&mut tree, "Rock", Vec3::new(x + 3.0, 1.0, z), Vec3::new(1.0, 2.0, 1.0), true);
        }
        // One crate drops onto a pillar instead of the floor.
        let pillar =
            add_part(&mut tree, "Pillar", Vec3::new(200.0, 5.0, 200.0), Vec3::new(2.0, 10.0, 2.0), true);
        let perched =
            add_part(&mut tree, "Perched", Vec3::new(200.0, 14.0, 200.0), Vec3::new(2.0, 2.0, 2.0), false);
        assert!(tree.descendants(tree.workspace()).unwrap().len() > BROADPHASE_MIN);
        let mut physics = Physics::default();
        let mut touched = HashSet::new();
        for _ in 0..120 {
            touched.extend(physics.step(&mut tree, 1.0 / 60.0).touches);
        }
        for c in crates {
            let y = tree.get_vec3(c, Property::Position).unwrap().y;
            assert!((y - 1.0).abs() < 0.01, "landed on the floor: {y}");
            assert!(touched.contains(&ordered(floor, c)));
        }
        let y = tree.get_vec3(perched, Property::Position).unwrap().y;
        assert!((y - 11.0).abs() < 0.01, "landed on the pillar: {y}");
        assert!(touched.contains(&ordered(pillar, perched)));
    }

    /// How far a box pushed along a floor of `material` slides in two seconds.
    fn slide_on(material: playlibre_instance::Material) -> f32 {
        let mut tree = InstanceTree::new();
        let floor =
            add_part(&mut tree, "Floor", Vec3::new(0.0, -0.5, 0.0), Vec3::new(400.0, 1.0, 40.0), true);
        tree.set(floor, Property::Material, PropertyValue::Enum(EnumValue::Material(material))).unwrap();
        let block =
            add_part(&mut tree, "Block", Vec3::new(-150.0, 1.0, 0.0), Vec3::new(2.0, 2.0, 2.0), false);
        let mut physics = Physics::default();
        physics.step(&mut tree, 1.0 / 60.0);
        physics.set_velocity(block, Vec3::new(20.0, 0.0, 0.0));
        for _ in 0..120 {
            physics.step(&mut tree, 1.0 / 60.0);
        }
        tree.get_vec3(block, Property::Position).unwrap().x + 150.0
    }

    #[test]
    fn ice_is_slippery_and_concrete_grips() {
        use playlibre_instance::Material;
        let (ice, concrete) = (slide_on(Material::Ice), slide_on(Material::Concrete));
        assert!(ice > concrete * 2.0, "ice {ice}, concrete {concrete}");
    }

    #[test]
    fn stacked_parts_fall_asleep_and_wake_when_their_support_goes() {
        let mut tree = InstanceTree::new();
        add_part(&mut tree, "Floor", Vec3::new(0.0, -0.5, 0.0), Vec3::new(60.0, 1.0, 60.0), true);
        let mut stacks = Vec::new();
        for i in 0..16 {
            let (x, z) = ((i % 4) as f32 * 4.0 - 6.0, (i / 4) as f32 * 4.0 - 6.0);
            let stack: Vec<_> = (0..3)
                .map(|h| {
                    add_part(
                        &mut tree,
                        "Crate",
                        Vec3::new(x, 1.0 + h as f32 * 2.0, z),
                        Vec3::new(2.0, 2.0, 2.0),
                        false,
                    )
                })
                .collect();
            stacks.push(stack);
        }
        let mut physics = Physics::default();
        for _ in 0..240 {
            physics.step(&mut tree, 1.0 / 60.0);
        }
        physics.take_timing();
        for _ in 0..60 {
            physics.step(&mut tree, 1.0 / 60.0);
        }
        let t = physics.take_timing();
        assert!(t.movers < u64::from(t.steps), "{} moving in {} steps", t.movers, t.steps);
        let top = stacks[5][2];
        let before = tree.get_vec3(top, Property::Position).unwrap();
        tree.destroy(stacks[5][0]).unwrap();
        for _ in 0..60 {
            physics.step(&mut tree, 1.0 / 60.0);
        }
        let after = tree.get_vec3(top, Property::Position).unwrap();
        assert!(before.y - after.y > 1.5, "fell from {before:?} to {after:?}");
    }

    #[test]
    fn resting_parts_are_seldom_looked_at() {
        let mut tree = InstanceTree::new();
        let ws = tree.workspace();
        let part = |tree: &mut InstanceTree, at: Vec3, size: Vec3, turn: Vec3, anchored: bool| {
            let part = tree.create(ClassKind::Part, "Confetti").unwrap();
            tree.set(part, Property::Size, PropertyValue::Vec3(size)).unwrap();
            tree.set(part, Property::Anchored, PropertyValue::Bool(anchored)).unwrap();
            tree.set_pose(part, at, turn).unwrap();
            tree.set_parent(part, Some(ws)).unwrap();
            part
        };
        part(&mut tree, Vec3::new(0.0, -1.0, 0.0), Vec3::new(200.0, 2.0, 200.0), Vec3::ZERO, true);
        let pieces: Vec<InstanceId> = (0..100)
            .map(|i| {
                let f = i as f32;
                let at = Vec3::new((i % 10) as f32 * 4.0, 3.0 + f * 0.05, (i / 10) as f32 * 4.0);
                part(&mut tree, at, Vec3::new(0.35, 0.08, 0.5), Vec3::new(f * 31.0, f * 17.0, 0.0), false)
            })
            .collect();
        let mut physics = Physics::default();
        for _ in 0..600 {
            physics.step(&mut tree, TICK);
        }
        physics.take_timing();
        let (mut busy, before) = (0, tree.pose(pieces[7]).unwrap().0);
        for _ in 0..WAKE_ALL_STEPS {
            physics.step(&mut tree, TICK);
            busy += u32::from(physics.take_timing().movers > 0);
        }
        // They wake together, a few steps at a time, and stay where they are.
        assert!(busy <= WAKE_ALL_STEPS / 3, "loose parts were up on {busy} steps");
        assert!((tree.pose(pieces[7]).unwrap().0 - before).length() < 0.1);
    }

    #[test]
    fn parts_that_touch_nothing_moving_wake_nothing() {
        let mut tree = InstanceTree::new();
        add_part(&mut tree, "Floor", Vec3::new(0.0, -0.5, 0.0), Vec3::new(200.0, 1.0, 200.0), true);
        for i in 0..64 {
            let (x, z) = ((i % 8) as f32 * 4.0 - 14.0, (i / 8) as f32 * 4.0 - 14.0);
            add_part(&mut tree, "Crate", Vec3::new(x, 1.0, z), Vec3::new(2.0, 2.0, 2.0), false);
        }
        let items: Vec<_> = (0..5000)
            .map(|i| {
                let id = add_part(
                    &mut tree,
                    "Item",
                    Vec3::new((i % 70) as f32 * 0.4 - 14.0, 1.0, (i / 70) as f32 * 0.4 - 14.0),
                    Vec3::new(0.3, 0.3, 0.3),
                    true,
                );
                tree.set(id, Property::CanCollide, PropertyValue::Bool(false)).unwrap();
                id
            })
            .collect();
        let mut physics = Physics::default();
        for _ in 0..240 {
            physics.step(&mut tree, 1.0 / 60.0);
        }
        physics.take_timing();
        for step in 0..60 {
            for &id in &items {
                let p = tree.get_vec3(id, Property::Position).unwrap();
                let dx = if step % 2 == 0 { 0.05 } else { -0.05 };
                tree.set(id, Property::Position, PropertyValue::Vec3(p + Vec3::new(dx, 0.0, 0.0))).unwrap();
            }
            physics.step(&mut tree, 1.0 / 60.0);
        }
        let t = physics.take_timing();
        assert!(t.movers < u64::from(t.steps), "{} moving in {} steps", t.movers, t.steps);
    }

    #[test]
    fn wind_blows_loose_cloth() {
        let mut tree = InstanceTree::new();
        let ws = tree.workspace();
        tree.set_extra(ws, "GlobalWind", Some(PropertyValue::Vec3(Vec3::new(40.0, 0.0, 0.0)))).unwrap();
        let cloth = add_part(&mut tree, "Cloth", Vec3::new(0.0, 80.0, 0.0), Vec3::new(4.0, 0.2, 4.0), false);
        tree.set(
            cloth,
            Property::Material,
            PropertyValue::Enum(EnumValue::Material(playlibre_instance::Material::Fabric)),
        )
        .unwrap();
        let block = add_part(&mut tree, "Block", Vec3::new(20.0, 80.0, 0.0), Vec3::new(4.0, 0.2, 4.0), false);
        let mut physics = Physics::default();
        for _ in 0..60 {
            physics.step(&mut tree, 1.0 / 60.0);
        }
        let cloth = tree.get_vec3(cloth, Property::Position).unwrap();
        let block = tree.get_vec3(block, Property::Position).unwrap();
        assert!(cloth.x > 1.0, "cloth at {cloth:?}");
        assert!((block.x - 20.0).abs() < 0.01, "block at {block:?}");
    }

    #[test]
    fn parts_fall_and_land_on_the_floor() {
        let mut tree = InstanceTree::new();
        let floor = add_part(&mut tree, "Floor", Vec3::new(0.0, -0.5, 0.0), Vec3::new(20.0, 1.0, 20.0), true);
        let crate_ = add_part(&mut tree, "Crate", Vec3::new(0.0, 10.0, 0.0), Vec3::new(2.0, 2.0, 2.0), false);
        let mut physics = Physics::default();
        let mut touched = Vec::new();
        for _ in 0..120 {
            touched.extend(physics.step(&mut tree, 1.0 / 60.0).touches);
        }
        let pos = tree.get_vec3(crate_, Property::Position).unwrap();
        assert!((pos.y - 1.0).abs() < 0.01, "rests on top of the floor, got {pos:?}");
        assert!(physics.is_grounded(crate_));
        assert_eq!(touched, vec![ordered(floor, crate_)], "touch fires once, not every frame");
        assert_eq!(tree.get_vec3(floor, Property::Position), Some(Vec3::new(0.0, -0.5, 0.0)));
    }

    #[test]
    fn non_colliding_parts_are_passed_through_but_still_touched() {
        let mut tree = InstanceTree::new();
        add_part(&mut tree, "Floor", Vec3::new(0.0, -10.5, 0.0), Vec3::new(20.0, 1.0, 20.0), true);
        let ghost = add_part(&mut tree, "Ghost", Vec3::new(0.0, 0.0, 0.0), Vec3::new(20.0, 1.0, 20.0), true);
        tree.set(ghost, Property::CanCollide, PropertyValue::Bool(false)).unwrap();
        let ball = add_part(&mut tree, "Ball", Vec3::new(0.0, 5.0, 0.0), Vec3::ONE, false);
        let mut physics = Physics::default();
        let mut touched = Vec::new();
        for _ in 0..120 {
            touched.extend(physics.step(&mut tree, 1.0 / 60.0).touches);
        }
        assert!(tree.get_vec3(ball, Property::Position).unwrap().y < -9.0, "fell through the ghost");
        assert!(touched.contains(&ordered(ghost, ball)));
    }

    #[test]
    fn walls_stop_sideways_motion() {
        let mut tree = InstanceTree::new();
        add_part(&mut tree, "Floor", Vec3::new(0.0, -0.5, 0.0), Vec3::new(40.0, 1.0, 40.0), true);
        add_part(&mut tree, "Wall", Vec3::new(5.0, 5.0, 0.0), Vec3::new(1.0, 10.0, 10.0), true);
        let mover = add_part(&mut tree, "Mover", Vec3::new(0.0, 1.0, 0.0), Vec3::new(2.0, 2.0, 2.0), false);
        let mut physics = Physics::default();
        for _ in 0..60 {
            let v = physics.velocity(mover);
            physics.set_velocity(mover, Vec3::new(20.0, v.y, 0.0));
            physics.step(&mut tree, 1.0 / 60.0);
        }
        let pos = tree.get_vec3(mover, Property::Position).unwrap();
        assert!((pos.x - 3.5).abs() < 0.01, "stopped against the wall, got {pos:?}");
    }

    fn rotate(tree: &mut InstanceTree, id: InstanceId, degrees: Vec3) {
        tree.set(id, Property::Orientation, PropertyValue::Vec3(degrees)).unwrap();
    }

    #[test]
    fn right_angle_turns_swap_the_box() {
        let mut tree = InstanceTree::new();
        // A 20-long beam turned 90 degrees now runs along Z.
        let beam = add_part(&mut tree, "Beam", Vec3::new(0.0, -0.5, 0.0), Vec3::new(20.0, 1.0, 2.0), true);
        rotate(&mut tree, beam, Vec3::new(0.0, 90.0, 0.0));
        let on = add_part(&mut tree, "On", Vec3::new(0.0, 5.0, 8.0), Vec3::ONE, false);
        let off = add_part(&mut tree, "Off", Vec3::new(8.0, 5.0, 0.0), Vec3::ONE, false);
        let mut physics = Physics::default();
        for _ in 0..90 {
            physics.step(&mut tree, 1.0 / 60.0);
        }
        assert!((tree.get_vec3(on, Property::Position).unwrap().y - 0.5).abs() < 0.01);
        assert!(tree.get_vec3(off, Property::Position).unwrap().y < -1.0, "fell past the turned beam");
    }

    #[test]
    fn tilted_ramps_and_wedges_hold_things_up() {
        for wedge in [false, true] {
            let mut tree = InstanceTree::new();
            let ramp = add_part(&mut tree, "Ramp", Vec3::ZERO, Vec3::new(10.0, 10.0, 10.0), true);
            if wedge {
                let shape = PropertyValue::Enum(EnumValue::Shape(PartShape::Wedge));
                tree.set(ramp, Property::Shape, shape).unwrap();
            } else {
                rotate(&mut tree, ramp, Vec3::new(30.0, 0.0, 0.0));
            }
            let crate_ = add_part(&mut tree, "Crate", Vec3::new(0.0, 12.0, 0.0), Vec3::ONE, false);
            let mut physics = Physics::default();
            let mut touched = false;
            // Half a second: it has landed on the slope (and, being plastic
            // on a steep slope, started to slide down it).
            for _ in 0..30 {
                touched |= !physics.step(&mut tree, 1.0 / 60.0).touches.is_empty();
            }
            let y = tree.get_vec3(crate_, Property::Position).unwrap().y;
            assert!(y > -5.0 && y < 7.0, "on the slope (wedge: {wedge}), got y = {y}");
            assert!(touched && physics.is_grounded(crate_));
        }
    }

    #[test]
    fn balls_are_round() {
        let mut tree = InstanceTree::new();
        let ball = add_part(&mut tree, "Ball", Vec3::ZERO, Vec3::new(4.0, 4.0, 4.0), true);
        tree.set(ball, Property::Shape, PropertyValue::Enum(EnumValue::Shape(PartShape::Ball))).unwrap();
        // Over the middle it lands on top; near the corner of the bounding box it misses.
        let top = add_part(&mut tree, "Top", Vec3::new(0.0, 6.0, 0.0), Vec3::ONE, false);
        let corner = add_part(&mut tree, "Corner", Vec3::new(1.8, 6.0, 1.8), Vec3::new(0.5, 0.5, 0.5), false);
        let mut physics = Physics::default();
        for _ in 0..120 {
            physics.step(&mut tree, 1.0 / 60.0);
        }
        assert!((tree.get_vec3(top, Property::Position).unwrap().y - 2.5).abs() < 0.05);
        assert!(tree.get_vec3(corner, Property::Position).unwrap().y < 0.0, "slipped past the curve");
    }

    fn walker(tree: &mut InstanceTree, pos: Vec3) -> InstanceId {
        add_part(tree, names::character::ROOT_PART, pos, Vec3::new(2.0, 2.0, 1.0), false)
    }

    #[test]
    fn characters_walk_up_one_stud_steps_but_not_walls() {
        for (height, climbs) in [(1.0, true), (3.0, false)] {
            let mut tree = InstanceTree::new();
            add_part(&mut tree, "Floor", Vec3::new(0.0, -0.5, 0.0), Vec3::new(40.0, 1.0, 40.0), true);
            add_part(
                &mut tree,
                "Step",
                Vec3::new(12.0, height / 2.0, 0.0),
                Vec3::new(16.0, height, 10.0),
                true,
            );
            let me = walker(&mut tree, Vec3::new(0.0, 1.0, 0.0));
            let mut physics = Physics::default();
            for _ in 0..90 {
                let v = physics.velocity(me);
                physics.set_velocity(me, Vec3::new(10.0, v.y, 0.0));
                physics.step(&mut tree, 1.0 / 60.0);
            }
            let p = tree.get_vec3(me, Property::Position).unwrap();
            if climbs {
                assert!(p.x > 4.5 && p.y > height + 0.9, "{p:?}");
            } else {
                assert!(p.x < 3.1 && p.y < 1.5, "{p:?}");
            }
        }
    }

    #[test]
    fn characters_meet_cylinders_as_round() {
        let mut tree = InstanceTree::new();
        add_part(&mut tree, "Floor", Vec3::new(0.0, -0.5, 0.0), Vec3::new(40.0, 1.0, 40.0), true);
        // A pillar standing up: round, so a character beside its box corner isn't stopped.
        let pillar = add_part(&mut tree, "Pillar", Vec3::new(0.0, 5.0, 0.0), Vec3::new(10.0, 8.0, 8.0), true);
        tree.set(pillar, Property::Shape, PropertyValue::Enum(EnumValue::Shape(PartShape::Cylinder)))
            .unwrap();
        rotate(&mut tree, pillar, Vec3::new(0.0, 0.0, 90.0));
        let me = walker(&mut tree, Vec3::new(-8.0, 1.0, 3.9));
        let mut physics = Physics::default();
        for _ in 0..90 {
            let v = physics.velocity(me);
            physics.set_velocity(me, Vec3::new(8.0, v.y, 0.0));
            physics.step(&mut tree, 1.0 / 60.0);
        }
        let p = tree.get_vec3(me, Property::Position).unwrap();
        assert!(p.x > 0.0, "slid round the curve: {p:?}");
        let d = (p.x * p.x + p.z * p.z).sqrt();
        assert!(d > 4.0, "outside the pillar: {p:?}");
    }

    #[test]
    fn cylinders_are_exactly_round() {
        let id = InstanceTree::new().workspace();
        let body = |pos: Vec3, half: Vec3, collider: Collider| Body {
            id,
            pos,
            half,
            anchored: true,
            held: false,
            can_collide: true,
            collider,
            climb: STEP_HEIGHT,
            water: None,
            sim: false,
            asleep: false,
            hip: 0.0,
            slope: GENTLE,
            walks: false,
        };
        let (half, collider) =
            collider_for(Vec3::new(10.0, 8.0, 8.0), PartShape::Cylinder, Vec3::new(0.0, 0.0, 90.0));
        let pillar = body(Vec3::ZERO, half, collider);
        let a = std::f32::consts::PI / 16.0;
        for (d, inside) in [(3.95, true), (4.05, false)] {
            let p = Vec3::new(a.cos() * d, 0.0, a.sin() * d);
            let speck = body(p, Vec3::new(0.01, 0.01, 0.01), Collider::Aabb);
            let found = penetration(&speck, &pillar, 0.0).is_some_and(|(_, depth)| depth > 0.0);
            assert_eq!(found, inside, "{d}");
        }
        let side = body(Vec3::new(-5.0, 0.0, 0.0), Vec3::new(1.5, 1.0, 1.5), Collider::Aabb);
        let (n, depth) = penetration(&side, &pillar, 0.0).unwrap();
        assert!(n.x < -0.99 && (depth - 0.5).abs() < 0.01, "{n} {depth}");
    }

    #[test]
    fn falling_out_of_the_world_is_reported() {
        let mut tree = InstanceTree::new();
        let rock =
            add_part(&mut tree, "Rock", Vec3::new(0.0, FALLEN_PARTS_HEIGHT + 1.0, 0.0), Vec3::ONE, false);
        let mut physics = Physics::default();
        let mut fell = Vec::new();
        for _ in 0..30 {
            fell.extend(physics.step(&mut tree, 1.0 / 60.0).fell);
        }
        assert!(fell.contains(&rock));
    }
}
