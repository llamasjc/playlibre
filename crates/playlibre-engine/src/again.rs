//! In most frames the same things are in view as in the last one, and only the
//! camera, some parts and the interface are other than they were. Those draw what
//! was made ready before once more: the lists of what is in view, batches,
//! textures and bind groups.

use std::any::TypeId;

use bevy::camera::CameraOutputMode;
use bevy::camera::primitives::{Aabb, CascadesFrusta, Frustum};
use bevy::camera::visibility::{CascadesVisibleEntities, VisibleEntities};
use bevy::core_pipeline::core_3d::Transparent3d;
use bevy::core_pipeline::prepass::{PreviousViewData, PreviousViewUniforms, ViewPrepassTextures};
use bevy::ecs::archetype::ArchetypeId;
use bevy::ecs::change_detection::ComponentTicks;
use bevy::ecs::change_detection::Tick;
use bevy::ecs::component::ComponentId;
use bevy::gizmos::{GizmoAsset, GizmoHandles};
use bevy::light::cluster::Clusters;
use bevy::light::{Cascades, DirectionalLightShadowMap, PointLightShadowMap};
use bevy::math::{Vec3A, Vec4Swizzles};
use bevy::pbr::decal::ForwardDecalMaterial;
use bevy::pbr::{
    ChangedMeshes, EntitiesNeedingSpecialization, LightMeta, MeshCullingDataBuffer, MeshInputUniform,
    MeshUniform, MeshesToReextractNextFrame, MovingShadows, RenderMeshInstances, SkinUniforms,
    Transmissive3d, ViewClusterBindings,
};
use bevy::prelude::*;
use bevy::render::batching::gpu_preprocessing::{
    BatchedInstanceBuffers, GpuPreprocessingMode, GpuPreprocessingSupport,
};
use bevy::render::globals::GlobalsBuffer;
use bevy::render::gpu_readback::Readback;
use bevy::render::render_phase::{SortedPhaseItem, ViewRangefinder3d, ViewSortedRenderPhases};
use bevy::render::render_resource::{BufferId, PipelineCache};
use bevy::render::storage::ShaderBuffer;
use bevy::render::sync_world::{RenderEntity, SyncToRenderWorld, TemporaryRenderEntity};
use bevy::render::view::screenshot::Screenshot;
use bevy::render::view::{ExtractedView, ViewUniforms};
use bevy::render::{Extract, ExtractSchedule, Render, RenderApp, RenderSystems, SameScene};
use bevy::shader::Shader;

use crate::clouds::CloudMaterial;
use crate::highlights::HighlightLooks;
use crate::sky::SkyMaterial;
use crate::sprites::SpriteMaterial;
use crate::view::{CameraRig, DecalMaterial};

/// The drawing systems that also run in such frames, by part of their path.
pub(crate) const AGAIN: &[&str] = &[
    "playlibre_engine::again::",
    // Handing over.
    "::clear_sparse_buffer_jobs",
    "::extract_frame_count",
    "::extract_meshes_for_gpu_building",
    "::extract_moved_lights",
    "::extract_skins",
    "::extract_time",
    "::extract_windows",
    "extract_resource<playlibre_engine::shadow_hold::Kept",
    // Drawing.
    "::apply_extract_commands",
    "::begin_diagnostics_frame",
    "::collect_meshes_for_gpu_building",
    "::create_surfaces",
    "::move_lights",
    "::prepare_clustering_bind_groups",
    "::prepare_clusters_for_gpu_clustering",
    "::prepare_globals_buffer",
    "::prepare_skins",
    "::prepare_view_uniforms",
    "::prepare_windows",
    "::process_pipeline_queue_system",
    "::render_system",
    "::renew_view_targets",
    "::upload_view_gpu_clustering_buffers",
    "::write_indirect_parameters_buffers",
    "::write_instance_input_buffers",
    "::write_mesh_culling_data_buffer",
    "playlibre_engine::highlights::extract_areas",
    "playlibre_engine::highlights::extract_pieces",
    "playlibre_engine::highlights::prepare_pieces",
    "playlibre_engine::shadow_hold::skip",
    "playlibre_tests::view::note_drawn",
];

