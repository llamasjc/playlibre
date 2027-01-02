//! Edge smoothing and sharpening done while the 3D view is copied to the
//! screen, in place of a full-screen pass for each and one for the copy.

use bevy::anti_alias::{smaa::Smaa, taa::TemporalAntiAliasing};
use bevy::asset::{embedded_asset, load_embedded_asset};
use bevy::camera::CameraOutputMode;
use bevy::core_pipeline::FullscreenShader;
use bevy::core_pipeline::oit::OrderIndependentTransparencySettings;
use bevy::core_pipeline::schedule::{Core3d, Core3dSystems};
use bevy::core_pipeline::tonemapping::{
    Tonemapping, TonemappingSmooth, TonemappingToOutput, prepare_view_tonemapping_pipelines,
};
use bevy::core_pipeline::upscaling::upscaling;
use bevy::post_process::dof::DepthOfField;
use bevy::prelude::*;
use bevy::render::camera::ExtractedCamera;
use bevy::render::diagnostic::RecordDiagnostics;
use bevy::render::extract_component::{ExtractComponent, ExtractComponentPlugin};
use bevy::render::render_resource::binding_types::{sampler, texture_2d};
use bevy::render::render_resource::{
    BindGroup, BindGroupEntries, BindGroupLayoutDescriptor, BindGroupLayoutEntries, CachedRenderPipelineId,
    ColorTargetState, ColorWrites, FilterMode, FragmentState, PipelineCache, RenderPassDescriptor,
    RenderPipelineDescriptor, Sampler, SamplerBindingType, SamplerDescriptor, ShaderStages,
    SpecializedRenderPipeline, SpecializedRenderPipelines, TextureFormat, TextureSampleType, TextureViewId,
};
use bevy::render::renderer::{RenderContext, RenderDevice, ViewQuery};
use bevy::render::view::{ExtractedView, ViewTarget};
use bevy::render::{GpuResourceAppExt, Render, RenderApp, RenderStartup, RenderSystems};
use bevy::shader::Shader;

use crate::colour_filter::ColourFilter;
use crate::sun_rays::SunRays;

#[derive(Component, Debug, Clone, Copy, PartialEq, Eq, Hash, ExtractComponent)]
#[extract_app(RenderApp)]
pub(crate) struct Finish {
    pub smooth: bool,
    /// In hundredths.
    pub sharpness: u8,
    pub denoise: bool,
}

pub(crate) fn build(app: &mut App) {
    embedded_asset!(app, "finish.wesl");
    app.add_plugins(ExtractComponentPlugin::<Finish>::default());
    let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
    render_app
        .init_gpu_resource::<SpecializedRenderPipelines<FinishPipeline>>()
        .add_systems(RenderStartup, init_pipeline)
        .add_systems(
            Render,
            (prepare, straight)
                .chain()
                .in_set(RenderSystems::Prepare)
                .before(prepare_view_tonemapping_pipelines)
                .ambiguous_with_all(),
        )
        .add_systems(
            Render,
            take_over
                .in_set(RenderSystems::Prepare)
                .after(prepare_view_tonemapping_pipelines)
                .ambiguous_with_all(),
        )
        .add_systems(Core3d, finish.after(Core3dSystems::PostProcess).before(upscaling));
}

#[derive(Resource)]
struct FinishPipeline {
    layout: BindGroupLayoutDescriptor,
    sampler: Sampler,
    fullscreen: FullscreenShader,
    shader: Handle<Shader>,
}

fn init_pipeline(
    mut commands: Commands,
    device: Res<RenderDevice>,
    fullscreen: Res<FullscreenShader>,
    assets: Res<AssetServer>,
) {
    let layout = BindGroupLayoutDescriptor::new(
        "finish",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::FRAGMENT,
            (
                texture_2d(TextureSampleType::Float { filterable: true }),
                sampler(SamplerBindingType::Filtering),
            ),
        ),
    );
    let sampler = device.create_sampler(&SamplerDescriptor {
        mag_filter: FilterMode::Linear,
        min_filter: FilterMode::Linear,
        ..default()
    });
    commands.insert_resource(FinishPipeline {
        layout,
        sampler,
        fullscreen: fullscreen.clone(),
        shader: load_embedded_asset!(assets.as_ref(), "finish.wesl"),
    });
}

