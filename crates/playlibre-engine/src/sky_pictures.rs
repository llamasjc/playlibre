//! A game's own sky: the six skybox pictures of a Sky (`SkyboxFt` and the
//! rest, turned by `SkyboxOrientation`), its pictures of the sun and moon
//! (`SunTextureId`, `MoonTextureId`), and the cloud layer of a `Clouds` in
//! the workspace's Terrain (`Cover`, `Density`, `Color`).
//!
//! These have no property of their own in PlayLibre: a place file or a
//! script keeps them on the object by name, so they are read from there.
//! Files saved by newer editors name the pictures `SkyboxFrontContent`,
//! `SunTextureContent` and so on; both names are read. A name left at the
//! reference platform's built-in sky keeps PlayLibre's own sky.

use std::collections::HashMap;
use std::sync::OnceLock;

use bevy::camera::visibility::NoFrustumCulling;
use bevy::image::{ImageAddressMode, ImageSampler, ImageSamplerDescriptor};
use bevy::prelude::*;
use playlibre_instance::{ClassKind, Color3, InstanceId, InstanceTree, Property, PropertyValue};

use crate::view::{CameraRig, EngineState};
use crate::view_effects::{SKY_DISTANCE, sky_look};

/// How far the skybox's sides are: behind the sun, moon and stars, which
/// are drawn over it.
const SKYBOX_DISTANCE: f32 = SKY_DISTANCE * 1.1;

/// A side of the skybox: the names it is kept under (older and newer
/// files), which way it is, and which way its picture's top points.
pub struct Face {
    pub name: &'static str,
    pub newer: &'static str,
    pub toward: Vec3,
    pub up: Vec3,
}

/// The six sides, laid out as the reference platform folds them: the
/// front picture is straight ahead (-Z), "left" is at +X, and the top
/// and bottom pictures have their tops towards +X and -X.
pub const FACES: [Face; 6] = [
    Face { name: "SkyboxFt", newer: "SkyboxFrontContent", toward: Vec3::NEG_Z, up: Vec3::Y },
    Face { name: "SkyboxLf", newer: "SkyboxLeftContent", toward: Vec3::X, up: Vec3::Y },
    Face { name: "SkyboxBk", newer: "SkyboxBackContent", toward: Vec3::Z, up: Vec3::Y },
    Face { name: "SkyboxRt", newer: "SkyboxRightContent", toward: Vec3::NEG_X, up: Vec3::Y },
    Face { name: "SkyboxUp", newer: "SkyboxUpContent", toward: Vec3::Y, up: Vec3::X },
    Face { name: "SkyboxDn", newer: "SkyboxDownContent", toward: Vec3::NEG_Y, up: Vec3::NEG_X },
];

/// The picture named by `name`, unless it is empty or one of the reference
/// platform's built-in sky pictures (PlayLibre draws its own sky for those).
fn own_picture(name: &str) -> Option<String> {
    let name = name.trim();
    let lower = name.to_ascii_lowercase();
    let built_in = lower.starts_with("rbxasset://sky/") || lower.starts_with("rbxasset://textures/sky/");
    (!name.is_empty() && !built_in).then(|| name.to_owned())
}

fn kept_text(tree: &InstanceTree, id: InstanceId, names: [&str; 2]) -> Option<String> {
    names.into_iter().find_map(|name| match tree.get_extra(id, name) {
        Ok(Some(PropertyValue::String(s))) => own_picture(&s),
        _ => None,
    })
}

fn kept_number(tree: &InstanceTree, id: InstanceId, name: &str, default: f32) -> f32 {
    match tree.get_extra(id, name) {
        Ok(Some(PropertyValue::Number(n))) if n.is_finite() => n as f32,
        _ => default,
    }
}

/// The first Sky in Lighting.
fn sky(tree: &InstanceTree) -> Option<InstanceId> {
    let lighting = tree.service(ClassKind::Lighting)?;
    tree.find_first_child_of_class(lighting, ClassKind::Sky).ok().flatten()
}

