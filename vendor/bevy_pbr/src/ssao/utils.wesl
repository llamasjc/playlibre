import bevy_render::maths::{PI, HALF_PI};

/// Approximates single-bounce ambient occlusion to multi-bounce ambient occlusion
/// https://blog.selfshadow.com/publications/s2016-shading-course/activision/s2016_pbs_activision_occlusion.pdf#page=78
fn ssao_multibounce(visibility: f32, base_color: vec3<f32>) -> vec3<f32> {
    let a = 2.0404 * base_color - 0.3324;
    let b = -4.7951 * base_color + 0.6417;
    let c = 2.7552 * base_color + 0.6903;
    let x = vec3<f32>(visibility);
    return max(x, ((x * a + b) * x + c) * x);
}

const CELL: u32 = 16u;
const CELL_SIZES: u32 = 4u;

fn cells(viewport: vec2<f32>, size: u32) -> vec2<u32> {
    let cell = CELL << size;
    return (vec2<u32>(viewport) + cell - 1u) / cell;
}

fn uneven(depth: f32, per_near: f32) -> f32 {
    return max(0.01 * depth * depth * per_near, depth * 0.000002);
}

const FADE_END: f32 = 1.5;

const TILES_ACROSS: u32 = 256u;

fn tile_start(tile: u32) -> vec2<u32> {
    let packed = tile - 1u;
    return vec2<u32>(packed & 0xFFFFu, packed >> 16u) * CELL;
}
