import bevy_pbr::render::forward_io::VertexOutput;
import bevy_pbr::render::mesh_view_bindings::view;
@if(TONEMAP_IN_SHADER) import bevy_core_pipeline::tonemapping::{tone_mapping, screen_space_dither};

struct CloudLook {
    light: vec4<f32>,
    light_colour: vec4<f32>,
    horizon: vec4<f32>,
    zenith: vec4<f32>,
    shape: vec4<f32>,
    tint: vec4<f32>,
    layer: vec4<f32>,
}

@group(3) @binding(0) var<uniform> look: CloudLook;
@group(3) @binding(1) var noise: texture_3d<f32>;
@group(3) @binding(2) var noise_sampler: sampler;

const FAR: f32 = 40000.0;
const BASE_SCALE: f32 = 9000.0;
const DETAIL_SCALE: f32 = 1700.0;

fn wind() -> vec3<f32> {
    return vec3<f32>(9.0, 0.0, 4.0) * look.shape.z;
}

fn sky_light(h: f32) -> vec3<f32> {
    return mix(look.horizon.rgb, look.zenith.rgb, 0.4 + 0.4 * h);
}

fn fade(t: f32, colour: vec3<f32>) -> vec3<f32> {
    return mix(colour, look.horizon.rgb, 1.0 - exp(-t / 22000.0));
}

fn soft(p: vec3<f32>) -> f32 {
    let q = p + wind();
    let n = textureSampleLevel(noise, noise_sampler, q / BASE_SCALE, 0.0).r;
    let e = textureSampleLevel(noise, noise_sampler, q / DETAIL_SCALE, 0.0).g;
    let lo = 1.0 - look.shape.x * 0.85 - 0.05;
    return smoothstep(lo, lo + 0.3, n - e * 0.06);
}

fn flat_layer(eye: vec3<f32>, dir: vec3<f32>) -> vec4<f32> {
    let mid = (look.layer.x + look.layer.y) * 0.5;
    let rise = mid - eye.y;
    if abs(dir.y) < 0.0001 || rise / dir.y <= 0.0 {
        return vec4<f32>(0.0);
    }
    let t = rise / dir.y;
    if t > FAR {
        return vec4<f32>(0.0);
    }
    let p = eye + dir * t;
    let d = soft(p) * look.shape.y;
    if d <= 0.0 {
        return vec4<f32>(0.0);
    }
    let sun = look.light.xyz;
    let toward = vec3<f32>(sun.x, 0.0, sun.z) * 900.0;
    let ahead = soft(p + toward) * look.shape.y;
    let shade = clamp(1.0 - (ahead - d) * 1.5, 0.35, 1.0);
    let sun_light = look.light_colour.rgb * look.light_colour.a;
    let s = (sun_light * shade * 0.75 * mix(1.0, 0.55, d) + sky_light(0.5) * 0.45) * look.tint.rgb;
    let alpha = clamp(1.0 - exp(-d * 6.0), 0.0, 1.0);
    let keep = 1.0 - smoothstep(FAR * 0.5, FAR, t);
    return vec4<f32>(fade(t, s), alpha * keep);
}

@fragment
fn fragment(in: VertexOutput) -> @location(0) vec4<f32> {
    let eye = view.world_position;
    let dir = normalize(in.world_position.xyz - eye);
    let c = flat_layer(eye, dir);
    var colour = c.rgb;
@if(TONEMAP_IN_SHADER) {
    colour = tone_mapping(vec4<f32>(colour, 1.0), view.color_grading).rgb;
@if(DEBAND_DITHER) {
    colour = pow(max(colour, vec3<f32>(0.0)), vec3<f32>(1.0 / 2.2));
    colour += screen_space_dither(in.position.xy);
    colour = pow(max(colour, vec3<f32>(0.0)), vec3<f32>(2.2));
}
}
    return vec4<f32>(colour * c.a, c.a);
}
