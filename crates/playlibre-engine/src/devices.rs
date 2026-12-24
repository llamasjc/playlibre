//! Playing without a keyboard and mouse: game controllers, and the
//! on-screen controls the host app draws on touch screens.
//!
//! A controller's left stick walks, the right stick looks round, A (the
//! bottom button) jumps, the right trigger clicks (it uses the tool in
//! hand), X (the left button) uses a prompt, Y (the top one) takes out the
//! first tool, the shoulder buttons swing the camera and the d-pad zooms.
//! Scripts hear every button, stick and trigger as the first controller's.
//!
//! While a GUI object is selected (the GUI service's SelectedObject), the
//! controller moves round the game's GUI instead: the d-pad and left stick
//! go from object to object, A presses the selected one and B lets go. The
//! back (select) button, or `\` on a keyboard, starts and stops that.

#[cfg(feature = "view")]
use bevy::input::gamepad::{Gamepad, GamepadButton};
use bevy::prelude::*;

/// Walking and looking from the on-screen touch controls, which the host
/// app fills in each frame.
#[derive(Resource, Default, Debug, Clone, Copy, PartialEq)]
pub struct VirtualInput {
    /// The on-screen stick: x to the right, y forwards, each -1 to 1.
    pub stick: Vec2,
    /// The on-screen jump button is held.
    pub jump: bool,
    /// How far fingers dragged to look round since it was last used, in
    /// points (x to the right, y up).
    pub look: Vec2,
    /// Pinching, in mouse-wheel lines (positive zooms in).
    pub zoom: f32,
    /// The screen has been touched since the game started.
    pub touched: bool,
}

/// A finger on the screen this frame, for scripts' touch events.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScreenTouch {
    pub id: u64,
    pub phase: playlibre_script::TouchPhase,
    /// Where, in pixels from the 3D view's top left corner.
    pub x: f32,
    pub y: f32,
    /// The game's UI or the on-screen controls took it.
    pub processed: bool,
}

/// What the host app's touch screen did this frame, and what the game asks
/// of the on-screen controls.
#[derive(Resource, Default, Debug, Clone, PartialEq)]
pub struct ScreenTouches {
    /// This frame's touches, oldest first; the engine passes them on.
    pub touches: Vec<ScreenTouch>,
    /// The game hid the stick and jump button (ModalEnabled and the like).
    pub controls_hidden: bool,
    /// The player's character can't jump (its `JumpPower` is 0), so there
    /// is no jump button, as on the reference platform.
    pub jump_hidden: bool,
    /// The touch buttons the game's actions asked for; the engine fills
    /// these in each frame.
    pub buttons: Vec<playlibre_script::TouchButton>,
    /// Touch buttons pressed (true) or let go this frame, by action name;
    /// the engine passes them on.
    pub presses: Vec<(String, bool)>,
    /// A new strength (0 to 1) for the vibration motor, for the app to set.
    pub vibration: Option<f32>,
}

#[derive(Resource, Default, Debug, Clone, Copy, PartialEq)]
pub struct PadsInMenu(pub bool);

/// How far a stick must be pushed before it counts.
pub const DEAD_ZONE: f32 = 0.15;

/// How fast the right stick turns the camera at full push, in radians a second.
pub const LOOK_SPEED: f32 = 2.6;

/// A stick's push with the dead zone in the middle taken out, scaled so
/// just past the dead zone is 0 and all the way is 1.
pub fn dead_zone(v: Vec2) -> Vec2 {
    let len = v.length();
    if len < DEAD_ZONE {
        return Vec2::ZERO;
    }
    v / len * ((len - DEAD_ZONE) / (1.0 - DEAD_ZONE)).min(1.0)
}

