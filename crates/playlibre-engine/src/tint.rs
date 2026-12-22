//! Parts that differ only in colour share a material and draw together.

use bevy::mesh::MeshTag;
use bevy::prelude::*;
use playlibre_instance::Material;

use crate::part_changes::{self, PartChanges};
use crate::view::{PartAppearance, PartLink, SharedMaterials};

const TINTED: u32 = 1 << 24;
const PATH: &str = "bevy_pbr/render/pbr.wesl";
const SHADER: &str = include_str!("tint.wesl");

pub(crate) fn build(app: &mut App) {
    app.world().resource::<bevy::asset::io::embedded::EmbeddedAssetRegistry>().insert_asset(
        std::path::PathBuf::new(),
        std::path::Path::new(PATH),
        SHADER.as_bytes(),
    );
    app.add_systems(PreUpdate, keep_shader);
}

fn keep_shader(mut events: MessageReader<AssetEvent<Shader>>, mut shaders: ResMut<Assets<Shader>>) {
    for event in events.read() {
        let (AssetEvent::Added { id } | AssetEvent::Modified { id }) = *event else { continue };
        let Some(shader) = shaders.get(id) else { continue };
        if !shader.path.ends_with(PATH)
            || matches!(&shader.source, bevy::shader::Source::Wesl(s) if s == SHADER)
        {
            continue;
        }
        let path = shader.path.clone();
        let _ = shaders.insert(id, Shader::from_wesl(SHADER, path));
    }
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
    if tinted(look) { PartAppearance { color: Color::WHITE, ..*look } } else { *look }
}

fn tag(look: &PartAppearance) -> MeshTag {
    let [r, g, b, _] = look.color.to_srgba().to_u8_array();
    MeshTag::new(TINTED | u32::from(r) | u32::from(g) << 8 | u32::from(b) << 16)
}

type TintedPart =
    (&'static PartAppearance, &'static MeshMaterial3d<StandardMaterial>, Option<&'static MeshTag>);

pub(crate) fn tint_parts(
    mut commands: Commands,
    shared: Res<SharedMaterials>,
    changes: Res<PartChanges>,
    parts: Query<TintedPart, With<PartLink>>,
) {
    let _timed = crate::view::TimedSync::dressing();
    for entity in changes.of(part_changes::LOOK | part_changes::MATERIAL) {
        let Ok((look, material, now)) = parts.get(entity) else { continue };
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
