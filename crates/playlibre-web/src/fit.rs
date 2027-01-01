use std::sync::atomic::Ordering::Relaxed;

use bevy::prelude::*;
use playlibre_engine::view::{GraphicsQuality, LOADING_SCREEN, MENU_SCREEN};
use wasm_bindgen::{JsCast, JsValue};

use crate::render_scale::{Fit, RenderScale};

const KIND: &str = if cfg!(feature = "webgpu") { "webgpu" } else { "webgl" };
const FIRST: f32 = 10.0;
const SETTLED: f32 = 30.0;
const WARM: f32 = 5.0;
const SLOW: f32 = 0.75;
const MOST_FPS: f64 = 360.0;
const LOWER: f32 = 0.8;
const WEAK_START: f32 = 0.9;

#[derive(Default)]
pub struct Played {
    fit: Option<Fit>,
    seconds: f32,
    rate: Rate,
}

#[derive(Default)]
struct Rate {
    seconds: f32,
    frames: u32,
    warm: f32,
    saved: bool,
}

pub fn adapt(
    time: Res<Time>,
    mut quality: ResMut<GraphicsQuality>,
    mut scale: ResMut<RenderScale>,
    mut played: Local<Played>,
) {
    if !LOADING_SCREEN.load(Relaxed) && !MENU_SCREEN.load(Relaxed) {
        measure(&mut played.rate, time.delta_secs());
    }
    if !quality.auto {
        played.fit = None;
        played.seconds = 0.0;
        if scale.fit.is_some() {
            scale.fit = None;
        }
        return;
    }
    if LOADING_SCREEN.load(Relaxed) || MENU_SCREEN.load(Relaxed) {
        return;
    }
    if played.fit.is_none() {
        played.fit = Some(start(&mut quality));
    }
    let quality = quality.bypass_change_detection();
    if !quality.is_phone() {
        quality.set_target((1000.0 / crate::wake::screen()).min(MOST_FPS) as f32);
    }
    let fit = played.fit.get_or_insert_with(Fit::default);
    let floor = if quality.at_floor() { Fit::LOWEST } else { LOWER };
    fit.floor = floor.max(scale.lowest).min(1.0);
    let (draw, ready) = crate::wake::timings();
    let (draw, ready, goal) =
        (draw as f32 / 1000.0, ready as f32 / 1000.0, crate::wake::goal() as f32 / 1000.0);
    let dt = time.delta_secs();
    let below = fit.scale < fit.floor;
    if below {
        fit.scale = fit.floor;
    }
    if fit.frame(dt, draw, ready, goal) || below || scale.fit.is_none() {
        scale.fit = Some(fit.scale);
    }
    if fit.holding(draw, ready, goal) {
        quality.hold(0.0);
    }
    quality.set_busy(if fit.scale < 1.0 { goal } else { draw.max(ready) });
    let score = f32::from(quality.level) + (fit.scale - 1.0) * 2.0;
    played.seconds += dt;
    if played.seconds > SETTLED {
        played.seconds = 0.0;
        save(score);
    }
}

fn measure(rate: &mut Rate, dt: f32) {
    if !crate::wake::drawing() {
        *rate = Rate { saved: rate.saved, ..Rate::default() };
        return;
    }
    if rate.warm < WARM {
        rate.warm += dt;
        return;
    }
    rate.seconds += dt;
    rate.frames += 1;
    if rate.seconds <= if rate.saved { SETTLED } else { FIRST } {
        return;
    }
    let fps = rate.frames as f32 / rate.seconds;
    let slow = !rate.saved && fps < 1000.0 / crate::wake::goal() as f32 * SLOW;
    rate.seconds = 0.0;
    rate.frames = 0;
    rate.saved = true;
    let other = if cfg!(feature = "webgpu") { "webgl" } else { "webgpu" };
    let tried =
        crate::storage().and_then(|s| s.get_item(&format!("playlibre.fps.{other}")).ok().flatten()).is_some();
    blend(&format!("playlibre.fps.{KIND}"), fps);
    if slow && !tried {
        switch();
    }
}

fn start(quality: &mut GraphicsQuality) -> Fit {
    if let Some(score) = saved() {
        quality.start_at(score.ceil().clamp(1.0, f32::from(GraphicsQuality::MAX)) as u8);
    }
    let mut fit = Fit::default();
    if quality.weak() {
        fit.scale = WEAK_START;
    }
    fit
}

fn saved() -> Option<f32> {
    let storage = crate::storage()?;
    storage.get_item(&format!("playlibre.speed.{KIND}")).ok().flatten()?.parse::<f32>().ok()
}

fn save(score: f32) {
    blend(&format!("playlibre.speed.{KIND}"), score);
}

fn blend(key: &str, value: f32) {
    let Some(storage) = crate::storage() else { return };
    let old = storage.get_item(key).ok().flatten().and_then(|t| t.parse::<f32>().ok());
    let value = old.map_or(value, |old| old + (value - old) * 0.5);
    let _ = storage.set_item(key, &format!("{value:.2}"));
}

fn switch() {
    let Some(window) = web_sys::window() else { return };
    let Ok(f) = js_sys::Reflect::get(&window, &"playlibreSlow".into()) else { return };
    if let Some(f) = f.dyn_ref::<js_sys::Function>() {
        let _ = f.call0(&JsValue::NULL);
    }
}
