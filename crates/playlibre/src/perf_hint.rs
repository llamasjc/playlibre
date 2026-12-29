#![allow(unsafe_code)]

use std::ffi::c_void;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::{Duration, Instant};

use bevy::prelude::*;
use bevy::render::view::prepare_windows;
use bevy::render::{Render, RenderApp, RenderSystems};

static TARGET: AtomicI64 = AtomicI64::new(16_666_667);

type GetManager = unsafe extern "C" fn() -> *mut c_void;
type Create = unsafe extern "C" fn(*mut c_void, *const i32, usize, i64) -> *mut c_void;
type Report = unsafe extern "C" fn(*mut c_void, i64) -> i32;
type Close = unsafe extern "C" fn(*mut c_void);
type SetThreads = unsafe extern "C" fn(*mut c_void, *const i32, usize) -> i32;
type Efficient = unsafe extern "C" fn(*mut c_void, bool) -> i32;

struct Api {
    manager: *mut c_void,
    create: Create,
    report: Report,
    target: Report,
    close: Close,
    set_threads: Option<SetThreads>,
    efficient: Option<Efficient>,
}

// SAFETY: the manager is a process-wide singleton the NDK lets any thread use.
unsafe impl Send for Api {}
unsafe impl Sync for Api {}

static API: OnceLock<Option<Api>> = OnceLock::new();

fn api() -> Option<&'static Api> {
    API.get_or_init(Api::load).as_ref()
}

impl Api {
    fn load() -> Option<Api> {
        // SAFETY: the NDK's signatures for these symbols (API 33, threads 34,
        // power efficiency 35).
        unsafe {
            let lib = libc::dlopen(c"libandroid.so".as_ptr(), libc::RTLD_NOW);
            if lib.is_null() {
                return None;
            }
            let sym = |name: &std::ffi::CStr| {
                let p = libc::dlsym(lib, name.as_ptr());
                (!p.is_null()).then_some(p)
            };
            let get: GetManager = std::mem::transmute(sym(c"APerformanceHint_getManager")?);
            let api = Api {
                manager: std::ptr::null_mut(),
                create: std::mem::transmute::<*mut c_void, Create>(sym(c"APerformanceHint_createSession")?),
                report: std::mem::transmute::<*mut c_void, Report>(sym(
                    c"APerformanceHint_reportActualWorkDuration",
                )?),
                target: std::mem::transmute::<*mut c_void, Report>(sym(
                    c"APerformanceHint_updateTargetWorkDuration",
                )?),
                close: std::mem::transmute::<*mut c_void, Close>(sym(c"APerformanceHint_closeSession")?),
                set_threads: sym(c"APerformanceHint_setThreads")
                    .map(|p| std::mem::transmute::<*mut c_void, SetThreads>(p)),
                efficient: sym(c"APerformanceHint_setPreferPowerEfficiency")
                    .map(|p| std::mem::transmute::<*mut c_void, Efficient>(p)),
            };
            let manager = get();
            (!manager.is_null()).then_some(Api { manager, ..api })
        }
    }
}

struct Session {
    raw: *mut c_void,
    target: i64,
    efficient: bool,
}

// SAFETY: a session is only used by whoever owns it, one thread at a time.
unsafe impl Send for Session {}
unsafe impl Sync for Session {}

impl Session {
    fn new(api: &Api, tids: &[i32], target: i64) -> Option<Session> {
        // SAFETY: the thread ids are live threads of this process.
        let raw = unsafe { (api.create)(api.manager, tids.as_ptr(), tids.len(), target) };
        (!raw.is_null()).then_some(Session { raw, target, efficient: false })
    }

    fn set_threads(&mut self, api: &Api, tids: &[i32]) -> bool {
        // SAFETY: a live session from this api.
        api.set_threads.is_some_and(|set| unsafe { set(self.raw, tids.as_ptr(), tids.len()) } == 0)
    }