/// The ones that only run in them if a buffer had to be replaced.
pub(crate) const REBIND: &[&str] = &[
    "::prepare_depth_of_field_global_bind_group",
    "::prepare_mesh_bind_groups",
    "::prepare_mesh_view_bind_groups",
    "::prepare_prepass_view_bind_group",
    "::prepare_preprocess_bind_groups",
    "::prepare_ssao_bind_groups",
];

/// Also run in game frames that draw the same things.
pub(crate) const STEPPED: &[&str] = &[
    // Handing over.
    "::extract_egui_camera_view_system",
    "::extract_texture_pieces_system",
    "extract_resource<bevy_egui::",
    "playlibre_engine::highlights::extract_looks",
    "playlibre_engine::sprites::take",
    "playlibre::ui_screen::forget",
    // Drawing.
    "::prepare_egui_render_target_data_system",
    "::prepare_egui_transforms_system",
    "::queue_bind_groups_system",
    "::write_texture_pieces_system",
    "playlibre_engine::highlights::write_looks",
    "playlibre_engine::ready::look",
    "playlibre_engine::sprites::upload",
    "playlibre::ui_screen::lift",
];

/// Whether the system of that path is one of [`STEPPED`].
pub fn runs_after_steps(path: &str) -> bool {
    STEPPED.iter().any(|part| path.contains(part))
}

/// Done by [`forget_temporary`] here.
pub(crate) const NEVER: &str = "::despawn_temporary_entities<";

/// While this is in the drawing world, every frame is drawn in full. For tests.
#[derive(Resource)]
pub struct DrawInFull;

#[derive(Resource, Default)]
struct Bound {
    buffers: [Option<BufferId>; 9],
    replaced: bool,
    /// A frame was drawn in full, so there is something to draw again.
    ready: bool,
}

pub(crate) fn same(world: &World) -> bool {
    world.get_resource::<SameScene>().is_some_and(|same| same.0)
}

/// Whether this frame came after a game step (or after none at all).
#[derive(Resource, Default)]
struct AfterStep(bool);

/// Whether this frame draws the same things as the last one, after a step.
pub fn same_after_step(world: &World) -> bool {
    same(world) && after_step(world)
}

pub(crate) fn after_step(world: &World) -> bool {
    world.get_resource::<AfterStep>().is_none_or(|after| after.0)
}

pub(crate) fn rebind(world: &World) -> bool {
    !same(world) || world.get_resource::<Bound>().is_none_or(|bound| bound.replaced)
}

pub(crate) fn build(app: &mut App) {
    app.init_resource::<Unwatched>().init_resource::<Synced>().add_observer(synced).add_observer(unsynced);
    let Some(render) = app.get_sub_app_mut(RenderApp) else { return };
    let Some(mut extract) = render.take_extract() else { return };
    let mut temporary = None;
    let mut watch = Watch::default();
    let mut order = Vec::new();
    render
        .init_resource::<SameScene>()
        .init_resource::<Bound>()
        .init_resource::<AfterStep>()
        .add_systems(ExtractSchedule, extract_moved_cameras.run_if(resource_equals(SameScene(true))))
        .add_systems(
            Render,
            (
                renew_prepass
                    .in_set(RenderSystems::PrepareResources)
                    .run_if(resource_equals(SameScene(true))),
                look_at_buffers
                    .after(RenderSystems::PrepareResourcesFlush)
                    .before(RenderSystems::PrepareBindGroups),
            ),
        )
        .set_extract(move |main, render| {
            let between = crate::between::was_between(main);
            // (It has to look in each game frame, whatever `ready` says.)
            let same = (between || watch.nothing_new(main, render))
                && ready(render)
                && in_order(main, render, &mut order);
            render.insert_resource(SameScene(same));
            render.insert_resource(AfterStep(!between));
            if !same {
                forget_temporary(render, &mut temporary);
            }
            extract(main, render);
        });
}

fn ready(render: &World) -> bool {
    render.get_resource::<Bound>().is_some_and(|bound| bound.ready)
        && !render.contains_resource::<DrawInFull>()
        && !crate::schedules::smooths_over_time(render)
        && matches!(render.get_resource(), Some(RenderMeshInstances::GpuBuilding(_)))
        && render.get_resource::<MeshesToReextractNextFrame>().is_some_and(|meshes| meshes.is_empty())
        && render
            .get_resource::<GpuPreprocessingSupport>()
            .is_some_and(|support| support.max_supported_mode == GpuPreprocessingMode::Culling)
}

