//! Compiles a place's scripts on other threads before they run, so the
//! main thread finds their bytecode, and their machine code, already made.

#![cfg_attr(target_arch = "wasm32", allow(dead_code))]

use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};

type Cache = Mutex<(HashMap<u64, (Arc<str>, Arc<[u8]>)>, usize)>;

const CACHE_BYTES: usize = 64 * 1024 * 1024;

fn cache() -> &'static Cache {
    static CACHE: OnceLock<Cache> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

fn key(source: &str) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    source.hash(&mut hasher);
    hasher.finish()
}

/// What is being compiled on other threads right now, by key.
#[derive(Default)]
struct Doing {
    keys: Mutex<HashSet<u64>>,
    finished: Condvar,
}

fn doing() -> &'static Doing {
    static DOING: OnceLock<Doing> = OnceLock::new();
    DOING.get_or_init(Default::default)
}

/// Marks `key` as being compiled until dropped, however that ends.
struct Compiling(u64);

impl Compiling {
    /// `None` if another thread is at it already.
    fn begin(key: u64) -> Option<Self> {
        lock(&doing().keys).insert(key).then(|| Self(key))
    }
}

impl Drop for Compiling {
    fn drop(&mut self) {
        lock(&doing().keys).remove(&self.0);
        doing().finished.notify_all();
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// `source`'s bytecode, if it was made ahead. When another thread is at it
/// this waits for that, which is never longer than making it again here.
pub(crate) fn bytecode(source: &str) -> Option<Arc<[u8]>> {
    let key = key(source);
    let mut keys = lock(&doing().keys);
    while keys.contains(&key) {
        keys = doing().finished.wait(keys).unwrap_or_else(|e| e.into_inner());
    }
    drop(keys);
    kept(key, source)
}

fn kept(key: u64, source: &str) -> Option<Arc<[u8]>> {
    lock(cache()).0.get(&key).filter(|(s, _)| **s == *source).map(|(_, b)| b.clone())
}

fn keep(source: &Arc<str>, bytecode: Arc<[u8]>) {
    let mut cache = lock(cache());
    let (entries, bytes) = &mut *cache;
    let size = source.len() + bytecode.len();
    if *bytes + size > CACHE_BYTES {
        entries.clear();
        *bytes = 0;
    }
    if entries.insert(key(source), (source.clone(), bytecode)).is_none() {
        *bytes += size;
    }
}

/// Compiles scripts on other threads, and keeps the machine code made
/// ahead alive until dropped.
pub struct Precompiled {
    shared: Arc<Shared>,
    seen: HashSet<u64>,
    threads: usize,
}

#[derive(Default)]
struct Shared {
    work: Mutex<Work>,
    changed: Condvar,
}

#[derive(Default)]
struct Work {
    queue: VecDeque<Arc<str>>,
    done: bool,
}

impl Drop for Precompiled {
    fn drop(&mut self) {
        lock(&self.shared.work).done = true;
        self.shared.changed.notify_all();
    }
}

impl Precompiled {
    /// Has `sources` compiled too, after those before them.
    pub fn add(&mut self, sources: Vec<Arc<str>>) {
        #[cfg(target_arch = "wasm32")]
        ask(sources);
        #[cfg(not(target_arch = "wasm32"))]
        self.start(sources);
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn start(&mut self, sources: Vec<Arc<str>>) {
        let waiting = {
            let mut work = lock(&self.shared.work);
            let new = sources.into_iter().filter(|s| !s.trim().is_empty() && self.seen.insert(key(s)));
            work.queue.extend(new);
            work.queue.len()
        };
        self.shared.changed.notify_all();
        let most = std::thread::available_parallelism().map_or(2, |n| n.get()).saturating_sub(1).clamp(1, 8);
        while self.threads < most.min(waiting) {
            let shared = self.shared.clone();
            let _ = std::thread::Builder::new().name("precompile".into()).spawn(move || run(&shared));
            self.threads += 1;
        }
    }
}

/// Starts compiling `sources`, in order, on other threads.
pub fn precompile(sources: Vec<Arc<str>>) -> Precompiled {
    let mut precompiled = Precompiled { shared: Arc::default(), seen: HashSet::new(), threads: 0 };
    precompiled.add(sources);
    precompiled
}

fn run(shared: &Shared) {
    #[cfg(not(any(target_arch = "arm", target_arch = "wasm32")))]
    let (lua, mut held) = ((!cfg!(target_os = "ios")).then(mlua::Lua::new), Vec::new());
    loop {
        let source = {
            let mut work = lock(&shared.work);
            loop {
                if work.done {
                    return;
                }
                if let Some(source) = work.queue.pop_front() {
                    break source;
                }
                work = shared.changed.wait(work).unwrap_or_else(|e| e.into_inner());
            }
        };
        let key = key(&source);
        let Some(_compiling) = Compiling::begin(key) else { continue };
        if kept(key, &source).is_some() {
            continue;
        }
        let Ok(code) = crate::compiler().compile(&*source) else { continue };
        let code: Arc<[u8]> = code.into();
        #[cfg(not(any(target_arch = "arm", target_arch = "wasm32")))]
        if let Some(lua) = &lua
            && !mlua::luau::native_ready(&mlua::luau::module_id(&code))
            && let Ok(f) = lua.load(&code[..]).set_mode(mlua::chunk::ChunkMode::Binary).into_function()
        {
            held.push(f);
        }
        keep(&source, code);
    }
}

#[cfg(target_arch = "wasm32")]
static ASKED: Mutex<(Vec<Arc<str>>, Option<HashSet<u64>>)> = Mutex::new((Vec::new(), None));

/// Has `sources` compiled on a page's workers (see [`asked`]).
#[cfg(target_arch = "wasm32")]
pub fn ask(sources: Vec<Arc<str>>) {
    let mut asked = lock(&ASKED);
    let (queue, seen) = &mut *asked;
    let seen = seen.get_or_insert_with(HashSet::new);
    queue.extend(sources.into_iter().filter(|s| !s.trim().is_empty() && seen.insert(key(s))));
}

/// The sources asked for since the last time.
#[cfg(target_arch = "wasm32")]
pub fn asked() -> Vec<Arc<str>> {
    std::mem::take(&mut lock(&ASKED).0)
}

/// Bytecode for `source`, or `None` if it doesn't compile.
pub fn compile(source: &[u8]) -> Option<Vec<u8>> {
    crate::compiler().compile(std::str::from_utf8(source).ok()?).ok()
}

/// Keeps bytecode made elsewhere for `source`.
pub fn made(source: &Arc<str>, code: Vec<u8>) {
    keep(source, code.into());
}
