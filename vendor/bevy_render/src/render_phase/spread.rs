use bevy_ecs::prelude::*;
use wgpu::{Features, RenderBundle, RenderBundleDepthStencil, RenderBundleEncoderDescriptor, TextureFormat};

use super::{
    BinnedPhaseItem, BinnedRenderPhase, BinnedRenderPhaseBatchSets, CachedRenderPipelinePhaseItem,
    Draw, DrawError, DrawFunctions, PhaseItem, TrackedRenderPass,
};
use crate::render_resource::PipelineCache;
use crate::renderer::RenderDevice;

const LEAST: usize = 192;

pub(super) fn draw_item<'w, P: PhaseItem>(
    functions: &mut [Box<dyn Draw<P>>],
    world: &'w World,
    pass: &mut TrackedRenderPass<'w>,
    view: Entity,
    item: &P,
) -> Result<(), DrawError> {
    match functions.get_mut(item.draw_function().0 as usize) {
        Some(function) => function.draw(world, pass, view, item),
        None => Ok(()),
    }
}

struct Context {
    colors: Vec<Option<TextureFormat>>,
    depth: Option<TextureFormat>,
    samples: u32,
}

impl<BPI> BinnedRenderPhase<BPI>
where
    BPI: BinnedPhaseItem + CachedRenderPipelinePhaseItem,
{
    pub fn render_spread<'w>(
        &self,
        render_pass: &mut TrackedRenderPass<'w>,
        world: &'w World,
        view: Entity,
    ) -> Result<(), DrawError> {
        #[cfg(target_arch = "wasm32")]
        return self.render(render_pass, world, view);
        #[cfg(not(target_arch = "wasm32"))]
        self.spread(render_pass, world, view)
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn spread<'w>(
        &self,
        render_pass: &mut TrackedRenderPass<'w>,
        world: &'w World,
        view: Entity,
    ) -> Result<(), DrawError> {
        let device = world.resource::<RenderDevice>();
        let counted = matches!(self.batch_sets, BinnedRenderPhaseBatchSets::MultidrawIndirect(_))
            && device.features().contains(Features::MULTI_DRAW_INDIRECT_COUNT);
        let threads = bevy_tasks::ComputeTaskPool::get().thread_num() + 1;
        if counted || threads < 2 || render_pass.is_bundle() {
            return self.render(render_pass, world, view);
        }
        let mut items = Vec::new();
        self.each_item(world, &mut |item| {
            items.push(item);
            Ok(())
        })?;
        let draw_functions = world.resource::<DrawFunctions<BPI>>();
        let mut draw_functions = draw_functions.write();
        draw_functions.prepare(world);
        let pieces = (items.len() / LEAST)
            .min(threads)
            .min(draw_functions.spares.len());
        let context = items.first().map(|item| context(world, item.cached_pipeline()));
        let (Some(context), 2..) = (context, pieces) else {
            for item in &items {
                draw_item(&mut draw_functions.draw_functions, world, render_pass, view, item)?;
            }
            return Ok(());
        };
        let size = items.len().div_ceil(pieces);
        let functions = &mut *draw_functions;
        let bundles = bevy_tasks::ComputeTaskPool::get().scope(|scope| {
            for (chunk, spare) in items.chunks(size).zip(functions.spares.iter_mut()) {
                let context = &context;
                scope.spawn(async move { record(world, view, chunk, spare, device, context) });
            }
        });
        let mut ready: Vec<RenderBundle> = Vec::new();
        for (chunk, bundle) in items.chunks(size).zip(bundles) {
            match bundle? {
                Some(bundle) => ready.push(bundle),
                None => {
                    render_pass.execute_bundles(ready.iter());
                    ready.clear();
                    for item in chunk {
                        draw_item(&mut functions.draw_functions, world, render_pass, view, item)?;
                    }
                }
            }
        }
        if !ready.is_empty() {
            render_pass.execute_bundles(ready.iter());
        }
        Ok(())
    }
}

fn context(world: &World, pipeline: crate::render_resource::CachedRenderPipelineId) -> Context {
    let descriptor = world
        .resource::<PipelineCache>()
        .get_render_pipeline_descriptor(pipeline);
    Context {
        colors: descriptor.fragment.as_ref().map_or_else(Vec::new, |fragment| {
            fragment
                .targets
                .iter()
                .map(|target| target.as_ref().map(|target| target.format))
                .collect()
        }),
        depth: descriptor.depth_stencil.as_ref().map(|depth| depth.format),
        samples: descriptor.multisample.count,
    }
}

fn record<'w, P: PhaseItem>(
    world: &'w World,
    view: Entity,
    items: &[P],
    spares: &mut [Option<Box<dyn Draw<P>>>],
    device: &'w RenderDevice,
    context: &Context,
) -> Result<Option<RenderBundle>, DrawError> {
    for function in spares.iter_mut().flatten() {
        function.prepare(world);
    }
    let encoder = device.create_render_bundle_encoder(&RenderBundleEncoderDescriptor {
        label: None,
        color_formats: &context.colors,
        depth_stencil: context.depth.map(|format| RenderBundleDepthStencil {
            format,
            depth_read_only: !format.has_depth_aspect(),
            stencil_read_only: !format.has_stencil_aspect(),
        }),
        sample_count: context.samples,
        multiview: None,
    });
    let mut pass = TrackedRenderPass::bundle(device, encoder);
    for item in items {
        let Some(Some(function)) = spares.get_mut(item.draw_function().0 as usize) else {
            return Ok(None);
        };
        function.draw(world, &mut pass, view, item)?;
    }
    Ok(pass.finish_bundle())
}
