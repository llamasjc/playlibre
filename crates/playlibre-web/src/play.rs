//! What a player sees and does on top of the 3D view while playing: the
//! game's own GUIs, tools, prompts, chat and the loading screen. The same
//! drawing code as the app (`gui`, `loading`, `theme`); this is the glue the
//! app's editor screen does there.

use std::collections::VecDeque;

use bevy::prelude::*;
use bevy_egui::EguiContexts;
use bevy_egui::egui::{self, Color32, Key, RichText};
use playlibre_engine::view::{CameraRig, EngineState, InputCapture};
use playlibre_instance::{
    ClassKind, EnumValue, InstanceId, InstanceTree, Property, PropertyValue, Vec3 as V3,
};
use playlibre_script::names;

use crate::gui;

/// Lines of chat kept on screen.
const CHAT_KEPT: usize = 60;

/// The page's own state.
#[derive(Default)]
pub struct Web {
    pub loading: crate::loading::Loading,
    pub started_loading: bool,
    /// The game's name, for the loading screen.
    pub title: Option<String>,
    /// Whether this player may chat (signed in, and their account allows it).
    pub chat_allowed: bool,
    pub(crate) typing: Option<InstanceId>,
    pub(crate) focus_typing: bool,
    pub(crate) pressed_button: Option<InstanceId>,
    pub(crate) chat: VecDeque<(String, String)>,
    pub(crate) draft: String,
    pub(crate) chatting: bool,
    pub(crate) me: Option<InstanceId>,
    pub socket: Option<crate::socket::Watch>,
    pub join: Option<(String, String, String)>,
    pub(crate) frames: u32,
    pub(crate) shown: bool,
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
) -> Result {
    let ctx = contexts.ctx_mut()?.clone();
    web.frames += 1;
    if web.frames > 3
        && let Some((url, title, name)) = web.join.take()
    {
        match join(&mut engine, &url, &title, &name) {
            Ok(watch) => web.socket = Some(watch),
            Err(why) => web_sys::console::error_1(&why.into()),
        }
    }
    if !crate::theme::install(&ctx) {
        ctx.request_repaint();
        return Ok(());
    }
    if !web.shown {
        web.shown = true;
        if let Some(start) =
            web_sys::window().and_then(|w| w.document()).and_then(|d| d.get_element_by_id("start"))
        {
            let _ = start.set_attribute("hidden", "");
        }
    }
    let now = time.elapsed_secs_f64();
    let engine = &mut *engine;
    let web = &mut *web;
    let tree_rc = engine.tree.clone();
    if !web.started_loading {
        web.started_loading = true;
        web.loading.start(now, web.title.clone(), None);
    }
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
    if session.disconnected() {
        let (opened, reason) = web.socket.as_ref().map(|s| s.why()).unwrap_or_default();
        let why = match (opened, reason.is_empty()) {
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
            web.chat.push_back((tree.name(from).unwrap_or("?").to_owned(), text));
        }
        while web.chat.len() > CHAT_KEPT {
            web.chat.pop_front();
        }
    }
    let gui_root = session.player_gui();
    // A script may have moved the keyboard to another text box, or away.
    let focused = session.focused_text_box();
    if focused != web.typing {
        web.typing = focused;
        web.focus_typing = focused.is_some();
    }
    let mut boxes = gui::TextBoxes { typing: web.typing, ..Default::default() };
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
                chat(ui, web, session);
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
        let filling = playlibre_engine::view::VIEW_FILLING.load(std::sync::atomic::Ordering::Relaxed);
        if web.loading.show(&ctx, central, now, session.joining(), filling) {
            web.loading.stop();
        }
        if let Some(text) = web.loading.take_finished() {
            session.note(text);
        }
    }
    playlibre_engine::view::LOADING_SCREEN
        .store(web.loading.covering(), std::sync::atomic::Ordering::Relaxed);

    // Who gets the mouse and keyboard this frame.
    let pointer = ctx.input(gui::pointer_pos);
    let over_view = pointer.is_some_and(|p| {
        central.contains(p) && ctx.layer_id_at(p).is_none_or(|l| l.order == egui::Order::Background)
    });
    let scrolling = boxes.scroll.filter(|_| over_view);
    capture.pointer = !over_view || scrolling.is_some() || web.loading.covering();
    capture.keyboard = ctx.egui_wants_keyboard_input() || web.loading.covering();
    if let Some((frame, max)) = scrolling {
        let delta = ctx.input(|i| i.smooth_scroll_delta);
        if delta != egui::Vec2::ZERO {
            scroll(&mut tree_rc.borrow_mut(), frame, delta, max);
        }
    }
    session.gui_hover(gui_hit.map(|(id, _)| id).filter(|_| over_view));
    session.set_viewport(central.width(), central.height());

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
                x: pointer.map_or(0.0, |p| p.x - central.min.x),
                y: pointer.map_or(0.0, |p| p.y - central.min.y),
            }
        });
    session.set_mouse(ray);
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
    }

    // A click: a tool slot, a prompt, a text box or a part.
    let clicked = ctx.input(|i| i.pointer.primary_clicked());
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
    let mut text = tree.get_string(id, Property::Text).unwrap_or_default().to_owned();
    let size = tree.get_number(id, Property::TextSize).unwrap_or(14.0).max(1.0) as f32;
    let c =
        tree.get_color(id, Property::TextColor).unwrap_or(playlibre_instance::Color3::new(0.1, 0.16, 0.2));
    let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    let hint = tree.get_string(id, Property::PlaceholderText).unwrap_or_default().to_owned();
    let field = egui::TextEdit::singleline(&mut text)
        .frame(egui::Frame::NONE)
        .font(egui::FontId::proportional(size))
        .text_color(Color32::from_rgb(byte(c.r), byte(c.g), byte(c.b)))
        .hint_text(hint)
        .horizontal_align(egui::Align::Center)
        .vertical_align(egui::Align::Center);
    let response = ui.put(rect, field);
    if std::mem::take(&mut web.focus_typing) {
        response.request_focus();
    }
    if response.changed() {
        let _ = tree.set(id, Property::Text, PropertyValue::String(text));
    }
    if response.lost_focus() {
        let enter = ui.input(|i| i.key_pressed(Key::Enter));
        return Some((None, enter));
    }
    None
}

