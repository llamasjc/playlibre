use crate::{
    EguiContextSettings, EguiManagedTextures, EguiPaintJob, EguiPixelsPerPoint, EguiPrimitive,
    EguiRenderOutput, EguiUserTextures, PlacedMesh,
    render::{
        DrawCommand, DrawPrimitive, EguiBevyPaintCallback, EguiCameraView, EguiDraw, EguiPipeline,
        EguiPipelineKey, EguiViewTarget, PaintCallbackDraw,
    },
};
use bevy_asset::prelude::*;
use bevy_derive::{Deref, DerefMut};
use bevy_ecs::{prelude::*, system::SystemParam};
use bevy_image::Image;
use bevy_log as log;
use bevy_math::{URect, UVec2, UVec4, Vec2};
use bevy_platform::collections::HashMap;
use bevy_render::{
    RenderApp,
    camera::ExtractedCamera,
    extract_resource::ExtractResource,
    render_asset::RenderAssets,
    render_resource::{
        BindGroup, BindGroupEntry, BindingResource, Buffer, BufferAddress, BufferDescriptor,
        BufferId, BufferUsages, CachedRenderPipelineId, DynamicUniformBuffer, Extent3d, Origin3d,
        PipelineCache, SamplerId, SpecializedRenderPipelines, TexelCopyBufferLayout,
        TexelCopyTextureInfo, TextureAspect, TextureViewId,
    },
    renderer::{RenderDevice, RenderQueue},
    sync_world::{MainEntity, RenderEntity},
    texture::GpuImage,
    view::ExtractedView,
};
use bytemuck::cast_slice;
use itertools::Itertools;
use std::{ops::Range, sync::Arc};
use wgpu_types::TextureFormat;

/// Extracted Egui settings.
#[derive(Resource, Deref, DerefMut, Default)]
pub struct ExtractedEguiSettings(pub EguiContextSettings);

/// The extracted version of [`EguiManagedTextures`].
#[derive(Debug, Resource)]
pub struct ExtractedEguiManagedTextures(pub HashMap<(Entity, u64), Handle<Image>>);
impl ExtractResource<RenderApp> for ExtractedEguiManagedTextures {
    type Source = EguiManagedTextures;

    fn extract_resource(source: &Self::Source) -> Self {
        Self(source.iter().map(|(k, v)| (*k, v.handle.clone())).collect())
    }
}

/// Corresponds to Egui's [`egui::TextureId`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EguiTextureId {
    /// Textures allocated via Egui.
    Managed(MainEntity, u64),
    /// Textures allocated via Bevy.
    User(u64),
}

/// Extracted Egui textures.
#[derive(SystemParam)]
pub struct ExtractedEguiTextures<'w> {
    /// Maps Egui managed texture ids to Bevy image handles.
    pub egui_textures: Res<'w, ExtractedEguiManagedTextures>,
    /// Maps Bevy managed texture handles to Egui user texture ids.
    pub user_textures: Res<'w, EguiUserTextures>,
}

impl ExtractedEguiTextures<'_> {
    /// Returns an iterator over all textures (both Egui and Bevy managed).
    pub fn handles(&self) -> impl Iterator<Item = (EguiTextureId, AssetId<Image>)> + '_ {
        self.egui_textures
            .0
            .iter()
            .map(|(&(window, texture_id), managed_tex)| {
                (
                    EguiTextureId::Managed(MainEntity::from(window), texture_id),
                    managed_tex.id(),
                )
            })
            .chain(
                self.user_textures
                    .textures
                    .iter()
                    .map(|(handle, (_, id))| (EguiTextureId::User(*id), *handle)),
            )
    }
}

/// Describes the transform buffer.
#[derive(Resource, Default)]
pub struct EguiTransforms {
    /// Uniform buffer.
    pub buffer: DynamicUniformBuffer<EguiTransform>,
    /// The Entity is from the main world.
    pub offsets: HashMap<MainEntity, u32>,
    /// Bind group.
    pub bind_group: Option<(BufferId, BindGroup)>,
    /// What the buffer holds.
    written: Vec<(MainEntity, EguiTransform)>,
}

/// Scale and translation for rendering Egui shapes. Is needed to transform Egui coordinates from
/// the screen space with the center at (0, 0) to the normalised viewport space.
#[derive(encase::ShaderType, Clone, Copy, Default, PartialEq)]
pub struct EguiTransform {
    /// Is affected by render target size and [`EguiPixelsPerPoint::pixels_per_point`].
    pub scale: Vec2,
    /// Normally equals `Vec2::new(-1.0, 1.0)`.
    pub translation: Vec2,
}

impl EguiTransform {
    /// Calculates the transform from the target size multiplied by [`EguiPixelsPerPoint::pixels_per_point`].
    pub fn new(target_size: Vec2, scale_factor: f32) -> Self {
        EguiTransform {
            scale: Vec2::new(
                2.0 / (target_size.x / scale_factor),
                -2.0 / (target_size.y / scale_factor),
            ),
            translation: Vec2::new(-1.0, 1.0),
        }
    }
}

