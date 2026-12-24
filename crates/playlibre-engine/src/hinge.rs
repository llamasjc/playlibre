//! Hinges: a `HingeConstraint` joins two parts so that Attachment1's part
//! can only turn about an axis on Attachment0's part. The axis runs along
//! Attachment0's X axis, through Attachment0.
//!
//! Hinges are real joints in the physics engine, so whatever hangs off
//! them swings, spins and rolls for real: a free arm swings under gravity,
//! a wheel on a hinge rolls along the ground and carries its car, and a
//! turning arm shoves what it runs into.
//!
//! The hinge angle (`CurrentAngle`) is how far Attachment1's Y axis is
//! turned from Attachment0's, about Attachment0's X axis. With
//! `ActuatorType` None the hinge turns freely; a Motor turns it at
//! `MotorVelocity` radians a second with up to `MotorMaxTorque`; a Servo
//! turns it to `TargetAngle` degrees at up to `AngularSpeed`, with up to
//! `ServoMaxTorque`.
//!
//! Sliders and ball joints are handled here too. A `PrismaticConstraint`
//! lets Attachment1's part slide along Attachment0's X axis without
//! turning (between `LowerLimit` and `UpperLimit` studs when
//! `LimitsEnabled`), and reports how far along it is as `CurrentPosition`:
//! with a spring beside it, that is suspension. A `BallSocketConstraint`
//! holds the two attachments together and lets the part turn any way:
//! with `LimitsEnabled`, at most `UpperAngle` degrees off Attachment0's X
//! axis, and with `TwistLimitsEnabled`, twisted about it only between
//! `TwistLowerAngle` and `TwistUpperAngle`.

// A fast fixed hash: these maps are read thousands of times a step.
use bevy::platform::collections::HashMap;

use playlibre_instance::{
    ActuatorType, CFrame, ClassKind, EnumValue, InstanceId, InstanceTree, Property, PropertyValue, Rotation,
    Vec3,
};
use playlibre_script::names;

use crate::physics::{JointKind, JointSpec, Physics, orientation_quat};
use crate::weld::Welds;

/// The engine's view of every hinge.
#[derive(Debug, Default)]
pub struct Hinges {
    /// Each working hinge, and its two attachments.
    working: HashMap<InstanceId, (InstanceId, InstanceId)>,
    /// Each working slider, and its two attachments.
    sliders: HashMap<InstanceId, (InstanceId, InstanceId)>,
    /// Each working torsion spring, and its two attachments.
    bends: HashMap<InstanceId, (InstanceId, InstanceId)>,
}

/// Sets a number a constraint reports, as a property where its class has
/// one and kept beside it where not.
fn report(tree: &mut InstanceTree, id: InstanceId, p: Property, name: &str, value: f64) {
    if tree.class(id).is_ok_and(|c| c.has_property(p)) {
        if tree.get_number(id, p) != Some(value) {
            let _ = tree.set(id, p, PropertyValue::Number(value));
        }
    } else if !matches!(tree.get_extra(id, name), Ok(Some(PropertyValue::Number(n))) if n == value) {
        let _ = tree.set_extra(id, name, Some(PropertyValue::Number(value)));
    }
}

/// How far Attachment1 is along Attachment0's X axis, in studs.
pub(crate) fn slid(tree: &InstanceTree, a0: InstanceId, a1: InstanceId) -> Option<f32> {
    let (f0, _) = attachment_frame(tree, a0)?;
    let (f1, _) = attachment_frame(tree, a1)?;
    Some((f1.pos - f0.pos).dot(f0.rot.x))
}

fn pose(tree: &InstanceTree, part: InstanceId) -> Option<(Vec3, Vec3)> {
    Some((
        tree.get_vec3(part, Property::Position)?,
        tree.get_vec3(part, Property::Orientation).unwrap_or_default(),
    ))
}

fn cframe(pose: (Vec3, Vec3)) -> CFrame {
    CFrame::new(pose.0, Rotation::from_orientation(pose.1))
}

