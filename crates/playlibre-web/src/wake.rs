use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use bevy::prelude::*;
use bevy::winit::{EventLoopProxyWrapper, UpdateMode, WinitSettings, WinitUserEvent};
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;

const HIDDEN_STEP: f64 = 100.0;
const IDLE_STEP: f64 = 250.0;

thread_local! {
    static STEP: RefCell<Option<Box<dyn Fn()>>> = const { RefCell::new(None) };
    static LAST: Cell<f64> = const { Cell::new(f64::NEG_INFINITY) };
    static IDLE: Cell<bool> = const { Cell::new(false) };
    static IDLE_LAST: Cell<f64> = const { Cell::new(f64::NEG_INFINITY) };
}

pub fn idle(on: bool) {
    IDLE.set(on);
}

pub fn setup(app: &mut App) {
    let manual = UpdateMode::Reactive {
        wait: Duration::MAX,
        react_to_device_events: false,
        react_to_user_events: true,
        react_to_window_events: false,
    };
    app.insert_resource(WinitSettings { focused_mode: manual, unfocused_mode: manual });
    let proxy = (**app.world().resource::<EventLoopProxyWrapper>()).clone();
    STEP.with(|s| {
        *s.borrow_mut() = Some(Box::new(move || {
            let _ = proxy.send_event(WinitUserEvent::WakeUp);
        }))
    });
    frames();
    if let Some(window) = web_sys::window() {
        let tick = Closure::<dyn FnMut()>::new(nudge);
        let _ = window.set_interval_with_callback_and_timeout_and_arguments_0(
            tick.as_ref().unchecked_ref(),
            HIDDEN_STEP as i32,
        );
        tick.forget();
    }
}

fn step() {
    STEP.with(|s| {
        if let Some(step) = s.borrow().as_ref() {
            step();
        }
    });
}

fn frames() {
    let next: Rc<RefCell<Option<Closure<dyn FnMut()>>>> = Rc::new(RefCell::new(None));
    let again = next.clone();
    *next.borrow_mut() = Some(Closure::new(move || {
        request(&again);
        if IDLE.get() && now() - IDLE_LAST.get() < IDLE_STEP {
            return;
        }
        step();
        IDLE_LAST.set(now());
    }));
    request(&next);
}

fn request(frame: &Rc<RefCell<Option<Closure<dyn FnMut()>>>>) {
    if let (Some(window), Some(frame)) = (web_sys::window(), frame.borrow().as_ref()) {
        let _ = window.request_animation_frame(frame.as_ref().unchecked_ref());
    }
}

pub fn now() -> f64 {
    web_sys::window().and_then(|w| w.performance()).map_or(0.0, |p| p.now())
}

fn hidden() -> bool {
    web_sys::window().and_then(|w| w.document()).is_some_and(|d| d.hidden())
}

pub fn nudge() {
    if !hidden() {
        return;
    }
    let now = now();
    if now - LAST.get() < HIDDEN_STEP {
        return;
    }
    LAST.set(now);
    step();
}
