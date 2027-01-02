import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;

@group(0) @binding(0) var picture: texture_2d<f32>;
@group(0) @binding(1) var samp: sampler;

var<private> top: vec2<i32>;

fn tap(at: vec2<i32>) -> vec3<f32> {
    return sqrt(textureLoad(picture, clamp(at, vec2<i32>(0), top), 0).rgb);
}

fn luma(c: vec3<f32>) -> f32 {
    return c.b * 0.5 + (c.r + c.g);
}

fn edge(w: f32, a: f32, b: f32, c: f32, d: f32, e: f32, dir: ptr<function, vec2<f32>>, len: ptr<function, f32>) {
    let dx = d - b;
    let lx = saturate(abs(dx) / max(max(abs(d - c), abs(c - b)), 1e-5));
    let dy = e - a;
    let ly = saturate(abs(dy) / max(max(abs(e - c), abs(c - a)), 1e-5));
    *dir += vec2<f32>(dx, dy) * w;
    *len += (lx * lx + ly * ly) * w;
}

fn weigh(off: vec2<f32>, dir: vec2<f32>, len2: vec2<f32>, lob: f32, clp: f32) -> f32 {
    let v = vec2<f32>(dot(off, dir), dot(off, vec2<f32>(-dir.y, dir.x))) * len2;
    let d2 = min(dot(v, v), clp);
    var b = 0.4 * d2 - 1.0;
    var a = lob * d2 - 1.0;
    b *= b;
    a *= a;
    b = 1.5625 * b - 0.5625;
    return b * a;
}

@fragment
fn fragment(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    let size = vec2<f32>(textureDimensions(picture));
    let at = in.uv * size - 0.5;
    let step = fwidth(in.uv * size);
    if max(step.x, step.y) > 0.99 {
        return vec4<f32>(textureSampleLevel(picture, samp, in.uv, 0.0).rgb, 1.0);
    }
    top = vec2<i32>(size) - 1;
    let fp = floor(at);
    let pp = at - fp;
    let o = vec2<i32>(fp);

    let b = tap(o + vec2<i32>(0, -1));
    let c = tap(o + vec2<i32>(1, -1));
    let e = tap(o + vec2<i32>(-1, 0));
    let f = tap(o);
    let g = tap(o + vec2<i32>(1, 0));
    let h = tap(o + vec2<i32>(2, 0));
    let i = tap(o + vec2<i32>(-1, 1));
    let j = tap(o + vec2<i32>(0, 1));
    let k = tap(o + vec2<i32>(1, 1));
    let l = tap(o + vec2<i32>(2, 1));
    let n = tap(o + vec2<i32>(0, 2));
    let m = tap(o + vec2<i32>(1, 2));

    let bl = luma(b);
    let cl = luma(c);
    let el = luma(e);
    let fl = luma(f);
    let gl = luma(g);
    let hl = luma(h);
    let il = luma(i);
    let jl = luma(j);
    let kl = luma(k);
    let ll = luma(l);
    let nl = luma(n);
    let ml = luma(m);

    var dir = vec2<f32>(0.0);
    var len = 0.0;
    edge((1.0 - pp.x) * (1.0 - pp.y), bl, el, fl, gl, jl, &dir, &len);
    edge(pp.x * (1.0 - pp.y), cl, fl, gl, hl, kl, &dir, &len);
    edge((1.0 - pp.x) * pp.y, fl, il, jl, kl, nl, &dir, &len);
    edge(pp.x * pp.y, gl, jl, kl, ll, ml, &dir, &len);

    let d2 = dot(dir, dir);
    if d2 < 1.0 / 32768.0 {
        dir = vec2<f32>(1.0, 0.0);
    } else {
        dir *= inverseSqrt(d2);
    }
    len = len * 0.5;
    len *= len;
    let stretch = dot(dir, dir) / max(abs(dir.x), abs(dir.y));
    let len2 = vec2<f32>(1.0 + (stretch - 1.0) * len, 1.0 - 0.5 * len);
    let lob = 0.5 + (0.21 - 0.5) * len;
    let clp = 1.0 / lob;

    var sum = vec3<f32>(0.0);
    var total = 0.0;
    var taps = array<vec2<f32>, 12>(
        vec2<f32>(0.0, -1.0), vec2<f32>(1.0, -1.0), vec2<f32>(-1.0, 0.0), vec2<f32>(0.0, 0.0),
        vec2<f32>(1.0, 0.0), vec2<f32>(2.0, 0.0), vec2<f32>(-1.0, 1.0), vec2<f32>(0.0, 1.0),
        vec2<f32>(1.0, 1.0), vec2<f32>(2.0, 1.0), vec2<f32>(0.0, 2.0), vec2<f32>(1.0, 2.0),
    );
    var colours = array<vec3<f32>, 12>(b, c, e, f, g, h, i, j, k, l, n, m);
    for (var t = 0; t < 12; t++) {
        let w = weigh(taps[t] - pp, dir, len2, lob, clp);
        sum += colours[t] * w;
        total += w;
    }
    let lo = min(min(f, g), min(j, k));
    let hi = max(max(f, g), max(j, k));
    let up = clamp(sum / total, lo, hi);

    let soft = mix(mix(f, g, pp.x), mix(j, k, pp.x), pp.y);
    let amp = sqrt(saturate(min(lo, 1.0 - hi) / max(hi, vec3<f32>(1e-5))));
    let out = clamp(up + (up - soft) * amp, lo, hi);
    return vec4<f32>(out * out, 1.0);
}
