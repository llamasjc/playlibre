//! How a part's surface is drawn when something gives it pictures of its
//! own: a `SurfaceAppearance` inside a model part, or a `MaterialVariant`
//! (kept in the [`ClassKind::MaterialService`]) standing in for its material.
//!
//! Both classes are kept as [`ClassKind::Other`] instances, with their
//! properties as extras under the public API names (`ColorMap`,
//! `NormalMap`, `BaseMaterial`, ...), so files, scripts, saving and joined
//! players all treat them like any other kept class. This module reads
//! them back as one [`SurfaceLook`] for the renderer, and finds the
//! variant a part uses the way the public API docs describe.

use crate::{ClassKind, Color3, EnumValue, InstanceId, InstanceTree, Material, Property, PropertyValue};

/// The class name a surface appearance is kept under.
pub const SURFACE_APPEARANCE: &str = "SurfaceAppearance";
/// The class name a material variant is kept under.
pub const MATERIAL_VARIANT: &str = "MaterialVariant";
/// The extra a part names its material variant in (empty for none).
pub const PART_VARIANT: &str = "MaterialVariant";
/// The extras on the material service that name the variant every part of
/// a material uses unless it names its own: this, then the material's
/// name, such as `PlasticName`.
pub const OVERRIDE_SUFFIX: &str = "Name";

/// How the colour picture's see-through-ness (its alpha) is used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum SurfaceAlpha {
    /// The picture is laid over the part's own colour: where it is
    /// see-through, the part's colour shows.
    #[default]
    Overlay,
    /// The surface is see-through where the picture is.
    Transparency,
    /// The tint colour is applied only as much as the picture is solid.
    TintMask,
    /// The picture's alpha is ignored.
    Opaque,
}

impl SurfaceAlpha {
    /// From the API's `AlphaMode` number.
    pub fn from_api(n: u32) -> Self {
        match n {
            1 => SurfaceAlpha::Transparency,
            2 => SurfaceAlpha::TintMask,
            3 => SurfaceAlpha::Opaque,
            _ => SurfaceAlpha::Overlay,
        }
    }
}

/// The pictures and settings a part's surface is drawn with.
#[derive(Debug, Clone, PartialEq)]
pub struct SurfaceLook {
    /// The colour picture (empty for none).
    pub color_map: String,
    /// The bumps, as a tangent-space normal picture (empty for none).
    pub normal_map: String,
    /// White where metal, black where not (empty for none).
    pub metalness_map: String,
    /// White where rough, black where smooth (empty for none).
    pub roughness_map: String,
    /// Multiplies the colour picture.
    pub tint: Color3,
    pub alpha: SurfaceAlpha,
    /// For a material variant: how many studs one copy of the pictures
    /// covers (they repeat across the part). None: the model's own
    /// picture positions, as a surface appearance uses.
    pub studs_per_tile: Option<f32>,
    /// Whether it came from a material variant (tinted by the part's
    /// colour) rather than a surface appearance.
    pub from_variant: bool,
    /// The instance it came from.
    pub source: InstanceId,
}

impl SurfaceLook {
    /// Whether it has any picture at all.
    pub fn has_pictures(&self) -> bool {
        !(self.color_map.is_empty()
            && self.normal_map.is_empty()
            && self.metalness_map.is_empty()
            && self.roughness_map.is_empty())
    }
}

/// The API's number for each material (`Enum.Material`), which variants'
/// `BaseMaterial` is kept as.
pub fn material_number(material: Material) -> u32 {
    use Material as M;
    match material {
        M::Plastic => 256,
        M::SmoothPlastic => 272,
        M::Neon => 288,
        M::Wood => 512,
        M::WoodPlanks => 528,
        M::Marble => 784,
        M::Basalt => 788,
        M::Slate => 800,
        M::CrackedLava => 804,
        M::Concrete => 816,
        M::Limestone => 820,
        M::Granite => 832,
        M::Pavement => 836,
        M::Brick => 848,
        M::Pebble => 864,
        M::Cobblestone => 880,
        M::Rock => 896,
        M::Sandstone => 912,
        M::CorrodedMetal => 1040,
        M::DiamondPlate => 1056,
        M::Foil => 1072,
        M::Metal => 1088,
        M::Grass => 1280,
        M::LeafyGrass => 1284,
        M::Sand => 1296,
        M::Fabric => 1312,
        M::Snow => 1328,
        M::Mud => 1344,
        M::Ground => 1360,
        M::Asphalt => 1376,
        M::Salt => 1392,
        M::Ice => 1536,
        M::Glacier => 1552,
        M::Glass => 1568,
        M::ForceField => 1584,
        M::Air => 1792,
        M::Water => 2048,
    }
}

