use std::mem::size_of;

use bevy::asset::{RenderAssetUsages, embedded_asset};
use bevy::camera::primitives::Aabb;
use bevy::camera::visibility::NoAutoAabb;
use bevy::ecs::system::SystemParam;
use bevy::math::Vec3A;
use bevy::mesh::{Indices, MeshTag, MeshVertexBufferLayoutRef, PrimitiveTopology};
use bevy::pbr::{
    ExtendedMaterial, MaterialExtension, MaterialExtensionKey, MaterialExtensionPipeline, MaterialPlugin,
};
use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use bevy::render::render_asset::RenderAssets;
use bevy::render::render_resource::{
    AsBindGroup, Extent3d, Origin3d, RenderPipelineDescriptor, SpecializedMeshPipelineError,
    TexelCopyBufferLayout, TexelCopyTextureInfo, TextureAspect, TextureDimension, TextureFormat,
};
use bevy::render::renderer::RenderQueue;
use bevy::render::texture::GpuImage;
use bevy::render::{ExtractSchedule, MainWorld, Render, RenderApp, RenderSystems};
use bevy::shader::ShaderRef;

/// Texels across the texture; `WIDTH` in `sprites.wesl` is the same.
const WIDTH: usize = 1024;
const FIRST_ROWS: u32 = 16;
const MOST_ROWS: u32 = 2048;

pub(crate) type SpriteMaterial = ExtendedMaterial<StandardMaterial, Placed>;
type Texel = [u32; 4];

#[derive(Asset, TypePath, AsBindGroup, Debug, Clone)]
pub(crate) struct Placed {
    #[texture(100, sample_type = "u_int", visibility(vertex))]
    data: Handle<Image>,
}

impl MaterialExtension for Placed {
    fn vertex_shader() -> ShaderRef {
        "embedded://playlibre_engine/sprites.wesl".into()
    }

    fn enable_prepass() -> bool {
        false
    }

    fn enable_shadows() -> bool {
        false
    }

