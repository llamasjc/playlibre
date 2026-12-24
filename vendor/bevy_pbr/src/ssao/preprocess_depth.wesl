//! Inputs a depth texture and outputs a MIP-chain of depths.
//!
//! Because SSAO's performance is bound by texture reads, this increases
//! performance over using the full resolution depth for every sample.
//!
//! Reference: https://research.nvidia.com/sites/default/files/pubs/2012-06_Scalable-Ambient-Obscurance/McGuire12SAO.pdf, section 2.2

import bevy_render::view::View;
import package::ssao::utils::{CELL, CELL_SIZES, cells, uneven};

@group(0) @binding(0) var input_depth: texture_depth_2d;
@if(USE_R16FLOAT) {
@group(0) @binding(1) var preprocessed_depth_mip1: texture_storage_2d<r16float, write>;
@group(0) @binding(2) var preprocessed_depth_mip2: texture_storage_2d<r16float, write>;
@group(0) @binding(3) var preprocessed_depth_mip3: texture_storage_2d<r16float, write>;
@group(0) @binding(4) var preprocessed_depth_mip4: texture_storage_2d<r16float, write>;
}
@if(!USE_R16FLOAT) {
@group(0) @binding(1) var preprocessed_depth_mip1: texture_storage_2d<r32float, write>;
@group(0) @binding(2) var preprocessed_depth_mip2: texture_storage_2d<r32float, write>;
@group(0) @binding(3) var preprocessed_depth_mip3: texture_storage_2d<r32float, write>;
@group(0) @binding(4) var preprocessed_depth_mip4: texture_storage_2d<r32float, write>;
}
@group(0) @binding(5) var<storage, read_write> ranges: array<atomic<u32>>;
@group(1) @binding(0) var point_clamp_sampler: sampler;
@group(1) @binding(1) var linear_clamp_sampler: sampler;
@group(1) @binding(2) var<uniform> view: View;

/// Used to share the depths from the previous MIP level between all invocations in a workgroup
var<workgroup> previous_mip_depth: array<array<f32, 8>, 8>;

var<workgroup> corners: vec3<f32>;
var<workgroup> nearest: atomic<u32>;
var<workgroup> bumpy: atomic<u32>;

fn depth_at(at: vec2<f32>) -> f32 {
    return textureLoad(input_depth, vec2<i32>(at + view.viewport.xy), 0);
}

