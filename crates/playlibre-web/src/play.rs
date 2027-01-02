//! What a player sees and does on top of the 3D view while playing: the
//! game's own GUIs, tools, prompts, chat and the loading screen. The same
//! drawing code as the app (`gui`, `loading`, `theme`); this is the glue the
//! app's editor screen does there.

use std::collections::VecDeque;

use bevy::prelude::*;
use bevy_egui::EguiContexts;
use bevy_egui::egui::{self, Color32, Key, Modifiers, RichText};
use playlibre_engine::view::{CameraRig, EngineState, GraphicsQuality, InputCapture};
use playlibre_instance::{
    ClassKind, EnumValue, InstanceId, InstanceTree, Property, PropertyValue, Vec3 as V3,
};
use playlibre_script::names;

use crate::gui;
use crate::theme::{self, icon};

const CHAT_KEPT: usize = 100;
const CHAT_FADE: f64 = 20.0;
const SHOWN_OPEN: usize = 12;
const SHOWN_CLOSED: usize = 6;
const BAR: f32 = 36.0;

thread_local! {
    static URL: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

pub fn join_when_ready(url: String) {
    URL.set(Some(url));
    crate::wake::idle(false);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ChatLevel {
    #[default]
    Guest,
    Off,
    Strict,
    Standard,
}

impl From<&str> for ChatLevel {
    fn from(level: &str) -> Self {
        match level {
            "standard" => Self::Standard,
            "strict" => Self::Strict,
            "" => Self::Guest,
            _ => Self::Off,
        }
    }
}

impl ChatLevel {
    fn may_chat(self) -> bool {
        matches!(self, Self::Strict | Self::Standard)
    }

    fn shown(self, text: &str) -> String {
        if self == Self::Strict { crate::strict::strict_filter(text) } else { text.to_owned() }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum MenuTab {
    #[default]
    Players,
    Settings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Confirm {
    Leave,
    Reset,
}

/// The page's own state.
#[derive(Default)]
pub struct Web {
    pub loading: crate::loading::Loading,
    /// The game's name, for the loading screen.
    pub title: Option<String>,
    pub chat: ChatLevel,
    /// The account's avatar, sent once joined.
    pub look: Option<playlibre_engine::character::Look>,
    pub(crate) typing: Option<InstanceId>,
    pub(crate) focus_typing: bool,
    pub(crate) pressed_button: Option<InstanceId>,
    pub(crate) lines: VecDeque<(String, String, f64)>,
    pub(crate) draft: String,
    pub(crate) chat_open: bool,
    pub(crate) hint_at: Option<f64>,
    pub(crate) focus_chat: bool,
    pub(crate) paused: bool,
    pub(crate) tab: MenuTab,
    pub(crate) confirm: Option<Confirm>,
    pub(crate) players_shown: bool,
    pub(crate) touch: crate::touch::TouchPad,
    pub(crate) finger_buttons: std::collections::HashMap<u64, InstanceId>,
    pub(crate) me: Option<InstanceId>,
    pub socket: Option<crate::socket::Watch>,
    pub join: Option<(String, String)>,
    pub(crate) url: Option<String>,
    pub(crate) join_at: u32,
    pub(crate) warm: crate::warm::Warm,
    pub(crate) frames: u32,
    pub(crate) sending: crate::game_menu::Sending,
    pub(crate) stats: Stats,
    pub(crate) slow: Slow,
}

#[derive(Default)]
pub(crate) struct Slow {
    frames: u32,
    seconds: f32,
    shown: Option<f64>,
}

impl Slow {
    const WINDOW: f32 = 5.0;
    const FPS: f32 = 30.0;
    const HIGH: u8 = 6;
    const FOR: f64 = 12.0;

    fn update(
        &mut self,
        dt: f32,
        quality: &GraphicsQuality,
        now: f64,
        playing: bool,
        ctx: &egui::Context,
    ) -> bool {
        if let Some(at) = self.shown {
            return now - at < Self::FOR && !quality.auto && Self::draw(ctx);
        }
        if !playing || quality.auto || quality.level < Self::HIGH {
            self.frames = 0;
            self.seconds = 0.0;
            return false;
        }
        self.frames += 1;
        self.seconds += dt;
        if self.seconds < Self::WINDOW {
            return false;
        }
        if (self.frames as f32) < Self::FPS * self.seconds {
            self.shown = Some(now);
        }
        self.frames = 0;
        self.seconds = 0.0;
        false
    }

    fn draw(ctx: &egui::Context) -> bool {
        let mut auto = false;
        egui::Area::new(egui::Id::new("slow")).anchor(egui::Align2::CENTER_TOP, egui::vec2(0.0, 12.0)).show(
            ctx,
            |ui| {
                egui::Frame::new()
                    .fill(Color32::from_black_alpha(190))
                    .corner_radius(6.0)
                    .inner_margin(10.0)
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new("Your graphics are set high. Try a lower setting.")
                                    .color(Color32::WHITE),
                            );
                            auto = ui.button("Auto").clicked();
                        });
                    });
            },
        );
        auto
    }
}

#[derive(Default)]
pub(crate) struct Stats {
    shown: bool,
    frames: u32,
    seconds: f32,
    text: String,
}

impl Stats {
    fn update(&mut self, session: &mut playlibre_engine::PlaySession, dt: f32, quality: &GraphicsQuality) {
        self.frames += 1;
        self.seconds += dt;
        if self.seconds < 0.5 {
            return;
        }
        let t = session.take_frame_times();
        let per = |s: f64| if t.frames > 0 { s * 1000.0 / f64::from(t.frames) } else { 0.0 };
        let fps = self.frames as f32 / self.seconds;
        let frame = 1000.0 / fps.max(0.01);
        let step = per(t.step_seconds());
        let (shown, _, clusters) = playlibre_engine::view::cluster_counts();
        self.text = format!(
            "{fps:.0} FPS ({frame:.1} ms)\ngame step {step:.1} ms: scripts {:.1}, events {:.1}, physics {:.1}, other {:.1}\nfrom the host {:.1} ms, into the world {:.1} ms\ndrawing and the rest {:.1} ms\n{} instances, {shown} parts shown, {clusters} clusters\ngraphics {}{}",
            per(t.scripts),
            per(t.change_events),
            per(t.physics),
            per(t.other),
            per(t.receive),
            per(t.apply),
            f64::from(frame) - step,
            session.runtime().tree().borrow().len(),
            quality.level,
            if quality.auto { " (auto)" } else { "" },
        );
        self.frames = 0;
        self.seconds = 0.0;
    }