/// The API's name for each material, as the material service's override
/// extras use it (`PlasticName`).
pub fn material_api_name(material: Material) -> &'static str {
    use Material as M;
    match material {
        M::Plastic => "Plastic",
        M::SmoothPlastic => "SmoothPlastic",
        M::Neon => "Neon",
        M::Wood => "Wood",
        M::WoodPlanks => "WoodPlanks",
        M::Marble => "Marble",
        M::Basalt => "Basalt",
        M::Slate => "Slate",
        M::CrackedLava => "CrackedLava",
        M::Concrete => "Concrete",
        M::Limestone => "Limestone",
        M::Granite => "Granite",
        M::Pavement => "Pavement",
        M::Brick => "Brick",
        M::Pebble => "Pebble",
        M::Cobblestone => "Cobblestone",
        M::Rock => "Rock",
        M::Sandstone => "Sandstone",
        M::CorrodedMetal => "CorrodedMetal",
        M::DiamondPlate => "DiamondPlate",
        M::Foil => "Foil",
        M::Metal => "Metal",
        M::Grass => "Grass",
        M::LeafyGrass => "LeafyGrass",
        M::Sand => "Sand",
        M::Fabric => "Fabric",
        M::Snow => "Snow",
        M::Mud => "Mud",
        M::Ground => "Ground",
        M::Asphalt => "Asphalt",
        M::Salt => "Salt",
        M::Ice => "Ice",
        M::Glacier => "Glacier",
        M::Glass => "Glass",
        M::ForceField => "ForceField",
        M::Air => "Air",
        M::Water => "Water",
    }
}

/// Whether `id` is kept as the API class `name`.
pub fn is_kept_class(tree: &InstanceTree, id: InstanceId, name: &str) -> bool {
    tree.class(id) == Ok(ClassKind::Other)
        && matches!(tree.get(id, Property::OtherClass), Ok(PropertyValue::String(c)) if c == name)
}

/// A picture address kept under `key`, or under its newer `keyContent` name.
fn picture(tree: &InstanceTree, id: InstanceId, key: &str) -> String {
    let get = |k: &str| match tree.get_extra(id, k) {
        Ok(Some(PropertyValue::String(s))) => s.trim().to_owned(),
        _ => String::new(),
    };
    let own = get(key);
    if own.is_empty() { get(&format!("{key}Content")) } else { own }
}

fn number(tree: &InstanceTree, id: InstanceId, key: &str) -> Option<f64> {
    match tree.get_extra(id, key) {
        Ok(Some(PropertyValue::Number(n))) if n.is_finite() => Some(n),
        _ => None,
    }
}

fn look_of(tree: &InstanceTree, id: InstanceId, variant: bool) -> SurfaceLook {
    let tint = match tree.get_extra(id, "Color") {
        Ok(Some(PropertyValue::Color3(c))) if !variant => c,
        _ => Color3::WHITE,
    };
    // A variant ignores its colour picture's alpha unless told otherwise.
    let default_alpha = if variant { 3 } else { 0 };
    let alpha = SurfaceAlpha::from_api(number(tree, id, "AlphaMode").map_or(default_alpha, |n| n as u32));
    SurfaceLook {
        color_map: picture(tree, id, "ColorMap"),
        normal_map: picture(tree, id, "NormalMap"),
        metalness_map: picture(tree, id, "MetalnessMap"),
        roughness_map: picture(tree, id, "RoughnessMap"),
        tint,
        alpha,
        studs_per_tile: variant
            .then(|| number(tree, id, "StudsPerTile").map_or(10.0, |n| n as f32).clamp(0.1, 1.0e4)),
        from_variant: variant,
        source: id,
    }
}

/// The surface appearance a part draws with: the first one inside it.
/// The public API docs give it to model parts (mesh parts and unions);
/// a plain block ignores it, as there.
pub fn surface_appearance(tree: &InstanceTree, part: InstanceId) -> Option<InstanceId> {
    let found =
        tree.children(part).ok()?.iter().copied().find(|c| is_kept_class(tree, *c, SURFACE_APPEARANCE))?;
    let model = tree.get_string(part, Property::MeshId).is_some_and(|m| !m.trim().is_empty());
    model.then_some(found)
}

