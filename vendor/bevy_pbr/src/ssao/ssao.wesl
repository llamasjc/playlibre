//! Visibility Bitmask Ambient Occlusion (VBAO)
//! Paper: ttps://ar5iv.labs.arxiv.org/html/2301.11376
//!
//! Source code heavily based on XeGTAO v1.30 from Intel
//! https://github.com/GameTechDev/XeGTAO/blob/0d177ce06bfa642f64d8af4de1197ad1bcb862d4/Source/Rendering/Shaders/XeGTAO.hlsli
//!
//! Source code based on the existing XeGTAO implementation and
//! https://cdrinmatane.github.io/posts/ssaovb-code/
//!
//! Source code base on SSRT3 implementation
//! https://github.com/cdrinmatane/SSRT3

import bevy_render::maths::fast_acos;
import package::ssao::utils::{FADE_END, TILES_ACROSS, tile_start};

import bevy_render::{
    view::View,
    globals::Globals,
    maths::PI,
};

@group(0) @binding(0) var preprocessed_depth: texture_2d<f32>;
@group(0) @binding(1) var full_depth: texture_depth_2d;
@group(0) @binding(2) var hilbert_index_lut: texture_2d<u32>;
@if(USE_R16FLOAT)
@group(0) @binding(3) var ambient_occlusion: texture_storage_2d<r16float, write>;
@else
@group(0) @binding(3) var ambient_occlusion: texture_storage_2d<r32float, write>;
@group(0) @binding(4) var<uniform> globals: Globals;
struct SsaoSettings {
    radius: f32,
    thickness: f32,
}
@group(0) @binding(5) var<uniform> settings: SsaoSettings;
@group(0) @binding(6) var input_depth: texture_depth_2d;
@group(0) @binding(7) var<storage, read> tiles: array<u32>;
@group(1) @binding(0) var point_clamp_sampler: sampler;
@group(1) @binding(1) var linear_clamp_sampler: sampler;
@group(1) @binding(2) var<uniform> view: View;

const FADE_START: f32 = 3.0;
const CLOSEST: f32 = 1.3;
const SECTORS: f32 = 6.0;
const SLACK: f32 = 0.2;

fn load_noise(pixel_coordinates: vec2<i32>) -> vec2<f32> {
    var index = textureLoad(hilbert_index_lut, pixel_coordinates % 64, 0).r;

@if(TEMPORAL_JITTER)
    index += 288u * (globals.frame_count % 64u);

    // R2 sequence - http://extremelearning.com.au/unreasonable-effectiveness-of-quasirandom-sequences
    return fract(0.5 + f32(index) * vec2<f32>(0.75487766624669276005, 0.5698402909980532659114));
}

/// Where a depth at `uv` is, seen from the camera. The camera's lens is a
/// perspective one with no far end, so most of the matrix is zeros.
fn reconstruct_view_space_position(depth: f32, uv: vec2<f32>) -> vec3<f32> {
    let clip_xy = vec2<f32>(uv.x * 2.0 - 1.0, 1.0 - 2.0 * uv.y);
    let across = clip_xy * vec2<f32>(view.view_from_clip[0].x, view.view_from_clip[1].y) + view.view_from_clip[3].xy;
    return vec3<f32>(across, view.view_from_clip[3].z) / (depth * view.view_from_clip[2].w);
}

fn load_and_reconstruct_view_space_position(uv: vec2<f32>, sample_mip_level: f32) -> vec3<f32> {
    let depth = textureSampleLevel(preprocessed_depth, linear_clamp_sampler, uv, sample_mip_level).r;
    return reconstruct_view_space_position(depth, uv);
}

fn load_full_depth(pixel_coordinates: vec2<i32>) -> f32 {
    let size = vec2<i32>(textureDimensions(full_depth));
    let at = clamp(pixel_coordinates + vec2<i32>(view.viewport.xy), vec2(0i), size - 1i);
    return textureLoad(full_depth, at, 0);
}

fn reconstruct_neighbour(pixel_coordinates: vec2<i32>, depth: f32) -> vec3<f32> {
    return reconstruct_view_space_position(depth, (vec2<f32>(pixel_coordinates) + 0.5) / view.viewport.zw);
}

fn normal_from_depth(pixel_coordinates: vec2<i32>) -> vec3<f32> {
    let centre = load_full_depth(pixel_coordinates);
    let pixel_position = reconstruct_neighbour(pixel_coordinates, centre);
    let left = load_full_depth(pixel_coordinates - vec2(1i, 0i));
    let right = load_full_depth(pixel_coordinates + vec2(1i, 0i));
    let up = load_full_depth(pixel_coordinates - vec2(0i, 1i));
    let down = load_full_depth(pixel_coordinates + vec2(0i, 1i));
    let gap = vec4<f32>(left, right, up, down) - centre;
    let far = select(abs(gap), vec4(1e9), vec4<f32>(left, right, up, down) <= vec4(0.0));
    var across: vec3<f32>;
    if far.x < far.y {
        across = pixel_position - reconstruct_neighbour(pixel_coordinates - vec2(1i, 0i), left);
    } else {
        across = reconstruct_neighbour(pixel_coordinates + vec2(1i, 0i), right) - pixel_position;
    }
    var down_the_screen: vec3<f32>;
    if far.z < far.w {
        down_the_screen = pixel_position - reconstruct_neighbour(pixel_coordinates - vec2(0i, 1i), up);
    } else {
        down_the_screen = reconstruct_neighbour(pixel_coordinates + vec2(0i, 1i), down) - pixel_position;
    }
    if min(far.x, far.y) >= 1e9 || min(far.z, far.w) >= 1e9 {
        return normalize(-pixel_position);
    }
    let n = normalize(cross(down_the_screen, across));
    return select(n, -n, dot(n, pixel_position) > 0.0);
}

