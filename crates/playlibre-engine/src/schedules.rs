//! Runs a frame's schedules of many tiny systems on one thread.
//!
//! Handing a system to another thread costs a few microseconds, more than
//! most of the systems in these schedules take. Drawing alone has about 300
//! of them, so spreading them over the threads made each frame longer, and
//! kept those threads from the few big systems that do share their work out.
//! Such systems still use every thread from here.

use bevy::app::{FixedFirst, FixedLast, FixedPostUpdate, FixedPreUpdate};
use bevy::ecs::schedule::{Schedule, ScheduleLabel, SingleThreadedExecutor};
use bevy::prelude::*;
use bevy::render::RenderApp;

fn on_one_thread(app: &mut SubApp, label: impl ScheduleLabel) {
    app.edit_schedule(label, |schedule: &mut Schedule| {
        schedule.set_executor(SingleThreadedExecutor::new());
    });
}

/// Puts [`Update`] on one thread, and handing the world over to the drawing
/// side. The game's own step takes most of `Update` and stays on the main
/// thread anyway. `PostUpdate` is left as it is: checking what is visible
/// there is big enough to be worth other threads.
pub(crate) fn build_update(app: &mut App) {
    on_one_thread(app.main_mut(), Update);
    if let Some(render) = app.get_sub_app_mut(RenderApp) {
        on_one_thread(render, bevy::render::ExtractSchedule);
    }
}

pub(crate) fn build(app: &mut App) {
    let main = app.main_mut();
    on_one_thread(main, First);
    on_one_thread(main, SpawnScene);
    on_one_thread(main, Last);
    on_one_thread(main, FixedFirst);
    on_one_thread(main, FixedPreUpdate);
    on_one_thread(main, FixedPostUpdate);
    on_one_thread(main, FixedLast);
    // On Apple's systems one of the drawing systems has to run on the main
    // thread, which only the threaded executor can arrange.
    if cfg!(any(target_os = "macos", target_os = "ios")) {
        return;
    }
    if let Some(render) = app.get_sub_app_mut(RenderApp) {
        on_one_thread(render, bevy::render::Render);
        on_one_thread(render, bevy::render::renderer::RenderGraph);
        on_one_thread(render, bevy::core_pipeline::Core3d);
    }
}
