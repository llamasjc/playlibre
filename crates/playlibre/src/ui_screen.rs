use bevy::asset::{embedded_asset, load_embedded_asset};
use bevy::camera::CameraOutputMode;
use bevy::core_pipeline::FullscreenShader;
use bevy::core_pipeline::upscaling::upscaling;
use bevy::ecs::schedule::{ScheduleBuildSettings, ScheduleLabel};
use bevy::prelude::*;
use bevy::render::camera::{CameraRenderGraph, ExtractedCamera};
use bevy::render::extract_resource::{ExtractResource, ExtractResourcePlugin};
use bevy::render::render_asset::RenderAssets;
use bevy::render::render_resource::binding_types::{sampler, texture_2d};
use bevy::render::render_resource::{
    BindGroup, BindGroupEntries, BindGroupLayoutDescriptor, BindGroupLayoutEntries, CachedRenderPipelineId,
    ColorTargetState, ColorWrites, FragmentState, PipelineCache, RenderPipelineDescriptor,
    SamplerBindingType, ShaderStages, SpecializedRenderPipeline, SpecializedRenderPipelines, TextureFormat,
    TextureSampleType, TextureViewId,
};
use bevy::render::renderer::RenderDevice;
use bevy::render::sync_world::MainEntity;
use bevy::render::texture::GpuImage;
use bevy::render::view::ViewTarget;
use bevy::render::{ExtractSchedule, GpuResourceAppExt, Render, RenderApp, RenderStartup, RenderSystems};
use bevy::shader::Shader;
use bevy_egui::input::EguiContextImeState;
use bevy_egui::render::systems::{EguiPipelines, prepare_egui_render_target_data_system};
use bevy_egui::render::{
    EguiCameraView, EguiPipeline, EguiPipelineKey, EguiViewTarget, Underlay, egui_pass,
    extract_egui_camera_view_system,
};
use bevy_egui::{
    EguiContext, EguiFullOutput, EguiInput, EguiOutput, EguiPaintJob, EguiPixelsPerPoint, EguiPrimitive,
    EguiRenderOutput, EguiUserTextures, PlacedMesh, egui,
};

use playlibre_engine::again::leave_unwatched;

use crate::render_scale::RenderScale;

#[derive(ScheduleLabel, Clone, Debug, PartialEq, Eq, Hash)]
struct UiScreen;
pub fn graph() -> CameraRenderGraph {
    CameraRenderGraph::new(UiScreen)
}
pub fn build(app: &mut App) {
    embedded_asset!(app, "stretch.wesl");
    embedded_asset!(app, "sharp.wesl");
    app.add_plugins(ExtractResourcePlugin::<WorldPicture>::default());
    leave_unwatched::<EguiContext>(app);
    leave_unwatched::<EguiContextImeState>(app);
    leave_unwatched::<EguiFullOutput>(app);
    leave_unwatched::<EguiInput>(app);
    leave_unwatched::<EguiOutput>(app);
    leave_unwatched::<EguiRenderOutput>(app);
    let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
    let mut schedule = Schedule::new(UiScreen);
    schedule.set_build_settings(ScheduleBuildSettings { auto_insert_apply_deferred: false, ..default() });
    #[cfg(not(target_arch = "wasm32"))]
    schedule.add_systems((past::stretch, egui_pass, upscaling).chain());
    #[cfg(target_arch = "wasm32")]
    schedule.add_systems((egui_pass, upscaling).chain());
    let underlay = underlay.in_set(RenderSystems::PrepareBindGroups).after(lift);
    #[cfg(not(target_arch = "wasm32"))]
    let underlay = underlay.after(crate::temporal::prepare);
    render_app
        .init_gpu_resource::<SpecializedRenderPipelines<StretchPipeline>>()
        .add_schedule(schedule)
        .add_systems(RenderStartup, init_pipeline)
        .add_systems(
            ExtractSchedule,
            forget.before(extract_egui_camera_view_system).run_if(playlibre_engine::again::same_after_step),
        )
        .add_systems(
            Render,
            (straight, lift)
                .chain()
                .in_set(RenderSystems::Prepare)
                .before(prepare_egui_render_target_data_system)
                .ambiguous_with_all(),
        )
        .add_systems(Render, underlay);
}