    fn specialize(
        _pipeline: &MaterialExtensionPipeline,
        descriptor: &mut RenderPipelineDescriptor,
        layout: &MeshVertexBufferLayoutRef,
        _key: MaterialExtensionKey<Self>,
    ) -> Result<(), SpecializedMeshPipelineError> {
        descriptor.vertex.buffers = vec![layout.0.get_layout(&[
            Mesh::ATTRIBUTE_POSITION.at_shader_location(0),
            Mesh::ATTRIBUTE_NORMAL.at_shader_location(1),
            Mesh::ATTRIBUTE_UV_0.at_shader_location(2),
        ])?];
        descriptor.vertex.shader_defs.push("VERTEX_COLORS".into());
        if let Some(fragment) = descriptor.fragment.as_mut() {
            fragment.shader_defs.push("VERTEX_COLORS".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Shape {
    Puff,
    Cube,
    Card,
    Strip,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Paint {
    pub picture: Option<Handle<Image>>,
    pub emissive: LinearRgba,
    pub unlit: bool,
    pub opaque: bool,
    pub two_sided: bool,
    pub additive: bool,
    pub shadowed: bool,
}

type PaintKey = (Option<AssetId<Image>>, [u32; 3], [bool; 4]);

impl Paint {
    fn key(&self) -> PaintKey {
        let q = |x: f32| (x * 256.0).round() as i32 as u32;
        let glow = if self.unlit {
            [0; 3]
        } else {
            [q(self.emissive.red), q(self.emissive.green), q(self.emissive.blue)]
        };
        (
            self.picture.as_ref().map(Handle::id),
            glow,
            [self.unlit, self.opaque, self.two_sided, self.additive],
        )
    }

    fn material(&self) -> StandardMaterial {
        StandardMaterial {
            base_color: Color::WHITE,
            base_color_texture: self.picture.clone(),
            emissive: self.emissive,
            unlit: self.unlit,
            alpha_mode: if self.additive {
                AlphaMode::Add
            } else if self.opaque {
                AlphaMode::Opaque
            } else {
                AlphaMode::Blend
            },
            perceptual_roughness: 0.9,
            cull_mode: if self.two_sided { None } else { StandardMaterial::default().cull_mode },
            double_sided: self.two_sided,
            ..default()
        }
    }
}

#[derive(Resource, Default)]
pub(crate) struct Sprites {
    texels: Vec<Texel>,
    data: Handle<Image>,
    rows: u32,
    meshes: HashMap<(Shape, usize), Handle<Mesh>>,
    materials: HashMap<PaintKey, Handle<SpriteMaterial>>,
    frame: u32,
    fresh: bool,
}

pub(crate) fn build(app: &mut App) {
    app.init_resource::<Sprites>();
    if !app.world().contains_resource::<Assets<Image>>() {
        app.init_asset::<Image>();
    }
    if app.get_sub_app(RenderApp).is_none() {
        app.init_asset::<SpriteMaterial>();
    } else {
        embedded_asset!(app, "sprites.wesl");
        app.add_plugins(MaterialPlugin::<SpriteMaterial>::default());
    }
    app.add_systems(First, start).add_systems(PostUpdate, make_room);
    let Some(render) = app.get_sub_app_mut(RenderApp) else { return };
    render
        .init_resource::<Upload>()
        .add_systems(ExtractSchedule, take)
        .add_systems(Render, upload.in_set(RenderSystems::PrepareResources));
}

pub(crate) fn start(mut sprites: ResMut<Sprites>) {
    let sprites = &mut *sprites;
    sprites.texels.clear();
    sprites.fresh = true;
    sprites.frame = sprites.frame.wrapping_add(1);
    if sprites.frame.is_multiple_of(300) {
        sprites.materials.retain(|_, m| crate::view::in_use(m));
    }
}

fn make_room(
    mut sprites: ResMut<Sprites>,
    mut images: ResMut<Assets<Image>>,
    mut materials: ResMut<Assets<SpriteMaterial>>,
) {
    let sprites = &mut *sprites;
    let needed = sprites.texels.len().div_ceil(WIDTH) as u32;
    if needed == 0 || needed <= sprites.rows {
        return;
    }
    sprites.rows = needed.next_power_of_two().max(FIRST_ROWS);
    sprites.data = images.add(Image::new_fill(
        Extent3d { width: WIDTH as u32, height: sprites.rows, depth_or_array_layers: 1 },
        TextureDimension::D2,
        &[0; size_of::<Texel>()],
        TextureFormat::Rgba32Uint,
        RenderAssetUsages::RENDER_WORLD,
    ));
    for handle in sprites.materials.values() {
        if let Some(mut material) = materials.get_mut(handle) {
            material.extension.data = sprites.data.clone();
        }
    }
}

#[derive(Resource, Default)]
struct Upload {
    texels: Vec<Texel>,
    data: Handle<Image>,
}

fn take(mut main: ResMut<MainWorld>, mut upload: ResMut<Upload>) {
    let Some(mut sprites) = main.get_resource_mut::<Sprites>() else { return };
    if !std::mem::take(&mut sprites.fresh) {
        return;
    }
    std::mem::swap(&mut sprites.texels, &mut upload.texels);
    if upload.data != sprites.data {
        upload.data = sprites.data.clone();
    }
}

fn upload(mut upload: ResMut<Upload>, images: Res<RenderAssets<GpuImage>>, queue: Res<RenderQueue>) {
    if upload.texels.is_empty() {
        return;
    }
    let Some(image) = images.get(&upload.data) else { return };
    let rows = upload.texels.len().div_ceil(WIDTH);
    upload.texels.resize(rows * WIDTH, [0; 4]);
    queue.write_texture(
        TexelCopyTextureInfo {
            texture: &image.texture,
            mip_level: 0,
            origin: Origin3d::ZERO,
            aspect: TextureAspect::All,
        },
        bytemuck::cast_slice(&upload.texels),
        TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some((WIDTH * size_of::<Texel>()) as u32),
            rows_per_image: None,
        },
        Extent3d { width: WIDTH as u32, height: rows as u32, depth_or_array_layers: 1 },
    );
    upload.texels.clear();
}

fn copies(count: usize) -> usize {
    count.next_power_of_two().max(8)
}

fn mesh(shape: Shape, copies: usize) -> Mesh {
    let one = match shape {
        Shape::Puff => Sphere::new(0.5).mesh().ico(1).expect("a low ico sphere is valid"),
        Shape::Cube => Cuboid::new(1.0, 1.0, 1.0).into(),
        Shape::Card => Rectangle::new(1.0, 1.0).into(),
        Shape::Strip => return strip_mesh(copies),
    };
    let read = |name| match one.attribute(name) {
        Some(bevy::mesh::VertexAttributeValues::Float32x3(v)) => v.clone(),
        _ => Vec::new(),
    };
    let (corners, normals) = (read(Mesh::ATTRIBUTE_POSITION), read(Mesh::ATTRIBUTE_NORMAL));
    let order: Vec<u32> = one.indices().map(|i| i.iter().map(|i| i as u32).collect()).unwrap_or_default();
    let mut indices = Vec::with_capacity(order.len() * copies);
    let mut places = Vec::with_capacity(corners.len() * copies);
    for i in 0..copies {
        places.extend(std::iter::repeat_n([i as f32, 0.0], corners.len()));
        indices.extend(order.iter().map(|k| k + (i * corners.len()) as u32));
    }
    built(corners.repeat(copies), normals.repeat(copies), places, indices)
}

fn strip_mesh(points: usize) -> Mesh {
    let mut places = Vec::with_capacity(points * 2);
    let mut indices = Vec::with_capacity(points * 6);
    for i in 0..points as u32 {
        places.extend([[i as f32, 0.0], [i as f32, 1.0]]);
        if i > 0 {
            let n = i * 2;
            indices.extend([n - 2, n - 1, n + 1, n - 2, n + 1, n]);
        }
    }
    built(vec![[0.0; 3]; places.len()], vec![[0.0, 1.0, 0.0]; places.len()], places, indices)
}

fn built(corners: Vec<[f32; 3]>, normals: Vec<[f32; 3]>, places: Vec<[f32; 2]>, indices: Vec<u32>) -> Mesh {
    Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::RENDER_WORLD)
        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, corners)
        .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, normals)
        .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, places)
        .with_inserted_indices(Indices::U32(indices))
}

