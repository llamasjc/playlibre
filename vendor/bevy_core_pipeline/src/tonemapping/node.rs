use crate::tonemapping::{
    bloom_in_tonemapping, TonemappingBloom, TonemappingBloomTexture, TonemappingLuts,
    TonemappingPipeline, TonemappingToOutput, ViewTonemappingPipeline,
};

use bevy_camera::{ClearColor, ClearColorConfig};
use bevy_ecs::prelude::*;
use bevy_render::{
    camera::ExtractedCamera,
    diagnostic::RecordDiagnostics,
    render_asset::RenderAssets,
    render_resource::{
        BindGroup, BindGroupEntries, Buffer, BufferId, BufferInitDescriptor, BufferUsages, LoadOp,
        Operations, PipelineCache, RenderPassColorAttachment, RenderPassDescriptor, StoreOp,
        TextureViewId,
    },
    renderer::{RenderContext, ViewQuery},
    texture::{FallbackImage, FallbackImageZero, GpuImage},
    view::{ViewTarget, ViewUniformOffset, ViewUniforms},
};

use super::{get_lut_bindings, Tonemapping};

/// Cached bind group state for tonemapping.
#[derive(Default)]
pub struct TonemappingBindGroupCache {
    cached: Option<(BufferId, TextureViewId, TextureViewId, BindGroup)>,
    last_tonemapping: Option<Tonemapping>,
    bloom: Option<(TonemappingBloom, TextureViewId, Buffer)>,
}

pub fn tonemapping(
    view: ViewQuery<(
        &ExtractedCamera,
        &ViewUniformOffset,
        &ViewTarget,
        &ViewTonemappingPipeline,
        &Tonemapping,
        Option<&TonemappingBloom>,
        Option<&TonemappingBloomTexture>,
        Option<&TonemappingToOutput>,
    )>,
    clear_color: Res<ClearColor>,
    pipeline_cache: Res<PipelineCache>,
    tonemapping_pipeline: Res<TonemappingPipeline>,
    gpu_images: Res<RenderAssets<GpuImage>>,
    fallback_image: Res<FallbackImage>,
    fallback_zero: Res<FallbackImageZero>,
    view_uniforms: Res<ViewUniforms>,
    tonemapping_luts: Res<TonemappingLuts>,
    mut cache: Local<TonemappingBindGroupCache>,
    mut ctx: RenderContext,
) {
    let (
        camera,
        view_uniform_offset,
        target,
        view_tonemapping_pipeline,
        tonemapping,
        bloom,
        bloom_texture,
        to_output,
    ) = view.into_inner();

    if !tonemapping.is_enabled() {
        return;
    }

    if !camera.hdr {
        return;
    }

    let Some(pipeline) = pipeline_cache.get_render_pipeline(view_tonemapping_pipeline.0) else {
        return;
    };

    let view_uniforms_buffer = &view_uniforms.uniforms;
    let view_uniforms_id = view_uniforms_buffer.buffer().unwrap().id();

    let output = to_output.and_then(|to| {
        target.out_texture_color_attachment(
            match to.0 {
                ClearColorConfig::Default => Some(clear_color.0),
                ClearColorConfig::Custom(color) => Some(color),
                ClearColorConfig::None => None,
            }
            .map(Into::into),
        )
    });
    let (source, attachment) = match output {
        Some(output) => (target.main_texture_view(), output),
        None => {
            let post_process = target.post_process_write();
            let attachment = RenderPassColorAttachment {
                view: post_process.destination,
                depth_slice: None,
                resolve_target: None,
                ops: Operations {
                    load: LoadOp::Clear(Default::default()), // TODO shouldn't need to be cleared
                    store: StoreOp::Store,
                },
            };
            (post_process.source, attachment)
        }
    };

    let cache = &mut *cache;
    let mut tonemapping_changed = cache.last_tonemapping != Some(*tonemapping);
    if tonemapping_changed {
        cache.last_tonemapping = Some(*tonemapping);
    }

    let bloom = bloom.filter(|_| bloom_in_tonemapping(bloom, Some(tonemapping)));
    let bloom_view = bloom.map(|_| {
        bloom_texture.map_or(&fallback_zero.texture_view, |t| &t.0)
    });
    let bloom_key = bloom.zip(bloom_view).map(|(b, v)| (*b, v.id()));
    if cache.bloom.as_ref().map(|(b, v, _)| (*b, *v)) != bloom_key {
        tonemapping_changed = true;
        cache.bloom = bloom.zip(bloom_view).map(|(b, v)| {
            let values = [b.blend, 0.0, 0.0, 0.0];
            let buffer = ctx.render_device().create_buffer_with_data(&BufferInitDescriptor {
                label: Some("tonemapping_bloom"),
                contents: &values.map(f32::to_le_bytes).concat(),
                usage: BufferUsages::UNIFORM,
            });
            (*b, v.id(), buffer)
        });
    }

    let bind_group = match &mut cache.cached {
        Some((buffer_id, texture_id, lut_id, bind_group))
            if view_uniforms_id == *buffer_id
                && source.id() == *texture_id
                && *lut_id != fallback_image.d3.texture_view.id()
                && !tonemapping_changed =>
        {
            bind_group
        }
        cached => {
            let lut_bindings =
                get_lut_bindings(&gpu_images, &tonemapping_luts, tonemapping, &fallback_image);

            let bind_group = match (bloom_view, &cache.bloom) {
                (Some(bloom_view), Some((_, _, buffer))) => ctx.render_device().create_bind_group(
                    None,
                    &pipeline_cache.get_bind_group_layout(&tonemapping_pipeline.bloom_bind_group),
                    &BindGroupEntries::sequential((
                        view_uniforms_buffer,
                        source,
                        &tonemapping_pipeline.sampler,
                        lut_bindings.0,
                        lut_bindings.1,
                        bloom_view,
                        &tonemapping_pipeline.bloom_sampler,
                        buffer.as_entire_binding(),
                    )),
                ),
                _ => ctx.render_device().create_bind_group(
                    None,
                    &pipeline_cache.get_bind_group_layout(&tonemapping_pipeline.texture_bind_group),
                    &BindGroupEntries::sequential((
                        view_uniforms_buffer,
                        source,
                        &tonemapping_pipeline.sampler,
                        lut_bindings.0,
                        lut_bindings.1,
                    )),
                ),
            };

            let (_, _, _, bind_group) = cached.insert((
                view_uniforms_id,
                source.id(),
                lut_bindings.0.id(),
                bind_group,
            ));
            bind_group
        }
    };

    let pass_descriptor = RenderPassDescriptor {
        label: Some("tonemapping"),
        color_attachments: &[Some(attachment)],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    };

    let diagnostics = ctx.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();
    let time_span = diagnostics.time_span(ctx.command_encoder(), "tonemapping");

    {
        let mut render_pass = ctx.command_encoder().begin_render_pass(&pass_descriptor);

        if to_output.is_some()
            && let Some(viewport) = &camera.viewport
        {
            let (at, size) = (viewport.physical_position, viewport.physical_size);
            render_pass.set_scissor_rect(at.x, at.y, size.x, size.y);
        }
        render_pass.set_pipeline(pipeline);
        render_pass.set_bind_group(0, bind_group, &[view_uniform_offset.offset]);
        render_pass.draw(0..3, 0..1);
    }

    time_span.end(ctx.command_encoder());
}