/// Prepares Egui transforms.
pub fn prepare_egui_transforms_system(
    mut egui_transforms: ResMut<EguiTransforms>,
    views: Query<&EguiPixelsPerPoint>,
    render_targets: Query<(&ExtractedView, &ExtractedCamera, &EguiCameraView)>,
    render_device: Res<RenderDevice>,
    render_queue: Res<RenderQueue>,
    pipeline_cache: Res<PipelineCache>,
    egui_pipeline: Res<EguiPipeline>,
) -> Result {
    let mut transforms = Vec::new();
    for (view, camera, egui_camera_view) in render_targets.iter() {
        let Some(target_size) = camera.physical_target_size else {
            continue;
        };

        let &EguiPixelsPerPoint {
            pixels_per_point: scale_factor,
        } = views.get(egui_camera_view.0)?;
        transforms.push((
            view.retained_view_entity.main_entity,
            EguiTransform::new(target_size.as_vec2(), scale_factor),
        ));
    }
    if transforms == egui_transforms.written && egui_transforms.bind_group.is_some() {
        return Ok(());
    }

    let EguiTransforms {
        buffer, offsets, ..
    } = &mut *egui_transforms;
    buffer.clear();
    offsets.clear();
    for (entity, transform) in &transforms {
        offsets.insert(*entity, buffer.push(transform));
    }
    buffer.write_buffer(&render_device, &render_queue);
    egui_transforms.written = transforms;

    if let Some(buffer) = egui_transforms.buffer.buffer() {
        match egui_transforms.bind_group {
            Some((id, _)) if buffer.id() == id => {}
            _ => {
                let transform_bind_group = render_device.create_bind_group(
                    Some("egui transform bind group"),
                    &pipeline_cache
                        .get_bind_group_layout(&egui_pipeline.transform_bind_group_layout),
                    &[BindGroupEntry {
                        binding: 0,
                        resource: egui_transforms.buffer.binding().unwrap(),
                    }],
                );
                egui_transforms.bind_group = Some((buffer.id(), transform_bind_group));
            }
        };
    }

    Ok(())
}

/// What a texture's bind group was made of.
type TextureKey = (EguiTextureId, TextureViewId, SamplerId);

/// Maps Egui textures to bind groups.
#[derive(Resource, Default)]
pub struct EguiTextureBindGroups {
    /// The groups, and which place in them a texture has.
    pub groups: HashMap<EguiTextureId, (BindGroup, Option<u32>)>,
    made_of: Vec<TextureKey>,
}

/// Makes the bind groups again when a texture was added, changed or removed.
pub fn queue_bind_groups_system(
    mut bind_groups: ResMut<EguiTextureBindGroups>,
    egui_textures: ExtractedEguiTextures,
    render_device: Res<RenderDevice>,
    gpu_images: Res<RenderAssets<GpuImage>>,
    pipeline_cache: Res<PipelineCache>,
    egui_pipeline: Res<EguiPipeline>,
    mut found: Local<Vec<TextureKey>>,
) {
    let textures = || {
        egui_textures
            .handles()
            .filter_map(|(texture, handle_id)| Some((texture, gpu_images.get(handle_id)?)))
    };
    found.clear();
    found.extend(textures().map(|(t, image)| (t, image.texture_view.id(), image.sampler.id())));
    if *found == bind_groups.made_of {
        return;
    }

    let layout = pipeline_cache.get_bind_group_layout(&egui_pipeline.texture_bind_group_layout);
    let groups = &mut bind_groups.groups;
    groups.clear();
    if let Some(bindless) = egui_pipeline.bindless {
        let bindless = u32::from(bindless) as usize;
        for textures in textures().chunks(bindless).into_iter() {
            let (ids, images): (Vec<_>, Vec<_>) = textures.unzip();
            // Dereference needed to convert from bevy to wgpu type
            let views: Vec<_> = images.iter().map(|i| &*i.texture_view).collect();
            let samplers: Vec<_> = images.iter().map(|i| &*i.sampler).collect();
            let bind_group = render_device.create_bind_group(
                None,
                &layout,
                &[
                    BindGroupEntry {
                        binding: 0,
                        resource: BindingResource::TextureViewArray(&views),
                    },
                    BindGroupEntry {
                        binding: 1,
                        resource: BindingResource::SamplerArray(&samplers),
                    },
                ],
            );

            // Simply assign bind group to egui texture
            // Additional code is not needed because bevy RenderPass set_bind_group
            // removes redundant switching between bind groups
            for (offset, id) in ids.into_iter().enumerate() {
                groups.insert(id, (bind_group.clone(), Some(offset as u32)));
            }
        }
    } else {
        for (id, image) in textures() {
            let bind_group = render_device.create_bind_group(
                None,
                &layout,
                &[
                    BindGroupEntry {
                        binding: 0,
                        resource: BindingResource::TextureView(&image.texture_view),
                    },
                    BindGroupEntry {
                        binding: 1,
                        resource: BindingResource::Sampler(&image.sampler),
                    },
                ],
            );
            groups.insert(id, (bind_group, None));
        }
    }
    bind_groups.made_of = std::mem::take(&mut *found);
}

/// A piece of a texture that changed.
#[derive(Clone, Debug)]
pub struct TexturePiece {
    image: AssetId<Image>,
    origin: UVec2,
    size: UVec2,
    pixels: Vec<u8>,
    tries: u32,
}

