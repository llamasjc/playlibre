//! Steps the game on a thread of its own while the main thread draws.
//!
//! The whole [`EngineState`] moves to that thread and comes back when the
//! step is done, so only one thread ever has it.

#![allow(unsafe_code)]

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::{Receiver, RecvError, RecvTimeoutError, Sender, TryRecvError, channel};

use web_time::{Duration, Instant};

use bevy::platform::cell::SyncCell;
use playlibre_script::threads;

use crate::CharacterInput;
use crate::character::Newest;
use crate::view::EngineState;

/// The deepest a script's native calls can go, as on a main thread.
const STACK: usize = 32 << 20;

struct Moved<T>(T);

// SAFETY: an `EngineState` owns everything it points at: the tree, the
// session, its script VMs and the handles between them. `start` takes it by
// value from the world, where nothing keeps a handle past the end of a
// system, and it is seen again only once the thread has sent it back.
unsafe impl<T> Send for Moved<T> {}

struct Job {
    engine: Moved<EngineState>,
    winches: crate::movers::Winches,
    dt: f32,
    input: CharacterInput,
    setup: Option<Setup>,
    back: Sender<Done>,
}

struct Done {
    engine: Moved<EngineState>,
    winches: crate::movers::Winches,
    took: f32,
}

pub type Setup = Box<dyn FnOnce() + Send>;

static SETUP: OnceLock<fn() -> Setup> = OnceLock::new();

/// Sets what the app readies on the thread before a step there: `make` runs
/// on the main thread, and what it returns on the other.
pub fn set_setup(make: fn() -> Setup) {
    let _ = SETUP.set(make);
}

/// How long a thread stays awake for what it waits for.
const AWAKE: Duration = Duration::from_millis(1);

static STAY_AWAKE: AtomicBool = AtomicBool::new(true);

/// Whether steps follow each other so quickly that falling asleep between
/// them takes too long.
pub(crate) fn stay_awake(yes: bool) {
    STAY_AWAKE.store(yes, Relaxed);
}

/// Waits for the next message. Falling asleep and being woken again takes a
/// good part of a millisecond on some computers, longer than most waits here,
/// so at first this only lets other threads go ahead.
fn receive<T>(from: &Receiver<T>) -> Result<T, RecvError> {
    let began = Instant::now();
    loop {
        match from.try_recv() {
            Ok(it) => return Ok(it),
            Err(TryRecvError::Disconnected) => return Err(RecvError),
            Err(TryRecvError::Empty) if !STAY_AWAKE.load(Relaxed) || began.elapsed() > AWAKE => {
                return from.recv();
            }
            Err(TryRecvError::Empty) => std::thread::yield_now(),
        }
    }
}

fn thread() -> Option<&'static Sender<Job>> {
    static THREAD: OnceLock<Option<Sender<Job>>> = OnceLock::new();
    THREAD
        .get_or_init(|| {
            let (tx, rx) = channel::<Job>();
            let work = move || {
                playlibre_script::cores::busy();
                while let Ok(job) = receive(&rx) {
                    run(job);
                }
            };
            threads::spawn("game step", Some(STACK), Box::new(work)).then_some(tx)
        })
        .as_ref()
}

fn run(job: Job) {
    let Job { engine, winches, dt, input, setup, back } = job;
    let mut engine = engine;
    if let Some(setup) = setup {
        setup();
    }
    crate::movers::put_winches(winches);
    let took = crate::view::step_engine(&mut engine.0, dt, input);
    let _ = back.send(Done { engine, winches: crate::movers::take_winches(), took });
}

/// A step being run.
pub(crate) struct Away {
    done: SyncCell<Option<Receiver<Done>>>,
    newest: Newest,
}

fn cores() -> usize {
    static CORES: OnceLock<usize> = OnceLock::new();
    *CORES.get_or_init(|| {
        if cfg!(target_os = "android") { playlibre_script::cores::fast_count() } else { threads::cores() }
    })
}

/// Whether this is a computer with a core to spare for another busy thread.
pub(crate) fn spare_core() -> bool {
    !cfg!(any(target_arch = "wasm32", target_os = "android", target_os = "ios")) && cores() >= 4
}

/// Whether drawing takes time from a step on the other thread.
pub(crate) fn crowded() -> bool {
    cores() < 4
}

pub(crate) fn possible() -> bool {
    !cfg!(target_os = "ios") && cores() >= 2 && thread().is_some()
}

pub(crate) fn start(mut engine: EngineState, dt: f32, input: CharacterInput) -> Away {
    let (back, done) = channel();
    let newest = Newest::default();
    newest.set(input);
    if let Some(session) = engine.session.as_mut() {
        session.newest = Some(newest.clone());
    }
    let winches = crate::movers::take_winches();
    let setup = SETUP.get().map(|make| make());
    let job = Job { engine: Moved(engine), winches, dt, input, setup, back };
    if let Some(thread) = thread()
        && let Err(unsent) = thread.send(job)
    {
        run(unsent.0);
    }
    Away { done: SyncCell::new(Some(done)), newest }
}

impl Away {
    /// Tells the running step what the player does now.
    pub fn hear(&self, input: CharacterInput) {
        self.newest.set(input);
    }

    /// The game back again and how long its step took, waiting at most `wait`.
    pub fn take(&mut self, wait: Option<Duration>) -> Option<(EngineState, f32)> {
        let done = self.done.get().as_ref()?;
        let done = match wait {
            None if cfg!(target_arch = "wasm32") => threads::wait(|| done.try_recv().ok()),
            None => receive(done).expect("the game step thread"),
            Some(wait) => match done.recv_timeout(wait) {
                Ok(done) => done,
                Err(RecvTimeoutError::Timeout) => return None,
                Err(RecvTimeoutError::Disconnected) => panic!("the game step thread stopped"),
            },
        };
        *self.done.get() = None;
        crate::movers::put_winches(done.winches);
        Some((done.engine.0, done.took))
    }
}

impl Drop for Away {
    fn drop(&mut self) {
        if let Some(done) = self.done.get().take() {
            if cfg!(target_arch = "wasm32") {
                threads::wait(|| done.try_recv().ok());
            } else {
                let _ = done.recv();
            }
        }
    }
}
