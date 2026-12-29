use std::sync::atomic::{AtomicU32, Ordering};

use bevy::asset::{embedded_asset, load_embedded_asset};
use bevy::camera::NormalizedRenderTarget;
use bevy::core_pipeline::FullscreenShader;
use bevy::diagnostic::FrameCount;
use bevy::prelude::*;
use bevy::render::camera::{ExtractedCamera, TemporalJitter};
use bevy::render::render_asset::RenderAssets;
use bevy::render::render_resource::binding_types::{
    sampler, texture_2d, texture_depth_2d, uniform_buffer_sized,
};
use bevy::render::render_resource::{
    AddressMode, BindGroup, BindGroupEntries, BindGroupLayoutDescriptor, BindGroupLayoutEntries, Buffer,
    BufferDescriptor, BufferUsages, CachedRenderPipelineId, ColorTargetState, ColorWrites, Extent3d,
    FilterMode, FragmentState, PipelineCache, RenderPipelineDescriptor, Sampler, SamplerBindingType,
    SamplerDescriptor, ShaderStages, SpecializedRenderPipeline, SpecializedRenderPipelines, Texture,
    TextureDescriptor, TextureDimension, TextureFormat, TextureSampleType, TextureUsages, TextureView,
};
use bevy::render::renderer::{RenderDevice, RenderQueue};
use bevy::render::texture::GpuImage;
use bevy::render::view::{ExtractedView, ViewDepthStencilTexture, ViewTarget};
use bevy::render::{GpuResourceAppExt, Render, RenderApp, RenderStartup, RenderSystems};
use bevy::shader::Shader;
use bevy_egui::render::EguiCameraView;

use crate::ui_screen::WorldPicture;

const KEPT: TextureFormat = TextureFormat::Rgba8UnormSrgb;
const PARAMS: u64 = 32 * 4;

pub fn build(app: &mut App) {
    embedded_asset!(app, "temporal.wesl");
    let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
    render_app
        .init_gpu_resource::<SpecializedRenderPipelines<TemporalPipeline>>()
        .init_resource::<Temporal>()
        .add_systems(RenderStartup, init_pipeline)
        .add_systems(Render, jitter.in_set(RenderSystems::PrepareViews))
        .add_systems(Render, prepare.in_set(RenderSystems::PrepareBindGroups));
}

#[derive(Resource, Default)]
pub(crate) struct Temporal {
    kept: Option<([(Texture, TextureView); 2], UVec2)>,
    params: Option<Buffer>,
    last: Option<Last>,
    pub(crate) ready: Option<Ready>,
    pub(crate) drawn: AtomicU32,
}

struct Last {
    frame: u32,
    clip_from_world: Mat4,
    area: Vec4,
}

pub(crate) struct Ready {
    pub(crate) pipeline: CachedRenderPipelineId,
    pub(crate) bind_group: BindGroup,
    pub(crate) into: TextureView,
    pub(crate) screen: UVec2,
    pub(crate) frame: u32,
}

#[derive(Resource)]
pub(crate) struct TemporalPipeline {
    layout: BindGroupLayoutDescriptor,
    smooth: Sampler,
    nearest: Sampler,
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
        "temporal",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::FRAGMENT,
            (
                texture_2d(TextureSampleType::Float { filterable: true }),
                texture_2d(TextureSampleType::Float { filterable: true }),
                texture_depth_2d(),
                sampler(SamplerBindingType::Filtering),
                sampler(SamplerBindingType::NonFiltering),
                uniform_buffer_sized(false, std::num::NonZero::new(PARAMS)),
            ),
        ),
    );
    let clamp = SamplerDescriptor {
        address_mode_u: AddressMode::ClampToEdge,
        address_mode_v: AddressMode::ClampToEdge,
        ..default()
    };
    let smooth = device.create_sampler(&SamplerDescriptor {
        mag_filter: FilterMode::Linear,
        min_filter: FilterMode::Linear,
        ..clamp.clone()
    });
    let nearest = device.create_sampler(&clamp);
    commands.insert_resource(TemporalPipeline {
        layout,
        smooth,
        nearest,
        fullscreen: fullscreen.clone(),
        shader: load_embedded_asset!(assets.as_ref(), "temporal.wesl"),
    });
}

impl SpecializedRenderPipeline for TemporalPipeline {
    type Key = TextureFormat;

