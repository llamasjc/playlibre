import package::{
    render::{
        pbr_types,
        pbr_bindings,
        pbr_functions,
        pbr_lighting as lighting,
        pbr_lighting::LAYER_BASE,
        mesh_bindings::mesh,
        mesh_view_bindings as view_bindings,
        mesh_view_bindings::{view, globals},
        mesh_view_types,
        mesh_types::MESH_FLAGS_SHADOW_RECEIVER_BIT,
        clustered_forward as clustering,
        shadows,
        forward_io::{VertexOutput, FragmentOutput},
    },
    prepass::utils as prepass_utils,
};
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

fn face_size(instance: u32, normal: vec3<f32>) -> vec2<f32> {
    let rows = mesh[instance].world_from_local;
    let size = sqrt(rows[0].xyz * rows[0].xyz + rows[1].xyz * rows[1].xyz + rows[2].xyz * rows[2].xyz);
    let facing = abs(normal.x * rows[0].xyz + normal.y * rows[1].xyz + normal.z * rows[2].xyz) / size;
    if facing.x > 0.9 {
        return size.zy;
    }
    return vec2(size.x, length(size.yz * step(vec2(0.01), facing.zy)));
}

fn pow5(x: f32) -> f32 {
    let x2 = x * x;
    return x2 * x2 * x;
}

