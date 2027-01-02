//! The PlayLibre app.
//!
//! It opens on a home screen: **Play** your games, find and join games
//! **Online**, **Create** one in the editor, or **Host** one for friends.
//! In the editor you build a world out of parts, attach scripts, and press
//! Play to test it with a character. Stop puts everything back.
//!
//! A game file on the command line skips the home screen
//! and opens it in the editor. A `playlibre://` link (from Play on the
//! website) opens the home screen and joins or starts that game.
//!
//! ```text
//! cargo run                             # the home screen
//! cargo run -p playlibre -- my_game.lrx  # edit a saved place
//! ```

#![cfg_attr(not(feature = "app"), allow(dead_code))]

#[cfg(not(target_os = "android"))]
#[global_allocator]
static ALLOC: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[cfg(feature = "app")]
mod accounts;
#[cfg(feature = "app")]
mod android_input;
#[cfg(feature = "app")]
mod autosave;
#[cfg(feature = "app")]
mod awards;
#[cfg(feature = "app")]
mod bench;
#[cfg(feature = "app")]
mod browse;
#[cfg(all(test, feature = "app"))]
mod browse_feel;
#[cfg(feature = "app")]
mod buy_credits;
#[cfg(feature = "app")]
mod command;
mod crowd_test;
#[cfg(feature = "app")]
mod debugging;
#[cfg(feature = "app")]
mod emoji;
#[cfg(feature = "app")]
mod file_picker;
#[cfg(feature = "app")]
mod fling;
#[cfg(feature = "app")]
mod game_icons;
#[cfg(feature = "app")]
mod game_invites;
#[cfg(feature = "app")]
mod game_menu;
mod game_passes;
#[cfg(feature = "app")]
mod game_ratings;
mod game_test;
#[cfg(feature = "app")]
mod graphics;
#[cfg(feature = "app")]
mod groups;
#[cfg(feature = "app")]
mod gui;
#[cfg(feature = "app")]
mod gui_pieces;
#[cfg(feature = "app")]
mod history;
mod hosting;
mod hub_assets;
#[cfg(feature = "app")]
mod hub_home;
mod hub_lookups;
#[cfg(feature = "app")]
mod i18n;
#[cfg(feature = "app")]
mod images;
#[cfg(feature = "app")]
mod kept_gui;
#[cfg(feature = "app")]
mod library;
#[cfg(feature = "app")]
mod loading;
#[cfg(feature = "app")]
mod local_server;
#[cfg(feature = "app")]
mod market;
#[cfg(feature = "app")]
mod menu;
#[cfg(feature = "app")]
mod mesh_import;
#[cfg(feature = "app")]
mod messages;
#[cfg(feature = "app")]
mod my_games;
#[cfg(feature = "app")]
mod native_crash;
#[cfg(feature = "app")]
mod offline;
#[cfg(feature = "app")]
mod open;
#[cfg(feature = "app")]
mod pad_menu;
mod party_games;
#[cfg(all(feature = "app", target_os = "android"))]
mod perf_hint;
#[cfg(feature = "app")]
mod plugins;
#[cfg(feature = "app")]
mod power;
#[cfg(feature = "app")]
mod prefs;
#[cfg(feature = "app")]
mod private_join;
#[cfg(feature = "app")]
mod profiler;
#[cfg(feature = "app")]
mod push;
#[cfg(feature = "app")]
mod render_scale;
#[cfg(feature = "app")]
mod report;
#[cfg(feature = "app")]
mod rich_text;
#[cfg(feature = "app")]
mod safe_area;
mod saved_data;
#[cfg(feature = "app")]
mod script_check;
mod server;
#[cfg(feature = "app")]
mod shader_cache;
mod shared_on_hub;
mod slot;
#[cfg(feature = "app")]
mod smoke;
#[cfg(feature = "app")]
mod social;
mod starter_games;
#[cfg(feature = "app")]
mod stats;
#[cfg(feature = "app")]
mod teleport;
mod templates;
#[cfg(feature = "app")]
mod temporal;
#[cfg(feature = "app")]
mod terrain_tools;
#[cfg(feature = "app")]
mod test_loop;
#[cfg(feature = "app")]
mod text_chat;
#[cfg(feature = "app")]
mod theme;
#[cfg(feature = "app")]
mod touch;
#[cfg(feature = "app")]
mod ui;
#[cfg(feature = "app")]
mod ui_pass;
#[cfg(feature = "app")]
mod ui_screen;
mod union_shapes;
#[cfg(feature = "app")]
mod update;
#[cfg(feature = "app")]
mod update_notice;
#[cfg(feature = "app")]
mod url_handler;
#[cfg(feature = "app")]
mod video_frame;
#[cfg(feature = "app")]
mod viewport;
#[cfg(feature = "app")]
mod viewport_frame;
#[cfg(feature = "app")]
mod voice;
#[cfg(all(feature = "app", target_os = "android"))]
mod vsync;
mod web_requests;
#[cfg(feature = "app")]
mod wine;

use std::path::PathBuf;

#[cfg(feature = "app")]
use bevy::camera::visibility::RenderLayers;
#[cfg(feature = "app")]
use bevy::camera::{CameraOutputMode, ClearColorConfig};
#[cfg(feature = "app")]
use bevy::prelude::*;
#[cfg(feature = "app")]
use bevy::render::render_resource::BlendState;
#[cfg(feature = "app")]
use bevy_egui::{EguiGlobalSettings, EguiPlugin, PrimaryEguiContext};
#[cfg(feature = "app")]
use playlibre_engine::view::{EnginePlugin, EngineSet, EngineState, RenderPlugin, Upkeep};
#[cfg(feature = "app")]
use playlibre_instance::{InstanceId, InstanceTree};

#[cfg(feature = "app")]
use crate::history::History;

/// The active viewport tool.
#[cfg(feature = "app")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    Select,
    Move,
    Scale,
    Rotate,
    /// Add, dig or paint terrain where you click.
    Terrain,
}

