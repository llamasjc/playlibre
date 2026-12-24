import package::{
    render::{
        pbr_types,
        pbr_bindings,
        pbr_functions,
        pbr_lighting as lighting,
        mesh_view_bindings as view_bindings,
        mesh_view_bindings::{view, globals},
        mesh_view_types,
        clustered_forward as clustering,
        shadows,
        forward_io::{VertexOutput, FragmentOutput},
    },
    prepass::utils as prepass_utils,
};
import package::render::surface_vertex::{SURFACE_SHADOWED, SURFACE_UPRIGHT, SURFACE_GLOWS};
import bevy_render::maths::PI;

@if(BINDLESS)
import bevy_render::bindless::{bindless_samplers_filtering, bindless_textures_2d};
@if(BINDLESS)
import package::render::pbr_bindings::material_indices;

@if(SCREEN_SPACE_AMBIENT_OCCLUSION)
import package::render::mesh_view_bindings::screen_space_ambient_occlusion_texture;
@if(SCREEN_SPACE_AMBIENT_OCCLUSION)
import package::ssao::utils::ssao_multibounce;

@if(VISIBILITY_RANGE_DITHER)
import package::render::pbr_functions::visibility_range_dither;

@if(TONEMAP_IN_SHADER)
import bevy_core_pipeline::tonemapping::{tone_mapping, screen_space_dither};

fn pow5(x: f32) -> f32 {
    let x2 = x * x;
    return x2 * x2 * x;
}

// Whether light falls by another normal than the mesh's own.
@if(LOAD_PREPASS_NORMALS || (VERTEX_TANGENTS && STANDARD_MATERIAL_NORMAL_MAP))
const OTHER_NORMAL: bool = true;
@else
const OTHER_NORMAL: bool = false;

struct Lit {
    N: vec3<f32>,
    V: vec3<f32>,
    diffuse: vec3<f32>,
    F0: vec3<f32>,
    // How much brighter rough shine is, see `specular_multiscatter`.
    scatter: f32,
    NdotV: f32,
    roughness: f32,
}

// The share of light from `L` that a surface sends to the eye.
fn shine(L: vec3<f32>, strength: f32, on: Lit) -> vec3<f32> {
    let H = normalize(L + on.V);
    let NdotL = saturate(dot(on.N, L));
    let NdotH = saturate(dot(on.N, H));
    let LdotH = saturate(dot(L, H));

    let f90 = 2.0 * on.roughness * LdotH * LdotH - 0.5;
    let burley = (1.0 + f90 * pow5(1.0 - NdotL)) * (1.0 + f90 * pow5(1.0 - on.NdotV));

    let a = NdotH * on.roughness;
    let a2 = on.roughness * on.roughness;
    let k = on.roughness / (1.0 - NdotH * NdotH + a * a);
    let smith = NdotL * sqrt((on.NdotV - a2 * on.NdotV) * on.NdotV + a2)
        + on.NdotV * sqrt((NdotL - a2 * NdotL) * NdotL + a2);
    let F90 = saturate(dot(on.F0, vec3(50.0 * 0.33)));
    let F = on.F0 + (F90 - on.F0) * pow5(1.0 - LdotH);

    return (on.diffuse * burley + F * (1.0 + on.F0 * on.scatter) * (k * k * 0.5 / smith)) * (NdotL * strength / PI);
}

// Lamps here have no size and no pictures.
fn lamp(id: u32, spot: bool, P: vec3<f32>, on: Lit) -> vec3<f32> {
    let light = &view_bindings::clustered_lights.data[id];
    let to_light = (*light).position_radius.xyz - P;
    let d2 = dot(to_light, to_light);
    let colour = (*light).color_inverse_square_range;
    let near = d2 * colour.w;
    if near >= 1.0 {
        return vec3(0.0);
    }
    let L = to_light * inverseSqrt(d2);
    let fade = 1.0 - near * near;
    var strength = fade * fade / max(d2, 0.0001);
    if spot {
        let cone = (*light).light_custom_data;
        var facing = vec3(cone.x, sqrt(max(0.0, 1.0 - cone.x * cone.x - cone.y * cone.y)), cone.y);
        if ((*light).flags & mesh_view_types::POINT_LIGHT_FLAGS_SPOT_LIGHT_Y_NEGATIVE) != 0u {
            facing.y = -facing.y;
        }
        let edge = saturate(-dot(facing, L) * cone.z + cone.w);
        strength *= edge * edge;
    }
    if strength <= 0.0 {
        return vec3(0.0);
    }
    return shine(L, strength, on) * colour.rgb;
}