/// Pieces of Egui's textures on their way to the graphics card.
#[derive(Resource, Default, Debug)]
pub struct EguiTexturePieces(pub Vec<TexturePiece>);

/// Puts `src` into `image` at `pos`, and gives it back as a piece to send on;
/// `None` when it doesn't fit.
pub(crate) fn write_piece(
    id: AssetId<Image>,
    image: &mut Image,
    pos: [usize; 2],
    src: &egui::ColorImage,
) -> Option<TexturePiece> {
    let width = image.width() as usize * 4;
    let (left, row) = (pos[0] * 4, src.width() * 4);
    if left + row > width || pos[1] + src.height() > image.height() as usize {
        return None;
    }
    let pixels: Vec<u8> = src.pixels.iter().flat_map(|c| c.to_array()).collect();
    let data = image.data.as_mut()?;
    if row > 0 {
        for (y, from) in pixels.chunks_exact(row).enumerate() {
            let start = (pos[1] + y) * width + left;
            data.get_mut(start..start + row)?.copy_from_slice(from);
        }
    }
    Some(TexturePiece {
        image: id,
        origin: UVec2::new(pos[0] as u32, pos[1] as u32),
        size: UVec2::new(src.width() as u32, src.height() as u32),
        pixels,
        tries: 0,
    })
}

/// Hands the changed pieces to the render world.
pub fn extract_texture_pieces_system(
    mut world: ResMut<bevy_render::MainWorld>,
    mut pieces: ResMut<EguiTexturePieces>,
) {
    if let Some(mut new) = world.get_resource_mut::<EguiTexturePieces>()
        && !new.0.is_empty()
    {
        pieces.0.append(&mut new.0);
    }
}

/// Writes the changed pieces into textures that are on the graphics card.
/// Those of one that isn't there yet wait for it.
pub fn write_texture_pieces_system(
    mut pieces: ResMut<EguiTexturePieces>,
    gpu_images: Res<RenderAssets<GpuImage>>,
    render_queue: Res<RenderQueue>,
) {
    if pieces.0.is_empty() {
        return;
    }
    const TRIES: u32 = 300;
    pieces.0.retain_mut(|piece| {
        let Some(image) = gpu_images.get(piece.image) else {
            piece.tries += 1;
            return piece.tries < TRIES;
        };
        let end = piece.origin + piece.size;
        let size = image.texture_descriptor.size;
        if piece.size.min_element() == 0 || end.x > size.width || end.y > size.height {
            return false;
        }
        render_queue.write_texture(
            TexelCopyTextureInfo {
                texture: &image.texture,
                mip_level: 0,
                origin: Origin3d {
                    x: piece.origin.x,
                    y: piece.origin.y,
                    z: 0,
                },
                aspect: TextureAspect::All,
            },
            &piece.pixels,
            TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(piece.size.x * 4),
                rows_per_image: None,
            },
            Extent3d {
                width: piece.size.x,
                height: piece.size.y,
                depth_or_array_layers: 1,
            },
        );
        false
    });
}

/// Cached Pipeline IDs for the specialized instances of `EguiPipeline`.
#[derive(Resource)]
pub struct EguiPipelines(pub HashMap<MainEntity, CachedRenderPipelineId>);

/// Queue [`EguiPipeline`] instances.
pub fn queue_pipelines_system(
    mut commands: Commands,
    pipeline_cache: Res<PipelineCache>,
    mut specialized_pipelines: ResMut<SpecializedRenderPipelines<EguiPipeline>>,
    egui_pipeline: Res<EguiPipeline>,
    egui_views: Query<&EguiViewTarget, With<ExtractedView>>,
    camera_views: Query<(&MainEntity, &ExtractedCamera)>,
) {
    let pipelines: HashMap<MainEntity, CachedRenderPipelineId> = egui_views
        .iter()
        .filter_map(|egui_camera_view| {
            let (main_entity, extracted_camera) = camera_views.get(egui_camera_view.0).ok()?;

            let pipeline_id = specialized_pipelines.specialize(
                &pipeline_cache,
                &egui_pipeline,
                EguiPipelineKey {
                    target_format: if extracted_camera.hdr {
                        TextureFormat::Rgba16Float
                    } else {
                        TextureFormat::Rgba8UnormSrgb
                    },
                },
            );
            Some((*main_entity, pipeline_id))
        })
        .collect();

    commands.insert_resource(EguiPipelines(pipelines));
}

/// Cached Pipeline IDs for the specialized instances of `EguiPipeline`.
#[derive(Default, Resource)]
pub struct EguiRenderData(pub(crate) HashMap<MainEntity, EguiRenderTargetData>);

