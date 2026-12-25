#![allow(unsafe_code)]

use std::alloc::{GlobalAlloc, Layout};
use std::cell::UnsafeCell;
use std::ptr::null_mut;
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

const STEP: usize = 16;
const LARGEST: usize = 512;
const LISTS: usize = LARGEST / STEP + 1;
const BATCH: usize = 64;
const THREADS: bool = cfg!(target_feature = "atomics");

struct Free {
    next: *mut Free,
    /// The next batch, in the first block of one put by for any thread.
    batch: *mut Free,
}

#[derive(Clone, Copy)]
struct List {
    first: *mut Free,
    len: usize,
}

thread_local! {
    static OWN: UnsafeCell<[List; LISTS]> =
        const { UnsafeCell::new([List { first: null_mut(), len: 0 }; LISTS]) };
}

/// Batches of blocks freed by a thread that had plenty.
struct Spare {
    lock: Spin,
    lists: UnsafeCell<[*mut Free; LISTS]>,
}

// SAFETY: `lists` is only used with `lock` held.
unsafe impl Sync for Spare {}

impl Spare {
    fn with<R>(&self, list: usize, f: impl FnOnce(&mut *mut Free) -> R) -> R {
        self.lock.lock();
        // SAFETY: the lock is held, and `f` doesn't come back here.
        unsafe {
            let out = f(&mut (*self.lists.get())[list]);
            self.lock.unlock();
            out
        }
    }

    fn put(&self, list: usize, batch: *mut Free) {
        // SAFETY: the batch is free blocks no one else has.
        self.with(list, |first| unsafe {
            (*batch).batch = *first;
            *first = batch;
        });
    }

    fn take(&self, list: usize) -> *mut Free {
        self.with(list, |first| {
            let batch = *first;
            if !batch.is_null() {
                // SAFETY: a batch on the list is free blocks.
                *first = unsafe { (*batch).batch };
            }
            batch
        })
    }
}

static SPARE: Spare = Spare { lock: Spin::INIT, lists: UnsafeCell::new([null_mut(); LISTS]) };

fn small(layout: Layout) -> bool {
    layout.size() <= LARGEST && layout.align() <= STEP
}

fn list_of(size: usize) -> usize {
    size.div_ceil(STEP)
}

/// This thread's list of free blocks.
fn own(list: usize) -> *mut List {
    // SAFETY: `list_of` a small size is always in range.
    OWN.with(|own| unsafe { own.get().cast::<List>().add(list) })
}

#[cold]
#[inline(never)]
fn refill(list: usize) -> *mut u8 {
    let mut batch = if THREADS { SPARE.take(list) } else { null_mut() };
    // SAFETY: the size isn't zero, and each block stays inside the piece.
    unsafe {
        if batch.is_null() {
            let size = list.max(1) * STEP;
            let piece = ALLOC.0.alloc(Layout::from_size_align_unchecked(size * BATCH, STEP));
            if piece.is_null() {
                return piece;
            }
            for i in (0..BATCH).rev() {
                let block = piece.add(i * size).cast::<Free>();
                block.write(Free { next: batch, batch: null_mut() });
                batch = block;
            }
        }
        own(list).write(List { first: (*batch).next, len: BATCH - 1 });
    }
    batch.cast()
}

#[cold]
#[inline(never)]
fn spill(list: usize) {
    // SAFETY: called with two batches on the list.
    unsafe {
        let own = &mut *own(list);
        let batch = own.first;
        let mut last = batch;
        for _ in 1..BATCH {
            last = (*last).next;
        }
        own.first = (*last).next;
        own.len -= BATCH;
        (*last).next = null_mut();
        SPARE.put(list, batch);
    }
}

// SAFETY: small blocks are their size rounded up to STEP, aligned to STEP,
// and on one list while free; talc answers for the rest.
unsafe impl GlobalAlloc for Shared {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if !small(layout) {
            return unsafe { self.0.alloc(layout) };
        }
        let list = list_of(layout.size());
        unsafe {
            let own = &mut *own(list);
            let block = own.first;
            if block.is_null() {
                return refill(list);
            }
            own.first = (*block).next;
            if THREADS {
                own.len -= 1;
            }
            block.cast()
        }
    }

    unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
        if !small(layout) {
            return unsafe { self.0.dealloc(at, layout) };
        }
        let list = list_of(layout.size());
        unsafe {
            let own = &mut *own(list);
            let block = at.cast::<Free>();
            (*block).next = own.first;
            own.first = block;
            if THREADS {
                own.len += 1;
                if own.len == 2 * BATCH {
                    spill(list);
                }
            }
        }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        unsafe {
            if !small(layout) {
                return self.0.alloc_zeroed(layout);
            }
            let at = self.alloc(layout);
            if !at.is_null() {
                at.write_bytes(0, layout.size());
            }
            at
        }
    }

    unsafe fn realloc(&self, at: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        unsafe {
            let wanted = Layout::from_size_align_unchecked(size, layout.align());
            match (small(layout), small(wanted)) {
                (false, false) => self.0.realloc(at, layout, size),
                (true, true) if list_of(layout.size()) == list_of(size) => at,
                _ => {
                    let new = self.alloc(wanted);
                    if !new.is_null() {
                        at.copy_to_nonoverlapping(new, size.min(layout.size()));
                        self.dealloc(at, layout);
                    }
                    new
                }
            }
        }
    }
}

struct Watched(Shared);

fn watched(at: *mut u8, size: usize) -> *mut u8 {
    if at.is_null() {
        crate::out_of_memory(size);
    }
    at
}

// SAFETY: every call goes straight to `Shared`.
unsafe impl GlobalAlloc for Watched {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        watched(unsafe { self.0.alloc(layout) }, layout.size())
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        watched(unsafe { self.0.alloc_zeroed(layout) }, layout.size())
    }

    unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
        unsafe { self.0.dealloc(at, layout) }
    }

    unsafe fn realloc(&self, at: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        watched(unsafe { self.0.realloc(at, layout, size) }, size)
    }
}

#[global_allocator]
static ALLOC: Watched = Watched(Shared(TalcLock::new(WasmGrowAndExtend::new())));
