//! What a part is made of, for physics: how heavy it is for its size, how
//! much it grips, and how much it bounces. Each material has its own, as
//! the reference platform documents them, and a part's `CustomPhysicalProperties` can set
//! its own instead.

use crate::{
    EnumValue, InstanceId, InstanceTree, Material, PartShape, Property, PropertyValue, Rotation, Vec3,
};

/// The extra a part keeps its custom physical properties in: five numbers
/// (density, friction, elasticity, friction weight, elasticity weight).
/// Not the property's own name, which would show scripts the raw text.
pub const CUSTOM: &str = "playlibre.physical";

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Physical {
    /// Mass for each cubic stud.
    pub density: f32,
    /// 0 slides like ice, 2 grips completely.
    pub friction: f32,
    /// 0 doesn't bounce, 1 bounces back as high as it fell.
    pub elasticity: f32,
    /// How much this part's friction counts against what it touches.
    pub friction_weight: f32,
    /// How much this part's elasticity counts against what it touches.
    pub elasticity_weight: f32,
}

impl Physical {
    const fn new(density: f32, friction: f32, elasticity: f32) -> Self {
        Physical { density, friction, elasticity, friction_weight: 1.0, elasticity_weight: 1.0 }
    }

    const fn weighted(self, elasticity_weight: f32, friction_weight: f32) -> Self {
        Physical { friction_weight, elasticity_weight, ..self }
    }

    /// What `material` is made of.
    pub fn of_material(material: Material) -> Physical {
        use Material as M;
        match material {
            M::Plastic | M::Air | M::Water => Physical::new(0.7, 0.3, 0.5),
            M::SmoothPlastic => Physical::new(0.7, 0.2, 0.5),
            M::Neon => Physical::new(0.7, 0.3, 0.2),
            M::Wood | M::WoodPlanks => Physical::new(0.35, 0.48, 0.2),
            M::Marble => Physical::new(2.563, 0.2, 0.17),
            M::Basalt => Physical::new(2.691, 0.7, 0.15).weighted(1.0, 0.3),
            M::Slate | M::Granite => Physical::new(2.691, 0.4, 0.2),
            M::CrackedLava => Physical::new(2.691, 0.65, 0.15),
            M::Concrete => Physical::new(2.403, 0.7, 0.2).weighted(1.0, 0.3),
            M::Limestone => Physical::new(2.691, 0.5, 0.15),
            M::Pavement => Physical::new(2.691, 0.5, 0.17).weighted(1.0, 0.3),
            M::Brick => Physical::new(1.922, 0.8, 0.15).weighted(1.0, 0.3),
            M::Pebble => Physical::new(2.403, 0.4, 0.17).weighted(1.5, 1.0),
            M::Cobblestone | M::Rock => Physical::new(2.691, 0.5, 0.17),
            M::Sandstone => Physical::new(2.691, 0.5, 0.15).weighted(1.0, 5.0),
            M::CorrodedMetal => Physical::new(7.85, 0.7, 0.2),
            M::DiamondPlate => Physical::new(7.85, 0.35, 0.25),
            M::Foil => Physical::new(2.7, 0.4, 0.25),
            M::Metal => Physical::new(7.85, 0.4, 0.25),
            M::Grass => Physical::new(0.9, 0.4, 0.1).weighted(1.5, 1.0),
            M::LeafyGrass => Physical::new(0.9, 0.4, 0.1).weighted(2.0, 2.0),
            M::Ground => Physical::new(0.9, 0.45, 0.1),
            M::Sand => Physical::new(1.602, 0.5, 0.05).weighted(2.5, 5.0),
            M::Fabric => Physical::new(0.7, 0.35, 0.05),
            M::Snow => Physical::new(0.9, 0.3, 0.03).weighted(4.0, 3.0),
            M::Mud => Physical::new(0.9, 0.3, 0.07).weighted(4.0, 3.0),
            M::Asphalt => Physical::new(2.36, 0.8, 0.2).weighted(1.0, 0.3),
            M::Salt => Physical::new(2.165, 0.5, 0.05),
            M::Ice => Physical::new(0.919, 0.02, 0.15).weighted(1.0, 3.0),
            M::Glacier => Physical::new(0.919, 0.05, 0.15).weighted(1.0, 2.0),
            M::Glass | M::ForceField => Physical::new(2.403, 0.25, 0.2),
        }
    }

    /// The five numbers, in the order `PhysicalProperties.new` takes them.
    pub fn to_array(self) -> [f32; 5] {
        [self.density, self.friction, self.elasticity, self.friction_weight, self.elasticity_weight]
    }

    /// From the five numbers, kept to the ranges the reference platform allows.
    pub fn from_array(n: [f32; 5]) -> Physical {
        Physical {
            density: n[0].clamp(0.01, 100.0),
            friction: n[1].clamp(0.0, 2.0),
            elasticity: n[2].clamp(0.0, 1.0),
            friction_weight: n[3].clamp(0.0, 100.0),
            elasticity_weight: n[4].clamp(0.0, 100.0),
        }
    }
}

