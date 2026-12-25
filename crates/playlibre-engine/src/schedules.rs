//! Runs a frame's schedules of many tiny systems on one thread.
//!
//! Handing a system to another thread costs a few microseconds, more than
//! most of the systems in these schedules take. Drawing alone has about 300
//! of them, so spreading them over the threads made each frame longer, and
//! kept those threads from the few big systems that do share their work out.
//! Such systems still use every thread from here.

use bevy::anti_alias::smaa::Smaa;
use bevy::anti_alias::taa::TemporalAntiAliasing;
use bevy::app::{RunFixedMainLoop, TransformGizmoRenderStep};
use bevy::camera::visibility::{NoCpuCulling, VisibilityRange};
use bevy::core_pipeline::oit::OrderIndependentTransparencySettings;
use bevy::core_pipeline::schedule::Core3d;
use bevy::ecs::message::{MessageRegistry, ShouldUpdateMessages};
use bevy::ecs::schedule::ScheduleCleanupPolicy::RemoveSystemsOnly;
use bevy::ecs::schedule::{Schedule, ScheduleLabel, Schedules, SingleThreadedExecutor, Wanted};
use bevy::gizmos::frustum::FrustumGizmoSystems;
use bevy::input::gamepad::{GamepadConnectionEvent, RawGamepadEvent};
use bevy::input::gestures::PinchGesture;
use bevy::input::keyboard::{Key, KeyboardFocusLost, KeyboardInput};
use bevy::input::mouse::{MouseButtonInput, MouseWheel};
use bevy::input::touch::TouchInput;
use bevy::light::{ClusteredDecal, GeneratedEnvironmentMapLight, LightProbe};
use bevy::mesh::morph::MeshMorphWeights;
use bevy::mesh::skinning::SkinnedMesh;
use bevy::pbr::decal::ForwardDecalMaterial;
use bevy::post_process::dof::DepthOfField;
use bevy::prelude::*;
use bevy::render::renderer::RecordInOrder;
use bevy::render::{Extract, ExtractSchedule, MovedOnly, Render, RenderApp};
use bevy::time::run_fixed_main_schedule;

use bevy::window::{ClosingWindow, WindowCloseRequested, WindowClosed, WindowEvent, WindowFocused};

use crate::beat::Beat;
use crate::clouds::CloudMaterial;
use crate::sprites::SpriteMaterial;
use crate::view::{DecalMaterial, GraphicsQuality, Upkeep};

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
    "bevy_pbr::decal::forward::",
    "bevy_pbr::deferred::",
    "bevy_pbr::light_probe::generate::",
    "bevy_pbr::light_probe::gather_light_probes<bevy_light::probe::IrradianceVolume>",
    "bevy_pbr::lightmap::",
    "bevy_pbr::medium::",
    "bevy_pbr::ssr::",
    "bevy_pbr::transmission::",
    "bevy_pbr::volumetric_fog::",
    "bevy_post_process::effect_stack::",
    "bevy_post_process::motion_blur::",
];

/// Finds what lamps cast shadows of.
const LAMP_SHADOWS: &str = "bevy_light::check_point_light_mesh_visibility";

/// Of those, the ones that others count on.
const NEEDED: &[&str] = &["::extract_transmissive_camera_phases"];

/// The same for the main schedules. A `*` stands for anything.
const UNUSED_MAIN: &[&str] = &[
    "bevy_asset::server::publish_asset_server_diagnostics",
    // Only warn about settings that nothing here has.
    "bevy_core_pipeline::core_3d::check_msaa",
    "bevy_core_pipeline::oit::check_msaa",
    "bevy_core_pipeline::tonemapping::check_tonemapping_none",
    // Lines are only drawn in the default group, and never in a fixed step.
    "bevy_gizmos::*AabbGizmoConfigGroup",
    "bevy_gizmos::*FrustumGizmoConfigGroup",
    "bevy_gizmos::*LightGizmoConfigGroup",
    "bevy_gizmos::*SkinnedMeshBoundsGizmoConfigGroup",
    "bevy_gizmos::*bevy_time::fixed::Fixed",
    "bevy_gizmos::aabb::",
    "bevy_gizmos::global::flush_global_gizmos",
    "bevy_gizmos::skinned_mesh_bounds::",
    "bevy_light::atmosphere::",
    "bevy_light::gizmos::",
    "bevy_mesh::components::mark_2d_meshes_as_changed_if_their_assets_changed",
    "bevy_pbr::decal::forward::",
    "bevy_pbr::deferred::",
    "bevy_time::delayed_commands::check_delayed_command_queues",
];

