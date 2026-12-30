//! On-screen controls for touch screens, shown while playing once the
//! screen has been touched (or View → Touch controls is on), laid out as
//! phone games usually are: a thumb put down in the bottom left corner
//! brings up a stick there and walks, a big button in the bottom right
//! jumps, dragging anywhere else looks round, pinching zooms, and tapping
//! clicks (as the mouse does). Everything grows with the screen, so a
//! thumb reaches it on a phone and a tablet alike. The game's own buttons
//! keep their taps, even inside the stick's corner.

use std::collections::{HashMap, HashSet};

use bevy_egui::egui::{self, Color32, Pos2, Rect, Stroke, TouchPhase, Vec2};

/// How big the controls are for a view: 1 on a screen 450 points high.
fn scale(view: Rect) -> f32 {
    (view.width().min(view.height()) / 450.0).clamp(0.85, 1.4)
}

/// How far the stick's knob goes from the middle, in points.
pub fn stick_radius(view: Rect) -> f32 {
    56.0 * scale(view)
}

/// How far (as a share of [`stick_radius`]) the on-screen stick must be
/// pushed before it counts.
pub const STICK_DEAD_ZONE: f32 = 0.12;

/// The jump button's radius, in points.
pub fn jump_radius(view: Rect) -> f32 {
    46.0 * scale(view)
}

/// How far in from the corner the stick rests and the jump button sits.
fn margin(view: Rect) -> f32 {
    30.0 * scale(view)
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Finger {
    /// Walking: where the finger went down, and where it is now.
    Stick {
        origin: Pos2,
        at: Pos2,
    },
    Jump,
    /// On one of the game's action buttons (which one is in `held`).
    Action,
    Look {
        at: Pos2,
    },
    /// On one of the game's buttons: the button has it.
    Gui,
    /// Dragging a part with a DragDetector, now at `at`.
    Drag {
        at: Pos2,
    },
}

/// What the finger dragging a part did: pressed on it, moved, or let go.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DragTouch {
    Start(Pos2),
    Move(Pos2),
    End,
}

/// The fingers on the screen and what each is doing.
#[derive(Debug, Default)]
pub struct TouchPad {
    fingers: HashMap<u64, Finger>,
    /// Someone has touched the screen (the controls show from then on).
    pub seen: bool,
    look: Vec2,
    zoom: f32,
    /// A finger on the stick or the jump button came up this frame, so
    /// its tap isn't also a click on the world.
    released: bool,
    /// The game hid the stick and jump button (every finger then looks
    /// round, or presses the game's buttons).
    pub hidden: bool,
    /// The character can't jump, so there's no jump button (its corner is
    /// left to the game's first action button).
    pub no_jump: bool,
    /// The game's action buttons this frame (see [`lay_out_actions`]).
    pub actions: Vec<ActionButton>,
    /// Which action each finger on an action button holds down.
    held: HashMap<u64, String>,
    /// Action buttons pressed (true) or let go since last taken.
    presses: Vec<(String, bool)>,
    /// The finger the windowing layer turns into the mouse pointer: the
    /// first one down, until it lifts. Its taps on the game's buttons come
    /// in as mouse presses; any other finger's don't, so they're kept in
    /// `gui_taps` instead.
    pointer_finger: Option<u64>,
    /// Fingers other than the pointer's on the game's buttons.
    gui_fingers: HashSet<u64>,
    /// What those fingers did since last taken: which, where, and how.
    gui_taps: Vec<(u64, Pos2, GuiTap)>,
    /// What the finger dragging a part did since last taken.
    drags: Vec<DragTouch>,
}

/// What a finger that isn't the pointer did on the game's buttons.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuiTap {
    Down,
    Up,
    /// The system took the finger away: no click.
    Cancel,
}

/// A button a game asked for with ContextActionService:BindAction: its
/// action, what it says, and where its middle is.
#[derive(Debug, Clone, PartialEq)]
pub struct ActionButton {
    pub name: String,
    pub label: String,
    pub center: Pos2,
}

/// An action button's radius, in points: a little smaller than jump's.
pub fn action_radius(view: Rect) -> f32 {
    jump_radius(view) * 0.72
}

