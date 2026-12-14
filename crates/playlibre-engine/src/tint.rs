//! In a browser, parts that differ only in colour share a material and draw together.

use bevy::mesh::MeshTag;
use bevy::prelude::*;
use playlibre_instance::Material;

use crate::view::{PartAppearance, PartLink, SharedMaterials};

const ON: bool = cfg!(target_arch = "wasm32");
const TINTED: u32 = 1 << 24;

pub(crate) fn build(app: &mut App) {
    if !ON {
        return;
    }
    app.world().resource::<bevy::asset::io::embedded::EmbeddedAssetRegistry>().insert_asset(
        std::path::PathBuf::new(),
        std::path::Path::new("bevy_pbr/render/pbr.wesl"),
        include_bytes!("tint.wesl").as_slice(),
    );
}

pub(crate) fn tinted(look: &PartAppearance) -> bool {
    ON && look.transparency <= 0.0
        && look.reflectance <= 0.0
        && !matches!(
            look.material,
            Material::Neon | Material::ForceField | Material::CrackedLava | Material::Glass
        )
}

pub(crate) fn plain(look: &PartAppearance) -> PartAppearance {
    if tinted(look) { PartAppearance { color: Color::WHITE, ..*look } } else { *look }
}

fn tag(look: &PartAppearance) -> MeshTag {
    let [r, g, b, _] = look.color.to_srgba().to_u8_array();
    MeshTag::new(TINTED | u32::from(r) | u32::from(g) << 8 | u32::from(b) << 16)
}

#[allow(clippy::type_complexity)]
pub(crate) fn tint_parts(
    mut commands: Commands,
    shared: Res<SharedMaterials>,
    parts: Query<
        (Entity, &PartAppearance, &MeshMaterial3d<StandardMaterial>, Option<&MeshTag>),
        (With<PartLink>, Or<(Changed<PartAppearance>, Changed<MeshMaterial3d<StandardMaterial>>)>),
    >,
) {
    if !ON {
        return;
    }
    for (entity, look, material, now) in &parts {
        let wanted = (tinted(look) && shared.holds(&plain(look), &material.0)).then(|| tag(look));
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
