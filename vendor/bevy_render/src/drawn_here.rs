//! PlayLibre: drawing on the main thread, but when [`hand_over`] is called
//! rather than always at the end of an update.

use core::time::Duration;

use bevy_app::{App, Plugin, SubApp};
use bevy_derive::AppLabel;
use bevy_ecs::{
    resource::Resource,
    world::{Mut, World},
};
use bevy_platform::{cell::SyncCell, time::Instant};

use crate::{MovedOnly, RenderApp};

#[derive(Debug, Clone, Copy, Hash, PartialEq, Eq, AppLabel, Default)]
struct DrawApp;

/// While this is true, a frame isn't drawn at the end of an update. Whoever
/// sets it calls [`hand_over`] when it is time.
#[derive(Resource, Default)]
pub struct HandOverLater(pub bool);

#[derive(Resource)]
pub struct DrawnHere {
    app: SyncCell<Option<SubApp>>,
    /// How long the last frame took to draw.
    pub took: Duration,
}

/// Goes after [`crate::RenderPlugin`].
pub struct DrawHerePlugin;

impl Plugin for DrawHerePlugin {
    fn build(&self, app: &mut App) {
        if app.get_sub_app(RenderApp).is_none() {
            return;
        }
        let mut sub_app = SubApp::new();
        sub_app.set_extract(|world, _| {
            if !world.get_resource::<HandOverLater>().is_some_and(|later| later.0) {
                hand_over(world);
            }
        });
        app.insert_sub_app(DrawApp, sub_app);
    }

    fn cleanup(&self, app: &mut App) {
        if app.get_sub_app(DrawApp).is_none() {
            return;
        }
        let render_app = SyncCell::new(app.remove_sub_app(RenderApp));
        app.insert_resource(DrawnHere { app: render_app, took: Duration::ZERO });
    }
}

/// Draws the frame.
pub fn hand_over(world: &mut World) {
    world.resource_scope(|world, mut here: Mut<DrawnHere>| {
        let began = Instant::now();
        if let Some(times) = world.get_resource::<bevy_time::TimeReceiver>() {
            while times.0.len() > 1 {
                let _ = times.0.try_recv();
            }
        }
        let moved = world.get_resource::<MovedOnly>().copied().unwrap_or_default();
        if let Some(render_app) = here.app.get() {
            render_app.world_mut().insert_resource(moved);
            render_app.extract(world);
            render_app.update();
        }
        here.took = began.elapsed();
    });
}
