//! When the screen's UI is drawn in a frame, and what it asks of the rest.
//!
//! The egui plugin draws its UI from inside a system that holds the whole
//! world, so every other thread stands still meanwhile. Here the UI is an
//! ordinary system instead: it runs on the main thread while another one
//! works out which parts the camera and the lights can see (see
//! [`Beside`]). For that it may only read what those read, so what it wants
//! changed (the 3D view's place on the screen, the editing camera, the
//! graphics level) goes into [`UiAsks`] and is done by systems of its own.

use bevy::app::MainScheduleOrder;
use bevy::asset::AssetEvent;
use bevy::camera::visibility::VisibilitySystems;
use bevy::camera::{CameraUpdateSystems, Viewport};
use bevy::ecs::schedule::{ScheduleCleanupPolicy, ScheduleLabel, SingleThreadedExecutor};
use bevy::input::mouse::{AccumulatedMouseMotion, AccumulatedMouseScroll, MouseScrollUnit};
use bevy::prelude::*;
use bevy::window::PrimaryWindow;
use bevy_egui::{
    EguiContext, EguiContextSettings, EguiContexts, EguiFullOutput, EguiGlobalSettings, EguiInput,
    EguiManagedTextures, EguiPostUpdateSet, EguiRenderOutput, PrimaryEguiContext, egui,
};
use playlibre_engine::seen::Beside;
use playlibre_engine::view::{CameraRig, EngineSet, EngineState, GraphicsQuality, InputCapture};
use playlibre_script::{InputChange, UserInput};

use crate::Editor;

/// What the UI wants changed that other systems read while it runs.
#[derive(Resource, Default)]
pub struct UiAsks {
    /// Where on the screen the 3D view goes.
    pub view: Option<Viewport>,
    pub camera: Option<(Transform, CameraRig)>,
    pub quality: Option<GraphicsQuality>,
    /// The mouse, while it is over the game's view.
    pub mouse: Option<Mouse>,
    /// The mouse buttons that went down (or up) in this frame that scripts
    /// were told of before the step.
    pub told: Vec<(UserInput, bool)>,
}

/// Where the UI found the mouse, for [`tell_mouse`].
pub struct Mouse {
    pub on_ui: bool,
    /// Where the game's GUI takes clicks, the view, and what the window's
    /// logical pixels are divided by for these.
    pub taken: Vec<egui::Rect>,
    pub central: egui::Rect,
    pub zoom: f32,
    /// The wheel scrolls something of the game's.
    pub scrolls: bool,
    /// The game's view, and how big a pixel of its GUI is, in the window's
    /// logical pixels.
    pub view: Rect,
    pub gui_px: f32,
    /// The window's cursor is what points.
    pub follows: bool,
}

/// Everything the UI reads and changes.
#[derive(bevy::ecs::system::SystemParam)]
pub struct UiWorld<'w, 's> {
    pub engine: NonSendMut<'w, EngineState>,
    pub editor: NonSendMut<'w, Editor>,
    pub capture: ResMut<'w, InputCapture>,
    pub cameras:
        Query<'w, 's, (&'static Camera, &'static GlobalTransform, &'static Transform, &'static CameraRig)>,
    pub window: Query<'w, 's, &'static Window, With<PrimaryWindow>>,
    pub time: Res<'w, Time>,
    pub touch_input: ResMut<'w, playlibre_engine::devices::VirtualInput>,
    pub screen_touches: ResMut<'w, playlibre_engine::devices::ScreenTouches>,
    pub render_scale: Res<'w, crate::render_scale::RenderScale>,
    pub adapter: Option<Res<'w, bevy::render::renderer::RenderAdapterInfo>>,
    pub quality: Option<Res<'w, GraphicsQuality>>,
    pub captions: Option<Res<'w, playlibre_engine::sounds::Captions>>,
    pub asks: ResMut<'w, UiAsks>,
}

/// What becomes of the UI once it is drawn: its pictures, the pointer, the
/// clipboard and so on, right after PostUpdate and in place.
///
/// The egui plugin has these steps in PostUpdate. Some of them have to have
/// the world to themselves there, so the UI waited for every other thread to
/// be done, and then each step was handed to another thread on its own.
#[derive(ScheduleLabel, Clone, Debug, PartialEq, Eq, Hash)]
struct UiOutput;