/// The pictures of the skybox's sides, in the order of [`FACES`], or
/// None when the game has no picture of its own on any side.
pub fn skybox(tree: &InstanceTree) -> Option<[Option<String>; 6]> {
    let sky = sky(tree)?;
    let faces = FACES.map(|f| kept_text(tree, sky, [f.newer, f.name]));
    faces.iter().any(Option::is_some).then_some(faces)
}

/// How the skybox is turned: `SkyboxOrientation`, in degrees, applied
/// about Y first, then X, then Z.
pub fn skybox_turn(tree: &InstanceTree) -> Quat {
    let Some(sky) = sky(tree) else { return Quat::IDENTITY };
    match tree.get_extra(sky, "SkyboxOrientation") {
        Ok(Some(PropertyValue::Vec3(v))) if v.x.is_finite() && v.y.is_finite() && v.z.is_finite() => {
            Quat::from_euler(EulerRot::ZXY, v.z.to_radians(), v.x.to_radians(), v.y.to_radians())
        }
        _ => Quat::IDENTITY,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Body {
    Sun,
    Moon,
}

/// The game's own picture of the sun or moon on `sky`, if it has one.
pub fn body_picture(tree: &InstanceTree, sky: InstanceId, body: Body) -> Option<String> {
    match body {
        Body::Sun => kept_text(tree, sky, ["SunTextureContent", "SunTextureId"]),
        Body::Moon => kept_text(tree, sky, ["MoonTextureContent", "MoonTextureId"]),
    }
}

/// What the cloud layer looks like.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CloudLook {
    /// How much of the sky is covered, 0 to 1.
    pub cover: f32,
    /// How thick (how little shows through) the clouds are, 0 to 1.
    pub density: f32,
    pub colour: Color3,
}

/// The clouds the tree asks for: the first enabled `Clouds` in the
/// workspace's Terrain, with any cover.
pub fn cloud_look(tree: &InstanceTree) -> Option<CloudLook> {
    let terrain = tree.terrain()?;
    let clouds = tree.children(terrain).ok()?.iter().copied().find(|c| {
        tree.get_str(*c, Property::OtherClass) == Some("Clouds")
            && !matches!(tree.get_extra(*c, "Enabled"), Ok(Some(PropertyValue::Bool(false))))
    })?;
    let cover = kept_number(tree, clouds, "Cover", 0.5).clamp(0.0, 1.0);
    let density = kept_number(tree, clouds, "Density", 0.7).clamp(0.0, 1.0);
    let colour = match tree.get_extra(clouds, "Color") {
        Ok(Some(PropertyValue::Color3(c))) => c,
        _ => Color3::WHITE,
    };
    (cover > 0.001).then_some(CloudLook { cover, density, colour })
}

/// Pictures read for the sky, by name. A picture that isn't there yet
/// (still coming from the Hub) is looked for again when files arrive.
#[derive(Resource, Default)]
pub(crate) struct SkyPictures {
    seen: crate::pictures::Seen,
    loaded: HashMap<String, Option<Handle<Image>>>,
    /// Changes whenever pictures were let go of, so what is drawn looks again.
    version: u64,
}

impl SkyPictures {
    fn refresh(&mut self) {
        match self.seen.check() {
            crate::pictures::Forget::Nothing => return,
            crate::pictures::Forget::Missing => self.loaded.retain(|_, p| p.is_some()),
            crate::pictures::Forget::All => self.loaded.clear(),
        }
        self.version += 1;
    }

    fn get(&mut self, name: &str, images: &mut Assets<Image>) -> Option<Handle<Image>> {
        self.loaded
            .entry(name.to_owned())
            .or_insert_with(|| {
                let bytes = crate::pictures::bytes_for(name)?;
                // Clamped at the edges, so the sides of a skybox meet
                // without a seam.
                let image = crate::pictures::decode_for_view(&bytes, ImageSampler::linear())?;
                Some(images.add(image))
            })
            .clone()
    }
}

fn sky_material(picture: Handle<Image>, alpha_mode: AlphaMode) -> StandardMaterial {
    StandardMaterial {
        base_color: Color::WHITE,
        base_color_texture: Some(picture),
        alpha_mode,
        unlit: true,
        fog_enabled: false,
        cull_mode: None,
        ..default()
    }
}

/// One side of the skybox: a 2 by 2 square `toward` away, its picture
/// upright when seen from the middle.
pub fn face_mesh(face: &Face) -> Mesh {
    use bevy::asset::RenderAssetUsages;
    use bevy::mesh::{Indices, PrimitiveTopology};
    let right = face.toward.cross(face.up);
    let corners = [(-1.0, 1.0), (1.0, 1.0), (1.0, -1.0), (-1.0, -1.0)];
    let positions: Vec<[f32; 3]> =
        corners.iter().map(|(a, b)| (face.toward + right * *a + face.up * *b).to_array()).collect();
    let uvs: Vec<[f32; 2]> = corners.iter().map(|(a, b)| [(a + 1.0) / 2.0, (1.0 - b) / 2.0]).collect();
    Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::default())
        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, positions)
        .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, uvs)
        .with_inserted_indices(Indices::U32(vec![0, 1, 2, 0, 2, 3]))
}