/// Which file dialog is open.
#[cfg(feature = "app")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Dialog {
    Open {
        path: String,
    },
    SaveAs {
        path: String,
        /// The file that is there already and saving again replaces.
        replace: Option<PathBuf>,
    },
    /// Joining a game someone hosts: where, and the name to play as.
    Join {
        address: String,
        name: String,
    },
    /// Publishing the open game to the Hub.
    Publish {
        title: String,
        description: String,
        target: Option<String>,
        linked: Option<String>,
        search: String,
        filled: bool,
        confirm: bool,
        place: Option<i64>,
        place_name: String,
        named: bool,
        opened: Option<i64>,
    },
    /// Editing a game together: share this one, or join someone's.
    EditTogether {
        address: String,
        name: String,
    },
}

/// Everything the editor remembers between frames.
/// Coming back by itself to a joined game whose connection dropped: how
/// many tries so far, when the next one is, and whether the host answers
/// (asked on a thread of its own, so an unreachable host can't freeze the app).
#[cfg(feature = "app")]
#[derive(Default)]
pub struct Rejoin {
    pub tries: u32,
    pub next: Option<std::time::Instant>,
    pub probe: Option<std::sync::mpsc::Receiver<bool>>,
    /// Whether this game was ever fully joined: a game that never got in
    /// says it couldn't connect, one that did says its connection dropped.
    pub ever_in: bool,
}

#[cfg(feature = "app")]
pub struct Editor {
    /// The graphics card and driver drawing the game, for the speed report.
    pub graphics_adapter: String,
    pub selection: Option<InstanceId>,
    pub tool: Tool,
    /// The terrain brush, and when it may next be used while held down.
    pub brush: terrain_tools::Brush,
    pub brush_ready: f64,
    /// Grid snap in studs; 0 turns snapping off.
    pub snap: f32,
    /// Rotation snap in degrees; 0 turns it off.
    pub angle_snap: f32,
    pub history: History,
    /// The world as it was when Play was pressed.
    pub edit_snapshot: Option<InstanceTree>,
    pub file: Option<PathBuf>,
    /// The file from another engine the game was opened from, if it was:
    /// its folder is searched for pictures, models and sounds.
    pub imported_from: Option<PathBuf>,
    pub dirty: bool,
    pub open_script: Option<InstanceId>,
    pub breakpoints: playlibre_engine::session::Breakpoints,
    pub breakpoints_changed: bool,
    pub pause: Option<playlibre_script::Pause>,
    pub paused_at: Option<(InstanceId, u32)>,
    pub scroll_to_line: Option<u32>,
    pub watches: Vec<String>,
    pub watch_draft: String,
    pub watch_values: Vec<String>,
    pub watched: Option<playlibre_script::Pause>,
    pub script_check: script_check::ScriptCheck,
    pub renaming: Option<(InstanceId, String)>,
    pub dialog: Option<Dialog>,
    /// The computer's "open a file" window, when it's showing.
    pub picker: file_picker::Picker,
    pub command: String,
    pub gizmo: transform_gizmo_egui::Gizmo,
    /// Whether the gizmo was being dragged last frame.
    pub gizmo_active: bool,
    /// Ask the viewport to frame the selection this frame.
    pub focus_selection: bool,
    pub show_grid: bool,
    /// Expand the explorer so the selection is visible (after picking in the view).
    pub reveal_selection: bool,
    /// The fly camera from before Play, restored on Stop.
    pub saved_camera: Option<(Transform, playlibre_engine::view::CameraRig)>,
    /// The "add attribute" row: its name and which kind of value.
    pub new_attribute: (String, usize),
    /// The "add tag" box.
    pub new_tag: String,
    /// While playing: the text box being typed into, and whether its field
    /// still needs to take the keyboard.
    pub typing: Option<InstanceId>,
    pub focus_typing: bool,
    /// While hosting or joining by code: the connection over the internet.
    pub tunnel: Option<Tunnel>,
    pub local_server: Option<local_server::LocalServer>,
    /// Coming back to a joined game whose connection dropped.
    pub rejoin: Rejoin,
    pub data_kept: Option<std::time::Instant>,
    pub resume_play: bool,
    /// Editing this game together with other computers.
    pub coedit: Option<playlibre_engine::coedit::CoEdit>,
    /// While sharing or joining an edit by code: its internet connection.
    pub edit_tunnel: Option<Tunnel>,
    /// The Hub: Browse, the built-in Hub, and listing a hosted game.
    pub platform: browse::Platform,
    pub market: market::Market,
    /// The main menu, shown when the app starts.
    pub menu: menu::Menu,
    /// Playing a game started from the main menu: only the game shows, and
    /// leaving it goes back to the menu.
    pub player_mode: bool,
    /// Someone else's game was joined from the editor: it shows the way
    /// players see it (no explorer, properties or script editor over the
    /// host's game), and leaving goes back to the editor, not the menu.
    pub joined_from_editor: bool,
    pub waiting_join: Option<(String, String, bool)>,
    pub join_checked: bool,
    pub loading: loading::Loading,
    /// Esc pressed while playing: the game menu is open.
    pub paused: bool,
    pub menu_tab: ui::MenuTab,
    pub confirm: Option<ui::Confirm>,
    /// Fingers on a touch screen, for the on-screen controls.
    pub touch: touch::TouchPad,
    /// Which tab of the ribbon along the top is open.
    pub ribbon: ui::RibbonTab,
    /// Which of the editor's panels are showing.
    pub show_explorer: bool,
    pub show_properties: bool,
    pub show_output: bool,
    pub show_toolbox: bool,
    pub players_shown: bool,
    pub logs_shown: bool,
    pub logs_server: bool,
    pub server_log: Vec<playlibre_engine::LogEntry>,
    /// What's typed in the toolbox's search box.
    pub toolbox_search: String,
    /// The Output, saved to a file as it grows.
    pub log_file: debugging::LogFile,
    /// What the Output panel shows, and how it's filtered.
    pub output_view: ui::OutputView,
    pub output_search: String,
    /// What the Output shows, worked out again only for new lines.
    pub output_cache: ui::OutputCache,
    /// Shift+F1 or Shift+F11's frame stats.
    pub stats: ui::Stats,
    pub voice: voice::Voice,
    pub text_chat: text_chat::TextChat,
    /// While playing: the GUI button the left mouse button went down on.
    pub pressed_button: Option<InstanceId>,
    /// The GUI button the right mouse button went down on, for MouseButton2Click.
    pub pressed_button2: Option<InstanceId>,
    /// While playing: the GUI button each finger other than the pointer's
    /// went down on (see `touch::GuiTap`).
    pub finger_buttons: std::collections::HashMap<u64, InstanceId>,
    /// The Explorer's filter: only what matches (and what leads to it) shows.
    pub explorer_filter: String,
    /// The Properties panel's filter.
    pub properties_filter: String,
    /// A filter box to give the keyboard to next frame.
    pub focus_filter: Option<bevy_egui::egui::Id>,
    pub show_prints: bool,
    pub show_warnings: bool,
    pub show_errors: bool,
    /// Show an error or warning that repeats once, with how many times.
    pub group_repeats: bool,
    pub crash: Option<String>,
    pub sending: game_menu::Sending,
    /// Keeps a copy of unsaved work in case the app closes before it's saved.
    pub autosave: autosave::Autosave,
    /// Unsaved work from last time, while the player is asked about it.
    pub recovered: Option<autosave::Recovered>,
    /// What waits for an answer about unsaved changes.
    pub leaving: Option<ui::Leaving>,
    pub prefs: prefs::Prefs,
    pub prefs_saver: prefs::Saver,
}