    fn draw(&self, ctx: &egui::Context) {
        let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::new("stats")));
        let at = ctx.content_rect().left_bottom() + egui::vec2(8.0, -8.0);
        let galley = painter.layout_no_wrap(self.text.clone(), egui::FontId::monospace(12.0), Color32::WHITE);
        let rect = egui::Align2::LEFT_BOTTOM.anchor_size(at, galley.size()).expand(5.0);
        painter.rect_filled(rect, 4.0, Color32::from_black_alpha(170));
        painter.galley(rect.min + egui::vec2(5.0, 5.0), galley, Color32::WHITE);
    }
}

pub fn trackpad(
    mut trackpad: ResMut<playlibre_engine::view::Trackpad>,
    mut input: ResMut<playlibre_engine::devices::VirtualInput>,
) {
    use wasm_bindgen::JsCast;
    let Some(window) = web_sys::window() else { return };
    let flag = js_sys::Reflect::get(&window, &"playlibreTrackpad".into()).ok().and_then(|v| v.as_bool());
    trackpad.0 = flag.unwrap_or(false);
    let pinch = js_sys::Reflect::get(&window, &"playlibrePinch".into())
        .ok()
        .and_then(|f| f.dyn_into::<js_sys::Function>().ok())
        .and_then(|f| f.call0(&wasm_bindgen::JsValue::NULL).ok())
        .and_then(|v| v.as_f64());
    input.zoom += pinch.unwrap_or(0.0) as f32;
}

