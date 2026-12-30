use std::sync::atomic::{AtomicBool, AtomicU8, Ordering::Relaxed};

use bevy::prelude::*;
use js_sys::{Array, Function, Promise, Reflect};
use playlibre_engine::view::{FPS_CAP, GraphicsQuality};
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;

static LOW: AtomicBool = AtomicBool::new(false);
static HEAT: AtomicU8 = AtomicU8::new(0);

const LOW_BATTERY: f64 = 0.2;
const CHECK_MS: i32 = 5000;

fn heat_of(state: &str) -> u8 {
    match state {
        "fair" => 1,
        "serious" => 2,
        "critical" => 3,
        _ => 0,
    }
}

fn saving(low: bool, heat: u8, half: bool) -> bool {
    low || heat >= 2 || half
}

pub fn setup(app: &mut App) {
    if !crate::touch_screen() {
        return;
    }
    battery();
    pressure();
    app.add_systems(Last, apply);
}

fn apply(mut quality: ResMut<GraphicsQuality>, mut was: Local<Option<bool>>) {
    let quality = quality.bypass_change_detection();
    let heat = HEAT.load(Relaxed);
    quality.set_heat(heat);
    let saving = saving(LOW.load(Relaxed), heat, quality.half_rate());
    if *was == Some(saving) {
        return;
    }
    *was = Some(saving);
    let fps = if saving { 30 } else { 60 };
    crate::wake::cap(fps);
    FPS_CAP.store(if saving { fps } else { 0 }, Relaxed);
    quality.set_target(fps as f32);
}

fn quiet(promise: Promise) {
    thread_local! {
        static NOTHING: Closure<dyn FnMut(JsValue)> = Closure::new(|_| {});
    }
    NOTHING.with(|nothing| {
        let _ = promise.catch(nothing);
    });
}

fn battery() {
    let Some(window) = web_sys::window() else { return };
    let navigator = window.navigator();
    let Ok(get) = Reflect::get(&navigator, &"getBattery".into()) else { return };
    let Some(get) = get.dyn_ref::<Function>() else { return };
    let Ok(promise) = get.call0(&navigator) else { return };
    let Ok(promise) = promise.dyn_into::<Promise>() else { return };
    let found = Closure::<dyn FnMut(JsValue)>::new(move |manager: JsValue| {
        let read = move || {
            let charging =
                Reflect::get(&manager, &"charging".into()).ok().and_then(|v| v.as_bool()).unwrap_or(true);
            let level = Reflect::get(&manager, &"level".into()).ok().and_then(|v| v.as_f64()).unwrap_or(1.0);
            LOW.store(!charging && level <= LOW_BATTERY, Relaxed);
        };
        read();
        let tick = Closure::<dyn FnMut()>::new(read);
        if let Some(window) = web_sys::window() {
            let _ = window.set_interval_with_callback_and_timeout_and_arguments_0(
                tick.as_ref().unchecked_ref(),
                CHECK_MS,
            );
        }
        tick.forget();
    });
    quiet(promise.then(&found));
    found.forget();
}

fn pressure() {
    let Some(window) = web_sys::window() else { return };
    let Ok(observer) = Reflect::get(&window, &"PressureObserver".into()) else { return };
    let Some(observer) = observer.dyn_ref::<Function>() else { return };
    let changed = Closure::<dyn FnMut(JsValue)>::new(|records: JsValue| {
        let Some(last) = records.dyn_ref::<Array>().and_then(|r| r.iter().last()) else { return };
        let state = Reflect::get(&last, &"state".into()).ok().and_then(|s| s.as_string()).unwrap_or_default();
        HEAT.store(heat_of(&state), Relaxed);
    });
    let Ok(observer) = Reflect::construct(observer, &Array::of1(changed.as_ref())) else { return };
    changed.forget();
    let Ok(observe) = Reflect::get(&observer, &"observe".into()) else { return };
    let Some(observe) = observe.dyn_ref::<Function>() else { return };
    let options = js_sys::Object::new();
    let _ = Reflect::set(&options, &"sampleInterval".into(), &CHECK_MS.into());
    if let Ok(promise) = observe.call2(&observer, &"cpu".into(), &options)
        && let Ok(promise) = promise.dyn_into::<Promise>()
    {
        quiet(promise);
    }
}
