//! Threads, also in a browser: there a page can only get them ready ahead
//! of time, so [`spawn`] takes one of those from [`set_spawner`].

pub type Work = Box<dyn FnOnce() + Send>;

#[cfg(target_arch = "wasm32")]
struct Page {
    cores: usize,
    spawn: fn(Work) -> bool,
}

#[cfg(target_arch = "wasm32")]
static PAGE: std::sync::OnceLock<Page> = std::sync::OnceLock::new();

#[cfg(target_arch = "wasm32")]
pub fn set_spawner(cores: usize, spawn: fn(Work) -> bool) {
    let _ = PAGE.set(Page { cores, spawn });
}

static LOST: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// A thread stopped in the middle of its work, and won't answer any more.
pub fn lose() {
    LOST.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// Waits for `ready` without sleeping, which a page's main thread can't.
///
/// # Panics
///
/// If the thread it waits for is lost.
pub fn wait<T>(mut ready: impl FnMut() -> Option<T>) -> T {
    loop {
        if let Some(it) = ready() {
            return it;
        }
        assert!(!LOST.load(std::sync::atomic::Ordering::Relaxed), "a thread stopped");
        std::hint::spin_loop();
    }
}

/// Runs `work` on a thread of its own. False if there is none for it.
#[cfg(target_arch = "wasm32")]
pub fn spawn(_name: &str, _stack: Option<usize>, work: Work) -> bool {
    PAGE.get().is_some_and(|page| (page.spawn)(work))
}

#[cfg(not(target_arch = "wasm32"))]
pub fn spawn(name: &str, stack: Option<usize>, work: Work) -> bool {
    let mut thread = std::thread::Builder::new().name(name.into());
    if let Some(stack) = stack {
        thread = thread.stack_size(stack);
    }
    thread.spawn(work).is_ok()
}

/// How many processor cores there are to use, 1 without threads.
pub fn cores() -> usize {
    #[cfg(target_arch = "wasm32")]
    return PAGE.get().map_or(1, |page| page.cores);
    #[cfg(not(target_arch = "wasm32"))]
    {
        static CORES: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
        *CORES.get_or_init(|| std::thread::available_parallelism().map_or(1, |n| n.get()))
    }
}
