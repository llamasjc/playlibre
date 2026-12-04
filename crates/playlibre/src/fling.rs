#![cfg_attr(not(any(target_os = "android", target_os = "ios")), allow(dead_code))]

use bevy_egui::egui::{Pos2, Vec2};
use std::collections::VecDeque;

const KEEP: f64 = 0.15;
const SLOWEST: f32 = 40.0;
const DECAY: f32 = 3.5;

#[derive(Default)]
pub struct Fling {
    samples: VecDeque<(f64, Pos2)>,
    speed: Vec2,
    at: Option<Pos2>,
    fresh: bool,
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

    pub fn released(&mut self, t: f64) -> bool {
        let speed = match (self.samples.front(), self.samples.back()) {
            (Some((t0, p0)), Some((t1, p1))) if t1 - t0 > 0.005 && t - t1 < 0.1 => {
                (*p1 - *p0) / (t1 - t0) as f32
            }
            _ => Vec2::ZERO,
        };
        self.at = self.samples.back().map(|(_, p)| *p);
        self.samples.clear();
        if speed.length() < SLOWEST * 4.0 {
            return false;
        }
        self.speed = speed;
        self.fresh = true;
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
        let delta = self.speed * dt;
        self.speed *= (-DECAY * dt).exp();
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
    use bevy_egui::egui;
    let Ok((mut input, mut ctx)) = contexts.single_mut() else { return };
    let ctx = ctx.get_mut();
    let now = time.elapsed_secs_f64();
    let menu = playlibre_engine::view::MENU_SCREEN.load(std::sync::atomic::Ordering::Relaxed);
    let events = &mut input.0.events;
    let mut released = false;
    for event in events.iter() {
        if let egui::Event::Touch { phase, pos, .. } = event {
            match phase {
                egui::TouchPhase::Start => fling.touched(now, *pos),
                egui::TouchPhase::Move => fling.moved(now, *pos),
                egui::TouchPhase::End => released = fling.released(now),
                egui::TouchPhase::Cancel => fling.stop(),
            }
        }
    }
    if released && menu {
        events.retain(|e| !matches!(e, egui::Event::PointerGone));
        return;
    }
    if !fling.active() {
        return;
    }
    let ended = |events: &mut Vec<egui::Event>, fling: &mut Fling| {
        fling.stop();
        events.push(egui::Event::PointerGone);
    };
    if !menu || std::mem::take(&mut fling.fresh) && ctx.input(|i| i.pointer.velocity() != Vec2::ZERO) {
        ended(events, &mut fling);
        return;
    }
    match fling.step(time.delta_secs().min(0.1)) {
        Some(delta) => {
            if let Some(at) = fling.at {
                events.push(egui::Event::PointerMoved(at));
            }
            events.push(egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta,
                phase: egui::TouchPhase::Move,
                modifiers: egui::Modifiers::NONE,
            });
            ctx.request_repaint();
        }
        None => ended(events, &mut fling),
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
