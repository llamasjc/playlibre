#![allow(unsafe_code)]

use std::ffi::c_void;
use std::sync::atomic::{AtomicI32, Ordering};
use std::time::Instant;

use bevy::prelude::*;
use bevy::render::{Render, RenderApp};

static RENDER_TID: AtomicI32 = AtomicI32::new(0);

type GetManager = unsafe extern "C" fn() -> *mut c_void;
type Create = unsafe extern "C" fn(*mut c_void, *const i32, usize, i64) -> *mut c_void;
type Report = unsafe extern "C" fn(*mut c_void, i64) -> i32;
type Close = unsafe extern "C" fn(*mut c_void);

struct Api {
    manager: *mut c_void,
    create: Create,
    report: Report,
    target: Report,
    close: Close,
}

impl Api {
    fn load() -> Option<Api> {
        // SAFETY: the NDK's signatures for these symbols (API 33).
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
            };
            let manager = get();
            (!manager.is_null()).then_some(Api { manager, ..api })
        }
    }
}

#[derive(Default)]
struct Hint {
    api: Option<Api>,
    session: Option<*mut c_void>,
    tids: Vec<i32>,
    target: i64,
    start: Option<Instant>,
    frames: u32,
}

pub(crate) fn add(app: &mut App) {
    let Some(api) = Api::load() else { return };
    app.insert_non_send(Hint { api: Some(api), ..default() })
        .add_systems(First, start)
        .add_systems(Last, report.before(crate::cap_frame_rate));
    if let Some(render) = app.get_sub_app_mut(RenderApp) {
        render.add_systems(Render, note_render_thread);
    }
}

fn note_render_thread() {
    if RENDER_TID.load(Ordering::Relaxed) == 0 {
        // SAFETY: no arguments.
        RENDER_TID.store(unsafe { libc::gettid() }, Ordering::Relaxed);
    }
}

fn start(mut hint: NonSendMut<Hint>) {
    hint.start = Some(Instant::now());
}

fn report(mut hint: NonSendMut<Hint>, monitors: Query<&bevy::window::Monitor>) {
    let hint = &mut *hint;
    let Some(api) = &hint.api else { return };
    let Some(start) = hint.start.take() else { return };
    let work = start.elapsed().as_nanos() as i64;
    let target = monitors
        .iter()
        .next()
        .and_then(|m| m.refresh_rate_millihertz)
        .filter(|&mhz| mhz > 0)
        .map_or(16_666_667, |mhz| crate::power::frame_nanos(crate::power::saving(), mhz));
    hint.frames = hint.frames.wrapping_add(1);
    if (hint.session.is_none() && hint.tids.is_empty()) || hint.frames.is_multiple_of(120) {
        // SAFETY: no arguments.
        let mut tids = vec![unsafe { libc::gettid() }];
        let render = RENDER_TID.load(Ordering::Relaxed);
        if render != 0 && render != tids[0] {
            tids.push(render);
        }
        tids.extend(playlibre_script::cores::busy_tids());
        if hint.session.is_none() || tids != hint.tids {
            // SAFETY: the session was made by this api and is closed once.
            unsafe {
                if let Some(old) = hint.session.take() {
                    (api.close)(old);
                }
                let session = (api.create)(api.manager, tids.as_ptr(), tids.len(), target);
                if !session.is_null() {
                    hint.session = Some(session);
                    hint.target = target;
                }
            }
            hint.tids = tids;
        }
    }
    let Some(session) = hint.session else { return };
    // SAFETY: a live session from this api.
    unsafe {
        if target != hint.target {
            (api.target)(session, target);
            hint.target = target;
        }
        if work > 0 {
            (api.report)(session, work);
        }
    }
}