#[cfg(feature = "app")]
impl Editor {
    fn use_prefs(&mut self, prefs: prefs::Prefs) {
        self.show_explorer = prefs.explorer;
        self.show_properties = prefs.properties;
        self.show_output = prefs.output;
        self.show_toolbox = prefs.toolbox;
        self.show_grid = prefs.grid;
        self.snap = prefs.snap;
        self.angle_snap = prefs.angle_snap;
        self.platform.set_sign_in_name(&prefs.sign_in);
        self.prefs_saver = prefs::Saver::new(&prefs);
        self.prefs = prefs;
    }

    pub(crate) fn keep_prefs(&mut self) {
        let p = &mut self.prefs;
        p.explorer = self.show_explorer;
        p.properties = self.show_properties;
        p.output = self.show_output;
        p.toolbox = self.show_toolbox;
        p.grid = self.show_grid;
        p.snap = self.snap;
        p.angle_snap = self.angle_snap;
        if let Some(file) = &self.file {
            p.touch(file);
        }
        if let Some(name) = self.platform.signed_in_as.take() {
            p.sign_in = name;
        }
        if bench::plan().is_some() {
            return;
        }
        self.prefs_saver.tick(&prefs::path(), &self.prefs);
    }
}

/// A game carried over the internet with a join code.
#[cfg(feature = "app")]
pub enum Tunnel {
    /// This computer hosts and hands out a join code.
    Host(playlibre_net::HostTunnel),
    /// This computer joined someone else's game with their code.
    Join(playlibre_net::JoinTunnel),
}

#[cfg(feature = "app")]
impl Default for Editor {
    fn default() -> Self {
        Self {
            selection: None,
            tool: Tool::Move,
            brush: Default::default(),
            brush_ready: 0.0,
            snap: 1.0,
            angle_snap: 15.0,
            history: History::default(),
            edit_snapshot: None,
            file: None,
            imported_from: None,
            dirty: false,
            open_script: None,
            breakpoints: Default::default(),
            breakpoints_changed: false,
            pause: None,
            paused_at: None,
            scroll_to_line: None,
            watches: Vec::new(),
            watch_draft: String::new(),
            watch_values: Vec::new(),
            watched: None,
            script_check: Default::default(),
            renaming: None,
            dialog: None,
            picker: file_picker::Picker::default(),
            command: String::new(),
            gizmo: transform_gizmo_egui::Gizmo::default(),
            gizmo_active: false,
            focus_selection: false,
            show_grid: true,
            reveal_selection: false,
            saved_camera: None,
            new_attribute: (String::new(), 0),
            new_tag: String::new(),
            typing: None,
            focus_typing: false,
            tunnel: None,
            local_server: None,
            rejoin: Rejoin::default(),
            data_kept: None,
            resume_play: false,
            coedit: None,
            edit_tunnel: None,
            platform: browse::Platform::default(),
            market: market::Market::default(),
            menu: menu::Menu::default(),
            player_mode: false,
            joined_from_editor: false,
            waiting_join: None,
            join_checked: false,
            loading: Default::default(),
            paused: false,
            menu_tab: ui::MenuTab::Players,
            confirm: None,
            touch: {
                let mut touch = touch::TouchPad::default();
                touch.seen = MOBILE;
                touch
            },
            ribbon: ui::RibbonTab::Home,
            show_explorer: true,
            show_properties: true,
            show_output: true,
            show_toolbox: true,
            players_shown: true,
            logs_shown: false,
            logs_server: false,
            server_log: Vec::new(),
            graphics_adapter: String::new(),
            toolbox_search: String::new(),
            log_file: Default::default(),
            output_view: ui::OutputView::Log,
            output_search: String::new(),
            output_cache: Default::default(),
            stats: Default::default(),
            voice: Default::default(),
            text_chat: Default::default(),
            pressed_button: None,
            pressed_button2: None,
            finger_buttons: Default::default(),
            explorer_filter: String::new(),
            properties_filter: String::new(),
            focus_filter: None,
            show_prints: true,
            show_warnings: true,
            show_errors: true,
            group_repeats: true,
            crash: None,
            sending: Default::default(),
            autosave: autosave::Autosave::default(),
            recovered: None,
            leaving: None,
            prefs: prefs::Prefs::default(),
            prefs_saver: prefs::Saver::default(),
        }
    }
}

/// Where the Open and Save dialogs start.
pub fn games_dir() -> PathBuf {
    static DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        // Windows has no HOME; use the user's profile folder there.
        let projects = std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."))
            .join("Projects");
        server::move_old(&projects.join("libroxel-games"), &projects.join("playlibre-games"));
        projects.join("playlibre-games")
    })
    .clone()
}

/// Where this player's identity key is kept, in the user's settings folder.
pub fn identity_path() -> PathBuf {
    server::data_dir().join("identity.key")
}

/// This player's identity, made the first time it is needed and kept in
/// the user's settings folder.
pub fn identity() -> Result<playlibre_net::Identity, String> {
    playlibre_net::Identity::load_or_create(&identity_path())
        .map_err(|e| format!("Could not load your identity: {e}"))
}

