use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::time::Duration;

use bevy::prelude::*;
use bevy::render::render_resource::PollType;
use bevy::render::renderer::{RenderDevice, RenderQueue};
use bevy::render::{Render, RenderApp, RenderSystems};
use bevy::time::TimeReceiver;
use bevy::window::RequestRedraw;
use bevy::winit::{EventLoopProxyWrapper, UpdateMode, WinitSettings, WinitUserEvent};
use bevy_egui::{EguiContext, EguiPostUpdateSet, EguiPreUpdateSet};
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;

const HIDDEN_STEP: f64 = 100.0;
const HIDDEN_IDLE_STEP: f64 = 1000.0;
const IDLE_STEP: f64 = 250.0;
/// Frames the graphics card may be behind by. A browser takes new frames
/// however far behind the card is, and each one waiting in line makes the
/// game answer that much later.
const MOST_BEHIND: u32 = 2;
/// A frame is made after this long all the same, so a lost card is noticed.
const LONGEST_WAIT: f64 = 10_000.0;

/// How early the next frame should be ready, as a share of the time the card
/// takes for one, so it never runs out of work.
const EARLY: f64 = 0.15;
/// How often WebGL 2 is asked what is finished, in milliseconds.
#[cfg(not(feature = "webgpu"))]
const ASK: i32 = 2;
/// How much each frame moves the averages.
const AVERAGE: f64 = 0.15;
static FPS: AtomicU32 = AtomicU32::new(1000);
const PULL: f64 = 0.1;
const EVEN: f64 = 8.0;

/// How the frames handed to the graphics card are getting on. All times are
/// in milliseconds.
#[derive(Clone, Copy)]
struct Card {
    /// Frames it hasn't finished.
    behind: u32,
    /// How long the page takes to get a frame ready, and the card to draw it.
    ready: f64,
    draw: f64,
    began: Option<f64>,
    handed: f64,
    finished: f64,
}

impl Card {
    const NONE: Self = Self { behind: 0, ready: 0.0, draw: 0.0, began: None, handed: 0.0, finished: 0.0 };

    /// How long to wait before starting on the next frame, for it to be
    /// ready just as the card is done with the one before.
    fn wait(&self, now: f64) -> Option<f64> {
        match self.behind {
            0 => Some(0.0),
            MOST_BEHIND.. => None,
            _ => {
                let done = self.handed.max(self.finished) + self.draw * (1.0 - EARLY);
                Some((done - self.ready - now).max(0.0))
            }
        }
    }

    fn hand_over(&mut self, now: f64) {
        self.behind += 1;
        self.handed = now;
        if let Some(began) = self.began.take() {
            self.ready += (now - began - self.ready) * AVERAGE;
        }
    }

    fn finish(&mut self, handed: f64, now: f64) {
        self.behind = self.behind.saturating_sub(1);
        let took = (now - handed.max(self.finished)).clamp(0.0, 500.0);
        let took = if handed < self.finished { took } else { took.min(self.draw) };
        self.draw += (took - self.draw) * AVERAGE;
        self.finished = now;
    }
}

thread_local! {
    static STEP: RefCell<Option<Box<dyn Fn()>>> = const { RefCell::new(None) };
    static LAST: Cell<f64> = const { Cell::new(f64::NEG_INFINITY) };
    static IDLE: Cell<bool> = const { Cell::new(false) };
    static CARD: Cell<Card> = const { Cell::new(Card::NONE) };
    static WAITING: Cell<bool> = const { Cell::new(false) };
    #[cfg(not(feature = "webgpu"))]
    static ASKING: Cell<bool> = const { Cell::new(false) };
    static DEVICE: RefCell<Option<RenderDevice>> = const { RefCell::new(None) };
    static STEPPED: Cell<f64> = const { Cell::new(f64::NEG_INFINITY) };
    static SEEN: Cell<(f64, f64)> = const { Cell::new((0.0, 1000.0 / 60.0)) };
    static OPENED: Cell<f64> = const { Cell::new(f64::NEG_INFINITY) };
    static SHOWN: Cell<f64> = const { Cell::new(f64::NEG_INFINITY) };
    static WINDOW: Option<web_sys::Window> = web_sys::window();
    static DOCUMENT: Option<web_sys::Document> = web_sys::window().and_then(|w| w.document());
    static PERFORMANCE: Option<web_sys::Performance> = web_sys::window().and_then(|w| w.performance());
}