/// Where the game's action buttons go: where a script put one with
/// SetPosition (its corner, as a UDim2 across the view), and the rest in
/// arcs above and left of the jump button, where the thumb already is, as
/// the reference platform lays them out. With no jump button (`no_jump`),
/// the first of them takes its place under the thumb.
pub fn lay_out_actions(
    view: Rect,
    buttons: &[playlibre_script::TouchButton],
    no_jump: bool,
) -> Vec<ActionButton> {
    let (jump, jr, r) = (jump_center(view), jump_radius(view), action_radius(view));
    let gap = 12.0 * scale(view);
    let mut free = 0;
    let mut corner_free = no_jump;
    buttons
        .iter()
        .map(|b| {
            let center = match b.position {
                Some([sx, ox, sy, oy]) => {
                    Pos2::new(view.min.x + sx * view.width() + ox, view.min.y + sy * view.height() + oy)
                        + Vec2::splat(r)
                }
                None if std::mem::take(&mut corner_free) => jump,
                None => {
                    // Three on the first arc, four on the next, and so on.
                    let (ring, slot) =
                        if free < 3 { (0, free) } else { (1 + (free - 3) / 4, (free - 3) % 4) };
                    free += 1;
                    let per_ring = if ring == 0 { 3.0 } else { 4.0 };
                    let distance = jr + r + gap + ring as f32 * (2.0 * r + gap);
                    let angle = (180.0 - slot as f32 * 90.0 / (per_ring - 1.0)).to_radians();
                    jump + Vec2::new(angle.cos(), -angle.sin()) * distance
                }
            };
            let label = b.title.clone().unwrap_or_else(|| b.name.clone());
            ActionButton { name: b.name.clone(), label: label.chars().take(10).collect(), center }
        })
        .collect()
}

/// A finger's touch this frame, for scripts: its number, what it did,
/// where, and whether the controls or the game's buttons took it.
pub type Touched = (u64, TouchPhase, Pos2, bool);

/// Where the stick rests in `view` when no thumb is on it.
pub fn stick_home(view: Rect) -> Pos2 {
    let r = stick_radius(view);
    Pos2::new(view.min.x + margin(view) + r, view.max.y - margin(view) - r)
}

pub fn jump_center(view: Rect) -> Pos2 {
    let r = jump_radius(view);
    Pos2::new(view.max.x - margin(view) - r * 1.2, view.max.y - margin(view) - r * 1.2)
}

/// Where a thumb going down brings up the stick: a corner around where
/// it rests.
pub fn stick_zone(view: Rect) -> Rect {
    let (home, reach) = (stick_home(view), stick_radius(view) * 2.0);
    Rect::from_min_max(Pos2::new(view.min.x, home.y - reach), Pos2::new(home.x + reach, view.max.y))
}

/// Where the stick comes up for a thumb going down at `pos`: under it,
/// but no further than half its radius from where it rests.
fn stick_origin(view: Rect, pos: Pos2) -> Pos2 {
    let home = stick_home(view);
    let d = pos - home;
    let most = stick_radius(view) * 0.5;
    if d.length() > most { home + d.normalized() * most } else { pos }
}

impl TouchPad {
    /// Takes one touch event in a view of `view`. `on_gui` says whether a
    /// point is on one of the game's buttons or text boxes. Returns whether
    /// the controls or the game's buttons took the finger.
    #[cfg(test)]
    pub fn touch(
        &mut self,
        id: u64,
        phase: TouchPhase,
        pos: Pos2,
        view: Rect,
        on_gui: impl Fn(Pos2) -> bool,
    ) -> bool {
        self.touch_or_drag(id, phase, pos, view, on_gui, |_| false)
    }

