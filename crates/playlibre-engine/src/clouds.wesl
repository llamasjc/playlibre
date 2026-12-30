import bevy_pbr::render::forward_io::VertexOutput;
import bevy_pbr::render::mesh_view_bindings::{globals, view};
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
    return vec3<f32>(9.0, 0.0, 4.0) * (look.shape.z + globals.time);
}

fn sky_light(h: f32) -> vec3<f32> {
    return mix(look.horizon.rgb, look.zenith.rgb, 0.4 + 0.4 * h);
}

fn fade(t: f32, dir: vec3<f32>, colour: vec3<f32>) -> vec3<f32> {
    let haze = look.light_colour.rgb * look.layer.z * pow(max(dot(dir, look.light.xyz), 0.0), look.layer.w);
    return mix(colour, look.horizon.rgb + haze, 1.0 - exp(-t / 22000.0));
}

fn soft(p: vec3<f32>) -> f32 {
    let q = p + wind();
    let n = textureSampleLevel(noise, noise_sampler, q / BASE_SCALE, 0.0).r;
    let lo = 1.0 - look.shape.x * 0.85 - 0.05;
    if n <= lo {
        return 0.0;
    }
    let e = textureSampleLevel(noise, noise_sampler, q / DETAIL_SCALE, 0.0).g;
    return smoothstep(lo, lo + 0.3, n - e * 0.06);
}

fn density(p: vec3<f32>) -> f32 {
    return soft(p) * look.shape.y;
}

fn rough_density(p: vec3<f32>) -> f32 {
    let n = textureSampleLevel(noise, noise_sampler, (p + wind()) / BASE_SCALE, 0.0).r;
    let lo = 1.0 - look.shape.x * 0.85 - 0.05;
    return smoothstep(lo, lo + 0.3, n) * look.shape.y;
}

fn layer_at(eye: vec3<f32>, dir: vec3<f32>, height: f32) -> f32 {
    return (height - eye.y) / dir.y;
}

fn flat_layer(eye: vec3<f32>, dir: vec3<f32>) -> vec4<f32> {
    if abs(dir.y) < 0.0001 {
        return vec4<f32>(0.0);
    }
    let t0 = layer_at(eye, dir, look.layer.x);
    let t1 = layer_at(eye, dir, look.layer.y);
    let near = max(min(t0, t1), 0.0);
    let far = max(t0, t1);
    if far <= 0.0 || near > FAR {
        return vec4<f32>(0.0);
    }
    let t = mix(near, far, 0.35);
    let p = eye + dir * t;
    let d = density(p);
    if d <= 0.0 {
        return vec4<f32>(0.0);
    }
    let sun = look.light.xyz;
    let toward = normalize(vec3<f32>(sun.x, max(sun.y, 0.15), sun.z)) * 700.0;
@if(LEAN)
    let ahead = rough_density(p + toward);
@else
    let ahead = density(p + toward);
    let shade = clamp(exp(-ahead * 1.6) * 1.15, 0.3, 1.0);
    let powder = 1.0 - exp(-d * 4.0);
    let cosine = dot(dir, sun);
    let forward = pow(max(cosine, 0.0), 6.0) * (1.0 - d) * 1.4;
    let sun_light = look.light_colour.rgb * look.light_colour.a;
    let low = mix(look.horizon.rgb, look.zenith.rgb, 0.3) * 0.55;
    let high = sky_light(0.6);
    let ambient = mix(low, high, clamp(1.0 - d * 1.2, 0.0, 1.0));
    let s = (sun_light * (shade * mix(0.55, 1.0, powder) * 0.8 + forward) + ambient * 0.5) * look.tint.rgb;
    let alpha = clamp(1.0 - exp(-d * 6.0), 0.0, 1.0);
    let keep = 1.0 - smoothstep(FAR * 0.5, FAR, t);
    return vec4<f32>(fade(t, dir, s), alpha * keep);
}

@fragment
fn fragment(in: VertexOutput) -> @location(0) vec4<f32> {
    let eye = view.world_position;
    let dir = normalize(in.world_position.xyz - eye);
    let c = flat_layer(eye, dir);
    if c.a <= 0.0 {
        discard;
    }
    var colour = c.rgb;
@if(TONEMAP_IN_SHADER) {
    colour = tone_mapping(vec4<f32>(colour, 1.0), view.color_grading).rgb;
@if(DEBAND_DITHER) {
    colour = max(colour + 2.2 * screen_space_dither(in.position.xy) * sqrt(colour), vec3<f32>(0.0));
}
}
    return vec4<f32>(colour * c.a, c.a);
}
