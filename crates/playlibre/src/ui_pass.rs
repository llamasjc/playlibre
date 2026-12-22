//! When the screen's UI is drawn in a frame, and what it asks of the rest.
//!
//! The egui plugin draws its UI from inside a system that holds the whole
//! world, so every other thread stands still meanwhile. Here the UI is an
//! ordinary system instead: it runs on the main thread while the other
//! threads work out which parts the camera and the lights can see. For
//! that it may only read what those read, so what it wants changed (the
//! 3D view's place on the screen, the editing camera, the graphics level)
//! goes into [`UiAsks`] and is done by systems of its own.

use bevy::asset::AssetEvent;
use bevy::camera::visibility::VisibilitySystems;
use bevy::camera::{CameraUpdateSystems, Viewport};
use bevy::prelude::*;
use bevy::window::PrimaryWindow;
use bevy_egui::{
    EguiContextSettings, EguiContexts, EguiFullOutput, EguiInput, EguiManagedTextures, EguiPostUpdateSet,
    EguiRenderOutput, PrimaryEguiContext, egui,
};
use playlibre_engine::view::{CameraRig, EngineState, GraphicsQuality, InputCapture};

use crate::Editor;

/// What the UI wants changed that other systems read while it runs.
#[derive(Resource, Default)]
pub struct UiAsks {
    /// Where on the screen the 3D view goes.
    pub view: Option<Viewport>,
    pub camera: Option<(Transform, CameraRig)>,
    pub quality: Option<GraphicsQuality>,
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
    pub motion: Res<'w, bevy::input::mouse::AccumulatedMouseMotion>,
    pub wheel: Res<'w, bevy::input::mouse::AccumulatedMouseScroll>,
    pub asks: ResMut<'w, UiAsks>,
}

pub fn build(app: &mut App) {
    app.init_resource::<UiAsks>()
        .configure_sets(PostUpdate, EguiPostUpdateSet::EndPass.after(VisibilitySystems::CalculateBounds))
        .add_systems(
            PostUpdate,
            (
                place_view.after(crate::render_scale::apply).before(CameraUpdateSystems),
                draw.in_set(EguiPostUpdateSet::EndPass),
                (draw_again, do_asks)
                    .chain()
                    .after(EguiPostUpdateSet::EndPass)
                    .before(EguiPostUpdateSet::ProcessOutput),
                note_textures
                    .after(EguiPostUpdateSet::ProcessOutput)
                    .before(EguiPostUpdateSet::PostProcessOutput),
                announce_textures.after(EguiPostUpdateSet::PostProcessOutput),
            ),
        )
        .init_resource::<NewTextures>();
}

/// The context's settings: [`draw`] runs its passes, not the plugin.
pub fn settings() -> EguiContextSettings {
    EguiContextSettings { run_manually: true, ..default() }
}

fn draw(
    mut screens: Query<(&mut EguiInput, &mut EguiFullOutput), With<PrimaryEguiContext>>,
    mut contexts: EguiContexts,
    mut focus: ResMut<crate::pad_menu::PadFocus>,
    mut world: UiWorld,
) -> Result {
    let Ok((mut input, mut output)) = screens.single_mut() else { return Ok(()) };
    let ctx = contexts.ctx_mut()?.clone();
    let mut result = Ok(());
    // More than one pass when the UI finds out late how big something is.
    let drawn = ctx.run_ui(input.take(), |_| {
        crate::pad_menu::follow_focus(&ctx, &mut focus);
        result = crate::ui::editor_ui(&ctx, &mut contexts, &mut world);
        crate::emoji::paint(&ctx);
    });
    output.0 = Some(drawn);
    result
}

/// Puts the 3D view where the UI left room for it.
fn place_view(mut asks: ResMut<UiAsks>, mut cameras: Query<&mut Camera, With<CameraRig>>) {
    let Some(view) = asks.view.take() else { return };
    for mut camera in &mut cameras {
        if !same_place(&camera, &view) {
            camera.viewport = Some(view.clone());
        }
    }
}

fn same_place(camera: &Camera, view: &Viewport) -> bool {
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

/// The UI's own pictures (its letters, mostly) that changed this frame.
#[derive(Resource, Default)]
struct NewTextures(Vec<(Entity, u64)>);

fn note_textures(outputs: Query<(Entity, &EguiRenderOutput)>, mut new: ResMut<NewTextures>) {
    for (entity, output) in &outputs {
        for id in output.textures_delta.set.keys() {
            if let egui::TextureId::Managed(id) = id {
                new.0.push((entity, *id));
            }
        }
    }
}

/// The frame's news of changed images went out before the UI was drawn, so
/// the UI's own changed pictures are announced here. Otherwise a letter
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
}