/// The game's material variants, for finding a part's quickly.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Variants {
    /// Name, base material number, the variant. First found wins.
    found: Vec<(String, u32, InstanceId)>,
    /// Material number to the variant every part of it uses by default.
    overrides: Vec<(u32, String)>,
}

impl Variants {
    /// Every variant under the material service, and its overrides.
    pub fn gather(tree: &InstanceTree) -> Self {
        let mut out = Variants::default();
        let Some(service) = tree.service(ClassKind::MaterialService) else { return out };
        for id in tree.descendants(service).unwrap_or_default() {
            if !is_kept_class(tree, id, MATERIAL_VARIANT) {
                continue;
            }
            let name = tree.name(id).unwrap_or_default().to_owned();
            let base = number(tree, id, "BaseMaterial").map_or(256, |n| n as u32);
            out.found.push((name, base, id));
        }
        if let Ok(extras) = tree.extras(service) {
            for (key, value) in extras {
                let (Some(material), PropertyValue::String(name)) =
                    (key.strip_suffix(OVERRIDE_SUFFIX), value)
                else {
                    continue;
                };
                let Some(m) = ALL_MATERIALS.iter().find(|m| material_api_name(**m) == material) else {
                    continue;
                };
                if !name.is_empty() {
                    out.overrides.push((material_number(*m), name.clone()));
                }
            }
        }
        out
    }

    /// Whether there are none (the usual case: nothing to look up).
    pub fn is_empty(&self) -> bool {
        self.found.is_empty()
    }

    /// The variants found, to notice one being destroyed or moved away.
    pub fn ids(&self) -> impl Iterator<Item = InstanceId> + '_ {
        self.found.iter().map(|(_, _, id)| *id)
    }

    /// The variant named `name` for `material`.
    pub fn find(&self, material: Material, name: &str) -> Option<InstanceId> {
        let n = material_number(material);
        self.found.iter().find(|(v, base, _)| *base == n && v == name).map(|(_, _, id)| *id)
    }

    /// The variant a part of `material` naming `own` (maybe empty) uses:
    /// its own when it names one that exists, else the material's
    /// override. A part naming one that doesn't exist draws as its material.
    pub fn for_part(&self, material: Material, own: &str) -> Option<InstanceId> {
        if !own.is_empty() {
            return self.find(material, own);
        }
        let n = material_number(material);
        let name = self.overrides.iter().find(|(m, _)| *m == n).map(|(_, name)| name)?;
        self.find(material, name)
    }
}

const ALL_MATERIALS: &[Material] = &[
    Material::Plastic,
    Material::SmoothPlastic,
    Material::Neon,
    Material::Metal,
    Material::Glass,
    Material::Wood,
    Material::Brick,
    Material::Grass,
    Material::Sand,
    Material::Rock,
    Material::Snow,
    Material::Water,
    Material::Air,
    Material::Slate,
    Material::Concrete,
    Material::CorrodedMetal,
    Material::DiamondPlate,
    Material::Foil,
    Material::Granite,
    Material::Marble,
    Material::Pebble,
    Material::Cobblestone,
    Material::Fabric,
    Material::Ice,
    Material::ForceField,
    Material::WoodPlanks,
    Material::Mud,
    Material::Ground,
    Material::Basalt,
    Material::Asphalt,
    Material::LeafyGrass,
    Material::Salt,
    Material::Limestone,
    Material::Pavement,
    Material::Sandstone,
    Material::Glacier,
    Material::CrackedLava,
];

/// The material named `name` (the API's name), if playlibre has it.
pub fn material_from_api_name(name: &str) -> Option<Material> {
    ALL_MATERIALS.iter().copied().find(|m| material_api_name(*m) == name)
}