@compute
@workgroup_size(8, 8, 1)
fn preprocess_depth(@builtin(global_invocation_id) global_id: vec3<u32>, @builtin(local_invocation_id) local_id: vec3<u32>, @builtin(workgroup_id) group: vec3<u32>) {
    let base_coordinates = vec2<i32>(global_id.xy);

    let first = vec2<f32>(group.xy * CELL);
    let span = min(vec2<f32>(f32(CELL - 1u)), view.viewport.zw - 1.0 - first);
    if all(local_id.xy == vec2<u32>(0u)) {
        corners = vec3<f32>(
            depth_at(first),
            depth_at(first + vec2<f32>(span.x, 0.0)),
            depth_at(first + vec2<f32>(0.0, span.y)),
        );
        atomicStore(&nearest, 0u);
        atomicStore(&bumpy, 0u);
    }

    let pixel_coordinates = base_coordinates * 2i;
    let input_depth_size = vec2<f32>(textureDimensions(input_depth));
    let depths_uv = (vec2<f32>(pixel_coordinates) + view.viewport.xy) / input_depth_size;
    let depths = textureGather(input_depth, point_clamp_sampler, depths_uv, vec2<i32>(1i, 1i));

    // MIP 1 - Average of MIP 0's depth values (per invocation, 8x8 invocations per workgroup)
    let depth_mip1 = dot(depths, vec4<f32>(0.25));
    textureStore(preprocessed_depth_mip1, base_coordinates, vec4<f32>(depth_mip1, 0.0, 0.0, 0.0));
    previous_mip_depth[local_id.x][local_id.y] = depth_mip1;

    workgroupBarrier();

    let slope = (corners.yz - corners.x) / max(span, vec2<f32>(1.0));
    let within = vec2<f32>(local_id.xy * 2u);
    let xs = within.x + vec4<f32>(0.0, 1.0, 1.0, 0.0);
    let ys = within.y + vec4<f32>(1.0, 1.0, 0.0, 0.0);
    let inside = vec4<f32>(xs <= vec4<f32>(span.x)) * vec4<f32>(ys <= vec4<f32>(span.y));
    let off = abs(depths - (corners.x + xs * slope.x + ys * slope.y)) * inside;
    let shown = depths * inside;
    let near = max(max(shown.x, shown.y), max(shown.z, shown.w));
    atomicMax(&nearest, bitcast<u32>(near));
    if any(off > vec4<f32>(uneven(near, view.view_from_clip[2].w))) {
        atomicStore(&bumpy, 1u);
    }

    // MIP 2 - Average of MIP 1's depth values (per invocation, 4x4 invocations per workgroup)
    if all(local_id.xy % vec2<u32>(2u) == vec2<u32>(0u)) {
        let depth0 = previous_mip_depth[local_id.x + 0u][local_id.y + 0u];
        let depth1 = previous_mip_depth[local_id.x + 1u][local_id.y + 0u];
        let depth2 = previous_mip_depth[local_id.x + 0u][local_id.y + 1u];
        let depth3 = previous_mip_depth[local_id.x + 1u][local_id.y + 1u];
        let depth_mip2 = 0.25 * (depth0 + depth1 + depth2 + depth3);
        textureStore(preprocessed_depth_mip2, base_coordinates / 2i, vec4<f32>(depth_mip2, 0.0, 0.0, 0.0));
        previous_mip_depth[local_id.x][local_id.y] = depth_mip2;
    }

    workgroupBarrier();

    // MIP 3 - Average of MIP 2's depth values (per invocation, 2x2 invocations per workgroup)
    if all(local_id.xy % vec2<u32>(4u) == vec2<u32>(0u)) {
        let depth0 = previous_mip_depth[local_id.x + 0u][local_id.y + 0u];
        let depth1 = previous_mip_depth[local_id.x + 2u][local_id.y + 0u];
        let depth2 = previous_mip_depth[local_id.x + 0u][local_id.y + 2u];
        let depth3 = previous_mip_depth[local_id.x + 2u][local_id.y + 2u];
        let depth_mip3 = 0.25 * (depth0 + depth1 + depth2 + depth3);
        textureStore(preprocessed_depth_mip3, base_coordinates / 4i, vec4<f32>(depth_mip3, 0.0, 0.0, 0.0));
        previous_mip_depth[local_id.x][local_id.y] = depth_mip3;
    }

    workgroupBarrier();

    // MIP 4 - Average of MIP 3's depth values (per invocation, 1 invocation per workgroup)
    if all(local_id.xy % vec2<u32>(8u) == vec2<u32>(0u)) {
        let depth0 = previous_mip_depth[local_id.x + 0u][local_id.y + 0u];
        let depth1 = previous_mip_depth[local_id.x + 4u][local_id.y + 0u];
        let depth2 = previous_mip_depth[local_id.x + 0u][local_id.y + 4u];
        let depth3 = previous_mip_depth[local_id.x + 4u][local_id.y + 4u];
        let depth_mip4 = 0.25 * (depth0 + depth1 + depth2 + depth3);
        textureStore(preprocessed_depth_mip4, base_coordinates / 8i, vec4<f32>(depth_mip4, 0.0, 0.0, 0.0));
    }

    if all(local_id.xy == vec2<u32>(0u)) {
        let far = corners.x + min(slope.x * span.x, 0.0) + min(slope.y * span.y, 0.0);
        let farthest = ~select(bitcast<u32>(max(far, 0.0)), 0u, atomicLoad(&bumpy) == 1u);
        let near_bits = atomicLoad(&nearest);
        var start = 0u;
        for (var size = 0u; size < CELL_SIZES; size += 1u) {
            let across = cells(view.viewport.zw, size);
            let cell = group.xy >> vec2<u32>(size);
            if all(cell < across) {
                let at = 2u * (start + cell.y * across.x + cell.x);
                atomicMax(&ranges[at], near_bits);
                atomicMax(&ranges[at + 1u], farthest);
            }
            start += across.x * across.y;
        }
    }
}