    /// [`touch`](Self::touch), where a finger going down where `drags`
    /// says (on a part with a DragDetector) drags that part instead of
    /// looking round.
    pub fn touch_or_drag(
        &mut self,
        id: u64,
        phase: TouchPhase,
        pos: Pos2,
        view: Rect,
        on_gui: impl Fn(Pos2) -> bool,
        drags: impl Fn(Pos2) -> bool,
    ) -> bool {
        let taken = |f: Option<&Finger>| {
            matches!(
                f,
                Some(
                    Finger::Stick { .. } | Finger::Jump | Finger::Action | Finger::Gui | Finger::Drag { .. }
                )
            )
        };
        let is_pointer = self.follow_pointer_finger(id, phase);
        let action_at = |pos: Pos2| {
            self.actions.iter().find(|b| pos.distance(b.center) <= action_radius(view) * 1.15).cloned()
        };
        match phase {
            TouchPhase::Start => {
                self.seen = true;
                let action = if self.hidden { None } else { action_at(pos) };
                let on_jump = !self.hidden
                    && !self.no_jump
                    && pos.distance(jump_center(view)) <= jump_radius(view) * 1.35;
                let finger = if on_jump {
                    Finger::Jump
                } else if let Some(button) = action {
                    self.presses.push((button.name.clone(), true));
                    self.held.insert(id, button.name);
                    Finger::Action
                } else if on_gui(pos) {
                    if !is_pointer {
                        self.gui_fingers.insert(id);
                        self.gui_taps.push((id, pos, GuiTap::Down));
                    }
                    Finger::Gui
                } else if !self.hidden
                    && stick_zone(view).contains(pos)
                    && !self.fingers.values().any(|f| matches!(f, Finger::Stick { .. }))
                {
                    Finger::Stick { origin: stick_origin(view, pos), at: pos }
                } else if !self.fingers.values().any(|f| matches!(f, Finger::Drag { .. })) && drags(pos) {
                    self.drags.push(DragTouch::Start(pos));
                    Finger::Drag { at: pos }
                } else {
                    Finger::Look { at: pos }
                };
                self.fingers.insert(id, finger);
                taken(Some(&finger))
            }
            TouchPhase::Move => {
                let pinch_before = self.pinch_width();
                let moved = match self.fingers.get_mut(&id) {
                    Some(Finger::Gui | Finger::Jump | Finger::Action) => return true,
                    None => return false,
                    Some(Finger::Stick { at, .. }) => {
                        *at = pos;
                        return true;
                    }
                    Some(Finger::Drag { at }) => {
                        if *at != pos {
                            *at = pos;
                            self.drags.push(DragTouch::Move(pos));
                        }
                        return true;
                    }
                    Some(Finger::Look { at }) => {
                        let moved = pos - *at;
                        *at = pos;
                        moved
                    }
                };
                match (pinch_before, self.pinch_width()) {
                    (Some(a), Some(b)) => self.zoom += (b - a) / 40.0,
                    _ => self.look += moved,
                }
                false
            }
            TouchPhase::End | TouchPhase::Cancel => {
                let finger = self.fingers.remove(&id);
                if matches!(
                    finger,
                    Some(Finger::Stick { .. } | Finger::Jump | Finger::Action | Finger::Drag { .. })
                ) {
                    self.released = true;
                }
                if matches!(finger, Some(Finger::Drag { .. })) {
                    self.drags.push(DragTouch::End);
                }
                if let Some(name) = self.held.remove(&id) {
                    self.presses.push((name, false));
                }
                if self.gui_fingers.remove(&id) {
                    let tap = if phase == TouchPhase::End { GuiTap::Up } else { GuiTap::Cancel };
                    self.gui_taps.push((id, pos, tap));
                }
                taken(finger.as_ref())
            }
        }
    }

    /// Keeps up with which finger is the mouse pointer, as the windowing
    /// layer picks it, and says whether this touch is that finger's.
    fn follow_pointer_finger(&mut self, id: u64, phase: TouchPhase) -> bool {
        match (phase, self.pointer_finger) {
            (TouchPhase::Start, None) => {
                self.pointer_finger = Some(id);
                true
            }
            (TouchPhase::End | TouchPhase::Cancel, Some(p)) if p == id => {
                self.pointer_finger = None;
                true
            }
            (_, p) => p == Some(id),
        }
    }

    /// Follows this frame's touches without taking them (while the
    /// controls are away), so which finger is the pointer stays right.
    pub fn follow_touches(&mut self, ctx: &egui::Context) {
        let touches: Vec<(u64, TouchPhase)> = ctx.input(|i| {
            i.events
                .iter()
                .filter_map(|e| match e {
                    egui::Event::Touch { id, phase, .. } => Some((id.0, *phase)),
                    _ => None,
                })
                .collect()
        });
        for (id, phase) in touches {
            self.follow_pointer_finger(id, phase);
        }
    }

    /// The taps on the game's buttons by fingers other than the pointer's
    /// since last asked.
    pub fn take_gui_taps(&mut self) -> Vec<(u64, Pos2, GuiTap)> {
        std::mem::take(&mut self.gui_taps)
    }