pub(crate) struct EguiRenderTargetData {
    keep: bool,
    pub(crate) render_entity: RenderEntity,
    /// What the buffers hold.
    vertex_data: Vec<egui::epaint::Vertex>,
    vertex_buffer_capacity: usize,
    pub(crate) vertex_buffer: Option<Buffer>,
    index_data: Vec<u32>,
    index_buffer_capacity: usize,
    pub(crate) index_buffer: Option<Buffer>,
    pub(crate) draw_commands: Vec<DrawCommand>,
    pub(crate) postponed_updates: Vec<(egui::Rect, PaintCallbackDraw)>,
    pub(crate) pixels_per_point: f32,
    pub(crate) target_size: UVec2,
    pub(crate) key: Option<EguiPipelineKey>,
    /// What the buffers were filled from, and for which pixels per point and
    /// viewport.
    shown: Option<(Arc<Vec<EguiPaintJob>>, f32, UVec4)>,
    /// Each job's draw command and which of `parts` it is, if any.
    jobs: Vec<Option<(usize, usize)>>,
    parts: Vec<Part>,
    /// The jobs that aren't where they were made for.
    moved: Vec<usize>,
    vertex_changes: Changes,
    index_changes: Changes,
    /// Whether the buffers were filled cut and merged (see `fill`).
    merged: bool,
}

impl Default for EguiRenderTargetData {
    fn default() -> Self {
        Self {
            keep: false,
            render_entity: RenderEntity::from(Entity::PLACEHOLDER),
            vertex_data: Vec::new(),
            vertex_buffer_capacity: 0,
            vertex_buffer: None,
            index_data: Vec::new(),
            index_buffer_capacity: 0,
            index_buffer: None,
            draw_commands: Vec::new(),
            postponed_updates: Vec::new(),
            pixels_per_point: 1.0,
            target_size: UVec2::ZERO,
            key: None,
            shown: None,
            jobs: Vec::new(),
            parts: Vec::new(),
            moved: Vec::new(),
            vertex_changes: Changes::default(),
            index_changes: Changes::default(),
            merged: false,
        }
    }
}

/// Which elements of a buffer have to be sent.
#[derive(Default)]
struct Changes(Vec<Range<usize>>);

impl Changes {
    /// How far apart changes are sent as one, and how many are sent at most.
    const NEAR: usize = 256;
    const MOST: usize = 16;

    fn add(&mut self, range: Range<usize>) {
        if range.is_empty() {
            return;
        }
        match self.0.last_mut() {
            Some(last)
                if range.start <= last.end + Self::NEAR && last.start <= range.end + Self::NEAR =>
            {
                last.start = last.start.min(range.start);
                last.end = last.end.max(range.end);
            }
            _ => self.0.push(range),
        }
    }

    /// Sends the changes to `buffer`, made anew when `data` has outgrown it.
    fn send<T: bytemuck::NoUninit>(
        &mut self,
        data: &[T],
        buffer: &mut Option<Buffer>,
        capacity: &mut usize,
        (label, usage): (&'static str, BufferUsages),
        render_device: &RenderDevice,
        render_queue: &RenderQueue,
    ) {
        let bytes: &[u8] = cast_slice(data);
        if bytes.len() > *capacity {
            *capacity = bytes.len().next_power_of_two();
            *buffer = Some(render_device.create_buffer(&BufferDescriptor {
                label: Some(label),
                size: *capacity as BufferAddress,
                usage: BufferUsages::COPY_DST | usage,
                mapped_at_creation: false,
            }));
            self.0.clear();
            self.0.push(0..data.len());
        }
        if self.0.len() > Self::MOST {
            let start = self.0.iter().map(|r| r.start).min().unwrap_or(0);
            let end = self.0.iter().map(|r| r.end).max().unwrap_or(0);
            self.0.clear();
            self.0.push(start..end);
        }
        if let Some(buffer) = buffer {
            for range in self.0.drain(..) {
                let size = std::mem::size_of::<T>();
                render_queue.write_buffer(
                    buffer,
                    (range.start * size) as BufferAddress,
                    &bytes[range.start * size..range.end * size],
                );
            }
        }
        self.0.clear();
    }
}

/// A mesh in the buffers.
struct Part {
    mesh: Arc<egui::Mesh>,
    /// What of it is drawn: all of it, or what is inside its clip.
    drawn: Arc<egui::Mesh>,
    /// How it was cut (see `fill`).
    cut: Option<Option<URect>>,
    bounds: egui::Rect,
    at: egui::Vec2,
    vertex: usize,
    index: usize,
    /// Drawn somewhere else than at `at`.
    moved: bool,
}

const CHUNK: usize = 256;

/// The pixels whose middles are in `bounds` (in points), inside `full`.
fn covers(bounds: egui::Rect, pixels_per_point: f32, full: URect) -> Option<URect> {
    let first = |v: f32| (v * pixels_per_point - 0.5).ceil().max(0.0) as u32;
    let past = |v: f32| ((v * pixels_per_point - 0.5).floor() + 1.0).max(0.0) as u32;
    let r = URect {
        min: UVec2::new(first(bounds.min.x), first(bounds.min.y)),
        max: UVec2::new(past(bounds.max.x), past(bounds.max.y)),
    }
    .intersect(full);
    (!r.is_empty()).then_some(r)
}

fn mix(a: egui::epaint::Vertex, b: egui::epaint::Vertex, t: f32) -> egui::epaint::Vertex {
    let c = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t).round() as u8;
    let [ar, ag, ab, aa] = a.color.to_array();
    let [br, bg, bb, ba] = b.color.to_array();
    egui::epaint::Vertex {
        pos: a.pos + (b.pos - a.pos) * t,
        uv: a.uv + (b.uv - a.uv) * t,
        color: egui::Color32::from_rgba_premultiplied(c(ar, br), c(ag, bg), c(ab, bb), c(aa, ba)),
    }
}

