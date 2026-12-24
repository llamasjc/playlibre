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
    ColorTargetState, ColorWrites, FilterMode, FragmentState, Operations, PipelineCache,
    RenderPassColorAttachment, RenderPassDescriptor, RenderPipelineDescriptor, Sampler, SamplerBindingType,
    SamplerDescriptor, ShaderStages, ShaderType, SpecializedRenderPipeline, SpecializedRenderPipelines,
    TextureFormat, TextureSampleType,
};
use bevy::render::renderer::{RenderContext, RenderDevice, ViewQuery};
use bevy::render::uniform::{ComponentUniforms, DynamicUniformIndex, UniformComponentPlugin};
use bevy::render::view::{ExtractedView, ViewTarget};
use bevy::render::{GpuResourceAppExt, Render, RenderApp, RenderStartup, RenderSystems};
use bevy::shader::Shader;
use playlibre_instance::{ClassKind, InstanceTree, Property, PropertyValue};

use crate::view::{CameraRig, EngineState};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RaysLook {
    pub intensity: f32,
    pub spread: f32,
}

pub fn rays_look(tree: &InstanceTree) -> Option<RaysLook> {
    let lighting = tree.service(ClassKind::Lighting);
    let ws = tree.workspace();
    let camera = tree.find_first_child_of_class(ws, ClassKind::Camera).ok().flatten();
    let number = |id, key: &str, default: f32| match tree.get_extra(id, key) {
        Ok(Some(PropertyValue::Number(n))) if n.is_finite() => n as f32,
        _ => default,
    };
    let id = [lighting, camera]
        .into_iter()
        .flatten()
        .flat_map(|holder| tree.children(holder).map(|c| c.to_vec()).unwrap_or_default())
        .find(|c| {
            tree.class(*c) == Ok(ClassKind::SunRaysEffect)
                && tree.get_bool(*c, Property::Enabled) != Some(false)
                && !matches!(tree.get_extra(*c, "Enabled"), Ok(Some(PropertyValue::Bool(false))))
        })?;
    let look = RaysLook {
        intensity: number(id, "Intensity", 0.25).clamp(0.0, 1.0),
        spread: number(id, "Spread", 1.0).clamp(0.0, 1.0),
    };
    (look.intensity > 0.0).then_some(look)
}

#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct Rayed;

#[derive(Component, Clone, Copy, ShaderType, ExtractComponent, PartialEq)]
#[extract_app(RenderApp)]
pub(crate) struct SunRays {
    sun: Vec4,
}

pub(crate) fn build(app: &mut App) {
    embedded_asset!(app, "sun_rays.wesl");
    app.add_plugins((
        ExtractComponentPlugin::<SunRays>::default(),
        UniformComponentPlugin::<SunRays>::default(),
    ))
    .add_systems(Update, follow.after(crate::view::EngineSet::Sync));
    let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
    render_app
        .init_gpu_resource::<SpecializedRenderPipelines<RaysPipeline>>()
        .add_systems(RenderStartup, init_pipeline)
        .add_systems(Render, prepare_pipelines.in_set(RenderSystems::Prepare))
        .add_systems(
            Core3d,
            rays.after(tonemapping)
                .after(crate::highlights::Painted)
                .in_set(Rayed)
                .in_set(Core3dSystems::PostProcess),
        );
}

fn follow(
    engine: NonSend<EngineState>,
    mut commands: Commands,
    cameras: Query<(Entity, &Camera, &GlobalTransform, Option<&SunRays>), With<CameraRig>>,
) {
    let (look, clock, brightness) = {
        let tree = engine.tree.borrow();
        let lighting = tree.service(ClassKind::Lighting);
        let read = |p| lighting.and_then(|l| tree.get_number(l, p)).map(|n| n as f32);
        (
            rays_look(&tree),
            read(Property::ClockTime).unwrap_or(14.0),
            read(Property::Brightness).unwrap_or(2.0),
        )
    };
    let day = crate::view::sky_at(clock, brightness);
    let sun = crate::view::sun_direction(clock);
    for (entity, camera, at, current) in &cameras {
        let wanted = look.and_then(|look| {
            let forward = at.forward().as_vec3();
            let facing = forward.dot(sun);
            if facing <= 0.05 || day.daylight <= 0.0 {
                return None;
            }
            let ndc = camera.world_to_ndc(at, at.translation() + sun * 1000.0)?;
            let uv = Vec2::new(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
            let off = (uv - Vec2::splat(0.5)).abs().max_element();
            let fade = (1.0 - ((off - 0.5) / 0.5).clamp(0.0, 1.0)) * facing.min(1.0) * day.daylight;
            let strength = look.intensity * fade;
            (strength > 0.005).then_some(SunRays { sun: Vec4::new(uv.x, uv.y, strength, look.spread) })
        });
        match (wanted, current) {
            (Some(w), Some(c)) if w == *c => {}
            (Some(w), _) => {
                commands.entity(entity).insert(w);
            }
            (None, Some(_)) => {
                commands.entity(entity).remove::<SunRays>();
            }
            (None, None) => {}
        }
    }
}

#[derive(Resource)]
struct RaysPipeline {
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
        "sun rays",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::FRAGMENT,
            (
                texture_2d(TextureSampleType::Float { filterable: true }),
                sampler(SamplerBindingType::Filtering),
                uniform_buffer::<SunRays>(true),
            ),
        ),
    );
    let sampler = device.create_sampler(&SamplerDescriptor {
        mag_filter: FilterMode::Linear,
        min_filter: FilterMode::Linear,
        ..default()
    });
    commands.insert_resource(RaysPipeline {
        layout,
        sampler,
        fullscreen: fullscreen.clone(),
        shader: load_embedded_asset!(assets.as_ref(), "sun_rays.wesl"),
    });
}