impl SpecializedRenderPipeline for FinishPipeline {
    type Key = (Finish, TextureFormat);

    fn specialize(&self, (finish, format): Self::Key) -> RenderPipelineDescriptor {
        let mut shader_defs = Vec::new();
        let mut constants = Vec::new();
        if finish.smooth {
            shader_defs.push("SMOOTH".into());
            if cfg!(target_arch = "wasm32") {
                constants.push(("ITERATIONS".into(), 8.0));
                constants.push(("SUBPIXEL_QUALITY".into(), 0.25));
            }
        }
        if finish.sharpness > 0 {
            shader_defs.push("SHARPEN".into());
            constants.push(("SHARPNESS".into(), f64::from(finish.sharpness) / 100.0));
            if finish.denoise {
                shader_defs.push("DENOISE".into());
            }
        }
        RenderPipelineDescriptor {
            label: Some("finish".into()),
            layout: vec![self.layout.clone()],
            vertex: self.fullscreen.to_vertex_state(),
            fragment: Some(FragmentState {
                shader: self.shader.clone(),
                shader_defs,
                constants,
                targets: vec![Some(ColorTargetState { format, blend: None, write_mask: ColorWrites::ALL })],
                ..default()
            }),
            ..default()
        }
    }
}

#[derive(Component)]
struct Finishing {
    pipeline: CachedRenderPipelineId,
    clear: ClearColorConfig,
}

/// Takes over the copy to the screen, once its pipeline is ready.
#[allow(clippy::type_complexity)]
fn prepare(
    mut commands: Commands,
    cache: Res<PipelineCache>,
    mut pipelines: ResMut<SpecializedRenderPipelines<FinishPipeline>>,
    pipeline: Res<FinishPipeline>,
    mut views: Query<(Entity, &Finish, &mut ViewTarget, &mut ExtractedCamera, Option<&Tonemapping>)>,
    later: Query<(), NothingLater>,
) {
    for (entity, finish, mut target, mut camera, tonemapping) in &mut views {
        commands.entity(entity).remove::<(Finishing, TonemappingSmooth)>();
        if !finish.smooth && finish.sharpness == 0 {
            continue;
        }
        if finish.sharpness == 0
            && camera.hdr
            && tonemapping.is_some_and(|t| t.is_enabled())
            && later.contains(entity)
            && camera.sorted_camera_index_for_target == 0
            && matches!(camera.output_mode, CameraOutputMode::Write { blend_state: None, .. })
        {
            target.end_with_tonemapping();
            commands.entity(entity).insert(TonemappingSmooth);
            continue;
        }
        take(&mut commands, &cache, &mut pipelines, &pipeline, entity, finish, &target, &mut camera);
    }
}

#[allow(clippy::type_complexity)]
fn take_over(
    mut commands: Commands,
    cache: Res<PipelineCache>,
    mut pipelines: ResMut<SpecializedRenderPipelines<FinishPipeline>>,
    pipeline: Res<FinishPipeline>,
    mut views: Query<
        (Entity, &Finish, &ViewTarget, &mut ExtractedCamera),
        (With<TonemappingSmooth>, Without<TonemappingToOutput>),
    >,
) {
    for (entity, finish, target, mut camera) in &mut views {
        commands.entity(entity).remove::<TonemappingSmooth>();
        take(&mut commands, &cache, &mut pipelines, &pipeline, entity, finish, target, &mut camera);
    }
}

