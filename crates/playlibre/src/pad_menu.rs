use bevy::input::gamepad::{Gamepad, GamepadButton};
use bevy::prelude::*;
use bevy_egui::{EguiContext, EguiContexts, EguiInput, PrimaryEguiContext, egui};
use playlibre_engine::devices::PadsInMenu;
use playlibre_engine::view::EngineState;

const FIRST_REPEAT: f32 = 0.4;
const REPEAT: f32 = 0.12;
const PUSH: f32 = 0.5;

#[derive(Default)]
pub struct Held {
    key: Option<egui::Key>,
    next: f32,
}

#[derive(Resource, Default)]
pub struct PadFocus {
    moved: bool,
    last: Option<egui::Id>,
}

fn key(key: egui::Key, pressed: bool, modifiers: egui::Modifiers) -> egui::Event {
    egui::Event::Key { key, physical_key: None, pressed, repeat: false, modifiers }
}

fn tap(events: &mut Vec<egui::Event>, k: egui::Key) {
    events.push(key(k, true, egui::Modifiers::NONE));
    events.push(key(k, false, egui::Modifiers::NONE));
}

pub fn direction(pads: &[&Gamepad]) -> Option<egui::Key> {
    use GamepadButton as B;
    for pad in pads {
        for (button, k) in [
            (B::DPadUp, egui::Key::ArrowUp),
            (B::DPadDown, egui::Key::ArrowDown),
            (B::DPadLeft, egui::Key::ArrowLeft),
            (B::DPadRight, egui::Key::ArrowRight),
        ] {
            if pad.pressed(button) {
                return Some(k);
            }
        }
        let stick = pad.left_stick();
        if stick.length() >= PUSH {
            return Some(if stick.x.abs() > stick.y.abs() {
                if stick.x > 0.0 { egui::Key::ArrowRight } else { egui::Key::ArrowLeft }
            } else if stick.y > 0.0 {
                egui::Key::ArrowUp
            } else {
                egui::Key::ArrowDown
            });
        }
    }
    None
}

#[allow(clippy::too_many_arguments)]
pub fn navigate(
    engine: Option<NonSend<EngineState>>,
    editor: Option<NonSend<crate::Editor>>,
    gamepads: Query<&Gamepad>,
    time: Res<Time>,
    mut in_menu: ResMut<PadsInMenu>,
    mut focus: ResMut<PadFocus>,
    mut contexts: Query<(&mut EguiInput, &mut EguiContext), With<PrimaryEguiContext>>,
    mut held: Local<Held>,
) {
    let playing = engine.as_ref().is_some_and(|e| e.session.is_some());
    let paused = editor.as_ref().is_some_and(|e| e.paused);
    let player_mode = editor.as_ref().is_some_and(|e| e.player_mode);
    in_menu.0 = playing && paused;
    let pads: Vec<&Gamepad> = gamepads.iter().collect();
    let Ok((mut input, mut ctx)) = contexts.single_mut() else { return };
    let events = &mut input.0.events;
    let pressed = |b: GamepadButton| pads.iter().any(|p| p.just_pressed(b));
    let released = |b: GamepadButton| pads.iter().any(|p| p.just_released(b));
    if pressed(GamepadButton::Start) && (!playing || player_mode) {
        tap(events, egui::Key::Escape);
    }
    if playing && !paused {
        *held = Held::default();
        return;
    }
    if pressed(GamepadButton::East) {
        tap(events, egui::Key::Escape);
    }
    if pressed(GamepadButton::South) {
        events.push(key(egui::Key::Enter, true, egui::Modifiers::NONE));
    }
    if released(GamepadButton::South) {
        events.push(key(egui::Key::Enter, false, egui::Modifiers::NONE));
    }
    for (button, modifiers) in [
        (GamepadButton::LeftTrigger, egui::Modifiers::SHIFT),
        (GamepadButton::RightTrigger, egui::Modifiers::NONE),
    ] {
        if pressed(button) {
            events.push(key(egui::Key::Tab, true, modifiers));
            events.push(key(egui::Key::Tab, false, modifiers));
            focus.moved = true;
        }
    }
    let now = time.elapsed_secs();
    let dir = direction(&pads);
    let send = match dir {
        None => false,
        Some(k) if held.key != Some(k) => {
            held.next = now + FIRST_REPEAT;
            true
        }
        Some(_) if now >= held.next => {
            held.next = now + REPEAT;
            true
        }
        Some(_) => false,
    };
    held.key = dir;
    if let Some(k) = dir.filter(|_| send) {
        let nothing_focused = ctx.get_mut().memory(|m| m.focused().is_none());
        tap(events, if nothing_focused { egui::Key::Tab } else { k });
        focus.moved = true;
    }
}

pub fn follow_focus(mut contexts: EguiContexts, mut focus: ResMut<PadFocus>) -> Result {
    let ctx = contexts.ctx_mut()?;
    let now = ctx.memory(|m| m.focused());
    if now != focus.last && std::mem::take(&mut focus.moved) {
        if let Some(response) = now.and_then(|id| ctx.read_response(id)) {
            response.scroll_to_me(None);
        }
    }
    focus.last = now;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::input::gamepad::{GamepadAxis, GamepadInput};

    #[test]
    fn dpad_and_stick_pick_a_direction() {
        let mut p = Gamepad::default();
        assert_eq!(direction(&[&p]), None);
        p.digital_mut().press(GamepadButton::DPadLeft);
        assert_eq!(direction(&[&p]), Some(egui::Key::ArrowLeft));
        p.digital_mut().release(GamepadButton::DPadLeft);
        p.analog_mut().set(GamepadInput::Axis(GamepadAxis::LeftStickY), -0.9);
        p.analog_mut().set(GamepadInput::Axis(GamepadAxis::LeftStickX), 0.3);
        assert_eq!(direction(&[&p]), Some(egui::Key::ArrowDown));
        p.analog_mut().set(GamepadInput::Axis(GamepadAxis::LeftStickY), 0.2);
        p.analog_mut().set(GamepadInput::Axis(GamepadAxis::LeftStickX), 0.2);
        assert_eq!(direction(&[&p]), None);
    }
}