const MOBILE: bool = cfg!(any(target_os = "android", target_os = "ios"));

#[cfg(all(feature = "app", target_os = "android"))]
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
fn android_main(app: bevy::android::android_activity::AndroidApp) {
    static STARTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if STARTED.swap(true, std::sync::atomic::Ordering::SeqCst) {
        std::process::exit(0);
    }
    let home = app.internal_data_path();
    // Logs go where a file manager or a USB cable can reach them
    // (Android/data/net.playlibre.app/files/logs), not inside the app's
    // private folder, so a player can send them.
    let shared = app.external_data_path();
    let _ = bevy::android::ANDROID_APP.set(app);
    if let Some(home) = home {
        unsafe { std::env::set_var("HOME", home) };
    }
    if let Some(shared) = shared {
        unsafe { std::env::set_var(debugging::LOGS_ENV, shared.join("logs")) };
    }
    run();
    std::process::exit(0);
}

#[cfg(target_os = "ios")]
#[allow(unsafe_code)]
fn use_documents() {
    if let Some(home) = std::env::var_os("HOME") {
        unsafe { std::env::set_var("HOME", PathBuf::from(home).join("Documents")) };
    }
}

pub fn run() {
    #[cfg(target_os = "ios")]
    use_documents();
    #[cfg(feature = "app")]
    let phone_args = test_loop::args;
    #[cfg(not(feature = "app"))]
    let phone_args = Vec::new;
    let args: Vec<String> = if MOBILE { phone_args() } else { std::env::args().skip(1).collect() };
    let terminal = matches!(
        args.first().map(String::as_str),
        Some("server" | "starters" | "shapes" | "test" | "help" | "--help" | "-h")
    );
    #[cfg(feature = "app")]
    if let Err(e) = bench::plan_from(&args) {
        attach_terminal();
        eprintln!("error: {e}");
        std::process::exit(2);
    }
    #[cfg(feature = "app")]
    if !MOBILE && !terminal && !smoke::quiet() {
        let _ = std::panic::catch_unwind(|| update::first(&args));
    }
    #[cfg(feature = "app")]
    report::catch_panics();
    if terminal || args.first().is_some_and(|a| a == "bench") {
        attach_terminal();
    }
    if server::dispatch(&args) {
        return;
    }
    #[cfg(feature = "app")]
    open(args);
    #[cfg(not(feature = "app"))]
    {
        print!("{}", server::HELP);
        std::process::exit(2);
    }
}