/// The interface is made anew also where the rest stays.
fn forget(mut commands: Commands, old: Query<Entity, With<EguiViewTarget>>) {
    for view in &old {
        commands.entity(view).despawn();
    }
}

fn straight(
    cache: Res<PipelineCache>,
    default_clear: Res<ClearColor>,
    pipeline: Res<EguiPipeline>,
    mut specialized: ResMut<SpecializedRenderPipelines<EguiPipeline>>,
    mut pipelines: ResMut<EguiPipelines>,
    mut views: Query<(&MainEntity, &mut ViewTarget, &mut ExtractedCamera), With<EguiCameraView>>,
) {
    for (entity, mut target, mut camera) in &mut views {
        let CameraOutputMode::Write { clear_color, .. } = camera.output_mode else { continue };
        let Some(format) = target.out_texture_view_format().filter(|f| f.is_srgb()) else { continue };
        let id = specialized.specialize(&cache, &pipeline, EguiPipelineKey { target_format: format });
        if cache.get_render_pipeline(id).is_none() {
            continue;
        }
        let clear = match clear_color {
            ClearColorConfig::Default => Some(default_clear.0.into()),
            ClearColorConfig::Custom(colour) => Some(colour.into()),
            ClearColorConfig::None => None,
        };
        if target.draw_to_output(clear) {
            pipelines.0.insert(*entity, id);
            camera.output_mode = CameraOutputMode::Skip;
        }
    }
}
#[derive(Resource, Clone)]
pub(crate) struct WorldPicture(pub(crate) Option<AssetId<Image>>);

impl ExtractResource<RenderApp> for WorldPicture {
    type Source = RenderScale;

    fn extract_resource(scale: &RenderScale) -> Self {
        Self(scale.image.as_ref().map(|image| image.id()))
    }
}

#[derive(Resource)]
struct StretchPipeline {
    layout: BindGroupLayoutDescriptor,
    fullscreen: FullscreenShader,
    shader: Handle<Shader>,
}

fn init_pipeline(mut commands: Commands, fullscreen: Res<FullscreenShader>, assets: Res<AssetServer>) {
    commands.insert_resource(StretchPipeline {
        layout: BindGroupLayoutDescriptor::new(
            "stretch",
            &BindGroupLayoutEntries::sequential(
                ShaderStages::FRAGMENT,
                (
                    texture_2d(TextureSampleType::Float { filterable: true }),
                    sampler(SamplerBindingType::Filtering),
                ),
            ),
        ),
        fullscreen: fullscreen.clone(),
        #[cfg(not(target_arch = "wasm32"))]
        shader: load_embedded_asset!(assets.as_ref(), "stretch.wesl"),
        #[cfg(target_arch = "wasm32")]
        shader: load_embedded_asset!(assets.as_ref(), "sharp.wesl"),
    });
}

impl SpecializedRenderPipeline for StretchPipeline {
    type Key = TextureFormat;

    fn specialize(&self, format: TextureFormat) -> RenderPipelineDescriptor {
        RenderPipelineDescriptor {
            label: Some("stretch".into()),
            layout: vec![self.layout.clone()],
            vertex: self.fullscreen.to_vertex_state(),
            fragment: Some(FragmentState {
                shader: self.shader.clone(),
                targets: vec![Some(ColorTargetState { format, blend: None, write_mask: ColorWrites::ALL })],
                ..default()
            }),
            ..default()
        }
    }
}

