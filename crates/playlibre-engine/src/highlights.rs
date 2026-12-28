//! Highlights: a screen mask of the parts, filled flat and outlined at a fixed width.

use std::any::TypeId;
use std::collections::HashMap;
use std::ops::Range;

use bevy::asset::{embedded_asset, load_embedded_asset};
use bevy::camera::Viewport;
use bevy::camera::primitives::Aabb;
use bevy::camera::visibility::VisibilityClass;
use bevy::core_pipeline::FullscreenShader;
use bevy::core_pipeline::core_3d::{CORE_3D_DEPTH_FORMAT, KeepDepth, main_transparent_pass_3d};
use bevy::core_pipeline::schedule::{Core3d, Core3dSystems};
use bevy::core_pipeline::tonemapping::{TonemappingToOutput, tonemapping};
use bevy::ecs::entity::{EntityHash, EntityHashSet};
use bevy::ecs::system::SystemParamItem;
use bevy::ecs::system::lifetimeless::SRes;
use bevy::math::FloatOrd;
use bevy::mesh::skinning::SkinnedMesh;
use bevy::mesh::{MeshTag, MeshVertexBufferLayoutRef};
use bevy::pbr::{
    DrawMesh, MeshInputUniform, MeshPipeline, MeshPipelineKey, MeshPipelineSystems,
    MeshPipelineViewLayoutKey, MeshUniform, RenderMeshInstances, SetMeshBindGroup, SetMeshViewBindGroup,
    SetMeshViewEmptyBindGroup, ViewKeyCache,
};
use bevy::platform::collections::HashSet;
use bevy::prelude::*;
use bevy::render::batching::gpu_preprocessing::{
    IndirectParametersMetadata, UntypedPhaseIndirectParametersBuffers,
};
use bevy::render::batching::{GetBatchData, GetFullBatchData};
use bevy::render::camera::ExtractedCamera;
use bevy::render::extract_component::{ExtractComponent, ExtractComponentPlugin};
use bevy::render::mesh::RenderMesh;
use bevy::render::mesh::allocator::MeshAllocator;
use bevy::render::render_asset::{ExtractedAssets, RenderAssets};
use bevy::render::render_phase::{
    AddRenderCommand, CachedRenderPipelinePhaseItem, DrawFunctionId, DrawFunctions, PhaseItem,
    PhaseItemExtraIndex, SetItemPipeline, SortedPhaseItem, SortedRenderPhasePlugin, ViewSortedRenderPhases,
    sort_phase_system,
};
use bevy::render::render_resource::binding_types::{sampler, texture_2d, uniform_buffer};
use bevy::render::render_resource::{
    BindGroupEntries, BindGroupLayoutDescriptor, BindGroupLayoutEntries, BlendComponent, BlendFactor,
    BlendOperation, BlendState, CachedRenderPipelineId, ColorTargetState, ColorWrites, CompareFunction,
    DepthStencilState, Extent3d, FilterMode, FragmentState, LoadOp, MultisampleState, Operations,
    PipelineCache, PrimitiveState, RenderPassColorAttachment, RenderPassDescriptor, RenderPipelineDescriptor,
    Sampler, SamplerBindingType, SamplerDescriptor, ShaderStages, ShaderType, SpecializedMeshPipeline,
    SpecializedMeshPipelineError, SpecializedMeshPipelines, SpecializedRenderPipeline,
    SpecializedRenderPipelines, StoreOp, TextureDescriptor, TextureDimension, TextureFormat,
    TextureSampleType, TextureUsages, UniformBuffer, VertexState,
};
use bevy::render::renderer::{RenderContext, RenderDevice, RenderQueue, ViewQuery};
use bevy::render::sync_world::{MainEntity, RenderEntity};
use bevy::render::texture::{CachedTexture, TextureCache};
use bevy::render::view::{
    ExtractedView, Msaa, RenderVisibleEntities, RetainedViewEntity, ViewDepthStencilTexture, ViewTarget,
};
use bevy::render::{
    Extract, GpuResourceAppExt, Render, RenderApp, RenderDebugFlags, RenderStartup, RenderSystems,
};
use bevy::shader::Shader;
use nonmax::NonMaxU32;
use playlibre_instance::{ClassKind, InstanceId, Property};

use crate::part_changes::{FILE, MESH, PLACE, PartChanges, SHAPE, SURFACE};
use crate::view::{EngineState, PartEntities, PartLink, PartMeshes};

pub(crate) const SLOTS: usize = 32;

const MASK_FORMAT: TextureFormat = TextureFormat::Rgba8Unorm;
const TILES_FORMAT: TextureFormat = TextureFormat::R8Unorm;
/// Pixels across each tile, as in highlight.wesl and highlight_tiles.wesl.
const TILE: u32 = 32;

#[derive(Component, Clone, Copy, ExtractComponent)]
#[extract_app(RenderApp)]
#[extract_component_filter(Changed<HighlightPiece>)]
pub(crate) struct HighlightPiece {
    slot: u32,
    occluded: bool,
}

#[derive(Resource, Clone, Default)]
pub(crate) struct HighlightLooks {
    fill: [Vec4; SLOTS],
    line: [Vec4; SLOTS],
    shown: bool,
    pieces: u64,
}

impl HighlightLooks {
    /// Whether any are drawn, and a number that changes with what they are on.
    pub(crate) fn drawn(&self) -> (bool, u64) {
        (self.shown, self.pieces)
    }
}

#[derive(bevy::ecs::schedule::SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct Painted;

#[derive(Resource, Default)]
struct Pieces(HashMap<(InstanceId, InstanceId), Entity>);

/// What the pieces were last made from, so a frame where none of it changed
/// skips going through every highlighted part again (a highlight over a
/// big model has a thousand of them).
#[derive(Resource, Default)]
struct Kept {
    /// The tree's address, and where its log of changed instances was read
    /// up to.
    tree: usize,
    epoch: u64,
    read: usize,
    /// Each highlight in its slot, whether it is hidden behind things, and
    /// its parts.
    slots: Vec<(InstanceId, bool, Vec<InstanceId>)>,
    /// What each highlight is on, and everything in that.
    targets: Vec<(InstanceId, bool, InstanceId)>,
    members: HashSet<InstanceId>,
    /// Where the log of instances put somewhere else was read up to.
    arranged_epoch: u64,
    arranged: usize,
    /// The highlights and their parts, and the parts' drawn entities.
    watched: HashSet<InstanceId>,
    drawn: EntityHashSet,
    /// Parts that had no drawn entity yet (copied from the tree instead).
    undrawn: Vec<InstanceId>,
    valid: bool,
    changes: u64,
}