/// The chat in the top left: what others said, and (for players who may
/// chat) a line to type in, opened with `/`.
fn chat(ui: &mut egui::Ui, web: &mut Web, session: &mut playlibre_engine::PlaySession) {
    if !session.online() {
        return;
    }
    let rect = ui.max_rect();
    egui::Area::new(egui::Id::new("chat"))
        .fixed_pos(rect.min + egui::vec2(12.0, 12.0))
        .order(egui::Order::Middle)
        .show(ui.ctx(), |ui| {
            ui.set_max_width(380.0);
            egui::Frame::new().fill(Color32::from_black_alpha(90)).corner_radius(6).inner_margin(8).show(
                ui,
                |ui| {
                    for (name, text) in web.chat.iter().rev().take(8).collect::<Vec<_>>().into_iter().rev() {
                        ui.label(RichText::new(format!("{name}: {text}")).color(Color32::WHITE).size(14.0));
                    }
                    if !web.chat_allowed {
                        if web.chat.is_empty() {
                            ui.label(
                                RichText::new("Sign in on playlibre.net to chat")
                                    .color(Color32::LIGHT_GRAY)
                                    .size(12.0),
                            );
                        }
                        return;
                    }
                    if !web.chatting {
                        let open = ui.input(|i| i.key_pressed(Key::Slash)) && web.typing.is_none();
                        let pressed = ui.button(RichText::new("Chat (/)").size(12.0)).clicked();
                        if open || pressed {
                            web.chatting = true;
                        }
                        return;
                    }
                    let line = ui.add(
                        egui::TextEdit::singleline(&mut web.draft)
                            .hint_text("Say something")
                            .desired_width(340.0),
                    );
                    line.request_focus();
                    if line.lost_focus() {
                        if ui.input(|i| i.key_pressed(Key::Enter)) {
                            let typed = std::mem::take(&mut web.draft);
                            if let (Some(said), Some(me)) = (session.say(&typed), web.me) {
                                let name =
                                    session.runtime().tree().borrow().name(me).unwrap_or("?").to_owned();
                                web.chat.push_back((name, said));
                            }
                        }
                        web.chatting = false;
                    }
                },
            );
        });
}

/// The game is over or the connection went: say so, with a way back in.
fn ended(ctx: &egui::Context, why: &str) {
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