#[cfg(feature = "app")]
fn open(args: Vec<String>) {
    // A launch check from CI leaves updates, usage pings and the
    // computer's settings alone (see `smoke`).
    let smoke = smoke::quiet();
    let bench = bench::plan();
    let args = bench.map_or(args, |plan| vec![plan.place.display().to_string()]);
    if !MOBILE
        && !smoke
        && let Some(link) = args.first().filter(|a| url_handler::is_link(a))
        && url_handler::hand_over(link)
    {
        return;
    }
    if !MOBILE && !smoke {
        update::on_start(&args);
    }
    if !smoke {
        update::start();
    }
    hub_assets::start(&playlibre_hub::hub_address());
    if !smoke {
        private_join::use_hub_relay(playlibre_hub::hub_address());
    }
    if !MOBILE && !smoke {
        // Play buttons on the website open this copy of the app.
        url_handler::register();
        url_handler::listen();
        // Typing `playlibre` in a terminal opens this copy too.
        command::install();
    }
    i18n::start();
    // Unions rebuilt from their parts when a game is opened are kept with
    // the models, so opening it again is quick.
    playlibre_rbx::set_union_cache(Some(mesh_import::meshes_dir().join("union-shapes")));
    playlibre_script::set_script_cache(Some(server::data_dir().join("scripts")));
    if MOBILE {
        playlibre_engine::pictures::set_packed_dir(server::data_dir().join("pictures"));
    }
    let mut editor = Editor {
        platform: browse::Platform::start(),
        crash: report::take_crash(),
        recovered: autosave::read(&autosave::dir()),
        ..Editor::default()
    };
    if !smoke {
        editor.use_prefs(prefs::read(&prefs::path()));
    }
    editor.touch.seen = MOBILE;
    let test = MOBILE && !args.is_empty();
    editor.resume_play = test;
    editor.players_shown = !MOBILE;
    if !smoke {
        stats::start(editor.crash.as_deref());
    }
    let mut notes = Vec::new();
    let tree = match args.first().cloned() {
        Some(link) if url_handler::is_link(&link) => {
            editor.menu.open = true;
            match url_handler::parse(&link) {
                Some(launch) => editor.menu.home.launch = Some(url_handler::PendingLaunch::new(launch)),
                None => eprintln!("note: this copy of PlayLibre doesn't understand the link {link}"),
            }
            templates::blank()
        }
        Some(path) => match open::open(std::path::Path::new(&path)) {
            Ok(opened) => {
                if opened.imported {
                    editor.imported_from = Some(PathBuf::from(&path));
                } else {
                    editor.file = Some(PathBuf::from(path));
                }
                if bench.is_some()
                    && let Err(e) = bench::copy_saved_data(&ui::data_path(&editor))
                {
                    eprintln!("error: could not copy the game's saved data: {e}");
                    std::process::exit(1);
                }
                notes = opened.notes;
                opened.tree
            }
            Err(err) => {
                eprintln!("could not open {path}: {err}");
                if smoke {
                    std::process::exit(1);
                }
                // Opened by double-clicking the file, there is no terminal
                // to read that in.
                editor.menu.open = true;
                editor.menu.error = Some(format!("Could not open {path}: {err}"));
                templates::blank()
            }
        },
        None => {
            // Started plainly: begin at the main menu.
            editor.menu.open = true;
            templates::blank()
        }
    };

    playlibre_script::cores::exact_waits();
    load_volume();
    let mut app = App::new();
    app.add_plugins(
        DefaultPlugins
            .build()
            .disable::<bevy::audio::AudioPlugin>()
            .disable::<bevy::animation::AnimationPlugin>()
            .disable::<bevy::scene::ScenePlugin>()
            .disable::<bevy::world_serialization::WorldSerializationPlugin>()
            .disable::<bevy::picking::input::PointerInputPlugin>()
            .disable::<bevy::picking::PickingPlugin>()
            .disable::<bevy::picking::InteractionPlugin>()
            .set(WindowPlugin {
                primary_window: Some(Window {
                    title: "PlayLibre".into(),
                    // The window's app id (WM_CLASS), so Linux docks match it to
                    // the menu entry and show the PlayLibre icon.
                    name: Some("playlibre".into()),
                    resolution: bench
                        .and_then(|plan| plan.size)
                        .or(editor.prefs.window)
                        .map_or((1440, 900).into(), Into::into),
                    mode: if MOBILE || bench.is_some_and(|plan| plan.size.is_none()) {
                        bevy::window::WindowMode::BorderlessFullscreen(
                            bevy::window::MonitorSelection::Primary,
                        )
                    } else {
                        bevy::window::WindowMode::Windowed
                    },
                    // iPhones and iPads: no status bar, the home bar fades away
                    // while playing, and swipes in from an edge reach the game
                    // first (a second swipe still goes home), as in other games.
                    present_mode: present_mode(vsync()),
                    desired_maximum_frame_latency: frame_latency(vsync()),
                    prefers_status_bar_hidden: MOBILE,
                    prefers_home_indicator_hidden: MOBILE,
                    preferred_screen_edges_deferring_system_gestures: if MOBILE {
                        bevy::window::ScreenEdge::All
                    } else {
                        bevy::window::ScreenEdge::None
                    },
                    ..default()
                }),
                ..default()
            })
            .set(graphics::render_plugin())
            .set(background_threads())
            // PlayLibre has its own ways of doing what these are for, and
            // their systems would run every frame with nothing to do.
            .set(bevy::pbr::PbrPlugin {
                gltf_enable_standard_materials: false,
                use_gpu_instance_buffer_builder: graphics::safe_level() == 0,
                ..default()
            })
            .disable::<bevy::gltf::GltfPlugin>()
            .disable::<bevy::animation::AnimationPlugin>()
            .disable::<bevy::text::TextPlugin>()
            .disable::<bevy::scene::ScenePlugin>()
            .disable::<bevy::world_serialization::WorldSerializationPlugin>()
            .disable::<bevy::picking::input::PointerInputPlugin>()
            .disable::<bevy::picking::PickingPlugin>()
            .disable::<bevy::picking::InteractionPlugin>(),
    )
    .add_plugins(EguiPlugin::default())
    .insert_non_send({
        let mut engine = EngineState::new(tree);
        engine.log.extend(notes.into_iter().map(|text| playlibre_engine::LogEntry {
            level: playlibre_engine::LogLevel::Info,
            time: 0.0,
            text,
        }));
        engine
    })
    .insert_non_send(editor)
    .add_plugins((EnginePlugin, RenderPlugin))
    .insert_resource(load_graphics())
    .insert_resource(graphics::error_handler())
    .add_systems(Startup, setup_ui_camera)
    .init_resource::<render_scale::RenderScale>()
    .add_systems(
        PostUpdate,
        render_scale::apply
            .before(bevy_egui::EguiPostUpdateSet::EndPass)
            .before(bevy::camera::CameraUpdateSystems),
    )
    .init_resource::<pad_menu::PadFocus>()
    .add_systems(
        PreUpdate,
        pad_menu::navigate
            .after(bevy_egui::EguiPreUpdateSet::ProcessInput)
            .before(bevy_egui::EguiPreUpdateSet::BeginPass),
    )
    .add_systems(Update, (viewport::draw_selection, viewport::draw_grid).after(EngineSet::Sync))
    .add_systems(Update, toggle_fullscreen)
    .add_systems(
        Upkeep,
        (
            update_title,
            fit_window,
            match_window,
            remember_window,
            game_menu::apply_access,
            apply_vsync,
            graphics::fit_pictures,
        ),
    )
    // Any earlier in `Last`, a closed window hasn't been noticed yet and the
    // app is gone before the next frame.
    .add_systems(Last, stop_on_exit.in_set(bevy::app::OnAppExitSystems));
    playlibre_engine::aside::set_setup(gui::share_text_context);
    kept_gui::add(&mut app);
    app.add_systems(Upkeep, pace_menus);
    #[cfg(any(target_os = "android", target_os = "ios"))]
    power::start();
    #[cfg(target_os = "android")]
    vsync::start();
    app.add_plugins(shader_cache::ShaderCachePlugin);
    if MOBILE {
        app.insert_resource(bevy::winit::WinitSettings {
            focused_mode: bevy::winit::UpdateMode::Continuous,
            unfocused_mode: bevy::winit::UpdateMode::reactive_low_power(std::time::Duration::from_millis(
                100,
            )),
        })
        .add_systems(Update, follow_lifecycle);
    }
    app.init_resource::<bevy::winit::NotBefore>();
    #[cfg(any(target_os = "android", target_os = "ios"))]
    app.add_systems(Last, cap_frame_rate);
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    app.add_systems(Upkeep, (cap_frame_rate, follow_screen_reader));
    #[cfg(any(target_os = "android", target_os = "ios"))]
    app.add_systems(
        PreUpdate,
        fling::apply
            .after(bevy_egui::EguiPreUpdateSet::ProcessInput)
            .before(bevy_egui::EguiPreUpdateSet::BeginPass),
    );
    #[cfg(target_os = "ios")]
    app.add_systems(Startup, push::start);
    #[cfg(target_os = "ios")]
    app.add_systems(
        PreUpdate,
        safe_area::follow
            .after(bevy_egui::EguiPreUpdateSet::ProcessInput)
            .before(bevy_egui::EguiPreUpdateSet::BeginPass),
    );
    #[cfg(target_os = "android")]
    app.add_systems(First, graphics::match_android_window)
        .add_systems(
            PreUpdate,
            android_input::keyboard
                .after(bevy_egui::EguiPreUpdateSet::ProcessInput)
                .before(bevy_egui::EguiPreUpdateSet::BeginPass),
        )
        .add_systems(Last, android_input::vibrate)
        .add_systems(
            PreUpdate,
            android_input::safe_area
                .after(bevy_egui::EguiPreUpdateSet::ProcessInput)
                .before(bevy_egui::EguiPreUpdateSet::BeginPass),
        );
    #[cfg(target_os = "android")]
    perf_hint::add(&mut app);
    ui_pass::build(&mut app);
    ui_screen::build(&mut app);
    temporal::build(&mut app);
    profiler::add(&mut app);
    wine::add(&mut app);
    smoke::add(&mut app);
    bench::add(&mut app);
    if test {
        test_loop::add(&mut app);
    }
    report::run(&mut app);
}

