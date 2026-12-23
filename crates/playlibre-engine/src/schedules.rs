//! Runs a frame's schedules of many tiny systems on one thread.
//!
//! Handing a system to another thread costs a few microseconds, more than
//! most of the systems in these schedules take. Drawing alone has about 300
//! of them, so spreading them over the threads made each frame longer, and
//! kept those threads from the few big systems that do share their work out.
//! Such systems still use every thread from here.

use bevy::anti_alias::smaa::Smaa;
use bevy::anti_alias::taa::TemporalAntiAliasing;
use bevy::app::{FixedFirst, FixedLast, FixedPostUpdate, FixedPreUpdate, TransformGizmoRenderStep};
use bevy::core_pipeline::oit::OrderIndependentTransparencySettings;
use bevy::core_pipeline::schedule::Core3d;
use bevy::ecs::schedule::ScheduleCleanupPolicy::RemoveSystemsOnly;
use bevy::ecs::schedule::{Schedule, ScheduleLabel, Schedules, SingleThreadedExecutor, Wanted};
use bevy::gizmos::frustum::FrustumGizmoSystems;
use bevy::post_process::dof::DepthOfField;
use bevy::prelude::*;
use bevy::render::renderer::RecordInOrder;
use bevy::render::{Extract, ExtractSchedule, Render, RenderApp};

use crate::again;

/// Parts of Bevy that nothing here uses. Each of their systems found that out
/// again in every frame, and there are over a hundred of them.
const UNUSED: &[&str] = &[
    "bevy_anti_alias::contrast_adaptive_sharpening::",
    "bevy_anti_alias::fxaa::",
    "bevy_core_pipeline::deferred::",
    "bevy_core_pipeline::mip_generation::",
    "bevy_core_pipeline::skybox::",
    "bevy_pbr::atmosphere::",
    "bevy_pbr::contact_shadows::",
    "bevy_pbr::decal::clustered::extract_",
    "bevy_pbr::deferred::",
    "bevy_pbr::lightmap::",
    "bevy_pbr::medium::",
    "bevy_pbr::ssr::",
    "bevy_pbr::transmission::",
    "bevy_pbr::volumetric_fog::",
    "bevy_post_process::effect_stack::",
    "bevy_post_process::motion_blur::",
];

/// Of those, the ones that others count on.
const NEEDED: &[&str] = &["::extract_transmissive_camera_phases"];

type When = fn(&World) -> bool;

/// The ones for what only some graphics levels or games have on.
const SOMETIMES: &[(&str, When)] = &[
    ("bevy_anti_alias::taa::", |world| InUse::any(world, |n| n.taa)),
    ("bevy_anti_alias::smaa::", |world| InUse::any(world, |n| n.smaa)),
    ("bevy_core_pipeline::oit::", |world| InUse::any(world, |n| n.oit)),
    ("bevy_post_process::dof::", |world| InUse::any(world, |n| n.dof)),
];

fn choose(path: &'static str) -> Wanted {
    let has = |parts: &[&str]| parts.iter().any(|part| path.contains(part));
    if has(UNUSED) && !has(NEEDED) {
        return Wanted::No;
    }
    let sometimes = SOMETIMES.iter().find(|(part, _)| path.contains(part));
    sometimes.map_or(Wanted::Yes, |(_, when)| Wanted::While(*when))
}

/// Like [`choose`], for the systems that make a frame ready to be drawn.
fn choose_preparing(path: &'static str) -> Wanted {
    let has = |parts: &[&str]| parts.iter().any(|part| path.contains(part));
    if path.contains(again::NEVER) {
        return Wanted::No;
    }
    // What the systems before it asked for has to be done.
    if path == "bevy_ecs::apply_deferred" {
        return Wanted::Yes;
    }
    if has(again::AGAIN) {
        return choose(path);
    }
    if has(again::STEPPED) {
        return Wanted::While(|world| !again::same(world) || again::after_step(world));
    }
    if has(again::REBIND) {
        return Wanted::While(again::rebind);
    }
    match choose(path) {
        Wanted::Yes => Wanted::While(|world| !again::same(world)),
        Wanted::While(_) => {
            let first = SOMETIMES.iter().position(|(part, _)| path.contains(part));
            Wanted::While(match first {
                Some(0) => |world| !again::same(world) && SOMETIMES[0].1(world),
                Some(1) => |world| !again::same(world) && SOMETIMES[1].1(world),
                Some(2) => |world| !again::same(world) && SOMETIMES[2].1(world),
                _ => |world| !again::same(world) && SOMETIMES[3].1(world),
            })
        }
        other => other,
    }
}

/// Whether each frame shows some of the one before.
pub(crate) fn smooths_over_time(world: &World) -> bool {
    InUse::any(world, |n| n.taa)
}

/// For how many more frames the systems of [`SOMETIMES`] run. (They tidy up after themselves in
/// the ones after they were switched off.)
#[derive(Resource, Default)]
struct InUse {
    taa: u8,
    smaa: u8,
    oit: u8,
    dof: u8,
}

const TIDY: u8 = 3;

impl InUse {
    fn any(world: &World, of: fn(&Self) -> u8) -> bool {
        world.get_resource::<Self>().is_none_or(|used| of(used) > 0)
    }
}