/// An attachment's frame in its part's space, and the part it's on.
pub fn attachment_local(tree: &InstanceTree, attachment: InstanceId) -> Option<(CFrame, InstanceId)> {
    if tree.class(attachment).ok()? != ClassKind::Attachment || tree.is_destroyed(attachment).ok()? {
        return None;
    }
    let part = tree.parent(attachment).ok()??;
    if !tree.class(part).ok()?.is_physical() {
        return None;
    }
    let local = CFrame::new(
        tree.get_vec3(attachment, Property::Position).unwrap_or_default(),
        Rotation::from_orientation(tree.get_vec3(attachment, Property::Orientation).unwrap_or_default()),
    );
    Some((local, part))
}

/// An attachment's frame in the world, and the part it's on.
pub fn attachment_frame(tree: &InstanceTree, attachment: InstanceId) -> Option<(CFrame, InstanceId)> {
    let (local, part) = attachment_local(tree, attachment)?;
    Some((cframe(pose(tree, part)?) * local, part))
}

/// A frame as a position and rotation, for the physics engine.
pub(crate) fn frame(cf: CFrame) -> (Vec3, bevy::math::Quat) {
    (cf.pos, orientation_quat(cf.rot.to_orientation()))
}

/// How far `b`'s Y axis is turned from `a`'s about `a`'s X axis, in radians.
fn angle_between(a: &CFrame, b: &CFrame) -> f32 {
    let (x, y0, y1) = (a.rot.x, a.rot.y, b.rot.y);
    x.dot(y0.cross(y1)).atan2(y0.dot(y1))
}

/// The shortest turn from `from` to `to`, in radians.
pub(crate) fn wrap(a: f32) -> f32 {
    let tau = std::f32::consts::TAU;
    let a = (a + std::f32::consts::PI).rem_euclid(tau) - std::f32::consts::PI;
    if a <= -std::f32::consts::PI { a + tau } else { a }
}

fn number(tree: &InstanceTree, id: InstanceId, p: Property) -> f32 {
    tree.get_number(id, p).unwrap_or(0.0) as f32
}

/// With `LimitsEnabled`, how far a hinge can turn either way (radians):
/// from `LowerAngle` to `UpperAngle` degrees, 45 either way unless set.
fn hinge_limits(tree: &InstanceTree, hinge: InstanceId) -> Option<(f32, f32)> {
    use names::constraint as names;
    let enabled = matches!(tree.get_extra(hinge, names::LIMITS_ENABLED), Ok(Some(PropertyValue::Bool(true))));
    if !enabled {
        return None;
    }
    let degrees = |key: &str, default: f32| match tree.get_extra(hinge, key) {
        Ok(Some(PropertyValue::Number(n))) => (n as f32).clamp(-180.0, 180.0),
        _ => default,
    };
    let lo = degrees(names::LOWER_ANGLE, -45.0).to_radians();
    let hi = degrees(names::UPPER_ANGLE, 45.0).to_radians();
    Some((lo.min(hi), hi.max(lo)))
}

/// A ball joint's limits (radians): how far it can swing off its axis, and
/// how far it can twist about it.
fn ball_limits(tree: &InstanceTree, ball: InstanceId) -> (Option<f32>, Option<(f32, f32)>) {
    use names::constraint as names;
    let on = |key: &str| matches!(tree.get_extra(ball, key), Ok(Some(PropertyValue::Bool(true))));
    let degrees = |key: &str, default: f32| match tree.get_extra(ball, key) {
        Ok(Some(PropertyValue::Number(n))) => (n as f32).clamp(-180.0, 180.0),
        _ => default,
    };
    let cone = on(names::LIMITS_ENABLED).then(|| degrees(names::UPPER_ANGLE, 45.0).abs().to_radians());
    let twist = on(names::TWIST_LIMITS_ENABLED).then(|| {
        let lo = degrees(names::TWIST_LOWER_ANGLE, -45.0).to_radians();
        let hi = degrees(names::TWIST_UPPER_ANGLE, 45.0).to_radians();
        (lo.min(hi), hi.max(lo))
    });
    (cone, twist)
}

