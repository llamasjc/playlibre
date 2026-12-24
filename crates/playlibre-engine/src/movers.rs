//! Movers and constraints: things that push loose parts around while
//! playing. Each one acts on the assembly its attachment's part belongs to
//! (see [`weld`](crate::weld)), by changing that assembly's velocity just
//! before the physics step.
//!
//! - `LinearVelocity` and `BodyVelocity` push towards a velocity.
//! - `VectorForce` and `BodyForce` push steadily.
//! - `AlignPosition` and `BodyPosition` pull towards a point, like a stiff
//!   spring with damping.
//! - `RopeConstraint` keeps two attachments within a length.
//! - `SpringConstraint` pulls two attachments towards a length.
//! - `AngularVelocity` and `BodyAngularVelocity` spin towards an angular
//!   velocity. An assembly spins about its root part's middle.
//! - `AlignOrientation` and `BodyGyro` turn towards an orientation (another
//!   attachment's, or their CFrame's), like a stiff spring with damping.
//! - `Torque` turns steadily, about Attachment0's axes.
//! - `RodConstraint` keeps two attachments exactly a length apart.
//! - `NoCollisionConstraint` lets two parts pass through each other.
//!
//! Ropes and springs between loose and anchored parts are real joints in
//! the physics engine (returned by [`apply`]), so they pull at their
//! attachments and swing what hangs from them. Ones tied to a character
//! push its assembly instead, solved implicitly so even very stiff springs
//! stay steady.

use playlibre_instance::physical::Assembly;
use playlibre_instance::{
    CFrame, ClassKind, InstanceId, InstanceTree, Property, PropertyValue, Rotation, Vec3,
};
use playlibre_script::names;

use crate::hinge::{attachment_local, frame};
use crate::physics::{GRAVITY, JointKind, JointSpec, Physics};
use crate::weld::Welds;

/// Where an attachment is in the world, and the part it's on.
pub fn attachment_world(tree: &InstanceTree, attachment: InstanceId) -> Option<(Vec3, InstanceId)> {
    if tree.class(attachment).ok()? != ClassKind::Attachment || tree.is_destroyed(attachment).ok()? {
        return None;
    }
    let part = tree.parent(attachment).ok()??;
    if !tree.class(part).ok()?.is_physical() {
        return None;
    }
    let pos = tree.get_vec3(part, Property::Position)?;
    let rot = Rotation::from_orientation(tree.get_vec3(part, Property::Orientation).unwrap_or_default());
    let offset = tree.get_vec3(attachment, Property::Position).unwrap_or_default();
    Some((CFrame::new(pos, rot).point_to_world(offset), part))
}

/// One end of a constraint: the assembly it moves and how heavy that is.
#[derive(Debug, Clone, Copy)]
struct End {
    root: InstanceId,
    point: Vec3,
    /// 1 / mass, or 0 when nothing can move it (anchored).
    inv_mass: f32,
    /// What it moves with, unless that is anchored.
    whole: Option<Assembly>,
}

impl End {
    fn arm(&self) -> Vec3 {
        self.whole.map_or(Vec3::ZERO, |w| self.point - w.middle)
    }

    /// How fast the end itself moves.
    fn velocity(&self, physics: &Physics) -> Vec3 {
        if self.inv_mass <= 0.0 {
            return Vec3::ZERO;
        }
        physics.velocity(self.root) + physics.angular_velocity(self.root).cross(self.arm())
    }

    /// Pushes the end with `impulse`: off its assembly's middle that turns
    /// it as well, unless it is `centred`.
    fn push(&self, physics: &mut Physics, impulse: Vec3, centred: bool) {
        let Some(whole) = self.whole else { return };
        physics.set_velocity(self.root, physics.velocity(self.root) + impulse * self.inv_mass);
        if !centred {
            self.turn(physics, whole.spin_from(self.arm().cross(impulse)));
        }
    }

    fn turn(&self, physics: &mut Physics, more: Vec3) {
        if more.length() > 1e-6 {
            physics.set_angular_velocity(self.root, physics.angular_velocity(self.root) + more);
        }
    }

    /// How easily an impulse along `way` moves the end.
    fn give(&self, way: Vec3, centred: bool) -> f32 {
        let turning = self.whole.filter(|_| !centred).map_or(0.0, |w| {
            let arm = self.arm();
            w.spin_from(arm.cross(way)).cross(arm).dot(way)
        });
        self.inv_mass + turning.max(0.0)
    }

    /// How hard it is to turn along `turn`.
    fn inertia(&self, turn: Vec3) -> f32 {
        let axis = turn.normalize_or_zero();
        let axis = if axis == Vec3::ZERO { Vec3::new(0.0, 1.0, 0.0) } else { axis };
        self.whole.map_or(f32::INFINITY, |w| w.inertia_about(axis))
    }
}

