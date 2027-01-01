struct Piece {
    clip_from_local: mat4x4<f32>,
    colour: vec4<f32>,
}

@group(0) @binding(0) var<uniform> pieces: array<Piece, 204>;

struct Out {
    @builtin(position) position: vec4<f32>,
    @location(0) @interpolate(flat) colour: vec4<f32>,
}

@vertex
fn vertex(@location(0) position: vec3<f32>, @builtin(instance_index) piece: u32) -> Out {
    return Out(pieces[piece].clip_from_local * vec4<f32>(position, 1.0), pieces[piece].colour);
}

@fragment
fn fragment(@location(0) @interpolate(flat) colour: vec4<f32>) -> @location(0) vec4<f32> {
    return colour;
}
