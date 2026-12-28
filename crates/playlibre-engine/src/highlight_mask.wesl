struct Piece {
    clip_from_local: mat4x4<f32>,
    colour: vec4<f32>,
}

@group(0) @binding(0) var<uniform> piece: Piece;

@vertex
fn vertex(@location(0) position: vec3<f32>) -> @builtin(position) vec4<f32> {
    return piece.clip_from_local * vec4<f32>(position, 1.0);
}

@fragment
fn fragment() -> @location(0) vec4<f32> {
    return piece.colour;
}
