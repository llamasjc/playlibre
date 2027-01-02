//! Getting the shaders of a new graphics level ready before it shows.
//!
//! Most looks need pipelines nothing asked for before, and those take the
//! graphics driver from a few to over a hundred milliseconds each. Making
//! them once the level has changed either stops the game until they are
//! done or leaves out what they draw. So when automatic graphics changes the
//! level in the middle of play, a second camera with the new look draws a few
//! frames into a tiny picture nobody sees. That asks for the same pipelines,
//! which are made on other threads while the game goes on as it was, and the
//! 3D view changes over once they are there.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};

use bevy::camera::visibility::{RenderLayers, VisibleEntities};
use bevy::camera::{ImageRenderTarget, RenderTarget};
use bevy::light::NotShadowCaster;
use bevy::mesh::skinning::SkinnedMesh;
use bevy::prelude::*;
use bevy::render::render_resource::{PipelineCache, TextureFormat, VertexFormat};
use bevy::render::view::ExtractedWindow;
use bevy::render::{Render, RenderApp, RenderSystems};

use playlibre_instance::Material;

use crate::view::{CameraRig, GraphicsQuality, LOADING_SCREEN, MaterialTextures, PartAppearance};

/// Pipelines asked for and not made yet, as of the last frame drawn.
static COMING: AtomicUsize = AtomicUsize::new(0);
static LOOKING: AtomicBool = AtomicBool::new(false);
/// The format the window is drawn into. Looks without a glow draw straight
/// into it, so their pipelines are made for it.
static WINDOW: Mutex<Option<TextureFormat>> = Mutex::new(None);

/// How many frames the second camera draws: some passes only ask for theirs
/// once the frame before had what they work on.
const DRAWN: u32 = 4;
/// Frames after that before the count of what is coming is believed: the
/// render thread is a frame behind.
const BEHIND: u32 = 2;
/// Seconds after which the look changes whatever is still missing.
const LONGEST: f32 = 10.0;
/// The picture's size. Passes that halve their picture several times need
/// some pixels to halve.
const SIZE: UVec2 = UVec2::new(128, 72);
const FACE_FRAMES: u32 = 3;
const AROUND: [(Vec3, Vec3); 6] = [
    (Vec3::NEG_Z, Vec3::Y),
    (Vec3::X, Vec3::Y),
    (Vec3::Z, Vec3::Y),
    (Vec3::NEG_X, Vec3::Y),
    (Vec3::Y, Vec3::Z),
    (Vec3::NEG_Y, Vec3::Z),
];

const LOOKS: [(Material, f32); 9] = [
    (Material::Plastic, 0.0),
    (Material::Metal, 0.0),
    (Material::Wood, 0.0),
    (Material::Neon, 0.0),
    (Material::Glass, 0.0),
    (Material::Plastic, 0.5),
    (Material::Wood, 0.5),
    (Material::Neon, 0.5),
    (Material::ForceField, 0.0),
];
const LAYOUTS: usize = 3;
const SEARCHED: usize = 4096;
const WARM_LAYER: usize = 3;

/// The second camera.
#[derive(Component)]
pub(crate) struct Understudy;

#[derive(Component)]
pub(crate) struct LookingAround(u32);

#[derive(Component)]
struct Specimen;

type Parts<'w, 's> = Query<
    'w,
    's,
    &'static Mesh3d,
    (With<MeshMaterial3d<StandardMaterial>>, Without<SkinnedMesh>, Without<Specimen>),
>;

/// The graphics being got ready, if any.
#[derive(Resource, Default)]
pub(crate) struct Rehearsing(pub Option<(GraphicsQuality, Rehearsal)>);

/// How far getting a look ready has come.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct Rehearsal {
    frames: u32,
    seconds: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Next {
    /// Let the second camera draw: it has everything it needs by now.
    Draw,
    /// Take the second camera away: it has asked for everything.
    Leave,
    Wait,
    /// Show the new look.
    Change,
}

impl Rehearsal {
    /// One frame of `dt` seconds later, with `coming` pipelines still being made.
    pub fn next(&mut self, dt: f32, coming: usize) -> Next {
        self.frames += 1;
        self.seconds += dt;
        if self.frames == 1 {
            Next::Draw
        } else if self.frames == 1 + DRAWN {
            Next::Leave
        } else if self.frames > DRAWN + BEHIND && (coming == 0 || self.seconds >= LONGEST) {
            Next::Change
        } else {
            Next::Wait
        }
    }
}

pub(crate) fn coming() -> usize {
    COMING.load(Ordering::Relaxed)
}

/// A copy of the camera `of`, which sees what it sees and doesn't draw yet.
pub(crate) fn understudy(commands: &mut Commands, of: Entity, images: &mut Assets<Image>) -> Entity {
    copy(commands, of, images, SIZE)
}