/// A part's custom physical properties, if it has them.
pub fn custom(tree: &InstanceTree, id: InstanceId) -> Option<Physical> {
    let Ok(Some(PropertyValue::String(text))) = tree.get_extra(id, CUSTOM) else { return None };
    let mut n = [0.0f32; 5];
    let mut parts = text.split_whitespace();
    for slot in &mut n {
        *slot = parts.next()?.parse().ok()?;
    }
    Some(Physical::from_array(n))
}

/// Gives a part custom physical properties, or takes them away with `None`.
pub fn set_custom(
    tree: &mut InstanceTree,
    id: InstanceId,
    physical: Option<Physical>,
) -> crate::tree::Result<()> {
    let value = physical.map(|p| {
        let n = p.to_array();
        PropertyValue::String(format!("{} {} {} {} {}", n[0], n[1], n[2], n[3], n[4]))
    });
    tree.set_extra(id, CUSTOM, value)
}

/// What a part is made of: its custom physical properties, or else its material's.
pub fn of_part(tree: &InstanceTree, id: InstanceId) -> Physical {
    custom(tree, id).unwrap_or_else(|| {
        let material = match tree.get(id, Property::Material) {
            Ok(PropertyValue::Enum(EnumValue::Material(m))) => m,
            _ => Material::Plastic,
        };
        Physical::of_material(material)
    })
}

fn shape_of(tree: &InstanceTree, id: InstanceId) -> PartShape {
    match tree.get_enum(id, Property::Shape) {
        Some(EnumValue::Shape(shape)) => shape,
        _ => PartShape::Block,
    }
}

/// How much space a part of `size` fills.
fn volume(size: Vec3, shape: PartShape) -> f32 {
    use std::f32::consts::PI;
    let round = size.y.min(size.z) * 0.5;
    match shape {
        PartShape::Block => size.x * size.y * size.z,
        PartShape::Ball => 4.0 / 3.0 * PI * (size.x.min(size.y).min(size.z) * 0.5).powi(3),
        PartShape::Cylinder => PI * round * round * size.x,
        PartShape::Wedge => size.x * size.y * size.z * 0.5,
    }
}

/// A part's mass: what its shape holds times its density.
pub fn mass(tree: &InstanceTree, id: InstanceId) -> f32 {
    let s = tree.get_vec3(id, Property::Size).unwrap_or_default();
    (volume(s, shape_of(tree, id)) * of_part(tree, id).density).max(0.01)
}

/// The middle of a part's mass, in the part's own space.
pub fn centre_of_mass(tree: &InstanceTree, id: InstanceId) -> Vec3 {
    spread(tree.get_vec3(id, Property::Size).unwrap_or_default(), shape_of(tree, id)).0
}

/// Whether a part weighs nothing in an assembly whose root is another part.
pub fn massless(tree: &InstanceTree, id: InstanceId) -> bool {
    tree.get_bool(id, Property::Massless) == Some(true)
}

/// A part's RootPriority.
pub fn root_priority(tree: &InstanceTree, id: InstanceId) -> i32 {
    match tree.get_extra(id, "RootPriority") {
        Ok(Some(PropertyValue::Number(n))) => n as i32,
        _ => 0,
    }
}

type Rows = [[f32; 3]; 3];

/// Parts that move as one: their mass, its middle, and how hard they are to turn.
#[derive(Debug, Clone, Copy)]
pub struct Assembly {
    pub mass: f32,
    pub middle: Vec3,
    /// Turns an angular impulse into a change of spin.
    unturn: Rows,
}

impl Assembly {
    /// `parts` moving with `root`.
    pub fn of(tree: &InstanceTree, root: InstanceId, parts: impl IntoIterator<Item = InstanceId>) -> Self {
        let one = |id: InstanceId| {
            let size = tree.get_vec3(id, Property::Size).unwrap_or_default();
            let at = tree.get_vec3(id, Property::Position).unwrap_or_default();
            let turn =
                Rotation::from_orientation(tree.get_vec3(id, Property::Orientation).unwrap_or_default());
            let shape = shape_of(tree, id);
            let (middle, spread, lean) = spread(size, shape);
            (mass(tree, id), at + turn.apply(middle), turn, spread, lean)
        };
        let mut found: smallvec::SmallVec<[_; 4]> = smallvec::smallvec![one(root)];
        found.extend(parts.into_iter().filter(|p| *p != root && !massless(tree, *p)).map(one));
        let mass: f32 = found.iter().map(|p| p.0).sum();
        let middle = found.iter().fold(Vec3::ZERO, |sum, p| sum + p.1 * (p.0 / mass));
        let mut c: Rows = [[0.0; 3]; 3];
        for (m, at, turn, spread, lean) in found {
            let axes = [turn.x, turn.y, turn.z].map(xyz);
            let (s, d) = (xyz(spread), xyz(at - middle));
            for i in 0..3 {
                for j in 0..3 {
                    let own: f32 = (0..3).map(|k| axes[k][i] * axes[k][j] * s[k]).sum();
                    let leaning = lean * (axes[1][i] * axes[2][j] + axes[2][i] * axes[1][j]);
                    c[i][j] += m * (own + leaning + d[i] * d[j]);
                }
            }
        }
        let trace = c[0][0] + c[1][1] + c[2][2];
        let mut inertia = c.map(|row| row.map(|v| -v));
        for (i, row) in inertia.iter_mut().enumerate() {
            row[i] += trace;
        }
        Assembly { mass, middle, unturn: inverse(inertia) }
    }