#[derive(Component)]
pub(crate) struct SkyFace;

#[derive(Default)]
pub(crate) struct ShownSkybox {
    faces: Option<[Option<String>; 6]>,
    version: u64,
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub(crate) fn sync_skybox(
    engine: NonSend<EngineState>,
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut images: ResMut<Assets<Image>>,
    mut pictures: ResMut<SkyPictures>,
    rigs: Query<&Transform, (With<CameraRig>, Without<SkyFace>)>,
    mut faces: Query<(Entity, &mut Transform), With<SkyFace>>,
    mut shown: Local<ShownSkybox>,
) {
    let (wanted, turn) = {
        let tree = engine.tree.borrow();
        (skybox(&tree), skybox_turn(&tree))
    };
    pictures.refresh();
    if wanted != shown.faces || pictures.version != shown.version {
        for (entity, _) in &faces {
            commands.entity(entity).despawn();
        }
        for (face, name) in FACES.iter().zip(wanted.iter().flatten()) {
            let Some(name) = name else { continue };
            let Some(picture) = pictures.get(name, &mut images) else { continue };
            commands.spawn((
                SkyFace,
                Mesh3d(meshes.add(face_mesh(face))),
                MeshMaterial3d(materials.add(sky_material(picture, AlphaMode::Opaque))),
                Transform::from_scale(Vec3::splat(SKYBOX_DISTANCE)),
                bevy::light::NotShadowCaster,
                bevy::light::NotShadowReceiver,
                NoFrustumCulling,
            ));
        }
        shown.faces = wanted;
        shown.version = pictures.version;
        return;
    }
    let eye = rigs.iter().next().map_or(Vec3::ZERO, |t| t.translation);
    for (_, mut transform) in &mut faces {
        transform.set_if_neq(
            Transform::from_translation(eye).with_rotation(turn).with_scale(Vec3::splat(SKYBOX_DISTANCE)),
        );
    }
}

#[derive(Component)]
pub(crate) struct BodyPicture(Body);

#[derive(Default)]
pub(crate) struct ShownBodies {
    names: [Option<String>; 2],
    version: u64,
}

/// A game's own pictures of the sun and moon, along the same path as the
/// built-in ones. They are added onto the sky, as the reference platform
/// draws them, so a black background doesn't show.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub(crate) fn sync_body_pictures(
    engine: NonSend<EngineState>,
    mut commands: Commands,
    part_meshes: Option<Res<crate::view::PartMeshes>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut images: ResMut<Assets<Image>>,
    mut pictures: ResMut<SkyPictures>,
    rigs: Query<&Transform, (With<CameraRig>, Without<BodyPicture>)>,
    mut drawn: Query<(Entity, &BodyPicture, &mut Transform, &mut Visibility)>,
    mut shown: Local<ShownBodies>,
) {
    let Some(part_meshes) = part_meshes else { return };
    let Some(look) = sky_look(&engine.tree.borrow()) else { return };
    let wanted = [look.sun_picture.clone(), look.moon_picture.clone()];
    pictures.refresh();
    if wanted != shown.names || pictures.version != shown.version {
        for (entity, ..) in &drawn {
            commands.entity(entity).despawn();
        }
        for (body, name) in [Body::Sun, Body::Moon].into_iter().zip(&wanted) {
            let Some(name) = name else { continue };
            let Some(picture) = pictures.get(name, &mut images) else { continue };
            commands.spawn((
                BodyPicture(body),
                Mesh3d(part_meshes.quad.clone()),
                MeshMaterial3d(materials.add(sky_material(picture, AlphaMode::Add))),
                Transform::default(),
                Visibility::Hidden,
                bevy::light::NotShadowCaster,
                NoFrustumCulling,
            ));
        }
        shown.names = wanted;
        shown.version = pictures.version;
        return;
    }
    let eye = rigs.iter().next().map_or(Vec3::ZERO, |t| t.translation);
    for (_, body, mut transform, mut visibility) in &mut drawn {
        let at = match body.0 {
            Body::Sun => look.sun,
            Body::Moon => look.moon,
        };
        let Some((dir, degrees)) = at else {
            visibility.set_if_neq(Visibility::Hidden);
            continue;
        };
        // The picture spans the body's angular size, glow and all.
        let width = 2.0 * SKY_DISTANCE * (degrees.to_radians() / 2.0).tan();
        let up = if dir.y.abs() > 0.99 { Vec3::Z } else { Vec3::Y };
        transform.set_if_neq(
            Transform::from_translation(eye + dir * SKY_DISTANCE)
                .looking_to(-dir, up)
                .with_scale(Vec3::splat(width)),
        );
        visibility.set_if_neq(Visibility::Inherited);
    }
}