#[allow(clippy::too_many_arguments)]
pub fn play_ui(
    mut contexts: EguiContexts,
    mut engine: NonSendMut<EngineState>,
    mut web: NonSendMut<Web>,
    mut capture: ResMut<InputCapture>,
    cameras: Query<(&Camera, &GlobalTransform), With<CameraRig>>,
    time: Res<Time>,
    render_scale: Res<crate::render_scale::RenderScale>,
    mut quality: ResMut<GraphicsQuality>,
    mut touch_input: ResMut<playlibre_engine::devices::VirtualInput>,
    mut screen_touches: ResMut<playlibre_engine::devices::ScreenTouches>,
    captions: Res<playlibre_engine::sounds::Captions>,
    wheel: Res<bevy::input::mouse::AccumulatedMouseScroll>,
    motion: Res<bevy::input::mouse::AccumulatedMouseMotion>,
    turning: Res<playlibre_engine::view::Turning>,
) -> Result {
    let ctx = contexts.ctx_mut()?.clone();
    web.frames += 1;
    if web.join.is_none() {
        crate::report::frame(time.delta_secs());
    }
    let now = time.elapsed_secs_f64();
    if let Some((title, name)) = web.join.clone() {
        ctx.request_repaint();
        if web.url.is_none() {
            web.url = URL.take();
            if web.url.is_some() {
                web.warm.end(&mut engine.tree.borrow_mut());
                web.join_at = web.frames + 2;
            } else if web.frames > 3 {
                web.warm.step(&mut engine.tree.borrow_mut(), cameras.single().ok().map(|(_, gt)| gt));
            }
        }
        let idle = web.url.is_none() && web.warm.done();
        crate::wake::idle(idle);
        playlibre_engine::view::MENU_SCREEN.store(idle, std::sync::atomic::Ordering::Relaxed);
        if web.frames > 3.max(web.join_at)
            && let Some(url) = web.url.take()
        {
            web.join = None;
            match join(&mut engine, &url, &title, &name) {
                Ok(watch) => web.socket = Some(watch),
                Err(why) => web_sys::console::error_1(&why.into()),
            }
            if let (Some(session), Some(look)) = (engine.session.as_mut(), web.look.take()) {
                session.set_local_look(look);
            }
            if let Some(start) =
                web_sys::window().and_then(|w| w.document()).and_then(|d| d.get_element_by_id("start"))
            {
                let _ = start.set_attribute("hidden", "");
            }
            let title = web.title.clone();
            web.loading.start(now, title, None);
        }
    }
    if !crate::theme::install(&ctx) {
        ctx.request_repaint();
        return Ok(());
    }
    if engine.session.is_some() && !web.loading.active() {
        crate::assets::emoji();
        if crate::assets::chinese_font() {
            crate::theme::reload_fonts(&ctx);
        }
    }
    let engine = &mut *engine;
    let web = &mut *web;
    let tree_rc = engine.tree.clone();
    let Some(session) = engine.session.as_mut() else {
        if web.join.is_some() {
            return Ok(());
        }
        ended(
            &ctx,
            if web.socket.is_some() { "The game has ended." } else { "Couldn't reach the game server." },
        );
        capture.pointer = true;
        capture.keyboard = true;
        return Ok(());
    };
    if session.wrong_version() {
        // The site moved to a newer version while this page was open.
        ended(&ctx, "PlayLibre was updated. Reload the page to play on the new version.");
        capture.pointer = true;
        capture.keyboard = true;
        return Ok(());
    }
    if session.disconnected() {
        let (opened, reason) = web.socket.as_ref().map(|s| s.why()).unwrap_or_default();
        let why = match (opened, reason.is_empty()) {
            _ if session.wrong_version() => {
                "This game's server is on another version. Reload the page in a few minutes.".to_owned()
            }
            (false, true) => "Couldn't reach the game server.".to_owned(),
            (_, true) => "Lost the connection to the game.".to_owned(),
            (_, false) => format!("Lost the connection to the game: {reason}."),
        };
        ended(&ctx, &why);
        capture.pointer = true;
        capture.keyboard = true;
        return Ok(());
    }
    // Chat that came in.
    web.me = session.local_player();
    let heard = session.take_chat();
    if !heard.is_empty() {
        let tree = tree_rc.borrow();
        for (from, text) in heard {
            web.lines.push_back((tree.name(from).unwrap_or("?").to_owned(), text, now));
        }
        while web.lines.len() > CHAT_KEPT {
            web.lines.pop_front();
        }
    }
    if !web.loading.covering() && !ctx.egui_wants_keyboard_input() {
        ctx.input_mut(|i| {
            if i.consume_key(Modifiers::NONE, Key::Escape) && web.confirm.take().is_none() {
                web.paused = !web.paused;
                web.tab = MenuTab::Players;
            }
            if !web.paused && i.consume_key(Modifiers::NONE, Key::Tab) {
                web.players_shown = !web.players_shown;
            }
            if i.consume_key(Modifiers::SHIFT, Key::F1) || i.consume_key(Modifiers::SHIFT, Key::F11) {
                web.stats.shown = !web.stats.shown;
            }
        });
    }
    if web.stats.shown {
        web.stats.update(session, time.delta_secs(), &quality);
        web.stats.draw(&ctx);
    }
    let playing = !web.paused && !web.loading.active();
    if web.slow.update(time.delta_secs(), &quality, now, playing, &ctx) {
        let level = quality.level;
        quality.set(true, level);
        crate::save_graphics(true, level);
    }
    let gui_root = session.player_gui();
    // A script may have moved the keyboard to another text box, or away.
    let focused = session.focused_text_box();
    if focused != web.typing {
        web.typing = focused;
        web.focus_typing = focused.is_some();
    }
    let mut boxes =
        gui::TextBoxes { typing: web.typing, navigated: session.gui_selected(), ..Default::default() };
    let mut gui_hit: gui::GuiHit = None;
    let mut prompt_hits: Vec<(InstanceId, egui::Rect)> = Vec::new();
    let mut hotbar_hit: Vec<(usize, egui::Rect)> = Vec::new();
    let mut typed: Option<(Option<InstanceId>, bool)> = None;
    let camera = cameras.single().ok();
    let world_picture = render_scale.image.as_ref().map(|image| {
        contexts
            .image_id(image)
            .unwrap_or_else(|| contexts.add_image(bevy_egui::EguiTextureHandle::Weak(image.id())))
    });
    let mut root = root_ui(&ctx);
    let central = egui::CentralPanel::no_frame()
        .show(&mut root, |ui| {
            if let Some(picture) = world_picture {
                let whole = ctx.viewport_rect();
                let uv = egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0));
                ui.painter().with_clip_rect(whole).image(picture, whole, uv, Color32::WHITE);
            }
            if let Some((cam, gt)) = camera
                && cam.is_active
            {
                if let Some(hit) = gui::surfaces(ui, &tree_rc.borrow(), (cam, gt), None) {
                    gui_hit = Some(hit);
                    if hit.1.is_button() {
                        boxes.input = Some(hit);
                    }
                }
                if let Some(hit) =
                    gui::billboards(ui, &tree_rc.borrow(), (cam, gt), gui_root, None, &mut boxes)
                {
                    gui_hit = Some(hit);
                }
                // Names and health bars over other characters' heads.
                let tree = tree_rc.borrow();
                let eye = gt.translation();
                let eye = playlibre_instance::Vec3::new(eye.x, eye.y, eye.z);
                let own = session.character().map(|c| c.model);
                let labels = gui::labels(ui, &tree, eye, session.local_player(), own);
                gui::overhead_labels(ui, (cam, gt), &labels);
            }
            playlibre_engine::view::VIEW_COVERED.store(false, std::sync::atomic::Ordering::Relaxed);
            if let Some(root) = gui_root {
                if let Some(hit) = gui::draw(ui, &tree_rc.borrow(), root, ui.max_rect(), None, &mut boxes) {
                    gui_hit = Some(hit);
                }
                let rects =
                    boxes.rects.iter().map(|(id, r)| (*id, [r.min.x, r.min.y, r.width(), r.height()]));
                session.set_gui_rects(rects.collect());
            }
            typed = text_field(ui, web, &mut tree_rc.borrow_mut(), &boxes);
            hotbar_hit = gui::hotbar(ui, &tree_rc.borrow(), &session.hotbar());
            if let Some((cam, gt)) = camera {
                let tree = tree_rc.borrow();
                for active in session.active_prompts() {
                    // Just above the part, so the character doesn't hide it.
                    let at = tree
                        .get_vec3(active.part, Property::Position)
                        .zip(tree.get_vec3(active.part, Property::Size))
                        .map(|(p, s)| Vec3::new(p.x, p.y + s.y / 2.0 + 1.5, p.z));
                    if let Some(at) = at
                        && let Ok(screen) = cam.world_to_viewport(gt, at)
                    {
                        let key = names::enum_item_name(EnumValue::KeyCode(active.key));
                        let above = prompt_hits
                            .iter()
                            .filter(|(p, _)| tree.parent(*p).ok().flatten() == Some(active.part));
                        let lift: f32 = above.map(|(_, r)| r.height() + 6.0).sum();
                        let rect = gui::draw_prompt(
                            ui,
                            &tree,
                            active.prompt,
                            key,
                            active.progress,
                            egui::pos2(screen.x, screen.y - lift),
                        );
                        prompt_hits.push((active.prompt, rect));
                    }
                }
            }
            if session.runtime().core_gui_enabled("Chat") {
                chat(ui, web, session, now);
            }
            if !web.paused && web.players_shown && session.runtime().core_gui_enabled("PlayerList") {
                player_list(ui, &tree_rc.borrow(), web.me);
            }
            ui.max_rect()
        })
        .inner;
    if let Some((id, enter)) = typed {
        session.focus_text_box(id, enter);
        web.typing = id;
        web.focus_typing = id.is_some();
    }

    // The loading screen, until the world is in.
    if web.loading.active() {
        let filling = playlibre_engine::view::VIEW_FILLING.load(std::sync::atomic::Ordering::Relaxed)
            || playlibre_engine::pipelines::building();
        // (A dropped connection has a page of its own here, see above.)
        let trouble = session
            .host_quiet()
            .filter(|q| *q >= std::time::Duration::from_secs(3))
            .map(|_| "Your connection is weak · still loading…");
        if web.loading.show(&ctx, central, now, session.joining(), filling, trouble) {
            web.loading.stop();
        }
        if let Some(text) = web.loading.take_finished() {
            session.note(text);
        }
    }
    playlibre_engine::view::LOADING_SCREEN
        .store(web.loading.hides_world(), std::sync::atomic::Ordering::Relaxed);
    if !web.loading.covering() {
        crate::game_menu::captions(&ctx, central, &captions);
        if web.paused {
            pause_menu(&ctx, web, session, central, &mut quality);
        } else {
            let chat = web.chat.may_chat() && session.online() && session.runtime().core_gui_enabled("Chat");
            top_bar(&ctx, web, central, chat);
        }
    }

    if !web.paused && !web.loading.covering() {
        web.touch.hidden = screen_touches.controls_hidden;
        web.touch.no_jump = screen_touches.jump_hidden;
        web.touch.actions =
            crate::touch::lay_out_actions(central, &screen_touches.buttons, screen_touches.jump_hidden);
        let input_rects: Vec<egui::Rect> = boxes.inputs.iter().map(|(_, _, r)| *r).collect();
        // A finger pressing on a part with a DragDetector drags it.
        let ray_at = |p: egui::Pos2| {
            let (cam, gt) = camera?;
            cam.viewport_to_world(gt, Vec2::new(p.x, p.y)).ok()
        };
        let touched = {
            let drags = |p: egui::Pos2| {
                ray_at(p)
                    .and_then(|ray| pick(&tree_rc.borrow(), ray))
                    .is_some_and(|part| session.draggable(part))
            };
            web.touch.show(&ctx, central, &input_rects, drags)
        };
        for drag in web.touch.take_drags() {
            match drag {
                crate::touch::DragTouch::Start(p) => {
                    if let Some(ray) = ray_at(p)
                        && let Some(part) = pick(&tree_rc.borrow(), ray)
                    {
                        let (o, d) = cursor_ray(ray);
                        session.drag_start(part, o, d, false);
                    }
                }
                crate::touch::DragTouch::Move(p) => {
                    if let Some(ray) = ray_at(p) {
                        let (o, d) = cursor_ray(ray);
                        session.drag_move(o, d, false);
                    }
                }
                crate::touch::DragTouch::End => session.drag_end(),
            }
        }
        for (id, phase, pos, processed) in touched {
            let phase = match phase {
                egui::TouchPhase::Start => playlibre_script::TouchPhase::Began,
                egui::TouchPhase::Move => playlibre_script::TouchPhase::Moved,
                egui::TouchPhase::End | egui::TouchPhase::Cancel => playlibre_script::TouchPhase::Ended,
            };
            let at = (pos - central.min) / gui::screen_px(&ctx, central);
            screen_touches.touches.push(playlibre_engine::devices::ScreenTouch {
                id,
                phase,
                x: at.x,
                y: at.y,
                processed,
            });
        }
        screen_touches.presses.extend(web.touch.take_presses());
        let stick = web.touch.stick(central);
        touch_input.stick = Vec2::new(stick.x, stick.y);
        touch_input.jump = web.touch.jump();
        let look = web.touch.take_look();
        touch_input.look += Vec2::new(look.x, -look.y);
        touch_input.zoom += web.touch.take_zoom();
    } else {
        web.touch.follow_touches(&ctx);
        web.touch.reset();
        touch_input.stick = Vec2::ZERO;
        touch_input.jump = false;
    }
    touch_input.touched = web.touch.seen;
    for (finger, at, tap) in web.touch.take_gui_taps() {
        let under = boxes.button_at(at).filter(|_| {
            central.contains(at) && ctx.layer_id_at(at).is_none_or(|l| l.order == egui::Order::Background)
        });
        match tap {
            crate::touch::GuiTap::Down => {
                if let Some(id) = under {
                    web.finger_buttons.insert(finger, id);
                    session.press_button(id, true);
                }
            }
            crate::touch::GuiTap::Up => {
                if let Some(id) = web.finger_buttons.remove(&finger)
                    && under == Some(id)
                {
                    session.press_button(id, false);
                    session.click_button(id);
                }
            }
            crate::touch::GuiTap::Cancel => {
                web.finger_buttons.remove(&finger);
            }
        }
    }

    // Who gets the mouse and keyboard this frame.
    let pointer = ctx.input(gui::pointer_pos);
    let over_view = pointer.is_some_and(|p| {
        central.contains(p) && ctx.layer_id_at(p).is_none_or(|l| l.order == egui::Order::Background)
    });
    let scrolling = boxes.scroll.filter(|_| over_view);
    capture.pointer = !over_view || scrolling.is_some() || web.loading.covering();
    capture.keyboard = ctx.egui_wants_keyboard_input() || web.loading.covering();
    if web.paused {
        capture.pointer = true;
        capture.keyboard = true;
    }
    if let Some((frame, max)) = scrolling {
        let delta = ctx.input(|i| i.smooth_scroll_delta);
        if delta != egui::Vec2::ZERO {
            scroll(&mut tree_rc.borrow_mut(), frame, delta, max);
        }
    }
    session.gui_hover(gui_hit.map(|(id, _)| id).filter(|_| over_view));
    let px = gui::screen_px(&ctx, central);
    session.set_viewport(central.width() / px, central.height() / px);

    // Where the mouse points, for scripts' `Player:GetMouse()`.
    let ray = pointer
        .filter(|_| over_view)
        .zip(camera)
        .and_then(|(pos, (cam, gt))| cam.viewport_to_world(gt, Vec2::new(pos.x, pos.y)).ok())
        .map(|ray| {
            let (o, d) = (ray.origin, ray.direction.as_vec3());
            playlibre_script::MouseRay {
                origin: V3::new(o.x, o.y, o.z),
                direction: V3::new(d.x, d.y, d.z),
                x: pointer.map_or(0.0, |p| (p.x - central.min.x) / px),
                y: pointer.map_or(0.0, |p| (p.y - central.min.y) / px),
            }
        });
    session.set_mouse(ray);
    // A game's own pointer picture, drawn over everything while over the view.
    let cursor_drawn = !web.paused
        && over_view
        && pointer.zip(session.mouse_icon()).is_some_and(|(at, icon)| gui::draw_cursor(&ctx, &icon, at));
    if turning.0
        && !cursor_drawn
        && session.mouse_behavior().shown
        && let Some(at) = pointer
    {
        draw_arrow(&ctx, at);
    }
    playlibre_engine::view::CURSOR_DRAWN.store(cursor_drawn, std::sync::atomic::Ordering::Relaxed);
    let on_hotbar = hotbar_hit.iter().copied().find(|(_, r)| pointer.is_some_and(|p| r.contains(p)));

    // GUI buttons: down when pressed on one, then up and a click when let go
    // over the same one.
    let button_under = boxes.input.filter(|(_, class)| class.is_button() && over_view).map(|(id, _)| id);
    if on_hotbar.is_none() {
        let (pressed, released) = ctx.input(|i| (i.pointer.primary_pressed(), i.pointer.primary_released()));
        if pressed && let Some(id) = button_under {
            web.pressed_button = Some(id);
            session.press_button(id, true);
        }
        if released
            && let Some(id) = web.pressed_button.take()
            && button_under == Some(id)
        {
            session.press_button(id, false);
            session.click_button(id);
        }
    } else {
        web.pressed_button = None;
    }

    // Mouse buttons for the input service.
    if over_view {
        let on_ui = boxes.input.is_some()
            || on_hotbar.is_some()
            || prompt_hits.iter().any(|(_, r)| pointer.is_some_and(|p| r.contains(p)));
        let presses: Vec<(playlibre_script::UserInput, bool)> = ctx.input(|i| {
            let mut presses = Vec::new();
            for (button, input) in [
                (egui::PointerButton::Primary, playlibre_script::UserInput::MouseButton1),
                (egui::PointerButton::Secondary, playlibre_script::UserInput::MouseButton2),
                (egui::PointerButton::Middle, playlibre_script::UserInput::MouseButton3),
            ] {
                if i.pointer.button_pressed(button) {
                    presses.push((input, true));
                }
                if i.pointer.button_released(button) {
                    presses.push((input, false));
                }
            }
            presses
        });
        for (input, down) in presses {
            session.gui_input(input, down);
            if down {
                session.input_began(input, on_ui);
            } else {
                session.input_ended(input, on_ui);
            }
        }
        let notches = match wheel.unit {
            bevy::input::mouse::MouseScrollUnit::Line => wheel.delta.y,
            bevy::input::mouse::MouseScrollUnit::Pixel => wheel.delta.y / 100.0,
        };
        if notches != 0.0 {
            session
                .input_changed(playlibre_script::InputChange::Wheel(notches), on_ui || scrolling.is_some());
        }
        let (dx, dy) = (motion.delta.x, motion.delta.y);
        if motion.delta != Vec2::ZERO {
            session.input_changed(playlibre_script::InputChange::Movement { dx, dy }, on_ui);
        }
        session.set_mouse_delta(dx, dy);
    } else {
        session.set_mouse_delta(0.0, 0.0);
    }

    // Letting go of a dragged GUI object off the view.
    if !over_view && session.is_gui_dragging() && ctx.input(|i| i.pointer.primary_released()) {
        session.gui_drag_end();
    }

    // Dragging parts with DragDetectors by mouse: press on one, move, let go.
    if !web.touch.has_pointer() && !web.paused {
        let (pressed, down, ctrl) =
            ctx.input(|i| (i.pointer.primary_pressed(), i.pointer.primary_down(), i.modifiers.ctrl));
        let ray = pointer
            .zip(camera)
            .and_then(|(pos, (cam, gt))| cam.viewport_to_world(gt, Vec2::new(pos.x, pos.y)).ok());
        if pressed
            && !session.is_dragging()
            && over_view
            && gui_hit.is_none()
            && on_hotbar.is_none()
            && let Some(ray) = ray
            && let Some(part) = pick(&tree_rc.borrow(), ray)
        {
            let (o, d) = cursor_ray(ray);
            session.drag_start(part, o, d, ctrl);
        } else if session.is_dragging() && down {
            if let Some(ray) = ray {
                let (o, d) = cursor_ray(ray);
                session.drag_move(o, d, ctrl);
            }
        } else if session.is_dragging() && !down {
            session.drag_end();
        }
    }

    // A click: a tool slot, a prompt, a text box or a part.
    let clicked = ctx.input(|i| i.pointer.primary_clicked()) && !web.touch.has_pointer();
    let on_prompt = prompt_hits.iter().copied().find(|(_, r)| pointer.is_some_and(|p| r.contains(p)));
    if clicked
        && over_view
        && let (Some(pos), Some((cam, gt))) = (pointer, camera)
        && let Ok(ray) = cam.viewport_to_world(gt, Vec2::new(pos.x, pos.y))
    {
        let text_box =
            boxes.input.or(gui_hit).filter(|(_, class)| *class == ClassKind::TextBox).map(|(id, _)| id);
        if let Some((slot, _)) = on_hotbar {
            session.toggle_tool(slot);
        } else if let Some((prompt, _)) = on_prompt {
            session.trigger_prompt(prompt);
        } else if let Some(id) = text_box {
            if web.typing != Some(id) {
                session.focus_text_box(Some(id), false);
                web.typing = Some(id);
                web.focus_typing = true;
            }
        } else if gui_hit.is_none()
            && let Some(part) = pick(&tree_rc.borrow(), ray)
        {
            session.click_part(part);
        }
    }
    Ok(())
}

