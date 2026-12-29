import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;

alias half = f32;
alias half3 = vec3<f32>;

struct Params {
    reproject: mat4x4<f32>,
    area: vec4<f32>,
    low: vec4<f32>,
    jitter: vec4<f32>,
    reset: vec4<f32>,
}

@group(0) @binding(0) var picture: texture_2d<f32>;
@group(0) @binding(1) var past: texture_2d<f32>;
@group(0) @binding(2) var depth: texture_depth_2d;
@group(0) @binding(3) var lin: sampler;
@group(0) @binding(4) var pt: sampler;
@group(0) @binding(5) var<uniform> p: Params;

struct Out {
    @location(0) screen: vec4<f32>,
    @location(1) past: vec4<f32>,
}

fn ycocg(rgb: vec3<f32>) -> half3 {
    let c = half3(rgb);
    return half3(
        0.25 * c.r + 0.5 * c.g + 0.25 * c.b,
        0.5 * c.r - 0.5 * c.b,
        -0.25 * c.r + 0.5 * c.g - 0.25 * c.b,
    );
}

fn rgb(c: half3) -> vec3<f32> {
    return vec3<f32>(half3(c.x + c.y - c.z, c.x + c.z, c.x - c.y - c.z));
}

fn history(uv: vec2<f32>) -> vec3<f32> {
    let size = vec2<f32>(textureDimensions(past));
    let at = uv * size;
    let centre = floor(at - 0.5) + 0.5;
    let f = at - centre;
    let w0 = f * (-0.5 + f * (1.0 - 0.5 * f));
    let w1 = 1.0 + f * f * (-2.5 + 1.5 * f);
    let w2 = f * (0.5 + f * (2.0 - 1.5 * f));
    let w3 = f * f * (-0.5 + 0.5 * f);
    let w12 = w1 + w2;
    let t0 = (centre - 1.0) / size;
    let t3 = (centre + 2.0) / size;
    let t12 = (centre + w2 / w12) / size;
    var c = textureSampleLevel(past, lin, vec2<f32>(t12.x, t0.y), 0.0).rgb * (w12.x * w0.y);
    c += textureSampleLevel(past, lin, vec2<f32>(t0.x, t12.y), 0.0).rgb * (w0.x * w12.y);
    c += textureSampleLevel(past, lin, t12, 0.0).rgb * (w12.x * w12.y);
    c += textureSampleLevel(past, lin, vec2<f32>(t3.x, t12.y), 0.0).rgb * (w3.x * w12.y);
    c += textureSampleLevel(past, lin, vec2<f32>(t12.x, t3.y), 0.0).rgb * (w12.x * w3.y);
    let w = w12.x * w0.y + w0.x * w12.y + w12.x * w12.y + w3.x * w12.y + w12.x * w3.y;
    return max(c / w, vec3<f32>(0.0));
}

@fragment
fn fragment(in: FullscreenVertexOutput) -> Out {
    let uv = in.uv;
    let at = uv * p.low.xy - p.jitter.xy;
    let texel = vec2<i32>(floor(at));
    let off = at - (vec2<f32>(texel) + 0.5);
    let top = vec2<i32>(p.low.xy) - 1;

    let centre = ycocg(textureLoad(picture, clamp(texel, vec2<i32>(0), top), 0).rgb);
    var lo = centre;
    var hi = centre;
    var m1 = centre;
    var m2 = centre * centre;
    for (var k = 0; k < 4; k++) {
        let step = select(vec2<i32>(k * 2 - 1, 0), vec2<i32>(0, k * 2 - 5), k >= 2);
        let c = ycocg(textureLoad(picture, clamp(texel + step, vec2<i32>(0), top), 0).rgb);
        lo = min(lo, c);
        hi = max(hi, c);
        m1 += c;
        m2 += c * c;
    }
    let mean = m1 / 5.0;
    let spread = sqrt(max(m2 / 5.0 - mean * mean, half3(0.0))) * 1.25;
    lo = max(lo, mean - spread);
    hi = min(hi, mean + spread);

    let d = textureGather(depth, pt, at * p.low.zw);
    let z = max(max(d.x, d.y), max(d.z, d.w));
    let v = (uv - p.area.xy) / p.area.zw;
    let ndc = vec2<f32>(v.x * 2.0 - 1.0, 1.0 - v.y * 2.0);
    let was = p.reproject * vec4<f32>(ndc, z, 1.0);
    let back = was.xy / was.w;
    let prev = p.area.xy + vec2<f32>(back.x * 0.5 + 0.5, 0.5 - back.y * 0.5) * p.area.zw;
    let inside = all(prev >= p.area.xy) && all(prev <= p.area.xy + p.area.zw);

    var c: half3;
    if p.reset.x < 0.5 && was.w > 0.0 && inside {
        let h = clamp(ycocg(history(prev)), lo, hi);
        let gap = off * p.jitter.zw;
        let w = exp(-2.0 * dot(gap, gap));
        c = mix(h, centre, half(0.06 + 0.14 * w));
    } else {
        c = ycocg(textureSampleLevel(picture, lin, at * p.low.zw, 0.0).rgb);
    }
    let result = vec4<f32>(rgb(c), 1.0);
    return Out(result, result);
}