/// Everything that moves with `root`, as one body.
fn whole(tree: &InstanceTree, welds: &Welds, root: InstanceId) -> Assembly {
    let body = crate::character::body_parts(tree, root);
    Assembly::of(tree, root, welds.carried_by(root).chain(body.into_iter().flatten()))
}

fn end_at(tree: &InstanceTree, welds: &Welds, part: InstanceId, point: Vec3) -> End {
    let root = welds.root_for(part);
    let root = crate::character::body_root(tree, root).unwrap_or(root);
    let anchored = tree.get_bool(root, Property::Anchored) != Some(false);
    let whole = (!anchored).then(|| whole(tree, welds, root));
    End { root, point, inv_mass: whole.map_or(0.0, |w| 1.0 / w.mass), whole }
}

fn end(tree: &InstanceTree, welds: &Welds, attachment: Option<InstanceId>) -> Option<End> {
    let (point, part) = attachment_world(tree, attachment?)?;
    Some(end_at(tree, welds, part, point))
}

/// The part a legacy body mover is inside, as an end.
fn parent_end(tree: &InstanceTree, welds: &Welds, mover: InstanceId) -> Option<End> {
    let part = tree.parent(mover).ok()??;
    if !tree.class(part).ok()?.is_physical() {
        return None;
    }
    let e = end_at(tree, welds, part, tree.get_vec3(part, Property::Position)?);
    (e.inv_mass > 0.0).then_some(e)
}

/// How a part is turned in the world.
fn part_turn(tree: &InstanceTree, part: InstanceId) -> bevy::math::Quat {
    let o = tree.get_vec3(part, Property::Orientation).unwrap_or_default();
    crate::physics::orientation_quat(o)
}

/// How an attachment is turned in the world.
fn attachment_turn(tree: &InstanceTree, attachment: InstanceId) -> Option<bevy::math::Quat> {
    attachment_local(tree, attachment)?;
    let part = tree.parent(attachment).ok()??;
    let o = tree.get_vec3(attachment, Property::Orientation).unwrap_or_default();
    Some(part_turn(tree, part) * crate::physics::orientation_quat(o))
}

/// The turn (axis times angle in radians, in world space) that takes `from` to `to`.
pub fn turn_between(from: bevy::math::Quat, to: bevy::math::Quat) -> Vec3 {
    let mut q = to * from.inverse();
    if q.w < 0.0 {
        q = -q;
    }
    let (axis, angle) = q.to_axis_angle();
    if angle.abs() < 1e-6 {
        return Vec3::ZERO;
    }
    Vec3::new(axis.x * angle, axis.y * angle, axis.z * angle)
}

fn enabled(tree: &InstanceTree, id: InstanceId) -> bool {
    !tree.class(id).is_ok_and(|c| c.has_property(Property::Enabled))
        || tree.get_bool(id, Property::Enabled) == Some(true)
}

fn number(tree: &InstanceTree, id: InstanceId, p: Property) -> f32 {
    tree.get_number(id, p).unwrap_or(0.0) as f32
}

fn vec(tree: &InstanceTree, id: InstanceId, p: Property) -> Vec3 {
    tree.get_vec3(id, p).unwrap_or_default()
}

fn kept(tree: &InstanceTree, id: InstanceId, name: &str) -> Option<PropertyValue> {
    tree.get_extra(id, name).ok().flatten()
}

fn kept_number(tree: &InstanceTree, id: InstanceId, name: &str) -> Option<f32> {
    match kept(tree, id, name) {
        Some(PropertyValue::Number(n)) if n.is_finite() => Some(n as f32),
        _ => None,
    }
}

fn kept_bool(tree: &InstanceTree, id: InstanceId, name: &str) -> Option<bool> {
    match kept(tree, id, name) {
        Some(PropertyValue::Bool(b)) => Some(b),
        _ => None,
    }
}

fn kept_vec(tree: &InstanceTree, id: InstanceId, name: &str) -> Option<Vec3> {
    match kept(tree, id, name) {
        Some(PropertyValue::Vec3(v)) => Some(v),
        _ => None,
    }
}

fn second(tree: &InstanceTree, id: InstanceId) -> Option<InstanceId> {
    crate::kept_joints::attachment(tree, id, Property::Attachment1, "Attachment1")
}

/// Turns a vector given in a constraint's RelativeTo frame (Attachment0 0,
/// Attachment1 1, World 2) into world space.
fn in_world(tree: &InstanceTree, id: InstanceId, v: Vec3, default: i64) -> Vec3 {
    let relative = kept_number(tree, id, "RelativeTo").map_or(default, |n| n as i64);
    let attachment = match relative {
        0 => tree.get_ref(id, Property::Attachment0),
        1 => second(tree, id),
        _ => None,
    };
    match attachment.and_then(|a| attachment_turn(tree, a)) {
        Some(turn) => {
            let w = turn * bevy::math::Vec3::new(v.x, v.y, v.z);
            Vec3::new(w.x, w.y, w.z)
        }
        None => v,
    }
}