fn join(
    engine: &mut EngineState,
    url: &str,
    title: &str,
    name: &str,
) -> Result<crate::socket::Watch, String> {
    let socket = crate::socket::Socket::connect(url)?;
    let watch = socket.watch();
    engine.session =
        Some(playlibre_engine::PlaySession::join_over(engine.tree.clone(), Box::new(socket), title, name)?);
    Ok(watch)
}

/// The part a ray from the camera hits first, as clicking picks it.
fn pick(tree: &InstanceTree, ray: Ray3d) -> Option<InstanceId> {
    let to = |v: Vec3| V3::new(v.x, v.y, v.z);
    let dir = ray.direction.as_vec3() * 10_000.0;
    playlibre_instance::geometry::raycast(tree, to(ray.origin), to(dir), |id| {
        tree.get_number(id, Property::Transparency).unwrap_or(0.0) < 1.0
    })
    .map(|hit| hit.part)
}

/// The whole page, to lay the screens out in.
fn draw_arrow(ctx: &egui::Context, at: egui::Pos2) {
    let place =
        |points: &[(f32, f32)]| points.iter().map(|&(x, y)| at + egui::vec2(x, y)).collect::<Vec<_>>();
    let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::new("game-cursor")));
    let none = egui::Stroke::NONE;
    painter.add(egui::Shape::convex_polygon(
        place(&[(0.0, 0.0), (0.0, 17.0), (12.0, 12.0)]),
        Color32::WHITE,
        none,
    ));
    painter.add(egui::Shape::convex_polygon(
        place(&[(3.0, 12.0), (7.0, 20.0), (10.0, 19.0), (7.0, 11.0)]),
        Color32::WHITE,
        none,
    ));
    let outline =
        place(&[(0.0, 0.0), (0.0, 17.0), (4.0, 13.0), (7.0, 20.0), (10.0, 19.0), (7.0, 12.0), (12.0, 12.0)]);
    painter.add(egui::Shape::closed_line(outline, egui::Stroke::new(1.0, Color32::BLACK)));
}

