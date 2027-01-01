//! Loose parts as real rigid bodies: they tumble, roll, stack and knock
//! each other over, whichever way they are turned. Anchored parts and
//! terrain are fixed bodies; parts moved by something else (characters,
//! hinge arms, parts held still for a step) are kinematic bodies that
//! shove loose things as they go. Parts welded to a loose root are extra
//! shapes on the root's body, so a welded model moves as one solid thing.
//!
//! The [`Physics`](crate::physics::Physics) step decides what each part is
//! and hands it over as a [`Spec`]; this module keeps the simulated world
//! in step with them and runs it.

// A fast fixed hash: these maps are read thousands of times a step.
use bevy::platform::collections::{HashMap, HashSet};

use bevy::math::{Quat, Vec3 as GVec3};
use playlibre_instance::{
    ClassKind, InstanceId, InstanceTree, PartShape, Vec3,
    voxels::{CELL, CHUNK, CHUNK_STUDS, Voxels, cell_at},
};
use rapier3d::glamx::{Quat as RQuat, Vec3 as RVec};
use rapier3d::prelude::*;

/// How far ahead (studs) moving parts look for things they are about to hit.
const SOFT_CCD: f32 = 6.0;
const MOST_SOFT_CCD: f32 = 200.0;

/// What a part is in the simulated world.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Role {
    /// Never moves (anchored).
    Fixed,
    /// Moved by something else to where the tree says; shoves loose things.
    Kinematic,
    /// Moved by the simulation.
    Dynamic,
    /// Welded to a dynamic root, at this place on it.
    Member { root: InstanceId, offset: (Vec3, Quat) },
}

/// How a joint holds its two parts together.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum JointKind {
    /// Part 1 turns only about frame 0's X axis, through frame 0. With a
    /// motor, it is driven at a speed (radians a second) with up to a torque.
    /// A servo's motor also holds its part up against gravity.
    /// With limits, the hinge angle (radians) stays between them.
    Hinge { motor: Option<(f32, f32)>, servo: bool, limits: Option<(f32, f32)> },
    /// Part 1 slides along frame 0's X axis without turning, between the
    /// limits (studs from frame 0) if there are any, pushed at a speed
    /// (studs a second) with up to a force by `drive`.
    Slider { limits: Option<(f32, f32)>, drive: Option<(f32, f32)> },
    /// A slider that also turns about its axis: `spin` drives the turn
    /// like a hinge motor, and `angles` limits it (radians).
    Cylinder {
        limits: Option<(f32, f32)>,
        drive: Option<(f32, f32)>,
        spin: Option<(f32, f32)>,
        angles: Option<(f32, f32)>,
    },
    /// A slider whose part also turns any way (a ball on a rail).
    SlidingBall { limits: Option<(f32, f32)>, drive: Option<(f32, f32)> },
    /// Frame 1's origin stays on the plane through frame 0 square to its
    /// X axis; the part slides over it and turns freely.
    Plane,
    /// The origins held together and part 1 kept from twisting about the
    /// shared X axis, like a drive shaft's joint; at most `cone` radians
    /// of bend with limits.
    Universal { cone: Option<f32> },
    /// A ball joint whose spring turns part 1's X axis back in line with
    /// frame 0's: torque `stiffness` per radian, `damping` per radian a
    /// second, at most `most`; at most `cone` radians off with limits.
    Torsion { stiffness: f32, damping: f32, most: f32, cone: Option<f32> },
    /// The two frames' origins held together; part 1 turns any way, or,
    /// with limits, at most `cone` radians off frame 0's X axis and twisted
    /// about it between the `twist` limits.
    Ball { cone: Option<f32>, twist: Option<(f32, f32)> },
    /// The two frames' origins stay at most `length` apart.
    Rope { length: f32 },
    /// The two frames' origins stay exactly `length` apart.
    Rod { length: f32 },
    /// The two frames' origins pulled towards `length` apart, like a spring.
    /// with at most `most` force.
    Spring { length: f32, stiffness: f32, damping: f32, most: f32 },
}

/// A joint between two parts. Each frame is in its part's own space (an
/// attachment's position and rotation).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct JointSpec {
    pub id: InstanceId,
    pub part0: InstanceId,
    pub part1: InstanceId,
    pub frame0: (Vec3, Quat),
    pub frame1: (Vec3, Quat),
    pub kind: JointKind,
}

/// One part, as the step sees it.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Spec {
    pub id: InstanceId,
    pub role: Role,
    pub pos: Vec3,
    /// The orientation as the tree has it (degrees), to notice when it changes.
    pub orientation: Vec3,
    pub size: Vec3,
    pub shape: PartShape,
    /// The collision shape of its model, if it has one (see [`crate::collision_shapes`]).
    pub mesh: Option<u32>,
    pub can_collide: bool,
    /// In water: `Some(true)` floats up.
    pub floats: Option<bool>,
    /// How heavy it is for its size (reference-like units).
    pub density: f32,
    /// [`GLIDES`] slides over anything.
    pub friction: f32,
    pub elasticity: f32,
    /// How much its friction and its elasticity count against another part's.
    pub weights: (f32, f32),
    /// How an anchored part moves what touches it: a velocity, a spin and
    /// the point it spins about.
    pub belt: Option<Belt>,
    pub sail: bool,
    /// Air pushes on each face it meets (`EnableFluidForces`, with the
    /// workspace's fluid forces on): drag, and lift on a slanted face.
    pub fluid: bool,
}

pub(crate) type Belt = (Vec3, Vec3, Vec3);

/// The friction of a part something else drives over what it rests on.
pub(crate) const GLIDES: f32 = -1.0;

#[derive(Debug, Clone, Copy, PartialEq)]
struct Key {
    kind: u8,
    root: Option<InstanceId>,
    size: [u32; 3],
    shape: PartShape,
    mesh: Option<u32>,
    can_collide: bool,
    density: u32,
    elasticity: u32,
}

impl Spec {
    fn rot(&self) -> Quat {
        crate::physics::orientation_quat(self.orientation)
    }
}

impl Key {
    fn of(spec: &Spec) -> Self {
        let (kind, root) = match spec.role {
            Role::Fixed => (0, None),
            Role::Kinematic => (1, None),
            Role::Dynamic => (2, None),
            Role::Member { root, .. } => (3, Some(root)),
        };
        Key {
            kind,
            root,
            size: [spec.size.x.to_bits(), spec.size.y.to_bits(), spec.size.z.to_bits()],
            shape: spec.shape,
            mesh: spec.mesh,
            can_collide: spec.can_collide,
            density: spec.density.to_bits(),
            elasticity: spec.elasticity.to_bits(),
        }
    }
}

struct Entry {
    /// The part's own body (members ride on their root's).
    body: Option<RigidBodyHandle>,
    collider: ColliderHandle,
    parent: RigidBodyHandle,
    key: Key,
    /// Where it was last put, or (for dynamic parts) last left by the
    /// simulation, as the tree has it (position, orientation in degrees).
    pose: (Vec3, Vec3),
    offset: (Vec3, Quat),
    /// How a dynamic part was moving when the last step ended.
    velocity: (RVec, RVec),
    /// How a dynamic part was turned then.
    turn: Quat,
    friction: f32,
    weights: (f32, f32),
    belt: Option<Belt>,
    /// The last step that had it.
    wanted: u64,
}

/// A terrain chunk's position, in chunks.
type Chunk = (i32, i32, i32);

/// The fewest loose parts worth sharing out between cores.
#[cfg(not(target_arch = "wasm32"))]
const MANY_LOOSE: usize = 256;

