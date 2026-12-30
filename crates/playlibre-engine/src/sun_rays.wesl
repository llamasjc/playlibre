import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;

struct SunRays {
    sun: vec4<f32>,
}

@group(0) @binding(0) var screen: texture_2d<f32>;
@group(0) @binding(1) var screen_sampler: sampler;
@group(0) @binding(2) var<uniform> rays: SunRays;

override STEPS: i32 = 32;

@fragment
fn fragment(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    let c = textureSample(screen, screen_sampler, in.uv);
    let sun = rays.sun.xy;
    let reach = mix(0.25, 0.6, rays.sun.w);
    let to_sun = sun - in.uv;
    let far = length(to_sun);
    if (far >= reach * 2.0) {
        return vec4<f32>(min(c.rgb, vec3<f32>(1.0)), c.a);
    }
    let step = to_sun / f32(STEPS);
    let jitter = fract(sin(dot(in.position.xy, vec2<f32>(12.9898, 78.233))) * 43758.5453);
    let first = max(0, i32(floor(f32(STEPS) * (1.0 - reach / far) - jitter)));
    var sum = vec3<f32>(0.0);
    for (var i = first; i < STEPS; i++) {
        let uv = in.uv + step * (f32(i) + jitter);
        let s = textureSampleLevel(screen, screen_sampler, clamp(uv, vec2<f32>(0.0), vec2<f32>(1.0)), 0.0).rgb;
        let white = min(min(s.r, s.g), s.b);
        let close = 1.0 - clamp(length(sun - uv) / reach, 0.0, 1.0);
        sum += s * smoothstep(0.55, 0.85, white) * close * close;
    }
    let near = 1.0 - clamp(far / (reach * 2.0), 0.0, 1.0);
    let glow = sum / f32(STEPS) * rays.sun.z * near * 6.0;
    return vec4<f32>(min(c.rgb + glow, vec3<f32>(1.0)), c.a);
}