/// The side of the square cloud picture, in pixels.
const CLOUD_SIDE: u32 = 256;
/// How many studs one copy of the cloud picture covers.
const CLOUD_TILE: f32 = 2400.0;
/// How high above the camera the cloud layer is, and how far it reaches.
const CLOUD_HEIGHT: f32 = 900.0;
const CLOUD_REACH: f32 = 24_000.0;
/// How fast the clouds drift, in studs a second.
const CLOUD_DRIFT: Vec2 = Vec2::new(6.0, 2.5);

fn hash(x: u32, y: u32, salt: u32) -> f32 {
    let mut h = x.wrapping_mul(0x9E37_79B9) ^ y.wrapping_mul(0x85EB_CA6B) ^ salt.wrapping_mul(0xC2B2_AE35);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2C1B_3C6D);
    h ^= h >> 12;
    h = h.wrapping_mul(0x297A_2D39);
    h ^= h >> 15;
    (h & 0xFF_FFFF) as f32 / 0x100_0000 as f32
}

/// Smooth noise at (x, y) in 0..1 (it repeats past the edges), on a grid
/// of `cells` by `cells`.
fn value_noise(x: f32, y: f32, cells: u32, salt: u32) -> f32 {
    let (fx, fy) = (x * cells as f32, y * cells as f32);
    let (ix, iy) = (fx.floor() as u32, fy.floor() as u32);
    let (tx, ty) = (fx - fx.floor(), fy - fy.floor());
    let (sx, sy) = (tx * tx * (3.0 - 2.0 * tx), ty * ty * (3.0 - 2.0 * ty));
    let at = |i: u32, j: u32| hash(i % cells, j % cells, salt);
    let top = at(ix, iy) + (at(ix + 1, iy) - at(ix, iy)) * sx;
    let bottom = at(ix, iy + 1) + (at(ix + 1, iy + 1) - at(ix, iy + 1)) * sx;
    top + (bottom - top) * sy
}

