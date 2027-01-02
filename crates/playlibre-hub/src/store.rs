use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, TryLockError};
use std::time::{Duration, Instant};

use rusqlite::Connection;
use tokio::runtime::{Handle, RuntimeFlavor};

const STUCK: Duration = Duration::from_secs(300);
const EVERY: Duration = Duration::from_secs(5);

pub(crate) struct Store(Mutex<Connection>);

impl Store {
    pub(crate) fn new(db: Connection) -> Self {
        Self(Mutex::new(db))
    }

    pub(crate) fn lock(&self) -> MutexGuard<'_, Connection> {
        let db = match self.0.try_lock() {
            Ok(db) => db,
            Err(TryLockError::Poisoned(e)) => e.into_inner(),
            Err(TryLockError::WouldBlock) => {
                blocking(|| self.0.lock()).unwrap_or_else(PoisonError::into_inner)
            }
        };
        if self.0.is_poisoned() {
            self.0.clear_poison();
            if !db.is_autocommit() {
                let _ = db.execute_batch("ROLLBACK");
            }
        }
        db
    }
}

pub(crate) trait Hold<T> {
    fn hold(&self) -> MutexGuard<'_, T>;
}

impl<T> Hold<T> for Mutex<T> {
    fn hold(&self) -> MutexGuard<'_, T> {
        self.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn blocking<T>(f: impl FnOnce() -> T) -> T {
    match Handle::try_current() {
        Ok(h) if h.runtime_flavor() == RuntimeFlavor::MultiThread => tokio::task::block_in_place(f),
        _ => f(),
    }
}

pub(crate) fn watch(db: Arc<Store>, runtime: &Handle) {
    let start = Instant::now();
    let ms = move || start.elapsed().as_millis() as u64;
    let db_at = Arc::new(AtomicU64::new(0));
    let runtime_at = Arc::new(AtomicU64::new(0));
    {
        let at = db_at.clone();
        std::thread::spawn(move || {
            loop {
                let _ = db.lock().query_row("SELECT 1", [], |_| Ok(()));
                at.store(ms(), Ordering::Relaxed);
                std::thread::sleep(EVERY);
            }
        });
    }
    {
        let at = runtime_at.clone();
        runtime.spawn(async move {
            loop {
                at.store(ms(), Ordering::Relaxed);
                tokio::time::sleep(EVERY).await;
            }
        });
    }
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(EVERY);
            let now = ms();
            let late =
                |at: &AtomicU64| now.saturating_sub(at.load(Ordering::Relaxed)) > STUCK.as_millis() as u64;
            if late(&db_at) || late(&runtime_at) {
                eprintln!("Hub stuck for {}s, stopping", STUCK.as_secs());
                std::process::exit(1);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_panic_holding_the_database_does_not_stop_the_next_caller() {
        let db = Arc::new(Store::new(Connection::open_in_memory().unwrap()));
        db.lock().execute_batch("CREATE TABLE t (n INTEGER)").unwrap();
        let held = db.clone();
        let _ = std::thread::spawn(move || {
            let db = held.lock();
            db.execute_batch("BEGIN; INSERT INTO t VALUES (1)").unwrap();
            panic!("mid write");
        })
        .join();
        let db = db.lock();
        assert!(db.is_autocommit());
        assert_eq!(db.query_row("SELECT count(*) FROM t", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
    }

    #[test]
    fn a_poisoned_lock_still_gives_its_value() {
        let m = Arc::new(Mutex::new(1));
        let held = m.clone();
        let _ = std::thread::spawn(move || {
            let _g = held.lock().unwrap();
            panic!("held");
        })
        .join();
        assert_eq!(*m.hold(), 1);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn waiting_for_the_database_leaves_the_runtime_free() {
        let db = Arc::new(Store::new(Connection::open_in_memory().unwrap()));
        let held = db.clone();
        let (took, taken) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _db = held.lock();
            took.send(()).unwrap();
            std::thread::sleep(Duration::from_secs(2));
        });
        taken.recv().unwrap();
        for _ in 0..4 {
            let db = db.clone();
            tokio::spawn(async move { drop(db.lock()) });
        }
        let answered = tokio::time::timeout(Duration::from_secs(1), tokio::spawn(async { 1 })).await;
        assert_eq!(answered.unwrap().unwrap(), 1);
    }
}
