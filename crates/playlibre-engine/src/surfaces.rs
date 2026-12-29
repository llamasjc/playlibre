//! Draws parts whose surface comes from a surface appearance or a material
//! variant ([`PartSurface`]): their colour, bump (normal), metalness and
//! roughness pictures on a physically based material, as the public API
//! docs describe.
//!
//! - A surface appearance (on a model part) uses the model's own picture
//!   positions. Its `AlphaMode` decides what the colour picture's alpha
//!   does: lays the picture over the part's colour (Overlay), makes the
//!   surface see-through (Transparency), limits the tint (TintMask), or
//!   nothing (Opaque). Its `Color` tints the picture.
//! - A material variant repeats its pictures every `StudsPerTile` studs and
//!   is tinted by the part's colour, like the material it stands in for.
//!
//! Pictures are read away from the frame; a part shows what has arrived
//! and is drawn again as the rest comes in.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use bevy::image::{ImageAddressMode, ImageFilterMode, ImageSampler, ImageSamplerDescriptor};
use bevy::mesh::VertexAttributeValues;
use bevy::prelude::*;
use bevy::tasks::{AsyncComputeTaskPool, Task, TaskPool};
use playlibre_instance::PartShape;
use playlibre_instance::surface::{SurfaceAlpha, SurfaceLook};

use crate::part_changes::PartChanges;
use crate::picture_stream::{Make, PictureStream, START_SIDE};
use crate::view::{
    LookKey, MaterialTextures, PartAppearance, PartGeometry, PartMeshFile, PartMeshTexture, PartMeshes,
    PartSurface, SharedMaterials, material_for,
};

/// On a part drawn by [`use_surfaces`]: the usual material and mesh
/// systems leave it alone.
#[derive(Component)]
pub(crate) struct SurfaceShown;

/// A picture being read, or read (None when it couldn't be).
enum Slot<T> {
    Loading(Task<Option<T>>),
    Done(Option<T>),
}

impl<T> Slot<T> {
    fn load(work: impl FnOnce() -> Option<T> + Send + 'static) -> Self
    where
        T: Send + 'static,
    {
        let pool = AsyncComputeTaskPool::get_or_init(TaskPool::default);
        Slot::Loading(pool.spawn(async move { work() }))
    }
}

/// A colour picture as read: for the view, and whether any of it is
/// see-through (Overlay and TintMask only differ from Opaque then).
struct ColorPicture {
    image: Image,
    full: u32,
    see_through: bool,
}

/// What a colour picture is baked with: the picture, how its alpha is
/// used, the tint and the part's colour (each rounded).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct BakeKey(String, SurfaceAlpha, [u8; 3], [u8; 3]);

/// The material for a part's look and surface.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct MaterialKey {
    look: LookKey,
    color: Option<AssetId<Image>>,
    normal: Option<AssetId<Image>>,
    metal_rough: Option<AssetId<Image>>,
    /// The tint, when it goes on the material rather than into a picture.
    tint: Option<[u8; 3]>,
    blend: bool,
    has_metal: bool,
    has_rough: bool,
    /// Texture repeats across the part, in hundredths (100 for none).
    repeat: u32,
    from_variant: bool,
}

/// Pictures, materials and meshes for parts with surfaces.
#[derive(Resource, Default)]
pub(crate) struct SurfacePictures {
    colors: HashMap<String, Slot<ColorPicture>>,
    color_handles: HashMap<String, Option<(Handle<Image>, bool)>>,
    baked: HashMap<BakeKey, Slot<(Image, u32)>>,
    baked_handles: HashMap<BakeKey, Option<Handle<Image>>>,
    normals: HashMap<String, Slot<(Image, u32)>>,
    normal_handles: HashMap<String, Option<Handle<Image>>>,
    metal_rough: HashMap<(String, String), Slot<(Image, u32)>>,
    metal_rough_handles: HashMap<(String, String), Option<Handle<Image>>>,
    materials: HashMap<MaterialKey, Handle<StandardMaterial>>,
    /// Unit shape meshes with picture positions in tiles, by shape, size
    /// (in eighths of a stud) and studs per tile (in hundredths).
    tiled: HashMap<(PartShape, [i32; 3], i32), Handle<Mesh>>,
    /// Parts drawn without some of their pictures, until they arrive.
    waiting: HashSet<Entity>,
    seen: crate::pictures::Seen,
    tangent_arrivals: u64,
}