/// What comes out the same as in the last whole frame while things only move
/// (see [`crate::between`]).
const SAME: &[&str] = &[
    "bevy_core_pipeline::core_3d::extract_",
    "bevy_core_pipeline::upscaling::prepare_",
    "bevy_extract::extract_component::extract_components<",
    "bevy_extract::extract_instances::",
    "bevy_extract::extract_resource::extract_resource<",
    "bevy_gizmos_render::",
    "bevy_pbr::cluster::gpu::extract_",
    "bevy_pbr::cluster::gpu::prepare_clustering_pipelines",
    "bevy_pbr::decal::",
    "bevy_pbr::light_probe::",
    "bevy_pbr::material::",
    "bevy_pbr::prepass::check_",
    "bevy_pbr::prepass::queue_",
    "bevy_pbr::prepass::specialize_",
    "bevy_pbr::render::fog::",
    "bevy_pbr::render::gpu_preprocess::prepare_preprocess_",
    "bevy_pbr::render::light::check_",
    "bevy_pbr::render::light::extract_ambient_",
    "bevy_pbr::render::light::extract_shadow_filtering_",
    "bevy_pbr::render::light::queue_",
    "bevy_pbr::render::light::specialize_",
    "bevy_pbr::render::mesh::check_",
    "bevy_pbr::render::mesh::collect_gpu_culled_",
    "bevy_pbr::render::morph::",
    "bevy_pbr::ssao::extract_",
    "bevy_pbr::ssao::prepare_ssao_pipelines",
    "bevy_post_process::bloom::downsampling_pipeline::",
    "bevy_post_process::bloom::upsampling_pipeline::",
    "bevy_post_process::msaa_writeback::prepare_",
    "bevy_render::batching::gpu_preprocessing::batch_",
    "bevy_render::batching::gpu_preprocessing::clear_",
    "bevy_render::batching::gpu_preprocessing::collect_",
    "bevy_render::batching::gpu_preprocessing::delete_",
    "bevy_render::batching::gpu_preprocessing::prepare_",
    "bevy_render::batching::gpu_preprocessing::write_indirect_parameters_build_jobs",
    "bevy_render::batching::sort_binned_",
    "bevy_render::camera::clear_dirty_",
    "bevy_render::camera::expire_",
    "bevy_render::camera::sort_cameras",
    "bevy_render::erased_render_asset::",
    "bevy_render::globals::extract_time",
    "bevy_render::material_bind_groups::",
    "bevy_render::mesh::",
    "bevy_render::render_asset::",
    "bevy_render::render_phase::sort_phase_system<bevy_core_pipeline::core_3d::",
    "bevy_render::render_phase::sort_phase_system<playlibre_engine::",
    "bevy_render::render_resource::pipeline_cache::",
    "bevy_render::storage::",
    "bevy_render::uniform::",
    "bevy_render::view::visibility::",
    "playlibre_engine::colour_filter::prepare_",
    "playlibre_engine::highlights::queue_",
    "playlibre_engine::schedules::",
    "playlibre_engine::sun_rays::prepare_",
];

/// Of those, the ones that have to run in every frame.
const EACH_FRAME: &[&str] =
    &["::Readback,", "::prepare_generated_environment_map_intermediate_", "::shadow_hold::Kept,"];

type When = fn(&World) -> bool;