fn root_ui(ctx: &egui::Context) -> egui::Ui {
    egui::Ui::new(
        ctx.clone(),
        "playlibre-web-root".into(),
        egui::UiBuilder::new().layer_id(egui::LayerId::background()).max_rect(ctx.content_rect()),
    )
}

/// Moves a scrolling frame's canvas by the mouse wheel, only the ways it scrolls.
fn scroll(tree: &mut InstanceTree, frame: InstanceId, delta: egui::Vec2, max: egui::Vec2) {
    let (sideways, upright) = gui::scroll_axes(tree, frame);
    let delta = match (sideways, upright) {
        (true, false) => egui::vec2(delta.x + delta.y, 0.0),
        _ => egui::vec2(if sideways { delta.x } else { 0.0 }, if upright { delta.y } else { 0.0 }),
    };
    if let Ok(PropertyValue::Vec2(at)) = tree.get(frame, Property::CanvasPosition) {
        let next = playlibre_instance::Vec2::new(
            (at.x - delta.x).clamp(0.0, max.x.max(0.0)),
            (at.y - delta.y).clamp(0.0, max.y.max(0.0)),
        );
        if next != at {
            let _ = tree.set(frame, Property::CanvasPosition, PropertyValue::Vec2(next));
        }
    }
}

/// Typing into the game's text box that has the keyboard. Returns a change
/// of focus to pass on: the box (or none) and whether Enter was pressed.
fn text_field(
    ui: &mut egui::Ui,
    web: &mut Web,
    tree: &mut InstanceTree,
    boxes: &gui::TextBoxes,
) -> Option<(Option<InstanceId>, bool)> {
    let id = web.typing?;
    let Some(&(_, rect)) = boxes.found.iter().find(|(b, _)| *b == id) else {
        // It was hidden or removed: stop typing.
        return Some((None, false));
    };
    let focus = std::mem::take(&mut web.focus_typing);
    gui::text_box_field(ui, tree, id, rect, focus).map(|enter| (None, enter))
}

