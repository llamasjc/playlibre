use std::sync::atomic::Ordering;

use bevy::prelude::*;
use playlibre_engine::picture_stream::PictureStream;

const MB: u64 = 1 << 20;
const STEP: u64 = 128 * MB;
const LEAST: u64 = 32 * MB;

fn device_gb() -> Option<f64> {
    let navigator = web_sys::window()?.navigator();
    js_sys::Reflect::get(&navigator, &"deviceMemory".into()).ok()?.as_f64().filter(|gb| *gb > 0.0)
}

fn pictures(gb: f64, phone: bool) -> u64 {
    match (phone, gb) {
        (true, ..2.5) => 48 * MB,
        (true, ..4.5) => 96 * MB,
        (true, _) => 128 * MB,
        (false, ..4.5) => 256 * MB,
        (false, _) => 512 * MB,
    }
}

fn most(gb: f64, phone: bool) -> u64 {
    match (phone, gb) {
        (true, ..2.5) => 384 * MB,
        (true, _) => 640 * MB,
        (false, ..4.5) => 1024 * MB,
        (false, _) => 2048 * MB,
    }
}

fn used() -> u64 {
    core::arch::wasm32::memory_size::<0>() as u64 * 65536
}

pub fn watch(mut stream: ResMut<PictureStream>, mut next: Local<u64>) {
    if *next == 0 {
        let phone = crate::touch_screen();
        let gb = device_gb().unwrap_or(if phone { 3.0 } else { 8.0 });
        stream.budget = stream.budget.min(pictures(gb, phone));
        *next = most(gb, phone);
    }
    let used = used();
    if used >= *next {
        *next = used + STEP;
        stream.budget = (stream.budget / 2).max(LEAST);
        playlibre_engine::MEMORY_LOW.fetch_add(1, Ordering::Relaxed);
    }
}
