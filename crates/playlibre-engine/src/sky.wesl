import bevy_pbr::render::forward_io::VertexOutput;
import bevy_pbr::render::mesh_view_bindings::view;
@if(TONEMAP_IN_SHADER) import bevy_core_pipeline::tonemapping::{tone_mapping, screen_space_dither};

struct SkyLook {
    zenith: vec4<f32>,
    horizon: vec4<f32>,
    glow: vec4<f32>,
    sun: vec4<f32>,
    light: vec4<f32>,
    light_colour: vec4<f32>,
}

@group(3) @binding(0) var<uniform> look: SkyLook;

fn sky(dir: vec3<f32>) -> vec3<f32> {
    var g = 0.0;
    if look.sun.w > 0.0 {
        let flat_dir = dir.xz / max(length(dir.xz), 0.0001);
        let flat_sun = look.sun.xz / max(length(look.sun.xz), 0.0001);
        let towards = (dot(flat_dir, flat_sun) + 1.0) * 0.5;
        g = look.sun.w * towards * towards * towards;
    }
    let horizon = mix(look.horizon.rgb, look.glow.rgb, g * 0.8);
    var c: vec3<f32>;
    if dir.y >= 0.0 {
        let t = 1.0 - pow(1.0 - dir.y, 5.0 + g * 6.0);
        c = mix(horizon, look.zenith.rgb, t);
    } else {
        c = mix(horizon, horizon * 0.55, min(-dir.y * 3.0, 1.0));
    }
    let s = max(dot(dir, look.light.xyz), 0.0);
    c += look.light_colour.rgb * pow(s, look.light.w);
    return c;
}

@fragment
fn fragment(in: VertexOutput) -> @location(0) vec4<f32> {
    let dir = normalize(in.world_position.xyz - view.world_position);
    var colour = sky(dir);
@if(TONEMAP_IN_SHADER) {
    colour = tone_mapping(vec4<f32>(colour, 1.0), view.color_grading).rgb;
@if(DEBAND_DITHER)
    colour = max(colour + 2.2 * screen_space_dither(in.position.xy) * sqrt(colour), vec3<f32>(0.0));
}
    return vec4<f32>(colour, 1.0);
}