impl SpecializedRenderPipeline for RaysPipeline {
    type Key = TextureFormat;

    fn specialize(&self, format: TextureFormat) -> RenderPipelineDescriptor {
        RenderPipelineDescriptor {
            label: Some("sun rays".into()),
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
struct RaysPipelineId(CachedRenderPipelineId);

type WithRays = Or<(With<SunRays>, With<RaysPipelineId>)>;

fn prepare_pipelines(
    mut commands: Commands,
    cache: Res<PipelineCache>,
    mut pipelines: ResMut<SpecializedRenderPipelines<RaysPipeline>>,
    pipeline: Res<RaysPipeline>,
    views: Query<(Entity, &ExtractedView, Has<SunRays>), WithRays>,
) {
    for (entity, view, on) in &views {
        if on {
            let id = pipelines.specialize(&cache, &pipeline, view.target_format);
            commands.entity(entity).insert(RaysPipelineId(id));
        } else {
            commands.entity(entity).remove::<(RaysPipelineId, DynamicUniformIndex<SunRays>)>();
        }
    }
}

fn rays(
    view: ViewQuery<(&ViewTarget, &RaysPipelineId, &DynamicUniformIndex<SunRays>), With<SunRays>>,
    pipeline: Res<RaysPipeline>,
    cache: Res<PipelineCache>,
    uniforms: Res<ComponentUniforms<SunRays>>,
    mut ctx: RenderContext,
) {
    let (target, id, index) = view.into_inner();
    let Some(render_pipeline) = cache.get_render_pipeline(id.0) else { return };
    let Some(binding) = uniforms.uniforms().binding() else { return };
    let post = target.post_process_write();
    let bind_group = ctx.render_device().create_bind_group(
        Some("sun rays"),
        &cache.get_bind_group_layout(&pipeline.layout),
        &BindGroupEntries::sequential((post.source, &pipeline.sampler, binding)),
    );
    let diagnostics = ctx.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();
    let span = diagnostics.time_span(ctx.command_encoder(), "sun rays");
    let mut pass = ctx.command_encoder().begin_render_pass(&RenderPassDescriptor {
        label: Some("sun rays"),
        color_attachments: &[Some(RenderPassColorAttachment {
            view: post.destination,
            depth_slice: None,
            resolve_target: None,
            ops: Operations::default(),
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
    fn rays_come_from_lighting() {
        let mut tree = InstanceTree::new();
        assert!(rays_look(&tree).is_none());
        let lighting = tree.service(ClassKind::Lighting).unwrap();
        let rays = tree.create(ClassKind::SunRaysEffect, "SunRays").unwrap();
        tree.set_parent(rays, Some(lighting)).unwrap();
        assert_eq!(rays_look(&tree), Some(RaysLook { intensity: 0.25, spread: 1.0 }));
        tree.set_extra(rays, "Intensity", Some(PropertyValue::Number(0.6))).unwrap();
        tree.set_extra(rays, "Spread", Some(PropertyValue::Number(0.3))).unwrap();
        let look = rays_look(&tree).unwrap();
        assert!((look.intensity - 0.6).abs() < 1e-6 && (look.spread - 0.3).abs() < 1e-6);
        tree.set_extra(rays, "Enabled", Some(PropertyValue::Bool(false))).unwrap();
        assert!(rays_look(&tree).is_none());
    }
}
