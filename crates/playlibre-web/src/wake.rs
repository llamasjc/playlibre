use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use bevy::prelude::*;
#[cfg(feature = "webgpu")]
use bevy::render::{Render, RenderApp, RenderSystems, renderer::RenderQueue};
use bevy::window::RequestRedraw;
use bevy::winit::{EventLoopProxyWrapper, UpdateMode, WinitSettings, WinitUserEvent};
use bevy_egui::{EguiContext, EguiPreUpdateSet};
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;

const HIDDEN_STEP: f64 = 100.0;
const IDLE_STEP: f64 = 250.0;
/// Frames the graphics card may be behind by. With WebGPU a browser takes new
/// frames however far behind the card is: while it got the first shaders
/// ready, hundreds of frames queued up, and the page stood still until every
/// one of them had been drawn.
const MOST_BEHIND: u32 = 3;
/// A frame is made after this long all the same, so a lost card is noticed.
const LONGEST_WAIT: f64 = 10_000.0;

/// Frames handed to the graphics card that it hasn't finished.
static BEHIND: AtomicU32 = AtomicU32::new(0);

thread_local! {
    static STEP: RefCell<Option<Box<dyn Fn()>>> = const { RefCell::new(None) };
    static LAST: Cell<f64> = const { Cell::new(f64::NEG_INFINITY) };
    static IDLE: Cell<bool> = const { Cell::new(false) };
    static STEPPED: Cell<f64> = const { Cell::new(f64::NEG_INFINITY) };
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

/// Counts the frames the graphics card has yet to finish (WebGL 2 makes the
/// page wait by itself), and leaves making frames to [`frames`] alone.
pub struct PacePlugin;

impl Plugin for PacePlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(PreUpdate, no_wake_ups.after(EguiPreUpdateSet::InitContexts))
            .add_systems(Last, no_extra_frames);
    }

    #[cfg(feature = "webgpu")]
    fn finish(&self, app: &mut App) {
        if let Some(render) = app.get_sub_app_mut(RenderApp) {
            render.add_systems(Render, handed_over.in_set(RenderSystems::Cleanup));
        }
    }
}

/// The UI asks for another frame whenever something in it moves, by waking the
/// page's event loop and with a message. Both made frames past the ones
/// [`frames`] holds back.
fn no_wake_ups(mut contexts: Query<&mut EguiContext, Added<EguiContext>>) {
    for mut context in &mut contexts {
        context.get_mut().set_request_repaint_callback(|_| {});
    }
}

fn no_extra_frames(mut asked: ResMut<Messages<RequestRedraw>>) {
    asked.clear();
}

#[cfg(feature = "webgpu")]
fn handed_over(queue: Res<RenderQueue>) {
    BEHIND.fetch_add(1, Ordering::Relaxed);
    queue.on_submitted_work_done(|| {
        BEHIND.fetch_sub(1, Ordering::Relaxed);
    });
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
        let since = now() - STEPPED.get();
        if IDLE.get() && since < IDLE_STEP {
            return;
        }
        if BEHIND.load(Ordering::Relaxed) >= MOST_BEHIND && since < LONGEST_WAIT {
            return;
        }
        step();
        STEPPED.set(now());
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
