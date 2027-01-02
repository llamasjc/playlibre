//! PlayLibre in a web browser: joins a game on one of the Hub's own servers
//! without installing the app.
//!
//! The page (`web/play/` on the website) asks the Hub for a server with
//! `POST /play`, as the app does, then calls [`play`] with a WebSocket
//! address on the Hub that passes the connection on to that server (see
//! `playlibre_hub`'s `web_play`). From there it is the app's own engine:
//! the same world, scripts, physics and drawing, built for WebAssembly and
//! drawn with WebGPU, or WebGL 2 where a browser has no WebGPU.
//!
//! The screens drawn over the 3D view are the app's own files, shared with
//! `#[path]` below; they must keep to what this crate provides (`i18n`,
//! `theme`, `MOBILE`). Building it needs a C library for Luau; see
//! `packaging/web/build-player.sh`.
#![cfg(target_arch = "wasm32")]

mod alloc;
mod assets;
#[path = "../../playlibre/src/emoji.rs"]
mod emoji;
mod fit;
#[cfg(not(feature = "webgpu"))]
mod gpu_time;
mod i18n;
mod lock;
mod memory;
mod play;
mod power;
mod report;
mod socket;
#[cfg(target_feature = "atomics")]
mod threads;
mod wake;
mod warm;
mod wasi;
mod worker;

#[path = "../../playlibre/src/game_menu.rs"]
mod game_menu;
#[path = "../../playlibre/src/gui.rs"]
#[allow(dead_code)]
mod gui;
#[path = "../../playlibre/src/gui_pieces.rs"]
mod gui_pieces;
#[path = "../../playlibre/src/images.rs"]
#[allow(dead_code)]
mod images;
#[path = "../../playlibre/src/kept_gui.rs"]
mod kept_gui;
#[path = "../../playlibre/src/loading.rs"]
mod loading;
#[path = "../../playlibre/src/render_scale.rs"]
mod render_scale;
#[path = "../../playlibre/src/rich_text.rs"]
mod rich_text;
#[path = "../../playlibre-hub/src/strict.rs"]
mod strict;
#[path = "../../playlibre/src/theme.rs"]
#[allow(dead_code)]
mod theme;
#[path = "../../playlibre/src/touch.rs"]
mod touch;
#[path = "../../playlibre/src/ui_screen.rs"]
mod ui_screen;
#[path = "../../playlibre/src/video_frame.rs"]
mod video_frame;
#[path = "../../playlibre/src/viewport_frame.rs"]
mod viewport_frame;

use std::sync::atomic::{AtomicBool, Ordering};

use bevy::app::PanicHandlerPlugin;
use bevy::camera::visibility::RenderLayers;
use bevy::camera::{CameraOutputMode, ClearColorConfig};
use bevy::prelude::*;
use bevy::render::error_handler::{RenderError, RenderErrorHandler, RenderErrorPolicy};
use bevy::render::render_asset::RenderAssetBytesPerFrame;
use bevy::render::render_resource::BlendState;
use bevy::render::renderer::RenderAdapterInfo;
use bevy_egui::{EguiGlobalSettings, EguiPlugin, EguiPrimaryContextPass, PrimaryEguiContext};
use playlibre_engine::view::{
    EnginePlugin, EngineState, GraphicsQuality, RenderPlugin, Upkeep, low_end_adapter, low_end_card,
    slow_card,
};
use playlibre_instance::InstanceTree;
use wasm_bindgen::prelude::*;

pub(crate) const VERSION: &str = match option_env!("PLAYLIBRE_VERSION") {
    Some(v) => v,
    None => env!("CARGO_PKG_VERSION"),
};

static OUT_OF_MEMORY: AtomicBool = AtomicBool::new(false);

pub(crate) fn out_of_memory(size: usize) {
    if !OUT_OF_MEMORY.swap(true, Ordering::Relaxed) {
        let text = format!("Out of memory ({} MB more asked for)", size.div_ceil(1 << 20));
        report_crash(&text);
        report::out_of_memory(&text);
    }
}

/// The phone and tablet layout isn't used in a browser yet.
const MOBILE: bool = false;

const UPLOAD_PER_FRAME: usize = 8 << 20;

fn report_crash(text: &str) {
    let Some(window) = web_sys::window() else { return };
    let Ok(send) = js_sys::Reflect::get(&window, &"playlibreCrash".into()) else { return };
    if let Some(send) = send.dyn_ref::<js_sys::Function>() {
        let _ = send.call2(&JsValue::NULL, &text.into(), &VERSION.into());
    }
}