#[allow(clippy::too_many_arguments)]
fn take(
    commands: &mut Commands,
    cache: &PipelineCache,
    pipelines: &mut SpecializedRenderPipelines<FinishPipeline>,
    pipeline: &FinishPipeline,
    entity: Entity,
    finish: &Finish,
    target: &ViewTarget,
    camera: &mut ExtractedCamera,
) {
    let CameraOutputMode::Write { blend_state: None, clear_color } = camera.output_mode else { return };
    let Some(format) = target.out_texture_view_format() else { return };
    if camera.sorted_camera_index_for_target > 0 {
        return;
    }
    let id = pipelines.specialize(cache, pipeline, (*finish, format));
    if cache.get_render_pipeline(id).is_none() {
        return;
    }
    camera.output_mode = CameraOutputMode::Skip;
    commands.entity(entity).insert(Finishing { pipeline: id, clear: clear_color });
}

type NothingLater = (
    Without<SunRays>,
    Without<ColourFilter>,
    Without<DepthOfField>,
    Without<TemporalAntiAliasing>,
    Without<Smaa>,
    Without<OrderIndependentTransparencySettings>,
);

/// Lets what draws the last of the 3D view draw it to the screen, where nothing reads it after.
#[allow(clippy::type_complexity)]
fn straight(
    clear: Res<ClearColor>,
    mut views: Query<
        (&Finish, &mut ViewTarget, &ExtractedView, &mut ExtractedCamera, &Tonemapping),
        NothingLater,
    >,
) {
    for (finish, mut target, view, mut camera, tonemapping) in &mut views {
        if finish.smooth || finish.sharpness > 0 || camera.sorted_camera_index_for_target > 0 {
            continue;
        }
        let CameraOutputMode::Write { blend_state: None, clear_color: ClearColorConfig::Default } =
            camera.output_mode
        else {
            continue;
        };
        if camera.hdr {
            if tonemapping.is_enabled() {
                target.end_with_tonemapping();
            }
        } else if matches!(camera.clear_color, ClearColorConfig::Default)
            && target.out_texture_view_format() == Some(view.target_format)
            && target.draw_to_output(Some(clear.0.into()))
        {
            camera.output_mode = CameraOutputMode::Skip;
        }
    }
}

fn finish(
    view: ViewQuery<(&ViewTarget, &Finishing, &ExtractedCamera)>,
    pipeline: Res<FinishPipeline>,
    cache: Res<PipelineCache>,
    clear: Res<ClearColor>,
    mut kept: Local<Option<(TextureViewId, BindGroup)>>,
    mut ctx: RenderContext,
) {
    let (target, finishing, camera) = view.into_inner();
    let Some(render_pipeline) = cache.get_render_pipeline(finishing.pipeline) else { return };
    let clear = match finishing.clear {
        ClearColorConfig::Default => Some(clear.0),
        ClearColorConfig::Custom(colour) => Some(colour),
        ClearColorConfig::None => None,
    };
    let Some(out) = target.out_texture_color_attachment(clear.map(Into::into)) else { return };
    let source = target.main_texture_view();
    if kept.as_ref().is_none_or(|(id, _)| *id != source.id()) {
        let group = ctx.render_device().create_bind_group(
            Some("finish"),
            &cache.get_bind_group_layout(&pipeline.layout),
            &BindGroupEntries::sequential((source, &pipeline.sampler)),
        );
        *kept = Some((source.id(), group));
    }
    let Some((_, bind_group)) = &*kept else { return };
    let diagnostics = ctx.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();
    let span = diagnostics.time_span(ctx.command_encoder(), "finish");
    {
        let mut pass = ctx.command_encoder().begin_render_pass(&RenderPassDescriptor {
            label: Some("finish"),
            color_attachments: &[Some(out)],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        if let Some(viewport) = &camera.viewport {
            let (at, size) = (viewport.physical_position, viewport.physical_size);
            pass.set_scissor_rect(at.x, at.y, size.x, size.y);
        }
        pass.set_pipeline(render_pipeline);
        pass.set_bind_group(0, bind_group, &[]);
        pass.draw(0..3, 0..1);
    }
    span.end(ctx.command_encoder());
}