/// What the controllers ask for this frame.
#[derive(Default, Debug, Clone, Copy, PartialEq)]
pub struct PadInput {
    /// Walking: x to the right, y forwards.
    pub stick: Vec2,
    /// Looking: x to the right, y up.
    pub look: Vec2,
    pub jump: bool,
    /// The click button went down (`Some(true)`) or up (`Some(false)`).
    pub click: Option<bool>,
    /// The prompt button went down or up.
    pub interact: Option<bool>,
    /// The take-out-a-tool button was pressed.
    pub tool: bool,
    /// Camera swings this frame: +1 to the left, -1 to the right.
    pub swing: f32,
    /// Zoom steps this frame: +1 in, -1 out.
    pub zoom: f32,
    /// Anything at all was used.
    pub used: bool,
}

/// A GUI object is selected, so the controller (and the arrow keys) move
/// round the GUI rather than the character. The engine sets it each frame.
pub static GUI_NAVIGATING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether the controller moves round the GUI right now (see [`GUI_NAVIGATING`]).
pub fn gui_navigating() -> bool {
    GUI_NAVIGATING.load(std::sync::atomic::Ordering::Relaxed)
}

/// A way to move from one GUI object to the next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavDirection {
    Up,
    Down,
    Left,
    Right,
}

impl NavDirection {
    /// The name scripts know it by (NextSelectionUp and so on).
    pub fn name(self) -> &'static str {
        match self {
            NavDirection::Up => "Up",
            NavDirection::Down => "Down",
            NavDirection::Left => "Left",
            NavDirection::Right => "Right",
        }
    }

    /// The way a stick (x right, y up) points, once pushed well past the middle.
    pub fn of_stick(v: Vec2) -> Option<NavDirection> {
        if v.length() < 0.6 {
            return None;
        }
        Some(if v.x.abs() > v.y.abs() {
            if v.x > 0.0 { NavDirection::Right } else { NavDirection::Left }
        } else if v.y > 0.0 {
            NavDirection::Up
        } else {
            NavDirection::Down
        })
    }
}

/// What the controllers ask of the GUI this frame.
#[derive(Default, Debug, Clone, Copy, PartialEq)]
pub struct PadNav {
    /// A d-pad button pressed this frame.
    pub step: Option<NavDirection>,
    /// Where the left stick points (held, not just pushed).
    pub stick: Option<NavDirection>,
    /// A was pressed: press the selected object.
    pub press: bool,
    /// B was pressed: stop moving round the GUI.
    pub back: bool,
    /// The back (select) button was pressed: start or stop moving round the GUI.
    pub toggle: bool,
}

/// Reads every connected controller for moving round the GUI.
#[cfg(feature = "view")]
pub fn read_nav<'a>(pads: impl IntoIterator<Item = &'a Gamepad>) -> PadNav {
    use GamepadButton as B;
    let mut out = PadNav::default();
    for pad in pads {
        for (button, way) in [
            (B::DPadUp, NavDirection::Up),
            (B::DPadDown, NavDirection::Down),
            (B::DPadLeft, NavDirection::Left),
            (B::DPadRight, NavDirection::Right),
        ] {
            if pad.just_pressed(button) {
                out.step = Some(way);
            }
        }
        out.stick = out.stick.or(NavDirection::of_stick(pad.left_stick()));
        out.press |= pad.just_pressed(B::South);
        out.back |= pad.just_pressed(B::East);
        out.toggle |= pad.just_pressed(B::Select);
    }
    out
}

#[cfg(feature = "view")]
fn edge(pad: &Gamepad, button: GamepadButton) -> Option<bool> {
    if pad.just_pressed(button) {
        Some(true)
    } else if pad.just_released(button) {
        Some(false)
    } else {
        None
    }
}