pub(crate) fn build(app: &mut App) {
    app.init_resource::<PartChanges>()
        .init_resource::<HighlightLooks>()
        .init_resource::<Pieces>()
        .init_resource::<Kept>()
        .add_systems(
            PostUpdate,
            sync_highlights
                .after(crate::clusters::cluster_parts)
                .before(bevy::transform::TransformSystems::Propagate),
        );
    if app.get_sub_app(RenderApp).is_none() {
        return;
    }
    embedded_asset!(app, "highlight_mask.wesl");
    embedded_asset!(app, "highlight_tiles.wesl");
    embedded_asset!(app, "highlight.wesl");
    app.add_plugins((
        ExtractComponentPlugin::<HighlightPiece>::default(),
        SortedRenderPhasePlugin::<MaskItem, MaskPipeline>::new(RenderDebugFlags::default()),
    ));
    let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
    render_app
        .init_gpu_resource::<SpecializedMeshPipelines<MaskPipeline>>()
        .init_gpu_resource::<SpecializedRenderPipelines<PaintPipeline>>()
        .init_resource::<DrawFunctions<MaskItem>>()
        .init_resource::<ViewSortedRenderPhases<MaskItem>>()
        .init_resource::<HighlightLooks>()
        .init_gpu_resource::<PaintUniform>()
        .add_render_command::<MaskItem, DrawMask>()
        .add_systems(RenderStartup, init_pipelines.after(MeshPipelineSystems))
        .add_systems(
            ExtractSchedule,
            (extract, extract_areas, extract_looks.run_if(crate::again::same_after_step)),
        )
        .add_systems(
            Render,
            write_looks.in_set(RenderSystems::PrepareResources).run_if(crate::again::same_after_step),
        )
        .add_systems(
            Render,
            (
                queue_pieces.in_set(RenderSystems::QueueMeshes),
                sort_phase_system::<MaskItem>.in_set(RenderSystems::PhaseSort),
                prepare_masks.in_set(RenderSystems::PrepareResources),
            ),
        )
        .add_systems(Core3d, draw_mask.after(main_transparent_pass_3d).in_set(Core3dSystems::MainPass))
        .add_systems(Core3d, paint.after(tonemapping).in_set(Painted).in_set(Core3dSystems::PostProcess));
}

fn linear(c: Vec3, transparency: f32) -> Vec4 {
    let l = LinearRgba::from(Color::srgb(c.x, c.y, c.z));
    Vec4::new(l.red, l.green, l.blue, (1.0 - transparency).clamp(0.0, 1.0))
}

type PartView = (&'static Mesh3d, &'static Transform, Has<SkinnedMesh>);

