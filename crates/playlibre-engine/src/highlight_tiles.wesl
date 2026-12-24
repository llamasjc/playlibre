import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;

const TILE: i32 = 32;

@group(0) @binding(0) var mask: texture_2d<f32>;
@group(0) @binding(1) var smooth_sampler: sampler;

@fragment
fn fragment(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    let pixel = 1.0 / vec2<f32>(textureDimensions(mask));
    let corner = floor(in.position.xy) * f32(TILE) + 1.0;
    var found = 0.0;
    for (var y = 0; y < TILE; y += 2) {
        for (var x = 0; x < TILE; x += 2) {
            let at = corner + vec2<f32>(f32(x), f32(y));
            found += textureSampleLevel(mask, smooth_sampler, at * pixel, 0.0).g;
        }
    }
    return vec4<f32>(select(0.0, 1.0, found > 0.0));
}