pub fn timings() -> (f64, f64) {
    let card = CARD.get();
    #[cfg(not(feature = "webgpu"))]
    let draw = crate::gpu_time::took().unwrap_or(card.draw);
    #[cfg(feature = "webgpu")]
    let draw = card.draw;
    (draw, card.ready)
}

pub fn screen() -> f64 {
    SEEN.get().1
}

pub fn goal() -> f64 {
    interval(screen())
}

pub fn cap(fps: u32) {
    FPS.store(fps.max(1), Relaxed);
}

fn interval(screen: f64) -> f64 {
    let cap = 1000.0 / f64::from(FPS.load(Relaxed));
    screen * ((cap - screen * 0.5) / screen).ceil().max(1.0)
}

fn early(since: f64, screen: f64) -> bool {
    since < interval(screen) - screen * 0.5
}

pub fn drawing() -> bool {
    !IDLE.get() && !hidden()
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

/// Counts the frames the graphics card has yet to finish, and leaves making
/// frames to [`frames`] alone.
pub struct PacePlugin;

impl Plugin for PacePlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(PreUpdate, no_wake_ups.after(EguiPreUpdateSet::InitContexts))
            .add_systems(PostUpdate, send.before(EguiPostUpdateSet::EndPass))
            .add_systems(Last, no_extra_frames);
    }

    fn finish(&self, app: &mut App) {
        // It tells when the last frame was done, however long ago that was.
        app.world_mut().remove_resource::<TimeReceiver>();
        if let Some(render) = app.get_sub_app_mut(RenderApp) {
            render.add_systems(Render, handed_over.in_set(RenderSystems::Cleanup));
            #[cfg(not(feature = "webgpu"))]
            render.add_systems(Render, crate::gpu_time::begin.in_set(RenderSystems::Prepare));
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

/// What the step wrote goes out before the frame is drawn.
fn send() {
    crate::socket::pump();
}

fn no_extra_frames(mut asked: ResMut<Messages<RequestRedraw>>) {
    asked.clear();
}

fn handed_over(queue: Res<RenderQueue>, device: Res<RenderDevice>) {
    DEVICE.with_borrow_mut(|kept| {
        kept.get_or_insert_with(|| device.clone());
    });
    // So that putting it on the canvas counts too.
    #[cfg(not(feature = "webgpu"))]
    queue.submit([]);
    #[cfg(not(feature = "webgpu"))]
    crate::gpu_time::end();
    let handed = now();
    card(|card| card.hand_over(handed));
    queue.on_submitted_work_done(move || card(|card| card.finish(handed, now())));
    #[cfg(not(feature = "webgpu"))]
    keep_asking();
}

fn card<T>(with: impl FnOnce(&mut Card) -> T) -> T {
    let mut card = CARD.get();
    let out = with(&mut card);
    CARD.set(card);
    out
}

fn pump() {
    crate::assets::pump();
    crate::socket::pump();
    #[cfg(target_feature = "atomics")]
    crate::threads::pump();
    playlibre_engine::offload::compile_scripts();
    crate::worker::tidy();
}

fn step() {
    pump();
    STEP.with(|s| {
        if let Some(step) = s.borrow().as_ref() {
            step();
        }
    });
    pump();
}

/// The least time between two pictures of the screen, or as long as the card
/// takes for one: more of them can't be seen.
fn note_screen(at: f64) {
    let (last, least) = SEEN.get();
    let since = at - last;
    let least = if since > 2.5 { (least * 1.000_1).min(since) } else { least };
    SEEN.set((at, least));
    #[cfg(target_feature = "atomics")]
    playlibre_engine::overlap::set_screen(interval(least).max(CARD.get().draw) / 1000.0);
}

fn frames() {
    let next: Rc<RefCell<Option<Closure<dyn FnMut(f64)>>>> = Rc::new(RefCell::new(None));
    let again = next.clone();
    let start = Closure::<dyn FnMut()>::new(|| {
        if WAITING.replace(false) {
            frame(now(), OPENED.get());
        }
    });
    *next.borrow_mut() = Some(Closure::new(move |at: f64| {
        request(&again);
        note_screen(at);
        ask();
        let now = now();
        let since = now - STEPPED.get();
        let card = CARD.get();
        if WAITING.get() && card.behind > 0
            || IDLE.get() && since < IDLE_STEP
            || early(at - OPENED.get(), screen())
        {
            return;
        }
        WAITING.set(false);
        let made = match card.wait(now) {
            Some(wait) if wait >= 1.0 => {
                WAITING.set(later(&start, wait as i32));
                WAITING.get()
            }
            Some(_) => {
                frame(now, at);
                true
            }
            None if since >= LONGEST_WAIT => {
                frame(now, at);
                true
            }
            None => false,
        };
        if made {
            OPENED.set(at);
        }
    }));
    request(&next);
}

fn frame(now: f64, at: f64) {
    card(|card| card.began = Some(now));
    STEPPED.set(now);
    playlibre_engine::between::show_at((now - shown(at)) / 1000.0);
    step();
}

fn shown(at: f64) -> f64 {
    let last = SHOWN.get();
    let screen = screen();
    let gap = at - last;
    let next = if gap.is_finite() && gap > 0.0 && gap < screen * EVEN {
        let even = last + (gap / screen).round().max(1.0) * screen;
        even + (at - even) * PULL
    } else {
        at.max(last)
    };
    SHOWN.set(next);
    next
}

fn later(what: &Closure<dyn FnMut()>, wait: i32) -> bool {
    WINDOW.with(|window| {
        window.as_ref().is_some_and(|window| {
            window
                .set_timeout_with_callback_and_timeout_and_arguments_0(what.as_ref().unchecked_ref(), wait)
                .is_ok()
        })
    })
}

/// WebGL 2 only tells what is finished when asked.
fn ask() {
    DEVICE.with_borrow(|device| device.as_ref().map(|device| device.poll(PollType::Poll)));
}

/// Asks until every frame is finished.
#[cfg(not(feature = "webgpu"))]
fn keep_asking() {
    thread_local! {
        static AGAIN: Closure<dyn FnMut()> = Closure::new(|| {
            ASKING.set(false);
            ask();
            keep_asking();
        });
    }
    if CARD.get().behind > 0 && !ASKING.get() {
        ASKING.set(AGAIN.with(|again| later(again, ASK)));
    }
}

fn request(frame: &Rc<RefCell<Option<Closure<dyn FnMut(f64)>>>>) {
    WINDOW.with(|window| {
        if let (Some(window), Some(frame)) = (window, frame.borrow().as_ref()) {
            let _ = window.request_animation_frame(frame.as_ref().unchecked_ref());
        }
    });
}

pub fn now() -> f64 {
    PERFORMANCE.with(|p| p.as_ref().map_or(0.0, |p| p.now()))
}

fn hidden() -> bool {
    DOCUMENT.with(|d| d.as_ref().is_some_and(|d| d.hidden()))
}

pub fn nudge() {
    if !hidden() {
        return;
    }
    let now = now();
    if now - LAST.get() < if IDLE.get() { HIDDEN_IDLE_STEP } else { HIDDEN_STEP } {
        return;
    }
    LAST.set(now);
    step();
}
