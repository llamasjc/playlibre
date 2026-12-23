//! Runs a frame's schedules of many tiny systems on one thread.
//!
//! Handing a system to another thread costs a few microseconds, more than
//! most of the systems in these schedules take. Drawing alone has about 300
//! of them, so spreading them over the threads made each frame longer, and
//! kept those threads from the few big systems that do share their work out.
//! Such systems still use every thread from here.

use bevy::app::{FixedFirst, FixedLast, FixedPostUpdate, FixedPreUpdate, TransformGizmoRenderStep};
use bevy::ecs::schedule::ScheduleCleanupPolicy::RemoveSystemsOnly;
use bevy::ecs::schedule::{Schedule, ScheduleLabel, Schedules, SingleThreadedExecutor};
use bevy::gizmos::frustum::FrustumGizmoSystems;
use bevy::prelude::*;
use bevy::render::renderer::RecordInOrder;
use bevy::render::{ExtractSchedule, RenderApp};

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
    // The handles to drag things by and the outlines of a camera's view are
    // never shown: PlayLibre draws its own. They came after everything else in
    // PostUpdate, one after the other.
    for set in [TransformGizmoRenderStep.intern(), FrustumGizmoSystems.intern()] {
        // (An error means that they aren't there.)
        let _ = app.remove_systems_in_set(PostUpdate, set, RemoveSystemsOnly);
    }
    let main = app.main_mut();
    on_one_thread(main, First);
    on_one_thread(main, PreUpdate);
    on_one_thread(main, SpawnScene);
    on_one_thread(main, Last);
    on_one_thread(main, FixedFirst);
    on_one_thread(main, FixedPreUpdate);
    on_one_thread(main, FixedUpdate);
    on_one_thread(main, FixedPostUpdate);
    on_one_thread(main, FixedLast);
    let Some(render) = app.get_sub_app_mut(RenderApp) else { return };
    // On Apple's systems one of the drawing systems has to run on the main
    // thread, which only the threaded executor can arrange.
    if cfg!(any(target_os = "macos", target_os = "ios")) {
        return;
    }
    // This is every schedule of drawing, also those for 2D cameras and the one
    // that runs the others. If just one still used the other threads, drawing
    // would be handed the main thread's long jobs while it waited for them.
    // Copying to the drawing side gains nothing from it.
    let mut schedules = render.world_mut().resource_mut::<Schedules>();
    for (label, schedule) in schedules.iter_mut() {
        if *label != *ExtractSchedule.intern().0 {
            schedule.set_executor(SingleThreadedExecutor::new());
        }
    }
    // The systems of a frame then share an encoder.
    render.init_resource::<RecordInOrder>();
    #[cfg(not(target_arch = "wasm32"))]
    if crate::aside::spare_core() {
        render.init_resource::<bevy::render::renderer::SubmitAside>();
    }
}
