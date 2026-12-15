#![cfg_attr(not(any(target_os = "android", target_os = "ios", test)), allow(dead_code))]

//! Touch scrolling for the menus on phones. A finger that moves past the
//! tap distance takes over the gesture: it is locked to up-and-down or
//! sideways, the list under it follows the finger exactly (rows of games
//! sideways, the page up and down, even when the finger starts on a row),
//! and on lifting it glides on and slows down smoothly. A tap while it
//! glides only stops it.

use bevy_egui::egui::{self, Pos2, Vec2};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};

/// Finger moves kept to measure its speed when it lifts.
const KEEP: f64 = 0.1;
/// Slower than this (points per second) the glide stops.
const SLOWEST: f32 = 30.0;
/// How fast a glide slows down: its speed falls by e every 1/DECAY seconds.
const DECAY: f32 = 2.0;
/// The fastest glide, in points per second.
const FASTEST: f32 = 8000.0;

/// Whether a menu list is following a finger or gliding right now, so the
/// frame rate isn't held back meanwhile.
pub static MOVING: AtomicBool = AtomicBool::new(false);

#[derive(Default)]
pub struct Fling {
    samples: VecDeque<(f64, Pos2)>,
    speed: Vec2,
    /// Where the finger lifted, for the pointer during a glide.
    at: Option<Pos2>,
    /// The finger being followed.
    finger: Option<egui::TouchId>,
    origin: Option<Pos2>,
    last: Pos2,
    /// The direction the gesture is locked to (a unit vector), once it moved.
    axis: Option<Vec2>,
    /// This gesture scrolls the menus (and not a slider or a list that
    /// scrolls itself).
    owned: bool,
    /// The scroll events egui is given are open (started, not ended).
    wheel_open: bool,
    /// A tap that stopped a glide: it presses nothing.
    swallow: bool,
}

impl Fling {
    pub fn touched(&mut self, t: f64, pos: Pos2) {
        self.speed = Vec2::ZERO;
        self.samples.clear();
        self.moved(t, pos);
    }

    pub fn moved(&mut self, t: f64, pos: Pos2) {
        self.samples.push_back((t, pos));
        while self.samples.front().is_some_and(|(at, _)| *at < t - KEEP) {
            self.samples.pop_front();
        }
    }

    /// The finger lifted at `t`: whether it was moving fast enough to glide.
    pub fn released(&mut self, t: f64) -> bool {
        let mut speed = match (self.samples.front(), self.samples.back()) {
            (Some((t0, p0)), Some((t1, p1))) if t1 - t0 > 0.005 && t - t1 < 0.1 => {
                (*p1 - *p0) / (t1 - t0) as f32
            }
            _ => Vec2::ZERO,
        };
        if let Some(axis) = self.axis {
            speed = axis * speed.dot(axis);
        }
        if speed.length() > FASTEST {
            speed = speed.normalized() * FASTEST;
        }
        self.at = self.samples.back().map(|(_, p)| *p);
        self.samples.clear();
        if speed.length() < SLOWEST * 4.0 {
            return false;
        }
        self.speed = speed;
        true
    }

    pub fn stop(&mut self) {
        self.speed = Vec2::ZERO;
    }

    pub fn active(&self) -> bool {
        self.speed != Vec2::ZERO
    }

    pub fn step(&mut self, dt: f32) -> Option<Vec2> {
        if self.speed.length() < SLOWEST {
            self.speed = Vec2::ZERO;
            return None;
        }
        // The distance covered over this step of the slowing glide, exactly,
        // so it's the same at any frame rate.
        let fall = (-DECAY * dt).exp();
        let delta = self.speed * (1.0 - fall) / DECAY;
        self.speed *= fall;
        Some(delta)
    }
}

#[cfg(any(target_os = "android", target_os = "ios"))]
pub fn apply(
    mut fling: bevy::prelude::Local<Fling>,
    time: bevy::prelude::Res<bevy::time::Time<bevy::time::Real>>,
    mut contexts: bevy::prelude::Query<
        (&mut bevy_egui::EguiInput, &mut bevy_egui::EguiContext),
        bevy::prelude::With<bevy_egui::PrimaryEguiContext>,
    >,
) {
    let Ok((mut input, mut ctx)) = contexts.single_mut() else { return };
    let menu = playlibre_engine::view::MENU_SCREEN.load(Ordering::Relaxed);
    feed(&mut fling, &mut input.0.events, ctx.get_mut(), time.elapsed_secs_f64(), time.delta_secs(), menu);
}

/// How the menus' own lists scroll. On phones [`feed`] moves them with the
/// finger, so egui mustn't drag them as well.
pub fn menu_lists() -> egui::scroll_area::ScrollSource {
    if crate::MOBILE || cfg!(test) {
        egui::scroll_area::ScrollSource { drag: egui::scroll_area::DragScroll::Never, ..Default::default() }
    } else {
        Default::default()
    }
}

fn wheel(events: &mut Vec<egui::Event>, delta: Vec2, phase: egui::TouchPhase) {
    events.push(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta,
        phase,
        modifiers: egui::Modifiers::NONE,
    });
}

/// Scrolls by `delta` under the finger: as scroll events, which egui gives
/// to the innermost list under the pointer that scrolls that way (a row of
/// games takes sideways moves, the page up and down ones).
fn scroll(fling: &mut Fling, events: &mut Vec<egui::Event>, delta: Vec2) {
    if !fling.wheel_open {
        // Started like a touchpad's scroll, so egui moves by it at once
        // instead of easing it in over a few frames like a mouse wheel's.
        wheel(events, Vec2::ZERO, egui::TouchPhase::Start);
        fling.wheel_open = true;
    }
    if delta != Vec2::ZERO {
        wheel(events, delta, egui::TouchPhase::Move);
    }
}