/// The part of `mesh`, drawn moved by `at`, inside `rect`.
fn cut_mesh(mesh: &egui::Mesh, rect: egui::Rect, at: egui::Vec2) -> egui::Mesh {
    let rect = rect.translate(-at);
    let mut out = egui::Mesh {
        indices: Vec::with_capacity(mesh.indices.len()),
        vertices: mesh.vertices.clone(),
        texture_id: mesh.texture_id,
    };
    let sides: [fn(egui::Pos2, egui::Rect) -> f32; 4] = [
        |p, r| p.x - r.min.x,
        |p, r| r.max.x - p.x,
        |p, r| p.y - r.min.y,
        |p, r| r.max.y - p.y,
    ];
    let mut poly = Vec::with_capacity(9);
    let mut next = Vec::with_capacity(9);
    for tri in mesh.indices.chunks_exact(3) {
        let v = [tri[0], tri[1], tri[2]].map(|i| mesh.vertices[i as usize]);
        if v.iter().all(|v| rect.contains(v.pos)) {
            out.indices.extend_from_slice(tri);
            continue;
        }
        if sides.iter().any(|side| v.iter().all(|v| side(v.pos, rect) < 0.0)) {
            continue;
        }
        poly.clear();
        poly.extend_from_slice(&v);
        for side in sides {
            next.clear();
            for (i, &p) in poly.iter().enumerate() {
                let q = poly[(i + 1) % poly.len()];
                let (a, b) = (side(p.pos, rect), side(q.pos, rect));
                if a >= 0.0 {
                    next.push(p);
                }
                if (a >= 0.0) != (b >= 0.0) {
                    next.push(mix(p, q, a / (a - b)));
                }
            }
            std::mem::swap(&mut poly, &mut next);
            if poly.len() < 3 {
                break;
            }
        }
        if poly.len() < 3 {
            continue;
        }
        let first = out.vertices.len() as u32;
        out.vertices.extend_from_slice(&poly);
        for i in 1..poly.len() as u32 - 1 {
            out.indices.extend([first, first + i, first + i + 1]);
        }
    }
    out
}

/// Makes room for `len` elements at `at`.
fn make_room<T: Copy + Default>(data: &mut Vec<T>, at: usize, len: usize, changes: &mut Changes) {
    if data.len() < at + len {
        // Whatever was past the end is not what's in the buffer there.
        changes.add(data.len()..at + len);
        data.resize(at + len, T::default());
    }
}

/// Puts the vertices of a mesh, moved by `by`, into `data` and notes the
/// chunks of them that weren't there already.
fn put_vertices(
    data: &mut Vec<egui::epaint::Vertex>,
    at: usize,
    new: &[egui::epaint::Vertex],
    by: egui::Vec2,
    changes: &mut Changes,
) {
    make_room(data, at, new.len(), changes);
    let olds = data[at..at + new.len()].chunks_mut(CHUNK);
    if by != egui::Vec2::ZERO {
        for (old, new) in olds.zip(new.chunks(CHUNK)) {
            for (old, new) in old.iter_mut().zip(new) {
                *old = *new;
                old.pos += by;
            }
        }
        changes.add(at..at + new.len());
        return;
    }
    for (i, (old, new)) in olds.zip(new.chunks(CHUNK)).enumerate() {
        if cast_slice::<_, u8>(old) != cast_slice::<_, u8>(new) {
            old.copy_from_slice(new);
            let start = at + i * CHUNK;
            changes.add(start..start + new.len());
        }
    }
}

/// [`put_vertices`] for the indices of a mesh whose first vertex is `base`.
fn put_indices(data: &mut Vec<u32>, at: usize, new: &[u32], base: u32, changes: &mut Changes) {
    make_room(data, at, new.len(), changes);
    let olds = data[at..at + new.len()].chunks_mut(CHUNK);
    for (i, (old, new)) in olds.zip(new.chunks(CHUNK)).enumerate() {
        let mut other = 0;
        for (old, new) in old.iter_mut().zip(new) {
            let new = new + base;
            other |= *old ^ new;
            *old = new;
        }
        if other != 0 {
            let start = at + i * CHUNK;
            changes.add(start..start + new.len());
        }
    }
}

