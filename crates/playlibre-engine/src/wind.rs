//! The workspace's GlobalWind.

use playlibre_instance::{InstanceTree, PropertyValue};

const MOST_WIND: f32 = 500.0;
const AIR_DENSITY: f32 = 0.0012;

pub fn global_wind(tree: &InstanceTree) -> playlibre_instance::Vec3 {
    match tree.get_extra(tree.workspace(), "GlobalWind") {
        Ok(Some(PropertyValue::Vec3(v))) if v.x.is_finite() && v.y.is_finite() && v.z.is_finite() => {
            let length = v.length();
            if length > MOST_WIND { v * (MOST_WIND / length) } else { v }
        }
        _ => playlibre_instance::Vec3::ZERO,
    }
}

pub fn air_density(tree: &InstanceTree) -> f32 {
    match tree.get_extra(tree.workspace(), "AirDensity") {
        Ok(Some(PropertyValue::Number(n))) if n.is_finite() => (n as f32).clamp(0.0, 1.0),
        _ => AIR_DENSITY,
    }
}