#[cfg(all(feature = "app", not(any(target_os = "android", target_os = "ios"))))]
fn follow_screen_reader(
    requested: Res<bevy::a11y::AccessibilityRequested>,
    mut contexts: Query<&mut bevy_egui::EguiContext>,
) {
    for mut context in &mut contexts {
        let ctx = context.get_mut();
        if requested.get() {
            ctx.enable_accesskit();
        } else {
            ctx.disable_accesskit();
        }
    }
}

#[cfg(feature = "app")]
fn cap_frame_rate(
    monitors: Query<&bevy::window::Monitor, With<bevy::window::PrimaryMonitor>>,
    mut quality: ResMut<playlibre_engine::view::GraphicsQuality>,
    mut last: Local<Option<bevy::platform::time::Instant>>,
    mut not_before: ResMut<bevy::winit::NotBefore>,
) {
    if MOBILE {
        let quality = quality.bypass_change_detection();
        quality.set_heat(power::heat());
        power::set_half(quality.half_rate());
    }
    let saving = power::saving();
    playlibre_engine::view::FPS_CAP.store(if saving { 30 } else { 0 }, std::sync::atomic::Ordering::Relaxed);
    playlibre_engine::view::SCREEN_PACED.store(vsync(), std::sync::atomic::Ordering::Relaxed);
    let busy = if vsync() && !MOBILE { profiler::busiest() } else { 0.0 };
    quality.bypass_change_detection().set_busy(busy);
    let hz = monitors.iter().next().and_then(|m| m.refresh_rate_millihertz).unwrap_or(60_000);
    // A list following a finger or gliding on the menus gets every frame
    // the screen can show.
    let scrolling = fling::MOVING.load(std::sync::atomic::Ordering::Relaxed);
    let frame = if MOBILE { power::frame_time(saving, hz, scrolling) } else { None };
    let now = bevy::platform::time::Instant::now();
    not_before.0 = frame.zip(*last).map(|(frame, at)| next_frame(at, frame, hz)).filter(|at| *at > now);
    *last = Some(not_before.0.unwrap_or(now));
}

#[cfg(feature = "app")]
fn next_frame(
    at: bevy::platform::time::Instant,
    frame: std::time::Duration,
    hz: u32,
) -> bevy::platform::time::Instant {
    #[cfg(target_os = "android")]
    if let Some(beat) = vsync::beat()
        && hz > 0
    {
        let since = |t: bevy::platform::time::Instant| {
            if t >= beat { (t - beat).as_nanos() as i64 } else { -((beat - t).as_nanos() as i64) }
        };
        let period = 1_000_000_000_000 / i64::from(hz);
        let next = power::next_start(since(at), frame.as_nanos() as i64, 0, period);
        let gap = std::time::Duration::from_nanos(next.unsigned_abs());
        return if next >= 0 { beat + gap } else { beat - gap };
    }
    let _ = hz;
    at + frame
}

#[cfg(feature = "app")]
fn graphics_file() -> std::path::PathBuf {
    server::data_dir().join("graphics")
}

#[cfg(feature = "app")]
fn load_graphics() -> playlibre_engine::view::GraphicsQuality {
    let text = std::fs::read_to_string(graphics_file()).unwrap_or_default();
    let quality = match text.trim().parse::<u8>() {
        Ok(level) => playlibre_engine::view::GraphicsQuality::new(false, level),
        Err(_) => playlibre_engine::view::GraphicsQuality::default(),
    };
    if MOBILE { quality.phone() } else { quality }
}

/// Whether frames wait for the screen's refresh (VSync), as the player
/// picked it, kept in `vsync` beside the settings.
#[cfg(feature = "app")]
static VSYNC: std::sync::LazyLock<std::sync::Mutex<Option<bool>>> = std::sync::LazyLock::new(|| {
    let text = std::fs::read_to_string(server::data_dir().join("vsync")).unwrap_or_default();
    std::sync::Mutex::new(vsync_from(&text))
});

#[cfg(feature = "app")]
fn vsync_from(text: &str) -> Option<bool> {
    match text.trim() {
        "on" => Some(true),
        "off" => Some(false),
        _ => None,
    }
}

#[cfg(feature = "app")]
pub(crate) fn vsync() -> bool {
    MOBILE || VSYNC.lock().unwrap_or_else(std::sync::PoisonError::into_inner).unwrap_or(false)
}

/// The VSync setting where the player has the choice (not on phones).
#[cfg(feature = "app")]
pub(crate) fn vsync_choice() -> Option<bool> {
    (!MOBILE).then(vsync)
}

#[cfg(feature = "app")]
pub(crate) fn save_vsync(on: bool) {
    *VSYNC.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(on);
    let _ = std::fs::create_dir_all(server::data_dir());
    let _ = std::fs::write(server::data_dir().join("vsync"), if on { "on" } else { "off" });
}

#[cfg(feature = "app")]
fn present_mode(vsync: bool) -> bevy::window::PresentMode {
    if vsync { bevy::window::PresentMode::AutoVsync } else { bevy::window::PresentMode::AutoNoVsync }
}

/// How many frames may be on their way to the screen; the window gets one
/// picture more than that to draw into.
///
/// Asking for the next picture waits until one is free. With VSync off, one
/// of the usual three is on the screen, one waits for the screen and the
/// card is still drawing the third, so each frame would have to wait for the
/// card to finish the one before. A fourth lets the two work side by side.
/// With VSync on, each frame waiting in line is one refresh later on the
/// screen, so on computers only one may wait. Phones keep Bevy's 2, as
/// their frames often take nearly a whole refresh.
#[cfg(feature = "app")]
fn frame_latency(vsync: bool) -> Option<std::num::NonZero<u32>> {
    std::num::NonZero::new(match (vsync, MOBILE) {
        (false, _) => 3,
        (true, false) => 1,
        (true, true) => 2,
    })
}

