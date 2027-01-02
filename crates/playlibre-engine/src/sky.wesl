import bevy_pbr::render::forward_io::VertexOutput;
import bevy_pbr::render::mesh_view_bindings::view;
@if(TONEMAP_IN_SHADER) import bevy_core_pipeline::tonemapping::{tone_mapping, screen_space_dither};

alias half = f32;
alias half3 = vec3<f32>;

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

fn to_srgb(c: half3) -> half3 {
@if(LEAN) {
    return sqrt(max(c, half3(0.0)));
} @else {
    return select(1.055 * pow(c, half3(1.0 / 2.4)) - 0.055, c * 12.92, c <= half3(0.0031308));
}
}

fn to_linear(c: half3) -> half3 {
@if(LEAN) {
    return c * c;
} @else {
    return select(pow((c + 0.055) / 1.055, half3(2.4)), c / 12.92, c <= half3(0.04045));
}
}

fn sky(dir: vec3<f32>) -> vec3<f32> {
    var g = 0.0;
    if look.sun.w > 0.0 {
        let flat_dir = dir.xz / max(length(dir.xz), 0.0001);
        let flat_sun = look.sun.xz / max(length(look.sun.xz), 0.0001);
        let towards = (dot(flat_dir, flat_sun) + 1.0) * 0.5;
        g = look.sun.w * towards * towards * towards;
    }
    var horizon = mix(half3(look.horizon.rgb), half3(look.glow.rgb), half(g * 0.8));
    if look.air.w > 0.0 {
        let air = mix(half3(look.air.rgb), half3(look.decay.rgb), half(0.5 - 0.5 * dot(dir, look.sun.xyz)));
        horizon = to_linear(mix(to_srgb(horizon), air, half(look.air.w)));
    }
    var c: half3;
    if dir.y >= 0.0 {
        let t = 1.0 - pow(1.0 - dir.y, (5.0 + g * 6.0) / look.decay.w);
        c = mix(horizon, half3(look.zenith.rgb), half(t));
    } else {
        c = mix(horizon, horizon * 0.55, half(min(-dir.y * 3.0, 1.0)));
    }
    let s = max(dot(dir, look.light.xyz), 0.0);
    return vec3<f32>(c) + look.light_colour.rgb * pow(s, look.light.w);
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