    fn specialize(&self, format: TextureFormat) -> RenderPipelineDescriptor {
        let target = |format| Some(ColorTargetState { format, blend: None, write_mask: ColorWrites::ALL });
        RenderPipelineDescriptor {
            label: Some("temporal".into()),
            layout: vec![self.layout.clone()],
            vertex: self.fullscreen.to_vertex_state(),
            fragment: Some(FragmentState {
                shader: self.shader.clone(),
                targets: vec![target(format), target(KEPT)],
                ..default()
            }),
            ..default()
        }
    }
}

pub fn spot(frame: u32) -> Vec2 {
    let halton = |mut i: u32, base: u32| {
        let (mut f, mut r) = (1.0, 0.0);
        while i > 0 {
            f /= base as f32;
            r += f * (i % base) as f32;
            i /= base;
        }
        r
    };
    let i = frame % 16 + 1;
    Vec2::new(halton(i, 2), halton(i, 3)) - 0.5
}

fn jitter(frame: Res<FrameCount>, mut views: Query<&mut TemporalJitter>) {
    for mut jitter in &mut views {
        jitter.offset = spot(frame.0);
    }
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub(crate) fn prepare(
    mut temporal: ResMut<Temporal>,
    frame: Res<FrameCount>,
    picture: Option<Res<WorldPicture>>,
    images: Res<RenderAssets<GpuImage>>,
    device: Res<RenderDevice>,
    queue: Res<RenderQueue>,
    cache: Res<PipelineCache>,
    pipeline: Res<TemporalPipeline>,
    mut pipelines: ResMut<SpecializedRenderPipelines<TemporalPipeline>>,
    worlds: Query<(&ExtractedView, &ExtractedCamera, &ViewDepthStencilTexture, &TemporalJitter)>,
    screens: Query<(&ExtractedCamera, &ViewTarget), With<EguiCameraView>>,
) {
    let temporal = &mut *temporal;
    temporal.ready = None;
    let Some(id) = picture.and_then(|p| p.0) else { return };
    let Some(image) = images.get(id) else { return };
    let Some((view, camera, depth, jitter)) = worlds.iter().find(|(_, camera, ..)| {
        camera.physical_target_size.is_some()
            && matches!(&camera.target, Some(NormalizedRenderTarget::Image(target)) if target.handle.id() == id)
    }) else {
        temporal.last = None;
        return;
    };
    let depth = &depth.attachment.texture;
    if depth.texture.sample_count() != 1 || !depth.texture.usage().contains(TextureUsages::TEXTURE_BINDING) {
        temporal.last = None;
        return;
    }
    let low = UVec2::new(image.texture_descriptor.size.width, image.texture_descriptor.size.height);
    if camera.physical_target_size != Some(low) {
        return;
    }
    let Some((screen, format)) =
        screens.iter().find_map(|(c, t)| Some((c.physical_target_size?, t.main_texture_format())))
    else {
        return;
    };
    if screen.x == 0 || screen.y == 0 || low.x == 0 || low.y == 0 {
        return;
    }
    let id = pipelines.specialize(&cache, &pipeline, format);
    if cache.get_render_pipeline(id).is_none() {
        return;
    }
    if temporal.kept.as_ref().is_none_or(|(_, size)| *size != screen) {
        let make = || {
            let texture = device.create_texture(&TextureDescriptor {
                label: Some("temporal"),
                size: Extent3d { width: screen.x, height: screen.y, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: KEPT,
                usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            let view = texture.create_view(&default());
            (texture, view)
        };
        temporal.kept = Some(([make(), make()], screen));
        temporal.last = None;
    }
    let params = temporal
        .params
        .get_or_insert_with(|| {
            device.create_buffer(&BufferDescriptor {
                label: Some("temporal"),
                size: PARAMS,
                usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        })
        .clone();
    let lowf = low.as_vec2();
    let area = Vec4::new(
        view.viewport.x as f32 / lowf.x,
        view.viewport.y as f32 / lowf.y,
        view.viewport.z as f32 / lowf.x,
        view.viewport.w as f32 / lowf.y,
    );
    let clip_from_world = view
        .clip_from_world
        .unwrap_or_else(|| view.clip_from_view * view.world_from_view.to_matrix().inverse());
    let drawn = temporal.drawn.load(Ordering::Relaxed);
    let last = temporal.last.take().filter(|last| {
        last.frame == drawn
            && drawn.wrapping_add(1) == frame.0
            && (last.area - area).abs().max_element() < 0.01
    });
    let reset = last.is_none();
    let before = last.map_or(clip_from_world, |last| last.clip_from_world);
    let reproject = before * clip_from_world.inverse();
    let per = screen.as_vec2() / lowf;
    let mut values = [0.0f32; 32];
    values[..16].copy_from_slice(&reproject.to_cols_array());
    values[16..20].copy_from_slice(&area.to_array());
    values[20..24].copy_from_slice(&[lowf.x, lowf.y, 1.0 / lowf.x, 1.0 / lowf.y]);
    values[24..28].copy_from_slice(&[jitter.offset.x, jitter.offset.y, per.x, per.y]);
    values[28] = if reset { 1.0 } else { 0.0 };
    let bytes: Vec<u8> = values.iter().flat_map(|v| v.to_ne_bytes()).collect();
    queue.write_buffer(&params, 0, &bytes);
    temporal.last = Some(Last { frame: frame.0, clip_from_world, area });
    let Some(([a, b], _)) = &temporal.kept else { return };
    let (from, into) = if frame.0.is_multiple_of(2) { (a, b) } else { (b, a) };
    let bind_group = device.create_bind_group(
        Some("temporal"),
        &cache.get_bind_group_layout(&pipeline.layout),
        &BindGroupEntries::sequential((
            &image.texture_view,
            &from.1,
            &depth.default_view,
            &pipeline.smooth,
            &pipeline.nearest,
            params.as_entire_binding(),
        )),
    );
    temporal.ready = Some(Ready { pipeline: id, bind_group, into: into.1.clone(), screen, frame: frame.0 });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spots_cover_the_pixel_evenly() {
        let spots: Vec<Vec2> = (0..16).map(spot).collect();
        let mean = spots.iter().copied().sum::<Vec2>() / 16.0;
        assert!(mean.length() < 0.05, "{mean}");
        for s in &spots {
            assert!(s.x > -0.5 && s.x < 0.5 && s.y > -0.5 && s.y < 0.5);
        }
        for quarter in
            [Vec2::new(-1.0, -1.0), Vec2::new(-1.0, 1.0), Vec2::new(1.0, -1.0), Vec2::new(1.0, 1.0)]
        {
            assert!(spots.iter().filter(|s| s.x * quarter.x > 0.0 && s.y * quarter.y > 0.0).count() >= 3);
        }
        assert_eq!(spot(3), spot(19));
    }

    fn flat() -> Mat4 {
        use bevy::camera::CameraProjection;
        PerspectiveProjection { fov: 1.2, aspect_ratio: 0.5, near: 0.1, ..default() }.get_clip_from_view()
    }

    fn lens(at: Vec3, to: Vec3) -> Mat4 {
        let clip_from_view = flat();
        clip_from_view * Transform::from_translation(at).looking_at(to, Vec3::Y).to_matrix().inverse()
    }

    fn screen(clip_from_world: Mat4, point: Vec3) -> Vec3 {
        clip_from_world.project_point3(point)
    }

    #[test]
    fn last_frame_is_found_where_the_camera_saw_it() {
        let before = lens(Vec3::new(0.0, 5.0, 10.0), Vec3::ZERO);
        let now = lens(Vec3::new(1.5, 5.5, 9.0), Vec3::new(0.3, 0.0, 0.0));
        let reproject = before * now.inverse();
        for point in [Vec3::ZERO, Vec3::new(2.0, 1.0, -3.0), Vec3::new(-1.0, 0.5, 2.0)] {
            let here = screen(now, point);
            let was = reproject * here.extend(1.0);
            let back = was.truncate().truncate() / was.w;
            assert!((back - screen(before, point).truncate()).length() < 1e-3, "{point}");
        }
    }

    #[test]
    fn a_frame_drawn_aside_shows_what_lies_that_far_along() {
        let size = Vec2::new(400.0, 800.0);
        let plain = lens(Vec3::new(0.0, 2.0, 8.0), Vec3::ZERO);
        let jitter = TemporalJitter { offset: Vec2::new(0.25, -0.375) };
        let view_from_world =
            Transform::from_xyz(0.0, 2.0, 8.0).looking_at(Vec3::ZERO, Vec3::Y).to_matrix().inverse();
        let mut clip_from_view = flat();
        jitter.jitter_projection(&mut clip_from_view, size);
        let aside = clip_from_view * view_from_world;
        let pixel = |clip_from_world: Mat4, point: Vec3| {
            let ndc = screen(clip_from_world, point);
            Vec2::new((ndc.x * 0.5 + 0.5) * size.x, (0.5 - ndc.y * 0.5) * size.y)
        };
        let point = Vec3::new(0.7, 0.4, -1.0);
        assert!((pixel(aside, point) - (pixel(plain, point) - jitter.offset)).length() < 1e-2);
    }
}
