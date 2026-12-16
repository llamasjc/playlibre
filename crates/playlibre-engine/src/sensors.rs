//! Sensors kept by name: `BuoyancySensor` says whether its part is in
//! terrain water (`FullySubmerged`, `TouchingSurface`), and
//! `FluidForceSensor` reports the air's push on its part (`Force`,
//! `Torque`, `CenterOfPressure`), worked out the way parts with fluid
//! forces are pushed (see `Rigid::air_on_faces`).

use bevy::math::{Quat, Vec3 as GVec3};
use playlibre_instance::{InstanceId, InstanceTree, Property, PropertyValue, Vec3};

use crate::kept_joints::kept_class;
use crate::physics::{Physics, orientation_quat};

/// The air's push on a box at `pos`, turned `rot`, of `size`, moving at
/// `vel` and spinning at `spin` (radians a second) in `wind`: the force,
/// the torque about its middle, and where the push acts on average.
pub fn air_push(
    pos: Vec3,
    rot: Quat,
    size: Vec3,
    vel: Vec3,
    spin: Vec3,
    wind: Vec3,
    air: f32,
) -> (Vec3, Vec3, Vec3) {
    let g = |v: Vec3| GVec3::new(v.x, v.y, v.z);
    let (centre, vel, spin, wind) = (g(pos), g(vel), g(spin), g(wind));
    let (mut force, mut torque, mut weighted, mut total) = (GVec3::ZERO, GVec3::ZERO, GVec3::ZERO, 0.0);
    for (axis, half, area) in [
        (GVec3::X, size.x * 0.5, size.y * size.z),
        (GVec3::Y, size.y * 0.5, size.x * size.z),
        (GVec3::Z, size.z * 0.5, size.x * size.y),
    ] {
        let n = rot * axis;
        let side = if (vel - wind).dot(n) >= 0.0 { 1.0 } else { -1.0 };
        let arm = n * (half * side);
        let meet = (vel + spin.cross(arm) - wind).dot(n) * side;
        if meet <= 1e-3 {
            continue;
        }
        let push = n * (-side * 0.5 * air * crate::rigid::SAIL * area * meet * meet);
        force += push;
        torque += arm.cross(push);
        weighted += (centre + arm) * push.length();
        total += push.length();
    }
    let at = if total > 0.0 { weighted / total } else { centre };
    let v = |v: GVec3| Vec3::new(v.x, v.y, v.z);
    (v(force), v(torque), v(at))
}

fn set(tree: &mut InstanceTree, id: InstanceId, name: &str, value: PropertyValue) {
    if tree.get_extra(id, name).ok().flatten().as_ref() != Some(&value) {
        let _ = tree.set_extra(id, name, Some(value));
    }
}

/// Brings every sensor's readings up to date. Call after the physics step.
pub fn update(tree: &mut InstanceTree, physics: &Physics) {
    let buoyancy = kept_class(tree, "BuoyancySensor");
    let fluid = kept_class(tree, "FluidForceSensor");
    if buoyancy.is_empty() && fluid.is_empty() {
        return;
    }
    let part_of = |tree: &InstanceTree, id: InstanceId| {
        let part = tree.parent(id).ok()??;
        tree.class(part).ok()?.is_physical().then_some(part)
    };
    let pose = |tree: &InstanceTree, part: InstanceId| {
        let pos = tree.get_vec3(part, Property::Position)?;
        let rot = orientation_quat(tree.get_vec3(part, Property::Orientation).unwrap_or_default());
        Some((pos, rot, tree.get_vec3(part, Property::Size).unwrap_or_default()))
    };
    for sensor in buoyancy {
        let Some((pos, rot, size)) = part_of(tree, sensor).and_then(|p| pose(tree, p)) else { continue };
        let under = tree
            .terrain()
            .and_then(|t| tree.voxels(t).ok())
            .map_or(0.0, |voxels| crate::rigid::submerged(voxels, pos, rot, size).0);
        set(tree, sensor, "FullySubmerged", PropertyValue::Bool(under >= 0.999));
        set(tree, sensor, "TouchingSurface", PropertyValue::Bool(under > 0.0 && under < 0.999));
    }
    let wind = crate::wind::global_wind(tree);
    let air = crate::wind::air_density(tree);
    for sensor in fluid {
        let Some(part) = part_of(tree, sensor) else { continue };
        let Some((pos, rot, size)) = pose(tree, part) else { continue };
        let (vel, spin) = (physics.velocity(part), physics.angular_velocity(part));
        let (force, torque, at) = air_push(pos, rot, size, vel, spin, wind, air);
        set(tree, sensor, "Force", PropertyValue::Vec3(force));
        set(tree, sensor, "Torque", PropertyValue::Vec3(torque));
        set(tree, sensor, "CenterOfPressure", PropertyValue::Vec3(at));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_flat_plate_falling_is_held_back_and_a_slanted_one_slides() {
        let size = Vec3::new(4.0, 0.2, 4.0);
        let down = Vec3::new(0.0, -50.0, 0.0);
        let (f, _, at) = air_push(Vec3::ZERO, Quat::IDENTITY, size, down, Vec3::ZERO, Vec3::ZERO, 0.0012);
        assert!(f.y > 0.0 && f.x.abs() < 1e-4 && f.z.abs() < 1e-4, "{f:?}");
        assert!((at.y + 0.1).abs() < 1e-4, "pushed on its bottom face: {at:?}");
        let tilt = Quat::from_rotation_z(0.4);
        let (f, _, _) = air_push(Vec3::ZERO, tilt, size, down, Vec3::ZERO, Vec3::ZERO, 0.0012);
        assert!(f.y > 0.0 && f.x.abs() > 0.1, "a slanted plate is pushed sideways too: {f:?}");
        let (f, _, _) = air_push(Vec3::ZERO, tilt, size, Vec3::ZERO, Vec3::ZERO, Vec3::ZERO, 0.0012);
        assert_eq!(f, Vec3::ZERO, "still air on a still part");
    }
}
