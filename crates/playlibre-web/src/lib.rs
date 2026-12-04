//! PlayLibre in a web browser: joins a game on one of the Hub's own servers
//! without installing the app.
//!
//! The page (`web/play/` on the website) asks the Hub for a server with
//! `POST /play`, as the app does, then calls [`play`] with a WebSocket
//! address on the Hub that passes the connection on to that server (see
//! `playlibre_hub`'s `web_play`). From there it is the app's own engine:
//! the same world, scripts, physics and drawing, built for WebAssembly and
//! drawn with WebGL 2.
//!
//! The screens drawn over the 3D view are the app's own files, shared with
//! `#[path]` below; they must keep to what this crate provides (`i18n`,
//! `theme`, `MOBILE`). Building it needs a C library for Luau; see
//! `packaging/web/build-player.sh`.
#![cfg(target_arch = "wasm32")]

mod assets;
mod i18n;
mod play;
mod socket;
mod wasi;

#[path = "../../playlibre/src/gui.rs"]
#[allow(dead_code)]
mod gui;
#[path = "../../playlibre/src/images.rs"]
#[allow(dead_code)]
mod images;
#[path = "../../playlibre/src/loading.rs"]
mod loading;
#[path = "../../playlibre/src/render_scale.rs"]
mod render_scale;
#[path = "../../playlibre/src/rich_text.rs"]
mod rich_text;
#[path = "../../playlibre/src/theme.rs"]
#[allow(dead_code)]
mod theme;
#[path = "../../playlibre/src/viewport_frame.rs"]
mod viewport_frame;

use bevy::camera::visibility::RenderLayers;
use bevy::camera::{CameraOutputMode, ClearColorConfig};
use bevy::prelude::*;
use bevy::render::render_resource::BlendState;
use bevy_egui::{EguiGlobalSettings, EguiPlugin, EguiPrimaryContextPass, PrimaryEguiContext};
use playlibre_engine::view::{EnginePlugin, EngineState, GraphicsQuality, RenderPlugin};
use playlibre_instance::InstanceTree;
use wasm_bindgen::prelude::*;

/// The phone and tablet layout isn't used in a browser yet.
const MOBILE: bool = false;

/// Joins the game at `socket_url` (a `wss://` address on the Hub) as
/// `name`, drawing into the page's `<canvas id="game">`. `hub` is where
/// pictures and other files come from; `title` names the game on the
/// loading screen; `chat` says whether this player may chat.
#[wasm_bindgen]
pub fn play(hub: String, socket_url: String, name: String, title: String, chat: bool) -> Result<(), JsValue> {
    std::panic::set_hook(Box::new(|info| web_sys::console::error_1(&info.to_string().into())));
    // First: making the App runs the module's constructors, which Luau
    // needs before anything else (see `wasi`).
    let mut app = App::new();
    assets::start(&hub);
    let socket = socket::Socket::connect(&socket_url).map_err(|e| JsValue::from_str(&e))?;
    let watch = socket.watch();
    let mut engine = EngineState::new(InstanceTree::new());
    let session =
        playlibre_engine::PlaySession::join_over(engine.tree.clone(), Box::new(socket), &title, &name)
            .map_err(|e| JsValue::from_str(&e))?;
    engine.session = Some(session);
    let web = play::Web {
        title: Some(title).filter(|t| !t.is_empty()),
        chat_allowed: chat,
        socket: Some(watch),
        ..Default::default()
    };
    app.add_plugins(DefaultPlugins.set(WindowPlugin {
        primary_window: Some(Window {
            title: "PlayLibre".into(),
            canvas: Some("#game".into()),
            fit_canvas_to_parent: true,
            // Keys like Space and the arrows move the player, not the page.
            prevent_default_event_handling: true,
            ..default()
        }),
        ..default()
    }))
    .add_plugins(EguiPlugin::default())
    .insert_resource(if touch_screen() {
        GraphicsQuality::default().phone()
    } else {
        GraphicsQuality::default()
    })
    .init_resource::<render_scale::RenderScale>()
    .add_systems(
        PostUpdate,
        render_scale::apply
            .before(bevy_egui::EguiPostUpdateSet::EndPass)
            .before(bevy::camera::CameraUpdateSystems),
    )
    .insert_non_send(engine)
    .insert_non_send(web)
    .add_plugins((EnginePlugin, RenderPlugin))
    .add_systems(Startup, setup_ui_camera)
    .add_systems(EguiPrimaryContextPass, play::play_ui)
    .add_systems(Last, forward_log)
    .run();
    Ok(())
}

fn touch_screen() -> bool {
    web_sys::window()
        .and_then(|w| w.match_media("(pointer: coarse)").ok().flatten())
        .is_some_and(|m| m.matches())
}

/// The game's output goes to the browser's console.
fn forward_log(mut engine: NonSendMut<EngineState>) {
    for line in engine.log.drain(..) {
        let text = JsValue::from_str(&line.text);
        match line.level {
            playlibre_engine::LogLevel::Error => web_sys::console::error_1(&text),
            playlibre_engine::LogLevel::Warn => web_sys::console::warn_1(&text),
            _ => web_sys::console::log_1(&text),
        }
    }
}

/// egui draws with its own camera, over the 3D one (as in the app).
fn setup_ui_camera(mut commands: Commands, mut settings: ResMut<EguiGlobalSettings>) {
    settings.auto_create_primary_context = false;
    commands.spawn((
        PrimaryEguiContext,
        Camera2d,
        Msaa::Off,
        RenderLayers::none(),
        Camera {
            order: 1,
            output_mode: CameraOutputMode::Write {
                blend_state: Some(BlendState::ALPHA_BLENDING),
                clear_color: ClearColorConfig::None,
            },
            clear_color: ClearColorConfig::Custom(Color::NONE),
            ..default()
        },
    ));
}