/// More pairs than this are not looked at.
const SWAPPED: usize = 400;

/// Whether what is see-through would still look the same in the order it was
/// last drawn in, now that the cameras and the things have moved. Two things
/// that swapped places only matter where one covers the other.
fn in_order(main: &World, render: &World, kept: &mut Vec<(f32, Entity)>) -> bool {
    fn fine<I: SortedPhaseItem>(
        main: &World,
        render: &World,
        kept: &mut Vec<(f32, Entity)>,
        distance: fn(&I, &ViewRangefinder3d) -> f32,
    ) -> bool {
        let Some(phases) = render.get_resource::<ViewSortedRenderPhases<I>>() else { return true };
        phases.iter().filter(|(_, phase)| phase.items.len() > 1).all(|(view, phase)| {
            let camera = view.main_entity.id();
            let (Some(at), Some(camera)) = (main.get::<GlobalTransform>(camera), main.get::<Camera>(camera))
            else {
                return false;
            };
            let clip = camera.clip_from_view() * at.to_matrix().inverse();
            let range = ViewRangefinder3d::from_world_from_view(&at.affine());
            // Sorts them again, one by one, to come by each pair that swapped.
            let mut left = SWAPPED;
            kept.clear();
            phase.items.values().all(|item| {
                let (far, entity) = (distance(item, &range), item.main_entity().id());
                let mut place = kept.len();
                while place > 0 && kept[place - 1].0 > far {
                    place -= 1;
                    let covered = |entity| covered(main, &clip, entity);
                    let pair = covered(entity).zip(covered(kept[place].1));
                    if left == 0 || !pair.is_some_and(|(a, b)| apart(a, b)) {
                        return false;
                    }
                    left -= 1;
                }
                kept.insert(place, (far, entity));
                true
            })
        })
    }
    fine::<Transparent3d>(main, render, kept, |item, range| item.sorting_info.sort_distance(range))
        && fine::<Transmissive3d>(main, render, kept, |item, range| item.sorting_info.sort_distance(range))
}

/// The part of the picture that a thing may cover, from -1 to 1 each way. None
/// when that is not known.
fn covered(main: &World, clip_from_world: &Mat4, entity: Entity) -> Option<Rect> {
    let (at, bounds) = (main.get::<GlobalTransform>(entity)?, main.get::<Aabb>(entity)?);
    let clip = *clip_from_world * at.to_matrix();
    let (mut min, mut max) = (Vec2::MAX, Vec2::MIN);
    for corner in 0..8 {
        let side = |bit: u8| if corner & bit == 0 { -1.0 } else { 1.0 };
        let corner = bounds.center + bounds.half_extents * Vec3A::new(side(1), side(2), side(4));
        let point = clip * corner.extend(1.0);
        // (A corner behind the eye.)
        if point.w < 1e-3 {
            return None;
        }
        let point = point.xy() / point.w;
        (min, max) = (min.min(point), max.max(point));
    }
    Some(Rect { min, max })
}

/// Whether no point of the picture is in both. They may touch.
fn apart(a: Rect, b: Rect) -> bool {
    /// Some pixels.
    const NEAR: f32 = 0.005;
    let picture = Rect { min: Vec2::splat(-1.0), max: Vec2::ONE };
    a.intersect(b.inflate(NEAR)).intersect(picture.inflate(NEAR)).is_empty()
}

type Temporary = QueryState<Entity, With<TemporaryRenderEntity>>;

/// Bevy does this at the end of each frame, but the next one may draw them too.
fn forget_temporary(render: &mut World, query: &mut Option<Temporary>) {
    let query = query.get_or_insert_with(|| render.query_filtered());
    let old: Vec<Entity> = query.iter(render).collect();
    for entity in old {
        render.despawn(entity);
    }
}

fn extract_moved_cameras(
    cameras: Extract<Query<(RenderEntity, &GlobalTransform, &Camera, &Frustum)>>,
    mut views: Query<(&mut ExtractedView, &mut Frustum)>,
) {
    for (entity, at, camera, now) in &cameras {
        if let Ok((mut view, mut frustum)) = views.get_mut(entity) {
            view.world_from_view = *at;
            view.clip_from_view = camera.clip_from_view();
            *frustum = *now;
        }
    }
}