#[allow(clippy::too_many_arguments)]
fn sync_highlights(
    engine: NonSend<EngineState>,
    part_meshes: Option<Res<PartMeshes>>,
    entities: Option<Res<PartEntities>>,
    drawn: Query<PartView, crate::clusters::Parts>,
    mut copies: Query<(&mut Mesh3d, &mut Transform, &mut MeshTag, &mut HighlightPiece), Without<PartLink>>,
    changes: Res<PartChanges>,
    mut pieces: ResMut<Pieces>,
    mut looks: ResMut<HighlightLooks>,
    mut kept: ResMut<Kept>,
    mut commands: Commands,
    time: Res<Time>,
) {
    let Some(part_meshes) = part_meshes else { return };
    let hidden = crate::view::view_hidden();
    let tree = engine.tree.borrow();
    // Each highlight: its id, fill, outline, whether things hide it, and
    // what it is on (its parts are found below, only when needed).
    let mut wanted: Vec<(InstanceId, Vec4, Vec4, bool, InstanceId)> = Vec::new();
    if !hidden {
        let shimmer = (time.elapsed_secs() * 5.0).sin() * 0.5 + 0.5;
        for id in tree.descendants_of_class(tree.workspace(), ClassKind::ForceField) {
            if tree.get_bool(id, Property::Visible) == Some(false) {
                continue;
            }
            let Some(target) = tree.parent(id).ok().flatten() else { continue };
            wanted.push((
                id,
                linear(Vec3::new(0.55, 0.8, 1.0), 0.62 + shimmer * 0.25),
                linear(Vec3::new(0.75, 0.92, 1.0), 0.1 + shimmer * 0.5),
                true,
                target,
            ));
        }
        for id in tree.descendants_of_class(tree.root(), ClassKind::Highlight) {
            if tree.get_bool(id, Property::Enabled) != Some(true) {
                continue;
            }
            let Some(target) = tree.get_ref(id, Property::Adornee).or_else(|| tree.parent(id).ok().flatten())
            else {
                continue;
            };
            if !tree.is_descendant_of(target, tree.workspace()).unwrap_or(false) {
                continue;
            }
            wanted.push((
                id,
                linear(
                    crate::effects::colour(&tree, id, Property::FillColor),
                    crate::effects::num(&tree, id, Property::FillTransparency, 0.5),
                ),
                linear(
                    crate::effects::colour(&tree, id, Property::OutlineColor),
                    crate::effects::num(&tree, id, Property::OutlineTransparency, 0.0),
                ),
                !crate::effects::highlight_on_top(&tree, id),
                target,
            ));
        }
    }
    wanted.sort_by_key(|w| w.0);
    wanted.truncate(SLOTS - 1);
    *looks = HighlightLooks { shown: !wanted.is_empty(), pieces: kept.changes, ..default() };
    for (i, (_, fill, line, ..)) in wanted.iter().enumerate() {
        looks.fill[i + 1] = *fill;
        looks.line[i + 1] = *line;
    }

    // Nothing the pieces were made from changed: keep them as they are.
    let at = std::ptr::from_ref(&*tree) as usize;
    let targets: Vec<(InstanceId, bool, InstanceId)> =
        wanted.iter().map(|&(id, _, _, occluded, target)| (id, occluded, target)).collect();
    // The parts are the same as long as nothing went in or out of what the
    // highlights are on. (A busy game puts something somewhere every frame.)
    let (arranged_epoch, arranged) = tree.arranged_since(kept.arranged);
    let still_there = kept.valid
        && kept.tree == at
        && kept.arranged_epoch == arranged_epoch
        && kept.targets == targets
        && !arranged.iter().any(|&id| {
            let mut next = (!targets.is_empty()).then_some(id);
            while let Some(id) = next {
                if kept.members.contains(&id) {
                    return true;
                }
                next = tree.parent(id).ok().flatten();
            }
            false
        });
    let arranged = tree.arranged_len();
    let slots: Vec<(InstanceId, bool, Vec<InstanceId>)> = if still_there {
        std::mem::take(&mut kept.slots)
    } else {
        let parts_of = |&(id, occluded, target): &(InstanceId, bool, InstanceId)| {
            let mut parts =
                if tree.class(target).is_ok_and(|c| c.is_physical()) { vec![target] } else { Vec::new() };
            parts.extend(tree.descendants_of_class(target, ClassKind::Part));
            (id, occluded, parts)
        };
        targets.iter().map(parts_of).collect()
    };
    let (epoch, touched) = tree.touched_since(kept.read);
    let read = tree.touched_len();
    let same = kept.valid
        && kept.tree == at
        && kept.epoch == epoch
        && (still_there || kept.slots == slots)
        && !touched.iter().any(|id| kept.watched.contains(id))
        && !changes.of(PLACE | MESH | SHAPE | FILE | SURFACE).any(|e| kept.drawn.contains(&e))
        && !kept.undrawn.iter().any(|p| entities.as_ref().is_some_and(|e| e.0.contains_key(p)));
    kept.read = read;
    if !still_there {
        kept.members.clear();
        for &(_, _, target) in &targets {
            kept.members.insert(target);
            let _ = tree.visit_descendants(target, |id| {
                kept.members.insert(id);
            });
        }
    }
    kept.arranged = arranged;
    kept.arranged_epoch = tree.arranged_epoch();
    kept.targets = targets;
    if same {
        kept.slots = slots;
        return;
    }
    let mut class = VisibilityClass::default();
    class.push(TypeId::of::<HighlightPiece>());
    // Moving a piece is no reason to list them all again.
    let mut remade = false;
    let mut watched: HashSet<InstanceId> = HashSet::new();
    let mut watched_drawn = EntityHashSet::default();
    let mut undrawn: Vec<InstanceId> = Vec::new();
    let mut seen: HashSet<(InstanceId, InstanceId)> = HashSet::new();
    for (i, (id, occluded, parts)) in slots.iter().enumerate() {
        let (id, occluded) = (*id, *occluded);
        let slot = i + 1;
        watched.insert(id);
        for &part in parts {
            watched.insert(part);
            match entities.as_ref().and_then(|e| e.0.get(&part)) {
                Some(e) => {
                    watched_drawn.insert(*e);
                }
                None => undrawn.push(part),
            }
            if tree.get_number(part, Property::Transparency).unwrap_or(0.0) >= 0.99 {
                continue;
            }
            let own = entities
                .as_ref()
                .and_then(|e| e.0.get(&part))
                .and_then(|e| drawn.get(*e).ok())
                .filter(|(_, _, skinned)| !skinned)
                .map(|(mesh, transform, _)| (mesh.0.clone(), *transform));
            let Some((mesh, transform)) = own.or_else(|| {
                let shape = tree.part_shape(part);
                let size = crate::view::drawn_size(&tree, part, tree.get_vec3(part, Property::Size)?);
                let transform = crate::view::part_transform(
                    tree.get_vec3(part, Property::Position)?,
                    size,
                    tree.get_vec3(part, Property::Orientation).unwrap_or_default(),
                    shape,
                );
                Some((part_meshes.get(shape), transform))
            }) else {
                continue;
            };
            let key = (id, part);
            seen.insert(key);
            let tag = MeshTag::new(slot as u32);
            let piece = HighlightPiece { slot: slot as u32, occluded };
            if let Some(entity) = pieces.0.get(&key)
                && let Ok((mut m, mut t, mut g, mut p)) = copies.get_mut(*entity)
            {
                if m.0 != mesh {
                    m.0 = mesh;
                    remade = true;
                }
                t.set_if_neq(transform);
                if g.value != tag.value {
                    *g = tag;
                }
                if (p.slot, p.occluded) != (piece.slot, occluded) {
                    *p = piece;
                    remade = true;
                }
                continue;
            }
            let entity = commands
                .spawn((
                    Mesh3d(mesh),
                    transform,
                    tag,
                    piece,
                    bevy::light::NotShadowCaster,
                    Visibility::Visible,
                ))
                .insert(class.clone())
                .id();
            pieces.0.insert(key, entity);
            remade = true;
        }
    }
    pieces.0.retain(|key, entity| {
        if seen.contains(key) {
            return true;
        }
        commands.entity(*entity).despawn();
        remade = true;
        false
    });
    kept.changes += u64::from(remade);
    looks.pieces = kept.changes;
    *kept = Kept {
        tree: at,
        epoch,
        slots,
        watched,
        drawn: watched_drawn,
        undrawn,
        valid: true,
        ..std::mem::take(&mut *kept)
    };
}

/// The world box round every piece, kept until one of them changes.
#[derive(Default)]
struct Around {
    pieces: u64,
    of: Option<(Vec3, Vec3)>,
}

/// The pixels the highlights can reach; none when they are out of view.
#[derive(Component)]
struct Area(Option<URect>);

type Moving = (With<HighlightPiece>, Or<(Changed<GlobalTransform>, Changed<Aabb>)>);

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn extract(
    mut commands: Commands,
    looks: Extract<Res<HighlightLooks>>,
    cameras: Extract<Query<(Entity, &Camera), With<Camera3d>>>,
    mut phases: ResMut<ViewSortedRenderPhases<MaskItem>>,
    mut live: Local<HashSet<RetainedViewEntity>>,
) {
    commands.insert_resource(looks.clone());
    live.clear();
    if looks.shown {
        for (entity, camera) in &cameras {
            if camera.is_active {
                let view = RetainedViewEntity::new(entity.into(), None, 0);
                phases.prepare_for_new_frame(view);
                live.insert(view);
            }
        }
    }
    phases.retain(|view, _| live.contains(view));
}

