//! Parallel Luau: the guards that keep scripts running on worker threads
//! away from what only the main thread may touch.
//!
//! Scripts under an Actor run in a VM of their own (a lane, see
//! [`crate::lanes`]). Each frame, after the serial step, the code those
//! scripts desynchronized runs on worker threads, one lane per thread,
//! while the main thread waits. During that phase a worker may read the
//! game (the tree is frozen: nothing changes it) and use what belongs to
//! its own VM, and nothing else. Everything a lane shares with the other
//! VMs goes through [`Shared`], [`SharedCell`] or [`TreeHandle`], which
//! refuse a worker: the script gets the reference platform's error
//! ("not safe to call in parallel") instead of a data race.
//!
//! The unsafe code here is the frozen view (a pointer to the tree the main
//! thread holds borrowed for the phase) and moving a lane's VM to a worker.

#![allow(unsafe_code)]

use std::cell::{Cell, Ref, RefCell, RefMut};
use std::rc::Rc;

use playlibre_instance::geometry::PartIndex;
use playlibre_instance::{InstanceTree, Vec2};

/// What a worker thread reads while its lane runs in parallel.
#[derive(Clone, Copy)]
struct Frozen {
    tree: *const InstanceTree,
    index: *const PartIndex,
    readings: Readings,
}

/// Engine state parallel code may read, taken as the phase starts.
#[derive(Clone, Copy, Default)]
pub(crate) struct Readings {
    /// The 3D view's size in pixels.
    pub(crate) viewport: Vec2,
    /// What `workspace:GetServerTimeNow()` adds to this computer's clock.
    pub(crate) server_ahead: f64,
    pub(crate) local_player: Option<playlibre_instance::InstanceId>,
}

/// What this thread is running.
#[derive(Clone, Copy)]
enum Phase {
    Serial,
    Parallel(Frozen),
    /// Parallel code the main thread doesn't wait for. The game may be
    /// changing: it has to be asked for before it is read.
    Loose(*const Ask),
}

/// How a loose job gets to read the game: it says so, then waits.
struct Ask {
    want: Box<dyn Fn()>,
    answer: std::sync::mpsc::Receiver<Look>,
}

/// The game, held still for a loose job until it is done.
pub(crate) struct Look(Frozen);

// SAFETY: whoever gives a job a `Look` keeps the tree and index borrowed,
// unchanged, until that job is done (see `look`).
unsafe impl Send for Look {}

/// What a loose job is given to read.
///
/// # Safety
///
/// As for [`enter`], until the job it is sent to is done.
pub(crate) unsafe fn look(tree: &InstanceTree, index: &PartIndex, readings: Readings) -> Look {
    Look(Frozen { tree, index, readings })
}

thread_local! {
    static PHASE: Cell<Phase> = const { Cell::new(Phase::Serial) };
    /// Whether parallel code on this thread read the game.
    static READ: Cell<bool> = const { Cell::new(false) };
}

/// Whether this thread is running a lane's parallel code right now.
pub(crate) fn active() -> bool {
    PHASE.with(|p| !matches!(p.get(), Phase::Serial))
}

/// Whether parallel code on this thread read the game since this was last asked.
pub(crate) fn take_read() -> bool {
    READ.replace(false)
}

/// The error a script gets for touching, in parallel, what only serial code may.
#[derive(Debug, Clone)]
pub(crate) struct NotParallelSafe(pub(crate) String);

/// Stops the running parallel code: `what` isn't safe to use in parallel.
///
/// Raised as an unwind without the panic hook (it is no crash), before
/// anything shared was touched; [`catch`] turns it back into a script
/// error where the worker resumed the thread.
pub(crate) fn forbid(what: &str) -> ! {
    std::panic::resume_unwind(Box::new(NotParallelSafe(format!(
        "{what} is not safe to call in parallel; call task.synchronize() first"
    ))))
}

#[inline]
fn check(what: &str) {
    if active() {
        forbid(what);
    }
}