/// The most force a constraint with ForceLimitMode and MaxAxesForce can
/// push with, per unit mass, on `accel`.
fn limit_force(tree: &InstanceTree, id: InstanceId, accel: Vec3, max: f32, inv_mass: f32) -> Vec3 {
    if kept_bool(tree, id, "ForceLimitsEnabled") == Some(false) {
        return accel;
    }
    if kept_number(tree, id, "ForceLimitMode") == Some(1.0) {
        let most = kept_vec(tree, id, "MaxAxesForce").unwrap_or(Vec3::new(1000.0, 1000.0, 1000.0));
        let most = in_world(tree, id, most, 2);
        return clamp_axes(accel, most * inv_mass);
    }
    clamp_length(accel, max)
}

/// Where a rope's winch has wound it to, per rope.
#[derive(Debug, Default)]
pub struct Winches(std::collections::HashMap<InstanceId, f32>);

impl Winches {
    /// A rope's length this step: its Length, or, while its winch is on,
    /// moved towards WinchTarget at WinchSpeed.
    pub fn length(&mut self, tree: &InstanceTree, rope: InstanceId, dt: f32) -> f32 {
        let length = tree.get_number(rope, Property::Length).unwrap_or(0.0) as f32;
        if kept_bool(tree, rope, "WinchEnabled") != Some(true) {
            self.0.remove(&rope);
            return length.max(0.0);
        }
        let now = self.0.entry(rope).or_insert(length);
        let target = kept_number(tree, rope, "WinchTarget").unwrap_or(0.0).max(0.0);
        let speed = kept_number(tree, rope, "WinchSpeed").unwrap_or(2.0).max(0.0);
        let step = speed * dt;
        *now = if (target - *now).abs() <= step { target } else { *now + step * (target - *now).signum() };
        now.max(0.0)
    }
}

thread_local! {
    static WINCHES: std::cell::RefCell<Winches> = std::cell::RefCell::new(Winches::default());
}

#[cfg(feature = "view")]
pub(crate) fn take_winches() -> Winches {
    WINCHES.take()
}

#[cfg(feature = "view")]
pub(crate) fn put_winches(winches: Winches) {
    WINCHES.set(winches);
}

fn rope_length(tree: &InstanceTree, rope: InstanceId, dt: f32) -> f32 {
    WINCHES.with(|w| w.borrow_mut().length(tree, rope, dt))
}

fn clamp_length(v: Vec3, max: f32) -> Vec3 {
    let len = v.length();
    if len > max && len > 0.0 { v * (max / len) } else { v }
}

fn clamp_axes(v: Vec3, max: Vec3) -> Vec3 {
    // A NaN limit (a script can set one) holds nothing back, rather than
    // stopping the game: `clamp` panics on NaN bounds.
    let m = |a: f32| if a.is_nan() { 0.0 } else { a.abs() };
    let c = |x: f32, a: f32| if x.is_nan() { 0.0 } else { x.clamp(-m(a), m(a)) };
    Vec3::new(c(v.x, max.x), c(v.y, max.y), c(v.z, max.z))
}

/// The velocity change (this step) of a mass on an implicit spring-damper
/// pulling it towards `target`: stiffness `k` and damping `c` per unit mass.
fn spring_dv(pos: Vec3, vel: Vec3, target: Vec3, k: f32, c: f32, dt: f32) -> Vec3 {
    let new_v = (vel + (target - pos) * (k * dt)) / (1.0 + c * dt + k * dt * dt);
    new_v - vel
}

/// The most force a spring pulls with.
fn most_pull(tree: &InstanceTree, spring: InstanceId) -> f32 {
    kept_number(tree, spring, "MaxForce").map_or(1e30, |n| n.clamp(0.0, 1e30))
}

/// How the assembly a mover works relative to moves: Attachment1's, when
/// `RelativeTo` says so.
fn relative_to(tree: &InstanceTree, id: InstanceId, other: Option<End>) -> Option<End> {
    other.filter(|e| e.inv_mass > 0.0 && kept_number(tree, id, "RelativeTo") == Some(1.0))
}

/// The turn that takes the X axis of `from` to that of `to`, the short way.
fn axis_turn(from: bevy::math::Quat, to: bevy::math::Quat) -> Vec3 {
    let (a, b) = (from * bevy::math::Vec3::X, to * bevy::math::Vec3::X);
    turn_between(bevy::math::Quat::IDENTITY, bevy::math::Quat::from_rotation_arc(a, b))
}

