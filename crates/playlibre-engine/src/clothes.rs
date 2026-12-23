//! Classic clothes: a shirt's or pants' template picture cut up and laid
//! on the sides of the torso, arms and legs, as the usual 585 by 559
//! clothing template lays them out.

use playlibre_instance::{ClassKind, Color3, InstanceId, InstanceTree, NormalId, Property, PropertyValue};

/// The template's size in pixels; pictures of another size are cut in
/// the same proportions.
const WIDTH: f32 = 585.0;
const HEIGHT: f32 = 559.0;

/// Which kind of clothes, in the order they are drawn: pants first, the
/// shirt over them and a T-shirt picture on top.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Layer {
    Pants,
    Shirt,
    TShirt,
}

impl Layer {
    /// The kind of clothes `id` is, if it is clothes.
    pub fn of(tree: &InstanceTree, id: InstanceId) -> Option<Layer> {
        match tree.class(id).ok()? {
            ClassKind::Pants => Some(Layer::Pants),
            ClassKind::Shirt => Some(Layer::Shirt),
            ClassKind::Other
                if tree.get_string(id, Property::OtherClass).as_deref() == Some("ShirtGraphic") =>
            {
                Some(Layer::TShirt)
            }
            _ => None,
        }
    }

    /// The picture these clothes show (their template), if any.
    pub fn picture(self, tree: &InstanceTree, id: InstanceId) -> Option<String> {
        let key = match self {
            Layer::Pants => "PantsTemplate",
            Layer::Shirt => "ShirtTemplate",
            Layer::TShirt => "Graphic",
        };
        match tree.get_extra(id, key) {
            Ok(Some(PropertyValue::String(s))) if !s.trim().is_empty() => Some(s.trim().to_owned()),
            _ => None,
        }
    }

    /// The colour the picture is tinted (`Color3`, white unless set).
    pub fn tint(tree: &InstanceTree, id: InstanceId) -> Color3 {
        match tree.get_extra(id, "Color3") {
            Ok(Some(PropertyValue::Color3(c))) => c,
            _ => Color3::WHITE,
        }
    }

    /// How far in front of the body this layer is drawn (decals use 1).
    pub fn depth_bias(self) -> f32 {
        match self {
            Layer::Pants => 2.0,
            Layer::Shirt => 3.0,
            Layer::TShirt => 4.0,
        }
    }
}

/// Body parts clothes are drawn on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Limb {
    Torso,
    LeftArm,
    RightArm,
    LeftLeg,
    RightLeg,
}

impl Limb {
    pub const ALL: [Limb; 5] = [Limb::Torso, Limb::LeftArm, Limb::RightArm, Limb::LeftLeg, Limb::RightLeg];

    pub fn name(self) -> &'static str {
        match self {
            Limb::Torso => "Torso",
            Limb::LeftArm => "Left Arm",
            Limb::RightArm => "Right Arm",
            Limb::LeftLeg => "Left Leg",
            Limb::RightLeg => "Right Leg",
        }
    }
}

/// A piece of the template: which side of the part it goes on and the
/// part of the picture it shows, as `[u, v, width, height]` from 0 to 1
/// (a negative width and height turn it half round).
pub type Piece = (NormalId, [f32; 4]);

fn cut(face: NormalId, x: f32, y: f32, w: f32, h: f32, turned: bool) -> Piece {
    let (u, v, w, h) = (x / WIDTH, y / HEIGHT, w / WIDTH, h / HEIGHT);
    if turned { (face, [u + w, v + h, -w, -h]) } else { (face, [u, v, w, h]) }
}

/// The torso's six sides.
fn torso() -> Vec<Piece> {
    vec![
        cut(NormalId::Front, 231.0, 74.0, 128.0, 128.0, false),
        cut(NormalId::Back, 427.0, 74.0, 128.0, 128.0, false),
        cut(NormalId::Right, 165.0, 74.0, 64.0, 128.0, false),
        cut(NormalId::Left, 361.0, 74.0, 64.0, 128.0, false),
        cut(NormalId::Top, 231.0, 8.0, 128.0, 64.0, true),
        cut(NormalId::Bottom, 231.0, 204.0, 128.0, 64.0, true),
    ]
}

/// An arm's or leg's six sides: the right limb is on the left of the
/// template, the left limb on the right.
fn arm_or_leg(right: bool) -> Vec<Piece> {
    let (front, side_l, back, side_r) =
        if right { (217.0, 19.0, 85.0, 151.0) } else { (308.0, 374.0, 440.0, 506.0) };
    vec![
        cut(NormalId::Front, front, 355.0, 64.0, 128.0, false),
        cut(NormalId::Left, side_l, 355.0, 64.0, 128.0, false),
        cut(NormalId::Back, back, 355.0, 64.0, 128.0, false),
        cut(NormalId::Right, side_r, 355.0, 64.0, 128.0, false),
        cut(NormalId::Top, front, 289.0, 64.0, 64.0, true),
        cut(NormalId::Bottom, front, 485.0, 64.0, 64.0, true),
    ]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    Torso,
    RightLimb,
    LeftLimb,
    Chest,
}

impl Shape {
    pub const ALL: [Shape; 4] = [Shape::Torso, Shape::RightLimb, Shape::LeftLimb, Shape::Chest];

    pub fn of(layer: Layer, limb: Limb) -> Option<Shape> {
        match (layer, limb) {
            (Layer::TShirt, Limb::Torso) => Some(Shape::Chest),
            (Layer::TShirt, _) => None,
            (_, Limb::Torso) => Some(Shape::Torso),
            (Layer::Shirt, Limb::RightArm) | (Layer::Pants, Limb::RightLeg) => Some(Shape::RightLimb),
            (Layer::Shirt, Limb::LeftArm) | (Layer::Pants, Limb::LeftLeg) => Some(Shape::LeftLimb),
            _ => None,
        }
    }

    pub fn pieces(self) -> Vec<Piece> {
        match self {
            Shape::Torso => torso(),
            Shape::RightLimb => arm_or_leg(true),
            Shape::LeftLimb => arm_or_leg(false),
            Shape::Chest => vec![(NormalId::Front, [0.0, 0.0, 1.0, 1.0])],
        }
    }

    pub fn smallest_cut(self) -> f32 {
        self.pieces().iter().map(|(_, [_, _, w, h])| w.abs().min(h.abs())).fold(1.0, f32::min)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_piece_is_inside_the_template() {
        for shape in Shape::ALL {
            for (_, [u, v, w, h]) in shape.pieces() {
                for (a, b) in [(u, u + w), (v, v + h)] {
                    assert!((0.0..=1.0).contains(&a) && (0.0..=1.0).contains(&b), "{shape:?}");
                }
            }
        }
    }

    #[test]
    fn shirts_cover_the_arms_and_pants_the_legs() {
        let sides = |layer, limb| Shape::of(layer, limb).map_or(0, |s| s.pieces().len());
        assert_eq!(sides(Layer::Shirt, Limb::LeftArm), 6);
        assert_eq!(sides(Layer::Shirt, Limb::LeftLeg), 0);
        assert_eq!(sides(Layer::Pants, Limb::RightLeg), 6);
        assert_eq!(sides(Layer::Pants, Limb::RightArm), 0);
        assert_eq!(sides(Layer::TShirt, Limb::Torso), 1);
    }
}
