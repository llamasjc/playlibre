//! Threads for a page: workers that share its memory. The page starts them
//! before the game, as it can't while the game runs.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex, PoisonError};

use playlibre_engine::offload;
use playlibre_script::threads::{self, Work};
use wasm_bindgen::prelude::*;

use crate::worker::{Slot, Wait};

static READY: AtomicUsize = AtomicUsize::new(0);
/// Those kept busy for good.
static TAKEN: AtomicUsize = AtomicUsize::new(0);
static WORK: Mutex<VecDeque<Work>> = Mutex::new(VecDeque::new());
static MORE: Condvar = Condvar::new();
static STOPPED: Mutex<Option<String>> = Mutex::new(None);

fn lock<T>(it: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    it.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What a worker does for as long as the page is open.
#[wasm_bindgen]
pub fn thread() {
    READY.fetch_add(1, Ordering::Relaxed);
    loop {
        let mut waiting = lock(&WORK);
        let work = loop {
            match waiting.pop_front() {
                Some(work) => break work,
                None => waiting = MORE.wait(waiting).unwrap_or_else(PoisonError::into_inner),
            }
        };
        drop(waiting);
        work();
    }
}

/// How many workers are in [`thread`].
#[wasm_bindgen]
pub fn threads_ready() -> usize {
    READY.load(Ordering::Relaxed)
}

/// A worker stopped, for this reason.
#[wasm_bindgen]
pub fn thread_stopped(why: String) {
    lock(&STOPPED).get_or_insert(why);
    threads::lose();
}

/// Why a worker stopped, if one did.
pub fn stopped() -> Option<String> {
    lock(&STOPPED).take()
}

fn give(work: Work) {
    lock(&WORK).push_back(work);
    MORE.notify_one();
}

/// One stays free for short work.
fn spawn(work: Work) -> bool {
    let most = threads_ready().saturating_sub(1);
    let taken = TAKEN.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| (n < most).then_some(n + 1));
    if taken.is_err() {
        return false;
    }
    give(Box::new(move || {
        work();
        TAKEN.fetch_sub(1, Ordering::Relaxed);
    }));
    true
}

static DONE: Mutex<Vec<(u32, Vec<u8>)>> = Mutex::new(Vec::new());
static BUILT: Mutex<VecDeque<Vec<u8>>> = Mutex::new(VecDeque::new());
static NEXT: AtomicU32 = AtomicU32::new(0);

thread_local! {
    static CALLS: RefCell<HashMap<u32, Rc<Slot>>> = RefCell::default();
}

struct Shared;

impl offload::Worker for Shared {
    fn send(&self, kind: u8, job: Vec<u8>) -> bool {
        give(Box::new(move || {
            let out = offload::work(kind, &job);
            lock(&BUILT).push_back(out);
        }));
        true
    }

    fn take(&self, _: u8) -> Option<Vec<u8>> {
        lock(&BUILT).pop_front()
    }

    fn alive(&self) -> bool {
        true
    }

    fn call(&self, kind: u8, job: Vec<u8>) -> Option<offload::Reply> {
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let slot = Rc::new(Slot::default());
        CALLS.with_borrow_mut(|calls| calls.insert(id, slot.clone()));
        give(Box::new(move || {
            let out = offload::work(kind, &job);
            lock(&DONE).push((id, out));
        }));
        Some(Box::pin(Wait(slot)))
    }
}

/// Hands out what the workers finished.
pub fn pump() {
    for (id, out) in std::mem::take(&mut *lock(&DONE)) {
        if let Some(slot) = CALLS.with_borrow_mut(|calls| calls.remove(&id)) {
            slot.fill(Some(out));
        }
    }
}

/// False if the page has no threads.
pub fn setup() -> bool {
    if threads_ready() == 0 {
        return false;
    }
    let cores = web_sys::window().map_or(1.0, |w| w.navigator().hardware_concurrency());
    threads::set_spawner(cores as usize, spawn);
    offload::set_worker(Rc::new(Shared));
    true
}