/// Turns this frame's touches on the menus into scrolling, before egui sees
/// them. In games touches are left as they are.
pub fn feed(
    fling: &mut Fling,
    events: &mut Vec<egui::Event>,
    ctx: &egui::Context,
    now: f64,
    dt: f32,
    menu: bool,
) {
    if !menu {
        if fling.wheel_open {
            wheel(events, Vec2::ZERO, egui::TouchPhase::End);
        }
        *fling = Fling::default();
        MOVING.store(false, Ordering::Relaxed);
        return;
    }
    // A slider or a list that scrolls itself has the finger.
    let taken = ctx.dragged_id().is_some();
    let slop = ctx.options(|o| o.input_options.max_click_dist);
    let incoming = std::mem::take(events);
    let mut lifted = false;
    let mut swallowing = fling.swallow;
    for event in &incoming {
        let egui::Event::Touch { id, phase, pos, .. } = *event else { continue };
        if fling.finger.is_some_and(|f| f != id) {
            continue;
        }
        match phase {
            egui::TouchPhase::Start => {
                if fling.active() {
                    fling.swallow = true;
                    swallowing = true;
                }
                fling.stop();
                fling.touched(now, pos);
                fling.finger = Some(id);
                fling.origin = Some(pos);
                fling.last = pos;
                fling.axis = None;
                fling.owned = false;
            }
            egui::TouchPhase::Move => {
                fling.moved(now, pos);
                let Some(origin) = fling.origin else { continue };
                match fling.axis {
                    None => {
                        let total = pos - origin;
                        // The same distance egui stops counting it as a tap.
                        if total.length() <= slop || taken {
                            continue;
                        }
                        let axis = if total.x.abs() > total.y.abs() { Vec2::X } else { Vec2::Y };
                        fling.axis = Some(axis);
                        fling.owned = true;
                        let along = total.dot(axis);
                        let past = along - slop * along.signum();
                        fling.last = pos;
                        scroll(fling, events, axis * past);
                    }
                    Some(axis) if fling.owned => {
                        if taken {
                            fling.owned = false;
                            continue;
                        }
                        let delta = (pos - fling.last).dot(axis);
                        fling.last = pos;
                        scroll(fling, events, axis * delta);
                    }
                    Some(_) => {}
                }
            }
            egui::TouchPhase::End | egui::TouchPhase::Cancel => {
                let glide = phase == egui::TouchPhase::End && fling.owned && fling.released(now);
                if !glide {
                    fling.stop();
                    fling.at = None;
                }
                fling.finger = None;
                fling.origin = None;
                fling.owned = false;
                lifted = true;
            }
        }
    }
    for event in incoming {
        match event {
            // The tap that stopped a glide presses nothing.
            egui::Event::PointerButton { .. } if swallowing => {}
            // While gliding the pointer stays where the finger lifted, so
            // the same list keeps getting the scroll.
            egui::Event::PointerGone if fling.active() => {}
            other => events.push(other),
        }
    }
    if lifted {
        fling.swallow = false;
    }
    let gliding = fling.active() && fling.finger.is_none() && !lifted;
    if gliding {
        match fling.step(dt.min(0.1)) {
            Some(delta) => {
                if let Some(at) = fling.at {
                    events.push(egui::Event::PointerMoved(at));
                }
                scroll(fling, events, delta);
            }
            None => {
                fling.at = None;
                events.push(egui::Event::PointerGone);
            }
        }
    } else if lifted && fling.active() {
        // The glide starts next frame; keep frames coming.
    } else if fling.wheel_open && !fling.owned && fling.finger.is_none() && !lifted {
        // Ended on a frame of its own: egui drops the scroll it was given
        // on the frame a scroll ends.
        wheel(events, Vec2::ZERO, egui::TouchPhase::End);
        fling.wheel_open = false;
    }
    let moving = fling.active() || fling.owned;
    MOVING.store(moving, Ordering::Relaxed);
    if moving || fling.wheel_open {
        ctx.request_repaint();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_quick_swipe_keeps_going_and_slows_down() {
        let mut f = Fling::default();
        f.touched(0.0, Pos2::new(100.0, 500.0));
        f.moved(0.05, Pos2::new(100.0, 400.0));
        f.moved(0.1, Pos2::new(100.0, 300.0));
        assert!(f.released(0.1));
        let first = f.step(1.0 / 20.0).unwrap();
        assert!(first.y < -50.0);
        let second = f.step(1.0 / 20.0).unwrap();
        assert!(second.y > first.y);
        let mut steps = 0;
        while f.step(1.0 / 20.0).is_some() {
            steps += 1;
        }
        assert!(steps > 10 && !f.active());
    }

    #[test]
    fn a_slow_drag_or_a_pause_does_not() {
        let mut f = Fling::default();
        f.touched(0.0, Pos2::new(100.0, 500.0));
        f.moved(0.1, Pos2::new(100.0, 495.0));
        assert!(!f.released(0.1));
        f.touched(1.0, Pos2::new(100.0, 500.0));
        f.moved(1.05, Pos2::new(100.0, 300.0));
        assert!(!f.released(1.5));
    }
}