/// In every frame, as the camera can turn in ones that draw the same things.
#[allow(clippy::type_complexity)]
fn extract_areas(
    mut commands: Commands,
    looks: Extract<Res<HighlightLooks>>,
    cameras: Extract<Query<(RenderEntity, &Camera, &GlobalTransform), With<Camera3d>>>,
    boxes: Extract<Query<(&GlobalTransform, Option<&Aabb>), With<HighlightPiece>>>,
    moved: Extract<Query<(), Moving>>,
    mut around: Local<Around>,
) {
    let moved = !moved.is_empty();
    if !looks.shown {
        return;
    }
    if moved || around.of.is_none() || around.pieces != looks.pieces {
        *around = Around { pieces: looks.pieces, of: box_round(boxes.iter()) };
    }
    for (drawn, camera, at) in &cameras {
        let Some(whole) = camera.physical_viewport_rect().filter(|_| camera.is_active) else { continue };
        let area = around.of.map_or(Some(whole), |around| {
            let reach = camera.physical_target_size().map_or(0, |s| reach(s.y)) + 2;
            area(camera.clip_from_view() * at.affine().inverse(), around, whole, reach)
        });
        commands.entity(drawn).insert(Area(area));
    }
}

/// For frames that draw the same things: only the colours can be new.
fn extract_looks(looks: Extract<Res<HighlightLooks>>, mut last: ResMut<HighlightLooks>) {
    if looks.shown {
        last.clone_from(&looks);
    }
}

fn write_looks(
    looks: Res<HighlightLooks>,
    mut uniform: ResMut<PaintUniform>,
    device: Res<RenderDevice>,
    queue: Res<RenderQueue>,
) {
    if looks.shown {
        uniform.0.set(PaintLooks { fill: looks.fill, line: looks.line });
        uniform.0.write_buffer(&device, &queue);
    }
}

/// `None` when some piece has no box yet.
fn box_round<'a>(
    pieces: impl Iterator<Item = (&'a GlobalTransform, Option<&'a Aabb>)>,
) -> Option<(Vec3, Vec3)> {
    let (mut lo, mut hi) = (Vec3::MAX, Vec3::MIN);
    for (at, aabb) in pieces {
        let aabb = aabb?;
        let at = at.affine();
        let middle = at.transform_point3a(aabb.center);
        let half = at.matrix3.abs() * aabb.half_extents;
        lo = lo.min((middle - half).into());
        hi = hi.max((middle + half).into());
    }
    (lo.cmple(hi).all()).then_some((lo, hi))
}

/// How far an outline goes out from its part, as in highlight.wesl.
fn reach(height: u32) -> u32 {
    (height as f32 / 400.0).max(1.0).ceil() as u32
}

fn area(clip_from_world: Mat4, (lo, hi): (Vec3, Vec3), whole: URect, reach: u32) -> Option<URect> {
    let (mut min, mut max) = (Vec2::MAX, Vec2::MIN);
    for i in 0..8 {
        let corner = Vec3::select(BVec3::new(i & 1 > 0, i & 2 > 0, i & 4 > 0), hi, lo);
        let clip = clip_from_world * corner.extend(1.0);
        if clip.w <= 1e-3 {
            return Some(whole);
        }
        let at = Vec2::new(clip.x, -clip.y) / clip.w * 0.5 + 0.5;
        min = min.min(at);
        max = max.max(at);
    }
    let (from, size) = (whole.min.as_vec2(), whole.size().as_vec2());
    let min = (from + min * size - reach as f32).floor().clamp(from, whole.max.as_vec2());
    let max = (from + max * size + reach as f32).ceil().clamp(from, whole.max.as_vec2());
    min.cmplt(max).all().then(|| URect { min: min.as_uvec2(), max: max.as_uvec2() })
}

#[derive(Resource)]
struct MaskPipeline {
    mesh_pipeline: MeshPipeline,
    shader: Handle<Shader>,
}

#[derive(Resource)]
struct PaintPipeline {
    layout: BindGroupLayoutDescriptor,
    sampler: Sampler,
    shader: Handle<Shader>,
    tiles_layout: BindGroupLayoutDescriptor,
    tiles: CachedRenderPipelineId,
}

#[derive(Resource, Default)]
struct PaintUniform(UniformBuffer<PaintLooks>);

#[derive(Clone, Default, ShaderType)]
struct PaintLooks {
    fill: [Vec4; SLOTS],
    line: [Vec4; SLOTS],
}

fn init_pipelines(
    mut commands: Commands,
    device: Res<RenderDevice>,
    mesh_pipeline: Res<MeshPipeline>,
    fullscreen: Res<FullscreenShader>,
    cache: Res<PipelineCache>,
    assets: Res<AssetServer>,
) {
    commands.insert_resource(MaskPipeline {
        mesh_pipeline: mesh_pipeline.clone(),
        shader: load_embedded_asset!(assets.as_ref(), "highlight_mask.wesl"),
    });
    let layout = BindGroupLayoutDescriptor::new(
        "highlight",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::VERTEX_FRAGMENT,
            (
                texture_2d(TextureSampleType::Float { filterable: true }),
                sampler(SamplerBindingType::Filtering),
                uniform_buffer::<PaintLooks>(false),
                texture_2d(TextureSampleType::Float { filterable: true }),
            ),
        ),
    );
    let tiles_layout = BindGroupLayoutDescriptor::new(
        "highlight tiles",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::FRAGMENT,
            (
                texture_2d(TextureSampleType::Float { filterable: true }),
                sampler(SamplerBindingType::Filtering),
            ),
        ),
    );
    let tiles = cache.queue_render_pipeline(RenderPipelineDescriptor {
        label: Some("highlight tiles".into()),
        layout: vec![tiles_layout.clone()],
        vertex: fullscreen.to_vertex_state(),
        fragment: Some(FragmentState {
            shader: load_embedded_asset!(assets.as_ref(), "highlight_tiles.wesl"),
            targets: vec![Some(ColorTargetState {
                format: TILES_FORMAT,
                blend: None,
                write_mask: ColorWrites::ALL,
            })],
            ..default()
        }),
        ..default()
    });
    commands.insert_resource(PaintPipeline {
        layout,
        sampler: device.create_sampler(&SamplerDescriptor {
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            ..default()
        }),
        shader: load_embedded_asset!(assets.as_ref(), "highlight.wesl"),
        tiles_layout,
        tiles,
    });
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct MaskKey {
    mesh: MeshPipelineKey,
    occluded: bool,
}

