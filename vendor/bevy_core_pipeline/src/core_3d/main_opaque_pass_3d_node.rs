use crate::{
    core_3d::{KeepDepth, OneMainPass, Opaque3d, Transparent3d},
    oit::OrderIndependentTransparencySettings,
    prepass::DepthPrepass,
    skybox::{SkyboxBindGroup, SkyboxPipelineId},
};
use bevy_camera::{MainPassResolutionOverride, Viewport};
use bevy_ecs::prelude::*;
use bevy_log::error;
#[cfg(feature = "trace")]
use bevy_log::info_span;
use bevy_render::{
    camera::ExtractedCamera,
    diagnostic::RecordDiagnostics,
    render_phase::{ViewBinnedRenderPhases, ViewSortedRenderPhases},
    render_resource::{PipelineCache, RenderPassDescriptor, StoreOp, TextureUsages},
    renderer::{RenderContext, ViewQuery},
    view::{ExtractedView, ViewDepthStencilTexture, ViewTarget, ViewUniformOffset},
};

use super::AlphaMask3d;

pub fn main_opaque_pass_3d(
    world: &World,
    view: ViewQuery<(
        &ExtractedCamera,
        &ExtractedView,
        &ViewTarget,
        &ViewDepthStencilTexture,
        Option<&SkyboxPipelineId>,
        Option<&SkyboxBindGroup>,
        &ViewUniformOffset,
        Option<&MainPassResolutionOverride>,
        Has<OneMainPass>,
        Has<OrderIndependentTransparencySettings>,
        (Has<KeepDepth>, Has<DepthPrepass>),
    )>,
    opaque_phases: Res<ViewBinnedRenderPhases<Opaque3d>>,
    alpha_mask_phases: Res<ViewBinnedRenderPhases<AlphaMask3d>>,
    transparent_phases: Res<ViewSortedRenderPhases<Transparent3d>>,
    pipeline_cache: Res<PipelineCache>,
    mut ctx: RenderContext,
) {
    let view_entity = view.entity();

    let (
        camera,
        extracted_view,
        target,
        depth,
        skybox_pipeline,
        skybox_bind_group,
        view_uniform_offset,
        resolution_override,
        one_pass,
        has_oit,
        (keep_depth, prepass),
    ) = view.into_inner();

    let (Some(opaque_phase), Some(alpha_mask_phase)) = (
        opaque_phases.get(&extracted_view.retained_view_entity),
        alpha_mask_phases.get(&extracted_view.retained_view_entity),
    ) else {
        return;
    };

    #[cfg(feature = "trace")]
    let _main_opaque_pass_3d_span = info_span!("main_opaque_pass_3d").entered();

    let diagnostics = ctx.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();

    let together = one_pass && !has_oit;
    let mut color = target.get_color_attachment();
    if together && color.resolve_target.is_some() {
        color.ops.store = StoreOp::Discard;
    }
    let color_attachments = [Some(color)];
    let usage = depth.texture().usage() - TextureUsages::TRANSIENT_ATTACHMENT;
    let depth_used_later =
        !together || keep_depth || prepass || usage != TextureUsages::RENDER_ATTACHMENT;
    let depth_stencil_attachment = Some(depth.get_attachment(if depth_used_later {
        StoreOp::Store
    } else {
        StoreOp::Discard
    }));

    let time_span = diagnostics.time_span(ctx.command_encoder(), "main_opaque_pass_3d");
    let mut render_pass = ctx.begin_tracked_render_pass(RenderPassDescriptor {
        label: Some("main_opaque_pass_3d"),
        color_attachments: &color_attachments,
        depth_stencil_attachment,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });

    if let Some(viewport) =
        Viewport::from_viewport_and_override(camera.viewport.as_ref(), resolution_override)
    {
        render_pass.set_camera_viewport(&viewport);
    }

    if !opaque_phase.is_empty() {
        #[cfg(feature = "trace")]
        let _opaque_main_pass_3d_span = info_span!("opaque_main_pass_3d").entered();
        if let Err(err) = opaque_phase.render_spread(&mut render_pass, world, view_entity) {
            error!("Error encountered while rendering the opaque phase {err:?}");
        }
    }

    if !alpha_mask_phase.is_empty() {
        #[cfg(feature = "trace")]
        let _alpha_mask_main_pass_3d_span = info_span!("alpha_mask_main_pass_3d").entered();
        if let Err(err) = alpha_mask_phase.render_spread(&mut render_pass, world, view_entity) {
            error!("Error encountered while rendering the alpha mask phase {err:?}");
        }
    }

    if let (Some(skybox_pipeline), Some(SkyboxBindGroup(skybox_bind_group))) =
        (skybox_pipeline, skybox_bind_group)
        && let Some(pipeline) = pipeline_cache.get_render_pipeline(skybox_pipeline.0)
    {
        render_pass.set_render_pipeline(pipeline);
        render_pass.set_bind_group(
            0,
            &skybox_bind_group.0,
            &[view_uniform_offset.offset, skybox_bind_group.1],
        );
        render_pass.draw(0..3, 0..1);
    }

    if together
        && let Some(transparent_phase) =
            transparent_phases.get(&extracted_view.retained_view_entity)
        && !transparent_phase.items.is_empty()
        && let Err(err) = transparent_phase.render(&mut render_pass, world, view_entity)
    {
        error!("Error encountered while rendering the transparent phase {err:?}");
    }

    drop(render_pass);
    time_span.end(ctx.command_encoder());
}
