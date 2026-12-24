import bevy_render::view::View;
import package::{
    fullscreen_vertex_shader::FullscreenVertexOutput,
    tonemapping::{tone_mapping, screen_space_dither},
};

@group(0) @binding(0) var<uniform> view: View;

@group(0) @binding(1) var hdr_texture: texture_2d<f32>;
@group(0) @binding(2) var hdr_sampler: sampler;
@group(0) @binding(3) var dt_lut_texture: texture_3d<f32>;
@group(0) @binding(4) var dt_lut_sampler: sampler;

@if(BLOOM) {
@group(0) @binding(5) var bloom_texture: texture_2d<f32>;
@group(0) @binding(6) var bloom_sampler: sampler;
@group(0) @binding(7) var<uniform> bloom: vec4<f32>;
}

@fragment
fn fragment(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    var hdr_color = textureSample(hdr_texture, hdr_sampler, in.uv);

@if(BLOOM) {
    let bloom_uv = (in.position.xy - view.viewport.xy) / view.viewport.zw;
    if all(bloom_uv >= vec2<f32>(0.0)) && all(bloom_uv <= vec2<f32>(1.0)) {
        let glow = textureSampleLevel(bloom_texture, bloom_sampler, bloom_uv, 0.0).rgb;
@if(BLOOM_ENERGY_CONSERVING) {
        hdr_color = vec4<f32>(mix(hdr_color.rgb, glow, bloom.x), hdr_color.a);
} @else {
        hdr_color = vec4<f32>(hdr_color.rgb + glow * bloom.x, hdr_color.a);
}
    }
}

    var output_rgb = tone_mapping(hdr_color, view.color_grading).rgb;

@if(DEBAND_DITHER) {
    // As if added to the sRGB colour, like in the main pass without glow.
    output_rgb = max(output_rgb + 2.2 * screen_space_dither(in.position.xy) * sqrt(max(output_rgb, vec3(0.0))), vec3(0.0));
}

    return vec4<f32>(output_rgb, hdr_color.a);
}