/// How cloudy each pixel of the cloud picture is, as its place in order
/// from clearest (0) to cloudiest (1), so a Cover of 0.3 clouds over just
/// the cloudiest 30% of the sky. Worked out once.
fn cloud_ranks() -> &'static [f32] {
    static RANKS: OnceLock<Vec<f32>> = OnceLock::new();
    RANKS.get_or_init(|| {
        let side = CLOUD_SIDE;
        let mut noise = Vec::with_capacity((side * side) as usize);
        for py in 0..side {
            for px in 0..side {
                let (x, y) = (px as f32 / side as f32, py as f32 / side as f32);
                let mut n = 0.0;
                let mut weight = 0.5;
                for octave in 0..6 {
                    n += weight * value_noise(x, y, 4 << octave, octave);
                    weight *= 0.5;
                }
                noise.push(n);
            }
        }
        let mut order: Vec<usize> = (0..noise.len()).collect();
        order.sort_by(|a, b| noise[*a].total_cmp(&noise[*b]));
        let mut ranks = vec![0.0; noise.len()];
        let last = (noise.len() - 1) as f32;
        for (place, i) in order.into_iter().enumerate() {
            ranks[i] = place as f32 / last;
        }
        ranks
    })
}

fn smoothstep(from: f32, to: f32, x: f32) -> f32 {
    let t = ((x - from) / (to - from)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// The cloud picture's pixels (RGBA) for this much cover and density:
/// soft-edged, a little darker where the clouds are thickest.
pub fn cloud_pixels(cover: f32, density: f32) -> Vec<u8> {
    let edge = 1.0 - cover;
    let soft = 0.12;
    let thickness = 0.3 + 0.7 * density;
    let mut out = Vec::with_capacity(cloud_ranks().len() * 4);
    for &rank in cloud_ranks() {
        let alpha = smoothstep(edge - soft, edge + soft, rank) * thickness;
        let deep = smoothstep(edge, 1.0, rank) * density;
        let shade = ((1.0 - 0.32 * deep) * 255.0) as u8;
        let blue = ((1.0 - 0.25 * deep) * 255.0) as u8;
        out.extend([shade, shade, blue, (alpha.min(1.0) * 255.0) as u8]);
    }
    out
}

/// The cloud layer: a wide disc over the camera, fading out towards the
/// horizon, with the cloud picture repeated over it in world positions.
fn cloud_mesh() -> Mesh {
    use bevy::asset::RenderAssetUsages;
    use bevy::mesh::{Indices, PrimitiveTopology};
    const RINGS: u32 = 16;
    const SLICES: u32 = 48;
    let mut positions = Vec::new();
    let mut uvs = Vec::new();
    let mut colours = Vec::new();
    for r in 0..=RINGS {
        // Rings crowd towards the middle, where the layer is seen close up.
        let t = r as f32 / RINGS as f32;
        let reach = t * t * CLOUD_REACH;
        let fade = 1.0 - smoothstep(0.3, 1.0, reach / CLOUD_REACH);
        for s in 0..=SLICES {
            let a = s as f32 / SLICES as f32 * std::f32::consts::TAU;
            let (x, z) = (reach * a.cos(), reach * a.sin());
            positions.push([x, 0.0, z]);
            uvs.push([x / CLOUD_TILE, z / CLOUD_TILE]);
            colours.push([1.0, 1.0, 1.0, fade]);
        }
    }
    let row = SLICES + 1;
    let mut indices = Vec::new();
    for r in 0..RINGS {
        for s in 0..SLICES {
            let (a, b) = (r * row + s, (r + 1) * row + s);
            indices.extend([a, b, a + 1, a + 1, b, b + 1]);
        }
    }
    Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::default())
        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, positions)
        .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, uvs)
        .with_inserted_attribute(Mesh::ATTRIBUTE_COLOR, colours)
        .with_inserted_indices(Indices::U32(indices))
}