/// The hinge angle now, in radians.
pub(crate) fn angle_of(tree: &InstanceTree, a0: InstanceId, a1: InstanceId) -> Option<f32> {
    let (f0, _) = attachment_frame(tree, a0)?;
    let (f1, _) = attachment_frame(tree, a1)?;
    Some(angle_between(&f0, &f1))
}

fn frame_axis(tree: &InstanceTree, part: InstanceId) -> Rotation {
    Rotation::from_orientation(tree.get_vec3(part, Property::Orientation).unwrap_or_default())
}

impl Hinges {
    /// Works out every hinge and its motor, and hands them to physics as
    /// joints (alongside `others`, the other joints this step).
    pub fn before_physics(
        &mut self,
        tree: &InstanceTree,
        physics: &mut Physics,
        dt: f32,
        others: Vec<JointSpec>,
        welds: &Welds,
    ) {
        let ws = tree.workspace();
        let welded = |a: InstanceId, b: InstanceId| welds.root_for(a) == welds.root_for(b);
        let mut joints = others;
        self.working.clear();
        for hinge in tree.descendants_of_class(ws, ClassKind::HingeConstraint) {
            if tree.get_bool(hinge, Property::Enabled) != Some(true) {
                continue;
            }
            let (Some(a0), Some(a1)) =
                (tree.get_ref(hinge, Property::Attachment0), tree.get_ref(hinge, Property::Attachment1))
            else {
                continue;
            };
            let (Some((l0, p0)), Some((l1, p1))) = (attachment_local(tree, a0), attachment_local(tree, a1))
            else {
                continue;
            };
            let character = |p: InstanceId| tree.name(p) == Ok(names::character::ROOT_PART);
            if p0 == p1 || welded(p0, p1) || character(p0) || character(p1) {
                continue;
            }
            let angle = angle_of(tree, a0, a1).unwrap_or(0.0);
            let limits = hinge_limits(tree, hinge);
            let actuator = tree.get_enum(hinge, Property::ActuatorType);
            let servo = actuator == Some(EnumValue::ActuatorType(ActuatorType::Servo));
            let motor = match actuator {
                Some(EnumValue::ActuatorType(ActuatorType::Motor)) => {
                    let mut wanted = number(tree, hinge, Property::MotorVelocity);
                    let most =
                        crate::kept_joints::kept_number(tree, hinge, "MotorMaxAcceleration", f32::INFINITY);
                    if most.is_finite() {
                        let axis = (frame_axis(tree, p0) * l0.rot).x;
                        let spin = |p| physics.angular_velocity(welds.root_for(p));
                        let now = (spin(p1) - spin(p0)).dot(axis);
                        let step = most.abs() * dt;
                        wanted = now + crate::clamp_lenient(wanted - now, -step, step);
                    }
                    Some((wanted, number(tree, hinge, Property::MotorMaxTorque)))
                }
                Some(EnumValue::ActuatorType(ActuatorType::Servo)) => {
                    let mut target = number(tree, hinge, Property::TargetAngle).to_radians();
                    // A servo can't turn past the hinge's limits.
                    if let Some((lo, hi)) = limits {
                        target = crate::clamp_lenient(target, lo, hi);
                    }
                    let fastest = number(tree, hinge, Property::AngularSpeed).abs();
                    // Head for the target, arriving this step if it is close.
                    let wanted = crate::clamp_lenient(wrap(target - angle) / dt.max(1e-4), -fastest, fastest);
                    Some((wanted, number(tree, hinge, Property::ServoMaxTorque)))
                }
                _ => None,
            };
            joints.push(JointSpec {
                id: hinge,
                part0: p0,
                part1: p1,
                frame0: frame(l0),
                frame1: frame(l1),
                kind: JointKind::Hinge { motor, servo, limits },
            });
            self.working.insert(hinge, (a0, a1));
        }
        self.sliders.clear();
        self.bends.clear();
        for class in [ClassKind::PrismaticConstraint, ClassKind::BallSocketConstraint] {
            for id in tree.descendants_of_class(ws, class) {
                if tree.get_bool(id, Property::Enabled) != Some(true) {
                    continue;
                }
                let (Some(a0), Some(a1)) =
                    (tree.get_ref(id, Property::Attachment0), tree.get_ref(id, Property::Attachment1))
                else {
                    continue;
                };
                let (Some((l0, p0)), Some((l1, p1))) =
                    (attachment_local(tree, a0), attachment_local(tree, a1))
                else {
                    continue;
                };
                let character = |p: InstanceId| tree.name(p) == Ok(names::character::ROOT_PART);
                if p0 == p1 || welded(p0, p1) || character(p0) || character(p1) {
                    continue;
                }
                let kind = if class == ClassKind::PrismaticConstraint {
                    self.sliders.insert(id, (a0, a1));
                    let limits = (tree.get_bool(id, Property::LimitsEnabled) == Some(true)).then(|| {
                        let lo = number(tree, id, Property::LowerLimit);
                        let hi = number(tree, id, Property::UpperLimit);
                        (lo.min(hi), hi.max(lo))
                    });
                    let drive = crate::kept_joints::slide_drive(tree, id, a0, a1, limits, dt);
                    JointKind::Slider { limits, drive }
                } else {
                    let (cone, twist) = ball_limits(tree, id);
                    JointKind::Ball { cone, twist }
                };
                joints.push(JointSpec {
                    id,
                    part0: p0,
                    part1: p1,
                    frame0: frame(l0),
                    frame1: frame(l1),
                    kind,
                });
            }
        }
        for (id, kind, a0, a1) in crate::kept_joints::joints(tree, dt) {
            let (Some((l0, p0)), Some((l1, p1))) = (attachment_local(tree, a0), attachment_local(tree, a1))
            else {
                continue;
            };
            let character = |p: InstanceId| tree.name(p) == Ok(names::character::ROOT_PART);
            if p0 == p1 || welded(p0, p1) || character(p0) || character(p1) {
                continue;
            }
            if matches!(kind, JointKind::Cylinder { .. } | JointKind::SlidingBall { .. }) {
                self.sliders.insert(id, (a0, a1));
            }
            if matches!(kind, JointKind::Cylinder { .. }) {
                self.working.insert(id, (a0, a1));
            }
            if matches!(kind, JointKind::Torsion { .. }) {
                self.bends.insert(id, (a0, a1));
            }
            joints.push(JointSpec { id, part0: p0, part1: p1, frame0: frame(l0), frame1: frame(l1), kind });
        }
        physics.set_joints(joints);
    }