/// The ones for components that many games never have: they start with the first one.
const ONCE: &[(&str, When)] = &[
    ("bevy_camera::visibility::check_visibility_gpu_culling", ever::<NoCpuCulling>),
    ("bevy_camera::visibility::range::check_visibility_ranges", ever::<VisibilityRange>),
    ("bevy_camera::visibility::update_skinned_mesh_bounds", ever::<SkinnedMesh>),
    ("bevy_light::cluster::add_light_probe_and_decal_aabbs", |world| {
        ever::<LightProbe>(world) || ever::<ClusteredDecal>(world)
    }),
    ("bevy_light::point_light::", ever::<PointLight>),
    ("bevy_light::probe::automatically_add_parallax_correction_components", ever::<LightProbe>),
    ("bevy_light::spot_light::", ever::<SpotLight>),
    ("bevy_pbr::light_probe::generate::", ever::<GeneratedEnvironmentMapLight>),
    ("bevy_pbr::material::check_entities_needing_specialization<*::ForwardDecalMaterialExt>", |world| {
        ever::<MeshMaterial3d<ForwardDecalMaterial<StandardMaterial>>>(world)
    }),
    (
        "bevy_pbr::material::check_entities_needing_specialization<*::DecalDepth>",
        ever::<MeshMaterial3d<DecalMaterial>>,
    ),
    (
        "bevy_pbr::material::check_entities_needing_specialization<*::Placed>",
        ever::<MeshMaterial3d<SpriteMaterial>>,
    ),
    (
        "bevy_pbr::material::check_entities_needing_specialization<*::CloudMaterial>",
        ever::<MeshMaterial3d<CloudMaterial>>,
    ),
    ("bevy_pbr::render::morph::no_automatic_morph_batching", ever::<MeshMorphWeights>),
    ("bevy_pbr::render::skin::no_automatic_skin_batching", ever::<SkinnedMesh>),
];

/// The ones that only pass on messages. (Some also tidy up in the frame after, when the messages
/// may be gone already.)
const WAITING: &[(&str, When)] = &[
    ("bevy_egui::input::write_file_dnd_messages_system", waiting::<FileDragAndDrop>),
    ("bevy_egui::input::write_ime_messages_system", waiting::<Ime>),
    ("bevy_egui::input::write_keyboard_input_messages_system", waiting::<KeyboardInput>),
    ("bevy_egui::input::write_modifiers_keys_state_system", |world| {
        waiting::<KeyboardInput>(world) || waiting::<KeyboardFocusLost>(world)
    }),
    ("bevy_egui::input::write_mouse_wheel_messages_system", waiting::<MouseWheel>),
    ("bevy_egui::input::write_non_window_pointer_moved_messages_system", waiting::<CursorMoved>),
    ("bevy_egui::input::write_non_window_touch_messages_system", waiting::<TouchInput>),
    ("bevy_egui::input::write_pinch_gesture_messages_system", waiting::<PinchGesture>),
    ("bevy_egui::input::write_pointer_moved_and_button_messages_system", waiting::<WindowEvent>),
    ("bevy_egui::input::write_window_touch_messages_system", waiting::<TouchInput>),
    ("bevy_gilrs::gilrs_system::gilrs_event_system", pads_or_due),
    ("bevy_gilrs::rumble::play_gilrs_rumble", pads_or_due),
    ("bevy_input::gamepad::gamepad_connection_system", waiting::<GamepadConnectionEvent>),
    ("bevy_input::gamepad::gamepad_event_processing_system", |world| {
        waiting::<RawGamepadEvent>(world) || any::<Gamepad>(world)
    }),
    ("bevy_input::keyboard::keyboard_input_system", |world| {
        waiting::<KeyboardInput>(world)
            || waiting::<KeyboardFocusLost>(world)
            || just::<KeyCode>(world)
            || just::<Key>(world)
    }),
    ("bevy_input::mouse::mouse_button_input_system", |world| {
        waiting::<MouseButtonInput>(world) || just::<MouseButton>(world)
    }),
    ("bevy_input::touch::touch_screen_input_system", |world| {
        waiting::<TouchInput>(world)
            || world.get_resource::<Touches>().is_none_or(|touches| {
                touches.any_just_pressed() || touches.any_just_released() || touches.any_just_canceled()
            })
    }),
    ("bevy_mesh::components::mark_3d_meshes_as_changed_if_their_assets_changed", waiting::<AssetEvent<Mesh>>),
    ("bevy_window::system::close_when_requested", |world| {
        waiting::<WindowCloseRequested>(world) || any::<ClosingWindow>(world)
    }),
    ("bevy_winit::accessibility::window_closed", waiting::<WindowClosed>),
    ("bevy_winit::system::check_keyboard_focus_lost", waiting::<WindowFocused>),
];

/// The ones that needn't look in every frame (see [`Beat`]).
const NOW_AND_THEN: &[&str] = &[
    // Files that were loaded, and what nothing uses any more.
    "bevy_app::task_pool_plugin::tick_global_task_pools",
    "bevy_app::terminal_ctrl_c_handler::",
    "bevy_asset::assets::Assets<*>::track_assets",
    "bevy_asset::server::handle_internal_asset_events",
    "bevy_ecs::system::system_registry::despawn_unused_registered_systems",
    "bevy_render::diagnostic::internal::sync_diagnostics",
    "bevy_window::system::exit_on_all_closed",
    "bevy_winit::accessibility::poll_receivers",
];