/// Starts the engine as `name`, drawing into the page's `<canvas id="game">`,
/// and waits for [`join`]. `hub` is where pictures and other files come
/// from; `title` names the game on the loading screen; `chat` is the
/// account's chat level (`standard`, `strict`, or empty for none); `look` is
/// the account's avatar as JSON (empty for a guest).
#[wasm_bindgen]
pub fn play(hub: String, name: String, title: String, chat: String, look: String) -> Result<(), JsValue> {
    std::panic::set_hook(Box::new(|info| {
        let text = info.to_string();
        web_sys::console::error_1(&text.as_str().into());
        #[cfg(target_feature = "atomics")]
        let text = {
            if web_sys::window().is_none() {
                return threads::thread_stopped(text);
            }
            threads::stopped().unwrap_or(text)
        };
        report_crash(&text);
        report::crashed(&text);
    }));
    wasi::setup();
    #[cfg(target_feature = "atomics")]
    if threads::setup() {
        playlibre_engine::aside::set_setup(gui::share_text_context);
    }
    #[cfg(not(target_feature = "atomics"))]
    worker::setup();
    let mut app = App::new();
    assets::start(&hub);
    let engine = EngineState::new(InstanceTree::new());
    let web = play::Web {
        title: Some(title.clone()).filter(|t| !t.is_empty()),
        chat: play::ChatLevel::from(chat.as_str()),
        look: playlibre_instance::serde_json::from_str(&look)
            .ok()
            .filter(|json: &playlibre_instance::serde_json::Value| json.is_object())
            .map(|json| playlibre_engine::character::look_of(&json, &name)),
        join: Some((title, name)),
        ..Default::default()
    };
    app.add_plugins(
        DefaultPlugins
            .set(WindowPlugin {
                primary_window: Some(Window {
                    title: "PlayLibre".into(),
                    canvas: Some("#game".into()),
                    fit_canvas_to_parent: true,
                    // Keys like Space and the arrows move the player, not the page.
                    prevent_default_event_handling: true,
                    visible: false,
                    ..default()
                }),
                ..default()
            })
            .disable::<bevy::audio::AudioPlugin>()
            .disable::<PanicHandlerPlugin>(),
    );
    #[cfg(target_feature = "atomics")]
    app.add_plugins(bevy::render::drawn_here::DrawHerePlugin);
    app.insert_resource(RenderErrorHandler(render_failed));
    app.insert_resource(RenderAssetBytesPerFrame::new(UPLOAD_PER_FRAME));
    wake::setup(&mut app);
    power::setup(&mut app);
    kept_gui::add(&mut app);
    load_volume();
    app.add_plugins(EguiPlugin::default())
        .insert_resource(load_graphics())
        .init_resource::<render_scale::RenderScale>()
        .add_systems(
            PostUpdate,
            render_scale::apply
                .before(bevy_egui::EguiPostUpdateSet::EndPass)
                .before(bevy::camera::CameraUpdateSystems),
        )
        .insert_non_send(engine)
        .insert_non_send(web)
        .add_plugins((EnginePlugin, RenderPlugin, wake::PacePlugin))
        .add_systems(Startup, setup_ui_camera)
        .add_systems(Update, (check_card, fit::adapt, memory::watch))
        .add_systems(PreUpdate, play::trackpad.after(bevy::input::InputSystems))
        .add_systems(EguiPrimaryContextPass, (play::play_ui, draw_emoji, check_fonts).chain())
        .add_systems(EguiPrimaryContextPass, lock::watch.after(play::play_ui))
        // Before the frame's news of changed images goes out, or letters
        // first shown in a frame would be blank until the next one.
        .configure_sets(
            PostUpdate,
            bevy_egui::EguiPostUpdateSet::PostProcessOutput.before(bevy::asset::AssetEventSystems),
        )
        .add_systems(Update, game_menu::apply_access)
        .add_systems(Upkeep, forward_log);
    #[cfg(target_feature = "atomics")]
    if playlibre_engine::seen::add_beside(&mut app) {
        app.configure_sets(
            PostUpdate,
            bevy_egui::EguiPostUpdateSet::EndPass
                .before(bevy::camera::visibility::VisibilitySystems::CheckVisibility),
        );
    }
    ui_screen::build(&mut app);
    app.run();
    Ok(())
}

/// Joins the game at `socket_url`, a `wss://` address on the Hub.
#[wasm_bindgen]
pub fn join(socket_url: String) {
    play::join_when_ready(socket_url);
}

fn render_failed(error: &RenderError, _: &mut World, _: &mut World) -> RenderErrorPolicy {
    if !RENDER_FAILED.swap(true, Ordering::Relaxed) {
        let text = format!("{:?}: {}", error.ty, error.description);
        report_crash(&text);
        report::graphics_lost(&text);
    }
    RenderErrorPolicy::StopRendering
}

static RENDER_FAILED: AtomicBool = AtomicBool::new(false);

const GRAPHICS: &str = "playlibre.graphics";

fn storage() -> Option<web_sys::Storage> {
    web_sys::window()?.local_storage().ok()?
}