fn copy(commands: &mut Commands, of: Entity, images: &mut Assets<Image>, size: UVec2) -> Entity {
    let copy = commands
        .entity(of)
        .clone_and_spawn_with_opt_out(|from| {
            // (Without this, all that needs what is left out would stay out too.)
            from.without_required_by_components(|from| {
                from.deny::<(CameraRig, VisibleEntities)>();
            });
        })
        .id();
    let camera = Camera { order: -1, is_active: false, ..default() };
    commands.entity(copy).insert((Understudy, target(images, size), camera));
    copy
}

/// The picture the second camera draws into.
fn target(images: &mut Assets<Image>, size: UVec2) -> RenderTarget {
    let window = *WINDOW.lock().unwrap_or_else(PoisonError::into_inner);
    let format = window.unwrap_or(TextureFormat::Bgra8UnormSrgb);
    let image = Image::new_target_texture(size.x, size.y, format, None);
    RenderTarget::Image(ImageRenderTarget { handle: images.add(image), scale_factor: 1.0 })
}

pub(crate) fn looking_around() -> bool {
    LOOKING.load(Ordering::Relaxed)
}

#[allow(clippy::too_many_arguments)]
fn look_around(
    mut commands: Commands,
    main: Query<(Entity, &GlobalTransform, &Projection, Option<&RenderLayers>), With<CameraRig>>,
    mut around: Query<(Entity, &mut LookingAround, &mut Transform)>,
    parts: Parts,
    mut meshes: ResMut<Assets<Mesh>>,
    textures: Option<Res<MaterialTextures>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut images: ResMut<Assets<Image>>,
    mut was_loading: Local<bool>,
) {
    let loading = LOADING_SCREEN.load(Ordering::Relaxed);
    let came = *was_loading && !loading;
    *was_loading = loading;
    let mut looking = false;
    for (id, mut frames, mut transform) in &mut around {
        frames.0 += 1;
        if loading || frames.0 >= AROUND.len() as u32 * FACE_FRAMES + BEHIND {
            commands.entity(id).despawn();
            continue;
        }
        if let Some(&(to, up)) = AROUND.get((frames.0 / FACE_FRAMES) as usize) {
            transform.look_to(to, up);
        }
        looking = true;
    }
    if came
        && !crate::view::view_hidden()
        && around.is_empty()
        && let Ok((id, eye, projection, layers)) = main.single()
    {
        let far = match projection {
            Projection::Perspective(p) => p.far,
            _ => PerspectiveProjection::default().far,
        };
        let size = UVec2::splat(SIZE.y);
        let copy = copy(&mut commands, id, &mut images, size);
        let (to, up) = AROUND[0];
        commands.entity(copy).remove::<ChildOf>().insert((
            LookingAround(0),
            Camera { order: -1, ..default() },
            Projection::Perspective(PerspectiveProjection {
                fov: std::f32::consts::FRAC_PI_2,
                far,
                ..default()
            }),
            Transform::from_translation(eye.translation()).looking_to(to, up),
            layers.cloned().unwrap_or_default().with(WARM_LAYER),
        ));
        if let Some(textures) = textures {
            let packed = packed(&mut meshes);
            specimens(&mut commands, copy, layouts(&parts, &meshes, &packed), &textures, &mut materials);
        }
        looking = true;
    }
    LOOKING.store(looking, Ordering::Relaxed);
}

fn packed(meshes: &mut Assets<Mesh>) -> [Handle<Mesh>; 2] {
    [false, true].map(|colours| {
        let mut mesh = Mesh::from(Cuboid::default());
        if colours {
            mesh.insert_attribute(Mesh::ATTRIBUTE_COLOR, vec![[1.0f32; 4]; mesh.count_vertices()]);
        }
        crate::view::pack_mesh(&mut mesh);
        meshes.add(mesh)
    })
}

fn layouts(parts: &Parts, meshes: &Assets<Mesh>, packed: &[Handle<Mesh>]) -> Vec<Handle<Mesh>> {
    let mut seen = Vec::new();
    let mut found = Vec::new();
    let mut add = |handle: &Handle<Mesh>| {
        let Some(mesh) = meshes.get(handle) else { return found.len() };
        let Ok(attributes) = mesh.try_attributes() else { return found.len() };
        let attributes = attributes.map(|(a, v)| (a.id, VertexFormat::from(v))).collect::<Vec<_>>();
        let layout = (mesh.primitive_topology(), attributes);
        if !seen.contains(&layout) {
            seen.push(layout);
            found.push(handle.clone());
        }
        found.len()
    };
    for handle in parts.iter().take(SEARCHED) {
        if add(&handle.0) == LAYOUTS {
            break;
        }
    }
    for handle in packed {
        add(handle);
    }
    found
}