fn cloud_image(cover: f32, density: f32) -> Option<Image> {
    let sampler = ImageSampler::Descriptor(ImageSamplerDescriptor {
        address_mode_u: ImageAddressMode::Repeat,
        address_mode_v: ImageAddressMode::Repeat,
        ..ImageSamplerDescriptor::linear()
    });
    crate::pictures::view_from_pixels(cloud_pixels(cover, density), CLOUD_SIDE, CLOUD_SIDE, sampler, false)
}

/// The clouds' colour now: their Color, lit by the time of day, warmed at
/// sunrise and sunset.
pub fn cloud_colour(colour: Color3, daylight: f32, glow: f32) -> LinearRgba {
    let base = LinearRgba::from(Color::srgb(colour.r, colour.g, colour.b));
    let lit = base * (0.12 + 0.88 * daylight);
    let warm = LinearRgba::new(1.0, 0.45, 0.2, 1.0) * (0.3 + 0.5 * daylight);
    lit.mix(&warm, glow * 0.45).with_alpha(1.0)
}

#[derive(Component)]
pub(crate) struct CloudLayer;

#[derive(Default)]
pub(crate) struct ShownClouds {
    shape: Option<(f32, f32)>,
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub(crate) fn sync_clouds(
    engine: NonSend<EngineState>,
    time: Res<Time>,
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut images: ResMut<Assets<Image>>,
    rigs: Query<&Transform, (With<CameraRig>, Without<CloudLayer>)>,
    mut layers: Query<(Entity, &mut Transform, &MeshMaterial3d<StandardMaterial>), With<CloudLayer>>,
    mut shown: Local<ShownClouds>,
) {
    let (clouds, look) = {
        let tree = engine.tree.borrow();
        (cloud_look(&tree), sky_look(&tree))
    };
    let Some(clouds) = clouds else {
        for (entity, ..) in &layers {
            commands.entity(entity).despawn();
        }
        shown.shape = None;
        return;
    };
    // A new picture only when cover or density moved enough to see.
    let shape = (clouds.cover, clouds.density);
    let reshape = shown.shape.is_none_or(|(c, d)| (c - shape.0).abs() > 0.01 || (d - shape.1).abs() > 0.01);
    if reshape && let Some(image) = cloud_image(clouds.cover, clouds.density) {
        let picture = images.add(image);
        match layers.iter().next() {
            Some((_, _, material)) => {
                if let Some(mut m) = materials.get_mut(&material.0) {
                    m.base_color_texture = Some(picture);
                }
            }
            None => {
                commands.spawn((
                    CloudLayer,
                    Mesh3d(meshes.add(cloud_mesh())),
                    MeshMaterial3d(materials.add(StandardMaterial {
                        // Sorted behind see-through parts in the world.
                        depth_bias: 20_000.0,
                        ..sky_material(picture, AlphaMode::Blend)
                    })),
                    Transform::default(),
                    bevy::light::NotShadowCaster,
                    bevy::light::NotShadowReceiver,
                    NoFrustumCulling,
                ));
            }
        }
        shown.shape = Some(shape);
    }
    let eye = rigs.iter().next().map_or(Vec3::ZERO, |t| t.translation);
    let (daylight, glow) = look.map_or((1.0, 0.0), |l| (l.daylight, l.glow));
    let colour = Color::from(cloud_colour(clouds.colour, daylight, glow));
    // The layer follows the camera, but its picture stays put in the world
    // (drifting with the wind), so flying under it moves past the clouds.
    let drift = Vec2::new(eye.x, eye.z) + CLOUD_DRIFT * time.elapsed_secs();
    let uv = bevy::math::Affine2::from_translation(drift / CLOUD_TILE);
    for (_, mut transform, material) in &mut layers {
        transform.set_if_neq(Transform::from_translation(eye + Vec3::Y * CLOUD_HEIGHT));
        if let Some(mut m) = materials.get_mut(&material.0) {
            m.base_color = colour;
            m.uv_transform = uv;
        }
    }
}
