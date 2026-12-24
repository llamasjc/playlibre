//! Fills in the pixels ssao.wesl skips from the traced ones on the same surface, and smooths those.

import bevy_render::view::View;
import package::ssao::utils::{TILES_ACROSS, tile_start};

@group(0) @binding(0) var ambient_occlusion_noisy: texture_2d<f32>;
@group(0) @binding(1) var input_depth: texture_depth_2d;
@if(USE_R16FLOAT)
@group(0) @binding(2) var ambient_occlusion: texture_storage_2d<r16float, write>;
@else
@group(0) @binding(2) var ambient_occlusion: texture_storage_2d<r32float, write>;
@group(0) @binding(3) var<storage, read> tiles: array<u32>;
@group(1) @binding(0) var point_clamp_sampler: sampler;
@group(1) @binding(1) var linear_clamp_sampler: sampler;
@group(1) @binding(2) var<uniform> view: View;

fn seen(at: vec2<i32>) -> f32 {
    return textureLoad(ambient_occlusion_noisy, max(at, vec2<i32>(0i)), 0).r;
}

fn depth(at: vec2<i32>) -> f32 {
    return textureLoad(input_depth, max(at, vec2<i32>(0i)) + vec2<i32>(view.viewport.xy), 0);
}

fn within(at: vec2<i32>, last: vec2<i32>) -> f32 {
    return select(0.0, 1.0, all(at >= vec2<i32>(0i)) && all(at <= last));
}

@compute
@workgroup_size(16, 16, 1)
fn spatial_denoise(
    @builtin(workgroup_id) group: vec3<u32>,
    @builtin(local_invocation_id) local_id: vec3<u32>,
) {
    let tile = tiles[group.y * TILES_ACROSS + group.x];
    if tile == 0u {
        return;
    }
    let at = vec2<i32>(tile_start(tile) + local_id.xy);
    let last = vec2<i32>(view.viewport.zw) - 1i;
    let traced = ((local_id.x + local_id.y) & 1u) == 0u;
    let across = select(vec2<i32>(1i, 0i), vec2<i32>(1i, 1i), traced);
    let down = select(vec2<i32>(0i, 1i), vec2<i32>(-1i, 1i), traced);
    let a = at + across;
    let b = at - across;
    let c = at + down;
    let d = at - down;
    let inside = vec4<f32>(within(a, last), within(b, last), within(c, last), within(d, last));

    let around = vec4<f32>(seen(a), seen(b), seen(c), seen(d));
    let here = seen(at);
    if here == 0.0 && all(around == vec4<f32>(0.0)) {
        return;
    }

    let centre = depth(at);
    if centre <= 0.0 {
        return;
    }
    let depths = vec4<f32>(depth(a), depth(b), depth(c), depth(d)) - centre;
    let uneven = 0.5 * (depths + depths.yxwz);
    let edges = min(abs(depths), abs(uneven));
    let least = select(0.001, 0.0, traced);
    let weights = inside * (select(1.0, 0.85, traced) * saturate(1.25 - edges / (centre * 0.011)) + least);
    let middle = select(0.0, 1.2, traced);

    let share = (here * middle + dot(around, weights)) / (middle + dot(weights, vec4<f32>(1.0)));
    textureStore(ambient_occlusion, at, vec4<f32>(share, 0.0, 0.0, 0.0));
}
