import bevy_render::view::View;
import package::{
    fullscreen_vertex_shader::FullscreenVertexOutput,
    tonemapping::{tone_mapping, screen_space_dither},
};

@group(0) @binding(0) var<uniform> view: View;

@group(0) @binding(1) var hdr_texture: texture_2d<f32>;
@group(0) @binding(2) var hdr_sampler: sampler;
@group(0) @binding(3) var dt_lut_texture: texture_3d<f32>;
@group(0) @binding(4) var dt_lut_sampler: sampler;

@if(BLOOM) {
@group(0) @binding(5) var bloom_texture: texture_2d<f32>;
@group(0) @binding(6) var bloom_sampler: sampler;
@group(0) @binding(7) var<uniform> bloom: vec4<f32>;
}

fn with_glow(colour: vec3<f32>, glow: vec3<f32>) -> vec3<f32> {
@if(BLOOM_ENERGY_CONSERVING) {
    return mix(colour, glow, bloom.x);
} @elif(BLOOM) {
    return colour + glow * bloom.x;
} @else {
    return colour;
}
}

@if(SMOOTH) {
const EDGE_THRESHOLD_MIN: f32 = 0.0312;
const EDGE_THRESHOLD_MAX: f32 = 0.125;
override ITERATIONS: i32 = 12;
override SUBPIXEL_QUALITY: f32 = 0.75;

fn QUALITY(q: i32) -> f32 {
    switch (q) {
        default:              { return 1.0; }
        case 5:               { return 1.5; }
        case 6, 7, 8, 9:      { return 2.0; }
        case 10:              { return 4.0; }
        case 11:              { return 8.0; }
    }
}

fn luma(uv: vec2<f32>, glow: vec3<f32>, exposure: f32) -> f32 {
    let rgb = with_glow(textureSampleLevel(hdr_texture, hdr_sampler, uv, 0.0).rgb, glow);
    let l = max(dot(rgb, vec3<f32>(0.299, 0.587, 0.114)), 0.0) * exposure;
@if(TONEMAP_METHOD_ACES_FITTED) {
    let t = (l * (l + 0.0245786) - 0.000090537) / (l * (0.983729 * l + 0.4329510) + 0.238081);
    return sqrt(saturate(t));
} @else {
    return sqrt(l / (1.0 + l));
}
}

// NVIDIA FXAA 3.11 by Timothy Lottes, as cleaned up in Bevy, on an estimate of the tone mapped brightness.
fn smoothed(texCoord: vec2<f32>, inverseScreenSize: vec2<f32>, glow: vec3<f32>) -> vec3<f32> {
    let e = exp2(view.color_grading.exposure);
    let p = inverseScreenSize;
    let lumaCenter = luma(texCoord, glow, e);
    let lumaDown = luma(texCoord + vec2<f32>(0.0, -p.y), glow, e);
    let lumaUp = luma(texCoord + vec2<f32>(0.0, p.y), glow, e);
    let lumaLeft = luma(texCoord + vec2<f32>(-p.x, 0.0), glow, e);
    let lumaRight = luma(texCoord + vec2<f32>(p.x, 0.0), glow, e);

    let lumaMin = min(lumaCenter, min(min(lumaDown, lumaUp), min(lumaLeft, lumaRight)));
    let lumaMax = max(lumaCenter, max(max(lumaDown, lumaUp), max(lumaLeft, lumaRight)));
    let lumaRange = lumaMax - lumaMin;
    if (lumaRange < max(EDGE_THRESHOLD_MIN, lumaMax * EDGE_THRESHOLD_MAX)) {
        return vec3<f32>(0.0);
    }

    let lumaDownLeft  = luma(texCoord + vec2<f32>(-p.x, -p.y), glow, e);
    let lumaUpRight   = luma(texCoord + vec2<f32>(p.x, p.y), glow, e);
    let lumaUpLeft    = luma(texCoord + vec2<f32>(-p.x, p.y), glow, e);
    let lumaDownRight = luma(texCoord + vec2<f32>(p.x, -p.y), glow, e);

    let lumaDownUp = lumaDown + lumaUp;
    let lumaLeftRight = lumaLeft + lumaRight;

    let lumaLeftCorners = lumaDownLeft + lumaUpLeft;
    let lumaDownCorners = lumaDownLeft + lumaDownRight;
    let lumaRightCorners = lumaDownRight + lumaUpRight;
    let lumaUpCorners = lumaUpRight + lumaUpLeft;

    let edgeHorizontal = abs(-2.0 * lumaLeft   + lumaLeftCorners)  +
                         abs(-2.0 * lumaCenter + lumaDownUp) * 2.0 +
                         abs(-2.0 * lumaRight  + lumaRightCorners);

    let edgeVertical =   abs(-2.0 * lumaUp     + lumaUpCorners)       +
                         abs(-2.0 * lumaCenter + lumaLeftRight) * 2.0 +
                         abs(-2.0 * lumaDown   + lumaDownCorners);

    let isHorizontal = (edgeHorizontal >= edgeVertical);

    var stepLength = select(p.x, p.y, isHorizontal);

    var luma1 = select(lumaLeft, lumaDown, isHorizontal);
    var luma2 = select(lumaRight, lumaUp, isHorizontal);

    let gradient1 = luma1 - lumaCenter;
    let gradient2 = luma2 - lumaCenter;

    let is1Steepest = abs(gradient1) >= abs(gradient2);

    let gradientScaled = 0.25 * max(abs(gradient1), abs(gradient2));

    var lumaLocalAverage = 0.0;
    if (is1Steepest) {
        stepLength = -stepLength;
        lumaLocalAverage = 0.5 * (luma1 + lumaCenter);
    } else {
        lumaLocalAverage = 0.5 * (luma2 + lumaCenter);
    }

    var currentUv = texCoord;
    var offset = vec2<f32>(0.0, 0.0);
    if (isHorizontal) {
        currentUv.y = currentUv.y + stepLength * 0.5;
        offset.x = p.x;
    } else {
        currentUv.x = currentUv.x + stepLength * 0.5;
        offset.y = p.y;
    }

    var uv1 = currentUv - offset;
    var uv2 = currentUv + offset;

    var lumaEnd1 = luma(uv1, glow, e) - lumaLocalAverage;
    var lumaEnd2 = luma(uv2, glow, e) - lumaLocalAverage;

    var reached1 = abs(lumaEnd1) >= gradientScaled;
    var reached2 = abs(lumaEnd2) >= gradientScaled;
    var reachedBoth = reached1 && reached2;

    uv1 = select(uv1 - offset, uv1, reached1);
    uv2 = select(uv2 + offset, uv2, reached2);

    if (!reachedBoth) {
        for (var i: i32 = 2; i < ITERATIONS; i = i + 1) {
            if (!reached1) {
                lumaEnd1 = luma(uv1, glow, e) - lumaLocalAverage;
            }
            if (!reached2) {
                lumaEnd2 = luma(uv2, glow, e) - lumaLocalAverage;
            }
            reached1 = abs(lumaEnd1) >= gradientScaled;
            reached2 = abs(lumaEnd2) >= gradientScaled;
            reachedBoth = reached1 && reached2;

            if (!reached1) {
                uv1 = uv1 - offset * QUALITY(i);
            }
            if (!reached2) {
                uv2 = uv2 + offset * QUALITY(i);
            }

            if (reachedBoth) {
                break;
            }
        }
    }

    var distance1 = select(texCoord.y - uv1.y, texCoord.x - uv1.x, isHorizontal);
    var distance2 = select(uv2.y - texCoord.y, uv2.x - texCoord.x, isHorizontal);

    let isDirection1 = distance1 < distance2;
    let distanceFinal = min(distance1, distance2);

    let edgeThickness = (distance1 + distance2);

    let isLumaCenterSmaller = lumaCenter < lumaLocalAverage;

    let correctVariation1 = (lumaEnd1 < 0.0) != isLumaCenterSmaller;
    let correctVariation2 = (lumaEnd2 < 0.0) != isLumaCenterSmaller;

    var correctVariation = select(correctVariation2, correctVariation1, isDirection1);

    let pixelOffset = - distanceFinal / edgeThickness + 0.5;

    var finalOffset = select(0.0, pixelOffset, correctVariation);

    let lumaAverage = (1.0 / 12.0) * (2.0 * (lumaDownUp + lumaLeftRight) + lumaLeftCorners + lumaRightCorners);
    let subPixelOffset1 = clamp(abs(lumaAverage - lumaCenter) / lumaRange, 0.0, 1.0);
    let subPixelOffset2 = (-2.0 * subPixelOffset1 + 3.0) * subPixelOffset1 * subPixelOffset1;
    let subPixelOffsetFinal = subPixelOffset2 * subPixelOffset2 * SUBPIXEL_QUALITY;

    finalOffset = max(finalOffset, subPixelOffsetFinal);

    if (isHorizontal) {
        return vec3<f32>(0.0, stepLength, finalOffset);
    }
    return vec3<f32>(stepLength, 0.0, finalOffset);
}
}