    /// The change of spin an angular impulse makes.
    pub fn spin_from(&self, impulse: Vec3) -> Vec3 {
        let v = xyz(impulse);
        let row = |r: [f32; 3]| r[0] * v[0] + r[1] * v[1] + r[2] * v[2];
        Vec3::new(row(self.unturn[0]), row(self.unturn[1]), row(self.unturn[2]))
    }

    /// How hard it is to turn about `axis` (of length 1).
    pub fn inertia_about(&self, axis: Vec3) -> f32 {
        1.0 / axis.dot(self.spin_from(axis)).max(1e-9)
    }
}

fn xyz(v: Vec3) -> [f32; 3] {
    [v.x, v.y, v.z]
}

/// A solid's middle, how far it spreads along each of its axes (the mean
/// square), and how its Y and Z go together.
fn spread(size: Vec3, shape: PartShape) -> (Vec3, Vec3, f32) {
    let sq = Vec3::new(size.x * size.x, size.y * size.y, size.z * size.z);
    let round = size.y.min(size.z) * 0.5;
    match shape {
        PartShape::Block => (Vec3::ZERO, sq / 12.0, 0.0),
        PartShape::Ball => {
            let r = size.x.min(size.y).min(size.z) * 0.5;
            (Vec3::ZERO, Vec3::new(r * r, r * r, r * r) / 5.0, 0.0)
        }
        PartShape::Cylinder => {
            (Vec3::ZERO, Vec3::new(sq.x / 12.0, round * round / 4.0, round * round / 4.0), 0.0)
        }
        PartShape::Wedge => (
            Vec3::new(0.0, -size.y / 6.0, size.z / 6.0),
            Vec3::new(sq.x / 12.0, sq.y / 18.0, sq.z / 18.0),
            size.y * size.z / 36.0,
        ),
    }
}

fn inverse(m: Rows) -> Rows {
    let cof = |a: usize, b: usize, c: usize, d: usize| m[a][b] * m[c][d] - m[a][d] * m[c][b];
    let c = [cof(1, 1, 2, 2), cof(1, 2, 2, 0), cof(1, 0, 2, 1)];
    let det = m[0][0] * c[0] + m[0][1] * c[1] + m[0][2] * c[2];
    if det.is_nan() || det <= 1e-30 {
        return [[0.0; 3]; 3];
    }
    let k = 1.0 / det;
    [
        [c[0] * k, cof(0, 2, 2, 1) * k, cof(0, 1, 1, 2) * k],
        [c[1] * k, cof(0, 0, 2, 2) * k, cof(0, 2, 1, 0) * k],
        [c[2] * k, cof(0, 1, 2, 0) * k, cof(0, 0, 1, 1) * k],
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ClassKind;

    #[test]
    fn parts_weigh_and_grip_by_material_unless_set_otherwise() {
        let mut tree = InstanceTree::new();
        let part = tree.create(ClassKind::Part, "Block").unwrap();
        tree.set(part, Property::Size, PropertyValue::Vec3(Vec3::new(2.0, 1.0, 4.0))).unwrap();
        // Plastic, as before materials counted.
        assert!((mass(&tree, part) - 8.0 * 0.7).abs() < 1e-4);
        tree.set(part, Property::Material, PropertyValue::Enum(EnumValue::Material(Material::Ice))).unwrap();
        assert!(of_part(&tree, part).friction < 0.05, "ice is slippery");
        let rubber = Physical {
            density: 1.0,
            friction: 1.5,
            elasticity: 0.9,
            friction_weight: 1.0,
            elasticity_weight: 1.0,
        };
        set_custom(&mut tree, part, Some(rubber)).unwrap();
        assert_eq!(of_part(&tree, part), rubber);
        assert!((mass(&tree, part) - 8.0).abs() < 1e-4);
        set_custom(&mut tree, part, None).unwrap();
        assert!(of_part(&tree, part).friction < 0.05);
        // Out of the reference platform's ranges: kept inside them.
        assert_eq!(Physical::from_array([0.0, 9.0, -1.0, 1.0, 1.0]).friction, 2.0);
    }
}
