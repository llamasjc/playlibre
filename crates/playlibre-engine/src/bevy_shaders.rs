//! Bevy's own shaders swapped for ones that do the same with less work for each pixel.

use bevy::prelude::*;
use bevy::render::renderer::{RenderAdapterInfo, RenderDevice};
use bevy::render::settings::WgpuFeatures;
use bevy::shader::{Shader, Source};

const SURFACE: &str = include_str!("surface.wesl");
const SURFACE_PATH: &str = "bevy_pbr/render/pbr.wesl";
const SURFACE_MARK: &str = "let out = deferred_output(in, pbr_input);";
const SURFACE_ONLY: &str = "const RELIEF: bool = ";

const PHONE: bool = cfg!(any(target_os = "android", target_os = "ios"));
pub(crate) const LEAN: bool = PHONE || cfg!(target_arch = "wasm32");

const FULL: &str = "alias half = f32;\nalias half3 = vec3<f32>;\n";
const HALF: &str = "enable f16;\nalias half = f16;\nalias half3 = vec3<f16>;\n";

const PHONE_SURFACE: [(&str, &str); 5] = [
    (
        "let burley = (1.0 + f90 * pow5(1.0 - NdotL)) * (1.0 + f90 * pow5(1.0 - on.NdotV));",
        "let burley = 1.0;",
    ),
    (
        "let smith = NdotL * sqrt((on.NdotV - a2 * on.NdotV) * on.NdotV + a2)\n        \
         + on.NdotV * sqrt((NdotL - a2 * NdotL) * NdotL + a2);",
        "let smith = max(mix(2.0 * NdotL * on.NdotV, NdotL + on.NdotV, on.roughness), 1e-4);",
    ),
    (
        "return shine(L, strength, on) * colour.rgb;",
        "return on.diffuse * (saturate(dot(on.N, L)) * strength / PI) * colour.rgb;",
    ),
    ("const RELIEF: bool = true;", "const RELIEF: bool = false;"),
    ("for (var i = 0u; i < 4u; i++) {", "for (var i = 0u; i < select(4u, 2u, fine < 0.25); i++) {"),
];

fn surface(phone: bool) -> String {
    let text = SURFACE.to_string();
    if !phone {
        return text;
    }
    PHONE_SURFACE.iter().fold(text, |text, (from, to)| text.replace(from, to))
}

/// A shader known by a piece of its text, and what is replaced in it.
struct Patch {
    mark: &'static str,
    swaps: &'static [(&'static str, &'static str)],
}