/// Call after the egui plugin was added: its steps are moved.
pub fn build(app: &mut App) {
    // Drawing is up to `draw`, and the rest happens in `UiOutput`.
    for set in
        [EguiPostUpdateSet::EndPass, EguiPostUpdateSet::ProcessOutput, EguiPostUpdateSet::PostProcessOutput]
    {
        app.remove_systems_in_set(PostUpdate, set, ScheduleCleanupPolicy::RemoveSystemsOnly)
            .expect("the egui plugin was added first");
    }
    let mut output = Schedule::new(UiOutput);
    output.set_executor(SingleThreadedExecutor::new());
    app.add_schedule(output);
    app.world_mut().resource_mut::<MainScheduleOrder>().insert_after(PostUpdate, UiOutput);

    app.init_resource::<UiAsks>()
        .init_resource::<NewTextures>()
        .init_resource::<Triangles>()
        .configure_sets(PostUpdate, EguiPostUpdateSet::EndPass.before(VisibilitySystems::CheckVisibility))
        .add_systems(PostUpdate, place_view.after(crate::render_scale::apply).before(CameraUpdateSystems))
        .add_systems(Update, tell_mouse.before(EngineSet::Input))
        .add_systems(
            UiOutput,
            (
                draw_again,
                do_asks,
                bevy_egui::output::process_output_system,
                bevy_egui::input::write_egui_wants_input_system,
                bevy_egui::input::process_ime_system.run_if(|s: Res<EguiGlobalSettings>| s.enable_ime),
                hand_over,
                note_textures,
                bevy_egui::update_egui_textures_system,
                announce_textures,
            )
                .chain(),
        );
    if playlibre_engine::seen::add_beside(app) {
        app.add_systems(Beside, draw);
    } else {
        app.add_systems(
            PostUpdate,
            draw.in_set(EguiPostUpdateSet::EndPass).after(VisibilitySystems::CalculateBounds),
        );
    }
    #[cfg(not(any(target_os = "android", target_os = "ios", target_arch = "wasm32")))]
    app.add_systems(UiOutput, bevy_egui::update_accessibility_system.after(announce_textures));
}

/// The context's settings: [`draw`] runs its passes, not the plugin.
pub fn settings() -> EguiContextSettings {
    EguiContextSettings { run_manually: true, ..default() }
}

/// The frame's UI as triangles, for [`hand_over`].
#[derive(Resource, Default)]
struct Triangles(Vec<bevy_egui::EguiPaintJob>, bevy_egui::output::KeptShapes);

/// Tells the game's scripts where the mouse is, how it moved and what it
/// clicked in the world before they run, rather than when the UI is drawn after
/// them. (Clicks on the GUI wait for that.)
#[allow(clippy::too_many_arguments)]
fn tell_mouse(
    mut engine: NonSendMut<EngineState>,
    mut asks: ResMut<UiAsks>,
    buttons: Res<ButtonInput<MouseButton>>,
    mut contexts: EguiContexts,
    motion: Res<AccumulatedMouseMotion>,
    wheel: Res<AccumulatedMouseScroll>,
    window: Query<&Window, With<PrimaryWindow>>,
    cameras: Query<(&Camera, &GlobalTransform), With<CameraRig>>,
) {
    let UiAsks { mouse, told, .. } = &mut *asks;
    told.clear();
    let Some(session) = engine.session.as_mut() else { return };
    let Some(mouse) = mouse else {
        session.set_mouse_delta(0.0, 0.0);
        return;
    };
    if mouse.follows
        && let Some(at) = window.single().ok().and_then(Window::cursor_position)
        && mouse.view.contains(at)
        && let Ok((camera, place)) = cameras.single()
        && let Ok(ray) = camera.viewport_to_world(place, at)
    {
        let v = |v: Vec3| playlibre_instance::Vec3::new(v.x, v.y, v.z);
        session.set_mouse(Some(playlibre_script::MouseRay {
            origin: v(ray.origin),
            direction: v(ray.direction.as_vec3()),
            x: (at.x - mouse.view.min.x) / mouse.gui_px,
            y: (at.y - mouse.view.min.y) / mouse.gui_px,
        }));
    }
    let notches = match wheel.unit {
        MouseScrollUnit::Line => wheel.delta.y,
        MouseScrollUnit::Pixel => wheel.delta.y / 40.0,
    };
    if notches != 0.0 {
        session.input_changed(InputChange::Wheel(notches), mouse.on_ui || mouse.scrolls);
    }
    let (dx, dy) = (motion.delta.x, motion.delta.y);
    if motion.delta != Vec2::ZERO {
        session.input_changed(InputChange::Movement { dx, dy }, mouse.on_ui);
    }
    session.set_mouse_delta(dx, dy);
    if mouse.follows
        && let Some(at) = window.single().ok().and_then(Window::cursor_position)
        && let Ok(ctx) = contexts.ctx_mut()
        && mouse.on_world(ctx, egui::pos2(at.x, at.y) / mouse.zoom)
    {
        for (button, input) in [
            (MouseButton::Left, UserInput::MouseButton1),
            (MouseButton::Right, UserInput::MouseButton2),
            (MouseButton::Middle, UserInput::MouseButton3),
        ] {
            let (down, up) = (buttons.just_pressed(button), buttons.just_released(button));
            if down == up {
                continue;
            }
            session.gui_input(input, down);
            if down {
                session.input_began(input, false);
            } else {
                session.input_ended(input, false);
            }
            told.push((input, down));
        }
    }
}