impl SurfacePictures {
    pub(crate) fn forget_unused(&mut self) {
        self.materials.retain(|_, h| crate::view::in_use(h));
        self.tiled.retain(|_, h| crate::view::in_use(h));
        self.baked_handles.retain(|_, h| h.as_ref().is_none_or(crate::view::in_use));
    }
}

/// The sampler surface pictures use: repeating, smooth, with mipmaps.
fn repeating() -> ImageSampler {
    ImageSampler::Descriptor(ImageSamplerDescriptor {
        address_mode_u: ImageAddressMode::Repeat,
        address_mode_v: ImageAddressMode::Repeat,
        mag_filter: ImageFilterMode::Linear,
        min_filter: ImageFilterMode::Linear,
        mipmap_filter: ImageFilterMode::Linear,
        anisotropy_clamp: crate::pictures::ANISOTROPY,
        ..default()
    })
}

/// A picture's pixels (RGBA) and size.
fn pixels(name: &str) -> Option<(Vec<u8>, u32, u32)> {
    let bytes = crate::pictures::bytes_for(name)?;
    let ([w, h], data) = crate::pictures::decode_png(&bytes)?;
    Some((data, w as u32, h as u32))
}

fn sized(data: Vec<u8>, w: u32, h: u32, data_picture: bool, side: u32) -> Option<(Image, u32)> {
    crate::pictures::view_from_pixels_at(data, w, h, repeating(), data_picture, side)
}

fn read_color(name: String) -> Option<ColorPicture> {
    color_at(&name, START_SIDE)
}

fn color_at(name: &str, side: u32) -> Option<ColorPicture> {
    let (data, w, h) = pixels(name)?;
    let see_through = data.as_chunks::<4>().0.iter().any(|p| p[3] < 250);
    let (image, full) = sized(data, w, h, false, side)?;
    Some(ColorPicture { image, full, see_through })
}

fn byte(x: f32) -> u8 {
    (x.clamp(0.0, 1.0) * 255.0).round() as u8
}

fn rgb8(c: playlibre_instance::Color3) -> [u8; 3] {
    [byte(c.r), byte(c.g), byte(c.b)]
}

/// The colour picture with its alpha used up: laid over the part's colour
/// (Overlay) or limiting the tint (TintMask). Solid all over.
fn bake(key: BakeKey) -> Option<(Image, u32)> {
    bake_at(&key, START_SIDE)
}

fn bake_at(BakeKey(name, alpha, tint, under): &BakeKey, side: u32) -> Option<(Image, u32)> {
    let (mut data, w, h) = pixels(name)?;
    bake_pixels(&mut data, *alpha, *tint, *under);
    sized(data, w, h, false, side)
}

fn bake_pixels(data: &mut [u8], alpha: SurfaceAlpha, tint: [u8; 3], under: [u8; 3]) {
    let f = |b: u8| f32::from(b) / 255.0;
    for p in data.as_chunks_mut::<4>().0 {
        let a = f(p[3]);
        for c in 0..3 {
            let picture = f(p[c]);
            let tinted = picture * f(tint[c]);
            p[c] = byte(match alpha {
                // Where the picture is see-through, the part's colour.
                SurfaceAlpha::Overlay => f(under[c]) + (tinted - f(under[c])) * a,
                // The tint only as much as the picture is solid.
                _ => picture + (tinted - picture) * a,
            });
        }
        p[3] = 255;
    }
}

fn read_normal(name: String) -> Option<(Image, u32)> {
    normal_at(&name, START_SIDE)
}

fn normal_at(name: &str, side: u32) -> Option<(Image, u32)> {
    let (data, w, h) = pixels(name)?;
    sized(data, w, h, true, side)
}

/// Metalness and roughness in one picture, as the material reads them:
/// roughness in green, metalness in blue. A missing one is full (the
/// material's own amount then stands).
fn read_metal_rough(key: (String, String)) -> Option<(Image, u32)> {
    metal_rough_at(&key, START_SIDE)
}