/// The threads a step with `loose` loose parts runs on. The solver hands
/// even the smallest job to its pool and waits, several times a step, and
/// on a busy computer each wait can take longer than the whole step: a
/// step with few loose parts runs on the calling thread instead, as a pool
/// of just that thread.
#[cfg(not(target_arch = "wasm32"))]
fn threads_for(loose: usize) -> Option<std::sync::Arc<rapier3d::rayon::ThreadPool>> {
    use playlibre_script::cores;
    use rapier3d::rayon::{ThreadPool, ThreadPoolBuilder};
    use std::sync::{Arc, OnceLock};
    type Pool = Option<Arc<ThreadPool>>;
    static SHARED: OnceLock<Pool> = OnceLock::new();
    thread_local! {
        static HERE: Pool =
            ThreadPoolBuilder::new().num_threads(1).use_current_thread().build().ok().map(Arc::new);
    }
    if loose < MANY_LOOSE
        && let Some(here) = HERE.with(Clone::clone)
    {
        return Some(here);
    }
    SHARED
        .get_or_init(|| {
            ThreadPoolBuilder::new()
                .num_threads(cores::fast_count())
                .thread_name(|i| format!("physics-{i}"))
                .start_handler(|_| cores::busy())
                .build()
                .ok()
                .map(Arc::new)
        })
        .clone()
}

type TerrainSeen = ((u64, u64), Vec<(Chunk, i32)>);

/// The simulated world.
#[derive(Default)]
pub(crate) struct Rigid {
    world: PhysicsWorld,
    parts: HashMap<InstanceId, Entry>,
    /// Terrain's fixed body, and a collider for each chunk of cells near
    /// something loose (with the chunk's fingerprint when it was made).
    terrain: Option<RigidBodyHandle>,
    terrain_chunks: HashMap<(i32, i32, i32), (u64, Option<ColliderHandle>)>,
    /// The terrain's mark, and the chunks loose parts were in (with how
    /// far round each to look), when they were last brought in line.
    terrain_seen: Option<TerrainSeen>,
    grounded: HashSet<InstanceId>,
    ready: bool,
    /// Each joint, the spec it was made from, and the bodies it joins.
    joints: HashMap<InstanceId, (ImpulseJointHandle, JointSpec, RigidBodyHandle, RigidBodyHandle)>,
    /// Bodies given extra turning weight for being in a joint.
    steadied: HashSet<RigidBodyHandle>,
    /// The terrain version, and the chunks holding water then.
    water_chunks: Option<(u64, HashSet<Chunk>)>,
    idle: bool,
    steps: u64,
    /// What the last step had that wasn't anchored.
    moving: Vec<InstanceId>,
    /// How far the tree's logs of changed and rearranged instances have
    /// been read (and their epochs).
    read: [(u64, usize); 2],
}

/// Every so many steps the anchored parts left behind by what moved past
/// them go.
const TIDY_STEPS: u64 = 120;

/// How heavy water is for its size, in the same units as a part's density
/// (plastic is 0.7, so it floats seven tenths under).
pub(crate) const WATER_DENSITY: f32 = 1.0;
/// How strongly water holds back what moves through it (per second, for
/// something all the way under).
pub(crate) const SAIL: f32 = 10.0;
const WATER_DRAG: f32 = 2.5;
/// Points sampled along each side of a part to find how much of it is under water.
const WATER_SAMPLES: usize = 3;

/// A slider's limits along X (studs) and its push: a speed with up to a force.
fn slide(joint: &mut GenericJoint, limits: Option<(f32, f32)>, drive: Option<(f32, f32)>) {
    let [lo, hi] = limits.map_or([-1e6, 1e6], |(lo, hi)| [lo, hi]);
    joint.set_limits(JointAxis::LinX, [lo, hi]);
    let (speed, force) = drive.unwrap_or((0.0, 0.0));
    joint.set_motor_model(JointAxis::LinX, MotorModel::ForceBased);
    joint.set_motor_velocity(JointAxis::LinX, speed, if drive.is_some() { 1e6 } else { 0.0 });
    joint.set_motor_max_force(JointAxis::LinX, force);
}

/// How far a joint's part may bend off frame 0's X axis (radians), or freely.
fn bend_limits(joint: &mut GenericJoint, cone: Option<f32>) {
    match cone {
        Some(c) => {
            joint.set_limits(JointAxis::AngY, [-c, c]);
            joint.set_limits(JointAxis::AngZ, [-c, c]);
        }
        None => joint.limit_axes.remove(JointAxesMask::ANG_Y | JointAxesMask::ANG_Z),
    }
}

/// How much of a part (as its box) is in terrain water, from 0 to 1, and the
/// middle of the part that is. Each sample stands for a slice of the part's
/// height, and counts by how much of that slice is under, so a part sinks
/// in smoothly instead of a layer of samples at a time.
pub(crate) fn submerged(voxels: &Voxels, pos: Vec3, rot: Quat, size: Vec3) -> (f32, GVec3) {
    let (centre, half) = (GVec3::new(pos.x, pos.y, pos.z), GVec3::new(size.x, size.y, size.z) * 0.5);
    let n = WATER_SAMPLES;
    let along = |i: usize| (i as f32 + 0.5) / n as f32 * 2.0 - 1.0;
    // How tall a slice each sample stands for, upright in the world.
    let tall = (bevy::math::Mat3::from_quat(rot).row(1).abs().dot(half) * 2.0 / n as f32).max(1e-3);
    let (mut wet, mut sum) = (0.0f32, GVec3::ZERO);
    for i in 0..n {
        for j in 0..n {
            for k in 0..n {
                let p = centre + rot * (half * GVec3::new(along(i), along(j), along(k)));
                let under = water_between(voxels, p.x, p.z, p.y - tall * 0.5, p.y + tall * 0.5) / tall;
                if under > 0.0 {
                    wet += under;
                    sum += p * under;
                }
            }
        }
    }
    if wet <= 0.0 {
        return (0.0, centre);
    }
    (wet / (n * n * n) as f32, sum / wet)
}

/// How many studs of the upright line at `(x, z)` from `lo` up to `hi` are in water.
fn water_between(voxels: &Voxels, x: f32, z: f32, lo: f32, hi: f32) -> f32 {
    if !(lo.is_finite() && hi.is_finite() && x.is_finite() && z.is_finite()) || hi - lo > 64.0 {
        // (A slice this tall: just its middle.)
        let mid = (lo + hi) * 0.5;
        return if voxels.water_at(Vec3::new(x, mid, z)) { (hi - lo).max(0.0) } else { 0.0 };
    }
    let (cx, _, cz) = cell_at(Vec3::new(x, 0.0, z));
    let mut wet = 0.0;
    for y in (lo / CELL).floor() as i32..=(hi / CELL).floor() as i32 {
        let level = voxels.water_level(cx, y, cz);
        if level > 0.0 {
            let bottom = y as f32 * CELL;
            wet += (hi.min(bottom + CELL * level) - lo.max(bottom)).max(0.0);
        }
    }
    wet
}

impl std::fmt::Debug for Rigid {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Rigid").field("parts", &self.parts.len()).finish()
    }
}

pub(crate) fn rv(v: Vec3) -> RVec {
    RVec::new(v.x, v.y, v.z)
}

fn lv(v: RVec) -> Vec3 {
    Vec3::new(v.x, v.y, v.z)
}

fn rq(q: Quat) -> RQuat {
    RQuat::from_xyzw(q.x, q.y, q.z, q.w)
}

fn lq(q: RQuat) -> Quat {
    Quat::from_xyzw(q.x, q.y, q.z, q.w)
}

/// Turning weight added to every jointed part (studs squared times mass).
const JOINT_INERTIA: f32 = 0.3;

const JOINT_SUBSTEPS: usize = 6;
const UNEVEN_JOINT: f32 = 8.0;
const UNEVEN_JOINT_SUBSTEPS: usize = 18;

fn pose_of(pos: Vec3, rot: Quat) -> Pose {
    Pose::from_parts(rv(pos), rq(rot))
}

fn id_bits(id: InstanceId) -> u128 {
    u128::from(id.to_bits())
}