fn signed(n: f32) -> u32 {
    u32::from((n.clamp(-1.0, 1.0) * 32767.0).round() as i16 as u16)
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Colours<const N: usize> {
    pub packed: [[u32; 2]; N],
    pub brightest: f32,
}

impl<const N: usize> Colours<N> {
    pub(crate) fn new(colours: [Color; N]) -> Self {
        let light = colours.map(LinearRgba::from);
        let brightest = light.iter().flat_map(|c| [c.red, c.green, c.blue]).fold(1.0, f32::max);
        Self { packed: light.map(|c| pack_colour(c, brightest)), brightest }
    }
}

/// One colour packed as a piece holds it, against `brightest`.
pub(crate) fn pack_colour(c: LinearRgba, brightest: f32) -> [u32; 2] {
    let part = |n: f32| (n.clamp(0.0, 1.0) * 65535.0).round() as u32;
    let b = brightest.max(1e-6);
    [part(c.red / b) | part(c.green / b) << 16, part(c.blue / b) | part(c.alpha) << 16]
}

/// A strip point's colour: sRGB red, green and blue and a straight alpha, a byte each.
pub(crate) fn pack_point(c: LinearRgba) -> u32 {
    let [r, g, b, _] = Color::from(LinearRgba { alpha: 1.0, ..c }).to_srgba().to_u8_array();
    let a = (c.alpha.clamp(0.0, 1.0) * 255.0).round() as u32;
    u32::from(r) | u32::from(g) << 8 | u32::from(b) << 16 | a << 24
}

pub(crate) fn pack_frame(columns: u32, rows: u32, frame: u32) -> u32 {
    let (columns, rows) = (columns.clamp(1, 16), rows.clamp(1, 16));
    let frame = frame % (columns * rows);
    (columns - 1) | (rows - 1) << 4 | (frame % columns) << 8 | (frame / columns) << 12
}

#[derive(Debug, Default)]
pub(crate) struct Batch {
    entity: Option<Entity>,
    size: Option<(Shape, usize)>,
    paint: Option<PaintKey>,
    shadowed: bool,
    hidden: bool,
}

impl Batch {
    pub(crate) fn clear(&mut self, commands: &mut Commands) {
        if let Some(entity) = self.entity.take() {
            commands.entity(entity).despawn();
        }
        *self = Self::default();
    }

    pub(crate) fn hide(&mut self, commands: &mut Commands) {
        if let Some(entity) = self.entity
            && !self.hidden
        {
            commands.entity(entity).insert(Visibility::Hidden);
            self.hidden = true;
        }
    }
}

#[derive(Component)]
pub(crate) struct Sprite;

type Drawn = (
    &'static mut Transform,
    &'static mut Aabb,
    &'static mut MeshTag,
    &'static mut Mesh3d,
    &'static mut MeshMaterial3d<SpriteMaterial>,
);

#[derive(SystemParam)]
pub(crate) struct Painter<'w, 's> {
    sprites: ResMut<'w, Sprites>,
    meshes: ResMut<'w, Assets<Mesh>>,
    materials: ResMut<'w, Assets<SpriteMaterial>>,
    drawn: Query<'w, 's, Drawn, With<Sprite>>,
    pub(crate) commands: Commands<'w, 's>,
}

pub(crate) struct Pieces<'a> {
    texels: &'a mut Vec<Texel>,
    low: Vec3A,
    high: Vec3A,
    count: usize,
}