/// A rope or spring as a joint, when both ends are parts the physics
/// engine moves itself (not a character).
fn as_joint(
    tree: &InstanceTree,
    welds: &Welds,
    id: InstanceId,
    class: ClassKind,
    dt: f32,
) -> Option<JointSpec> {
    if class == ClassKind::SpringConstraint && kept_bool(tree, id, "LimitsEnabled") == Some(true) {
        return None;
    }
    let (l0, p0) = attachment_local(tree, tree.get_ref(id, Property::Attachment0)?)?;
    let (l1, p1) = attachment_local(tree, tree.get_ref(id, Property::Attachment1)?)?;
    let character = |p: InstanceId| tree.name(welds.root_for(p)) == Ok(names::character::ROOT_PART);
    if character(p0) || character(p1) || welds.root_for(p0) == welds.root_for(p1) {
        return None;
    }
    let kind = if class == ClassKind::RopeConstraint {
        JointKind::Rope { length: rope_length(tree, id, dt) }
    } else if class == ClassKind::RodConstraint {
        JointKind::Rod { length: number(tree, id, Property::Length).max(0.0) }
    } else {
        JointKind::Spring {
            length: number(tree, id, Property::FreeLength).max(0.0),
            stiffness: number(tree, id, Property::Stiffness).max(0.0),
            damping: number(tree, id, Property::Damping).max(0.0),
            most: most_pull(tree, id),
        }
    };
    Some(JointSpec { id, part0: p0, part1: p1, frame0: frame(l0), frame1: frame(l1), kind })
}