#[derive(Component)]
struct Stretched {
    pipeline: CachedRenderPipelineId,
    picture: AssetId<Image>,
    area: URect,
}
#[allow(clippy::too_many_arguments)]
fn lift(
    mut commands: Commands,
    cache: Res<PipelineCache>,
    pipeline: Res<StretchPipeline>,
    mut specialized: ResMut<SpecializedRenderPipelines<StretchPipeline>>,
    picture: Option<Res<WorldPicture>>,
    textures: Res<EguiUserTextures>,
    images: Res<RenderAssets<GpuImage>>,
    views: Query<(Entity, &EguiCameraView, &ViewTarget, &ExtractedCamera)>,
    mut outputs: Query<(&mut EguiRenderOutput, &EguiPixelsPerPoint)>,
) {
    let picture = picture.and_then(|p| p.0).filter(|&id| images.get(id).is_some());
    for (entity, ui, target, camera) in &views {
        commands.entity(entity).remove::<(Stretched, Underlay)>();
        let Some(picture) = picture else { continue };
        let Some(texture) = textures.image_id(picture) else { continue };
        let Some(screen) = camera.physical_target_size else { continue };
        let Ok((mut output, scale)) = outputs.get_mut(ui.0) else { continue };
        let Some(area) = output
            .paint_jobs
            .first()
            .and_then(|job| whole_view(job, texture, scale.pixels_per_point, screen))
        else {
            continue;
        };
        let id = specialized.specialize(&cache, &pipeline, target.main_texture_format());
        if cache.get_render_pipeline(id).is_none() {
            continue;
        }
        output.moved.push((0, None));
        commands.entity(entity).insert(Stretched { pipeline: id, picture, area });
    }
}
fn whole_view(job: &EguiPaintJob, texture: egui::TextureId, scale: f32, screen: UVec2) -> Option<URect> {
    let EguiPrimitive::Mesh(PlacedMesh { mesh, at: moved }) = &job.primitive else { return None };
    if mesh.texture_id != texture || mesh.vertices.len() != 4 || mesh.indices.len() != 6 {
        return None;
    }
    let size = screen.as_vec2();
    let mut area = egui::Rect::NOTHING;
    for corner in &mesh.vertices {
        let at = (corner.pos + *moved) * scale;
        let off = (at.x - corner.uv.x * size.x).abs().max((at.y - corner.uv.y * size.y).abs());
        if off > 1.0 || corner.color != egui::Color32::WHITE {
            return None;
        }
        area.extend_with(at);
    }
    let area = area.intersect(job.clip_rect * scale);
    let at = |p: egui::Pos2| UVec2::new(p.x.round() as u32, p.y.round() as u32).min(screen);
    let area = URect { min: at(area.min), max: at(area.max) };
    (area.min.cmplt(area.max).all()).then_some(area)
}

