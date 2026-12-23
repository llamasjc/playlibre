//! Bevy's own shaders swapped for ones that do the same with less work for each pixel.

use bevy::prelude::*;
use bevy::shader::{Shader, Source};

const SURFACE: &str = include_str!("surface.wesl");
const SURFACE_PATH: &str = "bevy_pbr/render/pbr.wesl";
const SURFACE_MARK: &str = "let out = deferred_output(in, pbr_input);";

/// A shader known by a piece of its text, and what is replaced in it.
struct Patch {
    mark: &'static str,
    swaps: &'static [(&'static str, &'static str)],
}

const PATCHES: [Patch; 4] = [
    Patch {
        mark: "fn sectional_color_grading(",
        swaps: &[
            (
                "color = powsafe(color * gain + lift, 1.0 / gamma);",
                "color = color * gain + lift;\n    if abs(gamma - 1.0) > 0.001 {\n        color = powsafe(color, 1.0 / gamma);\n    }",
            ),
            (
                "color = color * powsafe(vec3(2.0), (*color_grading).exposure);",
                "color = color * exp2((*color_grading).exposure);",
            ),
            (
                "color = color * powsafe(vec3(2.0), color_grading.exposure);",
                "color = color * exp2(color_grading.exposure);",
            ),
        ],
    },
    Patch {
        mark: "fn F_Schlick_vec(",
        swaps: &[(
            "* pow(1.0 - VdotH, 5.0);",
            "* ((1.0 - VdotH) * (1.0 - VdotH) * (1.0 - VdotH) * (1.0 - VdotH) * (1.0 - VdotH));",
        )],
    },
    Patch {
        mark: "let hdr_color = textureSample(hdr_texture, hdr_sampler, in.uv);",
        swaps: &[
            ("    output_rgb = powsafe(output_rgb.rgb, 1.0 / 2.2);\n", ""),
            (
                "output_rgb = output_rgb + screen_space_dither(in.position.xy);",
                "output_rgb = max(output_rgb + 2.2 * screen_space_dither(in.position.xy) * sqrt(output_rgb), vec3(0.0));",
            ),
            ("    output_rgb = powsafe(output_rgb.rgb, 2.2);\n", ""),
        ],
    },
    Patch {
        mark: "fn sample_input_3x3_tent(",
        swaps: &[(
            "    return vec4<f32>(sample_input_3x3_tent(uv), 1.0);\n",
            "    let h = 0.5 * uniforms.scale / vec2<f32>(textureDimensions(input_texture));\n    \
             var sum = textureSample(input_texture, s, uv + h).rgb;\n    \
             sum += textureSample(input_texture, s, uv - h).rgb;\n    \
             sum += textureSample(input_texture, s, uv + vec2<f32>(h.x, -h.y)).rgb;\n    \
             sum += textureSample(input_texture, s, uv + vec2<f32>(-h.x, h.y)).rgb;\n    \
             return vec4<f32>(sum * 0.25, 1.0);\n",
        )],
    },
];

fn patched(text: &str, patch: &Patch) -> String {
    let text = text.replace("\r\n", "\n");
    patch.swaps.iter().fold(text, |text, (from, to)| text.replace(from, to))
}

pub(crate) fn build(app: &mut App) {
    if app.world().get_resource::<Assets<Shader>>().is_none() {
        return;
    }
    if let Some(embedded) = app.world().get_resource::<bevy::asset::io::embedded::EmbeddedAssetRegistry>() {
        embedded.insert_asset(
            std::path::PathBuf::new(),
            std::path::Path::new(SURFACE_PATH),
            SURFACE.as_bytes(),
        );
    }
    app.add_systems(Update, swap);
}

fn swap(mut added: MessageReader<AssetEvent<Shader>>, mut shaders: ResMut<Assets<Shader>>) {
    for event in added.read() {
        let (AssetEvent::Added { id } | AssetEvent::Modified { id }) = event else { continue };
        let Some(shader) = shaders.get(*id) else { continue };
        let (Source::Wesl(text) | Source::Wgsl(text)) = &shader.source else { continue };
        let new = if text.contains(SURFACE_MARK) {
            Shader::from_wesl(SURFACE, shader.path.clone())
        } else if let Some(patch) = PATCHES.iter().find(|p| text.contains(p.mark)) {
            let changed = patched(text, patch);
            if changed == **text {
                continue;
            }
            let mut new = shader.clone();
            new.source = Source::Wesl(changed.into());
            new
        } else {
            continue;
        };
        let _ = shaders.insert(*id, new);
    }
}

#[cfg(test)]
mod tests {
    use bevy::prelude::*;
    use bevy::shader::{Shader, Source};
    use bevy::window::ExitCondition;
    use playlibre_instance::InstanceTree;

    use crate::view::{EnginePlugin, EngineState, RenderPlugin};

    /// Bevy's shaders still hold the text that is replaced.
    #[test]
    #[ignore = "draws with the machine's graphics; run by hand"]
    fn every_swap_is_made() {
        let mut app = App::new();
        app.add_plugins(
            DefaultPlugins
                .build()
                .disable::<bevy::winit::WinitPlugin>()
                .disable::<bevy::audio::AudioPlugin>()
                .set(WindowPlugin {
                    primary_window: None,
                    exit_condition: ExitCondition::DontExit,
                    ..default()
                }),
        )
        .insert_non_send(EngineState::new(InstanceTree::new()))
        .add_plugins((EnginePlugin, RenderPlugin));
        app.finish();
        app.cleanup();
        for _ in 0..60 {
            app.update();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let shaders = app.world().resource::<Assets<Shader>>();
        let texts: Vec<&str> = shaders
            .iter()
            .filter_map(|(_, s)| match &s.source {
                Source::Wesl(text) | Source::Wgsl(text) => Some(text.as_ref()),
                _ => None,
            })
            .collect();
        assert!(texts.iter().any(|t| t.contains("fn drift(tag: u32)")));
        assert!(!texts.iter().any(|t| t.contains(super::SURFACE_MARK)));
        for patch in &super::PATCHES {
            let text = texts.iter().find(|t| t.contains(patch.mark)).expect(patch.mark);
            for (from, to) in patch.swaps {
                assert!(!text.contains(from), "{from}");
                assert!(text.contains(to), "{to}");
            }
        }
    }
}