/// Runs `f`, turning a [`forbid`] inside it into its message. Any other
/// panic carries on.
pub(crate) fn catch<R>(f: impl FnOnce() -> R) -> Result<R, String> {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
        Ok(r) => Ok(r),
        Err(payload) => match payload.downcast::<NotParallelSafe>() {
            Ok(e) => Err(e.0),
            Err(other) => std::panic::resume_unwind(other),
        },
    }
}

/// Marks this thread as running parallel code that reads `tree`, `index`
/// and `readings`, for as long as `f` runs.
///
/// # Safety
///
/// Nothing may change `tree` or `index` until this returns, and both must
/// outlive it. The caller holds them borrowed (shared) on the main thread
/// for the whole phase.
pub(crate) unsafe fn enter<R>(
    tree: &InstanceTree,
    index: &PartIndex,
    readings: Readings,
    f: impl FnOnce() -> R,
) -> R {
    PHASE.set(Phase::Parallel(Frozen { tree, index, readings }));
    let _leave = Leave;
    f()
}

struct Leave;

impl Drop for Leave {
    fn drop(&mut self) {
        PHASE.set(Phase::Serial);
    }
}

/// Runs `f` as parallel code the main thread doesn't wait for. The first
/// time it reads the game it calls `want` and waits for the `answer`.
pub(crate) fn enter_loose<R>(
    want: Box<dyn Fn()>,
    answer: std::sync::mpsc::Receiver<Look>,
    f: impl FnOnce() -> R,
) -> R {
    let ask = Ask { want, answer };
    PHASE.set(Phase::Loose(&ask));
    let _leave = Leave;
    f()
}

#[inline]
fn frozen() -> Option<Frozen> {
    match PHASE.get() {
        Phase::Serial => None,
        Phase::Parallel(f) => {
            READ.set(true);
            Some(f)
        }
        Phase::Loose(ask) => {
            READ.set(true);
            // SAFETY: `enter_loose` keeps it until the job is done.
            let ask = unsafe { &*ask };
            (ask.want)();
            match ask.answer.recv() {
                Ok(Look(f)) => {
                    PHASE.set(Phase::Parallel(f));
                    Some(f)
                }
                Err(_) => forbid("reading a game that has ended"),
            }
        }
    }
}

/// What parallel code reads instead of the shared state, in a phase.
pub(crate) fn readings() -> Option<Readings> {
    frozen().map(|f| f.readings)
}

/// State the main VM shares with its lanes. Only the main thread may
/// touch it (in parallel code, any use is refused).
pub(crate) struct Shared<T> {
    inner: Rc<RefCell<T>>,
    what: &'static str,
}

impl<T> Shared<T> {
    pub(crate) fn new(value: T, what: &'static str) -> Self {
        Self { inner: Rc::new(RefCell::new(value)), what }
    }

    /// Another handle on the same state, for a lane.
    pub(crate) fn share(&self) -> Self {
        check(self.what);
        Self { inner: self.inner.clone(), what: self.what }
    }

    #[inline]
    #[track_caller]
    pub(crate) fn borrow(&self) -> Ref<'_, T> {
        check(self.what);
        self.inner.borrow()
    }

    #[inline]
    #[track_caller]
    pub(crate) fn borrow_mut(&self) -> RefMut<'_, T> {
        check(self.what);
        self.inner.borrow_mut()
    }
}

/// [`Shared`] for a small `Copy` value.
pub(crate) struct SharedCell<T: Copy> {
    inner: Rc<Cell<T>>,
    what: &'static str,
}

impl<T: Copy> SharedCell<T> {
    pub(crate) fn new(value: T, what: &'static str) -> Self {
        Self { inner: Rc::new(Cell::new(value)), what }
    }

    pub(crate) fn share(&self) -> Self {
        check(self.what);
        Self { inner: self.inner.clone(), what: self.what }
    }

    #[inline]
    pub(crate) fn get(&self) -> T {
        check(self.what);
        self.inner.get()
    }

