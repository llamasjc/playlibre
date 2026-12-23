//! Fills in the pixels ssao.wesl skips from the traced ones on the same surface, and smooths those.
//! Works on 2x2 pixels at once: eight gathers hold everything the four of them look at.

import bevy_render::view::View;

@group(0) @binding(0) var ambient_occlusion_noisy: texture_2d<f32>;
@group(0) @binding(1) var preprocessed_depth: texture_2d<f32>;
@if(USE_R16FLOAT)
@group(0) @binding(2) var ambient_occlusion: texture_storage_2d<r16float, write>;
@else
@group(0) @binding(2) var ambient_occlusion: texture_storage_2d<r32float, write>;
@group(1) @binding(0) var point_clamp_sampler: sampler;
@group(1) @binding(1) var linear_clamp_sampler: sampler;
@group(1) @binding(2) var<uniform> view: View;

fn smoothed(
    at: vec2<i32>,
    traced: bool,
    own: f32,
    around: vec4<f32>,
    centre: f32,
    beside: vec4<f32>,
    inside: vec4<bool>,
) {
    if centre <= 0.0 {
        textureStore(ambient_occlusion, at, vec4<f32>(1.0, 0.0, 0.0, 0.0));
        return;
    }
    let depths = beside - centre;
    let uneven = 0.5 * (depths + depths.yxwz);
    let edges = min(abs(depths), abs(uneven));
    let least = select(0.001, 0.0, traced);
    let near = select(1.0, 0.85, traced) * saturate(1.25 - edges / (centre * 0.011)) + least;
    let weights = select(vec4<f32>(0.0), near, inside);
    let middle = select(0.0, 1.2, traced);
    let visibility = (own * middle + dot(around, weights)) / (middle + dot(weights, vec4<f32>(1.0)));
    textureStore(ambient_occlusion, at, vec4<f32>(visibility, 0.0, 0.0, 0.0));
}

@compute
@workgroup_size(8, 8, 1)
fn spatial_denoise(@builtin(global_invocation_id) global_id: vec3<u32>) {
    let at = vec2<i32>(global_id.xy) * 2i;
    let size = vec2<i32>(view.viewport.zw);
    if any(at >= size) {
        return;
    }

    // The 4x4 pixels round these, a quarter in each: a b
    //                                                c d
    // Of each quarter, w is the top left pixel, z the top right, x the bottom left, y the bottom right.
    let texel = 1.0 / view.viewport.zw;
    let low = vec2<f32>(at) * texel;
    let high = vec2<f32>(at + 2i) * texel;
    let a = textureGather(0, preprocessed_depth, point_clamp_sampler, low);
    let b = textureGather(0, preprocessed_depth, point_clamp_sampler, vec2<f32>(high.x, low.y));
    let c = textureGather(0, preprocessed_depth, point_clamp_sampler, vec2<f32>(low.x, high.y));
    let d = textureGather(0, preprocessed_depth, point_clamp_sampler, high);
    if max(max(a.y, b.x), max(c.z, d.w)) <= 0.0 {
        let clear = vec4<f32>(1.0, 0.0, 0.0, 0.0);
        textureStore(ambient_occlusion, at, clear);
        textureStore(ambient_occlusion, at + vec2<i32>(1i, 0i), clear);
        textureStore(ambient_occlusion, at + vec2<i32>(0i, 1i), clear);
        textureStore(ambient_occlusion, at + vec2<i32>(1i, 1i), clear);
        return;
    }
    let sa = textureGather(0, ambient_occlusion_noisy, point_clamp_sampler, low);
    let sb = textureGather(0, ambient_occlusion_noisy, point_clamp_sampler, vec2<f32>(high.x, low.y));
    let sc = textureGather(0, ambient_occlusion_noisy, point_clamp_sampler, vec2<f32>(low.x, high.y));
    let sd = textureGather(0, ambient_occlusion_noisy, point_clamp_sampler, high);

    let first = at > vec2<i32>(0i);
    let second = at + 1i < size;
    let third = at + 2i < size;

    // Traced: they look at the four corners.
    smoothed(
        at, true, sa.y, vec4<f32>(sd.w, sa.w, sc.w, sb.w), a.y, vec4<f32>(d.w, a.w, c.w, b.w),
        vec4<bool>(all(second), all(first), first.x && second.y, second.x && first.y),
    );
    smoothed(
        at + vec2<i32>(1i, 1i), true, sd.w, vec4<f32>(sd.y, sa.y, sc.y, sb.y), d.w, vec4<f32>(d.y, a.y, c.y, b.y),
        vec4<bool>(all(third), true, third.y, third.x),
    );
    // Skipped: they look at the four sides.
    smoothed(
        at + vec2<i32>(1i, 0i), false, 0.0, vec4<f32>(sb.y, sa.y, sd.w, sb.w), b.x, vec4<f32>(b.y, a.y, d.w, b.w),
        vec4<bool>(third.x, true, second.y, first.y),
    );
    smoothed(
        at + vec2<i32>(0i, 1i), false, 0.0, vec4<f32>(sd.w, sc.w, sc.y, sa.y), c.z, vec4<f32>(d.w, c.w, c.y, a.y),
        vec4<bool>(second.x, first.x, third.y, true),
    );
}