    /// Reports every hinge's angle and slider's position. Call after the
    /// physics step.
    pub fn after_physics(&mut self, tree: &mut InstanceTree) {
        let round = |v: f32| (v * 1000.0).round() as f64 / 1000.0;
        for (&hinge, &(a0, a1)) in &self.working {
            let Some(angle) = angle_of(tree, a0, a1) else { continue };
            report(tree, hinge, Property::CurrentAngle, "CurrentAngle", round(angle.to_degrees()));
        }
        for (&slider, &(a0, a1)) in &self.sliders {
            let Some(at) = slid(tree, a0, a1) else { continue };
            report(tree, slider, Property::CurrentPosition, "CurrentPosition", round(at));
        }
        for (&spring, &(a0, a1)) in &self.bends {
            let (Some((f0, _)), Some((f1, _))) = (attachment_frame(tree, a0), attachment_frame(tree, a1))
            else {
                continue;
            };
            let off = f0.rot.x.dot(f1.rot.x).clamp(-1.0, 1.0).acos();
            report(tree, spring, Property::CurrentAngle, "CurrentAngle", round(off.to_degrees()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn angles_wrap_the_short_way() {
        let pi = std::f32::consts::PI;
        assert!((wrap(3.0 * pi / 2.0) + pi / 2.0).abs() < 1e-5);
        assert!((wrap(-3.0 * pi / 2.0) - pi / 2.0).abs() < 1e-5);
        assert!((wrap(0.25) - 0.25).abs() < 1e-6);
    }
}