fn hooks_for(spec: &Spec) -> ActiveHooks {
    let own = spec.belt.is_some() || spec.weights != (1.0, 1.0);
    let more = if own { ActiveHooks::MODIFY_SOLVER_CONTACTS } else { ActiveHooks::empty() };
    ActiveHooks::FILTER_CONTACT_PAIRS | more
}

/// How a part's friction mixes with another's: the mean, unless it glides.
fn friction_rule(friction: f32) -> CoefficientCombineRule {
    if friction == GLIDES { CoefficientCombineRule::Min } else { CoefficientCombineRule::Average }
}

fn set_surface(colliders: &mut ColliderSet, entry: &mut Entry, spec: &Spec) {
    if entry.friction == spec.friction && entry.weights == spec.weights && entry.belt == spec.belt {
        return;
    }
    (entry.friction, entry.weights, entry.belt) = (spec.friction, spec.weights, spec.belt);
    if let Some(c) = colliders.get_mut(entry.collider) {
        c.set_friction(spec.friction.max(0.0));
        c.set_friction_combine_rule(friction_rule(spec.friction));
        c.set_active_hooks(hooks_for(spec));
    }
}

/// The reference platform's cylinders lie along their X axis; the engine's stand up along Y.
fn shape_for(size: Vec3, shape: PartShape) -> (SharedShape, Pose) {
    let h = GVec3::new(size.x, size.y, size.z) * 0.5;
    let h = h.max(GVec3::splat(0.01));
    match shape {
        PartShape::Ball => (SharedShape::ball(h.min_element()), Pose::IDENTITY),
        PartShape::Cylinder => {
            let radius = h.y.min(h.z);
            let turn = RQuat::from_rotation_z(std::f32::consts::FRAC_PI_2);
            (SharedShape::cylinder(h.x, radius), Pose::from_parts(RVec::ZERO, turn))
        }
        PartShape::Wedge => {
            // A wedge's slope rises from the front (-Z) bottom to the back (+Z) top.
            let points = [
                RVec::new(-h.x, -h.y, -h.z),
                RVec::new(h.x, -h.y, -h.z),
                RVec::new(-h.x, -h.y, h.z),
                RVec::new(h.x, -h.y, h.z),
                RVec::new(-h.x, h.y, h.z),
                RVec::new(h.x, h.y, h.z),
            ];
            let hull =
                SharedShape::convex_hull(&points).unwrap_or_else(|| SharedShape::cuboid(h.x, h.y, h.z));
            (hull, Pose::IDENTITY)
        }
        _ => (SharedShape::cuboid(h.x, h.y, h.z), Pose::IDENTITY),
    }
}

/// A part with a model: one convex shape per piece, stretched to its size.
fn mesh_shape_for(size: Vec3, mesh: u32) -> Option<SharedShape> {
    let found = crate::collision_shapes::shape(mesh)?;
    let size = GVec3::new(size.x, size.y, size.z).max(GVec3::splat(0.02));
    let hull = |piece: &crate::collision_shapes::Piece| {
        let points: Vec<RVec> =
            piece.points.iter().map(|p| *p * size).map(|p| RVec::new(p.x, p.y, p.z)).collect();
        SharedShape::convex_hull(&points)
    };
    let parts: Vec<(Pose, SharedShape)> =
        found.pieces.iter().filter_map(hull).map(|shape| (Pose::IDENTITY, shape)).collect();
    match parts.len() {
        0 => hull(&found.whole),
        1 => parts.into_iter().next().map(|(_, s)| s),
        _ => Some(SharedShape::compound(parts)),
    }
}

fn collider_for(spec: &Spec, offset: Pose) -> Collider {
    let (shape, local) = match spec.mesh.and_then(|m| mesh_shape_for(spec.size, m)) {
        Some(shape) => (shape, Pose::IDENTITY),
        None => shape_for(spec.size, spec.shape),
    };
    let mut builder = ColliderBuilder::new(shape)
        .position(offset * local)
        .density(spec.density)
        .friction(spec.friction.max(0.0))
        .friction_combine_rule(friction_rule(spec.friction))
        .restitution(spec.elasticity)
        .user_data(id_bits(spec.id))
        .active_hooks(hooks_for(spec));
    if !spec.can_collide {
        builder = builder.sensor(true);
    }
    builder.build()
}

type Ignored<'a> = (&'a HashSet<(InstanceId, InstanceId)>, &'a HashSet<(InstanceId, InstanceId)>);

/// Lets pairs that belong together (welded, or a hinge arm and its car)
/// pass through each other.
struct Filter<'a> {
    ignored: Ignored<'a>,
    riders: &'a HashSet<(InstanceId, InstanceId)>,
    groups: &'a crate::physics::Groups,
    parts: &'a HashMap<InstanceId, Entry>,
    /// Touching pairs let through so far this step.
    pairs: std::sync::atomic::AtomicUsize,
}

/// The most touching pairs solved in one step. A pile of thousands of loose
/// parts made in one spot (a script can make one in a line) touches every
/// part with every other, millions of pairs, which would take gigabytes and
/// minutes to solve; past this, the rest pass through each other until the
/// pile spreads out.
const MOST_CONTACT_PAIRS: usize = 100_000;

impl PhysicsHooks for Filter<'_> {
    fn filter_contact_pair(&self, context: &PairFilterContext) -> Option<SolverFlags> {
        let dynamic = |h: Option<RigidBodyHandle>| h.is_some_and(|h| context.bodies[h].is_dynamic());
        if !dynamic(context.rigid_body1) && !dynamic(context.rigid_body2) {
            return None;
        }
        let a = InstanceId::from_bits(context.colliders[context.collider1].user_data as u64);
        let b = InstanceId::from_bits(context.colliders[context.collider2].user_data as u64);
        if crate::physics::together(self.ignored.0, self.ignored.1, a, b) {
            return None;
        }
        if self.groups.apart(a, b) {
            return None;
        }
        if !self.riders.is_empty() {
            let root = |h: Option<RigidBodyHandle>| {
                h.map(|h| InstanceId::from_bits(context.bodies[h].user_data as u64))
            };
            if let (Some(a), Some(b)) = (root(context.rigid_body1), root(context.rigid_body2))
                && (self.riders.contains(&(a, b)) || self.riders.contains(&(b, a)))
            {
                return None;
            }
        }
        if self.pairs.fetch_add(1, std::sync::atomic::Ordering::Relaxed) >= MOST_CONTACT_PAIRS {
            return None;
        }
        Some(SolverFlags::COMPUTE_RIGID_IMPULSES)
    }

    fn modify_solver_contacts(&self, context: &mut ContactModificationContext) {
        let colliders = [context.collider1, context.collider2].map(|c| &context.colliders[c]);
        let parts = colliders.map(|c| self.parts.get(&InstanceId::from_bits(c.user_data as u64)));
        let ModifiableContacts::Rigid(contacts) = &mut context.contacts else { return };
        let mean = |a: f32, b: f32, wa: f32, wb: f32| {
            if wa + wb > 0.0 { (a * wa + b * wb) / (wa + wb) } else { (a + b) * 0.5 }
        };
        let [a, b] = parts.map(|p| p.map_or((1.0, 1.0), |p| p.weights));
        let [one, two] = colliders;
        if colliders.iter().all(|c| c.friction_combine_rule() == CoefficientCombineRule::Average) {
            *contacts.friction = mean(one.friction(), two.friction(), a.0, b.0);
        }
        *contacts.restitution = mean(one.restitution(), two.restitution(), a.1, b.1);
        for (part, way) in parts.into_iter().zip([1.0, -1.0]) {
            let Some((along, spin, middle)) = part.and_then(|p| p.belt) else { continue };
            let normal = *contacts.normal;
            for contact in contacts.solver_contacts.iter_mut() {
                let v = rv(along + spin.cross(lv(contact.anchor1) - middle));
                contact.tangent_velocity += (v - normal * v.dot(normal)) * way;
            }
        }
    }
}