impl Mouse {
    /// Whether a click there goes through to the world.
    fn on_world(&self, ctx: &egui::Context, at: egui::Pos2) -> bool {
        self.central.contains(at)
            && ctx.layer_id_at(at).is_none_or(|l| l.order == egui::Order::Background)
            && !self.taken.iter().any(|r| r.contains(at))
    }
}

fn draw(
    mut screens: Query<(&mut EguiInput, &mut EguiFullOutput), With<PrimaryEguiContext>>,
    mut contexts: EguiContexts,
    mut focus: ResMut<crate::pad_menu::PadFocus>,
    mut triangles: ResMut<Triangles>,
    mut world: UiWorld,
) -> Result {
    let Ok((mut input, mut output)) = screens.single_mut() else { return Ok(()) };
    let ctx = contexts.ctx_mut()?.clone();
    let mut result = Ok(());
    // More than one pass when the UI finds out late how big something is.
    let mut drawn = ctx.run_ui(input.take(), |_| {
        crate::pad_menu::follow_focus(&ctx, &mut focus);
        result = crate::ui::editor_ui(&ctx, &mut contexts, &mut world);
        crate::emoji::paint(&ctx);
        crate::gui_pieces::check_fonts(&ctx);
    });
    // Made into triangles right here: it's mostly putting ready ones together
    // by now, which takes less time than handing it to another thread does.
    let shapes = std::mem::take(&mut drawn.shapes);
    triangles.0 = triangles.1.paint_jobs(&ctx, shapes, drawn.pixels_per_point);
    output.0 = Some(drawn);
    result
}

/// Gives the triangles to the renderer in place of the ones the egui plugin
/// makes (none: [`draw`] took the shapes), and asks for another frame when
/// the UI wants one, which the plugin only does when it made some.
fn hand_over(
    mut screens: Query<(&mut EguiContext, &mut EguiRenderOutput), With<PrimaryEguiContext>>,
    mut triangles: ResMut<Triangles>,
    mut again: MessageWriter<bevy::window::RequestRedraw>,
) {
    let Ok((mut context, mut output)) = screens.single_mut() else { return };
    output.paint_jobs = std::sync::Arc::new(std::mem::take(&mut triangles.0));
    output.moved.clear();
    if !output.paint_jobs.is_empty() && context.get_mut().has_requested_repaint() {
        again.write(bevy::window::RequestRedraw);
    }
}

/// Puts the 3D view where the UI left room for it.
fn place_view(mut asks: ResMut<UiAsks>, mut cameras: Query<&mut Camera, With<CameraRig>>) {
    let Some(view) = asks.view.take() else { return };
    for mut camera in &mut cameras {
        if !same_place(&camera, &view) {
            camera.viewport = Some(fitted(&camera, &view));
        }
    }
}

fn fitted(camera: &Camera, view: &Viewport) -> Viewport {
    let mut view = view.clone();
    if let Some(size) = camera.physical_target_size() {
        view.clamp_to_size(size);
    }
    view
}

fn same_place(camera: &Camera, view: &Viewport) -> bool {
    let view = fitted(camera, view);
    camera.viewport.as_ref().is_some_and(|old| {
        old.physical_position == view.physical_position && old.physical_size == view.physical_size
    })
}

