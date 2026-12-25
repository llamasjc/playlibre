use std::cell::RefCell;
use std::collections::VecDeque;

use playlibre_engine::view::GraphicsQuality;
use playlibre_instance::serde_json::json;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;

use crate::game_menu::{Sending, Sent};

const LINES: usize = 300;
const FRAMES: usize = 600;
const SLOW: f32 = 1.0 / 30.0;

thread_local! {
    static RECENT: RefCell<VecDeque<String>> = const { RefCell::new(VecDeque::new()) };
    static TIMES: RefCell<VecDeque<f32>> = const { RefCell::new(VecDeque::new()) };
}

pub fn line(text: &str) {
    RECENT.with_borrow_mut(|lines| {
        if lines.len() == LINES {
            lines.pop_front();
        }
        lines.push_back(text.to_owned());
    });
}

pub fn frame(seconds: f32) {
    TIMES.with_borrow_mut(|times| {
        if times.len() == FRAMES {
            times.pop_front();
        }
        times.push_back(seconds);
    });
}

fn log() -> String {
    RECENT.with_borrow(|lines| lines.iter().cloned().collect::<Vec<_>>().join("\n"))
}

fn speed(quality: Option<&GraphicsQuality>) -> String {
    let (count, total, worst, slow) = TIMES.with_borrow(|times| {
        (
            times.len(),
            times.iter().sum::<f32>(),
            times.iter().copied().fold(0.0f32, f32::max),
            times.iter().filter(|t| **t > SLOW).count(),
        )
    });
    let mut text = if total > 0.0 {
        format!("fps {:.1}\nworst {:.1} ms\nslow {slow} of {count}\n", count as f32 / total, worst * 1000.0)
    } else {
        String::new()
    };
    if let Some(q) = quality {
        text.push_str(&format!("graphics {}{}\n", q.level, if q.auto { " auto" } else { "" }));
    }
    text
}

fn call(name: &str, body: String) -> Option<js_sys::Promise> {
    let window = web_sys::window()?;
    let f: js_sys::Function = js_sys::Reflect::get(&window, &name.into()).ok()?.dyn_into().ok()?;
    f.call1(&JsValue::NULL, &body.into()).ok()?.dyn_into().ok()
}

fn body(game: String, crash: String, quality: Option<&GraphicsQuality>) -> String {
    json!({
        "version": env!("CARGO_PKG_VERSION"),
        "game": game,
        "crash": crash,
        "speed": speed(quality),
        "log": log(),
    })
    .to_string()
}

pub fn send(sending: Sending, game: String, crash: String, quality: &GraphicsQuality) {
    let Some(promise) = call("playlibreReport", body(game, crash, Some(quality))) else {
        *sending.lock().unwrap() = Sent::Failed("could not send".into());
        return;
    };
    wasm_bindgen_futures::spawn_local(async move {
        let sent = match JsFuture::from(promise).await {
            Ok(_) => Sent::Yes,
            Err(why) => Sent::Failed(why.as_string().unwrap_or_else(|| "could not send".into())),
        };
        *sending.lock().unwrap() = sent;
    });
}

pub fn crashed(text: &str) {
    let _ = call("playlibreCrashed", body(String::new(), text.to_owned(), None));
}

pub fn out_of_memory(text: &str) {
    let _ =
        call("playlibreCrashed", json!({ "version": env!("CARGO_PKG_VERSION"), "crash": text }).to_string());
}

pub fn graphics_lost(text: &str) {
    let _ = call("playlibreGraphicsLost", body(String::new(), text.to_owned(), None));
}