/// Below the menu button: what was said, and a line to type in, opened
/// with `/` or the chat button.
fn chat(ui: &mut egui::Ui, web: &mut Web, session: &mut playlibre_engine::PlaySession, now: f64) {
    if !session.online() {
        return;
    }
    let view = ui.max_rect();
    let may = web.chat.may_chat();
    if may
        && !web.chat_open
        && web.typing.is_none()
        && !web.paused
        && !ui.ctx().egui_wants_keyboard_input()
        && ui.input(|i| i.key_pressed(Key::Slash))
    {
        web.chat_open = true;
        web.focus_chat = true;
        ui.ctx().input_mut(|i| i.events.retain(|e| !matches!(e, egui::Event::Text(t) if t == "/")));
    }
    let open = web.chat_open && may;
    let width = (view.width() - 20.0).clamp(200.0, 360.0);
    let level = web.chat;
    egui::Area::new(egui::Id::new("chat"))
        .fixed_pos(view.left_top() + egui::vec2(10.0, 10.0 + BAR + 8.0 + 6.0))
        .order(egui::Order::Middle)
        .show(ui.ctx(), |ui| {
            ui.set_max_width(width);
            let recent: Vec<(String, String)> = web
                .lines
                .iter()
                .rev()
                .filter(|(_, _, at)| open || now - at < CHAT_FADE)
                .take(if open { SHOWN_OPEN } else { SHOWN_CLOSED })
                .map(|(who, text, _)| (who.clone(), text.clone()))
                .collect();
            let hint = level == ChatLevel::Guest
                && web.lines.is_empty()
                && !web.loading.covering()
                && now - *web.hint_at.get_or_insert(now) < CHAT_FADE;
            if !open && recent.is_empty() && !hint {
                return;
            }
            let fill = theme::see_through(20, 24, 30, if open { 190 } else { 140 });
            let lines = |ui: &mut egui::Ui| {
                ui.set_width(width - 16.0);
                for (who, text) in recent.iter().rev() {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new(format!("{who}:"))
                                .strong()
                                .color(crate::game_menu::name_colour(who)),
                        );
                        ui.label(RichText::new(level.shown(text)).color(Color32::WHITE));
                    });
                }
                if hint {
                    ui.label(RichText::new("Sign in to chat").color(Color32::LIGHT_GRAY).size(12.0));
                }
            };
            if !open {
                let print = (&recent, hint, level, fill, width.to_bits(), theme::dark());
                crate::gui_pieces::same(ui, egui::Id::new("chat-lines"), hash(&print), |ui| {
                    egui::Frame::popup(ui.style()).fill(fill).show(ui, lines);
                });
                return;
            }
            egui::Frame::popup(ui.style()).fill(fill).show(ui, |ui| {
                lines(ui);
                let field = egui::TextEdit::singleline(&mut web.draft)
                    .char_limit(playlibre_engine::chat::MAX_CHAT)
                    .hint_text("Chat")
                    .desired_width(f32::INFINITY);
                let response = ui.add(field);
                if std::mem::take(&mut web.focus_chat) {
                    response.request_focus();
                }
                if response.lost_focus() {
                    if ui.input(|i| i.key_pressed(Key::Enter)) {
                        let typed = level.shown(&std::mem::take(&mut web.draft));
                        if let (Some(said), Some(me)) = (session.say(&typed), web.me) {
                            let name = session.runtime().tree().borrow().name(me).unwrap_or("?").to_owned();
                            web.lines.push_back((name, said, now));
                        }
                    }
                    web.chat_open = false;
                }
            });
        });
}

/// The menu and chat buttons in the top left.
fn top_bar(ctx: &egui::Context, web: &mut Web, view: egui::Rect, chat: bool) {
    let count = 2.0 + f32::from(u8::from(chat));
    let bar = egui::Rect::from_min_size(
        view.min + egui::vec2(10.0, 10.0),
        egui::vec2(BAR * count + 8.0, BAR + 8.0),
    );
    let full = full_screen(ctx);
    let print = hash(&(
        chat,
        web.chat_open,
        full,
        theme::dark(),
        [bar.min.x, bar.min.y, bar.max.x, bar.max.y].map(f32::to_bits),
    ));
    egui::Area::new("game-menu-button".into()).fixed_pos(bar.min).show(ctx, |ui| {
        crate::gui_pieces::same(ui, egui::Id::new("game-menu-bar"), print, |ui| {
            top_bar_buttons(ui, web, bar, chat, full)
        });
    });
}

fn top_bar_buttons(ui: &mut egui::Ui, web: &mut Web, bar: egui::Rect, chat: bool, full: bool) {
    theme::hud_back(ui.painter(), bar);
    ui.scope_builder(egui::UiBuilder::new().max_rect(bar.shrink(4.0)), |ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.horizontal(|ui| {
            if theme::hud_button(ui, icon::LIST, "Menu", false, BAR).clicked() {
                web.paused = true;
                web.tab = MenuTab::Players;
            }
            if chat && theme::hud_button(ui, icon::CHAT_CIRCLE, "Chat", web.chat_open, BAR).clicked() {
                web.chat_open = !web.chat_open;
                web.focus_chat = web.chat_open;
            }
            let glyph = if full { icon::CORNERS_IN } else { icon::CORNERS_OUT };
            if theme::hud_button(ui, glyph, "Full screen", full, BAR).clicked() {
                set_full_screen(!full);
            }
        });
    });
}

