use std::cell::RefCell;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use playlibre_engine::{CharacterInput, LogEntry, LogLevel, PlaySession};
use playlibre_instance::InstanceTree;

const KEEP_DATA_EVERY: Duration = Duration::from_secs(10);
/// A server with steps longer than this takes each in its turn.
const SLOW_STEP: Duration = Duration::from_millis(8);

pub struct LocalServer {
    pub address: SocketAddr,
    stop: Arc<AtomicBool>,
    log: mpsc::Receiver<LogEntry>,
    thread: Option<JoinHandle<()>>,
}

impl LocalServer {
    pub fn start(
        tree: InstanceTree,
        saved: Option<String>,
        identity: Option<playlibre_script::GameIdentity>,
        data: PathBuf,
    ) -> Result<Self, String> {
        let stop = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready) = mpsc::sync_channel(1);
        let (log_tx, log) = mpsc::channel();
        let stopping = stop.clone();
        let thread = std::thread::Builder::new()
            .name("game server".into())
            .spawn(move || {
                playlibre_engine::session::set_next_game_identity(identity);
                let mut session =
                    match PlaySession::host_here_only(Rc::new(RefCell::new(tree)), saved.as_deref()) {
                        Ok(session) => session,
                        Err(e) => {
                            let _ = ready_tx.send(Err(e));
                            return;
                        }
                    };
                let Some(address) = session.host_address() else {
                    let _ = ready_tx.send(Err("the game's server has no address".into()));
                    return;
                };
                let _ = ready_tx.send(Ok(address));
                run(&mut session, &stopping, &log_tx, &data);
            })
            .map_err(|e| e.to_string())?;
        let address = ready.recv().map_err(|_| "the game's server stopped".to_owned())??;
        Ok(Self { address, stop, log, thread: Some(thread) })
    }

    pub fn take_log(&self) -> Vec<LogEntry> {
        self.log.try_iter().collect()
    }

    pub fn finish(mut self) -> Vec<LogEntry> {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        self.take_log()
    }
}

impl Drop for LocalServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn run(session: &mut PlaySession, stop: &AtomicBool, log: &mpsc::Sender<LogEntry>, data: &Path) {
    let frame = Duration::from_secs_f64(1.0 / 60.0);
    let mut next = Instant::now();
    let mut last = Instant::now() - frame;
    let mut kept = Instant::now();
    while !stop.load(Ordering::Relaxed) {
        let now = Instant::now();
        let dt = now.duration_since(last).as_secs_f32().min(0.25);
        last = now;
        playlibre_engine::net::hear_calls();
        let stepped = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            session.step(dt, CharacterInput::default())
        }));
        if let Err(why) = stepped {
            let why = why
                .downcast_ref::<&str>()
                .map(|s| s.to_string())
                .or_else(|| why.downcast_ref::<String>().cloned())
                .unwrap_or_default();
            let _ = log.send(LogEntry {
                time: 0.0,
                level: LogLevel::Error,
                text: format!("The game's server stopped after an error: {why}"),
            });
            return;
        }
        for line in session.take_log() {
            let _ = log.send(line);
        }
        if session.data_changed() && kept.elapsed() >= KEEP_DATA_EVERY {
            kept = Instant::now();
            keep(session, data, log);
        }
        next += frame;
        let now = Instant::now();
        if next <= now {
            next = now;
        } else {
            let soonest = if now - last > SLOW_STEP { next } else { last + frame / 2 };
            if playlibre_engine::net::wait_for_call(soonest, next) {
                session.answer_now();
                next = next.min(Instant::now());
            }
        }
    }
    session.stop();
    for line in session.take_log() {
        let _ = log.send(line);
    }
    keep(session, data, log);
}

fn keep(session: &PlaySession, path: &Path, log: &mpsc::Sender<LogEntry>) {
    if let Err(e) = crate::ui::write_json(path, &session.save_data()) {
        let _ = log.send(LogEntry {
            time: 0.0,
            level: LogLevel::Error,
            text: format!("Could not keep saved data: {e}"),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use playlibre_instance::{ClassKind, Property, PropertyValue};

    #[test]
    fn plays_on_its_own_thread() {
        let mut tree = InstanceTree::new();
        let script = tree.create(ClassKind::Script, "Game").unwrap();
        let service = tree.service(ClassKind::ServerScriptService).unwrap();
        tree.set_parent(script, Some(service)).unwrap();
        tree.set(
            script,
            Property::Source,
            PropertyValue::String(
                "print('server ' .. tostring(game:GetService('RunService'):IsServer()))".into(),
            ),
        )
        .unwrap();
        let dir = std::env::temp_dir().join(format!("local-server-{}", std::process::id()));
        let data = dir.join("data.json");
        let server = LocalServer::start(tree, None, None, data).unwrap();
        assert!(server.address.ip().is_loopback());
        let mut guest =
            PlaySession::join(Rc::new(RefCell::new(InstanceTree::new())), &server.address.to_string(), "Bea")
                .unwrap();
        let began = Instant::now();
        while guest.character().is_none() && began.elapsed() < Duration::from_secs(20) {
            guest.step(1.0 / 60.0, CharacterInput::default());
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(guest.character().is_some());
        let lines: Vec<String> = server.finish().into_iter().map(|l| l.text).collect();
        assert!(lines.iter().any(|l| l.contains("server true")), "{lines:?}");
        let _ = std::fs::remove_dir_all(dir);
    }
}