/// Menus and the editor draw only when something happens, and what the UI
/// asked for shows in the next frame, so that frame has to come.
fn draw_again(
    asks: Res<UiAsks>,
    cameras: Query<&Camera, With<CameraRig>>,
    mut again: MessageWriter<bevy::window::RequestRedraw>,
) {
    let moved = asks.view.as_ref().is_some_and(|view| cameras.iter().any(|c| !same_place(c, view)));
    if moved || asks.camera.is_some() || asks.quality.is_some() {
        again.write(bevy::window::RequestRedraw);
    }
}

fn do_asks(
    mut asks: ResMut<UiAsks>,
    mut cameras: Query<(&mut Transform, &mut CameraRig)>,
    quality: Option<ResMut<GraphicsQuality>>,
) {
    if asks.camera.is_none() && asks.quality.is_none() {
        return;
    }
    if let Some((place, look)) = asks.camera.take()
        && let Ok((mut transform, mut rig)) = cameras.single_mut()
    {
        *transform = place;
        *rig = look;
    }
    if let (Some(new), Some(mut quality)) = (asks.quality.take(), quality) {
        *quality = new;
    }
}

/// The UI's own pictures (its letters, mostly) made this frame.
#[derive(Resource, Default)]
struct NewTextures(Vec<(Entity, u64)>);

fn note_textures(outputs: Query<(Entity, &EguiRenderOutput)>, mut new: ResMut<NewTextures>) {
    for (entity, output) in &outputs {
        for (id, changes) in &output.textures_delta.set {
            // Changed pieces of one are sent on their own.
            if let egui::TextureId::Managed(id) = id
                && changes.iter().any(|c| c.pos.is_none())
            {
                new.0.push((entity, *id));
            }
        }
    }
}

