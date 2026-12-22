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
}

fn mass_of(tree: &InstanceTree, part: InstanceId) -> f32 {
    playlibre_instance::physical::mass(tree, part)
}

fn end(tree: &InstanceTree, welds: &Welds, attachment: Option<InstanceId>) -> Option<End> {
    let (point, part) = attachment_world(tree, attachment?)?;
    let root = welds.root_for(part);
    let anchored = tree.get_bool(root, Property::Anchored) != Some(false);
    let inv_mass = if anchored {
        0.0
    } else {
        let mass: f32 = mass_of(tree, root) + welds.carried_by(root).map(|p| mass_of(tree, p)).sum::<f32>();
        1.0 / mass
    };
    Some(End { root, point, inv_mass })
}

/// The part a legacy body mover is inside, as an end.
fn parent_end(tree: &InstanceTree, welds: &Welds, mover: InstanceId) -> Option<End> {
    let part = tree.parent(mover).ok()??;
    if !tree.class(part).ok()?.is_physical() {
        return None;
    }
    let root = welds.root_for(part);
    if tree.get_bool(root, Property::Anchored) != Some(false) {
        return None;
    }
    let mass: f32 = mass_of(tree, root) + welds.carried_by(root).map(|p| mass_of(tree, p)).sum::<f32>();
    Some(End { root, point: tree.get_vec3(part, Property::Position)?, inv_mass: 1.0 / mass })
}

