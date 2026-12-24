//! A game's own sky: the six skybox pictures of a Sky (`SkyboxFt` and the
//! rest, turned by `SkyboxOrientation`), its pictures of the sun and moon
//! (`SunTextureId`, `MoonTextureId`). Clouds are drawn by `clouds.rs`.
//!
//! These have no property of their own in PlayLibre: a place file or a
//! script keeps them on the object by name, so they are read from there.
//! Files saved by newer editors name the pictures `SkyboxFrontContent`,
//! `SunTextureContent` and so on; both names are read. A name left at the
//! reference platform's built-in sky keeps PlayLibre's own sky.

use bevy::camera::visibility::NoFrustumCulling;
use bevy::image::ImageSampler;
use bevy::prelude::*;
use playlibre_instance::{ClassKind, InstanceId, InstanceTree, PropertyValue};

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

/// Pictures read for the sky, by name. A picture that isn't there yet
/// (still coming from the Hub) is looked for again when files arrive.
#[derive(Resource, Default)]
pub(crate) struct SkyPictures {
    seen: crate::pictures::Seen,
    loads: crate::pictures::Loads<String>,
    /// Pictures with nothing see-through in them.
    solid: std::collections::HashSet<String>,
    /// Whether the skybox hides the whole built-in sky.
    pub(crate) covers: bool,
    /// Changes whenever pictures were let go of, so what is drawn looks again.
    version: u64,
}

impl SkyPictures {
    fn refresh(&mut self, images: &mut Assets<Image>) {
        let solid = &mut self.solid;
        self.loads.poll(images, |name, _, _, see_through| {
            if see_through == 0 {
                solid.insert(name.clone());
            } else {
                solid.remove(name);
            }
        });
        let forget = self.seen.check();
        if forget != crate::pictures::Forget::Nothing {
            self.loads.forget(forget);
            self.version += 1;
        }
    }

    fn ready<'a>(&mut self, names: impl IntoIterator<Item = &'a Option<String>>) -> bool {
        let mut ready = true;
        for name in names.into_iter().flatten() {
            let owned = name.clone();
            let got = self.loads.get(name, async move {
                // Clamped at the edges, so the sides of a skybox meet
                // without a seam.
                let (image, _, solid) =
                    crate::pictures::view_picture(owned, ImageSampler::linear(), crate::pictures::MAX_SIDE)
                        .await?;
                Some((image, u32::from(!solid)))
            });
            ready &= !matches!(got, crate::pictures::Got::Loading);
        }
        ready
    }

    fn get(&self, name: &str) -> Option<Handle<Image>> {
        self.loads.loaded.get(name).cloned().flatten()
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
    pictures.refresh(&mut images);
    if (wanted != shown.faces || pictures.version != shown.version) && pictures.ready(wanted.iter().flatten())
    {
        for (entity, _) in &faces {
            commands.entity(entity).despawn();
        }
        pictures.covers = wanted.as_ref().is_some_and(|faces| {
            faces.iter().all(|f| {
                f.as_ref().is_some_and(|name| pictures.solid.contains(name) && pictures.get(name).is_some())
            })
        });
        for (face, name) in FACES.iter().zip(wanted.iter().flatten()) {
            let Some(name) = name else { continue };
            let Some(picture) = pictures.get(name) else { continue };
            commands.spawn((
                SkyFace,
                Mesh3d(meshes.add(face_mesh(face))),
                MeshMaterial3d(materials.add(StandardMaterial {
                    depth_bias: crate::sky::DOME_BIAS * 0.5,
                    ..sky_material(picture, AlphaMode::Blend)
                })),
                Transform::from_scale(Vec3::splat(SKYBOX_DISTANCE)),
                bevy::light::NotShadowCaster,
                bevy::light::NotShadowReceiver,
                NoFrustumCulling,
                bevy::render::batching::NoAutomaticBatching,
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
    pictures.refresh(&mut images);
    if (wanted != shown.names || pictures.version != shown.version) && pictures.ready(&wanted) {
        for (entity, ..) in &drawn {
            commands.entity(entity).despawn();
        }
        for (body, name) in [Body::Sun, Body::Moon].into_iter().zip(&wanted) {
            let Some(name) = name else { continue };
            let Some(picture) = pictures.get(name) else { continue };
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