/// The frame's news of changed images went out before the UI was drawn, so
/// the UI's own new pictures are announced here. Otherwise a letter
/// first shown this frame would be blank until the next one.
fn announce_textures(
    mut new: ResMut<NewTextures>,
    textures: Res<EguiManagedTextures>,
    mut news: MessageWriter<AssetEvent<Image>>,
) {
    if new.0.is_empty() {
        return;
    }
    for key in new.0.drain(..) {
        if let Some(texture) = textures.get(&key) {
            news.write(AssetEvent::Modified { id: texture.handle.id() });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app() -> (App, Entity) {
        let mut app = App::new();
        app.init_resource::<UiAsks>().insert_resource(GraphicsQuality::new(false, 6));
        let camera = app.world_mut().spawn((Camera::default(), CameraRig::default())).id();
        (app, camera)
    }

    #[test]
    fn asks_are_done_once() {
        let (mut app, camera) = app();
        app.add_systems(Update, (place_view, do_asks));
        let place = Transform::from_xyz(1.0, 2.0, 3.0);
        let look = CameraRig { distance: 16.0, ..default() };
        *app.world_mut().resource_mut::<UiAsks>() = UiAsks {
            view: Some(Viewport { physical_size: UVec2::new(640, 480), ..default() }),
            camera: Some((place, look)),
            quality: Some(GraphicsQuality::new(false, 3)),
            ..default()
        };
        app.update();
        let world = app.world_mut();
        assert_eq!(world.get::<Transform>(camera), Some(&place));
        assert_eq!(world.get::<CameraRig>(camera).unwrap().distance, 16.0);
        let view = world.get::<Camera>(camera).unwrap().viewport.clone().unwrap();
        assert_eq!(view.physical_size, UVec2::new(640, 480));
        assert_eq!(world.resource::<GraphicsQuality>().level, 3);

        // Moved since: nothing puts it back.
        world.get_mut::<Transform>(camera).unwrap().translation = Vec3::ZERO;
        app.update();
        assert_eq!(app.world().get::<Transform>(camera).unwrap().translation, Vec3::ZERO);
    }

    #[test]
    fn new_letters_show_the_frame_they_are_drawn() {
        let mut app = App::new();
        app.init_resource::<NewTextures>()
            .init_resource::<EguiManagedTextures>()
            .add_message::<AssetEvent<Image>>()
            .add_systems(Update, (note_textures, announce_textures).chain());
        let screen = app.world_mut().spawn(EguiRenderOutput::default()).id();
        let picture = egui::ColorImage::filled([1, 1], egui::Color32::WHITE);
        let handle: Handle<Image> = Handle::default();
        app.world_mut().resource_mut::<EguiManagedTextures>().insert(
            (screen, 0),
            bevy_egui::EguiManagedTexture { handle: handle.clone(), color_image: picture.clone() },
        );
        let delta = egui::epaint::ImageDelta::full(picture, egui::TextureOptions::LINEAR);
        let mut output = EguiRenderOutput::default();
        output.textures_delta.set.entry(egui::TextureId::Managed(0)).or_default().push(delta);
        *app.world_mut().get_mut::<EguiRenderOutput>(screen).unwrap() = output;
        app.update();
        let news = app.world().resource::<Messages<AssetEvent<Image>>>();
        assert!(news.iter_current_update_messages().any(|n| n.is_modified(handle.id())));
    }

    /// Kept triangles between ordinary shapes come out as egui itself would
    /// have made them, in the same order and batches.
    #[test]
    fn joining_matches_what_egui_makes() {
        use crate::gui_pieces::merged;
        use egui::{Color32, Rect, Shape, pos2};
        let ctx = egui::Context::default();
        let _ = ctx.run_ui(egui::RawInput::default(), |_| {});
        let at = |i: usize| Rect::from_min_size(pos2(i as f32 * 7.5, 3.0), egui::vec2(30.0, 20.0));
        let all = Rect::from_min_size(pos2(0.0, 0.0), egui::vec2(500.0, 500.0));
        let shapes: Vec<egui::epaint::ClippedShape> = (0..40)
            .map(|i| {
                let mut mesh = egui::Mesh::with_texture(egui::TextureId::User((i / 9) as u64));
                mesh.add_colored_rect(at(i), Color32::RED);
                let shape = match i % 5 {
                    0 => Shape::rect_filled(at(i), 4.0, Color32::GREEN),
                    1 => Shape::Noop,
                    2 => Shape::circle_filled(at(i).center(), 9.0, Color32::BLUE),
                    3 => Shape::mesh(mesh),
                    _ => Shape::Vec(vec![Shape::mesh(mesh), Shape::rect_filled(at(i), 0.0, Color32::GRAY)]),
                };
                let clip_rect = if i % 11 == 10 { at(i) } else { all };
                egui::epaint::ClippedShape { clip_rect, shape }
            })
            .collect();
        let whole = merged(ctx.tessellate(shapes.clone(), 1.5));
        assert!(whole.len() > 5);
        let plain = |jobs: Vec<bevy_egui::EguiPaintJob>| {
            let joined = jobs.into_iter().map(|job| {
                let bevy_egui::EguiPrimitive::Mesh(placed) = job.primitive else { panic!("not triangles") };
                let primitive = egui::epaint::Primitive::Mesh((*placed.mesh).clone());
                egui::ClippedPrimitive { clip_rect: job.clip_rect, primitive }
            });
            merged(joined.collect())
        };
        assert_eq!(plain(bevy_egui::output::paint_jobs(&ctx, shapes.clone(), 1.5)), whole);

        // The same the next frame, and right again when one shape changed.
        let mut kept = bevy_egui::output::KeptShapes::default();
        for _ in 0..2 {
            assert_eq!(plain(kept.paint_jobs(&ctx, shapes.clone(), 1.5)), whole);
        }
        let mut other = shapes;
        other[20].shape = Shape::rect_filled(at(3), 2.0, Color32::RED);
        other.remove(7);
        for scale in [1.5, 2.0] {
            let whole = merged(ctx.tessellate(other.clone(), scale));
            assert_eq!(plain(kept.paint_jobs(&ctx, other.clone(), scale)), whole);
        }
    }

    /// Text that stays the same is not made into triangles again, and text
    /// that changed is.
    #[test]
    fn text_is_made_into_triangles_once() {
        let ctx = egui::Context::default();
        let mut kept = bevy_egui::output::KeptShapes::default();
        let mut frame = |text: &str| {
            let drawn = ctx.run_ui(egui::RawInput::default(), |_| {
                let painter = ctx.layer_painter(egui::LayerId::background());
                let font = egui::FontId::proportional(20.0);
                painter.text(
                    egui::pos2(40.0, 40.0),
                    egui::Align2::LEFT_TOP,
                    text,
                    font,
                    egui::Color32::WHITE,
                );
            });
            let mut jobs = kept.paint_jobs(&ctx, drawn.shapes, drawn.pixels_per_point);
            let bevy_egui::EguiPrimitive::Mesh(placed) = jobs.pop().unwrap().primitive else { panic!() };
            placed.mesh
        };
        let (_, first) = (frame("Coins: 5"), frame("Coins: 5"));
        assert!(std::sync::Arc::ptr_eq(&first, &frame("Coins: 5")));
        assert_ne!(*first, *frame("Coins: 6"));
    }
}