/// How a part's surface is drawn, if a surface appearance or material
/// variant gives it pictures.
pub fn surface_of(tree: &InstanceTree, part: InstanceId, variants: &Variants) -> Option<SurfaceLook> {
    if let Some(sa) = surface_appearance(tree, part) {
        return Some(look_of(tree, sa, false)).filter(SurfaceLook::has_pictures);
    }
    if variants.is_empty() {
        return None;
    }
    let material = match tree.get_enum(part, Property::Material) {
        Some(EnumValue::Material(m)) => m,
        _ => Material::Plastic,
    };
    let own = match tree.get_extra(part, PART_VARIANT) {
        Ok(Some(PropertyValue::String(s))) => s,
        _ => String::new(),
    };
    let id = variants.for_part(material, own.trim())?;
    Some(look_of(tree, id, true)).filter(SurfaceLook::has_pictures)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kept(tree: &mut InstanceTree, class: &str, name: &str, parent: InstanceId) -> InstanceId {
        let id = tree.create(ClassKind::Other, name).unwrap();
        tree.set(id, Property::OtherClass, PropertyValue::String(class.into())).unwrap();
        tree.set_parent(id, Some(parent)).unwrap();
        id
    }

    fn text(s: &str) -> Option<PropertyValue> {
        Some(PropertyValue::String(s.into()))
    }

    #[test]
    fn a_model_part_draws_with_its_surface_appearance() {
        let mut tree = InstanceTree::new();
        let part = tree.create(ClassKind::Part, "Statue").unwrap();
        tree.set_parent(part, Some(tree.workspace())).unwrap();
        let sa = kept(&mut tree, SURFACE_APPEARANCE, "SurfaceAppearance", part);
        tree.set_extra(sa, "ColorMap", text("rbxassetid://5")).unwrap();
        tree.set_extra(sa, "NormalMapContent", text("rbxassetid://6")).unwrap();
        tree.set_extra(sa, "AlphaMode", Some(PropertyValue::Number(2.0))).unwrap();
        // A plain block ignores it.
        assert_eq!(surface_of(&tree, part, &Variants::gather(&tree)), None);
        tree.set(part, Property::MeshId, PropertyValue::String("rbxassetid://4".into())).unwrap();
        let look = surface_of(&tree, part, &Variants::gather(&tree)).unwrap();
        assert_eq!(look.color_map, "rbxassetid://5");
        assert_eq!(look.normal_map, "rbxassetid://6");
        assert_eq!(look.alpha, SurfaceAlpha::TintMask);
        assert_eq!(look.studs_per_tile, None);
        assert!(!look.from_variant);
    }

    #[test]
    fn parts_find_their_variant_by_name_and_material_or_by_override() {
        let mut tree = InstanceTree::new();
        let service = tree.service(ClassKind::MaterialService).unwrap();
        let folder = tree.create(ClassKind::Folder, "Looks").unwrap();
        tree.set_parent(folder, Some(service)).unwrap();
        let tiles = kept(&mut tree, MATERIAL_VARIANT, "Tiles", folder);
        tree.set_extra(tiles, "ColorMap", text("tiles.png")).unwrap();
        tree.set_extra(tiles, "StudsPerTile", Some(PropertyValue::Number(4.0))).unwrap();
        // Same name, other material.
        let wood = kept(&mut tree, MATERIAL_VARIANT, "Tiles", service);
        tree.set_extra(wood, "BaseMaterial", Some(PropertyValue::Number(512.0))).unwrap();
        tree.set_extra(wood, "ColorMap", text("wood.png")).unwrap();

        let part = tree.create(ClassKind::Part, "Floor").unwrap();
        tree.set_parent(part, Some(tree.workspace())).unwrap();
        let variants = Variants::gather(&tree);
        assert_eq!(surface_of(&tree, part, &variants), None);
        tree.set_extra(part, PART_VARIANT, text("Tiles")).unwrap();
        let look = surface_of(&tree, part, &variants).unwrap();
        assert_eq!((look.color_map.as_str(), look.studs_per_tile), ("tiles.png", Some(4.0)));
        assert!(look.from_variant);
        tree.set(part, Property::Material, PropertyValue::Enum(EnumValue::Material(Material::Wood))).unwrap();
        assert_eq!(surface_of(&tree, part, &variants).unwrap().color_map, "wood.png");
        // Naming one that doesn't exist: the plain material.
        tree.set_extra(part, PART_VARIANT, text("Nope")).unwrap();
        assert_eq!(surface_of(&tree, part, &variants), None);

        // Every wood part uses the override when it names none.
        tree.set_extra(part, PART_VARIANT, None).unwrap();
        tree.set_extra(service, "WoodName", text("Tiles")).unwrap();
        let variants = Variants::gather(&tree);
        assert_eq!(surface_of(&tree, part, &variants).unwrap().source, wood);
    }

    #[test]
    fn material_numbers_and_names_cover_every_material() {
        for m in ALL_MATERIALS {
            assert_eq!(material_from_api_name(material_api_name(*m)), Some(*m));
            assert!(material_number(*m) >= 256);
        }
    }
}