type Options =
    (Has<TemporalAntiAliasing>, Has<Smaa>, Has<OrderIndependentTransparencySettings>, Has<DepthOfField>);

fn look_what_is_used(mut used: ResMut<InUse>, cameras: Extract<Query<Options, With<Camera>>>) {
    let InUse { taa, smaa, oit, dof } = &mut *used;
    for n in [&mut *taa, &mut *smaa, &mut *oit, &mut *dof] {
        *n = n.saturating_sub(1);
    }
    for on in &cameras {
        for (n, on) in [(&mut *taa, on.0), (&mut *smaa, on.1), (&mut *oit, on.2), (&mut *dof, on.3)] {
            if on {
                *n = TIDY;
            }
        }
    }
}

/// On Apple's systems one of the drawing systems has to run on the main
/// thread, which only the threaded executor can arrange.
const THREADED: bool = cfg!(any(target_os = "macos", target_os = "ios"));

fn on_one_thread(app: &mut SubApp, label: impl ScheduleLabel) {
    app.edit_schedule(label, |schedule: &mut Schedule| {
        schedule.set_executor(SingleThreadedExecutor::new());
    });
}

/// Puts [`Update`] and [`PostUpdate`] on one thread, and handing the world
/// over to the drawing side. The game's own step takes most of `Update` and
/// stays on the main thread anyway.
pub(crate) fn build_update(app: &mut App) {
    on_one_thread(app.main_mut(), Update);
    on_one_thread(app.main_mut(), PostUpdate);
    if let Some(render) = app.get_sub_app_mut(RenderApp) {
        render.init_resource::<InUse>().add_systems(ExtractSchedule, look_what_is_used);
        render.edit_schedule(ExtractSchedule, |schedule| {
            schedule.set_executor(if THREADED {
                SingleThreadedExecutor::new()
            } else {
                SingleThreadedExecutor::choosing(choose_preparing)
            });
        });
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
    if THREADED {
        return;
    }
    again::build(app);
    let Some(render) = app.get_sub_app_mut(RenderApp) else { return };
    // This is every schedule of drawing, also those for 2D cameras and the one
    // that runs the others. If just one still used the other threads, drawing
    // would be handed the main thread's long jobs while it waited for them.
    // Copying to the drawing side gains nothing from it.
    let mut schedules = render.world_mut().resource_mut::<Schedules>();
    for (label, schedule) in schedules.iter_mut() {
        if *label != *ExtractSchedule.intern().0 {
            // (What they set up at the start, others still ask for.)
            schedule.set_executor(if *label == *Render.intern().0 {
                SingleThreadedExecutor::choosing(choose_preparing)
            } else if *label == *Core3d.intern().0 {
                SingleThreadedExecutor::choosing(choose)
            } else {
                SingleThreadedExecutor::new()
            });
        }
    }
    // The systems of a frame then share an encoder.
    render.init_resource::<RecordInOrder>();
    #[cfg(not(target_arch = "wasm32"))]
    if crate::aside::spare_core() {
        render.init_resource::<bevy::render::renderer::SubmitAside>();
    }
}

#[cfg(test)]
mod tests {
    use bevy::core_pipeline::schedule::Core3d;
    use bevy::prelude::*;
    use bevy::render::diagnostic::RenderDiagnosticsPlugin;
    use bevy::render::{ExtractSchedule, Render, RenderApp};
    use bevy::window::ExitCondition;
    use playlibre_instance::InstanceTree;

    use super::{NEEDED, SOMETIMES, UNUSED};
    use crate::view::{EnginePlugin, EngineState, RenderPlugin};

    #[test]
    fn left_out_systems_are_still_named_so() {
        let mut app = App::new();
        app.add_plugins(
            DefaultPlugins
                .build()
                .disable::<bevy::winit::WinitPlugin>()
                .disable::<bevy::audio::AudioPlugin>()
                .disable::<bevy::log::LogPlugin>()
                .set(WindowPlugin {
                    primary_window: None,
                    exit_condition: ExitCondition::DontExit,
                    ..default()
                }),
        )
        .insert_non_send(EngineState::new(InstanceTree::new()))
        .add_plugins((EnginePlugin, RenderPlugin, RenderDiagnosticsPlugin));
        app.finish();
        let schedules = app.sub_app(RenderApp).world().resource::<Schedules>();
        let mut paths = Vec::new();
        for schedule in [schedules.get(ExtractSchedule), schedules.get(Render), schedules.get(Core3d)] {
            paths.extend(schedule.unwrap().graph().systems.iter().map(|(_, system, _)| system.path()));
        }
        let sometimes = SOMETIMES.iter().map(|(part, _)| part);
        let mut gone = UNUSED.iter().chain(NEEDED).chain(sometimes).collect::<Vec<_>>();
        let again = [crate::again::AGAIN, crate::again::REBIND, crate::again::STEPPED].concat();
        // (The interface is drawn by the app, which has a test of its own.)
        gone.extend(again.iter().filter(|part| {
            !["egui", "playlibre::ui_screen", "texture_pieces", "queue_bind_groups"]
                .iter()
                .any(|ui| part.contains(ui))
        }));
        gone.push(&crate::again::NEVER);
        gone.retain(|part| !paths.iter().any(|path| path.contains(**part)));
        assert!(gone.is_empty(), "no systems of {gone:?}");
    }
}