fn hash(of: &impl std::hash::Hash) -> u64 {
    use std::hash::BuildHasher;
    foldhash::fast::FixedState::with_seed(0x53).hash_one(of)
}

fn full_screen(ctx: &egui::Context) -> bool {
    thread_local! {
        static FULL: std::cell::Cell<(egui::Rect, bool)> = const { std::cell::Cell::new((egui::Rect::NOTHING, false)) };
    }
    let size = ctx.viewport_rect();
    let (was, full) = FULL.get();
    if was == size {
        return full;
    }
    let full = web_sys::window().and_then(|w| w.document()).and_then(|d| d.fullscreen_element()).is_some();
    FULL.set((size, full));
    full
}

fn set_full_screen(on: bool) {
    let Some(document) = web_sys::window().and_then(|w| w.document()) else { return };
    if on {
        if let Some(page) = document.document_element() {
            let _ = page.request_fullscreen();
        }
    } else {
        document.exit_fullscreen();
    }
}

/// The menu Esc opens: who is playing, graphics, and resetting or leaving.
fn pause_menu(
    ctx: &egui::Context,
    web: &mut Web,
    session: &mut playlibre_engine::PlaySession,
    view: egui::Rect,
    quality: &mut GraphicsQuality,
) {
    let can_reset = session.can_reset();
    let mut confirmed = false;
    if !ctx.egui_wants_keyboard_input() {
        ctx.input_mut(|i| {
            if web.confirm.is_some() {
                confirmed = i.consume_key(Modifiers::NONE, Key::Enter);
            } else if can_reset && i.consume_key(Modifiers::NONE, Key::R) {
                web.confirm = Some(Confirm::Reset);
            } else if i.consume_key(Modifiers::NONE, Key::L) {
                web.confirm = Some(Confirm::Leave);
            }
        });
    }
    egui::Area::new("game-menu-shade".into()).fixed_pos(view.min).order(egui::Order::Middle).show(
        ctx,
        |ui| {
            let (rect, response) = ui.allocate_exact_size(view.size(), egui::Sense::click());
            let shade = if theme::dark() {
                Color32::from_black_alpha(130)
            } else {
                Color32::from_rgba_unmultiplied(10, 40, 80, 110)
            };
            ui.painter().rect_filled(rect, 0.0, shade);
            if response.clicked() && web.confirm.take().is_none() {
                web.paused = false;
            }
        },
    );
    let height = 40.0;
    let margin = 20;
    let width =
        (view.width() - 24.0 - 2.0 * margin as f32).min(if web.confirm.is_some() { 380.0 } else { 560.0 });
    egui::Area::new("game-menu".into())
        .order(egui::Order::Foreground)
        .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
        .show(ctx, |ui| {
            theme::game_style(ui);
            theme::game_panel().inner_margin(egui::Margin::same(margin)).show(ui, |ui| {
                ui.set_width(width);
                if let Some(ask) = web.confirm {
                    let (question, yes, kind, glyph) = match ask {
                        Confirm::Leave => ("Leave the game?", "Leave", theme::Kind::Danger, icon::SIGN_OUT),
                        Confirm::Reset => (
                            "Reset your character?",
                            "Reset character",
                            theme::Kind::Primary,
                            icon::ARROW_CLOCKWISE,
                        ),
                    };
                    ui.vertical_centered(|ui| {
                        ui.label(
                            RichText::new(question).font(theme::light(24.0)).color(theme::game_heading()),
                        );
                    });
                    ui.add_space(14.0);
                    ui.columns(2, |c| {
                        if theme::wide_button(&mut c[0], theme::Kind::Plain, "", "Cancel", height).clicked() {
                            web.confirm = None;
                        }
                        if theme::wide_button(&mut c[1], kind, glyph, yes, height).clicked() {
                            confirmed = true;
                        }
                    });
                    return;
                }
                ui.horizontal(|ui| {
                    for (tab, glyph, label) in [
                        (MenuTab::Players, icon::USERS, "Players"),
                        (MenuTab::Settings, icon::GEAR, "Settings"),
                    ] {
                        if theme::tab(ui, glyph, label, web.tab == tab).clicked() {
                            web.tab = tab;
                        }
                    }
                });
                ui.separator();
                let room = (view.height() - height - 2.0 * margin as f32 - 120.0).clamp(60.0, 340.0);
                egui::ScrollArea::vertical()
                    .id_salt("game-menu-page")
                    .max_height(room)
                    .min_scrolled_height(room)
                    .auto_shrink([false, true])
                    .show(ui, |ui| match web.tab {
                        MenuTab::Players => menu_players(ui, &session.runtime().tree().borrow(), web.me),
                        MenuTab::Settings => {
                            ui.vertical_centered(|ui| {
                                crate::game_menu::graphics_picker(ui, quality);
                                ui.add_space(10.0);
                                crate::game_menu::volume_slider(ui);
                                ui.add_space(10.0);
                                crate::game_menu::access_picker(ui, false);
                                ui.add_space(10.0);
                                if crate::game_menu::send_button(ui, &web.sending) {
                                    let game = web.title.clone().unwrap_or_default();
                                    crate::report::send(web.sending.clone(), game, String::new(), quality);
                                }
                            });
                        }
                    });
                ui.separator();
                let mut buttons = Vec::new();
                if can_reset {
                    buttons.push((
                        theme::Kind::Plain,
                        icon::ARROW_CLOCKWISE,
                        "Reset character",
                        "R",
                        Some(Confirm::Reset),
                    ));
                }
                buttons.push((theme::Kind::Danger, icon::SIGN_OUT, "Leave", "L", Some(Confirm::Leave)));
                buttons.push((theme::Kind::Primary, icon::PLAY, "Resume", "Esc", None));
                ui.columns(buttons.len(), |c| {
                    for (ui, (kind, glyph, label, key, ask)) in c.iter_mut().zip(buttons) {
                        let glyph =
                            if theme::wide_button_fit(ui, glyph, label, height) <= ui.available_width() {
                                glyph
                            } else {
                                ""
                            };
                        if theme::wide_button(ui, kind, glyph, label, height).clicked() {
                            match ask {
                                Some(ask) => web.confirm = Some(ask),
                                None => web.paused = false,
                            }
                        }
                        ui.vertical_centered(|ui| {
                            ui.label(RichText::new(key).small().color(theme::game_muted()))
                        });
                    }
                });
            });
        });
    if confirmed {
        match web.confirm.take() {
            Some(Confirm::Reset) => session.reset_character(),
            Some(Confirm::Leave) => leave(),
            None => {}
        }
        web.paused = false;
    }
}