    /// Reports one frame's `work` in nanoseconds. While the phone is hot
    /// the work may go to slower, cooler cores.
    fn report(&mut self, api: &Api, work: i64, target: i64, hot: bool) {
        // SAFETY: a live session from this api.
        unsafe {
            if target != self.target {
                (api.target)(self.raw, target);
                self.target = target;
            }
            if hot != self.efficient
                && let Some(efficient) = api.efficient
            {
                efficient(self.raw, hot);
                self.efficient = hot;
            }
            if work > 0 {
                (api.report)(self.raw, work);
            }
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Some(api) = api() {
            // SAFETY: a live session from this api, closed once.
            unsafe { (api.close)(self.raw) };
        }
    }
}

fn tid() -> i32 {
    // SAFETY: no arguments.
    unsafe { libc::gettid() }
}

#[derive(Default)]
struct Hint {
    session: Option<Session>,
    tids: Vec<i32>,
    next: Vec<i32>,
    start: Option<Instant>,
    frames: u32,
}

#[derive(Resource, Default)]
struct RenderHint {
    session: Option<Session>,
    start: Option<Instant>,
    waited: Duration,
    waiting: Option<Instant>,
}

pub(crate) fn add(app: &mut App) {
    if api().is_none() {
        return;
    }
    app.insert_non_send(Hint::default())
        .add_systems(First, start)
        .add_systems(Last, report.before(crate::cap_frame_rate));
    if let Some(render) = app.get_sub_app_mut(RenderApp) {
        render.init_resource::<RenderHint>().add_systems(
            Render,
            (
                render_start.before(RenderSystems::ExtractCommands),
                wait_start.in_set(RenderSystems::PrepareViews).before(prepare_windows),
                wait_end.in_set(RenderSystems::PrepareViews).after(prepare_windows),
                render_report.in_set(RenderSystems::PostCleanup),
            ),
        );
    }
}

fn hot() -> bool {
    crate::power::heat() >= 2
}

fn start(mut hint: NonSendMut<Hint>) {
    hint.start = Some(Instant::now());
}

fn report(mut hint: NonSendMut<Hint>, monitors: Query<&bevy::window::Monitor>) {
    let hint = &mut *hint;
    let Some(api) = api() else { return };
    let Some(start) = hint.start.take() else { return };
    let work = start.elapsed().as_nanos() as i64;
    let target = monitors
        .iter()
        .next()
        .and_then(|m| m.refresh_rate_millihertz)
        .filter(|&mhz| mhz > 0)
        .map_or(16_666_667, |mhz| crate::power::frame_nanos(crate::power::saving(), mhz));
    TARGET.store(target, Ordering::Relaxed);
    hint.frames = hint.frames.wrapping_add(1);
    if hint.session.is_none() || hint.frames.is_multiple_of(120) {
        hint.next.clear();
        hint.next.push(tid());
        playlibre_script::cores::busy_tids(&mut hint.next);
        if hint.session.is_none() || hint.next != hint.tids {
            let moved = hint.session.as_mut().is_some_and(|s| s.set_threads(api, &hint.next));
            if !moved {
                hint.session = None;
                hint.session = Session::new(api, &hint.next, target);
            }
            std::mem::swap(&mut hint.tids, &mut hint.next);
        }
    }
    if let Some(session) = &mut hint.session {
        session.report(api, work, target, hot());
    }
}

fn render_start(world: &mut World) {
    let mut hint = world.resource_mut::<RenderHint>();
    hint.start = Some(Instant::now());
    hint.waited = Duration::ZERO;
    if hint.session.is_none()
        && let Some(api) = api()
    {
        hint.session = Session::new(api, &[tid()], TARGET.load(Ordering::Relaxed));
    }
}

fn wait_start(mut hint: ResMut<RenderHint>) {
    hint.waiting = Some(Instant::now());
}

fn wait_end(mut hint: ResMut<RenderHint>) {
    if let Some(at) = hint.waiting.take() {
        hint.waited += at.elapsed();
    }
}

fn render_report(mut hint: ResMut<RenderHint>) {
    let Some(api) = api() else { return };
    let Some(start) = hint.start.take() else { return };
    let work = start.elapsed().saturating_sub(hint.waited).as_nanos() as i64;
    if let Some(session) = &mut hint.session {
        session.report(api, work, TARGET.load(Ordering::Relaxed), hot());
    }
}