/// Roughly how hard an assembly is to spin, about any axis through its root.
fn inertia_of(tree: &InstanceTree, welds: &Welds, root: InstanceId) -> f32 {
    let at = tree.get_vec3(root, Property::Position).unwrap_or_default();
    let one = |p: InstanceId| {
        let s = tree.get_vec3(p, Property::Size).unwrap_or_default();
        let r = tree.get_vec3(p, Property::Position).unwrap_or_default() - at;
        // A box's own spin, averaged over the three axes, plus its distance.
        mass_of(tree, p) * (s.dot(s) / 18.0 + r.dot(r) * 2.0 / 3.0)
    };
    (one(root) + welds.carried_by(root).map(one).sum::<f32>()).max(0.01)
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

/// Turns a vector given in a constraint's RelativeTo frame (Attachment0 0,
/// Attachment1 1, World 2) into world space.
fn in_world(tree: &InstanceTree, id: InstanceId, v: Vec3, default: i64) -> Vec3 {
    let relative = kept_number(tree, id, "RelativeTo").map_or(default, |n| n as i64);
    let attachment = match relative {
        0 => tree.get_ref(id, Property::Attachment0),
        1 => tree.get_ref(id, Property::Attachment1),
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
        let a1 = tree.get_ref(id, Property::Attachment1);
        match class {
            ClassKind::LinearVelocity => {
                let Some(e) = end(tree, welds, a0).filter(|e| e.inv_mass > 0.0) else { continue };
                let v = physics.velocity(e.root);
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
                push(physics, &e, limit_force(tree, id, accel, max, e.inv_mass) * dt);
            }
            ClassKind::VectorForce | ClassKind::BodyForce => {
                let e = if class == ClassKind::BodyForce {
                    parent_end(tree, welds, id)
                } else {
                    end(tree, welds, a0)
                };
                let Some(e) = e.filter(|e| e.inv_mass > 0.0) else { continue };
                push(physics, &e, vec(tree, id, Property::Force) * e.inv_mass * dt);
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
                let target = match end(tree, welds, a1).filter(|_| !one) {
                    Some(other) => other.point,
                    None if a1.is_none() || one => vec(tree, id, Property::Position),
                    None => continue,
                };
                let v = physics.velocity(e.root);
                let wanted = if tree.get_bool(id, Property::RigidityEnabled) == Some(true) {
                    (target - e.point) / dt
                } else {
                    let r = number(tree, id, Property::Responsiveness).max(0.01);
                    v + spring_dv(e.point, v, target, r * r, 2.0 * r, dt)
                };
                let wanted = clamp_length(wanted, number(tree, id, Property::MaxVelocity));
                let accel = (wanted - v) / dt + up;
                let accel = if tree.get_bool(id, Property::RigidityEnabled) == Some(true) {
                    accel
                } else if kept_number(tree, id, "ForceLimitMode") == Some(1.0) {
                    let most =
                        kept_vec(tree, id, "MaxAxesForce").unwrap_or(Vec3::new(10000.0, 10000.0, 10000.0));
                    clamp_axes(accel, most * e.inv_mass)
                } else {
                    clamp_length(accel, number(tree, id, Property::MaxForce) * e.inv_mass)
                };
                push(physics, &e, accel * dt);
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
                let spin = physics.angular_velocity(e.root);
                let most = number(tree, id, Property::MaxTorque) / inertia_of(tree, welds, e.root) * dt;
                physics.drive_spin(e.root, spin + clamp_length(target - spin, most));
            }
            ClassKind::BodyAngularVelocity => {
                let Some(e) = parent_end(tree, welds, id) else { continue };
                let target = vec(tree, id, Property::AngularVelocity);
                let spin = physics.angular_velocity(e.root);
                let inertia = inertia_of(tree, welds, e.root);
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
                let off = turn_between(now, target);
                let spin = physics.angular_velocity(e.root);
                let inertia = inertia_of(tree, welds, e.root);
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
                let change = wanted - spin;
                let change = if rigid {
                    change
                } else if class == ClassKind::BodyGyro {
                    clamp_axes(change, vec(tree, id, Property::BodyMaxTorque) * (dt / inertia))
                } else {
                    clamp_length(change, number(tree, id, Property::MaxTorque) / inertia * dt)
                };
                if change.length() > 1e-6 {
                    physics.set_angular_velocity(e.root, spin + change);
                }
            }
            ClassKind::Torque => {
                let Some(e) = end(tree, welds, a0).filter(|e| e.inv_mass > 0.0) else { continue };
                let t = in_world(tree, id, vec(tree, id, Property::TorqueVector), 0);
                let spin = physics.angular_velocity(e.root);
                let more = Vec3::new(t.x, t.y, t.z) * (dt / inertia_of(tree, welds, e.root));
                physics.set_angular_velocity(e.root, spin + more);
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
        let root = welds.root_for(goal.part);
        if tree.get_bool(root, Property::Anchored) != Some(false) {
            continue;
        }
        let mass: f32 = mass_of(tree, root) + welds.carried_by(root).map(|p| mass_of(tree, p)).sum::<f32>();
        if mass.is_nan() || mass <= 0.0 {
            continue;
        }
        let pos = vec(tree, goal.part, Property::Position);
        let turn = part_turn(tree, goal.part);
        let g = turn * bevy::math::Vec3::new(goal.grip.x, goal.grip.y, goal.grip.z);
        let point = pos + Vec3::new(g.x, g.y, g.z);
        let middle = vec(tree, root, Property::Position);
        let arm = point - middle;
        let inertia = inertia_of(tree, welds, root);
        let v = physics.velocity(root);
        let spin = physics.angular_velocity(root);
        let at_point = v + spin.cross(arm);
        let r = goal.responsiveness.max(0.01);
        let wanted = at_point + spring_dv(point, at_point, goal.target, r * r, 2.0 * r, dt);
        // As heavy as the grip feels: less than the whole mass when held
        // off the middle, where some of the pull turns it instead.
        let feel = 1.0 / (1.0 / mass + arm.dot(arm) / inertia);
        let force = (wanted - at_point) * (feel / dt) + up * mass;
        let force = clamp_length(force, goal.max_force);
        physics.set_velocity(root, v + force * (dt / mass));
        let twist = arm.cross(force) * (dt / inertia);
        let most_spin = goal.max_torque * dt / inertia;
        let mut spin = spin + twist;
        if let Some(o) = goal.turn {
            let off = turn_between(part_turn(tree, goal.part), crate::physics::orientation_quat(o));
            let to = spin + spring_dv(Vec3::ZERO, spin, off, r * r, 2.0 * r, dt);
            spin = spin + clamp_length(to - spin, most_spin);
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
        let mut shove = |e: &End, force: Vec3| {
            if e.inv_mass <= 0.0 {
                return;
            }
            let v = physics.velocity(e.root);
            physics.set_velocity(e.root, v + force * (e.inv_mass * dt));
            if !middle {
                let at = tree.get_vec3(e.root, Property::Position).unwrap_or(e.point);
                let turn = (e.point - at).cross(force);
                if turn.length() > 1e-6 {
                    let spin = physics.angular_velocity(e.root);
                    physics
                        .set_angular_velocity(e.root, spin + turn * (dt / inertia_of(tree, welds, e.root)));
                }
            }
        };
        shove(&e0, force);
        if kept_bool(tree, id, "ReactionForceEnabled", false) {
            shove(&e1, force * -1.0);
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
