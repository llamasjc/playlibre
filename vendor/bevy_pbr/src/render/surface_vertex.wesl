import package::render::{
    pbr_bindings,
    pbr_types,
    mesh_bindings::mesh,
    mesh_types::{MESH_FLAGS_SHADOW_RECEIVER_BIT, MESH_FLAGS_SIGN_DETERMINANT_MODEL_3X3_BIT},
    mesh_view_bindings::globals,
};
@if(BINDLESS)
import package::render::pbr_bindings::material_indices;

// Free bits of the material's flags.
const SURFACE_SHADOWED: u32 = 1u << 24u;
const SURFACE_UPRIGHT: u32 = 1u << 25u;
const SURFACE_GLOWS: u32 = 1u << 26u;

struct Surface {
    base: vec4<f32>,
    /// Metallic, roughness, F0 and the alpha cutoff.
    look: vec4<f32>,
    /// Flags, material slot (low half) with its relief, the picture (low
    /// half) with its sampler, and the mesh's tag.
    ids: vec4<u32>,
}

fn face_size(instance: u32, normal: vec3<f32>) -> vec2<f32> {
    let rows = mesh[instance].world_from_local;
    let size = sqrt(rows[0].xyz * rows[0].xyz + rows[1].xyz * rows[1].xyz + rows[2].xyz * rows[2].xyz);
    let facing = abs(normal.x * rows[0].xyz + normal.y * rows[1].xyz + normal.z * rows[2].xyz) / size;
    if facing.x > 0.9 {
        return size.zy;
    }
    return vec2(size.x, length(size.yz * step(vec2(0.01), facing.zy)));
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

fn surface_uv(instance: u32, uv: vec2<f32>, normal: vec3<f32>) -> vec2<f32> {
    let slot = mesh[instance].material_and_lightmap_bind_group_slot & 0xffffu;
@if(BINDLESS)
    let transform = pbr_bindings::material_array[material_indices[slot].material].uv_transform;
@else
    let transform = pbr_bindings::material.uv_transform;
    let placed = (transform * vec3(uv + drift(mesh[instance].tag), 1.0)).xy;
    if transform[0].x < 0.0 {
        return placed * -face_size(instance, normal);
    }
    return placed;
}

fn surface(instance: u32) -> Surface {
    var out: Surface;
    let mesh_flags = mesh[instance].flags;
    let slot = mesh[instance].material_and_lightmap_bind_group_slot & 0xffffu;
@if(BINDLESS)
    let m = &pbr_bindings::material_array[material_indices[slot].material];
@else
    let m = &pbr_bindings::material;

    out.base = (*m).base_color;
    let tag = mesh[instance].tag;
    if (tag >> 24u) == 1u {
        let c = unpack4x8unorm(tag).rgb;
        let tint = select(pow((c + 0.055) / 1.055, vec3(2.4)), c / 12.92, c <= vec3(0.04045));
        out.base = vec4(out.base.rgb * tint, out.base.a);
    }

    let reflectance = (*m).reflectance.x;

    var flags = (*m).flags;
    flags |= select(0u, SURFACE_SHADOWED, (mesh_flags & MESH_FLAGS_SHADOW_RECEIVER_BIT) != 0u);
    flags |= select(0u, SURFACE_UPRIGHT, (mesh_flags & MESH_FLAGS_SIGN_DETERMINANT_MODEL_3X3_BIT) != 0u);
    flags |= select(0u, SURFACE_GLOWS, any((*m).emissive.rgb != vec3(0.0)));
@if(BINDLESS)
    let picture = material_indices[slot].base_color_texture | (material_indices[slot].base_color_sampler << 16u);
@else
    let picture = 0u;
    out.look = vec4(
        (*m).metallic, (*m).perceptual_roughness, 0.16 * reflectance * reflectance, (*m).alpha_cutoff
    );
    let relief = select(0.0, (*m).parallax_depth_scale, (*m).max_parallax_layer_count == 0.0);
    out.ids = vec4(flags, slot | (pack2x16float(vec2(0.0, relief)) & 0xffff0000u), picture, tag);
    return out;
}
