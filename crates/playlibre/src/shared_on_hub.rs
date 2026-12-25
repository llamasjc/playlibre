//! Sharing a server's `MessagingService` messages and `MemoryStoreService`
//! items with the game's other servers, through the Hub (see
//! `playlibre_hub::SharedTrade`).
//!
//! A background thread trades with the Hub whenever scripts published a
//! message or wait on a memory store call, and a few times a second while
//! they listen on a topic, so a slow Hub never holds up the game.

use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use playlibre_engine::PlaySession;
use playlibre_hub::playlibre_bus::{Answer, Message, Op};
use playlibre_hub::{
    HubClient, MAX_SHARED_MESSAGES, MAX_SHARED_OPS, SharedTrade, SharedTraded, shared_message,
};
use playlibre_net::Identity;

use crate::slot::SignClock;

/// How often a server listening on topics asks for new messages.
const LISTEN_EVERY: Duration = Duration::from_millis(400);
/// After the Hub can't be reached, wait this long before listening again.
const RETRY_AFTER: Duration = Duration::from_secs(3);

struct Outgoing {
    messages: Vec<Message>,
    ops: Vec<(u64, Op)>,
}

struct Incoming {
    answers: Vec<(u64, Answer)>,
    messages: Vec<Message>,
    error: Option<String>,
}

/// One server's link to what its game's servers share.
pub struct SharedOnHub {
    to_worker: Sender<Outgoing>,
    from_worker: Receiver<Incoming>,
    topics: Arc<Mutex<Vec<String>>>,
    failing: bool,
}

struct Trader {
    hub: HubClient,
    identity: Identity,
    game_id: String,
    run_id: String,
    since: Option<u64>,
    clock: SignClock,
}

impl Trader {
    fn trade(
        &mut self,
        topics: Vec<String>,
        messages: Vec<Message>,
        ops: Vec<(u64, Op)>,
    ) -> Result<SharedTraded, String> {
        if topics.is_empty() {
            // Not listening: start afresh when a script subscribes again.
            self.since = None;
        }
        let time = self.clock.stamp();
        let server_id = self.identity.player_id();
        let signature = self.identity.sign(&shared_message(
            &server_id,
            &self.run_id,
            &self.game_id,
            time,
            self.since,
            &topics,
            &messages,
            &ops,
        ));
        let trade = SharedTrade {
            server_id,
            run_id: self.run_id.clone(),
            time,
            since: self.since,
            topics,
            messages,
            ops,
            signature,
        };
        let traded = self.hub.trade_shared(&self.game_id, &trade)?;
        self.since = Some(traded.seq);
        Ok(traded)
    }
}

fn run_id() -> String {
    let nanos =
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    format!("{:x}-{nanos:x}", std::process::id())
}

impl SharedOnHub {
    /// Checks with the Hub that this server may share `game_id`'s state.
    /// `Err` (with why) when it may not, or the Hub can't be reached: the
    /// game then keeps its messages and memory stores to itself.
    pub fn start(hub: HubClient, identity: Identity, game_id: &str) -> Result<Self, String> {
        let mut trader = Trader {
            hub,
            identity,
            game_id: game_id.to_owned(),
            run_id: run_id(),
            since: None,
            clock: SignClock::default(),
        };
        trader.trade(Vec::new(), Vec::new(), Vec::new())?;
        let (to_worker, work) = channel();
        let (done, from_worker) = channel();
        let topics: Arc<Mutex<Vec<String>>> = Arc::default();
        let listening = topics.clone();
        std::thread::Builder::new()
            .name("shared-state".into())
            .spawn(move || work_loop(trader, work, done, listening))
            .map_err(|e| e.to_string())?;
        Ok(Self { to_worker, from_worker, topics, failing: false })
    }

    /// Run every frame: sends what scripts asked for and hands them what
    /// came back. Gives a line to show when the Hub stops (or starts
    /// again) answering.
    pub fn tick(&mut self, session: &mut PlaySession) -> Option<String> {
        let (messages, ops) = session.take_bus_requests();
        if !messages.is_empty() || !ops.is_empty() {
            let _ = self.to_worker.send(Outgoing { messages, ops });
        }
        let topics = session.bus_topics();
        {
            let mut listening = self.topics.lock().unwrap();
            if *listening != topics {
                *listening = topics;
            }
        }
        let mut said = None;
        while let Ok(back) = self.from_worker.try_recv() {
            for (ticket, answer) in back.answers {
                session.answer_bus(ticket, answer);
            }
            if !back.messages.is_empty() {
                session.deliver_bus_messages(&back.messages);
            }
            match back.error {
                Some(e) if !self.failing => {
                    self.failing = true;
                    said = Some(format!(
                        "Could not reach the Hub for messages and memory stores (will try again): {e}"
                    ));
                }
                None if self.failing => {
                    self.failing = false;
                    said = Some("Messages and memory stores reach the Hub again.".into());
                }
                _ => {}
            }
        }
        said
    }
}

fn work_loop(
    mut trader: Trader,
    work: Receiver<Outgoing>,
    done: Sender<Incoming>,
    topics: Arc<Mutex<Vec<String>>>,
) {
    let mut messages: Vec<Message> = Vec::new();
    let mut ops: Vec<(u64, Op)> = Vec::new();
    let mut listen_at = Instant::now();
    loop {
        match work.recv_timeout(Duration::from_millis(50)) {
            Ok(o) => {
                messages.extend(o.messages);
                ops.extend(o.ops);
            }
            Err(RecvTimeoutError::Timeout) => {}
            // The server stopped.
            Err(RecvTimeoutError::Disconnected) => return,
        }
        while let Ok(o) = work.try_recv() {
            messages.extend(o.messages);
            ops.extend(o.ops);
        }
        let listening = topics.lock().unwrap().clone();
        let has_work = !messages.is_empty() || !ops.is_empty();
        if !has_work && (listening.is_empty() || Instant::now() < listen_at) {
            continue;
        }
        let sent_messages: Vec<Message> = messages.drain(..messages.len().min(MAX_SHARED_MESSAGES)).collect();
        let sent_ops: Vec<(u64, Op)> = ops.drain(..ops.len().min(MAX_SHARED_OPS)).collect();
        let tickets: Vec<u64> = sent_ops.iter().map(|(t, _)| *t).collect();
        let back = match trader.trade(listening, sent_messages, sent_ops) {
            Ok(traded) => {
                listen_at = if traded.more { Instant::now() } else { Instant::now() + LISTEN_EVERY };
                Incoming { answers: traded.answers, messages: traded.messages, error: None }
            }
            Err(e) => {
                // Scripts waiting on a call get an error they can catch;
                // messages that didn't go are lost, as the docs allow.
                listen_at = Instant::now() + RETRY_AFTER;
                let answers = tickets
                    .into_iter()
                    .map(|t| (t, Answer::failed(format!("the Hub didn't answer: {e}"))))
                    .collect();
                Incoming { answers, messages: Vec::new(), error: Some(e) }
            }
        };
        if done.send(back).is_err() {
            return;
        }
    }
}