impl Pieces<'_> {
    pub(crate) fn piece(&mut self, at: Vec3, size: f32, turn: Quat, colour: [u32; 2], frame: u32) {
        let reach = Vec3A::splat(size * 0.87);
        let centre = Vec3A::from(at);
        self.low = self.low.min(centre - reach);
        self.high = self.high.max(centre + reach);
        self.count += 1;
        let q = if turn.w < 0.0 { -turn } else { turn };
        self.texels.push([at.x.to_bits(), at.y.to_bits(), at.z.to_bits(), size.to_bits()]);
        self.texels.push([signed(q.x) | signed(q.y) << 16, signed(q.z) | frame << 16, colour[0], colour[1]]);
    }

    pub(crate) fn point(&mut self, left: Vec3, right: Vec3, along: f32, colour: u32) {
        for at in [left, right] {
            self.low = self.low.min(at.into());
            self.high = self.high.max(at.into());
        }
        self.count += 1;
        self.texels.push([left.x.to_bits(), left.y.to_bits(), left.z.to_bits(), along.to_bits()]);
        self.texels.push([right.x.to_bits(), right.y.to_bits(), right.z.to_bits(), colour]);
    }
}

impl Painter<'_, '_> {
    pub(crate) fn draw<const N: usize>(
        &mut self,
        batch: &mut Batch,
        shape: Shape,
        paint: &Paint,
        colours: &Colours<N>,
        write: impl FnOnce(&mut Pieces),
    ) {
        let sprites = &mut *self.sprites;
        let start = sprites.texels.len();
        sprites.texels.push([0; 4]);
        let mut pieces =
            Pieces { texels: &mut sprites.texels, low: Vec3A::INFINITY, high: Vec3A::NEG_INFINITY, count: 0 };
        write(&mut pieces);
        let (low, high, count) = (pieces.low, pieces.high, pieces.count);
        let full = sprites.texels.len() > WIDTH * MOST_ROWS as usize;
        let fewest = if shape == Shape::Strip { 2 } else { 1 };
        if count < fewest || full || !(low.is_finite() && high.is_finite()) {
            sprites.texels.truncate(start);
            batch.hide(&mut self.commands);
            return;
        }
        let kind = u32::from(shape == Shape::Strip) << 31;
        let colour = colours.packed[0];
        sprites.texels[start] = [count as u32 | kind, colours.brightest.to_bits(), colour[0], colour[1]];

        let wanted = copies(count);
        let size = match batch.size {
            Some((was, n)) if was == shape && n >= wanted && n <= wanted * 2 => n,
            _ => wanted,
        };
        let key = paint.key();
        let mesh = (batch.size != Some((shape, size))).then(|| {
            let meshes = &mut self.meshes;
            sprites.meshes.entry((shape, size)).or_insert_with(|| meshes.add(self::mesh(shape, size))).clone()
        });
        let material = (batch.paint != Some(key)).then(|| {
            let materials = &mut self.materials;
            let data = &sprites.data;
            sprites
                .materials
                .entry(key)
                .or_insert_with(|| {
                    materials.add(ExtendedMaterial {
                        base: paint.material(),
                        extension: Placed { data: data.clone() },
                    })
                })
                .clone()
        });
        let place = Transform::from_translation(((low + high) / 2.0).into());
        let bounds = Aabb { center: Vec3A::ZERO, half_extents: (high - low) / 2.0 };
        let tag = MeshTag::new(start as u32);
        if let Some(entity) = batch.entity
            && let Ok((mut t, mut b, mut g, mut m, mut p)) = self.drawn.get_mut(entity)
        {
            t.set_if_neq(place);
            if b.half_extents != bounds.half_extents {
                *b = bounds;
            }
            if g.value != tag.value {
                *g = tag;
            }
            if let Some(mesh) = mesh {
                m.0 = mesh;
            }
            if let Some(material) = material {
                p.0 = material;
            }
            if batch.hidden {
                self.commands.entity(entity).insert(Visibility::Inherited);
                batch.hidden = false;
            }
            if batch.shadowed != paint.shadowed {
                let mut entity = self.commands.entity(entity);
                if paint.shadowed {
                    entity.remove::<bevy::light::NotShadowReceiver>();
                } else {
                    entity.insert(bevy::light::NotShadowReceiver);
                }
            }
        } else {
            let (Some(mesh), Some(material)) = (mesh, material) else {
                batch.clear(&mut self.commands);
                return;
            };
            let mut entity = self.commands.spawn((
                Sprite,
                Mesh3d(mesh),
                MeshMaterial3d(material),
                place,
                bounds,
                NoAutoAabb,
                tag,
                bevy::light::NotShadowCaster,
            ));
            if !paint.shadowed {
                entity.insert(bevy::light::NotShadowReceiver);
            }
            batch.entity = Some(entity.id());
        }
        batch.size = Some((shape, size));
        batch.paint = Some(key);
        batch.shadowed = paint.shadowed;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_keep_their_brightness() {
        let c = Colours::new([Color::linear_rgba(4.0, 1.0, 0.0, 0.5), Color::BLACK]);
        assert_eq!(c.brightest, 4.0);
        assert_eq!(c.packed, [[0x4000_FFFF, 0x8000_0000], [0, 0xFFFF_0000]]);
        assert_eq!(Colours::new([Color::linear_rgb(0.5, 0.0, 0.0)]).brightest, 1.0);
    }

    #[test]
    fn frames_fit_in_sixteen_bits() {
        assert_eq!(pack_frame(1, 1, 0), 0);
        assert_eq!(pack_frame(4, 4, 6), 0x1233);
        assert!(pack_frame(16, 16, 255) <= 0xFFFF);
    }

    #[test]
    fn a_strip_has_two_corners_a_point() {
        let m = mesh(Shape::Strip, 8);
        assert_eq!((m.count_vertices(), m.indices().unwrap().len()), (16, 42));
        let m = mesh(Shape::Card, 16);
        assert_eq!((m.count_vertices(), m.indices().unwrap().len()), (64, 96));
    }
}
