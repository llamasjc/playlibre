//! Compiles a place's scripts on other threads before they run, so the
//! main thread finds their bytecode, and their machine code, already made.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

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

/// `source`'s bytecode, if it was made ahead.
pub(crate) fn bytecode(source: &str) -> Option<Arc<[u8]>> {
    let cache = cache().lock().unwrap_or_else(|e| e.into_inner());
    cache.0.get(&key(source)).filter(|(s, _)| **s == *source).map(|(_, b)| b.clone())
}

fn keep(source: &Arc<str>, bytecode: Arc<[u8]>) {
    let mut cache = cache().lock().unwrap_or_else(|e| e.into_inner());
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

/// Keeps the machine code made ahead alive until dropped.
pub struct Precompiled {
    done: Arc<(Mutex<bool>, Condvar)>,
}

impl Drop for Precompiled {
    fn drop(&mut self) {
        let (lock, cvar) = &*self.done;
        *lock.lock().unwrap_or_else(|e| e.into_inner()) = true;
        cvar.notify_all();
    }
}

/// Starts compiling `sources`, in order, on other threads.
pub fn precompile(sources: Vec<Arc<str>>) -> Precompiled {
    let done = Arc::new((Mutex::new(false), Condvar::new()));
    let threads = std::thread::available_parallelism().map_or(2, |n| n.get()).saturating_sub(1).clamp(1, 8);
    let mut seen = std::collections::HashSet::new();
    let queue: std::collections::VecDeque<Arc<str>> =
        sources.into_iter().filter(|s| !s.trim().is_empty() && seen.insert(key(s))).collect();
    let queue = Arc::new(Mutex::new(queue));
    for _ in 0..threads.min(queue.lock().map_or(0, |q| q.len())) {
        let queue = queue.clone();
        let done = done.clone();
        let _ = std::thread::Builder::new().name("precompile".into()).spawn(move || work(&queue, &done));
    }
    Precompiled { done }
}

fn work(queue: &Mutex<std::collections::VecDeque<Arc<str>>>, done: &(Mutex<bool>, Condvar)) {
    #[cfg(not(any(target_arch = "arm", target_arch = "wasm32")))]
    let (lua, mut held) = ((!cfg!(target_os = "ios")).then(mlua::Lua::new), Vec::new());
    loop {
        if *done.0.lock().unwrap_or_else(|e| e.into_inner()) {
            return;
        }
        let Some(source) = queue.lock().unwrap_or_else(|e| e.into_inner()).pop_front() else { break };
        if bytecode(&source).is_some() {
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
    let (lock, cvar) = done;
    let mut finished = lock.lock().unwrap_or_else(|e| e.into_inner());
    while !*finished {
        finished = cvar.wait(finished).unwrap_or_else(|e| e.into_inner());
    }
}