fn metal_rough_at((metal, rough): &(String, String), side: u32) -> Option<(Image, u32)> {
    let metal = (!metal.is_empty()).then(|| pixels(metal)).flatten();
    let rough = (!rough.is_empty()).then(|| pixels(rough)).flatten();
    let (w, h) = match (&metal, &rough) {
        (Some((_, w, h)), _) | (None, Some((_, w, h))) => (*w, *h),
        (None, None) => return None,
    };
    // The other picture may be another size: read it where it lines up.
    let at = |p: &Option<(Vec<u8>, u32, u32)>, x: u32, y: u32| -> u8 {
        match p {
            Some((data, pw, ph)) => {
                let (sx, sy) = ((x * pw / w).min(pw - 1), (y * ph / h).min(ph - 1));
                data[((sy * pw + sx) * 4) as usize]
            }
            None => 255,
        }
    };
    let mut data = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            data.extend([255, at(&rough, x, y), at(&metal, x, y), 255]);
        }
    }
    sized(data, w, h, true, side)
}

fn streamed(
    images: &mut Assets<Image>,
    stream: &mut PictureStream,
    (image, full): (Image, u32),
    make: Make,
) -> Handle<Image> {
    let handle = images.add(image);
    if let Some(image) = images.get(&handle) {
        stream.add_made(handle.id(), make, image, full);
    }
    handle
}

/// Takes in whatever finished reading; true if anything did.
fn collect<K: Clone + Eq + std::hash::Hash, T, H: Clone>(
    slots: &mut HashMap<K, Slot<T>>,
    handles: &mut HashMap<K, Option<H>>,
    mut keep: impl FnMut(&K, T) -> H,
) -> bool {
    let mut arrived = false;
    for (key, slot) in slots.iter_mut() {
        if let Slot::Loading(task) = slot
            && task.is_finished()
        {
            let done = bevy::tasks::block_on(bevy::tasks::poll_once(task)).flatten();
            let handle = done.map(|t| keep(key, t));
            handles.insert(key.clone(), handle);
            *slot = Slot::Done(None);
            arrived = true;
        }
    }
    arrived
}

/// The handle for `key` if it has been read; starts reading it if not.
/// `Err` while it is still on its way.
fn want<K, T, H>(
    slots: &mut HashMap<K, Slot<T>>,
    handles: &HashMap<K, Option<H>>,
    key: &K,
    work: impl FnOnce(K) -> Option<T> + Send + 'static,
) -> Result<Option<H>, ()>
where
    K: Clone + Eq + std::hash::Hash + Send + 'static,
    T: Send + 'static,
    H: Clone,
{
    if let Some(done) = handles.get(key) {
        return Ok(done.clone());
    }
    if !slots.contains_key(key) {
        let k = key.clone();
        slots.insert(key.clone(), Slot::load(move || work(k)));
    }
    Err(())
}

/// A unit mesh of `shape` whose picture positions count tiles of `studs`
/// on a part of `size`, each face mapped flat along its main direction
/// (so pictures keep their shape on long and tall parts alike), with the
/// tangents bump pictures need.
fn tiled_mesh(unit: &Mesh, size: Vec3, studs: f32) -> Option<Mesh> {
    let positions = match unit.attribute(Mesh::ATTRIBUTE_POSITION)? {
        VertexAttributeValues::Float32x3(p) => p.clone(),
        _ => return None,
    };
    let normals = match unit.attribute(Mesh::ATTRIBUTE_NORMAL)? {
        VertexAttributeValues::Float32x3(n) => n.clone(),
        _ => return None,
    };
    let uvs: Vec<[f32; 2]> = positions
        .iter()
        .zip(&normals)
        .map(|(p, n)| {
            let p = Vec3::from(*p) * size / studs;
            let n = Vec3::from(*n).abs();
            if n.x >= n.y && n.x >= n.z {
                [p.z, -p.y]
            } else if n.y >= n.z {
                [p.x, p.z]
            } else {
                [p.x, -p.y]
            }
        })
        .collect();
    let mut mesh = unit.clone();
    mesh.asset_usage = bevy::asset::RenderAssetUsages::RENDER_WORLD;
    mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, uvs);
    mesh.generate_tangents().ok()?;
    Some(mesh)
}

/// A part with a surface, or one that just lost it.
type SurfacedPart = (
    Entity,
    &'static PartSurface,
    &'static PartAppearance,
    &'static Transform,
    &'static PartGeometry,
    &'static PartMeshFile,
    &'static mut PartMeshTexture,
    &'static mut Mesh3d,
    &'static mut MeshMaterial3d<StandardMaterial>,
    Has<SurfaceShown>,
);