/// The sticks (x right, y up) and triggers (z, 0 to 1), as scripts see them.
#[cfg(feature = "view")]
pub fn pad_axes<'a>(pads: impl IntoIterator<Item = &'a Gamepad>) -> [(playlibre_instance::KeyCode, Vec3); 4] {
    use playlibre_instance::KeyCode as K;
    let mut out = [
        (K::Thumbstick1, Vec3::ZERO),
        (K::Thumbstick2, Vec3::ZERO),
        (K::ButtonL2, Vec3::ZERO),
        (K::ButtonR2, Vec3::ZERO),
    ];
    for pad in pads {
        let sticks = [pad.left_stick(), pad.right_stick()];
        for (slot, v) in out.iter_mut().zip(sticks) {
            if v.length() > slot.1.length() {
                slot.1 = v.clamp_length_max(1.0).extend(0.0);
            }
        }
        for (slot, b) in out[2..].iter_mut().zip([GamepadButton::LeftTrigger2, GamepadButton::RightTrigger2])
        {
            let analog = pad.get(b).unwrap_or(0.0);
            let z = if analog > 0.0 { analog } else { pad.pressed(b) as u8 as f32 };
            slot.1.z = slot.1.z.max(z.clamp(0.0, 1.0));
        }
    }
    out
}

/// Reads every connected controller and adds them up.
#[cfg(feature = "view")]
pub fn read_pads<'a>(pads: impl IntoIterator<Item = &'a Gamepad>) -> PadInput {
    use GamepadButton as B;
    let mut out = PadInput::default();
    for pad in pads {
        out.stick += dead_zone(pad.left_stick());
        out.look += dead_zone(pad.right_stick());
        out.jump |= pad.pressed(B::South);
        out.click = out.click.or(edge(pad, B::RightTrigger2));
        out.interact = out.interact.or(edge(pad, B::West));
        out.tool |= pad.just_pressed(B::North);
        out.swing +=
            pad.just_pressed(B::LeftTrigger) as i32 as f32 - pad.just_pressed(B::RightTrigger) as i32 as f32;
        out.zoom += pad.just_pressed(B::DPadUp) as i32 as f32 - pad.just_pressed(B::DPadDown) as i32 as f32;
        out.used |= pad.get_pressed().next().is_some()
            || pad.left_stick().length() > DEAD_ZONE
            || pad.right_stick().length() > DEAD_ZONE;
    }
    out.stick = out.stick.clamp_length_max(1.0);
    out.look = out.look.clamp_length_max(1.0);
    // Moving round the GUI: the stick, A and the d-pad are the GUI's.
    if gui_navigating() {
        out.stick = Vec2::ZERO;
        out.jump = false;
        out.zoom = 0.0;
    }
    out
}

#[cfg(feature = "view")]
const PAD_KEYS: [(GamepadButton, playlibre_instance::KeyCode); 16] = {
    use GamepadButton as B;
    use playlibre_instance::KeyCode as K;
    [
        (B::South, K::ButtonA),
        (B::East, K::ButtonB),
        (B::West, K::ButtonX),
        (B::North, K::ButtonY),
        (B::LeftTrigger, K::ButtonL1),
        (B::RightTrigger, K::ButtonR1),
        (B::LeftTrigger2, K::ButtonL2),
        (B::RightTrigger2, K::ButtonR2),
        (B::LeftThumb, K::ButtonL3),
        (B::RightThumb, K::ButtonR3),
        (B::Start, K::ButtonStart),
        (B::Select, K::ButtonSelect),
        (B::DPadUp, K::DPadUp),
        (B::DPadDown, K::DPadDown),
        (B::DPadLeft, K::DPadLeft),
        (B::DPadRight, K::DPadRight),
    ]
};

#[cfg(feature = "view")]
pub fn pad_buttons<'a>(
    pads: impl IntoIterator<Item = &'a Gamepad>,
) -> Vec<(playlibre_instance::KeyCode, bool)> {
    let mut out = Vec::new();
    for pad in pads {
        for (button, key) in PAD_KEYS {
            if let Some(down) = edge(pad, button) {
                out.push((key, down));
            }
        }
    }
    out
}

/// The way across the ground that is ahead for a camera turned by `turn`,
/// also when it looks straight down.
pub fn ahead(turn: Quat) -> Vec3 {
    let (look, right) = (turn * Vec3::NEG_Z, turn * Vec3::X);
    let flat = Vec3::new(look.x, 0.0, look.z);
    let flat = if flat.length() < 1e-3 { Vec3::new(right.z, 0.0, -right.x) } else { flat };
    flat.try_normalize().unwrap_or(Vec3::NEG_Z)
}