    /// With exactly two fingers looking, how far apart they are.
    fn pinch_width(&self) -> Option<f32> {
        let mut looking = self.fingers.values().filter_map(|f| match f {
            Finger::Look { at } => Some(*at),
            _ => None,
        });
        let (a, b) = (looking.next()?, looking.next()?);
        looking.next().is_none().then(|| a.distance(b))
    }

    /// The stick's push in `view`: x to the right, y forwards (up the
    /// screen), at most 1 long.
    pub fn stick(&self, view: Rect) -> Vec2 {
        self.fingers
            .values()
            .find_map(|f| match f {
                Finger::Stick { origin, at } => {
                    let d = (*at - *origin) / stick_radius(view);
                    // A thumb resting on the stick wobbles a little: that
                    // doesn't count, and past it the push starts from 0.
                    let len = d.length();
                    if len < STICK_DEAD_ZONE {
                        return Some(Vec2::ZERO);
                    }
                    let d = d / len * ((len - STICK_DEAD_ZONE) / (1.0 - STICK_DEAD_ZONE)).min(1.0);
                    Some(Vec2::new(d.x, -d.y))
                }
                _ => None,
            })
            .unwrap_or(Vec2::ZERO)
    }

    /// The jump button is held.
    pub fn jump(&self) -> bool {
        self.fingers.values().any(|f| *f == Finger::Jump)
    }

    /// Whether a finger is on the stick or jump button (or just left it),
    /// so the press isn't a click on the world as well.
    pub fn has_pointer(&self) -> bool {
        self.released
            || self.fingers.values().any(|f| {
                matches!(f, Finger::Stick { .. } | Finger::Jump | Finger::Action | Finger::Drag { .. })
            })
    }

    /// What the finger dragging a part did since last asked.
    pub fn take_drags(&mut self) -> Vec<DragTouch> {
        std::mem::take(&mut self.drags)
    }

    /// The action buttons pressed (true) or let go since last asked.
    pub fn take_presses(&mut self) -> Vec<(String, bool)> {
        std::mem::take(&mut self.presses)
    }

    /// How far fingers dragged to look since last asked, in points.
    pub fn take_look(&mut self) -> Vec2 {
        std::mem::take(&mut self.look)
    }

    /// How much pinching zoomed since last asked, in mouse-wheel lines.
    pub fn take_zoom(&mut self) -> f32 {
        std::mem::take(&mut self.zoom)
    }

    /// Lets go of every finger (when the game stops).
    pub fn reset(&mut self) {
        if self.fingers.values().any(|f| matches!(f, Finger::Drag { .. })) {
            self.drags.push(DragTouch::End);
        }
        self.fingers.clear();
        self.held.clear();
        self.presses.clear();
        // (Not which finger is the pointer: that's the windowing layer's.)
        self.gui_fingers.clear();
        self.gui_taps.clear();
        self.look = Vec2::ZERO;
        self.zoom = 0.0;
        self.released = false;
    }