/// Gives parts with a surface their pictures and the mesh to show them on,
/// and gives parts that lost one their usual look back.
#[allow(clippy::too_many_arguments)]
pub(crate) fn use_surfaces(
    mut commands: Commands,
    mut cache: ResMut<SurfacePictures>,
    textures: Res<MaterialTextures>,
    part_meshes: Res<PartMeshes>,
    mut files: ResMut<crate::mesh_files::MeshFiles>,
    mut shared: ResMut<SharedMaterials>,
    mut images: ResMut<Assets<Image>>,
    mut stream: ResMut<PictureStream>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut changes: ResMut<PartChanges>,
    mut parts: Query<SurfacedPart, crate::clusters::Seen>,
) {
    let _timed = crate::view::TimedSync::dressing();
    let cache = &mut *cache;
    // Other folders: the same names may be other pictures now, so start
    // over. Files from the Hub: the pictures that couldn't be read are
    // looked for again; the ones showing stay (dropping them made the
    // world blink while the copies went to the graphics card).
    let forget = cache.seen.check();
    let arrived_files = forget != crate::pictures::Forget::Nothing;
    match forget {
        crate::pictures::Forget::All => {
            let keep = (std::mem::take(&mut cache.tiled), cache.seen);
            *cache = SurfacePictures { tiled: keep.0, seen: keep.1, ..default() };
        }
        crate::pictures::Forget::Missing => {
            cache.color_handles.retain(|_, h| h.is_some());
            cache.baked_handles.retain(|_, h| h.is_some());
            cache.normal_handles.retain(|_, h| h.is_some());
            cache.metal_rough_handles.retain(|_, h| h.is_some());
        }
        crate::pictures::Forget::Nothing => {}
    }
    // Models with tangents that came in since: parts waiting look again.
    let tangents = files.tangent_arrivals();
    let mut arrived = arrived_files || tangents != cache.tangent_arrivals;
    cache.tangent_arrivals = tangents;
    if arrived_files {
        for (entity, surface, ..) in &parts {
            if surface.0.is_some() {
                cache.waiting.insert(entity);
            }
        }
    }
    let (images, stream) = (&mut *images, &mut *stream);
    arrived |= collect(&mut cache.colors, &mut cache.color_handles, |name, c| {
        let name = name.clone();
        let make: Make = Arc::new(move |side| color_at(&name, side).map(|c| (c.image, c.full)));
        (streamed(images, stream, (c.image, c.full), make), c.see_through)
    });
    arrived |= collect(&mut cache.baked, &mut cache.baked_handles, |key, i| {
        let key = key.clone();
        streamed(images, stream, i, Arc::new(move |side| bake_at(&key, side)))
    });
    arrived |= collect(&mut cache.normals, &mut cache.normal_handles, |name, i| {
        let name = name.clone();
        streamed(images, stream, i, Arc::new(move |side| normal_at(&name, side)))
    });
    arrived |= collect(&mut cache.metal_rough, &mut cache.metal_rough_handles, |key, i| {
        let key = key.clone();
        streamed(images, stream, i, Arc::new(move |side| metal_rough_at(&key, side)))
    });
    cache.colors.retain(|_, s| matches!(s, Slot::Loading(_)));
    cache.baked.retain(|_, s| matches!(s, Slot::Loading(_)));
    cache.normals.retain(|_, s| matches!(s, Slot::Loading(_)));
    cache.metal_rough.retain(|_, s| matches!(s, Slot::Loading(_)));

    use crate::part_changes::{FILE, LOOK, MATERIAL, MESH, PICTURE, PLACE, SHAPE, SURFACE};
    let mut due: Vec<Entity> = changes.of(SURFACE | LOOK | PLACE | MESH | FILE | SHAPE).collect();
    if arrived {
        due.extend(cache.waiting.drain());
    }
    for entity in due {
        let Ok((
            entity,
            surface,
            appearance,
            transform,
            geometry,
            file,
            mut texture,
            mut mesh,
            mut material,
            shown,
        )) = parts.get_mut(entity)
        else {
            continue;
        };
        let Some(look) = surface.0.clone() else {
            if shown {
                // Back to its usual look.
                commands.entity(entity).remove::<SurfaceShown>();
                let usual = if file.0.is_empty() {
                    Some(part_meshes.get(geometry.0))
                } else {
                    match files.find(&file.0) {
                        crate::mesh_files::Found::Ready(found) => {
                            Some(found.unwrap_or_else(|| part_meshes.get(geometry.0)))
                        }
                        // (The usual model systems put it on once it's read.)
                        crate::mesh_files::Found::Loading => None,
                        crate::mesh_files::Found::Again => Some(part_meshes.get(geometry.0)),
                    }
                };
                if let Some(usual) = usual
                    && mesh.0 != usual
                {
                    mesh.0 = usual;
                }
                material.0 = shared.get(appearance, &textures, &mut materials);
                // Its own picture, if it has one, goes back on.
                texture.set_changed();
                changes.also(entity, PICTURE | MATERIAL);
            }
            continue;
        };
        if !shown {
            commands.entity(entity).insert(SurfaceShown);
        }
        // The mesh: a plain shape tiled for a variant; a model with
        // tangents for a bump picture.
        let wanted = if file.0.is_empty() {
            look.studs_per_tile.and_then(|studs| {
                let size = transform.scale;
                let key =
                    (geometry.0, (size * 8.0).round().as_ivec3().to_array(), (studs * 100.0).round() as i32);
                if let Some(made) = cache.tiled.get(&key) {
                    return Some(made.clone());
                }
                let made = tiled_mesh(meshes.get(&part_meshes.get(geometry.0))?, size, studs)?;
                let made = meshes.add(made);
                cache.tiled.insert(key, made.clone());
                Some(made)
            })
        } else if !look.normal_map.is_empty() {
            match files.find_with_tangents(&file.0) {
                crate::mesh_files::Found::Ready(found) => found,
                crate::mesh_files::Found::Loading | crate::mesh_files::Found::Again => {
                    cache.waiting.insert(entity);
                    None
                }
            }
        } else {
            None
        };
        if let Some(wanted) = wanted
            && mesh.0 != wanted
        {
            mesh.0 = wanted;
        }

        let (made, complete) =
            material_of(cache, &look, appearance, file, transform, &textures, &mut materials);
        if material.0 != made {
            material.0 = made;
            changes.also(entity, MATERIAL);
        }
        if !complete {
            cache.waiting.insert(entity);
        }
    }
    // A big world can make many tiled meshes as parts are resized: start
    // over now and then rather than keep every size ever drawn.
    if cache.tiled.len() > 4096 {
        cache.tiled.clear();
    }
}

