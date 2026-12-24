//! Lists the tiles of the picture that ssao.wesl and spatial_denoise.wesl work
//! on. Sky, far away surfaces and flat ground with nothing near it are left out.

import bevy_render::view::View;
import package::ssao::utils::{CELL, CELL_SIZES, FADE_END, TILES_ACROSS, cells, uneven};

struct SsaoSettings {
    radius: f32,
    thickness: f32,
}
@group(0) @binding(0) var input_depth: texture_depth_2d;
@group(0) @binding(1) var<storage, read> ranges: array<u32>;
@group(0) @binding(2) var<uniform> settings: SsaoSettings;
@group(0) @binding(3) var<storage, read_write> tiles: array<u32>;
@group(0) @binding(4) var<storage, read_write> count: array<atomic<u32>, 4>;
@group(1) @binding(0) var point_clamp_sampler: sampler;
@group(1) @binding(1) var linear_clamp_sampler: sampler;
@group(1) @binding(2) var<uniform> view: View;

fn depth_at(at: vec2<f32>) -> f32 {
    return textureLoad(input_depth, vec2<i32>(at + view.viewport.xy), 0);
}

fn shaded(tile: vec2<u32>) -> bool {
    let first = vec2<f32>(tile * CELL);
    let nearest_here = bitcast<f32>(ranges[2u * (tile.y * cells(view.viewport.zw, 0u).x + tile.x)]);
    let per_near = view.view_from_clip[2].w;
    let reach = 0.5 * settings.radius * view.clip_from_view[0][0] * view.viewport.z * nearest_here * per_near;
    if reach <= FADE_END {
        return false;
    }
    if reach > 128.0 {
        return true;
    }

    let last = view.viewport.zw - 1.0;
    let span = min(vec2<f32>(f32(CELL - 1u)), last - first);
    let depth = depth_at(first);
    let slope = vec2<f32>(
        depth_at(first + vec2<f32>(span.x, 0.0)) - depth,
        depth_at(first + vec2<f32>(0.0, span.y)) - depth,
    ) / max(span, vec2<f32>(1.0));
    let ground = Ground(first, depth, slope, per_near, last);
    if !fits(ground, 0u, 0u, tile, false) {
        return true;
    }

    var size = 0u;
    var start = 0u;
    while f32(CELL << size) < reach {
        let across = cells(view.viewport.zw, size);
        start += across.x * across.y;
        size += 1u;
    }
    let cell = f32(CELL << size);
    let from_cell = vec2<u32>(max(first - reach, vec2<f32>(0.0)) / cell);
    let to_cell = vec2<u32>(min(first + span + reach, last) / cell);
    for (var y = from_cell.y; y <= to_cell.y; y += 1u) {
        for (var x = from_cell.x; x <= to_cell.x; x += 1u) {
            if !fits(ground, size, start, vec2<u32>(x, y), true) {
                return true;
            }
        }
    }
    return false;
}

struct Ground {
    first: vec2<f32>,
    depth: f32,
    slope: vec2<f32>,
    per_near: f32,
    last: vec2<f32>,
}

fn fits(ground: Ground, size: u32, start: u32, at: vec2<u32>, behind: bool) -> bool {
    let index = 2u * (start + at.y * cells(view.viewport.zw, size).x + at.x);
    let nearest = bitcast<f32>(ranges[index]);
    let farthest = bitcast<f32>(~ranges[index + 1u]);
    let cell = f32(CELL << size);
    let low = vec2<f32>(at) * cell;
    let high = min(low + cell - 1.0, ground.last);
    let one = ground.slope * (low - ground.first);
    let two = ground.slope * (high - ground.first);
    let expected_near = ground.depth + max(one.x, two.x) + max(one.y, two.y);
    let expected_far = max(ground.depth + min(one.x, two.x) + min(one.y, two.y), 0.0);
    let room = uneven(max(nearest, ground.depth), ground.per_near);
    return (behind && nearest <= expected_far + room)
        || (abs(nearest - expected_near) <= room && abs(farthest - expected_far) <= room);
}

@compute
@workgroup_size(8, 8, 1)
fn pick_tiles(@builtin(global_invocation_id) global_id: vec3<u32>) {
    let tile = global_id.xy;
    if any(tile >= cells(view.viewport.zw, 0u)) || !shaded(tile) {
        return;
    }
    let index = atomicAdd(&count[0], 1u);
    tiles[index] = (tile.x | (tile.y << 16u)) + 1u;
    atomicStore(&count[1], TILES_ACROSS);
    atomicMax(&count[2], index / TILES_ACROSS + 1u);
    atomicStore(&count[3], 1u);
}
