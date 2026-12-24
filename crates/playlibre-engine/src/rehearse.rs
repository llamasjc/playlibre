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

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};

use bevy::camera::visibility::VisibleEntities;
use bevy::camera::{ImageRenderTarget, RenderTarget};
use bevy::prelude::*;
use bevy::render::render_resource::{PipelineCache, TextureFormat};
use bevy::render::view::ExtractedWindow;
use bevy::render::{Render, RenderApp, RenderSystems};

use crate::view::{CameraRig, GraphicsQuality};

/// Pipelines asked for and not made yet, as of the last frame drawn.
static COMING: AtomicUsize = AtomicUsize::new(0);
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

/// The second camera.
#[derive(Component)]
pub(crate) struct Understudy;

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
    commands.entity(copy).insert((Understudy, target(images), camera));
    copy
}

/// The picture the second camera draws into.
fn target(images: &mut Assets<Image>) -> RenderTarget {
    let window = *WINDOW.lock().unwrap_or_else(PoisonError::into_inner);
    let format = window.unwrap_or(TextureFormat::Bgra8UnormSrgb);
    let image = Image::new_target_texture(SIZE.x, SIZE.y, format, None);
    RenderTarget::Image(ImageRenderTarget { handle: images.add(image), scale_factor: 1.0 })
}

fn count(pipelines: Res<PipelineCache>, windows: Query<&ExtractedWindow>) {
    COMING.store(pipelines.waiting_pipelines().count(), Ordering::Relaxed);
    if let Some(format) = windows.iter().find_map(|w| w.swap_chain_texture_view_format) {
        *WINDOW.lock().unwrap_or_else(PoisonError::into_inner) = Some(format);
    }
}

pub(crate) fn build(app: &mut App) {
    app.init_resource::<Rehearsing>();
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