#[cfg(feature = "app")]
fn apply_vsync(mut windows: Query<&mut Window, With<bevy::window::PrimaryWindow>>) {
    let mode = present_mode(vsync());
    for mut window in &mut windows {
        if window.present_mode != mode {
            window.present_mode = mode;
            window.desired_maximum_frame_latency = frame_latency(vsync());
        }
    }
}

#[cfg(feature = "app")]
static ACCESS: std::sync::LazyLock<std::sync::Mutex<game_menu::Access>> = std::sync::LazyLock::new(|| {
    let text = std::fs::read_to_string(server::data_dir().join("access")).unwrap_or_default();
    std::sync::Mutex::new(game_menu::Access::from_text(&text))
});

#[cfg(feature = "app")]
pub(crate) fn access() -> game_menu::Access {
    *ACCESS.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(feature = "app")]
pub(crate) fn save_access(access: game_menu::Access) {
    *ACCESS.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = access;
    let _ = std::fs::create_dir_all(server::data_dir());
    let _ = std::fs::write(server::data_dir().join("access"), access.to_text());
}

/// Loading and building things in the background waits for the frame.
#[cfg(feature = "app")]
fn background_threads() -> bevy::app::TaskPoolPlugin {
    let mut options = bevy::app::TaskPoolOptions::default();
    for pool in [&mut options.io, &mut options.async_compute] {
        pool.on_thread_spawn = Some(std::sync::Arc::new(playlibre_script::cores::stay_back));
    }
    #[cfg(target_os = "android")]
    {
        let compute = playlibre_script::cores::fast_count().saturating_sub(1).max(1);
        options.compute.min_threads = compute;
        options.compute.max_threads = compute;
        options.compute.on_thread_spawn = Some(std::sync::Arc::new(playlibre_script::cores::busy));
        let loads = playlibre_script::cores::all_count().saturating_sub(compute + 1).clamp(2, 6);
        options.async_compute.min_threads = loads;
        options.async_compute.max_threads = loads;
        options.io.max_threads = 1;
    }
    bevy::app::TaskPoolPlugin { task_pool_options: options }
}

#[cfg(feature = "app")]
fn volume_file() -> std::path::PathBuf {
    server::data_dir().join("volume")
}

#[cfg(feature = "app")]
fn load_volume() {
    if let Some(v) = std::fs::read_to_string(volume_file()).ok().and_then(|t| t.trim().parse().ok()) {
        playlibre_engine::sounds::set_volume(v);
    }
}

#[cfg(feature = "app")]
pub(crate) fn save_volume(volume: f32) {
    let _ = std::fs::create_dir_all(server::data_dir());
    let _ = std::fs::write(volume_file(), volume.to_string());
}

#[cfg(feature = "app")]
pub(crate) fn save_graphics(auto: bool, level: u8) {
    let _ = std::fs::create_dir_all(server::data_dir());
    let text = if auto { "auto".to_string() } else { level.to_string() };
    let _ = std::fs::write(graphics_file(), text);
}

