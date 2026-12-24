//! Asking the Hub from a thread of its own: the answer is left in a [`Slot`]
//! for the screen (or the server) that wants it to pick up.

use std::sync::{Arc, Mutex};

pub type Slot<T> = Arc<Mutex<Option<Result<T, String>>>>;

/// Does `work` on another thread and leaves what comes of it in `slot`.
pub fn fill<T: Send + 'static>(slot: &Slot<T>, work: impl FnOnce() -> Result<T, String> + Send + 'static) {
    let slot = slot.clone();
    std::thread::spawn(move || *slot.lock().unwrap() = Some(work()));
}

/// [`fill`] with a new slot.
pub fn ask<T: Send + 'static>(work: impl FnOnce() -> Result<T, String> + Send + 'static) -> Slot<T> {
    let slot = Slot::default();
    fill(&slot, work);
    slot
}

/// The answer, if it is there; the slot is empty after.
pub fn take<T>(slot: &Slot<T>) -> Option<Result<T, String>> {
    slot.lock().unwrap().take()
}

/// Times to sign, in milliseconds by the Hub's clock, each newer than the last.
#[derive(Clone, Copy, Debug, Default)]
pub struct SignClock(i64);

impl SignClock {
    pub fn stamp(&mut self) -> i64 {
        self.0 = playlibre_hub::hub_now_ms().max(self.0 + 1);
        self.0
    }
}