/// Where a dynamic part ended a step, and how it moves.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Moved {
    pub id: InstanceId,
    pub pos: Vec3,
    pub orientation: Vec3,
    /// How it was turned before the step, and is after it.
    pub turns: (Quat, Quat),
}

impl Rigid {
    fn setup(&mut self) {
        if self.ready {
            return;
        }
        self.ready = true;
        let p = &mut self.world.integration_parameters;
        // Lengths are in studs: about three and a half to a metre.
        p.length_unit = 3.5;
        p.num_solver_iterations = if crate::physics::WEB { 4 } else { 6 };
        // Fast things are caught by looking ahead along how they move
        // (soft CCD), not by stopping them dead where they would hit.
        p.max_ccd_substeps = 0;
    }

    fn remove_entry(&mut self, id: InstanceId) {
        let Some(entry) = self.parts.remove(&id) else { return };
        match entry.body {
            Some(body) => {
                // Members on this body go with it; forget them so they are made
                // again. (Most bodies have only their own collider, and looking
                // through every part for members each time is slow when many go.)
                let members = self.world.bodies.get(body).is_some_and(|b| b.colliders().len() > 1);
                self.world.remove_body_with_colliders(body, true);
                if members {
                    self.parts.retain(|_, e| e.parent != body);
                }
            }
            None => {
                self.world.remove_collider(entry.collider);
            }
        }
    }

    /// Takes out what the step (`self.steps`) doesn't have. Anchored parts
    /// that nothing loose is near any more stay a while as long as nothing
    /// changes them: they can't be hit, and taking them out and putting
    /// them back as things move past costs more than the rest of a step.
    fn drop_unwanted(&mut self, tree: &InstanceTree) {
        let steps = self.steps;
        let unwanted = |e: &Entry| e.wanted != steps;
        let (touched_epoch, touched) = tree.touched_since(self.read[0].1);
        let (arranged_epoch, arranged) = tree.arranged_since(self.read[1].1);
        // (A model that comes or goes takes its parts along, unlisted.)
        let all = steps.is_multiple_of(TIDY_STEPS)
            || touched_epoch != self.read[0].0
            || arranged_epoch != self.read[1].0
            || arranged.iter().any(|id| {
                !tree.class(*id).is_ok_and(|c| c.is_a(ClassKind::Part))
                    || !tree.children(*id).is_ok_and(|c| c.is_empty())
            });
        let mut gone: Vec<InstanceId> = if all {
            self.parts.iter().filter(|(_, e)| unwanted(e)).map(|(id, _)| *id).collect()
        } else {
            let moving = self.moving.iter().chain(touched).chain(arranged);
            moving.filter(|id| self.parts.get(*id).is_some_and(unwanted)).copied().collect()
        };
        self.read =
            [(tree.touched_epoch(), tree.touched_len()), (tree.arranged_epoch(), tree.arranged_len())];
        gone.sort_unstable();
        gone.dedup();
        for id in gone {
            self.remove_entry(id);
        }
    }

    /// Keeps terrain's solid cells near loose parts as colliders on one
    /// fixed body, one collider per chunk, remade when that chunk changes.
    /// Terrain far from anything loose can't be hit this step, and a big
    /// world's terrain changes too often to rebuild all of it each time.
    fn sync_terrain(&mut self, voxels: Option<&Voxels>, specs: &[Spec]) {
        const REACH: i32 = 2;
        let voxels = voxels.filter(|v| !v.is_empty());
        // Each loose part's chunk and how far round it to look. Many parts
        // share a chunk, so these are gathered first and the chunks round
        // them filled in once each (filling in 125 chunks for every part,
        // every step, cost more than the rest of this together).
        let mut centres: Vec<((i32, i32, i32), i32)> = Vec::new();
        if voxels.is_some() {
            for spec in specs.iter().filter(|s| matches!(s.role, Role::Dynamic | Role::Member { .. })) {
                let reach = (spec.size.length() / CHUNK_STUDS) as i32 + REACH;
                let (x, y, z) = cell_at(spec.pos);
                centres.push(((x.div_euclid(CHUNK), y.div_euclid(CHUNK), z.div_euclid(CHUNK)), reach));
            }
        }
        centres.sort_unstable();
        centres.dedup();
        let seen = (voxels.map_or((0, 0), |v| v.mark()), centres);
        if self.terrain_seen.as_ref() == Some(&seen) {
            return;
        }
        if let Some(voxels) = voxels
            && let Some((mark, centres)) = &self.terrain_seen
            && *centres == seen.1
            && let Some(changed) = voxels.changed_since(*mark)
        {
            // (Near a very big part only the chunks there were are known, so
            // one that is new is looked up.)
            let near = |key: &Chunk| centres.iter().any(|centre| within(centre, *key));
            let changed: Vec<_> =
                changed.filter(|key| self.terrain_chunks.contains_key(key) || near(key)).collect();
            for key in changed {
                self.sync_terrain_chunk(voxels, key);
            }
            self.terrain_seen = Some(seen);
            return;
        }
        let mut wanted: HashSet<(i32, i32, i32)> = HashSet::new();
        for &((cx, cy, cz), reach) in &seen.1 {
            // Round a part thousands of studs long there are far more places
            // for chunks than chunks.
            if let Some(voxels) = voxels
                && reach > REACH
            {
                wanted.extend(voxels.chunks_between(
                    (cx - reach, cy - reach, cz - reach),
                    (cx + reach, cy + reach, cz + reach),
                ));
                continue;
            }
            for x in cx - reach..=cx + reach {
                for y in cy - reach..=cy + reach {
                    for z in cz - reach..=cz + reach {
                        wanted.insert((x, y, z));
                    }
                }
            }
        }
        self.terrain_seen = Some(seen);
        // Chunks no longer near anything loose go.
        let gone: Vec<_> = self.terrain_chunks.keys().filter(|k| !wanted.contains(*k)).copied().collect();
        for key in gone {
            if let Some((_, Some(collider))) = self.terrain_chunks.remove(&key) {
                self.world.remove_collider(collider);
            }
        }
        let Some(voxels) = voxels else { return };
        for key in wanted {
            self.sync_terrain_chunk(voxels, key);
        }
    }

    fn sync_terrain_chunk(&mut self, voxels: &Voxels, key: Chunk) {
        let print = voxels.chunk_fingerprint(key);
        if self.terrain_chunks.get(&key).is_some_and(|(p, _)| *p == print) {
            return;
        }
        if let Some((_, Some(old))) = self.terrain_chunks.remove(&key) {
            self.world.remove_collider(old);
        }
        let cells: Vec<_> = voxels
            .cells_in_chunk(key)
            .into_iter()
            .filter(|(_, m)| *m != playlibre_instance::Material::Water)
            .map(|((x, y, z), _)| rapier3d::math::IVector::new(x, y, z))
            .collect();
        let body = *self.terrain.get_or_insert_with(|| self.world.insert_body(RigidBodyBuilder::fixed()));
        let collider = (!cells.is_empty()).then(|| {
            let shape = if cells.len() == (CHUNK * CHUNK * CHUNK) as usize {
                let half = CHUNK_STUDS * 0.5;
                let middle = |v: i32| v as f32 * CHUNK_STUDS + half;
                ColliderBuilder::cuboid(half, half, half).translation(RVec::new(
                    middle(key.0),
                    middle(key.1),
                    middle(key.2),
                ))
            } else {
                ColliderBuilder::voxels(RVec::splat(CELL), &cells)
            };
            let collider = shape.friction(0.5).user_data(u128::MAX);
            let bodies = &mut self.world.bodies;
            self.world.colliders.insert_with_parent(collider, body, bodies)
        });
        self.terrain_chunks.insert(key, (print, collider));
    }

