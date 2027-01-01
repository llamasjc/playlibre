//! Highlights: a screen mask of the parts, filled flat and outlined at a fixed width.

use std::any::TypeId;

use bevy::asset::{embedded_asset, load_embedded_asset};
use bevy::camera::Viewport;
use bevy::camera::primitives::Aabb;
use bevy::camera::visibility::VisibilityClass;
use bevy::core_pipeline::FullscreenShader;
use bevy::core_pipeline::core_3d::{
    CORE_3D_DEPTH_FORMAT, KeepDepth, main_transparent_pass_3d, prepare_core_3d_depth_textures,
};
use bevy::core_pipeline::schedule::{Core3d, Core3dSystems};
use bevy::core_pipeline::tonemapping::{TonemappingToOutput, tonemapping};
use bevy::ecs::entity::EntityHashSet;
use bevy::mesh::skinning::SkinnedMesh;
use bevy::mesh::{MeshTag, MeshVertexBufferLayoutRef};
use bevy::platform::collections::{HashMap, HashSet};
use bevy::prelude::*;
use bevy::render::camera::ExtractedCamera;
use bevy::render::mesh::allocator::MeshAllocator;
use bevy::render::mesh::{RenderMesh, RenderMeshBufferInfo};
use bevy::render::render_asset::RenderAssets;
use bevy::render::render_resource::Face;
use bevy::render::render_resource::binding_types::{sampler, texture_2d, uniform_buffer};
use bevy::render::render_resource::{
    BindGroup, BindGroupEntries, BindGroupLayoutDescriptor, BindGroupLayoutEntries, BlendComponent,
    BlendFactor, BlendOperation, BlendState, Buffer, BufferId, CachedRenderPipelineId, ColorTargetState,
    ColorWrites, CompareFunction, DepthStencilState, DynamicUniformBuffer, Extent3d, FilterMode,
    FragmentState, IndexFormat, LoadOp, MultisampleState, Operations, PipelineCache, PrimitiveState,
    PrimitiveTopology, RenderPassColorAttachment, RenderPassDescriptor, RenderPipelineDescriptor, Sampler,
    SamplerBindingType, SamplerDescriptor, ShaderStages, ShaderType, SpecializedMeshPipeline,
    SpecializedMeshPipelineError, SpecializedMeshPipelines, SpecializedRenderPipeline,
    SpecializedRenderPipelines, StoreOp, TextureDescriptor, TextureDimension, TextureFormat,
    TextureSampleType, TextureUsages, TextureViewId, UniformBuffer, VertexState,
};
use bevy::render::renderer::{RenderContext, RenderDevice, RenderQueue, ViewQuery};
use bevy::render::sync_world::RenderEntity;
use bevy::render::texture::{CachedTexture, TextureCache};
use bevy::render::view::{ExtractedView, Msaa, ViewDepthStencilTexture, ViewTarget};
use bevy::render::{Extract, GpuResourceAppExt, Render, RenderApp, RenderStartup, RenderSystems};
use bevy::shader::Shader;
use playlibre_instance::{ClassKind, InstanceId, Property};

use crate::part_changes::{FILE, MESH, PLACE, PartChanges, SHAPE, SURFACE};
use crate::view::{DecalDepth, DecalMaterial, EngineState, PartEntities, PartLink, PartMeshes};

pub(crate) const SLOTS: usize = 32;

const MASK_FORMAT: TextureFormat = TextureFormat::Rgba8Unorm;
const TILES_FORMAT: TextureFormat = TextureFormat::R8Unorm;
/// Pixels across each tile, as in highlight.wesl and highlight_tiles.wesl.
const TILE: u32 = 32;
const MASKED: bool = !cfg!(target_os = "android");