@fragment
fn fragment(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    var glow = vec3<f32>(0.0);
@if(BLOOM) {
    let bloom_uv = (in.position.xy - view.viewport.xy) / view.viewport.zw;
    if all(bloom_uv >= vec2<f32>(0.0)) && all(bloom_uv <= vec2<f32>(1.0)) {
        glow = textureSampleLevel(bloom_texture, bloom_sampler, bloom_uv, 0.0).rgb;
    }
}

    let hdr_color = textureSampleLevel(hdr_texture, hdr_sampler, in.uv, 0.0);
    var output_rgb = tone_mapping(vec4<f32>(with_glow(hdr_color.rgb, glow), 1.0), view.color_grading).rgb;

@if(SMOOTH) {
    let edge = smoothed(in.uv, 1.0 / vec2<f32>(textureDimensions(hdr_texture)), glow);
    if edge.z > 0.0 {
        let next = textureSampleLevel(hdr_texture, hdr_sampler, in.uv + edge.xy, 0.0).rgb;
        let beside = tone_mapping(vec4<f32>(with_glow(next, glow), 1.0), view.color_grading).rgb;
        output_rgb = mix(output_rgb, beside, edge.z);
    }
}

@if(DEBAND_DITHER) {
    // As if added to the sRGB colour, like in the main pass without glow.
    output_rgb = max(output_rgb + 2.2 * screen_space_dither(in.position.xy) * sqrt(max(output_rgb, vec3(0.0))), vec3(0.0));
}

    return vec4<f32>(output_rgb, hdr_color.a);
}