/// A walking direction on the ground from a stick push (x right, y
/// forwards) and which way is [`ahead`].
pub fn walk_direction(stick: Vec2, forward: Vec3) -> Vec3 {
    let right = Vec3::new(-forward.z, 0.0, forward.x);
    forward * stick.y + right * stick.x
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::input::gamepad::{GamepadAxis, GamepadInput};

    fn pad() -> Gamepad {
        Gamepad::default()
    }

    #[test]
    fn small_pushes_do_nothing_and_full_ones_are_full() {
        assert_eq!(dead_zone(Vec2::new(0.1, 0.05)), Vec2::ZERO);
        assert!((dead_zone(Vec2::new(1.0, 0.0)).x - 1.0).abs() < 1e-6);
        let half = dead_zone(Vec2::new(0.0, (1.0 + DEAD_ZONE) / 2.0));
        assert!((half.y - 0.5).abs() < 1e-5, "{half}");
    }

    #[test]
    fn sticks_walk_and_look_and_buttons_do_their_jobs() {
        let mut p = pad();
        p.analog_mut().set(GamepadInput::Axis(GamepadAxis::LeftStickY), 1.0);
        p.analog_mut().set(GamepadInput::Axis(GamepadAxis::RightStickX), -1.0);
        p.digital_mut().press(GamepadButton::South);
        p.digital_mut().press(GamepadButton::RightTrigger2);
        p.digital_mut().press(GamepadButton::LeftTrigger);
        let input = read_pads([&p]);
        assert!((input.stick - Vec2::new(0.0, 1.0)).length() < 1e-5);
        assert!((input.look - Vec2::new(-1.0, 0.0)).length() < 1e-5);
        assert!(input.jump && input.used);
        assert_eq!(input.click, Some(true));
        assert_eq!(input.swing, 1.0);
        assert_eq!(input.interact, None);
        let axes = pad_axes([&p]);
        assert!((axes[0].1 - Vec3::Y).length() < 1e-5);
        assert!((axes[1].1 - Vec3::NEG_X).length() < 1e-5);
        assert_eq!(axes[3].1.z, 1.0);
        // Letting go of the trigger is a release.
        p.digital_mut().clear();
        p.digital_mut().release(GamepadButton::RightTrigger2);
        assert_eq!(read_pads([&p]).click, Some(false));
        // Nothing plugged in: nothing happens.
        assert_eq!(read_pads(std::iter::empty::<&Gamepad>()), PadInput::default());
    }

    #[test]
    fn the_d_pad_and_stick_move_round_the_gui() {
        let mut p = pad();
        p.digital_mut().press(GamepadButton::DPadLeft);
        p.digital_mut().press(GamepadButton::South);
        p.analog_mut().set(GamepadInput::Axis(GamepadAxis::LeftStickY), -0.9);
        let nav = read_nav([&p]);
        assert_eq!(nav.step, Some(NavDirection::Left));
        assert_eq!(nav.stick, Some(NavDirection::Down));
        assert!(nav.press && !nav.back && !nav.toggle);
        assert_eq!(NavDirection::of_stick(Vec2::new(0.3, 0.2)), None);
        assert_eq!(NavDirection::of_stick(Vec2::new(0.9, 0.2)), Some(NavDirection::Right));
    }

    #[test]
    fn the_stick_walks_the_way_the_camera_faces() {
        let east = walk_direction(Vec2::new(0.0, 1.0), ahead(Quat::from_rotation_arc(Vec3::NEG_Z, Vec3::X)));
        assert!((east - Vec3::X).length() < 1e-5, "{east}");
        let right_of_north = walk_direction(Vec2::new(1.0, 0.0), Vec3::NEG_Z);
        assert!((right_of_north - Vec3::X).length() < 1e-5, "{right_of_north}");
        let down = Quat::from_euler(EulerRot::YXZ, -90f32.to_radians(), -90f32.to_radians(), 0.0);
        assert!((ahead(down) - Vec3::X).length() < 1e-3, "{}", ahead(down));
    }
}