/// Applies every enabled mover and constraint in the workspace, and
/// returns the ropes and springs to hand physics as joints. Call after
/// [`Welds::before_physics`] and before [`Physics::step`].
pub fn apply(
    tree: &InstanceTree,
    welds: &Welds,
    physics: &mut Physics,
    drags: &[playlibre_script::DragGoal],
    dt: f32,
) -> Vec<JointSpec> {
    let mut joints = Vec::new();
    if dt <= 0.0 {
        return joints;
    }
    let ws = tree.workspace();
    let gravity = tree.get_number(ws, Property::Gravity).map_or(GRAVITY, |g| g as f32);
    let up = Vec3::new(0.0, gravity, 0.0);
    // Velocities this step will end with if nothing else pushes: physics
    // adds gravity during the step, so constraints aim for what's left.
    let predicted = |physics: &Physics, e: &End| {
        if e.inv_mass > 0.0 { physics.velocity(e.root) - up * dt } else { Vec3::ZERO }
    };
    let push = |physics: &mut Physics, e: &End, dv: Vec3| {
        if e.inv_mass > 0.0 {
            let v = physics.velocity(e.root);
            physics.set_velocity(e.root, v + dv);
        }
    };

    // Each kind is looked up on its own: the tree keeps those lists while
    // none of their instances come or go, where a walk of the whole
    // workspace every step cost more than the movers themselves.
    const MOVERS: [ClassKind; 15] = [
        ClassKind::LinearVelocity,
        ClassKind::VectorForce,
        ClassKind::AlignPosition,
        ClassKind::RopeConstraint,
        ClassKind::SpringConstraint,
        ClassKind::BodyVelocity,
        ClassKind::BodyPosition,
        ClassKind::BodyForce,
        ClassKind::AngularVelocity,
        ClassKind::BodyAngularVelocity,
        ClassKind::AlignOrientation,
        ClassKind::BodyGyro,
        ClassKind::Torque,
        ClassKind::RodConstraint,
        ClassKind::NoCollisionConstraint,
    ];
    let found: Vec<(ClassKind, InstanceId)> = MOVERS
        .iter()
        .flat_map(|&kind| {
            tree.descendants_of_class(ws, kind)
                .into_iter()
                .filter(move |id| tree.class(*id).is_ok_and(|c| c == kind))
                .map(move |id| (kind, id))
        })
        .collect();
    for (class, id) in found {
        if !enabled(tree, id) {
            continue;
        }
        let a0 = tree.get_ref(id, Property::Attachment0);
        let a1 = second(tree, id);
        match class {
            ClassKind::LinearVelocity => {
                let Some(e) = end(tree, welds, a0).filter(|e| e.inv_mass > 0.0) else { continue };
                let base = relative_to(tree, id, end(tree, welds, a1)).filter(|b| b.root != e.root);
                let v = physics.velocity(e.root) - base.map_or(Vec3::ZERO, |b| b.velocity(physics));
                let mode = kept_number(tree, id, "VelocityConstraintMode").map_or(2, |n| n as i64);
                // Reach the target this step if the force allows, holding against gravity too.
                let accel = match mode {
                    0 => {
                        let dir = kept_vec(tree, id, "LineDirection").unwrap_or(Vec3::new(1.0, 0.0, 0.0));
                        let dir = in_world(tree, id, dir, 2).normalize_or_zero();
                        let speed = kept_number(tree, id, "LineVelocity").unwrap_or(0.0);
                        dir * ((speed - v.dot(dir)) / dt + up.dot(dir))
                    }
                    1 => {
                        let a = kept_vec(tree, id, "PrimaryTangentAxis").unwrap_or(Vec3::new(1.0, 0.0, 0.0));
                        let b =
                            kept_vec(tree, id, "SecondaryTangentAxis").unwrap_or(Vec3::new(0.0, 1.0, 0.0));
                        let (a, b) = (
                            in_world(tree, id, a, 2).normalize_or_zero(),
                            in_world(tree, id, b, 2).normalize_or_zero(),
                        );
                        let plane = match kept(tree, id, "PlaneVelocity") {
                            Some(PropertyValue::Vec2(p)) => p,
                            _ => playlibre_instance::Vec2::ZERO,
                        };
                        a * ((plane.x - v.dot(a)) / dt + up.dot(a))
                            + b * ((plane.y - v.dot(b)) / dt + up.dot(b))
                    }
                    _ => {
                        let target = in_world(tree, id, vec(tree, id, Property::VectorVelocity), 2);
                        (target - v) / dt + up
                    }
                };
                let max = number(tree, id, Property::MaxForce) * e.inv_mass;
                let impulse = limit_force(tree, id, accel, max, e.inv_mass) * (dt / e.inv_mass);
                match base.filter(|_| kept_bool(tree, id, "ReactionForceEnabled") != Some(false)) {
                    Some(b) => {
                        let share = e.inv_mass / (e.inv_mass + b.inv_mass);
                        e.push(physics, impulse * share, true);
                        b.push(physics, impulse * -share, true);
                    }
                    None => e.push(physics, impulse, true),
                }
            }
            ClassKind::VectorForce => {
                let Some(e) = end(tree, welds, a0).filter(|e| e.inv_mass > 0.0) else { continue };
                let force = in_world(tree, id, vec(tree, id, Property::Force), 0);
                e.push(physics, force * dt, kept_bool(tree, id, "ApplyAtCenterOfMass") == Some(true));
            }
            ClassKind::BodyForce => {
                let Some(e) = parent_end(tree, welds, id) else { continue };
                e.push(physics, vec(tree, id, Property::Force) * dt, true);
            }
            ClassKind::BodyVelocity => {
                let Some(e) = parent_end(tree, welds, id) else { continue };
                let target = vec(tree, id, Property::Velocity);
                let v = physics.velocity(e.root);
                let rate = (number(tree, id, Property::BodyPower) * e.inv_mass).min(1.0 / dt);
                let accel = (target - v) * rate + up;
                let max = vec(tree, id, Property::BodyMaxForce) * e.inv_mass;
                push(physics, &e, clamp_axes(accel, max) * dt);
            }
            ClassKind::BodyPosition => {
                let Some(e) = parent_end(tree, welds, id) else { continue };
                let target = vec(tree, id, Property::Position);
                let k = number(tree, id, Property::BodyPower) * e.inv_mass;
                let c = number(tree, id, Property::BodyDamping) * e.inv_mass;
                let v = physics.velocity(e.root);
                let accel = spring_dv(e.point, v, target, k, c, dt) / dt + up;
                let max = vec(tree, id, Property::BodyMaxForce) * e.inv_mass;
                push(physics, &e, clamp_axes(accel, max) * dt);
            }
            ClassKind::AlignPosition => {
                let Some(e) = end(tree, welds, a0).filter(|e| e.inv_mass > 0.0) else { continue };
                let one = kept_number(tree, id, "Mode") == Some(0.0);
                let other = end(tree, welds, a1).filter(|_| !one);
                let target = match other {
                    Some(other) => other.point,
                    None if a1.is_none() || one => vec(tree, id, Property::Position),
                    None => continue,
                };
                let back = other
                    .filter(|o| o.inv_mass > 0.0 && o.root != e.root)
                    .filter(|_| kept_bool(tree, id, "ReactionForceEnabled") == Some(true));
                let centred = kept_bool(tree, id, "ApplyAtCenterOfMass") == Some(true);
                let rigid = tree.get_bool(id, Property::RigidityEnabled) == Some(true);
                let v = if centred { physics.velocity(e.root) } else { e.velocity(physics) }
                    - back.map_or(Vec3::ZERO, |b| b.velocity(physics));
                let wanted = if rigid {
                    (target - e.point) / dt
                } else {
                    let r = number(tree, id, Property::Responsiveness).max(0.01);
                    let wanted = v + spring_dv(e.point, v, target, r * r, 2.0 * r, dt);
                    clamp_length(wanted, number(tree, id, Property::MaxVelocity))
                };
                let change = wanted - v;
                let way = change.normalize_or_zero();
                let give = e.give(way, centred) + back.map_or(0.0, |b| b.give(way, centred));
                let held = if back.is_some() { Vec3::ZERO } else { up / e.inv_mass };
                let force = change / (give * dt) + held;
                let force = if rigid {
                    force
                } else if kept_number(tree, id, "ForceLimitMode") == Some(1.0) {
                    let most =
                        kept_vec(tree, id, "MaxAxesForce").unwrap_or(Vec3::new(10000.0, 10000.0, 10000.0));
                    clamp_axes(force, most)
                } else {
                    clamp_length(force, number(tree, id, Property::MaxForce))
                };
                e.push(physics, force * dt, centred);
                if let Some(b) = back {
                    b.push(physics, force * -dt, centred);
                }
            }
            ClassKind::RopeConstraint | ClassKind::SpringConstraint | ClassKind::RodConstraint => {
                if let Some(joint) = as_joint(tree, welds, id, class, dt) {
                    joints.push(joint);
                    continue;
                }
                let (Some(e0), Some(e1)) = (end(tree, welds, a0), end(tree, welds, a1)) else { continue };
                let w = e0.inv_mass + e1.inv_mass;
                if w <= 0.0 || e0.root == e1.root {
                    continue;
                }
                let d = e1.point - e0.point;
                let dist = d.length();
                if dist < 1e-4 {
                    continue;
                }
                let n = d / dist;
                // How fast the ends are moving apart, by the end of the step.
                let rel = (predicted(physics, &e1) - predicted(physics, &e0)).dot(n);
                let wanted = if class == ClassKind::RodConstraint {
                    // Neither longer nor shorter: close a share of any gap.
                    -(dist - number(tree, id, Property::Length)) * 0.4 / dt
                } else if class == ClassKind::RopeConstraint {
                    let slack = dist - rope_length(tree, id, dt);
                    if slack <= 0.0 && rel * dt + slack <= 0.0 {
                        continue; // slack, and staying slack this step
                    }
                    // Pull back in: no more stretching, and close a share of the gap.
                    rel.min(-slack.max(0.0) * 0.4 / dt)
                } else {
                    let m_eff = 1.0 / w;
                    let k = number(tree, id, Property::Stiffness) / m_eff;
                    let c = number(tree, id, Property::Damping) / m_eff;
                    let x = dist - number(tree, id, Property::FreeLength);
                    let sprung = (rel - dt * k * x) / (1.0 + dt * c + dt * dt * k);
                    let most = most_pull(tree, id) * w * dt;
                    let sprung = rel + (sprung - rel).clamp(-most, most);
                    if kept_bool(tree, id, "LimitsEnabled") == Some(true) {
                        let low = kept_number(tree, id, "MinLength").unwrap_or(0.0).max(0.0);
                        let high = kept_number(tree, id, "MaxLength").unwrap_or(5.0).max(low);
                        if dist > high {
                            sprung.min(-(dist - high) * 0.4 / dt)
                        } else if dist < low {
                            sprung.max((low - dist) * 0.4 / dt)
                        } else {
                            sprung
                        }
                    } else {
                        sprung
                    }
                };
                let change = wanted - rel;
                if change.abs() < 1e-6 {
                    continue;
                }
                // Share the change between the ends by how easy each is to move.
                let impulse = change / w;
                push(physics, &e1, n * (impulse * e1.inv_mass));
                push(physics, &e0, n * (-impulse * e0.inv_mass));
            }
            ClassKind::AngularVelocity => {
                let Some(e) = end(tree, welds, a0).filter(|e| e.inv_mass > 0.0) else { continue };
                let target = in_world(tree, id, vec(tree, id, Property::AngularVelocity), 2);
                let back = relative_to(tree, id, end(tree, welds, a1))
                    .filter(|b| b.root != e.root)
                    .filter(|_| kept_bool(tree, id, "ReactionTorqueEnabled") == Some(true));
                let spin = physics.angular_velocity(e.root);
                let off = target - spin + back.map_or(Vec3::ZERO, |b| physics.angular_velocity(b.root));
                let turned = twist(&e, back.as_ref(), off, number(tree, id, Property::MaxTorque) * dt);
                physics.drive_spin(e.root, spin + turned.0);
                if let Some(b) = back {
                    b.turn(physics, turned.1);
                }
            }
            ClassKind::BodyAngularVelocity => {
                let Some(e) = parent_end(tree, welds, id) else { continue };
                let target = vec(tree, id, Property::AngularVelocity);
                let spin = physics.angular_velocity(e.root);
                let inertia = e.inertia(target - spin);
                let rate = (number(tree, id, Property::BodyPower) / inertia).min(1.0 / dt);
                let most = vec(tree, id, Property::BodyMaxTorque) * (dt / inertia);
                physics.drive_spin(e.root, spin + clamp_axes((target - spin) * (rate * dt), most));
            }
            ClassKind::AlignOrientation | ClassKind::BodyGyro => {
                let (e, now) = if class == ClassKind::BodyGyro {
                    let Some(e) = parent_end(tree, welds, id) else { continue };
                    let Some(part) = tree.parent(id).ok().flatten() else { continue };
                    (e, part_turn(tree, part))
                } else {
                    let Some(e) = end(tree, welds, a0).filter(|e| e.inv_mass > 0.0) else { continue };
                    let Some(now) = a0.and_then(|a| attachment_turn(tree, a)) else { continue };
                    (e, now)
                };
                let one = kept_number(tree, id, "Mode") == Some(0.0);
                let target = match a1.filter(|_| class == ClassKind::AlignOrientation && !one) {
                    Some(a) => match attachment_turn(tree, a) {
                        Some(t) => t,
                        None => continue,
                    },
                    None => {
                        let o = vec(tree, id, Property::TargetOrientation);
                        crate::physics::orientation_quat(o)
                    }
                };
                let first = class == ClassKind::AlignOrientation
                    && kept_bool(tree, id, "PrimaryAxisOnly") == Some(true);
                let off = if first { axis_turn(now, target) } else { turn_between(now, target) };
                let back = end(tree, welds, a1)
                    .filter(|b| class == ClassKind::AlignOrientation && !one && b.root != e.root)
                    .filter(|b| b.inv_mass > 0.0)
                    .filter(|_| kept_bool(tree, id, "ReactionTorqueEnabled") == Some(true));
                let spin = physics.angular_velocity(e.root)
                    - back.map_or(Vec3::ZERO, |b| physics.angular_velocity(b.root));
                let inertia = e.inertia(off);
                let rigid = class == ClassKind::AlignOrientation
                    && tree.get_bool(id, Property::RigidityEnabled) == Some(true);
                let wanted = if rigid {
                    off / dt
                } else if class == ClassKind::AlignOrientation {
                    let r = number(tree, id, Property::Responsiveness).max(0.01);
                    spin + spring_dv(Vec3::ZERO, spin, off, r * r, 2.0 * r, dt)
                } else {
                    let k = number(tree, id, Property::BodyPower) / inertia;
                    let c = number(tree, id, Property::BodyDamping) / inertia;
                    spin + spring_dv(Vec3::ZERO, spin, off, k, c, dt)
                };
                let wanted = match kept_number(tree, id, "MaxAngularVelocity").filter(|_| !rigid) {
                    Some(most) => clamp_length(wanted, most.max(0.0)),
                    None => wanted,
                };
                let mut change = wanted - spin;
                if first {
                    let x = now * bevy::math::Vec3::X;
                    let x = Vec3::new(x.x, x.y, x.z);
                    change = change - x * change.dot(x);
                }
                if class == ClassKind::BodyGyro {
                    let most = vec(tree, id, Property::BodyMaxTorque) * (dt / inertia);
                    e.turn(physics, clamp_axes(change, most));
                    continue;
                }
                let most = if rigid { f32::INFINITY } else { number(tree, id, Property::MaxTorque) * dt };
                let turned = twist(&e, back.as_ref(), change, most);
                e.turn(physics, turned.0);
                if let Some(b) = back {
                    b.turn(physics, turned.1);
                }
            }
            ClassKind::Torque => {
                let Some(e) = end(tree, welds, a0).filter(|e| e.inv_mass > 0.0) else { continue };
                let t = in_world(tree, id, vec(tree, id, Property::TorqueVector), 0);
                e.turn(physics, e.whole.map_or(Vec3::ZERO, |w| w.spin_from(t * dt)));
            }
            ClassKind::NoCollisionConstraint => {
                if let (Some(p0), Some(p1)) =
                    (tree.get_ref(id, Property::Part0), tree.get_ref(id, Property::Part1))
                {
                    physics.pass_through(p0, p1);
                }
            }
            _ => {}
        }
    }
    line_forces(tree, welds, physics, dt);
    drag_pulls(tree, welds, physics, drags, up, dt);
    joints
}