/// Whether there has ever been one of a component.
fn ever<C: Component>(world: &World) -> bool {
    let kinds = world.archetypes().component_index();
    world.components().component_id::<C>().is_some_and(|id| kinds.contains_key(&id))
}

/// Whether there is one of a component.
fn any<C: Component>(world: &World) -> bool {
    let Some(id) = world.components().component_id::<C>() else { return false };
    let archetypes = world.archetypes();
    let mut with = archetypes.component_index().get(&id).into_iter().flat_map(|kinds| kinds.keys());
    with.any(|kind| archetypes.get(*kind).is_some_and(|kind| !kind.is_empty()))
}

/// Whether there are messages of a kind. (They are kept for a while after they were read.)
fn waiting<M: Message>(world: &World) -> bool {
    world.get_resource::<Messages<M>>().is_none_or(|messages| !messages.is_empty())
}

/// Whether a key was just pressed or let go, which is only so for a frame.
fn just<K: Clone + Eq + std::hash::Hash + Send + Sync + 'static>(world: &World) -> bool {
    world.get_resource::<ButtonInput<K>>().is_none_or(|keys| {
        keys.get_just_pressed().next().is_some() || keys.get_just_released().next().is_some()
    })
}

fn due(world: &World) -> bool {
    world.get_resource::<Beat>().is_none_or(Beat::due)
}

/// (Without a controller this only looks for one that was just plugged in.)
fn pads_or_due(world: &World) -> bool {
    due(world) || any::<Gamepad>(world)
}

/// Whether a path has all the pieces between the `*`s, in that order.
fn fits(path: &str, pattern: &str) -> bool {
    let mut rest = path;
    pattern.split('*').all(|piece| match rest.find(piece) {
        Some(at) => {
            rest = &rest[at + piece.len()..];
            true
        }
        None => false,
    })
}

fn choose_main(path: &'static str) -> Wanted {
    let has = |patterns: &[&str]| patterns.iter().any(|pattern| fits(path, pattern));
    let find = |list: &[(&str, When)]| list.iter().find(|(part, _)| fits(path, part)).map(|(_, when)| *when);
    #[cfg(any(not(target_arch = "wasm32"), target_feature = "atomics"))]
    if crate::overlap::waits(path) {
        return Wanted::While(crate::overlap::finished);
    }
    if has(UNUSED_MAIN) {
        Wanted::No
    } else if path == LAMP_SHADOWS {
        Wanted::While(lamps_cast_shadows)
    } else if has(NOW_AND_THEN) {
        Wanted::While(due)
    } else if let Some(when) = find(ONCE) {
        Wanted::Once(when)
    } else {
        find(WAITING).map_or(Wanted::Yes, Wanted::While)
    }
}

/// The ones for what only some graphics levels or games have on.
const SOMETIMES: &[(&str, When)] = &[
    ("bevy_anti_alias::taa::", |world| InUse::any(world, |n| n.taa)),
    ("bevy_anti_alias::smaa::", |world| InUse::any(world, |n| n.smaa)),
    ("bevy_core_pipeline::oit::", |world| InUse::any(world, |n| n.oit)),
    ("bevy_post_process::dof::", |world| InUse::any(world, |n| n.dof)),
];

fn moved_only_leaves_out(path: &str) -> bool {
    let has = |parts: &[&str]| parts.iter().any(|part| path.contains(part));
    (!has(UNUSED) || has(NEEDED)) && SAME.iter().any(|part| path.starts_with(part)) && !has(EACH_FRAME)
}