fn ripple(p: vec2<f32>, t: f32, fine: f32) -> vec2<f32> {
    var slope = vec2(0.0);
    let waves = array(
        vec4(0.8, 0.6, 0.7, 1.1),
        vec4(-0.45, 0.89, 1.3, 1.6),
        vec4(0.96, -0.28, 2.3, 2.2),
        vec4(-0.7, -0.71, 3.7, 2.9),
    );
    let q = p + 2.0 * sin(p.yx * vec2(0.13, 0.17) + t * 0.2);
    for (var i = 0u; i < 4u; i++) {
        let w = waves[i];
        let a = select(0.08, 0.08 * fine, i >= 2u);
        slope += w.xy * (a * cos(dot(w.xy, q) * w.z + t * w.w));
    }
    return slope;
}

@fragment
fn fragment(in: VertexOutput, @builtin(front_facing) is_front: bool) -> FragmentOutput {
    var out: FragmentOutput;

@if(VISIBILITY_RANGE_DITHER)
    visibility_range_dither(in.position, in.visibility_range_dither);

    let flags = in.surface_ids.x;
    let slot = in.surface_ids.y & 0xffffu;
    let tag = in.surface_ids.w;
@if(BINDLESS)
    let material_flags = flags;
@else
    let material_flags = pbr_bindings::material.flags;
    let to_eye = view.world_position.xyz - in.world_position.xyz;
    let far = length(to_eye);
    let double_sided = (flags & pbr_types::STANDARD_MATERIAL_FLAGS_DOUBLE_SIDED_BIT) != 0u;
    let front = is_front == ((flags & SURFACE_UPRIGHT) != 0u);
    let world_normal = pbr_functions::prepare_world_normal(in.world_normal, double_sided, front);
    let view_z = dot(vec4(
        view.view_from_world[0].z,
        view.view_from_world[1].z,
        view.view_from_world[2].z,
        view.view_from_world[3].z
    ), in.world_position);

    // First, to keep few registers in use.
    let sun = &view_bindings::lights.directional_lights[0];
    var shadow = 1.0;
    if (flags & (SURFACE_SHADOWED | pbr_types::STANDARD_MATERIAL_FLAGS_UNLIT_BIT)) == SURFACE_SHADOWED
            && ((*sun).flags & mesh_view_types::DIRECTIONAL_LIGHT_FLAGS_SHADOWS_ENABLED_BIT) != 0u {
        shadow = 0.0;
        if OTHER_NORMAL || dot(world_normal, (*sun).direction_to_light) > 0.0 {
            shadow = shadows::fetch_directional_shadow(
                0u, in.world_position, world_normal, view_z, in.position.xy
            );
        }
    }

@if(VERTEX_COLORS)
    var base = in.color;
@else
    var base = in.surface_base;

@if(VERTEX_UVS_A)
    let uv = in.uv;
@elif(VERTEX_UVS)
    let uv = in.uv_b;

@if(VERTEX_UVS) {
    if (material_flags & pbr_types::STANDARD_MATERIAL_FLAGS_BASE_COLOR_TEXTURE_BIT) != 0u {
@if(BINDLESS)
        base *= textureSampleBias(
            bindless_textures_2d[in.surface_ids.z & 0xffffu],
            bindless_samplers_filtering[in.surface_ids.z >> 16u],
            uv,
            view.mip_bias
        );
@else
        base *= textureSampleBias(
            pbr_bindings::base_color_texture, pbr_bindings::base_color_sampler, uv, view.mip_bias
        );
    }
}

    if (tag >> 24u) == 4u {
        base.a *= f32(tag & 0xffffu) / 65535.0;
    }
@if(VERTEX_COLORS) {
    if (tag >> 24u) == 3u {
        let c = unpack4x8unorm(tag).rgb;
        let tint = select(pow((c + 0.055) / 1.055, vec3(2.4)), c / 12.92, c <= vec3(0.04045));
        base = vec4(mix(tint * in.color.rgb, base.rgb, base.a), 1.0);
    }
}

    base = pbr_functions::alpha_discard(flags, in.surface_look.w, base);

@if(BLEND_ALPHA || BLEND_PREMULTIPLIED_ALPHA) {
    let blend = flags & pbr_types::STANDARD_MATERIAL_FLAGS_ALPHA_MODE_RESERVED_BITS;
    if base.a <= 0.0
        && (blend == pbr_types::STANDARD_MATERIAL_FLAGS_ALPHA_MODE_BLEND
            || blend == pbr_types::STANDARD_MATERIAL_FLAGS_ALPHA_MODE_ADD) {
        discard;
    }
}

    var relief = 0.0;
    var dh = vec2(0.0);
    var dp1 = vec3(0.0);
    var dp2 = vec3(0.0);
@if(VERTEX_UVS_A) {
    // Browsers want the condition from a uniform.
@if(BINDLESS)
    let depth = unpack2x16float(in.surface_ids.y).y;
@else
    let depth = select(
        0.0,
        pbr_bindings::material.parallax_depth_scale,
        pbr_bindings::material.max_parallax_layer_count == 0.0,
    );
    if depth != 0.0 && (material_flags & pbr_types::STANDARD_MATERIAL_FLAGS_BASE_COLOR_TEXTURE_BIT) != 0u {
        let texel = max(fwidth(uv).x, fwidth(uv).y);
        let lum = dot(base.rgb, vec3(0.2126, 0.7152, 0.0722));
        let h = log2(max(lum, 1e-4));
        dh = vec2(dpdxFine(h), dpdyFine(h));
        dp1 = dpdx(in.world_position.xyz);
        dp2 = dpdy(in.world_position.xyz);
        let fade = 1.0 - smoothstep(3.0 / 256.0, 12.0 / 256.0, texel);
        relief = select(0.0, depth * fade, lum > 1e-3);
    }
}

    var colour = base.rgb;

    if (material_flags & pbr_types::STANDARD_MATERIAL_FLAGS_UNLIT_BIT) == 0u {
        let orthographic = view.clip_from_view[3].w == 1.0;
        var V = to_eye / far;
        if orthographic {
            V = normalize(vec3(view.clip_from_world[0].z, view.clip_from_world[1].z, view.clip_from_world[2].z));
        }

@if(LOAD_PREPASS_NORMALS)
        var N = prepass_utils::prepass_normal(in.position, 0u);
@else
        var N = normalize(world_normal);
@if(!LOAD_PREPASS_NORMALS && VERTEX_UVS && VERTEX_TANGENTS && STANDARD_MATERIAL_NORMAL_MAP) {
@if(BINDLESS)
        let bumps = textureSampleBias(
            bindless_textures_2d[material_indices[slot].normal_map_texture],
            bindless_samplers_filtering[material_indices[slot].normal_map_sampler],
            uv,
            view.mip_bias
        ).rgb;
@else
        let bumps = textureSampleBias(
            pbr_bindings::normal_map_texture, pbr_bindings::normal_map_sampler, uv, view.mip_bias
        ).rgb;
        N = pbr_functions::apply_normal_mapping(
            flags,
            pbr_functions::calculate_tbn_mikktspace(world_normal, in.world_tangent),
            double_sided,
            front,
            bumps,
        );
}
        if relief != 0.0 {
            let a = cross(dp2, N);
            let b = cross(N, dp1);
            let det = dot(dp1, a);
            let inv = select(0.0, 1.0 / det, abs(det) > 1e-12);
            N = normalize(N - (a * dh.x + b * dh.y) * (inv * relief * 0.5));
        }

        var metallic = in.surface_look.x;
        var rough = in.surface_look.y;
@if(VERTEX_UVS) {
        if (material_flags & pbr_types::STANDARD_MATERIAL_FLAGS_METALLIC_ROUGHNESS_TEXTURE_BIT) != 0u {
@if(BINDLESS)
            let mr = textureSampleBias(
                bindless_textures_2d[material_indices[slot].metallic_roughness_texture],
                bindless_samplers_filtering[material_indices[slot].metallic_roughness_sampler],
                uv,
                view.mip_bias
            );
@else
            let mr = textureSampleBias(
                pbr_bindings::metallic_roughness_texture,
                pbr_bindings::metallic_roughness_sampler,
                uv,
                view.mip_bias
            );
            rough *= mr.g;
            metallic *= mr.b;
        }
}

        if (tag >> 24u) == 2u && N.y > 0.5 {
            let fine = 1.0 / (1.0 + far * 0.03);
            let speed = f32(tag & 0xfffu) / 400.0;
            let slope = ripple(in.world_position.xz, globals.time * speed, fine) / (1.0 + far * 0.008);
            N = normalize(N - vec3(slope.x, 0.0, slope.y));
            rough = mix(0.2, rough, fine);
            let edge = 1.0 - max(dot(N, V), 0.0);
            let edge2 = edge * edge;
            base.a = mix(base.a, 1.0, edge2 * edge2 * edge * 0.85);
        }

        let roughness = lighting::perceptualRoughnessToRoughness(rough);
        let NdotV = max(dot(N, V), 0.0001);
        let F0_dielectric = vec3(in.surface_look.z);
        let F0 = mix(F0_dielectric, base.rgb, metallic);
        let F_ab = lighting::F_AB(rough, NdotV);
        let F90 = saturate(dot(F0, vec3(50.0 * 0.33)));
        let diffuse_colour = base.rgb * (1.0 - metallic);

        var diffuse_occlusion = vec3(1.0);
        var specular_occlusion = 1.0;
@if(SCREEN_SPACE_AMBIENT_OCCLUSION) {
        let ssao = 1.0 - textureLoad(
            screen_space_ambient_occlusion_texture, vec2<i32>(in.position.xy - view.viewport.xy), 0i
        ).r;
        diffuse_occlusion = min(diffuse_occlusion, ssao_multibounce(ssao, base.rgb));
        specular_occlusion = saturate(pow(NdotV + ssao, exp2(-16.0 * roughness - 1.0)) - 1.0 + ssao);
}

        let around = lighting::EnvBRDFApprox(diffuse_colour, vec2(0.4524, 0.00005))
            + lighting::EnvBRDFApprox(F0, F_ab) * F90;
        var light = around * view_bindings::lights.ambient_color.rgb * diffuse_occlusion;

@if(ENVIRONMENT_MAP) {
        let sky = view_bindings::light_probes.intensity_for_view;
        if view_bindings::light_probes.view_cubemap_index >= 0 && sky > 0.0 {
            let smoothness = saturate(1.0 - roughness);
            var dir = mix(N, reflect(-V, N), smoothness * (sqrt(smoothness) + roughness));
            dir.z = -dir.z;
@if(MULTIPLE_LIGHT_PROBES_IN_ARRAY)
            let seen = textureSampleLevel(
                view_bindings::specular_environment_maps[view_bindings::light_probes.view_cubemap_index],
                view_bindings::environment_map_sampler,
                dir,
                0.0
            ).rgb;
@else
            let seen = textureSampleLevel(
                view_bindings::specular_environment_map, view_bindings::environment_map_sampler, dir, 0.0
            ).rgb;
            light += (F0 * F_ab.x + F_ab.y) * F90 * seen * (sky * specular_occlusion);
        }
}

        var on: Lit;
        on.N = N;
        on.V = V;
        on.diffuse = diffuse_colour;
        on.F0 = F0;
        on.scatter = 1.0 / (F_ab.x + F_ab.y) - 1.0;
        on.NdotV = NdotV;
        on.roughness = roughness;

        let suns = view_bindings::lights.n_directional_lights;
        if suns > 0u && shadow > 0.0 {
            light += shine((*sun).direction_to_light, shadow, on) * (*sun).color.rgb;
        }
        if suns > 1u {
            let fill = &view_bindings::lights.directional_lights[min(1u, u32(constants::MAX_DIRECTIONAL_LIGHTS) - 1u)];
            light += shine((*fill).direction_to_light, 1.0, on) * (*fill).color.rgb;
        }

        if (view_bindings::lights.ambient_light_flags & mesh_view_types::AMBIENT_LIGHT_FLAGS_LAMPS_BIT) != 0u {
            let cluster = clustering::view_fragment_cluster_index(in.position.xy, view_z, orthographic);
            let ranges = clustering::unpack_clusterable_object_index_ranges(cluster);
            let spots = ranges.first_spot_light_index_offset;
            for (var i = ranges.first_point_light_index_offset; i < ranges.first_rect_light_index_offset; i += 1u) {
                let id = clustering::get_clusterable_object_id(i);
                var lit = lamp(id, i >= spots, in.world_position.xyz, on);
@if(SHADOW_FILTER_METHOD_GAUSSIAN) {
                let source = &view_bindings::clustered_lights.data[id];
                if (flags & SURFACE_SHADOWED) != 0u
                    && ((*source).flags & mesh_view_types::POINT_LIGHT_FLAGS_SHADOWS_ENABLED_BIT) != 0u
                    && any(lit > vec3(0.0)) {
                    if i < spots {
                        lit *= shadows::fetch_point_shadow(id, in.world_position, world_normal, in.position.xy);
                    } else {
                        lit *= shadows::fetch_spot_shadow(
                            id, in.world_position, world_normal, (*source).shadow_map_near_z, in.position.xy
                        );
                    }
                }
}
                light += lit;
            }
        }

        colour = view.exposure * light;
        if (flags & SURFACE_GLOWS) != 0u {
@if(BINDLESS)
            let emissive = pbr_bindings::material_array[material_indices[slot].material].emissive;
@else
            let emissive = pbr_bindings::material.emissive;
            colour += emissive.rgb * (base.a * mix(1.0, view.exposure, emissive.a));
        }
    }

@if(DISTANCE_FOG) {
    if (flags & pbr_types::STANDARD_MATERIAL_FLAGS_FOG_ENABLED_BIT) != 0u {
        let fog = &view_bindings::fog;
        var clear = 1.0;
        if (*fog).mode == mesh_view_types::FOG_MODE_LINEAR {
            clear = saturate(((*fog).be.y - far) / ((*fog).be.y - (*fog).be.x));
        } else if (*fog).mode == mesh_view_types::FOG_MODE_EXPONENTIAL {
            clear = exp(-far * (*fog).be.x);
        } else if (*fog).mode == mesh_view_types::FOG_MODE_EXPONENTIAL_SQUARED {
            let d = far * (*fog).be.x;
            clear = exp(-d * d);
        }
        var air = (*fog).base_color.rgb;
        // The air glows round the sun when the place's Atmosphere has Glare.
        let glare = (*fog).directional_light_color;
        if glare.a > 0.0 {
            for (var i = 0u; i < view_bindings::lights.n_directional_lights; i = i + 1u) {
                let sun = &view_bindings::lights.directional_lights[i];
                let towards = max(dot(-to_eye / far, (*sun).direction_to_light), 0.0);
                air += glare.rgb * (*sun).color.rgb
                    * (glare.a * view.exposure * pow(towards, (*fog).directional_light_exponent));
            }
        }
        colour = mix(colour, air, (*fog).base_color.a * (1.0 - clear));
    }
}

@if(TONEMAP_IN_SHADER) {
    colour = tone_mapping(vec4(colour, 1.0), view.color_grading).rgb;
@if(DEBAND_DITHER)
    colour = max(colour + 2.2 * screen_space_dither(in.position.xy) * sqrt(colour), vec3(0.0));
}

    out.color = vec4(colour, base.a);
@if(PREMULTIPLY_ALPHA)
    out.color = pbr_functions::premultiply_alpha(flags, out.color);
    return out;
}