    /// Water holds up whatever is in it by the weight of the water it
    /// pushes aside, at the middle of the part that is under: a part
    /// lighter than water floats with as much of it under as it is heavy
    /// (plastic sits seven tenths under), a heavier one sinks slowly, and
    /// a boat rights itself. Water also holds back what moves through it.
    fn blow(&mut self, specs: &[Spec], wind: Vec3, air: f32) {
        if air <= 0.0 {
            return;
        }
        let still = wind == Vec3::ZERO;
        let wind = rv(wind);
        for spec in specs {
            if !matches!(spec.role, Role::Dynamic | Role::Member { .. }) {
                continue;
            }
            if spec.fluid {
                self.air_on_faces(spec, wind, air);
                continue;
            }
            if !spec.sail || still {
                continue;
            }
            let Some(entry) = self.parts.get(&spec.id) else { continue };
            let Some(body) = self.world.bodies.get_mut(entry.parent) else { continue };
            if !body.is_dynamic() {
                continue;
            }
            let at = RVec::new(spec.pos.x, spec.pos.y, spec.pos.z);
            let flow = wind - body.velocity_at_point(at);
            let speed = flow.length();
            if speed < 1e-3 {
                continue;
            }
            let along = flow / speed;
            let rot = spec.rot();
            let s = spec.size;
            let area = (rot * GVec3::X).dot(GVec3::new(along.x, along.y, along.z)).abs() * s.y * s.z
                + (rot * GVec3::Y).dot(GVec3::new(along.x, along.y, along.z)).abs() * s.x * s.z
                + (rot * GVec3::Z).dot(GVec3::new(along.x, along.y, along.z)).abs() * s.x * s.y;
            let push = flow * (0.5 * air * SAIL * area * speed);
            body.add_force_at_point(push, at, true);
        }
    }

    /// Air on a part with fluid forces: each of its box's faces that the
    /// air meets is pushed straight in, by the square of how fast the air
    /// meets it, at the face's middle. Moving through still air that
    /// slows it; a face slanted to the air is pushed sideways too (lift),
    /// so a wing holds up a plane and a dart flies point first.
    fn air_on_faces(&mut self, spec: &Spec, wind: RVec, air: f32) {
        let Some(entry) = self.parts.get(&spec.id) else { return };
        let Some(body) = self.world.bodies.get_mut(entry.parent) else { return };
        if !body.is_dynamic() {
            return;
        }
        let rot = spec.rot();
        let s = spec.size;
        let centre = GVec3::new(spec.pos.x, spec.pos.y, spec.pos.z);
        for (axis, half, area) in [
            (GVec3::X, s.x * 0.5, s.y * s.z),
            (GVec3::Y, s.y * 0.5, s.x * s.z),
            (GVec3::Z, s.z * 0.5, s.x * s.y),
        ] {
            let normal = rot * axis;
            let n = RVec::new(normal.x, normal.y, normal.z);
            // The face the air meets: on the side the part moves towards.
            let toward = (body.linvel() - wind).dot(n);
            let side = if toward >= 0.0 { 1.0 } else { -1.0 };
            let at = centre + normal * (half * side);
            let at = RVec::new(at.x, at.y, at.z);
            let meet = (body.velocity_at_point(at) - wind).dot(n) * side;
            if meet <= 1e-3 {
                continue;
            }
            let push = n * (-side * 0.5 * air * SAIL * area * meet * meet);
            body.add_force_at_point(push, at, true);
        }
    }

    fn float(&mut self, specs: &[Spec], voxels: Option<&Voxels>, gravity: f32) {
        let Some(voxels) = voxels else {
            self.water_chunks = None;
            return;
        };
        if self.water_chunks.as_ref().is_none_or(|(v, _)| *v != voxels.version()) {
            self.water_chunks = Some((voxels.version(), voxels.water_chunks().into_iter().collect()));
        }
        let Some((_, chunks)) = &self.water_chunks else { return };
        if chunks.is_empty() {
            return;
        }
        let near_water = |spec: &Spec| {
            let r = spec.size.x.abs() + spec.size.y.abs() + spec.size.z.abs();
            let chunk = |v: f32| ((v.clamp(-1.0e7, 1.0e7)) / CHUNK_STUDS).floor() as i32;
            let (lo, hi) = (spec.pos - Vec3::new(r, r, r) * 0.5, spec.pos + Vec3::new(r, r, r) * 0.5);
            let (x0, x1, y0, y1, z0, z1) =
                (chunk(lo.x), chunk(hi.x), chunk(lo.y), chunk(hi.y), chunk(lo.z), chunk(hi.z));
            let many = |lo: i32, hi: i32| hi - lo >= 64;
            if many(x0, x1)
                || many(y0, y1)
                || many(z0, z1)
                || (x1 - x0 + 1) * (y1 - y0 + 1) * (z1 - z0 + 1) > 64
            {
                return true; // huge: just look
            }
            (x0..=x1).any(|x| (y0..=y1).any(|y| (z0..=z1).any(|z| chunks.contains(&(x, y, z)))))
        };
        let mut wet: HashMap<RigidBodyHandle, f32> = HashMap::new();
        for spec in specs {
            let loose = matches!(spec.role, Role::Dynamic | Role::Member { .. });
            if !loose || spec.floats == Some(false) || !near_water(spec) {
                continue;
            }
            let Some(entry) = self.parts.get(&spec.id) else { continue };
            let (under, middle) = submerged(voxels, spec.pos, spec.rot(), spec.size);
            if under <= 0.0 {
                continue;
            }
            let volume = self.world.colliders.get(entry.collider).map_or(0.0, |c| c.volume());
            let Some(body) = self.world.bodies.get_mut(entry.parent) else { continue };
            if !body.is_dynamic() {
                continue;
            }
            let lift = RVec::new(0.0, WATER_DENSITY * volume * under * gravity, 0.0);
            body.add_force_at_point(lift, RVec::new(middle.x, middle.y, middle.z), true);
            let w = wet.entry(entry.parent).or_insert(0.0);
            *w = w.max(under);
        }
        for (handle, under) in wet {
            if let Some(body) = self.world.bodies.get_mut(handle) {
                let drag = WATER_DRAG * under;
                if body.linear_damping() < drag {
                    body.set_linear_damping(drag);
                    body.set_angular_damping(drag);
                }
            }
        }
    }

