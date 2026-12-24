import bevy_pbr::render::{
    forward_io::VertexOutput,
    mesh_functions::get_tag,
    surface_vertex::{surface, surface_uv},
    view_transformations::position_world_to_clip,
};

const WIDTH: u32 = 1024u;
const STRIP: u32 = 0x80000000u;

@group(3) @binding(100) var data: texture_2d<u32>;

struct Corner {
    @builtin(instance_index) instance_index: u32,
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) place: vec2<f32>,
}

fn read(i: u32) -> vec4<u32> {
    return textureLoad(data, vec2<i32>(i32(i % WIDTH), i32(i / WIDTH)), 0);
}

fn turned(q: vec4<f32>, v: vec3<f32>) -> vec3<f32> {
    return v + 2.0 * cross(q.xyz, cross(q.xyz, v) + q.w * v);
}

fn colour(c: vec2<u32>, brightest: f32) -> vec4<f32> {
    let ba = unpack2x16unorm(c.y);
    return vec4<f32>(vec3<f32>(unpack2x16unorm(c.x), ba.x) * brightest, ba.y);
}

fn point_colour(p: u32) -> vec4<f32> {
    let c = unpack4x8unorm(p);
    let low = c.rgb / 12.92;
    let high = pow((c.rgb + 0.055) / 1.055, vec3<f32>(2.4));
    return vec4<f32>(select(high, low, c.rgb <= vec3<f32>(0.04045)), c.a);
}

@vertex
fn vertex(v: Corner) -> VertexOutput {
    var out: VertexOutput;
    let start = get_tag(v.instance_index);
    let head = read(start);
    let count = head.x & 0x7FFFFFFFu;
    let brightest = bitcast<f32>(head.y);
    let i = u32(v.place.x + 0.5);
    let at = start + 1u + min(i, count - 1u) * 2u;
    let a = read(at);
    let b = read(at + 1u);
    if (head.x & STRIP) != 0u {
        let side = select(a.xyz, b.xyz, v.place.y > 0.5);
        out.world_position = vec4<f32>(bitcast<vec3<f32>>(side), 1.0);
        out.world_normal = v.normal;
        out.uv = vec2<f32>(bitcast<f32>(a.w), v.place.y);
        out.color = colour(head.zw, brightest) * point_colour(b.w);
    } else {
        let xy = unpack2x16snorm(b.x);
        let z = unpack2x16snorm(b.y).x;
        let q = vec4<f32>(xy, z, sqrt(max(0.0, 1.0 - dot(xy, xy) - z * z)));
        let size = select(0.0, bitcast<f32>(a.w), i < count);
        out.world_position = vec4<f32>(bitcast<vec3<f32>>(a.xyz) + turned(q, v.position * size), 1.0);
        out.world_normal = turned(q, v.normal);
        let grid = vec4<f32>(vec4<u32>(b.y >> 16u, b.y >> 20u, b.y >> 24u, b.y >> 28u) & vec4<u32>(15u));
        let corner = vec2<f32>(v.position.x + 0.5, 0.5 - v.position.y);
        out.uv = (corner + grid.zw) / (grid.xy + 1.0);
        out.color = colour(b.zw, brightest);
    }
    out.position = position_world_to_clip(out.world_position.xyz);
@if(VERTEX_OUTPUT_INSTANCE_INDEX)
    out.instance_index = v.instance_index;
@if(SURFACE_IN_VERTEX) {
    let surface = surface(v.instance_index);
    out.color *= surface.base;
    out.surface_look = surface.look;
    out.surface_ids = surface.ids;
    out.uv = surface_uv(v.instance_index, out.uv, out.world_normal);
}
    return out;
}