fn specimens(
    commands: &mut Commands,
    camera: Entity,
    layouts: Vec<Handle<Mesh>>,
    textures: &MaterialTextures,
    materials: &mut Assets<StandardMaterial>,
) {
    let looks = LOOKS.map(|(material, transparency)| {
        let look = PartAppearance {
            color: Color::srgb(0.6, 0.6, 0.6),
            transparency,
            material,
            texture_repeat: 0.0,
            reflectance: 0.0,
            shadow: false,
        };
        materials.add(crate::tint::material(&crate::tint::plain(&look), textures))
    });
    for (y, mesh) in layouts.into_iter().enumerate() {
        for (x, look) in looks.iter().enumerate() {
            let place = Vec3::new(x as f32 * 0.3 - 1.2, y as f32 * 0.15 - 0.6, -1.5);
            commands.spawn((
                Specimen,
                Mesh3d(mesh.clone()),
                MeshMaterial3d(look.clone()),
                Transform::from_translation(place).with_scale(Vec3::splat(0.05)),
                RenderLayers::layer(WARM_LAYER),
                NotShadowCaster,
                ChildOf(camera),
            ));
        }
    }
}

fn count(pipelines: Res<PipelineCache>, windows: Query<&ExtractedWindow>) {
    COMING.store(pipelines.waiting_pipelines().count(), Ordering::Relaxed);
    if let Some(format) = windows.iter().find_map(|w| w.swap_chain_texture_view_format) {
        *WINDOW.lock().unwrap_or_else(PoisonError::into_inner) = Some(format);
    }
}

pub(crate) fn build(app: &mut App) {
    app.init_resource::<Rehearsing>();
    app.add_systems(Update, look_around);
    if let Some(render) = app.get_sub_app_mut(RenderApp) {
        render.add_systems(Render, count.in_set(RenderSystems::Cleanup));
    }
}

#[cfg(test)]
mod tests {
    use bevy::ecs::system::RunSystemOnce;

    use super::*;

    #[test]
    fn the_second_camera_draws_like_the_first() {
        let mut app = App::new();
        app.init_resource::<Assets<Image>>();
        let world = app.world_mut();
        let first = world.spawn((Camera3d::default(), CameraRig::default(), Msaa::Sample4)).id();
        let second = world
            .run_system_once(move |mut commands: Commands, mut images: ResMut<Assets<Image>>| {
                understudy(&mut commands, first, &mut images)
            })
            .unwrap();
        let copy = world.entity(second);
        assert!(copy.contains::<Camera3d>() && copy.contains::<VisibleEntities>());
        assert_eq!(copy.get::<Msaa>(), Some(&Msaa::Sample4));
        assert!(!copy.contains::<CameraRig>());
        assert!(!copy.get::<Camera>().unwrap().is_active);
        assert!(matches!(copy.get::<RenderTarget>(), Some(RenderTarget::Image(_))));
    }

    #[test]
    fn every_look_is_tried_on_each_kind_of_mesh() {
        let mut app = App::new();
        app.init_resource::<Assets<Mesh>>();
        let world = app.world_mut();
        let mut meshes = world.resource_mut::<Assets<Mesh>>();
        let plain = meshes.add(Cuboid::default());
        let bare = meshes.add(Mesh::from(Cuboid::default()).with_removed_attribute(Mesh::ATTRIBUTE_UV_0));
        let material = MeshMaterial3d::<StandardMaterial>(Handle::default());
        for mesh in [&plain, &plain, &bare, &plain] {
            world.spawn((Mesh3d(mesh.clone()), material.clone()));
        }
        let found = world
            .run_system_once(|parts: Parts, mut meshes: ResMut<Assets<Mesh>>| {
                let packed = packed(&mut meshes);
                layouts(&parts, &meshes, &packed)
            })
            .unwrap();
        assert_eq!(found.len(), 4);
    }

    #[test]
    fn a_new_look_shows_once_its_shaders_are_made() {
        let mut r = Rehearsal::default();
        assert_eq!(r.next(0.01, 0), Next::Draw);
        for _ in 1..DRAWN {
            assert_eq!(r.next(0.01, 0), Next::Wait);
        }
        assert_eq!(r.next(0.01, 0), Next::Leave);
        for _ in 0..50 {
            assert_eq!(r.next(0.01, 7), Next::Wait);
        }
        assert_eq!(r.next(0.01, 0), Next::Change);
        // A driver that never finishes doesn't hold the level for good.
        let mut r = Rehearsal::default();
        let mut frames = 0;
        while r.next(0.1, 7) != Next::Change {
            frames += 1;
            assert!(frames < 200);
        }
        assert!(frames as f32 * 0.1 > LONGEST - 1.0);
    }
}