// How far the ripples of water have moved (see `water_tag`).
fn drift(tag: u32) -> vec2<f32> {
    if (tag >> 24u) != 2u {
        return vec2(0.0);
    }
    let rate = f32(tag & 0xfffu) * 0.0001;
    let phase = f32((tag >> 12u) & 0xfffu) * (5.0 / 4096.0);
    let x = phase + rate * globals.time;
    return vec2(0.8, 0.6) * (x - 5.0 * floor(x / 5.0));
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

    let mesh_flags = mesh[in.instance_index].flags;
    let slot = mesh[in.instance_index].material_and_lightmap_bind_group_slot & 0xffffu;
@if(BINDLESS)
    let m = &pbr_bindings::material_array[material_indices[slot].material];
@else
    let m = &pbr_bindings::material;
    let flags = (*m).flags;

    let tag = mesh[in.instance_index].tag;
    var base = (*m).base_color;
@if(VERTEX_COLORS)
    base *= in.color;

@if(VERTEX_UVS)
    let uv_transform = (*m).uv_transform;
@if(VERTEX_UVS_A)
    var uv = (uv_transform * vec3(in.uv + drift(tag), 1.0)).xy;
@elif(VERTEX_UVS)
    var uv = (uv_transform * vec3(in.uv_b, 1.0)).xy;

@if(VERTEX_UVS) {
    if (flags & pbr_types::STANDARD_MATERIAL_FLAGS_BASE_COLOR_TEXTURE_BIT) != 0u {
        if uv_transform[0].x < 0.0 {
            uv *= -face_size(in.instance_index, in.world_normal);
        }
@if(BINDLESS)
        base *= textureSampleBias(
            bindless_textures_2d[material_indices[slot].base_color_texture],
            bindless_samplers_filtering[material_indices[slot].base_color_sampler],
            uv,
            view.mip_bias
        );
@else
        base *= textureSampleBias(
            pbr_bindings::base_color_texture, pbr_bindings::base_color_sampler, uv, view.mip_bias
        );
    }
}

    if (tag >> 24u) == 1u {
        let c = unpack4x8unorm(tag).rgb;
        let tint = select(pow((c + 0.055) / 1.055, vec3(2.4)), c / 12.92, c <= vec3(0.04045));
        base = vec4(base.rgb * tint, base.a);
    } else if (tag >> 24u) == 4u {
        base.a *= f32(tag & 0xffffu) / 65535.0;
    }
@if(VERTEX_COLORS) {
    if (tag >> 24u) == 3u {
        let c = unpack4x8unorm(tag).rgb;
        let tint = select(pow((c + 0.055) / 1.055, vec3(2.4)), c / 12.92, c <= vec3(0.04045));
        base = vec4(mix(tint * in.color.rgb, base.rgb, base.a), 1.0);
    }
}

    base = pbr_functions::alpha_discard(flags, (*m).alpha_cutoff, base);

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
    let textured = (flags & pbr_types::STANDARD_MATERIAL_FLAGS_BASE_COLOR_TEXTURE_BIT) != 0u;
    let depth = select(0.0, (*m).parallax_depth_scale, textured && (*m).max_parallax_layer_count == 0.0);
    let texel = max(fwidth(uv).x, fwidth(uv).y);
    let lum = dot(base.rgb, vec3(0.2126, 0.7152, 0.0722));
    let h = log2(max(lum, 1e-4));
    dh = vec2(dpdxFine(h), dpdyFine(h));
    dp1 = dpdx(in.world_position.xyz);
    dp2 = dpdy(in.world_position.xyz);
    let fade = 1.0 - smoothstep(3.0 / 256.0, 12.0 / 256.0, texel);
    relief = select(0.0, depth * fade, lum > 1e-3);
}

    let to_eye = view.world_position.xyz - in.world_position.xyz;
    let far = length(to_eye);
    var colour = base.rgb;

    if (flags & pbr_types::STANDARD_MATERIAL_FLAGS_UNLIT_BIT) == 0u {
        let orthographic = view.clip_from_view[3].w == 1.0;
        var V = to_eye / far;
        if orthographic {
            V = normalize(vec3(view.clip_from_world[0].z, view.clip_from_world[1].z, view.clip_from_world[2].z));
        }

        let double_sided = (flags & pbr_types::STANDARD_MATERIAL_FLAGS_DOUBLE_SIDED_BIT) != 0u;
        let front = pbr_functions::winding_corrected_front_facing(mesh_flags, is_front);
        let world_normal = pbr_functions::prepare_world_normal(in.world_normal, double_sided, front);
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

        var metallic = (*m).metallic;
        var rough = (*m).perceptual_roughness;
@if(VERTEX_UVS) {
        if (flags & pbr_types::STANDARD_MATERIAL_FLAGS_METALLIC_ROUGHNESS_TEXTURE_BIT) != 0u {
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
        let a2 = roughness * roughness;
        let NdotV = max(dot(N, V), 0.0001);
        let reflectance = (*m).reflectance;
        let F0_dielectric = 0.16 * reflectance * reflectance;
        let F0 = mix(F0_dielectric, base.rgb, metallic);
        let F_ab = lighting::F_AB(rough, NdotV);
        let F90 = saturate(dot(F0, vec3(50.0 * 0.33)));
        let diffuse_colour = base.rgb * (1.0 - metallic);

        var diffuse_occlusion = vec3(1.0);
        var specular_occlusion = 1.0;
@if(SCREEN_SPACE_AMBIENT_OCCLUSION) {
        let ssao = textureLoad(
            screen_space_ambient_occlusion_texture, vec2<i32>(in.position.xy - view.viewport.xy), 0i
        ).r;
        diffuse_occlusion = min(diffuse_occlusion, ssao_multibounce(ssao, base.rgb));
        specular_occlusion = saturate(pow(NdotV + ssao, exp2(-16.0 * roughness - 1.0)) - 1.0 + ssao);
}

        let view_z = dot(vec4(
            view.view_from_world[0].z,
            view.view_from_world[1].z,
            view.view_from_world[2].z,
            view.view_from_world[3].z
        ), in.world_position);

        var light = vec3(0.0);
        let view_grazing = pow5(1.0 - NdotV);
        let energy = 1.0 + F0 * (1.0 / (F_ab.x + F_ab.y) - 1.0);
        let shadowed = (mesh_flags & MESH_FLAGS_SHADOW_RECEIVER_BIT) != 0u;
        let suns = view_bindings::lights.n_directional_lights;
        for (var i = 0u; i < suns; i = i + 1u) {
            let sun = &view_bindings::lights.directional_lights[i];
            let L = (*sun).direction_to_light;
            let NdotL = saturate(dot(N, L));
            if NdotL <= 0.0 {
                continue;
            }
            var shadow = 1.0;
            if shadowed && ((*sun).flags & mesh_view_types::DIRECTIONAL_LIGHT_FLAGS_SHADOWS_ENABLED_BIT) != 0u {
                shadow = shadows::fetch_directional_shadow(
                    i, in.world_position, world_normal, view_z, in.position.xy
                );
                if shadow <= 0.0 {
                    continue;
                }
            }
            let H = normalize(L + V);
            let NdotH = saturate(dot(N, H));
            let LdotH = saturate(dot(L, H));

            let f90 = 2.0 * roughness * LdotH * LdotH - 0.5;
            let burley = (1.0 + f90 * pow5(1.0 - NdotL)) * (1.0 + f90 * view_grazing);

            let a = NdotH * roughness;
            let k = roughness / (1.0 - NdotH * NdotH + a * a);
            let smith = NdotL * sqrt((NdotV - a2 * NdotV) * NdotV + a2)
                + NdotV * sqrt((NdotL - a2 * NdotL) * NdotL + a2);
            let F = F0 + (F90 - F0) * pow5(1.0 - LdotH);
            let shine = F * energy * (k * k * 0.5 / smith);

            light += (diffuse_colour * burley + shine) * (*sun).color.rgb * (NdotL * shadow / PI);
        }

        let cluster = clustering::view_fragment_cluster_index(in.position.xy, view_z, orthographic);
        let ranges = clustering::unpack_clusterable_object_index_ranges(cluster);
        let first = ranges.first_point_light_index_offset;
        let spots = ranges.first_spot_light_index_offset;
        let last = ranges.first_rect_light_index_offset;
        if first < last {
            var input: lighting::LightingInput;
            input.layers[LAYER_BASE].NdotV = NdotV;
            input.layers[LAYER_BASE].N = N;
            input.layers[LAYER_BASE].R = reflect(-V, N);
            input.layers[LAYER_BASE].perceptual_roughness = rough;
            input.layers[LAYER_BASE].roughness = roughness;
            input.P = in.world_position.xyz;
            input.V = V;
            input.diffuse_color = diffuse_colour;
            input.metallic = metallic;
            input.F0_dielectric = F0_dielectric;
            input.F0_metallic = base.rgb;
            input.F_ab = F_ab;
            for (var i = first; i < last; i = i + 1u) {
                let id = clustering::get_clusterable_object_id(i);
                let casts = shadowed && (view_bindings::clustered_lights.data[id].flags
                    & mesh_view_types::POINT_LIGHT_FLAGS_SHADOWS_ENABLED_BIT) != 0u;
                var shadow = 1.0;
                if i < spots {
                    if casts {
                        shadow = shadows::fetch_point_shadow(id, in.world_position, world_normal, in.position.xy);
                    }
                    light += lighting::point_light(id, &input, true, true) * shadow;
                } else {
                    if casts {
                        shadow = shadows::fetch_spot_shadow(
                            id,
                            in.world_position,
                            world_normal,
                            view_bindings::clustered_lights.data[id].shadow_map_near_z,
                            in.position.xy,
                        );
                    }
                    light += lighting::spot_light(id, &input, true) * shadow;
                }
            }
        }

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

        let around = lighting::EnvBRDFApprox(diffuse_colour, vec2(0.4524, 0.00005))
            + lighting::EnvBRDFApprox(F0, F_ab) * F90;
        light += around * view_bindings::lights.ambient_color.rgb * diffuse_occlusion;

        let emissive = (*m).emissive;
        colour = view.exposure * light
            + emissive.rgb * (base.a * mix(1.0, view.exposure, emissive.a));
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