fn cover(delta: vec3<f32>, view_vec: vec3<f32>, side: f32, n: f32, bitmask: u32) -> u32 {
    let along = dot(delta, view_vec);
    let square = dot(delta, delta);
    let behind = square + settings.thickness * (settings.thickness - 2.0 * along);
    let horizon = vec2(
        fast_acos(along * inverseSqrt(square)),
        fast_acos((along - settings.thickness) * inverseSqrt(behind)),
    );
    let ends = saturate(n - side * horizon * (1.0 / PI));
    let low = min(ends.x, ends.y);
    let high = max(ends.x, ends.y);
    return insertBits(bitmask, 0xFFFFFFFFu, u32(low * SECTORS), u32(ceil((high - low) * SECTORS - SLACK)));
}

fn depth_at(at: vec2<f32>) -> f32 {
    return textureLoad(input_depth, vec2<i32>(at + view.viewport.xy), 0);
}

@compute
@workgroup_size(16, 8, 1)
fn ssao(
    @builtin(workgroup_id) group: vec3<u32>,
    @builtin(local_invocation_id) local_id: vec3<u32>,
) {
    let tile = tiles[group.y * TILES_ACROSS + group.x];
    if tile == 0u {
        return;
    }
    let traced = tile_start(tile) + vec2<u32>(local_id.x, local_id.y * 2u + (local_id.x & 1u));
    let pixel_coordinates = vec2<i32>(traced);
    if any(vec2<f32>(traced) >= view.viewport.zw) {
        return;
    }

    var pixel_depth = depth_at(vec2<f32>(traced));
    if pixel_depth <= 0.0 {
        return;
    }
    pixel_depth += 0.00001; // Avoid depth precision issues

    let uv = (vec2<f32>(pixel_coordinates) + 0.5) / view.viewport.zw;
    let pixel_position = reconstruct_view_space_position(pixel_depth, uv);
    let sample_scale = (-0.5 * max(settings.radius, 0.0001) * view.clip_from_view[0][0]) / pixel_position.z;
    let reach = sample_scale * view.viewport.z;
    let shown = saturate((reach - FADE_END) / (FADE_START - FADE_END));
    if shown <= 0.0 {
        return;
    }

    let pixel_normal = normal_from_depth(pixel_coordinates);
    let view_vec = normalize(-pixel_position);
    let noise = load_noise(pixel_coordinates);

    let slices = constants::SLICE_COUNT;
    let steps = constants::SAMPLES_PER_SLICE_SIDE;
    var occluded = 0u;
    for (var slice = 0; slice < slices; slice += 1) {
        let phi = (PI / f32(slices)) * (f32(slice) + noise.x);
        let omega = vec2<f32>(cos(phi), sin(phi));

        let direction = vec3<f32>(omega, 0.0);
        let orthographic_direction = direction - dot(direction, view_vec) * view_vec;
        let axis = cross(direction, view_vec);
        let projected_normal = pixel_normal - axis * dot(pixel_normal, axis);
        let cos_norm = saturate(dot(projected_normal, view_vec) / length(projected_normal));
        let n = 0.5 - sign(dot(orthographic_direction, projected_normal)) * fast_acos(cos_norm) * (1.0 / PI);

        var bitmask = 0u;
        let sample_mul = vec2<f32>(omega.x, -omega.y) * sample_scale;
        let pixels = length(sample_mul * view.viewport.zw);
        for (var step = 0; step < steps; step += 1) {
            let jitter = fract(noise.y + f32(slice + step * slices) * 0.6180339887498948482);
            var s = (f32(step) + jitter) / f32(steps);
            s = max(s * s, CLOSEST / pixels); // https://github.com/GameTechDev/XeGTAO#sample-distribution
            let sample = s * sample_mul;
            let mip = clamp(log2(s * pixels) - 4.3, 0.0, 3.0); // https://github.com/GameTechDev/XeGTAO#memory-bandwidth-bottleneck
            let before = load_and_reconstruct_view_space_position(uv + sample, mip) - pixel_position;
            let after = load_and_reconstruct_view_space_position(uv - sample, mip) - pixel_position;
            bitmask = cover(before, view_vec, -1.0, n, bitmask);
            bitmask = cover(after, view_vec, 1.0, n, bitmask);
        }
        occluded += countOneBits(bitmask);
    }

    let share = min(f32(occluded) / (f32(slices) * SECTORS), 0.97);
    textureStore(ambient_occlusion, pixel_coordinates, vec4<f32>(share * shown, 0.0, 0.0, 0.0));
}
