//! Highlights drawn over everything (a Highlight's DepthMode AlwaysOnTop,
//! its default): an unlit colour whose depth is squeezed in front of the
//! whole world, so walls never hide it, while its own pieces still sort
//! among themselves. The fill writes that depth and is drawn first, so the
//! outline (the inside of a bigger copy) only shows around the edge.

use bevy::asset::uuid_handle;
use bevy::mesh::MeshVertexBufferLayoutRef;
use bevy::pbr::{MaterialPipeline, MaterialPipelineKey};
use bevy::prelude::*;
use bevy::render::render_resource::{
    AsBindGroup, Face, RenderPipelineDescriptor, SpecializedMeshPipelineError,
};
use bevy::shader::{Shader, ShaderRef};

// The shader names the materials' bind group by number.
const _: () = assert!(bevy::pbr::MATERIAL_BIND_GROUP_INDEX == 3);

const SHADER: Handle<Shader> = uuid_handle!("5c0f3a8e-2b6d-4e1f-9a7c-3d8b1e6f4a20");

/// Draws the depth in front of the world: the window depth (1 near the
/// camera, 0 far away) squeezed into the last thousandth before the camera.
const SOURCE: &str = r#"
@group(3) @binding(0) var<uniform> paint: vec4<f32>;

struct Painted {
    @location(0) color: vec4<f32>,
    @builtin(frag_depth) depth: f32,
}

@fragment
fn fragment(@builtin(position) position: vec4<f32>) -> Painted {
    var out: Painted;
    out.color = paint;
    out.depth = 0.999 + position.z * 0.001;
    return out;
}
"#;

pub(crate) struct OnTopPlugin;

impl Plugin for OnTopPlugin {
    fn build(&self, app: &mut App) {
        // Tests run the engine with no renderer; there's nothing to draw then.
        if app.world().get_resource::<Assets<Shader>>().is_none() {
            return;
        }
        let _ = app
            .world_mut()
            .resource_mut::<Assets<Shader>>()
            .insert(&SHADER, Shader::from_wgsl(SOURCE, "playlibre/on_top.wgsl"));
        app.add_plugins(MaterialPlugin::<OnTopMaterial>::default());
    }
}

/// A highlight's fill or outline, drawn on top of the world.
#[derive(Asset, TypePath, AsBindGroup, Debug, Clone)]
#[bind_group_data(OnTopKey)]
pub(crate) struct OnTopMaterial {
    /// The colour and how see-through it is, in linear light.
    #[uniform(0)]
    pub paint: LinearRgba,
    /// The outline: the inside faces of a bigger copy, drawn after the fill.
    pub outline: bool,
}

#[repr(C)]
#[derive(Eq, PartialEq, Hash, Copy, Clone)]
pub(crate) struct OnTopKey {
    outline: bool,
}

impl From<&OnTopMaterial> for OnTopKey {
    fn from(material: &OnTopMaterial) -> Self {
        Self { outline: material.outline }
    }
}

impl Material for OnTopMaterial {
    fn fragment_shader() -> ShaderRef {
        ShaderRef::Handle(SHADER)
    }

    fn alpha_mode(&self) -> AlphaMode {
        AlphaMode::Blend
    }

    /// Fills sort as far away and outlines as near, so every fill is drawn
    /// (and its depth written) before any outline.
    fn depth_bias(&self) -> f32 {
        if self.outline { 1.0e6 } else { -1.0e6 }
    }

    fn enable_prepass() -> bool {
        false
    }

    fn enable_shadows() -> bool {
        false
    }

    fn specialize(
        _pipeline: &MaterialPipeline,
        descriptor: &mut RenderPipelineDescriptor,
        _layout: &MeshVertexBufferLayoutRef,
        key: MaterialPipelineKey<Self>,
    ) -> Result<(), SpecializedMeshPipelineError> {
        let outline = key.bind_group_data.outline;
        if let Some(depth) = descriptor.depth_stencil.as_mut() {
            // The fill keeps the outline from showing through it.
            depth.depth_write_enabled = Some(!outline);
        }
        descriptor.primitive.cull_mode = Some(if outline { Face::Front } else { Face::Back });
        Ok(())
    }
}
