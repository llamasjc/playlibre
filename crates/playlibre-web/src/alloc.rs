#![allow(unsafe_code)]

use std::alloc::{GlobalAlloc, Layout};
use std::sync::atomic::{AtomicBool, Ordering};

use lock_api::{GuardSend, RawMutex};
use talc::sync::TalcLock;
use talc::wasm::{WasmBinning, WasmGrowAndExtend};

/// A lock that never sleeps, as a page's main thread mustn't.
pub struct Spin(AtomicBool);

// SAFETY: only one `swap` gets false until `unlock`.
unsafe impl RawMutex for Spin {
    #[allow(clippy::declare_interior_mutable_const)]
    const INIT: Self = Self(AtomicBool::new(false));
    type GuardMarker = GuardSend;

    fn lock(&self) {
        while self.0.swap(true, Ordering::Acquire) {
            while self.0.load(Ordering::Relaxed) {
                std::hint::spin_loop();
            }
        }
    }

    fn try_lock(&self) -> bool {
        !self.0.swap(true, Ordering::Acquire)
    }

    unsafe fn unlock(&self) {
        self.0.store(false, Ordering::Release);
    }
}

struct Shared(TalcLock<Spin, WasmGrowAndExtend, WasmBinning>);

// SAFETY: the pointer in `WasmGrowAndExtend` is into memory every thread has.
unsafe impl Sync for Shared {}

// SAFETY: passes everything on.
unsafe impl GlobalAlloc for Shared {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        unsafe { self.0.alloc(layout) }
    }

    unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
        unsafe { self.0.dealloc(at, layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        unsafe { self.0.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, at: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        unsafe { self.0.realloc(at, layout, size) }
    }
}

#[global_allocator]
static ALLOC: Shared = Shared(TalcLock::new(WasmGrowAndExtend::new()));
