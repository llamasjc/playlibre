//! Colour blind filters: the 3D view's colours moved so that what a
//! colour blind eye can't tell apart shows up in colours it can.

use bevy::asset::{embedded_asset, load_embedded_asset};
use bevy::core_pipeline::FullscreenShader;
use bevy::core_pipeline::schedule::{Core3d, Core3dSystems};
use bevy::core_pipeline::tonemapping::tonemapping;
use bevy::prelude::*;
use bevy::render::diagnostic::RecordDiagnostics;
use bevy::render::extract_component::{ExtractComponent, ExtractComponentPlugin};
use bevy::render::render_resource::binding_types::{sampler, texture_2d, uniform_buffer};
use bevy::render::render_resource::{
    BindGroupEntries, BindGroupLayoutDescriptor, BindGroupLayoutEntries, CachedRenderPipelineId,
    ColorTargetState, ColorWrites, FilterMode, FragmentState, LoadOp, Operations, PipelineCache,
    RenderPassColorAttachment, RenderPassDescriptor, RenderPipelineDescriptor, Sampler, SamplerBindingType,
    SamplerDescriptor, ShaderStages, ShaderType, SpecializedRenderPipeline, SpecializedRenderPipelines,
    StoreOp, TextureFormat, TextureSampleType,
};
use bevy::render::renderer::{RenderContext, RenderDevice, ViewQuery};
use bevy::render::uniform::{ComponentUniforms, DynamicUniformIndex, UniformComponentPlugin};
use bevy::render::view::{ExtractedView, ViewTarget};
use bevy::render::{GpuResourceAppExt, Render, RenderApp, RenderStartup, RenderSystems};
use bevy::shader::Shader;

use crate::view::CameraRig;

#[derive(Resource, Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum ColourBlindness {
    #[default]
    None,
    Protanopia,
    Deuteranopia,
    Tritanopia,
}

impl ColourBlindness {
    pub const ALL: [Self; 4] = [Self::None, Self::Protanopia, Self::Deuteranopia, Self::Tritanopia];

    pub fn name(self) -> &'static str {
        match self {
            Self::None => "Off",
            Self::Protanopia => "Protanopia",
            Self::Deuteranopia => "Deuteranopia",
            Self::Tritanopia => "Tritanopia",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::None => "off",
            Self::Protanopia => "protanopia",
            Self::Deuteranopia => "deuteranopia",
            Self::Tritanopia => "tritanopia",
        }
    }

    pub fn from_key(key: &str) -> Self {
        Self::ALL.into_iter().find(|c| c.key() == key.trim()).unwrap_or_default()
    }

    fn seen(self) -> Option<Mat3> {
        let rows = match self {
            Self::None => return None,
            Self::Protanopia => [
                [0.152_286, 1.052_583, -0.204_868],
                [0.114_503, 0.786_281, 0.099_216],
                [-0.003_882, -0.048_116, 1.051_998],
            ],
            Self::Deuteranopia => [
                [0.367_322, 0.860_646, -0.227_968],
                [0.280_085, 0.672_501, 0.047_413],
                [-0.011_820, 0.042_940, 0.968_881],
            ],
            Self::Tritanopia => [
                [1.255_528, -0.076_749, -0.178_779],
                [-0.078_411, 0.930_809, 0.147_602],
                [0.004_733, 0.691_367, 0.303_900],
            ],
        };
        Some(Mat3::from_cols_array_2d(&rows).transpose())
    }

    fn shift(self) -> Mat3 {
        let rows = match self {
            Self::Tritanopia => [[1.0, 0.0, 0.7], [0.0, 1.0, 0.7], [0.0, 0.0, 0.0]],
            _ => [[0.0, 0.0, 0.0], [0.7, 1.0, 0.0], [0.7, 0.0, 1.0]],
        };
        Mat3::from_cols_array_2d(&rows).transpose()
    }

    /// The colour change, for colours in linear RGB.
    pub fn matrix(self) -> Option<Mat3> {
        let seen = self.seen()?;
        Some(Mat3::IDENTITY + self.shift() * (Mat3::IDENTITY - seen))
    }
}

#[derive(Component, Clone, Copy, ShaderType, ExtractComponent)]
#[extract_app(RenderApp)]
pub(crate) struct ColourFilter {
    r: Vec4,
    g: Vec4,
    b: Vec4,
}

impl ColourFilter {
    fn new(m: Mat3) -> Self {
        let m = m.transpose();
        Self { r: m.x_axis.extend(0.0), g: m.y_axis.extend(0.0), b: m.z_axis.extend(0.0) }
    }
}

pub(crate) fn build(app: &mut App) {
    embedded_asset!(app, "colour_filter.wesl");
    app.init_resource::<ColourBlindness>()
        .add_plugins((
            ExtractComponentPlugin::<ColourFilter>::default(),
            UniformComponentPlugin::<ColourFilter>::default(),
        ))
        .add_systems(Update, follow);
    let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
    render_app
        .init_gpu_resource::<SpecializedRenderPipelines<FilterPipeline>>()
        .add_systems(RenderStartup, init_pipeline)
        .add_systems(Render, prepare_pipelines.in_set(RenderSystems::Prepare))
        .add_systems(
            Core3d,
            filter
                .after(tonemapping)
                .after(crate::highlights::Painted)
                .after(crate::sun_rays::Rayed)
                .in_set(Core3dSystems::PostProcess),
        );
}

