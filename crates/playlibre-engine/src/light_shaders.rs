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

const RANGE: (&str, &str) = (
    "    let L = normalize(light_to_frag);\n    let distance_square = dot(light_to_frag, light_to_frag);\n    let distance = sqrt(distance_square);\n    let rangeAttenuation",
    "    let distance_square = dot(light_to_frag, light_to_frag);\n    if (distance_square * (*light).color_inverse_square_range.w >= 1.0) {\n        return vec3<f32>(0.0);\n    }\n    let L = normalize(light_to_frag);\n    let distance = sqrt(distance_square);\n    let rangeAttenuation",
);

const CONE: [(&str, &str); 2] = [
    (
        "    // reuse the point light calculations\n    let point_light = point_light(light_id, input, enable_diffuse, false);\n",
        "",
    ),
    (
        "    let spot_attenuation = attenuation * attenuation;\n",
        "    let spot_attenuation = attenuation * attenuation;\n    if (spot_attenuation <= 0.0) {\n        return vec3<f32>(0.0);\n    }\n    let point_light = point_light(light_id, input, enable_diffuse, false);\n",
    ),
];

/// Changes to one of Bevy's shader files, found by a line of it. Its changes
/// lean on each other, so they are made together or not at all.
struct Patch {
    mark: &'static str,
    changes: &'static [(&'static str, &'static str)],
}

const PATCHES: [Patch; 3] = [
    Patch { mark: MARK, changes: &[(END, FADED)] },
    Patch { mark: SUN_LIGHT, changes: &[(SUN, SUN_FACING), (SUN_LIGHT, SUN_LIGHT_FACING)] },
    Patch { mark: "fn getDistanceAttenuation(", changes: &[RANGE, CONE[0], CONE[1]] },
];

impl Patch {
    /// The shader with the changes, or nothing when a place to change is
    /// missing. Git on Windows gives files other line ends, which count as
    /// the same here.
    fn apply(&self, text: &str) -> Option<String> {
        let mut text = text.replace("\r\n", "\n");
        for (from, to) in self.changes {
            if !text.contains(from) {
                return None;
            }
            text = text.replace(from, to);
        }
        Some(text)
    }
}

pub(crate) struct LightShadersPlugin;

impl Plugin for LightShadersPlugin {
    fn build(&self, app: &mut App) {
        if app.world().get_resource::<Assets<Shader>>().is_none() {
            return;
        }
        app.add_systems(Update, patch);
    }
}

fn patch(mut shaders: ResMut<Assets<Shader>>, mut done: Local<[bool; PATCHES.len()]>) {
    if done.iter().all(|d| *d) {
        return;
    }
    for (patch, done) in PATCHES.iter().zip(done.iter_mut()).filter(|(_, done)| !**done) {
        let found: Vec<AssetId<Shader>> = shaders
            .iter()
            .filter(|(_, s)| matches!(&s.source, Source::Wesl(t) | Source::Wgsl(t) if t.contains(patch.mark)))
            .map(|(id, _)| id)
            .collect();
        for id in found {
            *done = true;
            let Some(mut shader) = shaders.get_mut(id) else { continue };
            let (Source::Wesl(text) | Source::Wgsl(text)) = &mut shader.source else { continue };
            match patch.apply(text) {
                Some(new) => *text = new.into(),
                None => warn!("a shader is not as expected and is left as it was"),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHADERS: [&str; 3] = [
        include_str!("../../../vendor/bevy_pbr/src/render/shadows.wesl"),
        include_str!("../../../vendor/bevy_pbr/src/render/pbr_functions.wesl"),
        include_str!("../../../vendor/bevy_pbr/src/render/pbr_lighting.wesl"),
    ];

    #[test]
    fn shaders_are_changed_whatever_their_line_ends() {
        for (patch, shader) in PATCHES.iter().zip(SHADERS) {
            let unix = shader.replace("\r\n", "\n");
            assert!(unix.contains(patch.mark));
            let changed = patch.apply(&unix).unwrap();
            for (_, to) in patch.changes {
                assert!(changed.contains(to));
            }
            assert_eq!(patch.apply(&unix.replace('\n', "\r\n")), Some(changed));
        }
    }

    #[test]
    fn half_a_change_is_never_made() {
        assert_eq!(PATCHES[1].apply(SUN_LIGHT), None);
    }
}