/// Lets a windowless Windows build print to the terminal it was started
/// from, for `playlibre server` and `playlibre help`.
#[cfg(windows)]
#[allow(unsafe_code)]
fn attach_terminal() {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn AttachConsole(process: u32) -> i32;
    }
    const ATTACH_PARENT_PROCESS: u32 = u32::MAX;
    // SAFETY: AttachConsole takes a plain number and only fails (returning
    // 0) when there is no terminal to attach to, which is fine.
    unsafe {
        AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

#[cfg(not(windows))]
fn attach_terminal() {}

/// egui draws with its own camera so the 3D camera can be limited to the
/// space between the panels.
#[cfg(feature = "app")]
fn setup_ui_camera(mut commands: Commands, mut settings: ResMut<EguiGlobalSettings>) {
    settings.auto_create_primary_context = false;
    commands.spawn((
        PrimaryEguiContext,
        ui_pass::settings(),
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

#[cfg(feature = "app")]
fn toggle_fullscreen(
    keys: Res<ButtonInput<KeyCode>>,
    mut windows: Query<&mut Window, With<bevy::window::PrimaryWindow>>,
    mut editor: NonSendMut<Editor>,
) {
    let shift = keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]);
    if shift && keys.any_just_pressed([KeyCode::F1, KeyCode::F11]) {
        editor.stats.shown = !editor.stats.shown;
        return;
    }
    if !keys.just_pressed(KeyCode::F11) {
        return;
    }
    for mut window in &mut windows {
        window.mode = match window.mode {
            bevy::window::WindowMode::Windowed => {
                bevy::window::WindowMode::BorderlessFullscreen(bevy::window::MonitorSelection::Current)
            }
            _ => bevy::window::WindowMode::Windowed,
        };
    }
}

/// Draws the menus only when something changes, instead of every frame.
#[cfg(feature = "app")]
fn pace_menus(engine: NonSend<EngineState>, mut winit: ResMut<bevy::winit::WinitSettings>) {
    use bevy::winit::UpdateMode;
    let idle = engine.session.is_none()
        && playlibre_engine::view::MENU_SCREEN.load(std::sync::atomic::Ordering::Relaxed);
    let (focused, unfocused) = if idle {
        (
            UpdateMode::reactive(std::time::Duration::from_millis(100)),
            UpdateMode::reactive_low_power(std::time::Duration::from_millis(500)),
        )
    } else if bench::plan().is_some() {
        // Full speed whether or not the window is the one in use.
        (UpdateMode::Continuous, UpdateMode::Continuous)
    } else if MOBILE {
        (UpdateMode::Continuous, UpdateMode::reactive_low_power(std::time::Duration::from_millis(100)))
    } else {
        (UpdateMode::Continuous, UpdateMode::Continuous)
    };
    if (winit.focused_mode, winit.unfocused_mode) != (focused, unfocused) {
        winit.focused_mode = focused;
        winit.unfocused_mode = unfocused;
    }
}

/// Makes a window that is too big for the screen smaller. The window itself is
/// asked, and `Window` keeps the size it really has until the answer comes: a
/// tiling window manager (i3, sway) keeps its own size and never answers.
#[cfg(feature = "app")]
fn fit_window(
    _main_thread: bevy::ecs::system::NonSendMarker,
    mut done: Local<bool>,
    monitors: Query<(&bevy::window::Monitor, Has<bevy::window::PrimaryMonitor>)>,
    mut windows: Query<(Entity, &mut Window), With<bevy::window::PrimaryWindow>>,
) {
    if *done || MOBILE {
        return;
    }
    let Some((monitor, _)) = monitors.iter().max_by_key(|(_, primary)| *primary) else { return };
    *done = true;
    let room = (monitor.physical_width as f32 * 0.92, monitor.physical_height as f32 * 0.88);
    for (entity, mut window) in &mut windows {
        let (w, h) = (window.physical_width() as f32, window.physical_height() as f32);
        if w <= room.0 && h <= room.1 {
            continue;
        }
        bevy::winit::WINIT_WINDOWS.with_borrow(|all| {
            let Some(real) = all.get_window(entity) else { return };
            let mut size = real.inner_size();
            (size.width, size.height) = (w.min(room.0) as u32, h.min(room.1) as u32);
            if let Some(now) = real.request_inner_size(size) {
                window.resolution.set_physical_resolution(now.width, now.height);
            }
            if let Some(screen) = real.current_monitor() {
                let (mut at, whole) = (screen.position(), screen.size());
                at.x += (whole.width as i32 - size.width as i32) / 2;
                at.y += (whole.height as i32 - size.height as i32) / 2;
                real.set_outer_position(at);
            }
        });
    }
}

#[cfg(feature = "app")]
fn match_window(
    _main_thread: bevy::ecs::system::NonSendMarker,
    time: Res<Time<Real>>,
    mut asked: Local<f64>,
    mut off: Local<u32>,
    mut windows: Query<(Entity, &mut Window), With<bevy::window::PrimaryWindow>>,
) {
    if MOBILE {
        return;
    }
    let Ok((entity, mut window)) = windows.single_mut() else { return };
    if url_handler::RAISE.swap(false, std::sync::atomic::Ordering::Relaxed) {
        bevy::winit::WINIT_WINDOWS.with_borrow(|all| {
            if let Some(w) = all.get_window(entity) {
                w.set_minimized(false);
                w.focus_window();
            }
        });
    }
    // On X11 the frame waits for the window server's answer, so not every frame.
    let now = time.elapsed_secs_f64();
    if now - *asked < 0.1 {
        return;
    }
    *asked = now;
    let Some(size) =
        bevy::winit::WINIT_WINDOWS.with_borrow(|all| all.get_window(entity).map(|w| w.inner_size()))
    else {
        return;
    };
    if size.width == 0
        || size.height == 0
        || (window.physical_width(), window.physical_height()) == (size.width, size.height)
    {
        *off = 0;
        return;
    }
    *off += 1;
    if *off >= 5 {
        *off = 0;
        window.resolution.set_physical_resolution(size.width, size.height);
    }
}

#[cfg(feature = "app")]
fn remember_window(
    mut editor: NonSendMut<Editor>,
    windows: Query<&Window, (With<bevy::window::PrimaryWindow>, Changed<Window>)>,
) {
    if MOBILE {
        return;
    }
    for window in &windows {
        if window.mode == bevy::window::WindowMode::Windowed {
            let size = (window.resolution.width().round() as u32, window.resolution.height().round() as u32);
            if size.0 >= 320 && size.1 >= 240 && editor.prefs.window != Some(size) {
                editor.prefs.window = Some(size);
            }
        }
    }
}

#[cfg(feature = "app")]
fn stop_on_exit(
    mut exits: MessageReader<AppExit>,
    engine: Option<NonSendMut<EngineState>>,
    mut editor: NonSendMut<Editor>,
) {
    // (Asked again before the app is gone if the game is just being stepped.)
    let Some(mut engine) = engine else { return };
    if exits.read().next().is_some() {
        ui::keep_work_on_exit(&engine, &editor);
        ui::end_session(&mut engine, &mut editor);
        // Leaving tells the host; the tunnel gets a moment to carry that
        // and hang up before the app is gone, so the player leaves the
        // game now and isn't left standing in it.
        for tunnel in [editor.tunnel.take(), editor.edit_tunnel.take()].into_iter().flatten() {
            if let Tunnel::Join(tunnel) = tunnel {
                tunnel.close(std::time::Duration::from_millis(1500));
            }
        }
    }
}

#[cfg(feature = "app")]
fn follow_lifecycle(
    mut events: MessageReader<bevy::window::AppLifecycle>,
    mut engine: NonSendMut<EngineState>,
    mut editor: NonSendMut<Editor>,
    time: Res<Time>,
) {
    use bevy::window::AppLifecycle as L;
    for event in events.read() {
        match event {
            L::WillSuspend => ui::suspend(&mut engine, &mut editor, time.elapsed_secs_f64()),
            L::Running => ui::resume(&mut engine, &mut editor, time.elapsed_secs_f64()),
            _ => {}
        }
    }
}

#[cfg(feature = "app")]
fn update_title(
    editor: NonSend<Editor>,
    engine: NonSend<EngineState>,
    mut windows: Query<&mut Window>,
    mut shown: Local<Option<(Option<PathBuf>, bool, bool)>>,
) {
    let playing = engine.is_playing();
    if shown
        .as_ref()
        .is_some_and(|(file, dirty, was)| *file == editor.file && *dirty == editor.dirty && *was == playing)
    {
        return;
    }
    *shown = Some((editor.file.clone(), editor.dirty, playing));
    let name = editor
        .file
        .as_ref()
        .and_then(|p| p.file_name())
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "Untitled".into());
    let title = format!(
        "{}{}{} - PlayLibre {}",
        name,
        if editor.dirty { " *" } else { "" },
        if playing { " (playing)" } else { "" },
        update::tag()
    );
    for mut window in &mut windows {
        if window.title != title {
            window.title = title.clone();
        }
    }
}

#[cfg(all(test, feature = "app"))]
mod vsync_tests {
    #[test]
    fn only_a_pick_is_kept_as_one() {
        assert_eq!(super::vsync_from("on\n"), Some(true));
        assert_eq!(super::vsync_from("off"), Some(false));
        assert_eq!(super::vsync_from(""), None);
    }
}