    #[inline]
    pub(crate) fn set(&self, value: T) {
        check(self.what);
        self.inner.set(value)
    }

    #[inline]
    pub(crate) fn replace(&self, value: T) -> T {
        check(self.what);
        self.inner.replace(value)
    }
}

/// The game's tree as scripts reach it: the shared tree on the main
/// thread, read-only (and frozen) in parallel code.
pub(crate) struct TreeHandle {
    shared: crate::SharedTree,
}

/// A read of the tree (see [`TreeHandle::borrow`]).
pub(crate) enum TreeRef<'a> {
    Live(Ref<'a, InstanceTree>),
    Frozen(&'a InstanceTree),
}

impl std::ops::Deref for TreeRef<'_> {
    type Target = InstanceTree;

    #[inline]
    fn deref(&self) -> &InstanceTree {
        match self {
            TreeRef::Live(t) => t,
            TreeRef::Frozen(t) => t,
        }
    }
}

impl TreeHandle {
    pub(crate) fn new(shared: crate::SharedTree) -> Self {
        Self { shared }
    }

    /// Another handle on the same tree, for a lane.
    pub(crate) fn share(&self) -> Self {
        check("starting scripts");
        Self { shared: self.shared.clone() }
    }

    /// The shared tree itself (main thread only).
    pub(crate) fn rc(&self) -> &crate::SharedTree {
        check("this");
        &self.shared
    }

    /// Reads the tree.
    #[inline]
    #[track_caller]
    pub(crate) fn borrow(&self) -> TreeRef<'_> {
        match frozen() {
            // SAFETY: `enter`'s caller keeps the tree borrowed, unchanged,
            // for as long as this thread runs parallel code.
            Some(f) => TreeRef::Frozen(unsafe { &*f.tree }),
            None => TreeRef::Live(self.shared.borrow()),
        }
    }

    /// Reads the tree, unless it is being changed.
    pub(crate) fn try_borrow(&self) -> Result<TreeRef<'_>, std::cell::BorrowError> {
        match frozen() {
            // SAFETY: as in `borrow`.
            Some(f) => Ok(TreeRef::Frozen(unsafe { &*f.tree })),
            None => self.shared.try_borrow().map(TreeRef::Live),
        }
    }

    /// Changes the tree. Refused in parallel code.
    #[inline]
    #[track_caller]
    pub(crate) fn borrow_mut(&self) -> RefMut<'_, InstanceTree> {
        check("changing the game");
        self.shared.borrow_mut()
    }

    pub(crate) fn try_borrow_mut(&self) -> Result<RefMut<'_, InstanceTree>, std::cell::BorrowMutError> {
        check("changing the game");
        self.shared.try_borrow_mut()
    }
}

/// The part index raycasts and part queries use: the shared one on the
/// main thread (caught up with the tree first), the frozen one in parallel.
pub(crate) enum IndexRef<'a> {
    Live(RefMut<'a, PartIndex>),
    Frozen(&'a PartIndex),
}

impl std::ops::Deref for IndexRef<'_> {
    type Target = PartIndex;

    fn deref(&self) -> &PartIndex {
        match self {
            IndexRef::Live(i) => i,
            IndexRef::Frozen(i) => i,
        }
    }
}

/// The index from [`Shared`] `index`, caught up with `tree`.
pub(crate) fn part_index<'a>(index: &'a Shared<PartIndex>, tree: &InstanceTree) -> IndexRef<'a> {
    match frozen() {
        // SAFETY: as in `TreeHandle::borrow`: the main thread caught it up
        // and keeps it unchanged for the whole phase.
        Some(f) => IndexRef::Frozen(unsafe { &*f.index }),
        None => {
            let mut index = index.borrow_mut();
            index.refresh(tree);
            IndexRef::Live(index)
        }
    }
}

impl Shared<PartIndex> {
    /// The index, for a phase's workers to read (see [`enter`]).
    pub(crate) fn raw(&self) -> RefMut<'_, PartIndex> {
        self.borrow_mut()
    }
}