fn follow(
    mode: Res<ColourBlindness>,
    mut commands: Commands,
    cameras: Query<(Entity, Has<ColourFilter>), With<CameraRig>>,
    mut last: Local<Option<ColourBlindness>>,
) {
    let fresh = cameras.iter().any(|(_, has)| has != (*mode != ColourBlindness::None));
    if *last == Some(*mode) && !fresh {
        return;
    }
    *last = Some(*mode);
    for (camera, _) in &cameras {
        match mode.matrix() {
            Some(m) => commands.entity(camera).insert(ColourFilter::new(m)),
            None => commands.entity(camera).remove::<ColourFilter>(),
        };
    }
}

#[derive(Resource)]
struct FilterPipeline {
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
        "colour filter",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::FRAGMENT,
            (
                texture_2d(TextureSampleType::Float { filterable: true }),
                sampler(SamplerBindingType::Filtering),
                uniform_buffer::<ColourFilter>(true),
            ),
        ),
    );
    let sampler = device.create_sampler(&SamplerDescriptor {
        mag_filter: FilterMode::Linear,
        min_filter: FilterMode::Linear,
        ..default()
    });
    commands.insert_resource(FilterPipeline {
        layout,
        sampler,
        fullscreen: fullscreen.clone(),
        shader: load_embedded_asset!(assets.as_ref(), "colour_filter.wesl"),
    });
}

impl SpecializedRenderPipeline for FilterPipeline {
    type Key = TextureFormat;

    fn specialize(&self, format: TextureFormat) -> RenderPipelineDescriptor {
        RenderPipelineDescriptor {
            label: Some("colour filter".into()),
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
struct FilterPipelineId(CachedRenderPipelineId);

type Filtered = Or<(With<ColourFilter>, With<FilterPipelineId>)>;

fn prepare_pipelines(
    mut commands: Commands,
    cache: Res<PipelineCache>,
    mut pipelines: ResMut<SpecializedRenderPipelines<FilterPipeline>>,
    pipeline: Res<FilterPipeline>,
    views: Query<(Entity, &ExtractedView, Has<ColourFilter>), Filtered>,
) {
    for (entity, view, on) in &views {
        if on {
            let id = pipelines.specialize(&cache, &pipeline, view.target_format);
            commands.entity(entity).insert(FilterPipelineId(id));
        } else {
            commands.entity(entity).remove::<(FilterPipelineId, DynamicUniformIndex<ColourFilter>)>();
        }
    }
}

fn filter(
    view: ViewQuery<(&ViewTarget, &FilterPipelineId, &DynamicUniformIndex<ColourFilter>), With<ColourFilter>>,
    pipeline: Res<FilterPipeline>,
    cache: Res<PipelineCache>,
    uniforms: Res<ComponentUniforms<ColourFilter>>,
    mut ctx: RenderContext,
) {
    let (target, id, index) = view.into_inner();
    let Some(render_pipeline) = cache.get_render_pipeline(id.0) else { return };
    let Some(binding) = uniforms.uniforms().binding() else { return };
    let post = target.post_process_write();
    let bind_group = ctx.render_device().create_bind_group(
        Some("colour filter"),
        &cache.get_bind_group_layout(&pipeline.layout),
        &BindGroupEntries::sequential((post.source, &pipeline.sampler, binding)),
    );
    let diagnostics = ctx.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();
    let span = diagnostics.time_span(ctx.command_encoder(), "colour filter");
    let mut pass = ctx.command_encoder().begin_render_pass(&RenderPassDescriptor {
        label: Some("colour filter"),
        color_attachments: &[Some(RenderPassColorAttachment {
            view: post.destination,
            depth_slice: None,
            resolve_target: None,
            ops: Operations { load: LoadOp::Clear(default()), store: StoreOp::Store },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_pipeline(render_pipeline);
    pass.set_bind_group(0, &bind_group, &[index.index()]);
    pass.draw(0..3, 0..1);
    drop(pass);
    span.end(ctx.command_encoder());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn greys_stay_grey() {
        for mode in ColourBlindness::ALL {
            let Some(m) = mode.matrix() else { continue };
            for v in [0.0, 0.2, 0.5, 1.0] {
                assert!((m * Vec3::splat(v)).abs_diff_eq(Vec3::splat(v), 1e-3), "{mode:?}");
            }
        }
    }

    #[test]
    fn red_and_green_move_apart() {
        let m = ColourBlindness::Deuteranopia.matrix().unwrap();
        let seen = ColourBlindness::Deuteranopia.seen().unwrap();
        let (red, green) = (Vec3::new(0.8, 0.2, 0.1), Vec3::new(0.3, 0.6, 0.1));
        let before = (seen * red).distance(seen * green);
        let after = (seen * (m * red)).distance(seen * (m * green));
        assert!(after > before);
        assert!(ColourBlindness::None.matrix().is_none());
    }

    #[test]
    fn kept_by_key() {
        for mode in ColourBlindness::ALL {
            assert_eq!(ColourBlindness::from_key(mode.key()), mode);
        }
        assert_eq!(ColourBlindness::from_key("x"), ColourBlindness::None);
    }
}