#[derive(Component, Clone, Copy)]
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
    if !MASKED {
        app.init_resource::<Dresses>().add_systems(
            PostUpdate,
            dress.after(sync_highlights).before(bevy::transform::TransformSystems::Propagate),
        );
        return;
    }
    if app.get_sub_app(RenderApp).is_none() {
        return;
    }
    embedded_asset!(app, "highlight_mask.wesl");
    embedded_asset!(app, "highlight_tiles.wesl");
    embedded_asset!(app, "highlight.wesl");
    let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
    render_app
        .init_gpu_resource::<SpecializedMeshPipelines<MaskPipeline>>()
        .init_gpu_resource::<SpecializedRenderPipelines<PaintPipeline>>()
        .init_resource::<HighlightLooks>()
        .init_resource::<MaskPieces>()
        .init_gpu_resource::<PaintUniform>()
        .init_gpu_resource::<MaskUniform>()
        .add_systems(RenderStartup, init_pipelines)
        .add_systems(
            ExtractSchedule,
            (extract, extract_areas, extract_pieces, extract_looks.run_if(crate::again::same_after_step)),
        )
        .add_systems(
            Render,
            write_looks.in_set(RenderSystems::PrepareResources).run_if(crate::again::same_after_step),
        )
        .add_systems(
            Render,
            (prepare_masks.before(prepare_core_3d_depth_textures), prepare_pieces.after(prepare_masks))
                .in_set(RenderSystems::PrepareResources),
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
            let mut spawned = commands.spawn((
                Mesh3d(mesh),
                transform,
                tag,
                piece,
                bevy::light::NotShadowCaster,
                if MASKED { Visibility::Visible } else { Visibility::Hidden },
            ));
            if MASKED {
                spawned.insert(class.clone());
            }
            let entity = spawned.id();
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

#[derive(Component)]
struct Shell;

#[derive(Resource, Default)]
struct Dresses {
    fill: Vec<[Handle<DecalMaterial>; 2]>,
    line: Vec<Handle<DecalMaterial>>,
    worn: Option<([Vec4; SLOTS], [Vec4; SLOTS])>,
}

fn dress_material(colour: Vec4, line: bool, over: bool) -> DecalMaterial {
    DecalMaterial {
        base: StandardMaterial {
            base_color: Color::LinearRgba(LinearRgba::new(colour.x, colour.y, colour.z, colour.w)),
            alpha_mode: AlphaMode::Blend,
            unlit: true,
            fog_enabled: false,
            cull_mode: Some(if line { Face::Front } else { Face::Back }),
            ..default()
        },
        extension: DecalDepth { bias: if line { 0 } else { 16 }, over },
    }
}

#[allow(clippy::type_complexity)]
fn dress(
    looks: Res<HighlightLooks>,
    mut dresses: ResMut<Dresses>,
    mut materials: ResMut<Assets<DecalMaterial>>,
    cameras: Query<(&Camera, &GlobalTransform, &Projection), With<Camera3d>>,
    mut pieces: Query<(
        Entity,
        &HighlightPiece,
        &Mesh3d,
        &Transform,
        Option<&Aabb>,
        Option<&MeshMaterial3d<DecalMaterial>>,
        Option<&Children>,
        &mut Visibility,
    )>,
    mut shells: Query<(&mut Mesh3d, &mut Transform), (With<Shell>, Without<HighlightPiece>)>,
    mut commands: Commands,
) {
    if !looks.shown {
        return;
    }
    if dresses.fill.is_empty() {
        for slot in 0..SLOTS {
            let fill = [true, false]
                .map(|occluded| materials.add(dress_material(looks.fill[slot], false, !occluded)));
            let line = materials.add(dress_material(looks.line[slot], true, false));
            dresses.fill.push(fill);
            dresses.line.push(line);
        }
        dresses.worn = Some((looks.fill, looks.line));
    }
    if dresses.worn != Some((looks.fill, looks.line)) {
        let (fill, line) = dresses.worn.unwrap_or_default();
        for slot in 0..SLOTS {
            if fill[slot] != looks.fill[slot] {
                for handle in &dresses.fill[slot] {
                    if let Some(mut m) = materials.get_mut(handle) {
                        m.base.base_color = dress_material(looks.fill[slot], false, false).base.base_color;
                    }
                }
            }
            if line[slot] != looks.line[slot]
                && let Some(mut m) = materials.get_mut(&dresses.line[slot])
            {
                m.base.base_color = dress_material(looks.line[slot], true, false).base.base_color;
            }
        }
        dresses.worn = Some((looks.fill, looks.line));
    }
    let eye = cameras.iter().filter(|(c, ..)| c.is_active).max_by_key(|(c, ..)| c.order).map(|(c, at, p)| {
        let height = c.physical_target_size().map_or(400, |s| s.y.max(1));
        let across = match p {
            Projection::Perspective(p) => 2.0 * (p.fov * 0.5).tan(),
            _ => 0.0,
        };
        (at.translation(), across * reach(height) as f32 / height as f32)
    });
    let Some((eye, per_distance)) = eye else { return };
    for (entity, piece, mesh, transform, aabb, worn, children, mut visibility) in &mut pieces {
        let slot = piece.slot as usize % SLOTS;
        let fill = &dresses.fill[slot][usize::from(!piece.occluded)];
        if worn.is_none_or(|w| w.0 != *fill) {
            commands.entity(entity).insert(MeshMaterial3d(fill.clone()));
        }
        visibility.set_if_neq(Visibility::Visible);
        let Some(aabb) = aabb else { continue };
        let width = transform.translation.distance(eye) * per_distance;
        let size = Vec3::from(aabb.half_extents) * 2.0 * transform.scale.abs();
        let grow = Vec3::ONE + 2.0 * width / size.max(Vec3::splat(1e-4));
        let centre = Vec3::from(aabb.center);
        let place = Transform::from_translation(centre * (Vec3::ONE - grow)).with_scale(grow);
        let line = &dresses.line[slot];
        let shell = children.into_iter().flatten().copied().find(|c| shells.contains(*c));
        match shell.and_then(|c| shells.get_mut(c).ok()) {
            Some((mut m, mut t)) => {
                if m.0 != mesh.0 {
                    m.0 = mesh.0.clone();
                }
                t.set_if_neq(place);
            }
            None => {
                commands.entity(entity).with_child((
                    Mesh3d(mesh.0.clone()),
                    place,
                    MeshMaterial3d(line.clone()),
                    Shell,
                    bevy::light::NotShadowCaster,
                ));
            }
        }
    }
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

fn extract(mut commands: Commands, looks: Extract<Res<HighlightLooks>>) {
    commands.insert_resource(looks.clone());
}

fn extract_pieces(
    looks: Extract<Res<HighlightLooks>>,
    pieces: Extract<Query<MaskSource>>,
    mut kept: ResMut<MaskPieces>,
) {
    kept.0.clear();
    if looks.shown {
        kept.0.extend(pieces.iter().filter(|(_, _, _, seen, _)| seen.get()).map(
            |(at, mesh, piece, _, aabb)| {
                (at.to_matrix(), mesh.id(), piece.slot, piece.occluded, aabb.copied())
            },
        ));
    }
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
    layout: BindGroupLayoutDescriptor,
    shader: Handle<Shader>,
}

const CHUNK: usize = 204;

#[derive(Clone, Copy, Default, ShaderType)]
struct MaskPiece {
    clip_from_local: Mat4,
    colour: Vec4,
}

#[derive(Clone, ShaderType)]
struct MaskChunk {
    pieces: [MaskPiece; CHUNK],
}

#[derive(Resource, Default)]
struct MaskPieces(Vec<KeptPiece>);

type KeptPiece = (Mat4, AssetId<Mesh>, u32, bool, Option<Aabb>);

type MaskSource = (
    &'static GlobalTransform,
    &'static Mesh3d,
    &'static HighlightPiece,
    &'static ViewVisibility,
    Option<&'static Aabb>,
);

#[derive(Resource, Default)]
struct MaskUniform(DynamicUniformBuffer<MaskChunk>);

#[derive(Component)]
struct MaskDraws {
    bind_group: BindGroup,
    draws: Vec<MaskDraw>,
}

struct MaskDraw {
    pipeline: CachedRenderPipelineId,
    mesh: AssetId<Mesh>,
    offset: u32,
    pieces: std::ops::Range<u32>,
}

fn push_chunk(uniform: &mut MaskUniform, chunk: &MaskChunk, filled: &mut usize, draws: &mut [MaskDraw]) {
    if *filled > 0 {
        let offset = uniform.0.push(chunk);
        for draw in draws {
            draw.offset = offset;
        }
    }
    *filled = 0;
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
    fullscreen: Res<FullscreenShader>,
    cache: Res<PipelineCache>,
    assets: Res<AssetServer>,
) {
    commands.insert_resource(MaskPipeline {
        layout: BindGroupLayoutDescriptor::new(
            "highlight mask",
            &BindGroupLayoutEntries::single(ShaderStages::VERTEX_FRAGMENT, uniform_buffer::<MaskChunk>(true)),
        ),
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
    topology: PrimitiveTopology,
    strip_index_format: Option<IndexFormat>,
    samples: u32,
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
        Ok(RenderPipelineDescriptor {
            label: Some("highlight mask".into()),
            layout: vec![self.layout.clone()],
            vertex: VertexState { shader: self.shader.clone(), buffers, ..default() },
            fragment: Some(FragmentState {
                shader: self.shader.clone(),
                targets: vec![Some(ColorTargetState {
                    format: MASK_FORMAT,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })],
                ..default()
            }),
            primitive: PrimitiveState {
                topology: key.topology,
                strip_index_format: key.strip_index_format,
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
            multisample: MultisampleState { count: key.samples, ..default() },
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
                commands.entity(entity).remove::<(Mask, MaskDraws, Area, PaintPipelineId, KeepDepth)>();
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
            let read = if samples > 1 {
                if cfg!(target_arch = "wasm32") {
                    TextureUsages::empty()
                } else {
                    TextureUsages::TRANSIENT_ATTACHMENT
                }
            } else {
                TextureUsages::TEXTURE_BINDING
            };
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

#[allow(clippy::too_many_arguments)]
fn prepare_pieces(
    mut commands: Commands,
    mut pieces: ResMut<MaskPieces>,
    mut uniform: ResMut<MaskUniform>,
    mut pipelines: ResMut<SpecializedMeshPipelines<MaskPipeline>>,
    pipeline: Res<MaskPipeline>,
    cache: Res<PipelineCache>,
    meshes: Res<RenderAssets<RenderMesh>>,
    looks: Res<HighlightLooks>,
    device: Res<RenderDevice>,
    queue: Res<RenderQueue>,
    views: Query<(Entity, &ExtractedView, &Msaa)>,
    mut kept: Local<Option<(BufferId, BindGroup)>>,
) {
    if !looks.shown {
        return;
    }
    pieces.0.sort_by_key(|&(_, mesh, slot, occluded, _)| (slot, occluded, mesh));
    uniform.0.clear();
    let mut lists = Vec::new();
    // Most pieces share a few meshes, and finding a pipeline is slow.
    let mut found = HashMap::with_capacity(16);
    let nearer = Mat4::from_scale(Vec3::new(1.0, 1.0, 1.0005));
    for (entity, view, msaa) in &views {
        let clip_from_world = nearer
            * view
                .clip_from_world
                .unwrap_or_else(|| view.clip_from_view * view.world_from_view.to_matrix().inverse());
        let mut draws: Vec<MaskDraw> = Vec::new();
        let mut chunk = MaskChunk { pieces: [MaskPiece::default(); CHUNK] };
        let mut filled = 0;
        let mut chunk_from = 0;
        for &(world_from_local, mesh_id, slot, occluded, aabb) in &pieces.0 {
            let Some(mesh) = meshes.get(mesh_id) else { continue };
            let packed = mesh
                .layout
                .0
                .get_attribute_compression()
                .contains(bevy::mesh::MeshAttributeCompressionFlags::COMPRESS_POSITION);
            let world_from_local = match aabb.filter(|_| packed) {
                Some(aabb) => {
                    world_from_local
                        * Mat4::from_scale_rotation_translation(
                            aabb.half_extents.into(),
                            Quat::IDENTITY,
                            aabb.center.into(),
                        )
                }
                None => world_from_local,
            };
            let topology = mesh.primitive_topology();
            let key = MaskKey {
                topology,
                strip_index_format: topology.is_strip().then(|| mesh.index_format()).flatten(),
                samples: msaa.samples(),
                occluded,
            };
            let id = *found
                .entry((mesh_id, key))
                .or_insert_with(|| pipelines.specialize(&cache, &pipeline, key, &mesh.layout).ok());
            let Some(id) = id else { continue };
            if filled == CHUNK {
                push_chunk(&mut uniform, &chunk, &mut filled, &mut draws[chunk_from..]);
                chunk_from = draws.len();
            }
            chunk.pieces[filled] = MaskPiece {
                clip_from_local: clip_from_world * world_from_local,
                colour: Vec4::new(slot as f32 / 255.0, 1.0, 0.0, 1.0),
            };
            let piece = filled as u32;
            filled += 1;
            match draws.last_mut() {
                Some(last) if piece > 0 && last.pipeline == id && last.mesh == mesh_id => {
                    last.pieces.end += 1
                }
                _ => {
                    draws.push(MaskDraw { pipeline: id, mesh: mesh_id, offset: 0, pieces: piece..piece + 1 })
                }
            }
        }
        push_chunk(&mut uniform, &chunk, &mut filled, &mut draws[chunk_from..]);
        lists.push((entity, draws));
    }
    uniform.0.write_buffer(&device, &queue);
    let (Some(binding), Some(buffer)) = (uniform.0.binding(), uniform.0.buffer().map(Buffer::id)) else {
        return;
    };
    let bind_group = match &*kept {
        Some((was, bind_group)) if *was == buffer => bind_group.clone(),
        _ => {
            let bind_group = device.create_bind_group(
                Some("highlight mask"),
                &cache.get_bind_group_layout(&pipeline.layout),
                &BindGroupEntries::single(binding),
            );
            *kept = Some((buffer, bind_group.clone()));
            bind_group
        }
    };
    for (entity, draws) in lists {
        commands.entity(entity).insert(MaskDraws { bind_group: bind_group.clone(), draws });
    }
}

fn draw_mask(
    view: ViewQuery<(&ExtractedCamera, &ViewDepthStencilTexture, &Mask, &Area, &MaskDraws)>,
    cache: Res<PipelineCache>,
    meshes: Res<RenderAssets<RenderMesh>>,
    allocator: Res<MeshAllocator>,
    mut ctx: RenderContext,
) {
    let (camera, depth, mask, area, list) = view.into_inner();
    if area.0.is_none() {
        return;
    }
    let (target, resolve_target, store) = match &mask.samples {
        Some(samples) => (&samples.default_view, Some(&*mask.resolved.default_view), StoreOp::Discard),
        None => (&mask.resolved.default_view, None, StoreOp::Store),
    };
    let depth_store = if depth.texture().usage() == TextureUsages::RENDER_ATTACHMENT {
        StoreOp::Discard
    } else {
        StoreOp::Store
    };
    let mut pass = ctx.begin_tracked_render_pass(RenderPassDescriptor {
        label: Some("highlight mask"),
        color_attachments: &[Some(RenderPassColorAttachment {
            view: target,
            depth_slice: None,
            resolve_target,
            ops: Operations { load: LoadOp::Clear(default()), store },
        })],
        depth_stencil_attachment: Some(depth.get_attachment(depth_store)),
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    if let Some(viewport) = Viewport::from_viewport_and_override(camera.viewport.as_ref(), None) {
        pass.set_camera_viewport(&viewport);
    }
    for draw in &list.draws {
        let (Some(pipeline), Some(mesh), Some(slices)) = (
            cache.get_render_pipeline(draw.pipeline),
            meshes.get(draw.mesh),
            allocator.mesh_draw_slices(&draw.mesh),
        ) else {
            continue;
        };
        pass.set_render_pipeline(pipeline);
        pass.set_bind_group(0, &list.bind_group, &[draw.offset]);
        pass.set_vertex_buffer(0, slices.vertex.0.slice(..));
        match (&mesh.buffer_info, slices.index) {
            (RenderMeshBufferInfo::Indexed { index_format, count }, Some((buffer, range))) => {
                pass.set_index_buffer(buffer.slice(..), *index_format);
                pass.draw_indexed(range.start..range.start + count, slices.base_vertex, draw.pieces.clone());
            }
            (RenderMeshBufferInfo::NonIndexed, _) => pass.draw(slices.vertex.1, draw.pieces.clone()),
            _ => {}
        }
    }
}

type PaintKey = (TextureViewId, TextureViewId, BufferId);

fn paint(
    view: ViewQuery<(&ViewTarget, &Mask, &Area, &PaintPipelineId, Has<TonemappingToOutput>)>,
    pipeline: Res<PaintPipeline>,
    cache: Res<PipelineCache>,
    uniform: Res<PaintUniform>,
    mut kept: Local<Option<(PaintKey, BindGroup, BindGroup)>>,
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
    let Some(buffer) = uniform.0.buffer().map(Buffer::id) else { return };
    let key = (mask.resolved.default_view.id(), mask.tiles.default_view.id(), buffer);
    let (bind_group, tiles_group) = match &*kept {
        Some((was, bind_group, tiles_group)) if *was == key => (bind_group.clone(), tiles_group.clone()),
        _ => {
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
            *kept = Some((key, bind_group.clone(), tiles_group.clone()));
            (bind_group, tiles_group)
        }
    };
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