/// Values that can be sent across threads by moving them whole: a lane's
/// VM goes to a worker for the parallel phase and comes back after.
pub(crate) struct SendBox<T>(pub(crate) T);

// SAFETY: a lane's VM (and everything inside it, including its handles on
// shared state) is only ever used by one thread at a time: the main thread
// hands it to exactly one worker for the phase and waits for that worker
// to hand it back. While it is away, the main thread touches neither the
// lane nor the state it shares (the [`Shared`] guards refuse the worker),
// so no reference count or borrow flag is ever touched from two threads.
unsafe impl<T> Send for SendBox<T> {}

pub(crate) type Task = Box<dyn FnOnce() + Send + 'static>;

type Workers = std::sync::Mutex<Vec<std::sync::mpsc::Sender<Task>>>;

static WORKERS: Workers = std::sync::Mutex::new(Vec::new());
static LOOSE_WORKERS: Workers = std::sync::Mutex::new(Vec::new());

#[cfg(target_os = "android")]
static WORKER_TIDS: std::sync::Mutex<Vec<i32>> = std::sync::Mutex::new(Vec::new());

#[cfg(target_os = "android")]
pub fn worker_tids() -> Vec<i32> {
    WORKER_TIDS.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

fn worker(workers: &Workers, i: usize, ready: fn()) -> std::sync::mpsc::Sender<Task> {
    let mut workers = workers.lock().unwrap_or_else(|e| e.into_inner());
    while workers.len() <= i {
        let (tx, rx) = std::sync::mpsc::channel::<Task>();
        std::thread::Builder::new()
            .name("parallel scripts".into())
            .spawn(move || {
                crate::cores::stay_fast();
                ready();
                #[cfg(target_os = "android")]
                WORKER_TIDS.lock().unwrap_or_else(|e| e.into_inner()).push(crate::cores::tid());
                while let Ok(task) = rx.recv() {
                    task();
                }
            })
            .expect("a thread for parallel scripts");
        workers.push(tx);
    }
    workers[i].clone()
}

/// Runs `task` on a thread for work the main thread doesn't wait for, each
/// `i` on its own. On a computer with few cores the threads that draw and
/// step the game go first.
pub(crate) fn run_loose(i: usize, task: Task) {
    let ready = if cfg!(target_os = "android") { || () } else { crate::cores::stay_back };
    worker(&LOOSE_WORKERS, i, ready).send(task).expect("a thread for parallel scripts");
}

pub(crate) fn run_all<T: Send, F: FnOnce() -> T + Send>(mut jobs: Vec<F>) -> Vec<T> {
    let Some(last) = jobs.pop() else { return Vec::new() };
    let n = jobs.len();
    let (tx, rx) = std::sync::mpsc::channel::<(usize, std::thread::Result<T>)>();
    for (i, job) in jobs.into_iter().enumerate() {
        let tx = tx.clone();
        let task: Box<dyn FnOnce() + Send + '_> = Box::new(move || {
            let _ = tx.send((i, std::panic::catch_unwind(std::panic::AssertUnwindSafe(job))));
        });
        // SAFETY: every task reports back, even on a panic, and all are
        // waited for before returning.
        let task: Task = unsafe { std::mem::transmute(task) };
        worker(&WORKERS, i, || ()).send(task).expect("a thread for parallel scripts");
    }
    let mine = std::panic::catch_unwind(std::panic::AssertUnwindSafe(last));
    let mut theirs: Vec<Option<std::thread::Result<T>>> = (0..n).map(|_| None).collect();
    for _ in 0..n {
        let (i, r) = rx.recv().expect("a thread for parallel scripts");
        theirs[i] = Some(r);
    }
    let mut out = Vec::with_capacity(n + 1);
    for r in theirs.into_iter().flatten().chain(std::iter::once(mine)) {
        match r {
            Ok(v) => out.push(v),
            Err(panic) => std::panic::resume_unwind(panic),
        }
    }
    out
}