    /// Brings the world in line with `specs`, runs it for `dt` seconds,
    /// and returns where every dynamic part ended up. `velocities` and
    /// `spins` are read for dynamic parts before the step (scripts and
    /// movers set them) and written back after.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn step(
        &mut self,
        tree: &InstanceTree,
        specs: &[Spec],
        ignored: Ignored<'_>,
        riders: &HashSet<(InstanceId, InstanceId)>,
        groups: &crate::physics::Groups,
        velocities: &mut HashMap<InstanceId, Vec3>,
        spins: &mut HashMap<InstanceId, Vec3>,
        voxels: Option<&Voxels>,
        joints: &[JointSpec],
        gravity: f32,
        (wind, air): (Vec3, f32),
        dt: f32,
    ) -> Vec<Moved> {
        self.setup();
        if joints.is_empty() && !specs.iter().any(|s| matches!(s.role, Role::Dynamic | Role::Member { .. })) {
            self.idle = true;
            self.grounded.clear();
            return Vec::new();
        }
        self.sync_terrain(voxels, specs);
        self.steps += 1;
        let steps = self.steps;
        // Most are anchored parts just as they were: nothing to do for those.
        let mut changed: Vec<&Spec> = Vec::new();
        for spec in specs {
            if let Some(entry) = self.parts.get_mut(&spec.id) {
                entry.wanted = steps;
                if spec.role == Role::Fixed
                    && entry.pose == (spec.pos, spec.orientation)
                    && entry.friction == spec.friction
                    && entry.weights == spec.weights
                    && entry.belt == spec.belt
                    && entry.key == Key::of(spec)
                {
                    continue;
                }
            }
            changed.push(spec);
        }
        self.drop_unwanted(tree);
        self.moving.clear();
        self.moving.extend(changed.iter().filter(|s| s.role != Role::Fixed).map(|s| s.id));

        // Bodies first, then the members riding on them.
        let mut kinematic: Vec<(RigidBodyHandle, Pose, Pose)> = Vec::new();
        let (members, owners): (Vec<&Spec>, Vec<&Spec>) =
            changed.into_iter().partition(|s| matches!(s.role, Role::Member { .. }));
        for spec in owners {
            let key = Key::of(spec);
            let fits = self.parts.get(&spec.id).map(|e| e.key == key);
            if fits == Some(false) {
                self.remove_entry(spec.id);
            }
            let pose = || pose_of(spec.pos, spec.rot());
            if fits != Some(true) {
                let builder = match spec.role {
                    Role::Fixed => RigidBodyBuilder::fixed(),
                    Role::Kinematic => RigidBodyBuilder::kinematic_position_based(),
                    _ => RigidBodyBuilder::dynamic()
                        .linvel(rv(velocities.get(&spec.id).copied().unwrap_or_default()))
                        .angvel(rv(spins.get(&spec.id).copied().unwrap_or_default()))
                        .soft_ccd_prediction(SOFT_CCD),
                };
                let body = self.world.insert_body(builder.pose(pose()).user_data(id_bits(spec.id)));
                let bodies = &mut self.world.bodies;
                let collider =
                    self.world.colliders.insert_with_parent(collider_for(spec, Pose::IDENTITY), body, bodies);
                self.parts.insert(
                    spec.id,
                    Entry {
                        body: Some(body),
                        collider,
                        parent: body,
                        key,
                        pose: (spec.pos, spec.orientation),
                        offset: (Vec3::ZERO, Quat::IDENTITY),
                        velocity: (RVec::NAN, RVec::NAN),
                        turn: spec.rot(),
                        friction: spec.friction,
                        weights: spec.weights,
                        belt: spec.belt,
                        wanted: steps,
                    },
                );
                if spec.role != Role::Dynamic {
                    continue;
                }
            }
            let Some(entry) = self.parts.get_mut(&spec.id) else { continue };
            set_surface(&mut self.world.colliders, entry, spec);
            let Some(handle) = entry.body else { continue };
            let moved = entry.pose != (spec.pos, spec.orientation);
            match spec.role {
                Role::Fixed => {
                    if moved {
                        self.world.bodies[handle].set_position(pose(), true);
                    }
                }
                Role::Kinematic => {
                    let pose = pose();
                    let from = *self.world.bodies[handle].position();
                    if from == pose {
                        entry.pose = (spec.pos, spec.orientation);
                        continue;
                    }
                    let far = self.idle || (lv(from.translation) - spec.pos).length() > 20.0;
                    if far {
                        self.world.bodies[handle].set_position(pose, true);
                    }
                    kinematic.push((handle, if far { pose } else { from }, pose));
                }
                _ => {
                    let v = rv(velocities.get(&spec.id).copied().unwrap_or_default());
                    let w = rv(spins.get(&spec.id).copied().unwrap_or_default());
                    // In water, what holds a part up is worked out below,
                    // from how much of it is under. (A character's body
                    // hangs there: it swims by itself.)
                    let (scale, damping) = match spec.floats {
                        Some(false) => (0.0, 3.0),
                        _ => (1.0, 0.0),
                    };
                    let (was_v, was_w) = entry.velocity;
                    let same = {
                        let body = &self.world.bodies[handle];
                        !moved
                            && !was_v.is_nan()
                            && body.gravity_scale() == scale
                            && body.linear_damping() == damping
                            && body.user_force() == RVec::ZERO
                            && (v - was_v).length_squared() <= 1e-10
                            && (w - was_w).length_squared() <= 1e-10
                    };
                    if same {
                        continue;
                    }
                    let body = &mut self.world.bodies[handle];
                    // Moved by a script since the last step: put it there.
                    if moved {
                        body.set_position(pose(), true);
                        entry.turn = spec.rot();
                    }
                    if body.gravity_scale() != scale {
                        body.set_gravity_scale(scale, true);
                    }
                    body.reset_forces(false);
                    body.reset_torques(false);
                    // Something (a script, a mover) changed how it moves
                    // since the last step: push it that much over this step,
                    // so a push that cancels gravity holds it exactly still.
                    if was_v.is_nan() {
                        body.set_linvel(v, true);
                        body.set_angvel(w, true);
                    } else {
                        let dv = v - was_v;
                        if dv.length_squared() > 1e-10 && dt > 0.0 {
                            let mass = body.mass().max(1e-3);
                            body.add_force(dv * (mass / dt), true);
                        }
                        if (w - was_w).length_squared() > 1e-10 {
                            body.set_angvel(w, true);
                        }
                    }
                    if body.linear_damping() != damping {
                        body.set_linear_damping(damping);
                        body.set_angular_damping(damping);
                    }
                }
            }
            entry.pose = (spec.pos, spec.orientation);
        }
        for spec in members {
            let Role::Member { root, offset } = spec.role else { continue };
            let Some(parent) = self.parts.get(&root).and_then(|e| e.body) else { continue };
            let key = Key::of(spec);
            if self.parts.get(&spec.id).is_some_and(|e| e.key != key || e.parent != parent) {
                self.remove_entry(spec.id);
            }
            let local = pose_of(offset.0, offset.1);
            match self.parts.get_mut(&spec.id) {
                Some(entry) => {
                    set_surface(&mut self.world.colliders, entry, spec);
                    if entry.offset != offset {
                        let (_, shape_local) = shape_for(spec.size, spec.shape);
                        if let Some(c) = self.world.colliders.get_mut(entry.collider) {
                            c.set_position_wrt_parent(local * shape_local);
                        }
                        entry.offset = offset;
                    }
                    entry.pose = (spec.pos, spec.orientation);
                }
                None => {
                    let bodies = &mut self.world.bodies;
                    let collider =
                        self.world.colliders.insert_with_parent(collider_for(spec, local), parent, bodies);
                    self.parts.insert(
                        spec.id,
                        Entry {
                            body: None,
                            collider,
                            parent,
                            key,
                            pose: (spec.pos, spec.orientation),
                            offset,
                            velocity: (RVec::ZERO, RVec::ZERO),
                            turn: Quat::IDENTITY,
                            friction: spec.friction,
                            weights: spec.weights,
                            belt: spec.belt,
                            wanted: steps,
                        },
                    );
                }
            }
        }

        self.idle = false;
        self.float(specs, voxels, gravity);
        self.blow(specs, wind, air);
        self.sync_joints(joints);
        self.drive_servos(gravity, dt);

        // Run it in slices (a sixtieth of a second at a good frame rate,
        // longer when frames are slow, at most four: more would make slow
        // frames slower still), sliding kinematic parts along to where they
        // are going.
        self.world.gravity = RVec::new(0.0, -gravity, 0.0);
        let p = &mut self.world.integration_parameters;
        let firm = (gravity.abs() / p.length_unit / 9.81).sqrt().clamp(1.0, 3.0);
        p.contact_softness.natural_frequency =
            SpringCoefficients::<f32>::contact_defaults().natural_frequency * firm;
        p.static_contact_softness.natural_frequency =
            SpringCoefficients::<f32>::contact_static_defaults().natural_frequency * firm;
        let rate = if crate::physics::WEB { 30.0 } else { 45.0 };
        let slices = ((dt * rate).ceil() as usize).clamp(1, 4);
        for spec in specs.iter().filter(|s| s.role == Role::Dynamic) {
            let Some(handle) = self.parts.get(&spec.id).and_then(|e| e.body) else { continue };
            let Some(body) = self.world.bodies.get_mut(handle) else { continue };
            let reach = (body.linvel().length() * dt * 1.5).clamp(SOFT_CCD, MOST_SOFT_CCD);
            if (reach - body.soft_ccd_prediction()).abs() > 1.0 {
                body.set_soft_ccd_prediction(reach);
            }
        }
        self.world.integration_parameters.dt = dt / slices as f32;
        #[cfg(not(target_arch = "wasm32"))]
        self.world.set_thread_pool(threads_for(specs.iter().filter(|s| s.role == Role::Dynamic).count()));
        let filter = Filter { ignored, riders, groups, parts: &self.parts, pairs: Default::default() };
        for k in 1..=slices {
            filter.pairs.store(0, std::sync::atomic::Ordering::Relaxed);
            let t = k as f32 / slices as f32;
            for (handle, from, to) in &kinematic {
                let at = from.lerp(to, t);
                self.world.bodies[*handle].set_next_kinematic_position(at);
            }
            self.world.step_with_events(&filter, &());
        }

        // Read back the dynamic parts.
        let mut moved = Vec::new();
        self.grounded.clear();
        for spec in specs.iter().filter(|s| s.role == Role::Dynamic) {
            let Some(entry) = self.parts.get_mut(&spec.id) else { continue };
            let Some(handle) = entry.body else { continue };
            let body = &self.world.bodies[handle];
            let pos = lv(body.position().translation);
            let rot = lq(body.position().rotation).normalize();
            entry.velocity = (body.linvel(), body.angvel());
            let (velocity, spin) = (lv(body.linvel()), lv(body.angvel()));
            let orientation = crate::physics::degrees_of(rot);
            entry.pose = (pos, orientation);
            let turns = (std::mem::replace(&mut entry.turn, rot), rot);
            velocities.insert(spec.id, velocity);
            if spin.length() > 1e-5 {
                spins.insert(spec.id, spin);
            } else {
                spins.remove(&spec.id);
            }
            // Resting on something: a contact pushing it up.
            let on_ground = body.colliders().iter().any(|&c| {
                self.world.narrow_phase.contact_pairs_with(c).any(|pair| {
                    let PairContacts::Rigid(contacts) = &pair.contacts else { return false };
                    let first = pair.collider1 == c;
                    contacts.manifolds.iter().any(|m| {
                        let up = if first { -m.data.normal.y } else { m.data.normal.y };
                        up > 0.5 && m.points.iter().any(|p| p.dist < 0.1)
                    })
                })
            });
            if on_ground {
                self.grounded.insert(spec.id);
            }
            moved.push(Moved { id: spec.id, pos, orientation, turns });
        }
        moved
    }

    /// The body a part moves with, and where the part sits on it.
    fn body_of(&self, part: InstanceId) -> Option<(RigidBodyHandle, Pose)> {
        let entry = self.parts.get(&part)?;
        match entry.body {
            Some(body) => Some((body, Pose::IDENTITY)),
            None => Some((entry.parent, pose_of(entry.offset.0, entry.offset.1))),
        }
    }

    /// Makes, changes and removes joints to match `specs`.
    fn sync_joints(&mut self, specs: &[JointSpec]) {
        let live: HashSet<InstanceId> = specs.iter().map(|s| s.id).collect();
        let gone: Vec<InstanceId> = self.joints.keys().filter(|id| !live.contains(*id)).copied().collect();
        for id in gone {
            if let Some((handle, ..)) = self.joints.remove(&id) {
                self.world.remove_impulse_joint(handle);
            }
        }
        for spec in specs {
            let (Some((b0, at0)), Some((b1, at1))) = (self.body_of(spec.part0), self.body_of(spec.part1))
            else {
                continue;
            };
            if b0 == b1 {
                continue;
            }
            // Joints go when their bodies do; and a joint whose ends changed is made again.
            let stale = match self.joints.get(&spec.id) {
                Some((handle, old, o0, o1)) => {
                    self.world.impulse_joints.get(*handle).is_none()
                        || (*o0, *o1) != (b0, b1)
                        || old.frame0 != spec.frame0
                        || old.frame1 != spec.frame1
                        || std::mem::discriminant(&old.kind) != std::mem::discriminant(&spec.kind)
                }
                None => true,
            };
            if stale {
                if let Some((handle, ..)) = self.joints.remove(&spec.id) {
                    self.world.remove_impulse_joint(handle);
                }
                let f0 = at0 * pose_of(spec.frame0.0, spec.frame0.1);
                let f1 = at1 * pose_of(spec.frame1.0, spec.frame1.1);
                let mut joint = match spec.kind {
                    JointKind::Hinge { .. } => GenericJoint::new(JointAxesMask::LOCKED_REVOLUTE_AXES),
                    JointKind::Slider { .. } => GenericJoint::new(JointAxesMask::LOCKED_PRISMATIC_AXES),
                    JointKind::Cylinder { .. } => GenericJoint::new(
                        JointAxesMask::LIN_Y
                            | JointAxesMask::LIN_Z
                            | JointAxesMask::ANG_Y
                            | JointAxesMask::ANG_Z,
                    ),
                    JointKind::SlidingBall { .. } => {
                        GenericJoint::new(JointAxesMask::LIN_Y | JointAxesMask::LIN_Z)
                    }
                    JointKind::Plane => GenericJoint::new(JointAxesMask::LIN_X),
                    JointKind::Universal { .. } => {
                        GenericJoint::new(JointAxesMask::LIN_AXES | JointAxesMask::ANG_X)
                    }
                    JointKind::Torsion { .. } => GenericJoint::new(JointAxesMask::LOCKED_SPHERICAL_AXES),
                    JointKind::Ball { .. } => GenericJoint::new(JointAxesMask::LOCKED_SPHERICAL_AXES),
                    JointKind::Rope { length } | JointKind::Rod { length } => {
                        RopeJoint::new(length.max(0.01)).data
                    }
                    JointKind::Spring { length, stiffness, damping, .. } => {
                        SpringJoint::new(length, stiffness, damping).data
                    }
                };
                joint.set_local_frame1(f0).set_local_frame2(f1).set_contacts_enabled(false);
                // Tiny parts in a chain of joints (a steering knuckle
                // between car and wheel) are too easily twisted for the
                // solver to keep the joints together: give them some heft.
                for b in [b0, b1] {
                    if let Some(body) = self.world.bodies.get_mut(b)
                        && body.is_dynamic()
                        && self.steadied.insert(b)
                    {
                        body.set_additional_mass_properties(
                            MassProperties::new(RVec::ZERO, 0.0, RVec::splat(JOINT_INERTIA)),
                            true,
                        );
                    }
                }
                let mass = |b: RigidBodyHandle| {
                    self.world.bodies.get(b).filter(|b| b.is_dynamic()).map(|b| b.mass())
                };
                let ratio = match (mass(b0), mass(b1)) {
                    (Some(m0), Some(m1)) if m0 > 0.0 && m1 > 0.0 => m0.max(m1) / m0.min(m1),
                    _ => 1.0,
                };
                let extra = if ratio > UNEVEN_JOINT { UNEVEN_JOINT_SUBSTEPS } else { JOINT_SUBSTEPS };
                for b in [b0, b1] {
                    if let Some(body) = self.world.bodies.get_mut(b)
                        && body.is_dynamic()
                        && body.additional_solver_iterations() < extra
                    {
                        body.set_additional_solver_iterations(extra);
                    }
                }
                let handle = self.world.insert_impulse_joint(b0, b1, joint);
                self.joints.insert(spec.id, (handle, *spec, b0, b1));
            }
            let Some((handle, old, ..)) = self.joints.get_mut(&spec.id) else { continue };
            let changed = stale || old.kind != spec.kind;
            *old = *spec;
            if !changed {
                continue;
            }
            let Some(joint) = self.world.impulse_joints.get_mut(*handle, true) else { continue };
            match spec.kind {
                JointKind::Hinge { motor, limits, .. } => {
                    match limits {
                        Some((lo, hi)) => {
                            joint.data.set_limits(JointAxis::AngX, [lo, hi]);
                        }
                        None => joint.data.limit_axes.remove(JointAxesMask::ANG_X),
                    }
                    // Servos are also pushed round by `drive_servos`.
                    let (speed, torque) = motor.unwrap_or((0.0, 0.0));
                    joint.data.set_motor_model(JointAxis::AngX, MotorModel::ForceBased);
                    joint.data.set_motor_velocity(
                        JointAxis::AngX,
                        speed,
                        if motor.is_some() { 1e6 } else { 0.0 },
                    );
                    joint.data.set_motor_max_force(JointAxis::AngX, torque);
                }
                JointKind::Slider { limits, drive } | JointKind::SlidingBall { limits, drive } => {
                    slide(&mut joint.data, limits, drive);
                }
                JointKind::Cylinder { limits, drive, spin, angles } => {
                    slide(&mut joint.data, limits, drive);
                    match angles {
                        Some((lo, hi)) => {
                            joint.data.set_limits(JointAxis::AngX, [lo, hi]);
                        }
                        None => joint.data.limit_axes.remove(JointAxesMask::ANG_X),
                    }
                    let (speed, torque) = spin.unwrap_or((0.0, 0.0));
                    joint.data.set_motor_model(JointAxis::AngX, MotorModel::ForceBased);
                    joint.data.set_motor_velocity(
                        JointAxis::AngX,
                        speed,
                        if spin.is_some() { 1e6 } else { 0.0 },
                    );
                    joint.data.set_motor_max_force(JointAxis::AngX, torque);
                }
                JointKind::Plane => {}
                JointKind::Universal { cone } => bend_limits(&mut joint.data, cone),
                JointKind::Torsion { stiffness, damping, most, cone } => {
                    bend_limits(&mut joint.data, cone);
                    for axis in [JointAxis::AngY, JointAxis::AngZ] {
                        joint.data.set_motor_model(axis, MotorModel::ForceBased);
                        joint.data.set_motor_position(axis, 0.0, stiffness, damping);
                        joint.data.set_motor_max_force(axis, most);
                    }
                }
                JointKind::Ball { cone, twist } => {
                    match cone {
                        Some(c) => {
                            joint.data.set_limits(JointAxis::AngY, [-c, c]);
                            joint.data.set_limits(JointAxis::AngZ, [-c, c]);
                        }
                        None => joint.data.limit_axes.remove(JointAxesMask::ANG_Y | JointAxesMask::ANG_Z),
                    }
                    match twist {
                        Some((lo, hi)) => {
                            joint.data.set_limits(JointAxis::AngX, [lo, hi]);
                        }
                        None => joint.data.limit_axes.remove(JointAxesMask::ANG_X),
                    }
                }
                JointKind::Rope { length } => {
                    joint.data.set_limits(JointAxis::LinX, [0.0, length.max(0.0)]);
                }
                JointKind::Rod { length } => {
                    joint.data.set_limits(JointAxis::LinX, [length.max(0.0), length.max(0.0)]);
                }
                JointKind::Spring { length, stiffness, damping, most } => {
                    joint.data.set_motor_position(JointAxis::LinX, length, stiffness, damping);
                    joint.data.set_motor_max_force(JointAxis::LinX, most);
                }
            }
        }
    }

    /// Turns each servo's part with a torque about the hinge: enough to
    /// reach its wanted speed over `dt` and to hold the part up against
    /// gravity, but no more than the servo's torque. (The solver's own
    /// motor, which servos keep too, only sees a part's turning weight
    /// about its middle, so alone it is far too weak for an arm held out
    /// from its hinge; it does hold the hinge firm against knocks.)
    fn drive_servos(&mut self, gravity: f32, dt: f32) {
        if dt <= 0.0 {
            return;
        }
        let links: Vec<(RigidBodyHandle, RigidBodyHandle)> =
            self.joints.values().map(|j| (j.2, j.3)).collect();
        for (_, spec, b0, b1) in self.joints.values() {
            let JointKind::Hinge { motor: Some((speed, most)), servo: true, .. } = spec.kind else {
                continue;
            };
            let (Some(body0), Some(body1)) = (self.world.bodies.get(*b0), self.world.bodies.get(*b1)) else {
                continue;
            };
            let frame = *body0.position() * pose_of(spec.frame0.0, spec.frame0.1);
            let axis = frame.rotation * RVec::X;
            let pivot = frame.translation;
            let spin = (body1.angvel() - body0.angvel()).dot(axis);
            // Everything it turns: its part, and what hangs from that on
            // other joints (a wheel on a steering knuckle).
            let mut carried = vec![*b1];
            let mut i = 0;
            while i < carried.len() && carried.len() < 16 {
                let from = carried[i];
                for &(a, b) in &links {
                    if a == from && b != *b0 && !carried.contains(&b) {
                        carried.push(b);
                    }
                }
                i += 1;
            }
            // How hard each one is to turn about the hinge: by spinning
            // it about its own middle, and by swinging its middle round.
            let (mut shares, mut inertia, mut sag) = (Vec::new(), 0.0, 0.0);
            for handle in &carried {
                let Some(body) = self.world.bodies.get(*handle).filter(|b| b.is_dynamic()) else { continue };
                let turn = (body.mass_properties().effective_world_inv_inertia * axis).dot(axis);
                let own = if turn > 0.0 { 1.0 / turn } else { 0.0 };
                let mass = body.mass();
                let arm = body.center_of_mass() - pivot;
                let lever = axis.cross(arm);
                let swing = mass * lever.length_squared();
                inertia += own + swing;
                let weight = RVec::new(0.0, -gravity * mass * body.gravity_scale(), 0.0);
                sag += arm.cross(weight).dot(axis);
                shares.push((*handle, own, swing, lever, body.center_of_mass()));
            }
            if inertia <= 0.0 {
                continue;
            }
            let torque = crate::clamp_lenient(inertia * (speed - spin) / dt - sag, -most, most);
            // Share the torque out by how much each takes to turn. A part
            // held out from the hinge has its middle pushed round (as
            // gravity does): twisting it there instead, the solver turns
            // that into swinging about the hinge only slowly.
            let dynamic0 = body0.is_dynamic();
            for (handle, own, swing, lever, at) in shares {
                let twist = axis * (torque * own / inertia);
                let reach = lever.length_squared();
                let push = if reach > 1e-6 { lever * (torque * swing / inertia / reach) } else { RVec::ZERO };
                let body = &mut self.world.bodies[handle];
                body.add_torque(twist, true);
                body.add_force(push, true);
                if dynamic0 {
                    let base = &mut self.world.bodies[*b0];
                    base.add_torque(-twist, true);
                    base.add_force_at_point(-push, at, true);
                }
            }
        }
    }

    /// Whether a dynamic part ended the last step resting on something.
    pub(crate) fn is_grounded(&self, id: InstanceId) -> bool {
        self.grounded.contains(&id)
    }

    pub(crate) fn touching(&self, id: InstanceId) -> Option<(Vec<InstanceId>, bool)> {
        let handle = self.parts.get(&id)?.body?;
        let body = self.world.bodies.get(handle)?;
        let (mut parts, mut terrain) = (Vec::new(), false);
        for &c in body.colliders() {
            for pair in self.world.narrow_phase.contact_pairs_with(c) {
                let PairContacts::Rigid(contacts) = &pair.contacts else { continue };
                if !contacts.manifolds.iter().any(|m| m.points.iter().any(|p| p.dist < 0.1)) {
                    continue;
                }
                let other = if pair.collider1 == c { pair.collider2 } else { pair.collider1 };
                let Some(other) = self.world.colliders.get(other) else { continue };
                if other.user_data == u128::MAX {
                    terrain = true;
                } else {
                    parts.push(InstanceId::from_bits(other.user_data as u64));
                }
            }
        }
        Some((parts, terrain))
    }
}

/// Whether a terrain chunk is within reach (counted in chunks) of a centre.
fn within(&(centre, reach): &(Chunk, i32), key: Chunk) -> bool {
    centre.0.abs_diff(key.0).max(centre.1.abs_diff(key.1)).max(centre.2.abs_diff(key.2)) <= reach as u32
}
