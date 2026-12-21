import bevy_pbr::render::mesh_functions::{get_world_from_local, mesh_position_local_to_clip, get_tag};

struct Vertex {
    @builtin(instance_index) instance_index: u32,
    @location(0) position: vec3<f32>,
}

struct Out {
    @builtin(position) clip: vec4<f32>,
    @location(0) @interpolate(flat) slot: u32,
}

@vertex
fn vertex(v: Vertex) -> Out {
    var out: Out;
    out.clip = mesh_position_local_to_clip(get_world_from_local(v.instance_index), vec4<f32>(v.position, 1.0));
    out.clip.z *= 1.0005;
    out.slot = get_tag(v.instance_index);
    return out;
}

@fragment
fn fragment(in: Out) -> @location(0) vec4<f32> {
    return vec4<f32>(f32(in.slot) / 255.0, 1.0, 0.0, 1.0);
}
