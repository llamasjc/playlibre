use bevy::camera::primitives::Aabb;
use bevy::core_pipeline::core_3d::{AlphaMask3d, Opaque3d};
use bevy::pbr::RenderMeshInstances;
use bevy::prelude::*;
use bevy::render::batching::sort_binned_render_phase;
use bevy::render::render_phase::{BinnedPhaseItem, ViewBinnedRenderPhases};
use bevy::render::sync_world::{MainEntity, MainEntityHashMap};
use bevy::render::view::ExtractedView;
use bevy::render::{Extract, ExtractSchedule, Render, RenderApp, RenderSystems};

#[derive(Component)]
pub(crate) struct Spread;

#[derive(Resource, Default)]
struct Spreads(MainEntityHashMap<(Vec3, Vec3)>);

pub(crate) fn build(app: &mut App) {
    let Some(render) = app.get_sub_app_mut(RenderApp) else { return };
    render.init_resource::<Spreads>().add_systems(ExtractSchedule, extract).add_systems(
        Render,
        (
            order::<Opaque3d>.after(sort_binned_render_phase::<Opaque3d>),
            order::<AlphaMask3d>.after(sort_binned_render_phase::<AlphaMask3d>),
        )
            .in_set(RenderSystems::PhaseSort),
    );
}

fn extract(
    mut spreads: ResMut<Spreads>,
    meshes: Extract<Query<(Entity, &Aabb, &GlobalTransform, &ViewVisibility), With<Spread>>>,
) {
    spreads.0.clear();
    for (entity, aabb, at, seen) in &meshes {
        if seen.get() {
            let (lo, hi) = (at.transform_point(aabb.min().into()), at.transform_point(aabb.max().into()));
            spreads.0.insert(MainEntity::from(entity), (lo.min(hi), lo.max(hi)));
        }
    }
}

fn key(d: f32) -> u32 {
    d.max(0.0).to_bits()
}

fn band(d: f32) -> u8 {
    match d {
        d if d < 16.0 => 0,
        d if d < 64.0 => 1,
        _ => 2,
    }
}

fn order<P: BinnedPhaseItem>(
    mut phases: ResMut<ViewBinnedRenderPhases<P>>,
    views: Query<&ExtractedView>,
    instances: Res<RenderMeshInstances>,
    spreads: Res<Spreads>,
) where
    P::BatchSetKey: Ord,
    P::BinKey: Ord,
{
    let RenderMeshInstances::CpuBuilding(instances) = &*instances else { return };
    for view in &views {
        let Some(phase) = phases.get_mut(&view.retained_view_entity) else { continue };
        if !phase.multidrawable_meshes.is_empty() || phase.batchable_meshes.len() < 2 {
            continue;
        }
        let eye = view.world_from_view.translation();
        let far = |entity: &MainEntity| match spreads.0.get(entity) {
            Some(&(lo, hi)) => eye.clamp(lo, hi).distance(eye),
            None => instances
                .get(entity)
                .map_or(f32::MAX, |i| i.transforms.world_from_local.translation.distance(eye)),
        };
        for bin in phase.batchable_meshes.values_mut() {
            if bin.entities().len() > 1 {
                bin.sort_entities_by_key(|entity| key(far(entity)));
            }
        }
        phase.batchable_meshes.sort_by_cached_key(|(set, bin_key), bin| {
            let near = bin.entities().keys().next().map_or(f32::MAX, far);
            (band(near), set.clone(), bin_key.clone())
        });
    }
}
