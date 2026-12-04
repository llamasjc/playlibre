use crate::{InstanceId, InstanceTree, Property, PropertyValue};

pub const PROJECTION_TYPE: &str = "ProjectionType";
pub const ORTHOGRAPHIC_SIZE: &str = "OrthographicSize";
pub const ORTHOGRAPHIC_MODE: &str = "OrthographicMode";
pub const VIEW_STRETCH: &str = "ViewStretch";

pub const PROJECTION_TYPES: &[(&str, u32)] = &[("Perspective", 0), ("Orthographic", 1)];
pub const ORTHOGRAPHIC_MODES: &[(&str, u32)] =
    &[("Vertical", 0), ("Horizontal", 1), ("Diagonal", 2), ("MaxAxis", 3)];

pub struct Member {
    pub class: &'static str,
    pub key: &'static str,
    pub enumeration: Option<&'static str>,
    pub default: f64,
    pub low: f64,
    pub high: f64,
}

const fn member(
    key: &'static str,
    enumeration: Option<&'static str>,
    default: f64,
    low: f64,
    high: f64,
) -> Member {
    Member { class: "Camera", key, enumeration, default, low, high }
}

pub const MEMBERS: &[Member] = &[
    member(PROJECTION_TYPE, Some("ProjectionType"), 0.0, 0.0, 1.0),
    member(ORTHOGRAPHIC_MODE, Some("OrthographicMode"), 0.0, 0.0, 3.0),
    member(ORTHOGRAPHIC_SIZE, None, 35.0, 0.001, 100_000.0),
    member(VIEW_STRETCH, None, 1.0, 0.5, 2.0),
];

pub const ENUMS: &[(&str, &[(&str, u32)])] =
    &[("ProjectionType", PROJECTION_TYPES), ("OrthographicMode", ORTHOGRAPHIC_MODES)];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Lens {
    pub orthographic: bool,
    pub fov: f32,
    pub size: f32,
    pub mode: u32,
    pub stretch: f32,
}

impl Default for Lens {
    fn default() -> Self {
        Self { orthographic: false, fov: 70.0, size: 35.0, mode: 0, stretch: 1.0 }
    }
}

impl Lens {
    pub fn of(tree: &InstanceTree, camera: InstanceId) -> Self {
        let number = |key| match tree.get_extra(camera, key) {
            Ok(Some(PropertyValue::Number(n))) => Some(n),
            _ => None,
        };
        let usual = Self::default();
        Self {
            orthographic: number(PROJECTION_TYPE) == Some(1.0),
            fov: tree.get_number(camera, Property::FieldOfView).map_or(usual.fov, |n| n as f32),
            size: number(ORTHOGRAPHIC_SIZE).map_or(usual.size, |n| n.clamp(0.001, 100_000.0) as f32),
            mode: number(ORTHOGRAPHIC_MODE).map_or(0, |n| n as u32),
            stretch: number(VIEW_STRETCH).map_or(1.0, |n| n.clamp(0.5, 2.0) as f32),
        }
    }

    /// Half the view's width and height for a view `aspect` wide per unit
    /// high: in studs when orthographic, else the tangents of the half-angles.
    pub fn half_extents(&self, aspect: f32) -> (f32, f32) {
        let aspect = aspect.max(1e-4);
        if !self.orthographic {
            let h = (self.fov.to_radians() / 2.0).tan();
            return (h * aspect / self.stretch, h);
        }
        let half = self.size / 2.0;
        match self.mode {
            1 => (half, half / aspect / self.stretch),
            2 => {
                let h = half / (1.0 + aspect * aspect).sqrt();
                (h * aspect / self.stretch, h)
            }
            3 if aspect > 1.0 => (half, half / aspect / self.stretch),
            3 => (half * aspect / self.stretch, half),
            _ => (half * aspect / self.stretch, half),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extents_follow_the_mode() {
        let lens = Lens { orthographic: true, size: 20.0, ..Lens::default() };
        assert_eq!(lens.half_extents(2.0), (20.0, 10.0));
        assert_eq!(Lens { mode: 1, ..lens }.half_extents(2.0), (10.0, 5.0));
        assert_eq!(Lens { mode: 3, ..lens }.half_extents(0.5), (5.0, 10.0));
        assert_eq!(Lens { mode: 3, ..lens }.half_extents(2.0), (10.0, 5.0));
        let (w, h) = Lens { mode: 2, ..lens }.half_extents(1.0);
        assert!(((w * w + h * h).sqrt() - 10.0).abs() < 1e-4);
        assert_eq!(Lens { stretch: 2.0, ..lens }.half_extents(2.0), (10.0, 10.0));
    }
}
