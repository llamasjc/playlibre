import bevy_pbr::render::forward_io::VertexOutput;
import bevy_pbr::render::mesh_view_bindings::{view, globals};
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

fn remap(v: f32, lo: f32, hi: f32) -> f32 {
    return clamp((v - lo) / max(hi - lo, 0.0001), 0.0, 1.0);
}

fn height_shape(h: f32) -> f32 {
    return smoothstep(0.0, 0.12, h) * (1.0 - smoothstep(0.35, 1.0, h));
}

fn shape_at(p: vec3<f32>, h: f32) -> f32 {
    let q = p + wind();
    let n = textureSampleLevel(noise, noise_sampler, q / BASE_SCALE, 0.0);
    let cover = look.shape.x;
    let base = n.r * height_shape(h);
    return remap(base, 1.0 - cover * 0.85 - 0.05, 1.0);
}

fn density_at(p: vec3<f32>, detail: bool) -> f32 {
    let h = (p.y - look.layer.x) / (look.layer.y - look.layer.x);
    if h < 0.0 || h > 1.0 {
        return 0.0;
    }
    var d = shape_at(p, h);
    if d <= 0.0 {
        return 0.0;
    }
    if detail {
        let q = p + wind() * 1.6;
        let e = textureSampleLevel(noise, noise_sampler, q / DETAIL_SCALE, 0.0).g;
        d = max(d - e * 0.3 * (1.0 - d) * (1.0 - h * 0.5), 0.0);
    }
    return d * look.shape.y;
}

fn phase(c: f32) -> f32 {
    let g = 0.6;
    let forward = (1.0 - g * g) / pow(1.0 + g * g - 2.0 * g * c, 1.5);
    let back = (1.0 - 0.09) / pow(1.0 + 0.09 + 0.6 * c, 1.5);
    return mix(back, forward, 0.7) / 12.566;
}

fn sky_light(h: f32) -> vec3<f32> {
    return mix(look.horizon.rgb, look.zenith.rgb, 0.4 + 0.4 * h);
}

fn hash(p: vec2<f32>) -> f32 {
    let q = fract(p * vec2<f32>(0.1031, 0.1030));
    let r = q + dot(q, q.yx + 33.33);
    return fract((r.x + r.y) * r.x);
}

fn slab(eye: vec3<f32>, dir: vec3<f32>) -> vec2<f32> {
    let lo = look.layer.x;
    let hi = look.layer.y;
    if abs(dir.y) < 0.0001 {
        if eye.y > lo && eye.y < hi {
            return vec2<f32>(0.0, FAR);
        }
        return vec2<f32>(1.0, 0.0);
    }
    let a = (lo - eye.y) / dir.y;
    let b = (hi - eye.y) / dir.y;
    let t0 = max(min(a, b), 0.0);
    let t1 = min(max(a, b), FAR);
    return vec2<f32>(t0, t1);
}

fn fade(t: f32, colour: vec3<f32>) -> vec3<f32> {
    return mix(colour, look.horizon.rgb, 1.0 - exp(-t / 22000.0));
}

fn march(eye: vec3<f32>, dir: vec3<f32>, span: vec2<f32>, frag: vec2<f32>) -> vec4<f32> {
    let steps = u32(look.shape.w);
    let light_steps = u32(look.tint.w);
    let sun = look.light.xyz;
    let thick = look.layer.y - look.layer.x;
    let len = span.y - span.x;
    let dt = len / f32(steps);
    let jitter = hash(frag + f32(globals.frame_count % 64u) * 17.0);
    let ph = phase(dot(dir, sun));
    let sun_light = look.light_colour.rgb * look.light_colour.a;
    let light_dt = thick * 0.6 / f32(max(light_steps, 1u));
    var t = span.x + dt * jitter;
    var transmit = 1.0;
    var lit = vec3<f32>(0.0);
    var shown = 0.0;
    for (var i = 0u; i < steps; i++) {
        let p = eye + dir * t;
        let d = density_at(p, true);
        if d > 0.002 {
            var od = 0.0;
            for (var j = 1u; j <= light_steps; j++) {
                let lp = p + sun * light_dt * (f32(j) - 0.5);
                od += density_at(lp, j == 1u) * light_dt;
            }
            let k = look.layer.z;
            let beer = max(exp(-od * k), 0.6 * exp(-od * k * 0.25));
            let powder = 1.0 - exp(-d * dt * k * 4.0);
            let h = (p.y - look.layer.x) / thick;
            let direct = sun_light * beer * mix(0.6, 1.0, powder) * (0.4 + ph * 8.0);
            let ambient = sky_light(h) * (0.5 + 0.7 * h);
            let s = fade(t, (direct + ambient) * look.tint.rgb);
            let a = exp(-d * dt * k);
            let w = transmit * (1.0 - a) * (1.0 - smoothstep(FAR * 0.5, FAR, t));
            lit += w * s;
            shown += w;
            transmit *= a;
            if transmit < 0.02 {
                break;
            }
        }
        t += dt;
    }
    if shown < 0.001 {
        return vec4<f32>(0.0);
    }
    return vec4<f32>(lit / shown, shown);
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
    var c = vec4<f32>(0.0);
    if look.shape.w < 0.5 {
        c = flat_layer(eye, dir);
    } else {
        let span = slab(eye, dir);
        if span.y > span.x {
            c = march(eye, dir, span, in.position.xy);
        }
    }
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
