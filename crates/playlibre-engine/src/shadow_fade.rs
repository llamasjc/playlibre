use bevy::prelude::*;
use bevy::shader::{Shader, Source};

const MARK: &str = "fn fetch_directional_shadow(";
const END: &str = "        }\n    }\n    return shadow;\n}";
const FADED: &str = "        }\n    }\n    let last = (*light).cascades[(*light).num_cascades - 1u].far_bound;\n    return mix(shadow, 1.0, smoothstep(0.4 * last, last, -view_z));\n}";

const SUN: &str = "        var shadow: f32 = 1.0;
        if ((in.flags & MESH_FLAGS_SHADOW_RECEIVER_BIT) != 0u
                && (view_bindings::lights.directional_lights[i].flags";
const SUN_FACING: &str = "        @if(STANDARD_MATERIAL_CLEARCOAT || NO_ARRAY_TEXTURES_SUPPORT)
        let facing = true;
        @else
        let facing = dot(lighting_input.layers[LAYER_BASE].N, (*light).direction_to_light) > 0.0;
        var shadow: f32 = 1.0;
        if (facing && (in.flags & MESH_FLAGS_SHADOW_RECEIVER_BIT) != 0u
                && (view_bindings::lights.directional_lights[i].flags";
const SUN_LIGHT: &str =
    "        var light_contrib = lighting::directional_light(i, &lighting_input, enable_diffuse);";
const SUN_LIGHT_FACING: &str = "        var light_contrib = vec3(0.0);
        if (facing) {
            light_contrib = lighting::directional_light(i, &lighting_input, enable_diffuse);
        }";

const PATCHES: [(&str, &str, &str); 3] =
    [(MARK, END, FADED), (SUN, SUN, SUN_FACING), (SUN_LIGHT, SUN_LIGHT, SUN_LIGHT_FACING)];

pub(crate) struct ShadowFadePlugin;

impl Plugin for ShadowFadePlugin {
    fn build(&self, app: &mut App) {
        if app.world().get_resource::<Assets<Shader>>().is_none() {
            return;
        }
        app.add_systems(Update, fade);
    }
}

fn fade(mut shaders: ResMut<Assets<Shader>>, mut done: Local<[bool; PATCHES.len()]>) {
    if done.iter().all(|d| *d) {
        return;
    }
    for (n, (mark, from, to)) in PATCHES.into_iter().enumerate() {
        if done[n] {
            continue;
        }
        let found: Vec<AssetId<Shader>> = shaders
            .iter()
            .filter(|(_, s)| matches!(&s.source, Source::Wesl(t) | Source::Wgsl(t) if t.contains(mark)))
            .map(|(id, _)| id)
            .collect();
        for id in found {
            done[n] = true;
            let Some(mut shader) = shaders.get_mut(id) else { continue };
            let (Source::Wesl(text) | Source::Wgsl(text)) = &mut shader.source else { continue };
            if text.contains(from) {
                *text = text.replace(from, to).into();
            }
        }
    }
}
