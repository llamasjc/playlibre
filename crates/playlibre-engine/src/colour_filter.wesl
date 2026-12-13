import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;

struct ColourFilter {
    r: vec4<f32>,
    g: vec4<f32>,
    b: vec4<f32>,
}

@group(0) @binding(0) var screen: texture_2d<f32>;
@group(0) @binding(1) var screen_sampler: sampler;
@group(0) @binding(2) var<uniform> rows: ColourFilter;

@fragment
fn fragment(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    let c = textureSample(screen, screen_sampler, in.uv);
    let out = vec3<f32>(dot(rows.r.xyz, c.rgb), dot(rows.g.xyz, c.rgb), dot(rows.b.xyz, c.rgb));
    return vec4<f32>(clamp(out, vec3<f32>(0.0), vec3<f32>(1.0)), c.a);
}
