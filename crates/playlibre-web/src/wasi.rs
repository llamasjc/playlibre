//! The handful of system calls the C and C++ parts (Luau and its C
//! library) make, answered here so the page needs nothing extra.
//!
//! The C library is the WASI one, built to ask its host for these. Defining
//! them in the module itself means the linker uses these instead of leaving
//! them for the page to supply.
#![allow(unsafe_code)]

use std::cell::RefCell;

const SUCCESS: u16 = 0;
const BADF: u16 = 8;
const INVAL: u16 = 28;

/// The time in nanoseconds: since 1970 for the wall clock (id 0), since
/// the page opened for the others.
#[unsafe(no_mangle)]
extern "C" fn __imported_wasi_snapshot_preview1_clock_time_get(
    id: u32,
    _precision: u64,
    out: *mut u64,
) -> u16 {
    let nanos = if id == 0 { js_sys::Date::now() * 1e6 } else { playlibre_script::page_time() * 1e6 };
    // SAFETY: the C library passes a pointer to a u64 of its own.
    unsafe { out.write_unaligned(nanos as u64) };
    SUCCESS
}

#[repr(C)]
struct Ciovec {
    buf: *const u8,
    len: usize,
}

thread_local! {
    static LINES: RefCell<[Vec<u8>; 2]> = const { RefCell::new([Vec::new(), Vec::new()]) };
}

/// Writes to standard output and error go to the browser's console, a line
/// at a time.
#[unsafe(no_mangle)]
extern "C" fn __imported_wasi_snapshot_preview1_fd_write(
    fd: u32,
    iovs: *const Ciovec,
    count: usize,
    written: *mut usize,
) -> u16 {
    if !(1..=2).contains(&fd) {
        return BADF;
    }
    let mut total = 0;
    LINES.with_borrow_mut(|lines| {
        let line = &mut lines[fd as usize - 1];
        for i in 0..count {
            // SAFETY: the C library passes `count` buffers it owns.
            let iov = unsafe { &*iovs.add(i) };
            let bytes = unsafe { std::slice::from_raw_parts(iov.buf, iov.len) };
            total += bytes.len();
            for &b in bytes {
                if b == b'\n' {
                    let text = String::from_utf8_lossy(line).into_owned();
                    if fd == 2 {
                        web_sys::console::warn_1(&text.into());
                    } else {
                        web_sys::console::log_1(&text.into());
                    }
                    line.clear();
                } else {
                    line.push(b);
                }
            }
        }
    });
    // SAFETY: as above.
    unsafe { written.write_unaligned(total) };
    SUCCESS
}

#[unsafe(no_mangle)]
extern "C" fn __imported_wasi_snapshot_preview1_fd_close(_fd: u32) -> u16 {
    BADF
}

/// Standard output and error are character devices; nothing else is open.
#[unsafe(no_mangle)]
extern "C" fn __imported_wasi_snapshot_preview1_fd_fdstat_get(fd: u32, out: *mut u8) -> u16 {
    if fd > 2 {
        return BADF;
    }
    // SAFETY: the C library passes a 24-byte fdstat of its own.
    unsafe {
        std::ptr::write_bytes(out, 0, 24);
        // Filetype 2: a character device.
        *out = 2;
    }
    SUCCESS
}

#[unsafe(no_mangle)]
extern "C" fn __imported_wasi_snapshot_preview1_fd_seek(
    _fd: u32,
    _offset: i64,
    _whence: u8,
    _out: *mut u64,
) -> u16 {
    INVAL
}

#[cfg(target_feature = "atomics")]
#[unsafe(no_mangle)]
extern "C" fn __imported_wasi_snapshot_preview1_sched_yield() -> u16 {
    0
}

unsafe extern "C" {
    fn __wasm_call_ctors();
    #[cfg(target_feature = "atomics")]
    fn playlibre_never_sleep();
    #[cfg(target_feature = "atomics")]
    fn __wasilibc_enable_futex_busywait_on_current_thread();
}

/// A page's main thread isn't allowed to sleep: it goes round in circles
/// instead where another thread holds a lock.
#[cfg(target_feature = "atomics")]
fn stay_awake() {
    // SAFETY: both only set a flag of this thread's.
    unsafe {
        playlibre_never_sleep();
        __wasilibc_enable_futex_busywait_on_current_thread();
    }
}

/// Runs the C++ parts' static constructors (Luau fills tables in them).
/// Once only: running Luau's twice hangs.
pub fn setup() {
    static DONE: std::sync::Once = std::sync::Once::new();
    #[cfg(target_feature = "atomics")]
    stay_awake();
    // SAFETY: the linker makes this function, and `DONE` runs it once.
    DONE.call_once(|| unsafe { __wasm_call_ctors() });
}
