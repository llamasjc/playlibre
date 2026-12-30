//! Joints whose classes PlayLibre keeps by name only, with their settings
//! kept beside them as plain values: `PlaneConstraint`,
//! `UniversalConstraint`, `TorsionSpringConstraint`,
//! `SlidingBallConstraint` and `CylindricalConstraint`. They become real
//! joints in the physics engine like hinges do (see [`crate::hinge`]).
//!
//! - A plane keeps Attachment1 on the plane through Attachment0 square to
//!   its X axis; the part slides over it and turns freely.
//! - A universal joint holds the attachments together and stops the part
//!   twisting about the shared X axis, so it passes turning on like a
//!   drive shaft's joint; `MaxAngle` limits the bend.
//! - A torsion spring is a ball joint whose spring turns Attachment1's X
//!   axis back in line with Attachment0's (`Stiffness`, `Damping`,
//!   `MaxTorque`), at most `MaxAngle` off with limits.
//! - A sliding ball slides along Attachment0's X axis and turns any way.
//! - A cylinder slides along and turns about Attachment0's X axis, each
//!   with its own motor or servo and limits.
//!
//! Prismatic sliders get their motor and servo from here too.

use playlibre_instance::{ClassKind, InstanceId, InstanceTree, Property, PropertyValue};

use crate::hinge::{angle_of, slid, wrap};
use crate::physics::JointKind;

pub(crate) fn kept(tree: &InstanceTree, id: InstanceId, name: &str) -> Option<PropertyValue> {
    tree.get_extra(id, name).ok().flatten()
}

pub(crate) fn kept_number(tree: &InstanceTree, id: InstanceId, name: &str, default: f32) -> f32 {
    match kept(tree, id, name) {
        Some(PropertyValue::Number(n)) if !n.is_nan() => n as f32,
        _ => default,
    }
}

pub(crate) fn kept_bool(tree: &InstanceTree, id: InstanceId, name: &str, default: bool) -> bool {
    match kept(tree, id, name) {
        Some(PropertyValue::Bool(b)) => b,
        _ => default,
    }
}

pub(crate) fn kept_ref(tree: &InstanceTree, id: InstanceId, name: &str) -> Option<InstanceId> {
    match kept(tree, id, name) {
        Some(PropertyValue::Ref(r)) => r,
        _ => None,
    }
}

/// An actuator setting: 0 none, 1 motor, 2 servo (kept as the enum's
/// number, or its name).
fn actuator(tree: &InstanceTree, id: InstanceId, name: &str) -> u8 {
    match kept(tree, id, name) {
        Some(PropertyValue::Number(n)) => n as u8,
        Some(PropertyValue::String(s)) if s.ends_with("Motor") => 1,
        Some(PropertyValue::String(s)) if s.ends_with("Servo") => 2,
        _ => 0,
    }
}

/// Every instance in the workspace kept as the API class `name`.
pub(crate) fn kept_class(tree: &InstanceTree, name: &str) -> Vec<InstanceId> {
    let [found] = kept_classes(tree, [name]);
    found
}

/// The same for each of `names`, in one look.
pub(crate) fn kept_classes<const N: usize>(tree: &InstanceTree, names: [&str; N]) -> [Vec<InstanceId>; N] {
    let mut found = std::array::from_fn(|_| Vec::new());
    for id in tree.descendants_of_class(tree.workspace(), ClassKind::Other) {
        let Some(class) = tree.get_str(id, Property::OtherClass) else { continue };
        if let Some(at) = names.iter().position(|n| *n == class) {
            found[at].push(id);
        }
    }
    found
}

/// Where a constraint is: from its own property, or kept beside it.
pub(crate) fn attachment(tree: &InstanceTree, id: InstanceId, p: Property, name: &str) -> Option<InstanceId> {
    if tree.class(id).is_ok_and(|c| c.has_property(p)) {
        tree.get_ref(id, p)
    } else {
        kept_ref(tree, id, name)
    }
}

fn on(tree: &InstanceTree, id: InstanceId) -> bool {
    if tree.class(id).is_ok_and(|c| c.has_property(Property::Enabled)) {
        tree.get_bool(id, Property::Enabled) == Some(true)
    } else {
        kept_bool(tree, id, "Enabled", true)
    }
}

/// A slider's limits (studs along the axis), when `LimitsEnabled`.
fn slide_limits(tree: &InstanceTree, id: InstanceId) -> Option<(f32, f32)> {
    kept_bool(tree, id, "LimitsEnabled", false).then(|| {
        let lo = kept_number(tree, id, "LowerLimit", 0.0);
        let hi = kept_number(tree, id, "UpperLimit", 5.0);
        (lo.min(hi), hi.max(lo))
    })
}