/// How much `e` and `back` (turned the other way, when there is one) turn
/// to change how fast they turn against each other by `change`, with at
/// most `most` of an angular impulse.
fn twist(e: &End, back: Option<&End>, change: Vec3, most: f32) -> (Vec3, Vec3) {
    let ease = 1.0 / e.inertia(change);
    let other = back.map_or(0.0, |b| 1.0 / b.inertia(change));
    let impulse = clamp_length(change / (ease + other), most);
    (impulse * ease, impulse * -other)
}

/// Physical DragDetectors: pull the grip point of each dragged part to its
/// goal like a stiff, damped spring (`Responsiveness`), holding its weight
/// too, with up to `MaxForce`; turn it to its goal orientation, for
/// turning drags, with up to `MaxTorque`. Pulling at a grip off the
/// middle also turns the assembly, so it hangs from where it is held.
fn drag_pulls(
    tree: &InstanceTree,
    welds: &Welds,
    physics: &mut Physics,
    drags: &[playlibre_script::DragGoal],
    up: Vec3,
    dt: f32,
) {
    for goal in drags {
        if !tree.class(goal.part).is_ok_and(|c| c.is_physical())
            || tree.is_destroyed(goal.part).unwrap_or(true)
        {
            continue;
        }
        let e = end_at(tree, welds, goal.part, Vec3::ZERO);
        let Some(whole) = e.whole else { continue };
        let (root, mass) = (e.root, whole.mass);
        let pos = vec(tree, goal.part, Property::Position);
        let turn = part_turn(tree, goal.part);
        let g = turn * bevy::math::Vec3::new(goal.grip.x, goal.grip.y, goal.grip.z);
        let point = pos + Vec3::new(g.x, g.y, g.z);
        let e = End { point, ..e };
        let v = physics.velocity(root);
        let spin = physics.angular_velocity(root);
        let at_point = e.velocity(physics);
        let r = goal.responsiveness.max(0.01);
        let wanted = at_point + spring_dv(point, at_point, goal.target, r * r, 2.0 * r, dt);
        // As heavy as the grip feels: less than the whole mass when held
        // off the middle, where some of the pull turns it instead.
        let feel = 1.0 / e.give((wanted - at_point).normalize_or_zero(), false);
        let force = (wanted - at_point) * (feel / dt) + up * mass;
        let force = clamp_length(force, goal.max_force);
        physics.set_velocity(root, v + force * (dt / mass));
        let mut spin = spin + whole.spin_from(e.arm().cross(force) * dt);
        if let Some(o) = goal.turn {
            let off = turn_between(part_turn(tree, goal.part), crate::physics::orientation_quat(o));
            let to = spin + spring_dv(Vec3::ZERO, spin, off, r * r, 2.0 * r, dt);
            spin = spin + twist(&e, None, to - spin, goal.max_torque * dt).0;
        }
        physics.set_angular_velocity(root, spin);
    }
}