fn menu_players(ui: &mut egui::Ui, tree: &InstanceTree, me: Option<InstanceId>) {
    let me = me.and_then(|p| tree.name(p).ok()).map(str::to_owned);
    let rows = crate::game_menu::player_rows(tree);
    for (name, _, team) in &rows.0 {
        let mine = me.as_deref() == Some(name.as_str());
        ui.horizontal(|ui| {
            ui.set_min_height(34.0);
            let (dot, _) = ui.allocate_exact_size(egui::vec2(26.0, 26.0), egui::Sense::hover());
            let colour = team
                .and_then(|t| crate::game_menu::team_colour(tree, t))
                .unwrap_or_else(|| crate::game_menu::name_colour(name));
            ui.painter().circle_filled(dot.center(), 12.0, colour);
            let initial = name.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default();
            ui.painter().text(
                dot.center(),
                egui::Align2::CENTER_CENTER,
                initial,
                theme::display_bold(13.0),
                Color32::WHITE,
            );
            let text = RichText::new(name).color(theme::game_text());
            ui.label(if mine { text.strong() } else { text });
            if mine {
                ui.label(RichText::new("You").small().color(theme::game_muted()));
            }
        });
    }
}

/// Everyone's `leaderstats` in the top right, shown with Tab.
fn player_list(ui: &mut egui::Ui, tree: &InstanceTree, me: Option<InstanceId>) {
    let list = crate::game_menu::player_rows(tree);
    let (rows, columns) = (&list.0, &list.1);
    if rows.is_empty() {
        return;
    }
    let me = me.and_then(|p| tree.name(p).ok());
    let rect = ui.max_rect();
    let teams: Vec<_> =
        rows.iter().filter_map(|r| r.2).map(|t| crate::game_menu::team_colour(tree, t)).collect();
    let print = hash(&(
        &*list,
        &teams,
        me,
        theme::dark(),
        [rect.right(), rect.top(), rect.height()].map(f32::to_bits),
    ));
    egui::Area::new(egui::Id::new("leaderboard"))
        .fixed_pos(egui::pos2(rect.right() - 12.0, rect.top() + 12.0))
        .pivot(egui::Align2::RIGHT_TOP)
        .show(ui.ctx(), |ui| {
            crate::gui_pieces::same(ui, egui::Id::new("leaderboard-rows"), print, |ui| {
                theme::game_style(ui);
                let fill = if theme::dark() {
                    theme::see_through(25, 27, 29, 180)
                } else {
                    theme::see_through(248, 252, 255, 230)
                };
                egui::Frame::popup(ui.style()).fill(fill).show(ui, |ui| {
                    egui::ScrollArea::vertical().max_height(rect.height() * 0.6).show(ui, |ui| {
                        egui::Grid::new("leaderboard-grid").spacing([16.0, 4.0]).show(ui, |ui| {
                            if !columns.is_empty() {
                                ui.label("");
                                for c in columns {
                                    ui.label(RichText::new(c).strong().color(theme::game_heading()));
                                }
                                ui.end_row();
                            }
                            let mut last_team = None;
                            for (name, stats, team) in rows {
                                if *team != last_team {
                                    last_team = *team;
                                    let (label, color) = match team {
                                        Some(t) => (
                                            tree.name(*t).unwrap_or("?").to_owned(),
                                            crate::game_menu::team_colour(tree, *t).unwrap_or(Color32::WHITE),
                                        ),
                                        None => ("Neutral".to_owned(), theme::game_muted()),
                                    };
                                    ui.label(RichText::new(label).strong().color(color));
                                    ui.end_row();
                                }
                                let mine = me == Some(name.as_str());
                                let text = RichText::new(name).color(if theme::dark() {
                                    theme::CORE_TEXT
                                } else if mine {
                                    theme::ACCENT_DEEP
                                } else {
                                    theme::TEXT
                                });
                                ui.label(if mine { text.strong() } else { text });
                                for c in columns {
                                    let v = stats
                                        .iter()
                                        .find(|(n, _)| n == c)
                                        .map(|(_, v)| v.as_str())
                                        .unwrap_or("-");
                                    ui.label(RichText::new(v).color(if theme::dark() {
                                        theme::CORE_TEXT
                                    } else {
                                        theme::AMBER
                                    }));
                                }
                                ui.end_row();
                            }
                        });
                    });
                });
            });
        });
}

/// Back to the game's page on the site.
fn leave() {
    let Some(window) = web_sys::window() else { return };
    let _ = js_sys::Reflect::set(&window, &"playlibreLeaving".into(), &true.into());
    let back = window
        .document()
        .and_then(|d| d.get_element_by_id("back"))
        .and_then(|e| e.get_attribute("href"))
        .unwrap_or_else(|| "/".to_owned());
    let _ = window.location().set_href(&back);
}

/// The game is over or the connection went: say so, with a way back in.
fn ended(ctx: &egui::Context, why: &str) {
    if let Some(window) = web_sys::window() {
        let _ = js_sys::Reflect::set(&window, &"playlibreLeaving".into(), &true.into());
    }
    egui::CentralPanel::no_frame().show(&mut root_ui(ctx), |ui| {
        let rect = ui.max_rect();
        ui.painter().rect_filled(rect, 0.0, Color32::from_black_alpha(170));
        egui::Area::new(egui::Id::new("ended")).anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO).show(
            ctx,
            |ui| {
                ui.vertical_centered(|ui| {
                    ui.label(RichText::new(why).size(22.0).color(Color32::WHITE));
                    ui.add_space(12.0);
                    if ui.button(RichText::new("Play again").size(18.0)).clicked()
                        && let Some(location) = web_sys::window().map(|w| w.location())
                    {
                        let _ = location.reload();
                    }
                });
            },
        );
    });
}

/// A camera ray as the engine takes cursor rays: origin and unit direction.
fn cursor_ray(ray: Ray3d) -> (V3, V3) {
    let (o, d) = (ray.origin, ray.direction.as_vec3());
    (V3::new(o.x, o.y, o.z), V3::new(d.x, d.y, d.z))
}
