//! Parts that differ only in colour share a material and draw together. So do
//! see-through ones that differ in how much: one that fades would need another
//! material in every step.

use bevy::mesh::MeshTag;
use bevy::prelude::*;
use playlibre_instance::Material;

use crate::part_changes::{self, PartChanges};
use crate::view::{MaterialTextures, PartAppearance, SharedMaterials, alpha_of, material_for};

const TINTED: u32 = 1 << 24;
const DRESSED: u32 = 3 << 24;
const FADED: u32 = 4 << 24;

/// How see-through all parts are for the material they share. Its alpha is 1,
/// theirs is in their tags.
const SOME: f32 = 0.5;

fn faded(look: &PartAppearance) -> bool {
    look.transparency > 0.0
}

pub(crate) fn tinted(look: &PartAppearance) -> bool {
    look.transparency <= 0.0
        && look.reflectance <= 0.0
        && !matches!(
            look.material,
            Material::Neon | Material::ForceField | Material::CrackedLava | Material::Glass
        )
}

pub(crate) fn plain(look: &PartAppearance) -> PartAppearance {
    if tinted(look) {
        PartAppearance { color: Color::WHITE, ..*look }
    } else if faded(look) {
        PartAppearance { transparency: SOME, ..*look }
    } else {
        *look
    }
}

/// The material for what [`plain`] gave.
pub(crate) fn material(look: &PartAppearance, textures: &MaterialTextures) -> StandardMaterial {
    let mut material = material_for(look, textures);
    if faded(look) {
        material.base_color.set_alpha(1.0);
    }
    material
}

pub(crate) fn tag(look: &PartAppearance) -> MeshTag {
    if faded(look) {
        return MeshTag::new(FADED | (alpha_of(look) * 65535.0).round() as u32);
    }
    let [r, g, b, _] = look.color.to_srgba().to_u8_array();
    MeshTag::new(TINTED | u32::from(r) | u32::from(g) << 8 | u32::from(b) << 16)
}

pub(crate) fn dressed_tag(look: &PartAppearance) -> MeshTag {
    MeshTag::new(tag(look).value & 0xff_ffff | DRESSED)
}

type TintedPart =
    (&'static PartAppearance, &'static MeshMaterial3d<StandardMaterial>, Option<&'static MeshTag>);

pub(crate) fn tint_parts(
    mut commands: Commands,
    shared: Res<SharedMaterials>,
    changes: Res<PartChanges>,
    parts: Query<TintedPart, crate::clusters::Parts>,
) {
    let _timed = crate::view::TimedSync::dressing();
    for entity in changes.of(part_changes::LOOK | part_changes::MATERIAL) {
        let Ok((look, material, now)) = parts.get(entity) else { continue };
        let wanted =
            ((tinted(look) || faded(look)) && shared.holds(&plain(look), &material.0)).then(|| tag(look));
        match (now, wanted) {
            (Some(now), Some(wanted)) if now.value == wanted.value => {}
            (_, Some(wanted)) => {
                commands.entity(entity).insert(wanted);
            }
            (Some(_), None) => {
                commands.entity(entity).remove::<MeshTag>();
            }
            (None, None) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A part that fades keeps its material, and the tag has the alpha that a
    /// material of its own would have.
    #[test]
    fn fading_keeps_the_material() {
        let textures = crate::view::material_textures(&mut Assets::default());
        for kind in [Material::Plastic, Material::Neon, Material::Glass, Material::ForceField, Material::Wood]
        {
            let look = |transparency| PartAppearance {
                color: Color::srgb(0.3, 0.9, 1.0),
                transparency,
                material: kind,
                texture_repeat: 1.0,
                reflectance: 0.0,
                shadow: true,
            };
            let first = material(&plain(&look(0.1)), &textures);
            for transparency in [0.25, 0.5, 0.999] {
                let look = look(transparency);
                let own = material_for(&look, &textures);
                let shared = material(&plain(&look), &textures);
                assert_eq!(shared.base_color, first.base_color);
                assert_eq!(shared.base_color, own.base_color.with_alpha(1.0));
                assert_eq!(shared.alpha_mode, own.alpha_mode);
                assert_eq!(shared.emissive, own.emissive);
                let tag = tag(&look).value;
                assert_eq!(tag >> 24, FADED >> 24);
                let alpha = (tag & 0xffff) as f32 / 65535.0;
                assert!((alpha - own.base_color.alpha()).abs() < 1e-4, "{kind:?} {alpha}");
            }
        }
    }
}