impl EguiRenderTargetData {
    /// Goes through the jobs of a new pass.
    /// With `merge`, meshes are cut to their clips and drawn together.
    fn fill(
        &mut self,
        viewport: UVec4,
        main_entity: MainEntity,
        paint_jobs: &[EguiPaintJob],
        merge: bool,
    ) {
        self.draw_commands.clear();
        self.jobs.clear();
        self.moved.clear();
        let (mut count, mut vertices, mut indices) = (0, 0, 0);
        for EguiPaintJob {
            clip_rect,
            primitive,
        } in paint_jobs
        {
            let clip_rect = *clip_rect;
            let clip_urect = URect {
                min: UVec2 {
                    x: (clip_rect.min.x * self.pixels_per_point).round() as u32,
                    y: (clip_rect.min.y * self.pixels_per_point).round() as u32,
                },
                max: UVec2 {
                    x: (clip_rect.max.x * self.pixels_per_point).round() as u32,
                    y: (clip_rect.max.y * self.pixels_per_point).round() as u32,
                },
            };

            let full = URect::new(
                viewport.x,
                viewport.y,
                viewport.x + viewport.z,
                viewport.y + viewport.w,
            );
            let scissor = clip_urect.intersect(full);
            if scissor.is_empty() {
                self.jobs.push(None);
                continue;
            }

            let PlacedMesh { mesh, at } = match primitive {
                EguiPrimitive::Mesh(mesh) => mesh,
                EguiPrimitive::Callback(paint_callback) => {
                    self.jobs.push(None);
                    let callback = match paint_callback
                        .callback
                        .clone()
                        .downcast::<EguiBevyPaintCallback>()
                    {
                        Ok(callback) => callback,
                        Err(err) => {
                            log::error!("Unsupported Egui paint callback type: {err:?}");
                            continue;
                        }
                    };
                    self.draw_commands.push(DrawCommand {
                        primitive: DrawPrimitive::PaintCallback(PaintCallbackDraw {
                            callback,
                            rect: paint_callback.rect,
                        }),
                        clip_rect,
                    });
                    continue;
                }
            };

            let egui_texture = match mesh.texture_id {
                egui::TextureId::Managed(id) => {
                    EguiTextureId::Managed(main_entity, id)
                }
                egui::TextureId::User(id) => EguiTextureId::User(id),
            };
            let old = self
                .parts
                .get(count)
                .filter(|p| Arc::ptr_eq(&p.mesh, mesh) && p.at == *at);
            let bounds = old.map_or_else(|| mesh.calc_bounds(), |p| p.bounds);
            let cut = if !merge {
                None
            } else if covers(bounds.translate(*at), self.pixels_per_point, full)
                .is_none_or(|c| c.min.cmpge(scissor.min).all() && c.max.cmple(scissor.max).all())
            {
                Some(None)
            } else {
                Some(Some(scissor))
            };
            let drawn = match (old, cut) {
                (Some(p), cut) if p.cut == cut => p.drawn.clone(),
                (_, Some(Some(scissor))) => Arc::new(cut_mesh(
                    mesh,
                    egui::Rect::from_min_max(
                        egui::pos2(scissor.min.x as f32, scissor.min.y as f32),
                        egui::pos2(scissor.max.x as f32, scissor.max.y as f32),
                    ) / self.pixels_per_point,
                    *at,
                )),
                _ => mesh.clone(),
            };
            if drawn.indices.is_empty() {
                self.jobs.push(None);
                continue;
            }
            let there = self.parts.get(count).is_some_and(|p| {
                Arc::ptr_eq(&p.mesh, mesh)
                    && Arc::ptr_eq(&p.drawn, &drawn)
                    && !p.moved
                    && (p.at, p.vertex, p.index) == (*at, vertices, indices)
            });
            let clip_rect = if cut.is_some() {
                egui::Rect::EVERYTHING
            } else {
                clip_rect
            };
            match self.draw_commands.last_mut() {
                Some(DrawCommand {
                    clip_rect: last,
                    primitive: DrawPrimitive::Egui(draw),
                }) if *last == clip_rect && draw.egui_texture == egui_texture => {
                    draw.vertices_count += drawn.indices.len();
                }
                _ => self.draw_commands.push(DrawCommand {
                    primitive: DrawPrimitive::Egui(EguiDraw {
                        first_index: indices as u32,
                        vertices_count: drawn.indices.len(),
                        egui_texture,
                    }),
                    clip_rect,
                }),
            }
            self.jobs.push(Some((self.draw_commands.len() - 1, count)));

            if !there {
                put_vertices(
                    &mut self.vertex_data,
                    vertices,
                    &drawn.vertices,
                    *at,
                    &mut self.vertex_changes,
                );
                put_indices(
                    &mut self.index_data,
                    indices,
                    &drawn.indices,
                    vertices as u32,
                    &mut self.index_changes,
                );
                let part = Part {
                    mesh: mesh.clone(),
                    drawn: drawn.clone(),
                    cut,
                    bounds,
                    at: *at,
                    vertex: vertices,
                    index: indices,
                    moved: false,
                };
                match self.parts.get_mut(count) {
                    Some(old) => *old = part,
                    None => self.parts.push(part),
                }
            }
            count += 1;
            vertices += drawn.vertices.len();
            indices += drawn.indices.len();
        }
        self.parts.truncate(count);
        self.vertex_data.truncate(vertices);
        self.index_data.truncate(indices);
    }

    /// Puts the jobs in `moved` where they are now, and those that were moved
    /// before and aren't any more back.
    fn place(
        &mut self,
        paint_jobs: &[EguiPaintJob],
        moved: &[(usize, Option<(egui::Vec2, egui::Rect)>)],
    ) {
        let was = std::mem::take(&mut self.moved);
        for i in was {
            if !moved.iter().any(|(m, _)| *m == i)
                && let Some(job) = paint_jobs.get(i)
            {
                self.place_one(i, Some((egui::Vec2::ZERO, job.clip_rect)));
            }
        }
        for &(i, to) in moved {
            self.place_one(i, to);
            self.moved.push(i);
        }
    }