fn load_graphics() -> GraphicsQuality {
    let saved = storage().and_then(|s| s.get_item(GRAPHICS).ok().flatten());
    let quality = match saved.and_then(|text| text.trim().parse::<u8>().ok()) {
        Some(level) => GraphicsQuality::new(false, level),
        None => GraphicsQuality::default(),
    };
    if touch_screen() { quality.phone().browser() } else { quality.browser() }
}

fn check_card(
    card: Option<Res<RenderAdapterInfo>>,
    mut quality: ResMut<GraphicsQuality>,
    mut done: Local<bool>,
) {
    let Some(card) = card.filter(|_| !*done) else { return };
    *done = true;
    let adapter = web_sys::window()
        .and_then(|w| js_sys::Reflect::get(&w, &"playlibreCard".into()).ok())
        .and_then(|v| v.as_string())
        .unwrap_or_default();
    let (vendor, architecture) = adapter.split_once(' ').unwrap_or((&adapter, ""));
    let chromebook =
        web_sys::window().and_then(|w| w.navigator().user_agent().ok()).is_some_and(|ua| ua.contains("CrOS"));
    let kind = format!("{:?}", card.device_type);
    let unnamed = card.name.is_empty();
    let low_adapter = unnamed && low_end_adapter(vendor, architecture, chromebook);
    let slow = chromebook
        || slow_card(&card.name, kind == "IntegratedGpu")
        || unnamed && vendor == "intel"
        || low_adapter;
    if kind == "Cpu" {
        quality.software();
    } else if slow && !quality.is_phone() {
        quality.weak_card();
        if low_adapter || low_end_card(&card.name) || chromebook && !unnamed && !slow_card(&card.name, false)
        {
            quality.low_end();
        }
    }
}

const ACCESS: &str = "playlibre.access";

thread_local! {
    static SAVED_ACCESS: std::cell::Cell<Option<game_menu::Access>> = const { std::cell::Cell::new(None) };
}

pub(crate) fn access() -> game_menu::Access {
    if let Some(access) = SAVED_ACCESS.get() {
        return access;
    }
    let saved = storage().and_then(|s| s.get_item(ACCESS).ok().flatten()).unwrap_or_default();
    let access = game_menu::Access { scale: 1.0, ..game_menu::Access::from_text(&saved) };
    SAVED_ACCESS.set(Some(access));
    access
}

pub(crate) fn save_access(access: game_menu::Access) {
    SAVED_ACCESS.set(Some(game_menu::Access { scale: 1.0, ..access }));
    if let Some(storage) = storage() {
        let _ = storage.set_item(ACCESS, &access.to_text());
    }
}

const VOLUME: &str = "playlibre.volume";

fn load_volume() {
    let saved = storage().and_then(|s| s.get_item(VOLUME).ok().flatten());
    if let Some(v) = saved.and_then(|t| t.trim().parse().ok()) {
        playlibre_engine::sounds::set_volume(v);
    }
}

pub(crate) fn save_volume(volume: f32) {
    if let Some(storage) = storage() {
        let _ = storage.set_item(VOLUME, &volume.to_string());
    }
}

pub(crate) fn save_graphics(auto: bool, level: u8) {
    if let Some(storage) = storage() {
        let _ = storage.set_item(GRAPHICS, &if auto { "auto".to_owned() } else { level.to_string() });
    }
}

/// Browsers always draw in step with the screen: there is no VSync choice.
pub(crate) fn vsync_choice() -> Option<bool> {
    None
}

pub(crate) fn save_vsync(_: bool) {}

fn touch_screen() -> bool {
    web_sys::window()
        .and_then(|w| w.match_media("(pointer: coarse)").ok().flatten())
        .is_some_and(|m| m.matches())
}

/// The game's output goes to the browser's console.
fn forward_log(mut engine: NonSendMut<EngineState>) {
    for line in engine.log.drain(..) {
        report::line(&line.text);
        let text = JsValue::from_str(&line.text);
        match line.level {
            playlibre_engine::LogLevel::Error => web_sys::console::error_1(&text),
            playlibre_engine::LogLevel::Warn => web_sys::console::warn_1(&text),
            _ => web_sys::console::log_1(&text),
        }
    }
}

/// egui draws with its own camera, over the 3D one (as in the app).
fn draw_emoji(mut contexts: bevy_egui::EguiContexts) {
    if let Ok(ctx) = contexts.ctx_mut() {
        emoji::paint(ctx);
        gui_pieces::check_fonts(ctx);
    }
}

fn check_fonts(mut contexts: bevy_egui::EguiContexts) {
    if let Ok(ctx) = contexts.ctx_mut() {
        gui_pieces::check_fonts(ctx);
    }
}

fn setup_ui_camera(mut commands: Commands, mut settings: ResMut<EguiGlobalSettings>) {
    settings.auto_create_primary_context = false;
    commands.spawn((
        PrimaryEguiContext,
        Camera2d,
        ui_screen::graph(),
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
