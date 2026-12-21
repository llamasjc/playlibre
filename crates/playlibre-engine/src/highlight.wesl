import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;

struct Looks {
    fill: array<vec4<f32>, 32>,
    line: array<vec4<f32>, 32>,
}

@group(0) @binding(0) var screen: texture_2d<f32>;
@group(0) @binding(1) var mask: texture_2d<f32>;
@group(0) @binding(2) var<uniform> looks: Looks;

fn slot(m: vec4<f32>) -> u32 {
    return min(u32(round(m.r / max(m.g, 1e-4) * 255.0)), 31u);
}

@fragment
fn fragment(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    let size = vec2<i32>(textureDimensions(mask));
    let p = vec2<i32>(in.position.xy);
    var c = textureLoad(screen, p, 0);
    let m = textureLoad(mask, p, 0);
    let width = max(1.0, f32(size.y) / 400.0);
    let reach = i32(ceil(width));
    var edge = 0.0;
    var edge_slot = 0u;
    if m.g < 0.999 {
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
    if m.g > 0.0 {
        let fill = looks.fill[slot(m)];
        c = vec4<f32>(mix(c.rgb, fill.rgb, fill.a * m.g), c.a);
    }
    if edge > 0.0 {
        let line = looks.line[edge_slot];
        c = vec4<f32>(mix(c.rgb, line.rgb, line.a * edge * (1.0 - m.g)), c.a);
    }
    return c;
}