impl SpecializedMeshPipeline for MaskPipeline {
    type Key = MaskKey;

    fn specialize(
        &self,
        key: MaskKey,
        layout: &MeshVertexBufferLayoutRef,
    ) -> Result<RenderPipelineDescriptor, SpecializedMeshPipelineError> {
        let buffers = vec![layout.0.get_layout(&[Mesh::ATTRIBUTE_POSITION.at_shader_location(0)])?];
        let view_layout = self.mesh_pipeline.get_view_layout(MeshPipelineViewLayoutKey::from(key.mesh));
        let shader_defs = self.mesh_pipeline.specialize(key.mesh, layout)?.vertex.shader_defs;
        Ok(RenderPipelineDescriptor {
            label: Some("highlight mask".into()),
            layout: vec![
                view_layout.main_layout,
                view_layout.empty_layout,
                self.mesh_pipeline.mesh_layouts.model_only.clone(),
            ],
            vertex: VertexState {
                shader: self.shader.clone(),
                shader_defs: shader_defs.clone(),
                buffers,
                ..default()
            },
            fragment: Some(FragmentState {
                shader: self.shader.clone(),
                shader_defs,
                targets: vec![Some(ColorTargetState {
                    format: MASK_FORMAT,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })],
                ..default()
            }),
            primitive: PrimitiveState {
                topology: key.mesh.primitive_topology(),
                strip_index_format: key.mesh.strip_index_format(),
                cull_mode: None,
                ..default()
            },
            depth_stencil: Some(DepthStencilState {
                format: CORE_3D_DEPTH_FORMAT,
                depth_write_enabled: Some(false),
                depth_compare: Some(if key.occluded {
                    CompareFunction::GreaterEqual
                } else {
                    CompareFunction::Always
                }),
                stencil: default(),
                bias: default(),
            }),
            multisample: MultisampleState { count: key.mesh.msaa_samples(), ..default() },
            ..default()
        })
    }
}

impl SpecializedRenderPipeline for PaintPipeline {
    type Key = TextureFormat;

    fn specialize(&self, format: TextureFormat) -> RenderPipelineDescriptor {
        RenderPipelineDescriptor {
            label: Some("highlight".into()),
            layout: vec![self.layout.clone()],
            vertex: VertexState { shader: self.shader.clone(), ..default() },
            fragment: Some(FragmentState {
                shader: self.shader.clone(),
                targets: vec![Some(ColorTargetState {
                    format,
                    blend: Some(BlendState {
                        color: BlendComponent {
                            src_factor: BlendFactor::One,
                            dst_factor: BlendFactor::OneMinusSrcAlpha,
                            operation: BlendOperation::Add,
                        },
                        alpha: BlendComponent {
                            src_factor: BlendFactor::Zero,
                            dst_factor: BlendFactor::One,
                            operation: BlendOperation::Add,
                        },
                    }),
                    write_mask: ColorWrites::ALL,
                })],
                ..default()
            }),
            ..default()
        }
    }
}

type DrawMask =
    (SetItemPipeline, SetMeshViewBindGroup<0>, SetMeshViewEmptyBindGroup<1>, SetMeshBindGroup<2>, DrawMesh);

struct MaskItem {
    entity: (Entity, MainEntity),
    pipeline: CachedRenderPipelineId,
    draw_function: DrawFunctionId,
    batch_range: Range<u32>,
    extra_index: PhaseItemExtraIndex,
    indexed: bool,
}

impl PhaseItem for MaskItem {
    fn entity(&self) -> Entity {
        self.entity.0
    }

    fn main_entity(&self) -> MainEntity {
        self.entity.1
    }

    fn draw_function(&self) -> DrawFunctionId {
        self.draw_function
    }

    fn batch_range(&self) -> &Range<u32> {
        &self.batch_range
    }

    fn batch_range_mut(&mut self) -> &mut Range<u32> {
        &mut self.batch_range
    }

    fn extra_index(&self) -> PhaseItemExtraIndex {
        self.extra_index.clone()
    }

    fn batch_range_and_extra_index_mut(&mut self) -> (&mut Range<u32>, &mut PhaseItemExtraIndex) {
        (&mut self.batch_range, &mut self.extra_index)
    }
}

impl SortedPhaseItem for MaskItem {
    type SortKey = FloatOrd;

    fn sort_key(&self) -> FloatOrd {
        FloatOrd(0.0)
    }

    fn sort(_: &mut indexmap::IndexMap<(Entity, MainEntity), MaskItem, EntityHash>) {}

    fn recalculate_sort_keys(
        _: &mut indexmap::IndexMap<(Entity, MainEntity), Self, EntityHash>,
        _: &ExtractedView,
    ) {
    }

    fn indexed(&self) -> bool {
        self.indexed
    }
}

impl CachedRenderPipelinePhaseItem for MaskItem {
    fn cached_pipeline(&self) -> CachedRenderPipelineId {
        self.pipeline
    }
}

fn mesh_uniform(
    (instances, allocator): &SystemParamItem<<MaskPipeline as GetBatchData>::Param>,
    main_entity: MainEntity,
) -> Option<MeshUniform> {
    let RenderMeshInstances::CpuBuilding(ref instances) = **instances else { return None };
    let instance = instances.get(&main_entity)?;
    let (first_vertex, metadata) = allocator.mesh_starts(&instance.mesh_asset_id()).unwrap_or_default();
    Some(MeshUniform::new(
        &instance.transforms,
        first_vertex,
        instance.material_bindings_index().slot,
        None,
        None,
        None,
        Some(instance.tag()),
        metadata,
    ))
}

impl GetBatchData for MaskPipeline {
    type Param = (SRes<RenderMeshInstances>, SRes<MeshAllocator>);
    type BatchSetCompareData = AssetId<Mesh>;
    type BatchCompareData = ();
    type BufferData = MeshUniform;

    fn get_batch_data(
        param: &SystemParamItem<Self::Param>,
        (_, main_entity): (Entity, MainEntity),
    ) -> Option<(MeshUniform, Option<(AssetId<Mesh>, ())>)> {
        let uniform = mesh_uniform(param, main_entity)?;
        let RenderMeshInstances::CpuBuilding(ref instances) = *param.0 else { return None };
        let instance = instances.get(&main_entity)?;
        Some((uniform, instance.should_batch().then_some((instance.mesh_asset_id(), ()))))
    }
}