fn choose(path: &'static str) -> Wanted {
    let has = |parts: &[&str]| parts.iter().any(|part| path.contains(part));
    if has(UNUSED) && !has(NEEDED) {
        return Wanted::No;
    }
    if moved_only_leaves_out(path) {
        return Wanted::While(|world| !MovedOnly::is(world));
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
    if moved_only_leaves_out(path) {
        return Wanted::While(|world| !again::same(world) && !MovedOnly::is(world));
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

fn lamps_cast_shadows(world: &World) -> bool {
    world.get_resource::<GraphicsQuality>().is_none_or(|q| q.light_shadows() > 0)
}

fn on_one_thread(app: &mut SubApp, label: impl ScheduleLabel) {
    app.edit_schedule(label, |schedule: &mut Schedule| {
        let executor = SingleThreadedExecutor::choosing(choose_main);
        #[cfg(any(not(target_arch = "wasm32"), target_feature = "atomics"))]
        let executor = executor.holding(crate::overlap::holds);
        schedule.set_executor(executor);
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
    on_one_thread(main, Upkeep);
    on_one_thread(main, PreUpdate);
    // No scenes are ever spawned, and nothing runs at Bevy's fixed rate.
    main.edit_schedule(SpawnScene, |schedule| {
        schedule.set_executor(SingleThreadedExecutor::choosing(|_| Wanted::No));
    });
    let _ = main.remove_systems_in_set(RunFixedMainLoop, run_fixed_main_schedule, RemoveSystemsOnly);
    // (Messages would wait for it before they are dropped.)
    if let Some(mut messages) = main.world_mut().get_resource_mut::<MessageRegistry>() {
        messages.should_update = ShouldUpdateMessages::Always;
    }
    on_one_thread(main, Last);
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
    #[cfg(not(any(target_arch = "wasm32", target_os = "android", target_os = "ios")))]
    app.init_resource::<bevy::render::renderer::HoldBack>();
}

#[cfg(test)]
mod tests {
    use bevy::app::RunFixedMainLoop;
    use bevy::core_pipeline::schedule::Core3d;
    use bevy::ecs::schedule::ScheduleLabel;
    use bevy::prelude::*;
    use bevy::render::diagnostic::RenderDiagnosticsPlugin;
    use bevy::render::{ExtractSchedule, Render, RenderApp};
    use bevy::window::ExitCondition;
    use playlibre_instance::InstanceTree;

    use super::{
        EACH_FRAME, LAMP_SHADOWS, NEEDED, NOW_AND_THEN, ONCE, SAME, SOMETIMES, UNUSED, UNUSED_MAIN, WAITING,
        fits, on_one_thread,
    };
    use crate::beat::Beat;
    use crate::view::{EnginePlugin, EngineState, RenderPlugin, Upkeep};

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
                    exit_condition: ExitCondition::OnAllClosed,
                    ..default()
                }),
        )
        .insert_non_send(EngineState::new(InstanceTree::new()));
        // (As the app does. One system for it is only there with a core to spare.)
        let mut beside = Schedule::new(crate::seen::Beside);
        beside.set_executor(bevy::ecs::schedule::MultiThreadedExecutor::new());
        app.add_schedule(beside);
        app.add_plugins((EnginePlugin, RenderPlugin, RenderDiagnosticsPlugin));
        app.finish();
        assert!(
            app.get_schedule(RunFixedMainLoop)
                .unwrap()
                .graph()
                .systems
                .iter()
                .all(|(_, system, _)| { !system.path().contains("run_fixed_main_schedule") })
        );
        app.world_mut().write_message(AppExit::Success);
        app.world_mut().run_schedule(First);
        app.world_mut().run_schedule(First);
        assert!(app.world().resource::<Messages<AppExit>>().is_empty());
        let schedules = app.sub_app(RenderApp).world().resource::<Schedules>();
        let mut paths = Vec::new();
        for schedule in [schedules.get(ExtractSchedule), schedules.get(Render), schedules.get(Core3d)] {
            paths.extend(schedule.unwrap().graph().systems.iter().map(|(_, system, _)| system.path()));
        }
        let sometimes = SOMETIMES.iter().map(|(part, _)| part);
        let same = SAME.iter().filter(|part| !paths.iter().any(|path| path.starts_with(**part)));
        assert_eq!(same.collect::<Vec<_>>(), Vec::<&&str>::new());
        for schedule in app.world().resource::<Schedules>().iter().map(|(_, s)| s) {
            paths.extend(schedule.graph().systems.iter().map(|(_, system, _)| system.path()));
        }
        let mut gone = UNUSED.iter().chain(NEEDED).chain(EACH_FRAME).chain(sometimes).collect::<Vec<_>>();
        let again = [crate::again::AGAIN, crate::again::REBIND, crate::again::STEPPED].concat();
        // (The interface is drawn by the app, which has a test of its own.)
        gone.extend(again.iter().filter(|part| {
            !["egui", "playlibre::ui_screen", "texture_pieces", "queue_bind_groups", "playlibre_tests::"]
                .iter()
                .any(|ui| part.contains(ui))
        }));
        gone.push(&crate::again::NEVER);
        gone.retain(|part| !paths.iter().any(|path| path.contains(**part)));
        assert!(gone.is_empty(), "no systems of {gone:?}");

        let mut paths = Vec::new();
        let labels = [
            First.intern(),
            PreUpdate.intern(),
            RunFixedMainLoop.intern(),
            Update.intern(),
            PostUpdate.intern(),
            Last.intern(),
        ];
        for label in labels {
            app.world_mut().schedule_scope(label, |world, schedule| {
                schedule.initialize(world).unwrap();
                paths.extend(schedule.systems().unwrap().map(|(_, system)| system.path()));
            });
        }
        assert!(paths.contains(&LAMP_SHADOWS));
        let when = ONCE.iter().chain(WAITING).map(|(part, _)| part);
        let mut gone = UNUSED_MAIN.iter().chain(NOW_AND_THEN).chain(when).collect::<Vec<_>>();
        gone.retain(|part| !paths.iter().any(|path| fits(path, part)) && !in_vendored(part));
        assert!(gone.is_empty(), "no systems of {gone:?}");
        let mut gone = crate::overlap::named().collect::<Vec<_>>();
        gone.retain(|name| !paths.contains(name));
        assert!(gone.is_empty(), "no systems of {gone:?}");
    }

    /// Whether there is such a system in the crates that only the app adds.
    fn in_vendored(path: &str) -> bool {
        let mut pieces = path.split("::");
        let (Some(name @ ("bevy_egui" | "bevy_winit")), Some(module), Some(system)) =
            (pieces.next(), pieces.next(), pieces.next())
        else {
            return false;
        };
        let source = format!("{}/../../vendor/{name}/src/{module}.rs", env!("CARGO_MANIFEST_DIR"));
        std::fs::read_to_string(source).unwrap().contains(&format!("fn {system}("))
    }

    #[test]
    fn stars_stand_for_anything() {
        assert!(fits("a::assets::Assets<b::Mesh>::track_assets", "Assets<*>::track_assets"));
        assert!(!fits("a::assets::Assets<b::Mesh>::clear", "Assets<*>::track_assets"));
        assert!(!fits("a::track<b>", "<*track"));
    }

    fn app_with_input() -> App {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::input::InputPlugin)).init_resource::<Beat>();
        on_one_thread(app.main_mut(), PreUpdate);
        app.update();
        app
    }

    /// The systems for input rest while there is none, but a key is only just pressed for a frame.
    #[test]
    fn a_press_lasts_one_frame() {
        use bevy::input::{ButtonState, mouse::MouseButtonInput, touch::TouchPhase};
        let mut app = app_with_input();
        let window = Entity::PLACEHOLDER;
        for (state, phase) in
            [(ButtonState::Pressed, TouchPhase::Started), (ButtonState::Released, TouchPhase::Ended)]
        {
            let world = app.world_mut();
            world.write_message(MouseButtonInput { button: MouseButton::Left, state, window });
            world.write_message(TouchInput { phase, position: Vec2::ONE, window, force: None, id: 1 });
            let just = |app: &App| {
                let mouse = app.world().resource::<ButtonInput<MouseButton>>();
                let touches = app.world().resource::<Touches>();
                match state {
                    ButtonState::Pressed => {
                        (mouse.just_pressed(MouseButton::Left), touches.any_just_pressed())
                    }
                    ButtonState::Released => {
                        (mouse.just_released(MouseButton::Left), touches.any_just_released())
                    }
                }
            };
            app.update();
            assert_eq!(just(&app), (true, true));
            // (Long before the next one, the messages are gone as well.)
            app.world_mut().resource_mut::<Messages<MouseButtonInput>>().clear();
            app.world_mut().resource_mut::<Messages<TouchInput>>().clear();
            app.update();
            assert_eq!(just(&app), (false, false));
        }
    }

    /// 1000 frames a second for a second.
    #[test]
    fn upkeep_runs_sixty_times_a_second() {
        #[derive(Resource, Default)]
        struct Ran(u32);
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
                std::time::Duration::from_millis(1),
            ))
            .insert_non_send(EngineState::new(InstanceTree::new()))
            .add_plugins(EnginePlugin)
            .init_resource::<Ran>()
            .add_systems(Upkeep, |mut ran: ResMut<Ran>| ran.0 += 1);
        (0..1000).for_each(|_| app.update());
        let ran = app.world().resource::<Ran>().0;
        assert!((58..=62).contains(&ran), "{ran}");
    }
}
