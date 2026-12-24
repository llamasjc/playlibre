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
    air: vec4<f32>,
    decay: vec4<f32>,
}

@group(3) @binding(0) var<uniform> look: SkyLook;

fn to_srgb(c: vec3<f32>) -> vec3<f32> {
    return select(1.055 * pow(c, vec3(1.0 / 2.4)) - 0.055, c * 12.92, c <= vec3(0.0031308));
}

fn to_linear(c: vec3<f32>) -> vec3<f32> {
    return select(pow((c + 0.055) / 1.055, vec3(2.4)), c / 12.92, c <= vec3(0.04045));
}

fn sky(dir: vec3<f32>) -> vec3<f32> {
    let flat_dir = dir.xz / max(length(dir.xz), 0.0001);
    let flat_sun = look.sun.xz / max(length(look.sun.xz), 0.0001);
    let towards = dot(flat_dir, flat_sun);
    let g = look.sun.w * pow((towards + 1.0) * 0.5, 3.0);
    var horizon = mix(look.horizon.rgb, look.glow.rgb, g * 0.8);
    if look.air.w > 0.0 {
        let air = mix(look.air.rgb, look.decay.rgb, 0.5 - 0.5 * dot(dir, look.sun.xyz));
        horizon = to_linear(mix(to_srgb(horizon), air, look.air.w));
    }
    var c: vec3<f32>;
    if dir.y >= 0.0 {
        let t = 1.0 - pow(1.0 - dir.y, (5.0 + g * 6.0) / look.decay.w);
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
@if(DEBAND_DITHER) {
    colour = pow(max(colour, vec3<f32>(0.0)), vec3<f32>(1.0 / 2.2));
    colour += screen_space_dither(in.position.xy);
    colour = pow(max(colour, vec3<f32>(0.0)), vec3<f32>(2.2));
}
}
    return vec4<f32>(colour, 1.0);
}