    /// Reads this frame's touches, then draws the controls over `view`.
    /// `gui` holds where the game's buttons and text boxes are, which keep
    /// their taps. Returns this frame's touches, for scripts.
    pub fn show(
        &mut self,
        ctx: &egui::Context,
        view: Rect,
        gui: &[Rect],
        drags: impl Fn(Pos2) -> bool,
    ) -> Vec<Touched> {
        self.released = false;
        let touches: Vec<(u64, TouchPhase, Pos2)> = ctx.input(|i| {
            i.events
                .iter()
                .filter_map(|e| match e {
                    egui::Event::Touch { id, phase, pos, .. } => Some((id.0, *phase, *pos)),
                    _ => None,
                })
                .collect()
        });
        let mut touched = Vec::with_capacity(touches.len());
        for (id, phase, pos) in touches {
            let taken =
                self.touch_or_drag(id, phase, pos, view, |p| gui.iter().any(|r| r.contains(p)), &drags);
            touched.push((id, phase, pos, taken));
        }
        if !self.seen || self.hidden {
            return touched;
        }
        let (r, jr) = (stick_radius(view), jump_radius(view));
        let home = stick_home(view);
        let (base, knob, held) = match self.fingers.values().find(|f| matches!(f, Finger::Stick { .. })) {
            Some(Finger::Stick { origin, at }) => {
                let d = *at - *origin;
                (*origin, *origin + if d.length() > r { d.normalized() * r } else { d }, true)
            }
            _ => (home, home, false),
        };
        let jump = jump_center(view);
        let painter =
            ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::new("touch controls")));
        // Faint while resting, clearer under a thumb.
        let (ring, fill) = if held { (150, 50) } else { (90, 25) };
        let edge = Stroke::new(1.5, Color32::from_black_alpha(60));
        painter.circle_stroke(base, r + 2.0, edge);
        painter.circle(
            base,
            r,
            Color32::from_white_alpha(fill),
            Stroke::new(2.5, Color32::from_white_alpha(ring)),
        );
        painter.circle_filled(knob, r * 0.45, Color32::from_white_alpha(if held { 190 } else { 120 }));
        if !self.no_jump {
            // The jump button takes its taps from the world and the game alike.
            let jump_rect = Rect::from_center_size(jump, Vec2::splat(jr * 2.7));
            egui::Area::new(egui::Id::new("touch jump"))
                .order(egui::Order::Foreground)
                .fixed_pos(jump_rect.min)
                .show(ctx, |ui| {
                    ui.allocate_rect(jump_rect, egui::Sense::click_and_drag());
                });
            let pressed = self.jump();
            painter.circle_stroke(jump, jr + 2.0, edge);
            painter.circle(
                jump,
                jr,
                Color32::from_white_alpha(if pressed { 120 } else { 35 }),
                Stroke::new(2.5, Color32::from_white_alpha(140)),
            );
            for (at, colour) in
                [(jump + Vec2::new(0.0, 1.5), Color32::from_black_alpha(90)), (jump, Color32::WHITE)]
            {
                painter.text(
                    at,
                    egui::Align2::CENTER_CENTER,
                    crate::theme::icon::ARROW_FAT_UP,
                    egui::FontId::proportional(jr * 0.75),
                    colour,
                );
            }
        }
        // The game's action buttons, lit while held.
        let ar = action_radius(view);
        for button in &self.actions {
            let rect = Rect::from_center_size(button.center, Vec2::splat(ar * 2.3));
            egui::Area::new(egui::Id::new(("touch action", &button.name)))
                .order(egui::Order::Foreground)
                .fixed_pos(rect.min)
                .show(ctx, |ui| {
                    ui.allocate_rect(rect, egui::Sense::click_and_drag());
                });
            let pressed = self.held.values().any(|n| *n == button.name);
            painter.circle_stroke(button.center, ar + 2.0, edge);
            painter.circle(
                button.center,
                ar,
                Color32::from_white_alpha(if pressed { 120 } else { 35 }),
                Stroke::new(2.5, Color32::from_white_alpha(140)),
            );
            painter.text(
                button.center,
                egui::Align2::CENTER_CENTER,
                &button.label,
                egui::FontId::proportional((ar * 0.42).clamp(11.0, 18.0)),
                Color32::WHITE,
            );
        }
        touched
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view() -> Rect {
        Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 600.0))
    }

    #[test]
    fn a_finger_in_the_bottom_left_walks_and_one_on_the_button_jumps() {
        let mut pad = TouchPad::default();
        let v = view();
        assert!(!pad.seen);
        pad.touch(1, TouchPhase::Start, Pos2::new(120.0, 480.0), v, |_| false);
        assert!(pad.seen);
        assert_eq!(pad.stick(v), Vec2::ZERO);
        // Up the screen is forwards; past the edge it stays at full push.
        pad.touch(1, TouchPhase::Move, Pos2::new(120.0, 480.0 - stick_radius(v) * 3.0), v, |_| false);
        assert!((pad.stick(v) - Vec2::new(0.0, 1.0)).length() < 1e-5, "{:?}", pad.stick(v));
        pad.touch(2, TouchPhase::Start, jump_center(v), v, |_| false);
        assert!(pad.jump());
        pad.touch(2, TouchPhase::End, jump_center(v), v, |_| false);
        assert!(!pad.jump());
        pad.touch(1, TouchPhase::End, Pos2::new(120.0, 300.0), v, |_| false);
        assert_eq!(pad.stick(v), Vec2::ZERO);
        assert_eq!(pad.take_look(), Vec2::ZERO, "walking doesn't look round");
    }

    #[test]
    fn dragging_elsewhere_looks_and_pinching_zooms() {
        let mut pad = TouchPad::default();
        let v = view();
        pad.touch(7, TouchPhase::Start, Pos2::new(600.0, 200.0), v, |_| false);
        pad.touch(7, TouchPhase::Move, Pos2::new(650.0, 190.0), v, |_| false);
        assert_eq!(pad.take_look(), Vec2::new(50.0, -10.0));
        assert_eq!(pad.take_look(), Vec2::ZERO);
        // A second finger: spreading them apart zooms in, without looking.
        pad.touch(8, TouchPhase::Start, Pos2::new(750.0, 190.0), v, |_| false);
        pad.touch(8, TouchPhase::Move, Pos2::new(830.0, 190.0), v, |_| false);
        assert_eq!(pad.take_look(), Vec2::ZERO);
        assert!((pad.take_zoom() - 2.0).abs() < 1e-5);
        assert_eq!(pad.stick(v), Vec2::ZERO);
        assert!(!pad.jump());
    }

    #[test]
    fn the_stick_stays_in_its_corner() {
        let v = view();
        let mut pad = TouchPad::default();
        let far = Pos2::new(300.0, 350.0);
        assert!(!stick_zone(v).contains(far));
        pad.touch(1, TouchPhase::Start, far, v, |_| false);
        pad.touch(1, TouchPhase::Move, far + Vec2::new(60.0, 0.0), v, |_| false);
        assert_eq!(pad.stick(v), Vec2::ZERO, "a finger out of its corner looks round");
        pad.touch(1, TouchPhase::End, far, v, |_| false);
        // Down at the edge of its corner, it comes up near where it rests.
        let edge = stick_zone(v).right_top() + Vec2::new(-2.0, 2.0);
        pad.touch(2, TouchPhase::Start, edge, v, |_| false);
        match pad.fingers[&2] {
            Finger::Stick { origin, .. } => {
                assert!(origin.distance(stick_home(v)) <= stick_radius(v) * 0.5 + 1e-3)
            }
            f => panic!("{f:?}"),
        }
    }

    #[test]
    fn the_stick_comes_up_under_the_thumb_and_stays_there() {
        let mut pad = TouchPad::default();
        let v = view();
        let down = stick_home(v) + Vec2::new(20.0, -10.0);
        assert!(stick_zone(v).contains(down));
        pad.touch(1, TouchPhase::Start, down, v, |_| false);
        assert!(pad.has_pointer(), "the stick's tap isn't a click on the world");
        pad.touch(1, TouchPhase::Move, down + Vec2::new(stick_radius(v) * 4.0, 0.0), v, |_| false);
        assert!((pad.stick(v) - Vec2::new(1.0, 0.0)).length() < 1e-5);
        pad.touch(1, TouchPhase::Move, down + Vec2::new(stick_radius(v) * 2.0, 0.0), v, |_| false);
        assert!((pad.stick(v) - Vec2::new(1.0, 0.0)).length() < 1e-5);
        pad.touch(1, TouchPhase::Move, down - Vec2::new(stick_radius(v) * 0.5, 0.0), v, |_| false);
        // Half way back (less the dead zone in the middle).
        let half = (0.5 - STICK_DEAD_ZONE) / (1.0 - STICK_DEAD_ZONE);
        assert!((pad.stick(v) - Vec2::new(-half, 0.0)).length() < 1e-5, "{:?}", pad.stick(v));
    }

    #[test]
    fn the_games_buttons_keep_their_taps() {
        let mut pad = TouchPad::default();
        let v = view();
        let button = Rect::from_min_size(Pos2::new(100.0, 400.0), Vec2::splat(80.0));
        pad.touch(1, TouchPhase::Start, Pos2::new(140.0, 440.0), v, |p| button.contains(p));
        pad.touch(1, TouchPhase::Move, Pos2::new(180.0, 440.0), v, |p| button.contains(p));
        assert_eq!(pad.stick(v), Vec2::ZERO);
        assert_eq!(pad.take_look(), Vec2::ZERO);
        assert!(!pad.has_pointer());
    }

    #[test]
    fn a_second_finger_taps_the_games_buttons_while_the_thumb_walks() {
        let mut pad = TouchPad::default();
        let v = view();
        let button = Rect::from_min_size(Pos2::new(700.0, 100.0), Vec2::splat(80.0));
        let on = |p: Pos2| button.contains(p);
        // The first finger is the mouse pointer: its taps arrive as clicks.
        pad.touch(1, TouchPhase::Start, Pos2::new(740.0, 140.0), v, on);
        pad.touch(1, TouchPhase::End, Pos2::new(740.0, 140.0), v, on);
        assert_eq!(pad.take_gui_taps(), vec![]);
        // Walking with the thumb, a second finger's tap isn't the pointer's.
        pad.touch(2, TouchPhase::Start, Pos2::new(120.0, 480.0), v, on);
        pad.touch(3, TouchPhase::Start, Pos2::new(740.0, 140.0), v, on);
        pad.touch(3, TouchPhase::End, Pos2::new(745.0, 142.0), v, on);
        assert_eq!(
            pad.take_gui_taps(),
            vec![(3, Pos2::new(740.0, 140.0), GuiTap::Down), (3, Pos2::new(745.0, 142.0), GuiTap::Up),]
        );
        assert_eq!(pad.take_look(), Vec2::ZERO, "tapping doesn't look round");
        // Once the thumb lifts, the next finger down is the pointer again.
        pad.touch(2, TouchPhase::End, Pos2::new(120.0, 480.0), v, on);
        pad.touch(4, TouchPhase::Start, Pos2::new(740.0, 140.0), v, on);
        pad.touch(4, TouchPhase::Cancel, Pos2::new(740.0, 140.0), v, on);
        assert_eq!(pad.take_gui_taps(), vec![]);
        // A cancelled extra finger doesn't click.
        pad.touch(5, TouchPhase::Start, Pos2::new(120.0, 480.0), v, on);
        pad.touch(6, TouchPhase::Start, Pos2::new(740.0, 140.0), v, on);
        pad.touch(6, TouchPhase::Cancel, Pos2::new(740.0, 140.0), v, on);
        assert_eq!(pad.take_gui_taps().last().map(|t| t.2), Some(GuiTap::Cancel));
    }

    #[test]
    fn action_buttons_sit_by_the_jump_button_and_press_their_action() {
        let v = view();
        let button = |name: &str, position| playlibre_script::TouchButton {
            name: name.to_owned(),
            title: None,
            image: None,
            position,
        };
        let actions = lay_out_actions(
            v,
            &[button("Sprint", None), button("Attack", None), button("Menu", Some([0.0, 10.0, 0.0, 10.0]))],
            false,
        );
        // Near the jump button, not on it, nor on each other, and on screen.
        let (a, b) = (actions[0].center, actions[1].center);
        let reach = jump_radius(v) + action_radius(v);
        for p in [a, b] {
            assert!(
                v.contains(p)
                    && p.distance(jump_center(v)) >= reach
                    && p.distance(jump_center(v)) < reach * 2.0
            );
        }
        assert!(a.distance(b) >= action_radius(v) * 2.0);
        // Where the script put it.
        assert_eq!(actions[2].center, Pos2::new(10.0, 10.0) + Vec2::splat(action_radius(v)));

        let mut pad = TouchPad { actions, ..Default::default() };
        assert!(pad.touch(3, TouchPhase::Start, a, v, |_| false));
        assert!(pad.has_pointer(), "pressing it doesn't click the world");
        pad.touch(3, TouchPhase::End, a, v, |_| false);
        assert_eq!(pad.take_presses(), vec![("Sprint".to_owned(), true), ("Sprint".to_owned(), false)]);
    }

    #[test]
    fn with_no_jump_button_the_first_action_takes_its_corner() {
        let v = view();
        let button = |name: &str| playlibre_script::TouchButton {
            name: name.to_owned(),
            title: None,
            image: None,
            position: None,
        };
        let actions = lay_out_actions(v, &[button("Drift"), button("Item")], true);
        assert_eq!(actions[0].center, jump_center(v), "under the thumb");
        assert!(actions[1].center.distance(jump_center(v)) >= jump_radius(v) + action_radius(v));
        // Its corner presses the action, not a jump that isn't there.
        let mut pad = TouchPad { actions, no_jump: true, ..Default::default() };
        assert!(pad.touch(1, TouchPhase::Start, jump_center(v), v, |_| false));
        assert!(!pad.jump());
        assert_eq!(pad.take_presses(), vec![("Drift".to_owned(), true)]);
    }

    #[test]
    fn a_resting_thumb_doesnt_push_the_stick() {
        let v = view();
        let mut pad = TouchPad::default();
        let at = Pos2::new(120.0, 480.0);
        pad.touch(1, TouchPhase::Start, at, v, |_| false);
        pad.touch(1, TouchPhase::Move, at + Vec2::new(stick_radius(v) * 0.08, 0.0), v, |_| false);
        assert_eq!(pad.stick(v), Vec2::ZERO);
        // Half way out is a bit under half (the dead zone comes off), all the way is all.
        pad.touch(1, TouchPhase::Move, at + Vec2::new(stick_radius(v) * 0.5, 0.0), v, |_| false);
        let half = pad.stick(v).x;
        assert!(half > 0.35 && half < 0.5, "{half}");
        pad.touch(1, TouchPhase::Move, at + Vec2::new(0.0, -stick_radius(v) * 2.0), v, |_| false);
        assert!((pad.stick(v) - Vec2::new(0.0, 1.0)).length() < 1e-5);
    }

    #[test]
    fn a_game_can_hide_the_stick_and_jump_button() {
        let mut pad = TouchPad { hidden: true, ..Default::default() };
        let v = view();
        assert!(!pad.touch(1, TouchPhase::Start, jump_center(v), v, |_| false));
        assert!(!pad.jump(), "no jump button to press");
        pad.touch(1, TouchPhase::End, jump_center(v), v, |_| false);
        pad.touch(2, TouchPhase::Start, Pos2::new(120.0, 480.0), v, |_| false);
        pad.touch(2, TouchPhase::Move, Pos2::new(160.0, 480.0), v, |_| false);
        assert_eq!(pad.stick(v), Vec2::ZERO, "no stick either: the finger looks round");
        assert_eq!(pad.take_look(), Vec2::new(40.0, 0.0));
    }

    #[test]
    fn controls_grow_with_the_screen() {
        let phone = Rect::from_min_size(Pos2::ZERO, Vec2::new(740.0, 360.0));
        let tablet = Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0));
        assert!(jump_radius(tablet) > jump_radius(phone));
        // A thumb reaches the jump button on a phone: no smaller than a fingertip.
        assert!(jump_radius(phone) * 2.0 >= 72.0);
        for v in [phone, tablet] {
            assert!(v.contains(jump_center(v)) && !stick_zone(v).contains(jump_center(v)));
        }
    }

    #[test]
    fn controls_fit_a_phone_held_upright() {
        let v = Rect::from_min_size(Pos2::ZERO, Vec2::new(390.0, 844.0));
        let stick = Rect::from_center_size(stick_home(v), Vec2::splat(2.0 * stick_radius(v)));
        let jump = Rect::from_center_size(jump_center(v), Vec2::splat(2.0 * jump_radius(v)));
        assert!(v.contains_rect(stick) && v.contains_rect(jump) && !stick.intersects(jump));
        assert!(stick_zone(v).contains(stick_home(v)) && !stick_zone(v).contains(jump_center(v)));
        assert!(stick_zone(v).min.y >= v.height() / 2.0);
    }

    #[test]
    fn a_finger_on_a_draggable_part_drags_it_instead_of_looking() {
        let v = Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 600.0));
        let mut pad = TouchPad::default();
        let on_part = |p: Pos2| p.x > 600.0 && p.y < 300.0;
        assert!(pad.touch_or_drag(1, TouchPhase::Start, Pos2::new(700.0, 200.0), v, |_| false, on_part));
        assert!(pad.touch_or_drag(1, TouchPhase::Move, Pos2::new(760.0, 260.0), v, |_| false, on_part));
        assert_eq!(pad.take_look(), Vec2::ZERO);
        assert!(pad.has_pointer(), "the drag isn't also a click");
        pad.touch_or_drag(1, TouchPhase::End, Pos2::new(760.0, 260.0), v, |_| false, on_part);
        assert_eq!(
            pad.take_drags(),
            vec![
                DragTouch::Start(Pos2::new(700.0, 200.0)),
                DragTouch::Move(Pos2::new(760.0, 260.0)),
                DragTouch::End
            ]
        );
        // Elsewhere a finger still looks round.
        pad.touch_or_drag(2, TouchPhase::Start, Pos2::new(700.0, 500.0), v, |_| false, on_part);
        pad.touch_or_drag(2, TouchPhase::Move, Pos2::new(720.0, 500.0), v, |_| false, on_part);
        assert_eq!(pad.take_look(), Vec2::new(20.0, 0.0));
        assert!(pad.take_drags().is_empty());
    }
}