fn renew_prepass(views: Query<&ViewPrepassTextures>) {
    for textures in &views {
        if let Some(depth) = &textures.depth {
            depth.prepare_for_new_frame();
        }
        for colour in [&textures.normal, &textures.motion_vectors].into_iter().flatten() {
            colour.prepare_for_new_frame();
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn look_at_buffers(
    mut bound: ResMut<Bound>,
    views: Res<ViewUniforms>,
    previous_views: Res<PreviousViewUniforms>,
    lights: Res<LightMeta>,
    globals: Res<GlobalsBuffer>,
    meshes: Option<Res<BatchedInstanceBuffers<MeshUniform, MeshInputUniform>>>,
    culling: Option<Res<MeshCullingDataBuffer>>,
    skins: Res<SkinUniforms>,
    clusters: Query<(), Changed<ViewClusterBindings>>,
) {
    let meshes = meshes.as_ref();
    let buffers = [
        views.uniforms.buffer(),
        previous_views.uniforms.buffer(),
        lights.view_gpu_lights.buffer(),
        globals.buffer.buffer(),
        meshes.and_then(|m| m.current_input_buffer.buffer().buffer()),
        meshes.and_then(|m| m.previous_input_buffer.buffer()),
        culling.as_ref().and_then(|c| c.buffer()),
        Some(&skins.current_buffer),
        Some(&skins.prev_buffer),
    ]
    .map(|buffer| buffer.map(|b| b.id()));
    bound.replaced = buffers != bound.buffers || !clusters.is_empty();
    bound.buffers = buffers;
    bound.ready = true;
}

/// Counts what was made or removed that the render world has a copy of.
#[derive(Resource, Default)]
struct Synced(u32);

fn synced(_: On<Add<SyncToRenderWorld>>, mut synced: ResMut<Synced>) {
    synced.0 = synced.0.wrapping_add(1);
}

fn unsynced(_: On<Remove<SyncToRenderWorld>>, mut synced: ResMut<Synced>) {
    synced.0 = synced.0.wrapping_add(1);
}

/// Components of cameras and lights that make no other picture when they
/// change, or that [`STEPPED`] and [`AGAIN`] hand over.
#[derive(Resource)]
struct Unwatched(Vec<ComponentId>);

impl FromWorld for Unwatched {
    fn from_world(world: &mut World) -> Self {
        Self(vec![
            // (Looked at by [`Watch`].)
            world.register_component::<Camera>(),
            world.register_component::<GlobalTransform>(),
            world.register_component::<VisibleEntities>(),
            world.register_component::<CascadesVisibleEntities>(),
            // (Handed over.)
            world.register_component::<Transform>(),
            world.register_component::<Projection>(),
            world.register_component::<Frustum>(),
            world.register_component::<PreviousViewData>(),
            world.register_component::<Cascades>(),
            world.register_component::<CascadesFrusta>(),
            world.register_component::<MovingShadows>(),
            // (Only for the main world.)
            world.register_component::<Clusters>(),
            world.register_component::<CameraRig>(),
        ])
    }
}

/// Says that nothing has to be drawn anew when a camera's `C` changes.
pub fn leave_unwatched<C: Component>(app: &mut App) {
    let id = app.world_mut().register_component::<C>();
    app.world_mut().get_resource_or_init::<Unwatched>().0.push(id);
}

/// For how many frames everything is made ready again after something changed.
/// What was loaded may be used a frame later.
const SETTLE: u32 = 3;

type Copied = Or<(With<Screenshot>, With<Readback>)>;
type Watched = Or<(With<Camera>, With<DirectionalLight>, With<PointLight>, With<SpotLight>)>;

/// Finds out whether a game frame has to be made ready in full.
#[derive(Default)]
struct Watch {
    last: Option<Tick>,
    /// Frames until the last change is behind.
    settling: u32,
    synced: u32,
    queries: Option<(QueryState<EntityRef<'static>, Watched>, QueryState<(), Copied>)>,
    /// Each camera and light, and what it is made of.
    kinds: Vec<(Entity, ArchetypeId)>,
    kinds_now: Vec<(Entity, ArchetypeId)>,
    lenses: Vec<Lens>,
    lenses_now: Vec<Lens>,
    lists: Vec<Vec<Entity>>,
    highlights: (bool, u64),
    resources: Vec<ComponentId>,
}

/// What of a [`Camera`] is not handed over by [`extract_moved_cameras`].
#[derive(PartialEq)]
struct Lens {
    viewport: Option<(UVec2, UVec2)>,
    size: Option<UVec2>,
    order: isize,
    active: bool,
    clear: (bool, Option<Color>),
    written: bool,
}

impl Watch {
    /// Whether the same things as in the last game frame are to be drawn.
    fn nothing_new(&mut self, main: &mut World, render: &World) -> bool {
        let now = main.change_tick();
        let last = self.last.replace(now);
        // Each of these keeps what it saw, so all of them have to look.
        let views = self.same_views(main, last, now);
        let synced = main.resource::<Synced>().0;
        let synced = std::mem::replace(&mut self.synced, synced) == synced;
        let highlights = main.get_resource().map_or((false, 0), HighlightLooks::drawn);
        let highlights = std::mem::replace(&mut self.highlights, highlights) == highlights;
        if self.resources.is_empty() {
            self.resources = watched_resources(main);
        }
        let changed = |id: &ComponentId| {
            let ticks = main.get_resource_change_ticks_by_id(*id);
            ticks.is_some_and(|ticks| last.is_none_or(|last| ticks.is_changed(last, now)))
        };
        let (kinds, lists) = views;
        let same = kinds
            && synced
            && highlights
            && !self.resources.iter().any(changed)
            && main.get_resource().is_some_and(ChangedMeshes::same_shapes)
            && !dressed::<StandardMaterial>(main)
            && !dressed::<DecalMaterial>(main)
            && !dressed::<SpriteMaterial>(main)
            && !dressed::<CloudMaterial>(main)
            && !dressed::<SkyMaterial>(main)
            && !dressed::<ForwardDecalMaterial<StandardMaterial>>(main)
            && !main
                .get_resource::<GizmoHandles>()
                .is_some_and(|g| g.handles().values().any(Option::is_some))
            && render.get_resource::<PipelineCache>().is_some_and(|c| c.waiting_pipelines().next().is_none());
        self.settling = match (same, lists) {
            (false, _) => SETTLE,
            // What came into view was loaded long ago.
            (true, false) => self.settling.saturating_sub(1).max(1),
            (true, true) => self.settling.saturating_sub(1),
        };
        self.settling == 0
    }

    fn same_views(&mut self, main: &mut World, last: Option<Tick>, now: Tick) -> (bool, bool) {
        let (cameras, copies) =
            self.queries.get_or_insert_with(|| (main.query_filtered(), main.query_filtered()));
        // (Pictures of the screen are taken in frames made ready in full. The
        // first of them brings an archetype of its own.)
        copies.update_archetypes(main);
        let mut same = last.is_some() && copies.is_empty(main, Tick::new(0), now);
        let Some(unwatched) = main.get_resource::<Unwatched>() else { return (false, false) };
        let news = |ticks: Option<ComponentTicks>| {
            ticks.is_some_and(|ticks| last.is_none_or(|last| ticks.is_changed(last, now)))
        };
        let mut lists = true;
        self.kinds_now.clear();
        self.lenses_now.clear();
        let mut at = 0;
        let mut look = |list: &Vec<Entity>| {
            if at == self.lists.len() {
                self.lists.push(Vec::new());
            }
            let kept = &mut self.lists[at];
            at += 1;
            let same = *kept == *list;
            if !same {
                kept.clone_from(list);
            }
            same
        };
        cameras.update_archetypes(main);
        for entity in cameras.iter_manual(main) {
            let archetype = entity.archetype();
            self.kinds_now.push((entity.id(), archetype.id()));
            same &= !archetype
                .components()
                .iter()
                .any(|id| news(entity.get_change_ticks_by_id(*id)) && !unwatched.0.contains(id));
            if let Some(camera) = entity.get::<Camera>() {
                self.lenses_now.push(Lens::of(camera));
            } else if news(entity.get_change_ticks::<GlobalTransform>()) {
                // (Lamps without shadows are handed over.)
                same &= !entity.contains::<DirectionalLight>()
                    && !entity.get::<PointLight>().is_some_and(|l| l.shadow_maps_enabled)
                    && !entity.get::<SpotLight>().is_some_and(|l| l.shadow_maps_enabled);
            }
            for list in entity.get::<VisibleEntities>().iter().flat_map(|v| v.entities.values()) {
                lists &= look(list);
            }
            let cascades = entity.get::<CascadesVisibleEntities>();
            for list in cascades.iter().flat_map(|v| v.entities.values()).flatten() {
                lists &= look(&list.entities);
            }
        }
        same &= self.kinds == self.kinds_now && self.lenses == self.lenses_now;
        std::mem::swap(&mut self.kinds, &mut self.kinds_now);
        std::mem::swap(&mut self.lenses, &mut self.lenses_now);
        (same, lists)
    }
}

impl Lens {
    fn of(camera: &Camera) -> Self {
        Self {
            viewport: camera.viewport.as_ref().map(|v| (v.physical_position, v.physical_size)),
            size: camera.physical_target_size(),
            order: camera.order,
            active: camera.is_active,
            clear: match camera.clear_color {
                ClearColorConfig::Default => (true, None),
                ClearColorConfig::Custom(colour) => (true, Some(colour)),
                ClearColorConfig::None => (false, None),
            },
            written: matches!(camera.output_mode, CameraOutputMode::Write { .. }),
        }
    }
}

/// Whether some mesh got another material of this kind, or lost it.
fn dressed<M: Material>(main: &World) -> bool {
    main.get_resource::<EntitiesNeedingSpecialization<M>>()
        .is_some_and(|meshes| !meshes.changed.is_empty() || !meshes.removed.is_empty())
}

/// The resources that anything drawn may be made from.
fn watched_resources(main: &World) -> Vec<ComponentId> {
    fn of<R: Resource>(main: &World) -> Option<ComponentId> {
        main.components().get_valid_id(TypeId::of::<R>())
    }
    fn news<A: Asset>(main: &World) -> Option<ComponentId> {
        of::<Messages<AssetEvent<A>>>(main)
    }
    [
        news::<Mesh>(main),
        news::<Image>(main),
        news::<Shader>(main),
        news::<ShaderBuffer>(main),
        news::<GizmoAsset>(main),
        news::<StandardMaterial>(main),
        news::<DecalMaterial>(main),
        news::<SpriteMaterial>(main),
        news::<CloudMaterial>(main),
        news::<SkyMaterial>(main),
        news::<ForwardDecalMaterial<StandardMaterial>>(main),
        of::<GlobalAmbientLight>(main),
        of::<ClearColor>(main),
        of::<DirectionalLightShadowMap>(main),
        of::<PointLightShadowMap>(main),
    ]
    .into_iter()
    .flatten()
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_covers_what() {
        let mut world = World::new();
        let lens = PerspectiveProjection { fov: 1.0, aspect_ratio: 1.0, ..default() };
        let clip = bevy::camera::CameraProjection::get_clip_from_view(&lens);
        let mut covers = |x: f32, z: f32, size: Vec3| {
            let at = GlobalTransform::from(Transform::from_xyz(x, 0.0, z).with_scale(size));
            let unit = Aabb { center: Vec3A::ZERO, half_extents: Vec3A::splat(0.5) };
            let entity = world.spawn((at, unit)).id();
            covered(&world, &clip, entity)
        };
        let ahead = covers(0.0, -10.0, Vec3::ONE).unwrap();
        assert!(!apart(ahead, covers(0.0, -20.0, Vec3::ONE).unwrap()));
        assert!(!apart(ahead, covers(1.4, -20.0, Vec3::ONE).unwrap()));
        assert!(apart(ahead, covers(1.8, -20.0, Vec3::ONE).unwrap()));
        // A long one next to it, and two that are both out of the picture.
        assert!(apart(ahead, covers(2.0, -20.0, Vec3::new(0.5, 30.0, 0.5)).unwrap()));
        let far_right = covers(20.0, -20.0, Vec3::ONE).unwrap();
        assert!(apart(far_right, far_right));
        assert!(covers(0.0, 0.0, Vec3::ONE).is_none());
    }
}