impl GetFullBatchData for MaskPipeline {
    type BufferInputData = MeshInputUniform;

    fn get_index_and_compare_data(
        (instances, _): &SystemParamItem<Self::Param>,
        main_entity: MainEntity,
    ) -> Option<(NonMaxU32, Option<(AssetId<Mesh>, ())>)> {
        let RenderMeshInstances::GpuBuilding(ref instances) = **instances else { return None };
        let instance = instances.get(&main_entity)?;
        Some((
            NonMaxU32::new(instance.gpu_specific.current_uniform_index())?,
            instance.should_batch().then_some((instance.mesh_asset_id(), ())),
        ))
    }

    fn get_binned_batch_data(
        param: &SystemParamItem<Self::Param>,
        main_entity: MainEntity,
    ) -> Option<MeshUniform> {
        mesh_uniform(param, main_entity)
    }

    fn write_batch_indirect_parameters_metadata(
        indexed: bool,
        base_output_index: u32,
        batch_set_index: Option<NonMaxU32>,
        buffers: &mut UntypedPhaseIndirectParametersBuffers,
        offset: u32,
    ) {
        let metadata = IndirectParametersMetadata {
            base_output_index,
            batch_set_index: batch_set_index.map_or(!0, u32::from),
            mesh_index: 0,
            early_instance_count: 0,
            late_instance_count: 0,
        };
        if indexed {
            buffers.indexed.set(offset, metadata);
        } else {
            buffers.non_indexed.set(offset, metadata);
        }
    }

    fn get_binned_index(_: &SystemParamItem<Self::Param>, _: MainEntity) -> Option<NonMaxU32> {
        None
    }
}

struct Queued {
    pieces: u64,
    key: MeshPipelineKey,
    missing: bool,
}

#[allow(clippy::too_many_arguments)]
fn queue_pieces(
    draw_functions: Res<DrawFunctions<MaskItem>>,
    mut pipelines: ResMut<SpecializedMeshPipelines<MaskPipeline>>,
    cache: Res<PipelineCache>,
    pipeline: Res<MaskPipeline>,
    render_meshes: Res<RenderAssets<RenderMesh>>,
    instances: Res<RenderMeshInstances>,
    mut phases: ResMut<ViewSortedRenderPhases<MaskItem>>,
    views: Query<(&ExtractedView, &RenderVisibleEntities)>,
    looks: Res<HighlightLooks>,
    changed_meshes: Res<ExtractedAssets<RenderMesh>>,
    mut queued: Local<HashMap<RetainedViewEntity, Queued>>,
    view_keys: Res<ViewKeyCache>,
    pieces: Query<(Entity, &MainEntity, &HighlightPiece)>,
) {
    queued.retain(|view, _| phases.contains_key(view));
    if phases.is_empty() {
        return;
    }
    let draw = draw_functions.read().id::<DrawMask>();
    let same_meshes = changed_meshes.added.is_empty()
        && changed_meshes.modified.is_empty()
        && changed_meshes.removed.is_empty();
    for (view, visible) in &views {
        let Some(phase) = phases.get_mut(&view.retained_view_entity) else { continue };
        let (Some(&view_key), Some(visible)) =
            (view_keys.get(&view.retained_view_entity), visible.get::<HighlightPiece>())
        else {
            phase.clear();
            queued.remove(&view.retained_view_entity);
            continue;
        };
        if let Some(q) = queued.get(&view.retained_view_entity)
            && q.pieces == looks.pieces
            && q.key == view_key
            && !q.missing
            && same_meshes
            && visible.added_entities.is_empty()
            && visible.removed_entities.is_empty()
        {
            continue;
        }
        let mut items = Vec::new();
        let mut missing = false;
        // Most pieces share a few meshes, and finding a pipeline is slow.
        let mut found =
            bevy::platform::collections::HashMap::<_, Option<(CachedRenderPipelineId, bool)>>::default();
        for (entity, main_entity, piece) in &pieces {
            if visible.entities_cpu_culling.binary_search_by_key(main_entity, |(_, e)| *e).is_err()
                && !visible.entities_gpu_culling.contains_key(main_entity)
            {
                continue;
            }
            let Some(instance) = instances.render_mesh_queue_data(*main_entity) else {
                missing = true;
                continue;
            };
            let mesh_id = instance.mesh_asset_id();
            let find = || {
                let mesh = render_meshes.get(mesh_id)?;
                let key = MaskKey {
                    mesh: view_key
                        | MeshPipelineKey::from_primitive_topology_and_strip_index(
                            mesh.primitive_topology(),
                            mesh.index_format(),
                        ),
                    occluded: piece.occluded,
                };
                let id = pipelines.specialize(&cache, &pipeline, key, &mesh.layout).ok()?;
                Some((id, mesh.indexed()))
            };
            let Some((id, indexed)) = *found.entry((mesh_id, piece.occluded)).or_insert_with(find) else {
                missing = true;
                continue;
            };
            items.push(((piece.slot, mesh_id, entity), (entity, *main_entity, id, indexed)));
        }
        items.sort_unstable_by_key(|(order, _)| *order);
        phase.clear();
        for (_, (entity, main_entity, pipeline, indexed)) in items {
            phase.add_retained(MaskItem {
                entity: (entity, main_entity),
                pipeline,
                draw_function: draw,
                batch_range: 0..1,
                extra_index: PhaseItemExtraIndex::None,
                indexed,
            });
        }
        queued.insert(view.retained_view_entity, Queued { pieces: looks.pieces, key: view_key, missing });
    }
}

#[derive(Component)]
struct Mask {
    samples: Option<CachedTexture>,
    resolved: CachedTexture,
    tiles: CachedTexture,
}