/// `LineForce`s: each pushes Attachment0's assembly along the line to
/// Attachment1 with `Magnitude` (a positive one pulls it towards
/// Attachment1), divided by the distance squared with `InverseSquareLaw`
/// (then at most `MaxForce`). It pushes at Attachment0, so it can turn the
/// assembly too, or at its middle with `ApplyAtCenterOfMass`; with
/// `ReactionForceEnabled` Attachment1's assembly is pushed back as hard.
fn line_forces(tree: &InstanceTree, welds: &Welds, physics: &mut Physics, dt: f32) {
    use crate::kept_joints::{kept_bool, kept_number, kept_ref};
    for id in crate::kept_joints::kept_class(tree, "LineForce") {
        if !kept_bool(tree, id, "Enabled", true) {
            continue;
        }
        let a0 = kept_ref(tree, id, "Attachment0");
        let a1 = kept_ref(tree, id, "Attachment1");
        let (Some(e0), Some(e1)) = (end(tree, welds, a0), end(tree, welds, a1)) else { continue };
        if e0.root == e1.root {
            continue;
        }
        let d = e1.point - e0.point;
        let dist = d.length();
        if dist.is_nan() || dist <= 1e-4 {
            continue;
        }
        let mut size = kept_number(tree, id, "Magnitude", 1000.0);
        if kept_bool(tree, id, "InverseSquareLaw", false) {
            size /= dist * dist;
            let most = kept_number(tree, id, "MaxForce", f32::INFINITY).abs();
            size = crate::clamp_lenient(size, -most, most);
        }
        if !size.is_finite() {
            continue;
        }
        let force = d * (size / dist);
        let middle = kept_bool(tree, id, "ApplyAtCenterOfMass", false);
        e0.push(physics, force * dt, middle);
        if kept_bool(tree, id, "ReactionForceEnabled", false) {
            e1.push(physics, force * -dt, middle);
        }
    }
}

#[cfg(test)]
mod winch_tests {
    use super::*;

    #[test]
    fn a_winch_winds_towards_its_target() {
        let mut tree = InstanceTree::new();
        let rope = tree.create(ClassKind::RopeConstraint, "Rope").unwrap();
        tree.set(rope, Property::Length, PropertyValue::Number(10.0)).unwrap();
        let mut winches = Winches::default();
        assert_eq!(winches.length(&tree, rope, 1.0), 10.0);
        tree.set_extra(rope, "WinchEnabled", Some(PropertyValue::Bool(true))).unwrap();
        tree.set_extra(rope, "WinchTarget", Some(PropertyValue::Number(4.0))).unwrap();
        tree.set_extra(rope, "WinchSpeed", Some(PropertyValue::Number(3.0))).unwrap();
        assert_eq!(winches.length(&tree, rope, 1.0), 7.0);
        assert_eq!(winches.length(&tree, rope, 1.0), 4.0);
        assert_eq!(winches.length(&tree, rope, 1.0), 4.0);
    }
}
