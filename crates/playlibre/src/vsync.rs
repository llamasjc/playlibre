#![allow(unsafe_code)]

use std::ffi::c_void;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::time::{Duration, Instant};

static BEAT: AtomicI64 = AtomicI64::new(0);
static ASKED: AtomicI64 = AtomicI64::new(0);
static POSTED: AtomicBool = AtomicBool::new(false);
static POST: OnceLock<Post> = OnceLock::new();

type Callback64 = unsafe extern "C" fn(i64, *mut c_void);
type Callback = unsafe extern "C" fn(std::ffi::c_long, *mut c_void);
type Post64 = unsafe extern "C" fn(*mut c_void, Callback64, *mut c_void);
type PostOld = unsafe extern "C" fn(*mut c_void, Callback, *mut c_void);

#[derive(Clone, Copy)]
enum Post {
    Wide(usize, Post64),
    Old(usize, PostOld),
}

unsafe extern "C" fn tick64(nanos: i64, _: *mut c_void) {
    BEAT.store(nanos, Ordering::Relaxed);
    again();
}

#[allow(clippy::unnecessary_cast)]
unsafe extern "C" fn tick(nanos: std::ffi::c_long, _: *mut c_void) {
    BEAT.store(nanos as i64, Ordering::Relaxed);
    again();
}

fn again() {
    if monotonic() - ASKED.load(Ordering::Relaxed) > 1_000_000_000 {
        POSTED.store(false, Ordering::Relaxed);
        return;
    }
    POSTED.store(true, Ordering::Relaxed);
    // SAFETY: the choreographer of this looper thread, posted from it.
    unsafe {
        match POST.get() {
            Some(Post::Wide(c, post)) => post(*c as *mut c_void, tick64, std::ptr::null_mut()),
            Some(Post::Old(c, post)) => post(*c as *mut c_void, tick, std::ptr::null_mut()),
            None => {}
        }
    }
}

pub fn start() {
    let _ = std::thread::Builder::new().name("vsync".into()).spawn(run);
}

fn run() {
    // SAFETY: the NDK's signatures for these symbols (API 24 and 29).
    unsafe {
        let lib = libc::dlopen(c"libandroid.so".as_ptr(), libc::RTLD_NOW);
        if lib.is_null() {
            return;
        }
        let sym = |name: &std::ffi::CStr| {
            let p = libc::dlsym(lib, name.as_ptr());
            (!p.is_null()).then_some(p)
        };
        type Prepare = unsafe extern "C" fn(i32) -> *mut c_void;
        type Instance = unsafe extern "C" fn() -> *mut c_void;
        type Poll = unsafe extern "C" fn(i32, *mut i32, *mut i32, *mut *mut c_void) -> i32;
        let (Some(prepare), Some(instance), Some(poll)) =
            (sym(c"ALooper_prepare"), sym(c"AChoreographer_getInstance"), sym(c"ALooper_pollOnce"))
        else {
            return;
        };
        let prepare: Prepare = std::mem::transmute(prepare);
        let instance: Instance = std::mem::transmute(instance);
        let poll: Poll = std::mem::transmute(poll);
        if prepare(0).is_null() {
            return;
        }
        let choreographer = instance();
        if choreographer.is_null() {
            return;
        }
        let post = if let Some(p) = sym(c"AChoreographer_postFrameCallback64") {
            Post::Wide(choreographer as usize, std::mem::transmute::<*mut c_void, Post64>(p))
        } else if let Some(p) = sym(c"AChoreographer_postFrameCallback")
            && size_of::<std::ffi::c_long>() == 8
        {
            Post::Old(choreographer as usize, std::mem::transmute::<*mut c_void, PostOld>(p))
        } else {
            return;
        };
        if POST.set(post).is_err() {
            return;
        }
        loop {
            poll(250, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
            if !POSTED.load(Ordering::Relaxed) {
                again();
            }
        }
    }
}

#[allow(clippy::unnecessary_cast)]
fn monotonic() -> i64 {
    let mut now = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: a valid timespec to fill.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut now) };
    now.tv_sec as i64 * 1_000_000_000 + now.tv_nsec as i64
}

pub fn beat() -> Option<Instant> {
    let now = monotonic();
    ASKED.store(now, Ordering::Relaxed);
    let beat = BEAT.load(Ordering::Relaxed);
    if beat == 0 {
        return None;
    }
    let ago = now - beat;
    (0..1_000_000_000).contains(&ago).then(|| Instant::now() - Duration::from_nanos(ago as u64))
}