    fn place_one(&mut self, job: usize, to: Option<(egui::Vec2, egui::Rect)>) {
        let Some(&Some((command, part))) = self.jobs.get(job) else {
            return;
        };
        let Some((by, clip_rect)) = to else {
            self.draw_commands[command].clip_rect = egui::Rect::ZERO;
            return;
        };
        self.draw_commands[command].clip_rect = clip_rect;
        let part = &mut self.parts[part];
        part.moved = by != egui::Vec2::ZERO;
        put_vertices(
            &mut self.vertex_data,
            part.vertex,
            &part.drawn.vertices,
            part.at + by,
            &mut self.vertex_changes,
        );
    }
}

/// How many draws `paint_jobs` take on a `size` screen.
#[doc(hidden)]
pub fn draws(paint_jobs: &[EguiPaintJob], size: UVec2, pixels_per_point: f32) -> usize {
    let mut data = EguiRenderTargetData {
        pixels_per_point,
        ..Default::default()
    };
    let viewport = UVec4::new(0, 0, size.x, size.y);
    data.fill(viewport, MainEntity::from(Entity::PLACEHOLDER), paint_jobs, true);
    data.draw_commands.len()
}

/// Fills the buffers with what changed since the last frame.
pub fn prepare_egui_render_target_data_system(
    mut render_data: ResMut<EguiRenderData>,
    render_targets: Query<(
        Entity,
        &ExtractedView,
        &EguiPixelsPerPoint,
        &EguiViewTarget,
        &EguiRenderOutput,
    )>,
    extracted_cameras: Query<&ExtractedCamera>,
    render_device: Res<RenderDevice>,
    render_queue: Res<RenderQueue>,
) {
    let render_data = &mut render_data.0;
    render_data.retain(|_, data| {
        let keep = data.keep;
        data.keep = false;
        keep
    });

    for (render_entity, view, computed_scale_factor, egui_view_target, render_output) in
        render_targets.iter()
    {
        let data = render_data
            .entry(view.retained_view_entity.main_entity)
            .or_default();

        data.keep = true;
        data.render_entity = render_entity.into();

        // Construct a pipeline key based on a render target.
        let Ok(extracted_camera) = extracted_cameras.get(egui_view_target.0) else {
            // This is ok when a window is minimized.
            log::trace!("ExtractedCamera entity doesn't exist for the Egui view");
            continue;
        };
        data.key = Some(EguiPipelineKey {
            target_format: view.target_format,
        });

        data.pixels_per_point = computed_scale_factor.pixels_per_point;
        if extracted_camera
            .physical_viewport_size
            .is_none_or(|size| size.x < 1 || size.y < 1)
        {
            continue;
        }

        let paint_jobs = &render_output.paint_jobs;
        let merge = render_output.moved.is_empty();
        let same = data.shown.as_ref().is_some_and(|(jobs, scale, viewport)| {
            Arc::ptr_eq(jobs, paint_jobs)
                && *scale == data.pixels_per_point
                && *viewport == view.viewport
                && data.merged == merge
        });
        if !same {
            data.merged = merge;
            data.fill(
                view.viewport,
                view.retained_view_entity.main_entity,
                paint_jobs,
                merge,
            );
            data.shown = Some((paint_jobs.clone(), data.pixels_per_point, view.viewport));
        }
        data.place(paint_jobs, &render_output.moved);

        data.postponed_updates.clear();
        for command in &data.draw_commands {
            if let DrawPrimitive::PaintCallback(draw) = &command.primitive {
                data.postponed_updates.push((
                    command.clip_rect,
                    PaintCallbackDraw {
                        callback: draw.callback.clone(),
                        rect: draw.rect,
                    },
                ));
            }
        }

        data.vertex_changes.send(
            &data.vertex_data,
            &mut data.vertex_buffer,
            &mut data.vertex_buffer_capacity,
            ("egui vertex buffer", BufferUsages::VERTEX),
            &render_device,
            &render_queue,
        );
        data.index_changes.send(
            &data.index_data,
            &mut data.index_buffer,
            &mut data.index_buffer_capacity,
            ("egui index buffer", BufferUsages::INDEX),
            &render_device,
            &render_queue,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(x: f32, n: usize) -> EguiPaintJob {
        let mut mesh = egui::Mesh::default();
        for i in 0..n {
            let at = egui::pos2(x + i as f32, 0.0);
            mesh.add_colored_rect(
                egui::Rect::from_min_size(at, egui::Vec2::splat(1.0)),
                egui::Color32::RED,
            );
        }
        EguiPaintJob {
            clip_rect: egui::Rect::from_min_size(egui::Pos2::ZERO, egui::Vec2::splat(100.0)),
            primitive: EguiPrimitive::Mesh(PlacedMesh {
                mesh: Arc::new(mesh),
                at: egui::vec2(0.0, x),
            }),
        }
    }

    /// The buffer as the graphics card has it, by only the changes.
    fn send<T: Copy + Default>(card: &mut Vec<T>, data: &[T], changes: &mut Changes) -> usize {
        card.resize(card.len().max(data.len()), T::default());
        let mut sent = 0;
        for r in changes.0.drain(..) {
            let r = r.start..r.end.min(data.len());
            sent += r.len();
            card[r.clone()].copy_from_slice(&data[r]);
        }
        sent
    }

    #[test]
    fn meshes_inside_their_clip_are_drawn_together() {
        let clip = |x: f32| egui::Rect::from_min_size(egui::pos2(x, 0.0), egui::Vec2::splat(10.0));
        let quad = |x: f32, clip_rect: egui::Rect| {
            let mut mesh = egui::Mesh::default();
            let at = egui::Rect::from_min_size(egui::pos2(x, 2.0), egui::Vec2::splat(4.0));
            mesh.add_colored_rect(at, egui::Color32::RED);
            EguiPaintJob {
                clip_rect,
                primitive: EguiPrimitive::Mesh(PlacedMesh {
                    mesh: Arc::new(mesh),
                    at: egui::Vec2::ZERO,
                }),
            }
        };
        let size = UVec2::new(100, 100);
        let inside: Vec<_> = (0..5).map(|i| quad(i as f32 * 10.0 + 2.0, clip(i as f32 * 10.0))).collect();
        assert_eq!(draws(&inside, size, 1.0), 1);
        let cut: Vec<_> = (0..5).map(|i| quad(i as f32 * 10.0 + 8.0, clip(i as f32 * 10.0))).collect();
        assert_eq!(draws(&cut, size, 1.0), 1);
    }

    #[test]
    fn meshes_are_cut_to_their_clip() {
        let mut mesh = egui::Mesh::default();
        let r = egui::Rect::from_min_max(egui::pos2(8.0, 2.0), egui::pos2(12.0, 6.0));
        mesh.add_rect_with_uv(r, r, egui::Color32::RED);
        let clip = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(10.0, 10.0));
        let cut = cut_mesh(&mesh, clip, egui::vec2(1.0, 0.0));
        let used: Vec<_> = cut.indices.iter().map(|i| cut.vertices[*i as usize]).collect();
        assert!(used.iter().all(|v| v.pos.x <= 9.0 && v.uv == v.pos));
        let area: f32 = cut
            .indices
            .chunks_exact(3)
            .map(|t| {
                let [a, b, c] = [t[0], t[1], t[2]].map(|i| cut.vertices[i as usize].pos);
                ((b - a).x * (c - a).y - (b - a).y * (c - a).x).abs() / 2.0
            })
            .sum();
        assert!((area - 4.0).abs() < 1e-4);
        assert!(cut_mesh(&mesh, clip, egui::vec2(5.0, 0.0)).indices.is_empty());
        assert_eq!(cut_mesh(&mesh, clip.expand(5.0), egui::Vec2::ZERO).indices, mesh.indices);
    }

    #[test]
    fn the_card_gets_only_what_changed() {
        let mut data = EguiRenderTargetData::default();
        let (mut vertices, mut indices) = (Vec::new(), Vec::new());
        let mut pass = |jobs: &[EguiPaintJob], moved: &[(usize, Option<_>)], new: bool| {
            if new {
                data.fill(UVec4::new(0, 0, 100, 100), MainEntity::from(Entity::PLACEHOLDER), jobs, false);
            }
            data.place(jobs, moved);
            let sent = send(&mut vertices, &data.vertex_data, &mut data.vertex_changes)
                + send(&mut indices, &data.index_data, &mut data.index_changes);
            let mut want = (Vec::new(), Vec::new());
            for (i, job) in jobs.iter().enumerate() {
                let EguiPrimitive::Mesh(PlacedMesh { mesh, at }) = &job.primitive else {
                    unreachable!()
                };
                let by = moved
                    .iter()
                    .find(|m| m.0 == i)
                    .and_then(|m| m.1)
                    .map_or(egui::Vec2::ZERO, |m: (egui::Vec2, egui::Rect)| m.0);
                let base = want.0.len() as u32;
                want.1.extend(mesh.indices.iter().map(|i| i + base));
                want.0
                    .extend(mesh.vertices.iter().map(|v| egui::epaint::Vertex {
                        pos: v.pos + (*at + by),
                        ..*v
                    }));
            }
            assert_eq!(vertices[..want.0.len()], want.0);
            assert_eq!(indices[..want.1.len()], want.1);
            sent
        };
        let all = egui::Rect::EVERYTHING;
        let a = [job(0.0, 900), job(5.0, 3), job(9.0, 700)];
        assert!(pass(&a, &[], true) > 9000);
        assert_eq!(pass(&a, &[], true), 0);
        let by = egui::vec2(3.0, 4.0);
        assert!(pass(&a, &[(1, Some((by, all)))], false) < 1000);
        assert!(pass(&a, &[], false) > 0);
        pass(&a, &[(0, Some((by, all))), (2, Some((by, all)))], false);
        pass(&[job(0.0, 2), job(5.0, 30)], &[], true);
        pass(&a, &[], true);
        assert!(pass(&[a[0].clone(), job(6.0, 3), a[2].clone()], &[], true) < 1000);
        pass(&[job(0.0, 900), job(6.0, 3), job(9.0, 700)], &[], true);
    }
}