/// How fast to slide (studs a second) and with how much force: a motor's
/// `Velocity` and `MotorMaxForce`, or a servo heading for `TargetPosition`
/// at up to `Speed` with `ServoMaxForce`.
pub(crate) fn slide_drive(
    tree: &InstanceTree,
    id: InstanceId,
    a0: InstanceId,
    a1: InstanceId,
    limits: Option<(f32, f32)>,
    dt: f32,
) -> Option<(f32, f32)> {
    match actuator(tree, id, "ActuatorType") {
        1 => {
            Some((kept_number(tree, id, "Velocity", 0.0), kept_number(tree, id, "MotorMaxForce", 0.0).abs()))
        }
        2 => {
            let mut target = kept_number(tree, id, "TargetPosition", 0.0);
            if let Some((lo, hi)) = limits {
                target = crate::clamp_lenient(target, lo, hi);
            }
            let at = slid(tree, a0, a1)?;
            let fastest = kept_number(tree, id, "Speed", 0.0).abs();
            let wanted = crate::clamp_lenient((target - at) / dt.max(1e-4), -fastest, fastest);
            Some((wanted, kept_number(tree, id, "ServoMaxForce", 0.0).abs()))
        }
        _ => None,
    }
}

/// How fast a cylinder turns (radians a second) and with how much torque.
fn spin_drive(
    tree: &InstanceTree,
    id: InstanceId,
    a0: InstanceId,
    a1: InstanceId,
    angles: Option<(f32, f32)>,
    dt: f32,
) -> Option<(f32, f32)> {
    match actuator(tree, id, "AngularActuatorType") {
        1 => Some((
            kept_number(tree, id, "AngularVelocity", 0.0),
            kept_number(tree, id, "MotorMaxTorque", 0.0).abs(),
        )),
        2 => {
            let mut target = kept_number(tree, id, "TargetAngle", 0.0).to_radians();
            if let Some((lo, hi)) = angles {
                target = crate::clamp_lenient(target, lo, hi);
            }
            let angle = angle_of(tree, a0, a1)?;
            let fastest = kept_number(tree, id, "AngularSpeed", 0.0).abs();
            let wanted = crate::clamp_lenient(wrap(target - angle) / dt.max(1e-4), -fastest, fastest);
            Some((wanted, kept_number(tree, id, "ServoMaxTorque", 0.0).abs()))
        }
        _ => None,
    }
}

/// How far a joint may bend (radians), when `LimitsEnabled`.
fn cone(tree: &InstanceTree, id: InstanceId) -> Option<f32> {
    kept_bool(tree, id, "LimitsEnabled", false)
        .then(|| kept_number(tree, id, "MaxAngle", 45.0).abs().min(180.0).to_radians())
}

/// Every enabled kept joint, as (constraint, kind, Attachment0, Attachment1).
pub(crate) fn joints(tree: &InstanceTree, dt: f32) -> Vec<(InstanceId, JointKind, InstanceId, InstanceId)> {
    let ws = tree.workspace();
    let names =
        ["PlaneConstraint", "UniversalConstraint", "TorsionSpringConstraint", "SlidingBallConstraint"];
    let mut found: Vec<(&str, InstanceId)> = Vec::new();
    for (name, ids) in names.into_iter().zip(kept_classes(tree, names)) {
        found.extend(ids.into_iter().map(|id| (name, id)));
    }
    found.extend(
        tree.descendants_of_class(ws, ClassKind::CylindricalConstraint)
            .into_iter()
            .map(|id| ("CylindricalConstraint", id)),
    );
    let mut out = Vec::new();
    for (name, id) in found {
        if !on(tree, id) {
            continue;
        }
        let (Some(a0), Some(a1)) = (
            attachment(tree, id, Property::Attachment0, "Attachment0"),
            attachment(tree, id, Property::Attachment1, "Attachment1"),
        ) else {
            continue;
        };
        let kind = match name {
            "PlaneConstraint" => JointKind::Plane,
            "UniversalConstraint" => JointKind::Universal { cone: cone(tree, id) },
            "TorsionSpringConstraint" => JointKind::Torsion {
                stiffness: kept_number(tree, id, "Stiffness", 100.0).max(0.0),
                damping: kept_number(tree, id, "Damping", 0.01).max(0.0),
                most: kept_number(tree, id, "MaxTorque", f32::INFINITY).abs().min(1e12),
                cone: cone(tree, id),
            },
            "SlidingBallConstraint" => {
                let limits = slide_limits(tree, id);
                JointKind::SlidingBall { limits, drive: slide_drive(tree, id, a0, a1, limits, dt) }
            }
            _ => {
                let limits = slide_limits(tree, id);
                let angles = kept_bool(tree, id, "RotationLimitsEnabled", false).then(|| {
                    let lo = kept_number(tree, id, "LowerAngle", -45.0).clamp(-180.0, 180.0).to_radians();
                    let hi = kept_number(tree, id, "UpperAngle", 45.0).clamp(-180.0, 180.0).to_radians();
                    (lo.min(hi), hi.max(lo))
                });
                JointKind::Cylinder {
                    limits,
                    drive: slide_drive(tree, id, a0, a1, limits, dt),
                    spin: spin_drive(tree, id, a0, a1, angles, dt),
                    angles,
                }
            }
        };
        out.push((id, kind, a0, a1));
    }
    out
}