/// The material for a part's surface, and whether every picture it needs
/// has arrived.
fn material_of(
    cache: &mut SurfacePictures,
    look: &Arc<SurfaceLook>,
    appearance: &PartAppearance,
    file: &PartMeshFile,
    transform: &Transform,
    textures: &MaterialTextures,
    materials: &mut Assets<StandardMaterial>,
) -> (Handle<StandardMaterial>, bool) {
    let mut complete = true;
    fn ready(complete: &mut bool, r: Result<Option<Handle<Image>>, ()>) -> Option<Handle<Image>> {
        r.unwrap_or_else(|()| {
            *complete = false;
            None
        })
    }

    // The colour picture, and what its alpha does.
    let mut tint = Some(rgb8(look.tint));
    let mut blend = false;
    let mut color = None;
    if !look.color_map.is_empty() {
        match want(&mut cache.colors, &cache.color_handles, &look.color_map, read_color) {
            Err(()) => complete = false,
            Ok(None) => {}
            Ok(Some((plain, see_through))) => {
                color = Some(plain);
                match look.alpha {
                    SurfaceAlpha::Overlay | SurfaceAlpha::TintMask if see_through && !look.from_variant => {
                        let under = appearance.color.to_srgba();
                        let under = [byte(under.red), byte(under.green), byte(under.blue)];
                        let under = if look.alpha == SurfaceAlpha::Overlay { under } else { [0; 3] };
                        let key = BakeKey(look.color_map.clone(), look.alpha, rgb8(look.tint), under);
                        color =
                            ready(&mut complete, want(&mut cache.baked, &cache.baked_handles, &key, bake));
                        tint = None;
                    }
                    SurfaceAlpha::Transparency => blend = see_through,
                    _ => {}
                }
            }
        }
    }
    let normal = if look.normal_map.is_empty() {
        None
    } else {
        ready(&mut complete, want(&mut cache.normals, &cache.normal_handles, &look.normal_map, read_normal))
    };
    let mr_key = (look.metalness_map.clone(), look.roughness_map.clone());
    let metal_rough = if mr_key.0.is_empty() && mr_key.1.is_empty() {
        None
    } else {
        ready(
            &mut complete,
            want(&mut cache.metal_rough, &cache.metal_rough_handles, &mr_key, read_metal_rough),
        )
    };
    // A variant on a model repeats by the part's size; on a plain shape
    // its mesh already counts tiles.
    let repeat = match look.studs_per_tile {
        Some(studs) if !file.0.is_empty() => transform.scale.max_element() / studs,
        _ => 1.0,
    };
    let key = MaterialKey {
        look: LookKey::of(appearance),
        color: color.as_ref().map(Handle::id),
        normal: normal.as_ref().map(Handle::id),
        metal_rough: metal_rough.as_ref().map(Handle::id),
        tint: tint.filter(|_| !look.from_variant),
        blend,
        has_metal: !look.metalness_map.is_empty(),
        has_rough: !look.roughness_map.is_empty(),
        repeat: (repeat * 100.0).round().clamp(1.0, 1.0e7) as u32,
        from_variant: look.from_variant,
    };
    let handle = cache
        .materials
        .entry(key.clone())
        .or_insert_with(|| {
            let mut m = material_for(appearance, textures);
            let alpha = m.base_color.alpha();
            // The pictures stand in for the material's own.
            m.base_color_texture = None;
            m.uv_transform = bevy::math::Affine2::from_scale(Vec2::splat(repeat));
            if !look.from_variant && key.color.is_some() {
                // A surface appearance's picture replaces the part's colour.
                let [r, g, b] = key.tint.unwrap_or([255; 3]);
                m.base_color = Color::srgba_u8(r, g, b, 255).with_alpha(alpha);
            }
            m.base_color_texture = color.clone();
            if blend || alpha < 1.0 {
                m.alpha_mode = AlphaMode::Blend;
            }
            if let Some(normal) = normal.clone() {
                m.normal_map_texture = Some(normal);
            }
            if let Some(mr) = metal_rough.clone() {
                m.metallic_roughness_texture = Some(mr);
                if key.has_metal {
                    m.metallic = 1.0;
                }
                if key.has_rough {
                    m.perceptual_roughness = 1.0;
                }
            }
            materials.add(m)
        })
        .clone();
    (handle, complete)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn surface_pictures_start_small() {
        let (image, full) = sized(vec![128; 512 * 512 * 4], 512, 512, true, 128).unwrap();
        assert_eq!((image.width(), full), (128, 512));
        assert_eq!(image.texture_descriptor.mip_level_count, 8);
    }

    #[test]
    fn tiled_blocks_count_tiles_along_each_side() {
        let unit: Mesh = Cuboid::new(1.0, 1.0, 1.0).into();
        let mesh = tiled_mesh(&unit, Vec3::new(40.0, 20.0, 1.0), 10.0).unwrap();
        let Some(VertexAttributeValues::Float32x2(uvs)) = mesh.attribute(Mesh::ATTRIBUTE_UV_0) else {
            panic!("no picture positions");
        };
        let Some(VertexAttributeValues::Float32x3(normals)) = mesh.attribute(Mesh::ATTRIBUTE_NORMAL) else {
            panic!("no normals");
        };
        // The front face spans 4 tiles across and 2 up, not 1 by 1.
        let front: Vec<[f32; 2]> =
            uvs.iter().zip(normals).filter(|(_, n)| n[2] > 0.9).map(|(uv, _)| *uv).collect();
        let span = |i: usize| {
            let (lo, hi) =
                front.iter().fold((f32::MAX, f32::MIN), |(lo, hi), uv| (lo.min(uv[i]), hi.max(uv[i])));
            hi - lo
        };
        assert!((span(0) - 4.0).abs() < 1e-4 && (span(1) - 2.0).abs() < 1e-4, "{front:?}");
        assert!(mesh.attribute(Mesh::ATTRIBUTE_TANGENT).is_some());
    }

    #[test]
    fn overlay_shows_the_part_colour_where_the_picture_is_clear() {
        // A clear red pixel, then a solid blue one, over a green part.
        let mut data = vec![255, 0, 0, 0, 0, 0, 255, 255];
        bake_pixels(&mut data, SurfaceAlpha::Overlay, [255; 3], [0, 255, 0]);
        assert_eq!(data, [0, 255, 0, 255, 0, 0, 255, 255]);
    }

    #[test]
    fn tint_mask_tints_only_where_the_picture_is_solid() {
        // White pixels, clear then solid, with a red tint.
        let mut data = vec![255, 255, 255, 0, 255, 255, 255, 255];
        bake_pixels(&mut data, SurfaceAlpha::TintMask, [255, 0, 0], [0; 3]);
        assert_eq!(data, [255, 255, 255, 255, 255, 0, 0, 255]);
    }
}