const PATCHES: [Patch; 3] = [
    Patch {
        mark: "fn F_Schlick_vec(",
        swaps: &[(
            "* pow(1.0 - VdotH, 5.0);",
            "* ((1.0 - VdotH) * (1.0 - VdotH) * (1.0 - VdotH) * (1.0 - VdotH) * (1.0 - VdotH));",
        )],
    },
    Patch {
        mark: "hdr_color = textureSample(hdr_texture, hdr_sampler, in.uv);",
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

const LEAN_BLOOM: (&str, &str) = (
    "    return vec4<f32>(sample_input_13_tap(uv), 1.0);\n",
    "    let h = uniforms.scale / vec2<f32>(textureDimensions(input_texture));\n    \
     var sum = textureSample(input_texture, s, uv).rgb * 4.0;\n    \
     sum += textureSample(input_texture, s, uv + h).rgb;\n    \
     sum += textureSample(input_texture, s, uv - h).rgb;\n    \
     sum += textureSample(input_texture, s, uv + vec2<f32>(h.x, -h.y)).rgb;\n    \
     sum += textureSample(input_texture, s, uv + vec2<f32>(-h.x, h.y)).rgb;\n    \
     return vec4<f32>(sum * 0.125, 1.0);\n",
);

fn patched(text: &str, patch: &Patch) -> String {
    let text = text.replace("\r\n", "\n");
    let text = patch.swaps.iter().fold(text, |text, (from, to)| text.replace(from, to));
    if LEAN && patch.mark == PATCHES[2].mark { text.replace(LEAN_BLOOM.0, LEAN_BLOOM.1) } else { text }
}

pub(crate) fn build(app: &mut App) {
    if app.world().get_resource::<Assets<Shader>>().is_none() {
        return;
    }
    if let Some(embedded) = app.world().get_resource::<bevy::asset::io::embedded::EmbeddedAssetRegistry>() {
        embedded.insert_asset(
            std::path::PathBuf::new(),
            std::path::Path::new(SURFACE_PATH),
            surface(LEAN).into_bytes(),
        );
    }
    app.add_systems(Update, swap);
}

fn half(device: Option<&RenderDevice>) -> bool {
    PHONE && device.is_some_and(|d| d.features().contains(WgpuFeatures::SHADER_F16))
}

fn halved(text: &str) -> Option<String> {
    let text = text.replace("\r\n", "\n");
    text.contains(FULL).then(|| text.replacen(FULL, HALF, 1))
}

fn slow(card: Option<&RenderAdapterInfo>) -> bool {
    !LEAN
        && card.is_some_and(|c| {
            crate::view::slow_card(&c.name, format!("{:?}", c.device_type) == "IntegratedGpu")
        })
}

fn swap(
    mut added: MessageReader<AssetEvent<Shader>>,
    mut shaders: ResMut<Assets<Shader>>,
    device: Option<Res<RenderDevice>>,
    card: Option<Res<RenderAdapterInfo>>,
    mut ready: Local<bool>,
    mut surface_id: Local<Option<AssetId<Shader>>>,
    mut slowed: Local<bool>,
) {
    if !*slowed
        && slow(card.as_deref())
        && let Some(id) = *surface_id
        && let Some(path) = shaders.get(id).map(|s| s.path.clone())
    {
        *slowed = true;
        let _ = shaders.insert(id, Shader::from_wesl(surface(true), path));
    }
    let half = half(device.as_deref());
    let ids: Vec<AssetId<Shader>> = if half && !*ready {
        *ready = true;
        added.clear();
        shaders.ids().collect()
    } else {
        added
            .read()
            .filter_map(|e| match e {
                AssetEvent::Added { id } | AssetEvent::Modified { id } => Some(*id),
                _ => None,
            })
            .collect()
    };
    for id in ids {
        let Some(shader) = shaders.get(id) else { continue };
        let (Source::Wesl(text) | Source::Wgsl(text)) = &shader.source else { continue };
        if text.contains(SURFACE_ONLY) {
            *surface_id = Some(id);
        }
        let new = if half && let Some(changed) = halved(text) {
            let mut new = shader.clone();
            new.source = Source::Wesl(changed.into());
            new
        } else if text.contains(SURFACE_MARK) {
            *surface_id = Some(id);
            Shader::from_wesl(surface(LEAN || *slowed), shader.path.clone())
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
        let _ = shaders.insert(id, new);
    }
}

#[cfg(test)]
mod tests {
    use bevy::prelude::*;
    use bevy::shader::{Shader, Source};
    use bevy::window::ExitCondition;
    use playlibre_instance::InstanceTree;

    use crate::view::{EnginePlugin, EngineState, RenderPlugin};

    #[test]
    fn phones_swap_every_piece_once() {
        for (from, to) in super::PHONE_SURFACE {
            assert_eq!(super::SURFACE.matches(from).count(), 1, "{from}");
            assert!(super::surface(true).contains(to));
        }
    }

    #[test]
    fn lean_bloom_swaps_the_downsample() {
        let text = include_str!("../../../vendor/bevy_post_process/src/bloom/bloom.wesl");
        assert_eq!(text.matches(super::LEAN_BLOOM.0).count(), 1);
    }

    #[test]
    fn half_shaders_say_so_first() {
        for text in [
            include_str!("finish.wesl"),
            include_str!("sky.wesl"),
            include_str!("../../playlibre/src/temporal.wesl"),
        ] {
            let half = super::halved(text).unwrap();
            assert_eq!(half.matches("enable f16;").count(), 1);
            assert!(!half.contains("= f32;"));
        }
        assert!(super::halved(super::SURFACE).is_none());
    }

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
        assert!(texts.iter().any(|t| t.contains("in.surface_ids.x;")));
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