#[derive(Component)]
struct PaintPipelineId {
    main: CachedRenderPipelineId,
    output: CachedRenderPipelineId,
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn prepare_masks(
    mut commands: Commands,
    mut textures: ResMut<TextureCache>,
    device: Res<RenderDevice>,
    queue: Res<RenderQueue>,
    looks: Res<HighlightLooks>,
    mut uniform: ResMut<PaintUniform>,
    cache: Res<PipelineCache>,
    mut paints: ResMut<SpecializedRenderPipelines<PaintPipeline>>,
    paint: Option<Res<PaintPipeline>>,
    views: Query<(Entity, &ExtractedCamera, &ExtractedView, &ViewTarget, &Msaa, Has<Mask>)>,
) {
    let Some(paint) = paint else { return };
    if !looks.shown {
        for (entity, .., masked) in &views {
            if masked {
                commands.entity(entity).remove::<(Mask, Area, PaintPipelineId, KeepDepth)>();
            }
        }
        return;
    }
    uniform.0.set(PaintLooks { fill: looks.fill, line: looks.line });
    uniform.0.write_buffer(&device, &queue);
    for (entity, camera, view, target, msaa, _) in &views {
        let Some(size) = camera.physical_target_size else { continue };
        let mut texture = |label: &'static str, samples: u32| {
            // WebGL 2 can't make one with samples that shaders could read;
            // only the resolved one is read anyway.
            let read = if samples > 1 { TextureUsages::empty() } else { TextureUsages::TEXTURE_BINDING };
            textures.get(
                &device,
                TextureDescriptor {
                    label: Some(label),
                    size: Extent3d { width: size.x, height: size.y, depth_or_array_layers: 1 },
                    mip_level_count: 1,
                    sample_count: samples,
                    dimension: TextureDimension::D2,
                    format: MASK_FORMAT,
                    usage: TextureUsages::RENDER_ATTACHMENT | read,
                    view_formats: &[],
                },
            )
        };
        let samples = (msaa.samples() > 1).then(|| texture("highlight mask samples", msaa.samples()));
        let resolved = texture("highlight mask", 1);
        let tiles = textures.get(
            &device,
            TextureDescriptor {
                label: Some("highlight tiles"),
                size: Extent3d {
                    width: size.x.div_ceil(TILE),
                    height: size.y.div_ceil(TILE),
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: TILES_FORMAT,
                usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            },
        );
        let mut pipeline = |format| paints.specialize(&cache, &paint, format);
        let main = pipeline(view.target_format);
        let output = target.out_texture_view_format().map_or(main, pipeline);
        commands.entity(entity).insert((
            Mask { samples, resolved, tiles },
            PaintPipelineId { main, output },
            KeepDepth,
        ));
    }
}

fn draw_mask(
    world: &World,
    view: ViewQuery<(&ExtractedCamera, &ExtractedView, &ViewDepthStencilTexture, &Mask, &Area)>,
    phases: Res<ViewSortedRenderPhases<MaskItem>>,
    mut ctx: RenderContext,
) {
    let entity = view.entity();
    let (camera, extracted, depth, mask, area) = view.into_inner();
    if area.0.is_none() {
        return;
    }
    let Some(phase) = phases.get(&extracted.retained_view_entity) else { return };
    let (target, resolve_target) = match &mask.samples {
        Some(samples) => (&samples.default_view, Some(&*mask.resolved.default_view)),
        None => (&mask.resolved.default_view, None),
    };
    let mut pass = ctx.begin_tracked_render_pass(RenderPassDescriptor {
        label: Some("highlight mask"),
        color_attachments: &[Some(RenderPassColorAttachment {
            view: target,
            depth_slice: None,
            resolve_target,
            ops: Operations { load: LoadOp::Clear(default()), store: StoreOp::Store },
        })],
        depth_stencil_attachment: Some(depth.get_attachment(StoreOp::Store)),
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    if let Some(viewport) = Viewport::from_viewport_and_override(camera.viewport.as_ref(), None) {
        pass.set_camera_viewport(&viewport);
    }
    if !phase.items.is_empty()
        && let Err(err) = phase.render(&mut pass, world, entity)
    {
        error!("highlight mask: {err:?}");
    }
}

fn paint(
    view: ViewQuery<(&ViewTarget, &Mask, &Area, &PaintPipelineId, Has<TonemappingToOutput>)>,
    pipeline: Res<PaintPipeline>,
    cache: Res<PipelineCache>,
    uniform: Res<PaintUniform>,
    mut ctx: RenderContext,
) {
    let (target, mask, area, id, on_output) = view.into_inner();
    let Some(area) = area.0 else { return };
    let id = if on_output { id.output } else { id.main };
    let Some(render_pipeline) = cache.get_render_pipeline(id) else { return };
    let Some(tiles_pipeline) = cache.get_render_pipeline(pipeline.tiles) else { return };
    let Some(binding) = uniform.0.binding() else { return };
    let output = on_output.then(|| target.out_texture_color_attachment(None)).flatten();
    let attachment = output.unwrap_or_else(|| target.get_unsampled_color_attachment());
    let bind_group = ctx.render_device().create_bind_group(
        Some("highlight"),
        &cache.get_bind_group_layout(&pipeline.layout),
        &BindGroupEntries::sequential((
            &mask.resolved.default_view,
            &pipeline.sampler,
            binding,
            &mask.tiles.default_view,
        )),
    );
    let tiles_group = ctx.render_device().create_bind_group(
        Some("highlight tiles"),
        &cache.get_bind_group_layout(&pipeline.tiles_layout),
        &BindGroupEntries::sequential((&mask.resolved.default_view, &pipeline.sampler)),
    );
    {
        let mut pass = ctx.command_encoder().begin_render_pass(&RenderPassDescriptor {
            label: Some("highlight tiles"),
            color_attachments: &[Some(RenderPassColorAttachment {
                view: &mask.tiles.default_view,
                depth_slice: None,
                resolve_target: None,
                ops: Operations { load: LoadOp::Clear(default()), store: StoreOp::Store },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        let (from, to) = (area.min / TILE, area.max.map(|v| v.div_ceil(TILE)));
        pass.set_scissor_rect(from.x, from.y, to.x - from.x, to.y - from.y);
        pass.set_pipeline(tiles_pipeline);
        pass.set_bind_group(0, &tiles_group, &[]);
        pass.draw(0..3, 0..1);
    }
    let mut pass = ctx.command_encoder().begin_render_pass(&RenderPassDescriptor {
        label: Some("highlight"),
        color_attachments: &[Some(attachment)],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_scissor_rect(area.min.x, area.min.y, area.width(), area.height());
    pass.set_pipeline(render_pipeline);
    pass.set_bind_group(0, &bind_group, &[]);
    let row = 6 * mask.tiles.texture.width();
    pass.draw(area.min.y / TILE * row..area.max.y.div_ceil(TILE) * row, 0..1);
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use bevy::camera::CameraProjection;
    use bevy::prelude::*;
    use bevy::time::TimeUpdateStrategy;
    use bevy::window::ExitCondition;
    use playlibre_instance::{ClassKind, InstanceTree, Property, PropertyValue, Vec3 as V3};

    use super::{HighlightPiece, area, box_round};
    use crate::view::{EnginePlugin, EngineState, RenderPlugin};

    fn pieces(app: &mut App) -> Vec<Vec3> {
        let mut q = app.world_mut().query_filtered::<&Transform, With<HighlightPiece>>();
        let mut found: Vec<Vec3> = q.iter(app.world()).map(|t| t.translation).collect();
        found.sort_by(|a, b| a.x.total_cmp(&b.x));
        found
    }

    fn run(app: &mut App, frames: usize) {
        for _ in 0..frames {
            app.update();
        }
    }

    #[test]
    fn the_area_holds_every_piece() {
        let whole = URect::new(100, 50, 1100, 850);
        let eye = GlobalTransform::from(Transform::from_xyz(0.0, 0.0, 10.0));
        let clip = PerspectiveProjection { fov: 1.0, aspect_ratio: 1.25, near: 0.1, ..default() }
            .get_clip_from_view()
            * eye.affine().inverse();
        let aabb = bevy::camera::primitives::Aabb::from_min_max(Vec3::splat(-0.5), Vec3::splat(0.5));
        let part = |x: f32, z: f32| {
            GlobalTransform::from(Transform::from_xyz(x, 1.0, z).with_rotation(Quat::from_rotation_y(0.7)))
        };
        let round = |parts: &[GlobalTransform]| box_round(parts.iter().map(|p| (p, Some(&aabb)))).unwrap();
        let parts = [part(-2.0, 0.0), part(1.0, -3.0)];
        let found = area(clip, round(&parts), whole, 5).unwrap();
        for p in &parts {
            for i in 0..8 {
                let sign = |bit: i32| if i & bit > 0 { 0.5 } else { -0.5 };
                let at = clip * p.transform_point(Vec3::new(sign(1), sign(2), sign(4))).extend(1.0);
                let ndc = Vec2::new(at.x, -at.y) / at.w;
                let pixel = whole.min.as_vec2() + (ndc * 0.5 + 0.5) * whole.size().as_vec2();
                assert!(found.as_rect().inflate(-4.0).contains(pixel), "{pixel} in {found:?}");
            }
        }
        assert!(found.width() < whole.width() && found.height() < whole.height());
        assert_eq!(area(clip, round(&[part(90.0, 0.0)]), whole, 5), None);
        assert_eq!(area(clip, round(&[part(0.0, 10.0)]), whole, 5), Some(whole));
        assert!(box_round([(&parts[0], None)].into_iter()).is_none());
    }

    /// Frames where nothing changed keep the pieces; a moved part, a new
    /// part and a turned-off highlight still reach them.
    #[test]
    #[ignore = "draws with the machine's graphics; run by hand"]
    fn kept_pieces_follow_changes() {
        let mut tree = InstanceTree::new();
        let ws = tree.workspace();
        let model = tree.create(ClassKind::Model, "Dome").unwrap();
        tree.set_parent(model, Some(ws)).unwrap();
        let mut parts = Vec::new();
        for i in 0..20 {
            let p = tree.create(ClassKind::Part, "Wedge").unwrap();
            tree.set(p, Property::Position, PropertyValue::Vec3(V3::new(i as f32 * 2.0, 1.0, 0.0))).unwrap();
            tree.set(p, Property::Anchored, PropertyValue::Bool(true)).unwrap();
            tree.set_parent(p, Some(model)).unwrap();
            parts.push(p);
        }
        let h = tree.create(ClassKind::Highlight, "Highlight").unwrap();
        tree.set_parent(h, Some(model)).unwrap();

        let mut app = App::new();
        app.add_plugins(
            DefaultPlugins
                .build()
                .disable::<bevy::winit::WinitPlugin>()
                .disable::<bevy::audio::AudioPlugin>()
                .set(WindowPlugin {
                    primary_window: None,
                    exit_condition: ExitCondition::DontExit,
                    ..default()
                }),
        )
        .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f64(1.0 / 60.0)))
        .insert_non_send(EngineState::new(tree))
        .add_plugins((EnginePlugin, RenderPlugin));
        app.finish();
        app.cleanup();
        run(&mut app, 30);
        let first = pieces(&mut app);
        assert_eq!(first.len(), 20);
        assert!((first[3].x - 6.0).abs() < 1e-3);

        let tree = app.world().non_send::<EngineState>().tree.clone();
        tree.borrow_mut()
            .set(parts[3], Property::Position, PropertyValue::Vec3(V3::new(6.0, 9.0, 0.0)))
            .unwrap();
        run(&mut app, 3);
        let moved = pieces(&mut app);
        assert!((moved[3].y - 9.0).abs() < 1e-3, "the moved part's piece followed: {:?}", moved[3]);

        {
            let mut t = tree.borrow_mut();
            let p = t.create(ClassKind::Part, "Wedge").unwrap();
            t.set(p, Property::Position, PropertyValue::Vec3(V3::new(100.0, 1.0, 0.0))).unwrap();
            t.set(p, Property::Anchored, PropertyValue::Bool(true)).unwrap();
            t.set_parent(p, Some(model)).unwrap();
        }
        run(&mut app, 3);
        assert_eq!(pieces(&mut app).len(), 21);

        // A part that leaves the model, and a model that comes in with one.
        let inner = {
            let mut t = tree.borrow_mut();
            t.set_parent(parts[5], Some(ws)).unwrap();
            let inner = t.create(ClassKind::Model, "Inner").unwrap();
            t.set_parent(inner, Some(ws)).unwrap();
            t.set_parent(parts[5], Some(inner)).unwrap();
            inner
        };
        run(&mut app, 3);
        assert_eq!(pieces(&mut app).len(), 20);
        tree.borrow_mut().set_parent(inner, Some(model)).unwrap();
        run(&mut app, 3);
        assert_eq!(pieces(&mut app).len(), 21);

        tree.borrow_mut().set(h, Property::Enabled, PropertyValue::Bool(false)).unwrap();
        run(&mut app, 3);
        assert!(pieces(&mut app).is_empty());
    }
}
