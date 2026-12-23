import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;

struct Looks {
    fill: array<vec4<f32>, 32>,
    line: array<vec4<f32>, 32>,
}

@group(0) @binding(0) var mask: texture_2d<f32>;
@group(0) @binding(1) var smooth_sampler: sampler;
@group(0) @binding(2) var<uniform> looks: Looks;

fn slot(m: vec4<f32>) -> u32 {
    return min(u32(round(m.r / max(m.g, 1e-4) * 255.0)), 31u);
}

@fragment
fn fragment(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    let size = vec2<i32>(textureDimensions(mask));
    let p = vec2<i32>(in.position.xy);
    let m = textureLoad(mask, p, 0);
    let width = max(1.0, f32(size.y) / 400.0);
    let reach = i32(ceil(width));
    var edge = 0.0;
    var edge_slot = 0u;
    if m.g < 0.999 {
        let pixel = 1.0 / vec2<f32>(size);
        var near = m.g;
        for (var y = -reach; y <= reach; y += 2) {
            for (var x = -reach; x <= reach; x += 2) {
                let at = in.position.xy + vec2<f32>(f32(x), f32(y)) + 0.5;
                near += textureSampleLevel(mask, smooth_sampler, at * pixel, 0.0).g;
            }
        }
        if near == 0.0 {
            discard;
        }
        for (var y = -reach; y <= reach; y++) {
            for (var x = -reach; x <= reach; x++) {
                let q = clamp(p + vec2<i32>(x, y), vec2<i32>(0), size - 1);
                let n = textureLoad(mask, q, 0);
                let w = n.g * clamp(width + 0.5 - length(vec2<f32>(f32(x), f32(y))), 0.0, 1.0);
                if w > edge {
                    edge = w;
                    edge_slot = slot(n);
                }
            }
        }
    }
    var c = vec4<f32>(0.0);
    if m.g > 0.0 {
        let fill = looks.fill[slot(m)];
        c = vec4<f32>(fill.rgb, 1.0) * fill.a * m.g;
    }
    if edge > 0.0 {
        let line = looks.line[edge_slot];
        let a = line.a * edge * (1.0 - m.g);
        c = c * (1.0 - a) + vec4<f32>(line.rgb, 1.0) * a;
    }
    return c;
}
