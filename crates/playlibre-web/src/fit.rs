use std::sync::atomic::Ordering::Relaxed;

use bevy::prelude::*;
use playlibre_engine::view::{GraphicsQuality, LOADING_SCREEN, MENU_SCREEN};

use crate::render_scale::{Fit, RenderScale};

const KIND: &str = if cfg!(feature = "webgpu") { "webgpu" } else { "webgl" };
const SETTLED: f32 = 30.0;
const MOST_FPS: f64 = 360.0;
const LOWER: f32 = 0.8;
const WEAK_START: f32 = 0.9;

#[derive(Default)]
pub struct Played {
    fit: Option<Fit>,
    seconds: f32,
}

pub fn adapt(
    time: Res<Time>,
    mut quality: ResMut<GraphicsQuality>,
    mut scale: ResMut<RenderScale>,
    mut played: Local<Played>,
) {
    if !quality.auto {
        *played = Played::default();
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
    let Some(storage) = crate::storage() else { return };
    let key = format!("playlibre.speed.{KIND}");
    let old = storage.get_item(&key).ok().flatten().and_then(|t| t.parse::<f32>().ok());
    let score = old.map_or(score, |old| old + (score - old) * 0.5);
    let _ = storage.set_item(&key, &format!("{score:.2}"));
}