#[allow(clippy::too_many_arguments)]
#[cfg_attr(target_arch = "wasm32", allow(unused_variables))]
fn underlay(
    mut commands: Commands,
    pipeline: Res<StretchPipeline>,
    cache: Res<PipelineCache>,
    images: Res<RenderAssets<GpuImage>>,
    #[cfg(not(target_arch = "wasm32"))] temporal: Res<crate::temporal::Temporal>,
    device: Res<RenderDevice>,
    views: Query<(Entity, &Stretched, &ExtractedCamera)>,
    mut kept: Local<Option<(TextureViewId, BindGroup)>>,
) {
    for (entity, stretched, camera) in &views {
        #[cfg(not(target_arch = "wasm32"))]
        if past::temporal_ready(&temporal, camera, &cache).is_some() {
            continue;
        }
        let Some(image) = images.get(stretched.picture) else { continue };
        if kept.as_ref().is_none_or(|(id, _)| *id != image.texture_view.id()) {
            let group = device.create_bind_group(
                Some("stretch"),
                &cache.get_bind_group_layout(&pipeline.layout),
                &BindGroupEntries::sequential((&image.texture_view, &image.sampler)),
            );
            *kept = Some((image.texture_view.id(), group));
        }
        let Some((_, bind_group)) = &*kept else { continue };
        commands.entity(entity).insert(Underlay {
            pipeline: stretched.pipeline,
            bind_group: bind_group.clone(),
            area: stretched.area,
        });
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod past {
    use bevy::prelude::*;
    use bevy::render::camera::ExtractedCamera;
    use bevy::render::render_resource::{
        LoadOp, Operations, PipelineCache, RenderPassColorAttachment, RenderPassDescriptor, RenderPipeline,
        StoreOp,
    };
    use bevy::render::renderer::{RenderContext, ViewQuery};
    use bevy::render::view::ViewTarget;

    use super::Stretched;

    pub(super) fn temporal_ready<'a>(
        temporal: &'a crate::temporal::Temporal,
        camera: &ExtractedCamera,
        cache: &'a PipelineCache,
    ) -> Option<(&'a crate::temporal::Ready, &'a RenderPipeline)> {
        let ready = temporal.ready.as_ref().filter(|r| camera.physical_target_size == Some(r.screen))?;
        Some((ready, cache.get_render_pipeline(ready.pipeline)?))
    }

    pub(super) fn stretch(
        view: ViewQuery<(&ViewTarget, &Stretched, &ExtractedCamera)>,
        cache: Res<PipelineCache>,
        temporal: Res<crate::temporal::Temporal>,
        mut ctx: RenderContext,
    ) {
        let (target, stretched, camera) = view.into_inner();
        let Some((ready, render_pipeline)) = temporal_ready(&temporal, camera, &cache) else { return };
        let past = RenderPassColorAttachment {
            view: &ready.into,
            depth_slice: None,
            resolve_target: None,
            ops: Operations { load: LoadOp::Clear(Default::default()), store: StoreOp::Store },
        };
        let mut pass = ctx.command_encoder().begin_render_pass(&RenderPassDescriptor {
            label: Some("temporal"),
            color_attachments: &[Some(target.get_unsampled_color_attachment()), Some(past)],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        let (at, size) = (stretched.area.min, stretched.area.size());
        pass.set_scissor_rect(at.x, at.y, size.x, size.y);
        pass.set_pipeline(render_pipeline);
        pass.set_bind_group(0, &ready.bind_group, &[]);
        pass.draw(0..3, 0..1);
        temporal.drawn.store(ready.frame, std::sync::atomic::Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use bevy::ecs::system::System;
    use bevy_egui::render::systems::{
        extract_texture_pieces_system, prepare_egui_transforms_system, queue_bind_groups_system,
        write_texture_pieces_system,
    };
    use playlibre_engine::again::runs_after_steps;

    use super::*;

    fn path<M>(system: impl IntoSystem<(), (), M>) -> &'static str {
        IntoSystem::into_system(system).path()
    }

    /// The interface is drawn anew also where the rest is drawn again.
    #[test]
    fn the_interface_never_rests() {
        for path in [
            path(forget),
            path(lift),
            path(extract_egui_camera_view_system),
            path(extract_texture_pieces_system),
            path(prepare_egui_render_target_data_system),
            path(prepare_egui_transforms_system),
            path(queue_bind_groups_system),
            path(write_texture_pieces_system),
        ] {
            assert!(runs_after_steps(path), "{path}");
        }
    }

    fn job(from: egui::Pos2, to: egui::Pos2, whole: egui::Vec2) -> EguiPaintJob {
        let mut mesh = egui::Mesh::with_texture(egui::TextureId::User(3));
        let uv = |p: egui::Pos2| egui::pos2(p.x / whole.x, p.y / whole.y);
        let uv = egui::Rect::from_min_max(uv(from), uv(to));
        mesh.add_rect_with_uv(egui::Rect::from_min_max(from, to), uv, egui::Color32::WHITE);
        EguiPaintJob {
            clip_rect: egui::Rect::from_min_size(egui::Pos2::ZERO, whole),
            primitive: EguiPrimitive::Mesh(PlacedMesh { mesh: mesh.into(), at: egui::Vec2::ZERO }),
        }
    }

    #[test]
    fn only_the_views_own_picture_is_stretched() {
        let whole = egui::vec2(800.0, 450.0);
        let screen = UVec2::new(1200, 675);
        let texture = egui::TextureId::User(3);
        let mine = job(egui::pos2(100.0, 20.0), egui::pos2(800.0, 450.0), whole);
        let area = URect::new(150, 30, 1200, 675);
        assert_eq!(whole_view(&mine, texture, 1.5, screen), Some(area));
        assert_eq!(whole_view(&mine, egui::TextureId::User(4), 1.5, screen), None);
        let small = job(egui::pos2(100.0, 20.0), egui::pos2(300.0, 90.0), egui::vec2(400.0, 100.0));
        assert_eq!(whole_view(&small, texture, 1.5, screen), None);
    }
}
