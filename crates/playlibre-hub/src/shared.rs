//! What the running servers of a game share: `MessagingService` messages
//! and `MemoryStoreService` items (see [`playlibre_bus`]).
//!
//! Each server of a game that the Hub trusts with its saved data (see
//! [`crate::data`]) trades with `POST /games/{id}/shared` several times a
//! second while it has something to send or listens on a topic: it sends
//! the messages its scripts published and the memory store calls they are
//! waiting on, and gets back the answers and the messages other servers
//! published on its topics. All of it is kept in the Hub's memory only, as
//! memory stores and messages are meant to be short-lived; nothing is
//! written to the database.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use axum::Json;
use axum::extract::{Path as UrlPath, State};
use axum::http::StatusCode;
use playlibre_bus::{Answer, GameBus, Message, Op};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::social::{Failure, now_ms};
use crate::{Db, verify};

/// One trade carries at most this many messages.
pub const MAX_SHARED_MESSAGES: usize = 100;
/// One trade carries at most this many memory store calls.
pub const MAX_SHARED_OPS: usize = 200;
/// A server listens on at most this many topics.
pub const MAX_TOPICS: usize = 256;
/// A trade's time may be at most this far from the Hub's clock.
const CLOCK_SLACK_MS: i64 = 10 * 60 * 1000;
/// How long the Hub remembers that a server may share a game's state.
const TRUST_FOR: Duration = Duration::from_secs(60);
/// A game nobody traded for in this long, with nothing kept, is forgotten.
const FORGET_AFTER: Duration = Duration::from_secs(10 * 60);

/// What a server sends to `POST /games/{id}/shared`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SharedTrade {
    /// The server's id (its identity's player id).
    pub server_id: String,
    /// A fresh random id for each run of a server, so servers sharing a
    /// key still hear each other.
    pub run_id: String,
    /// Milliseconds since 1970; each trade's must be later than the run's last.
    pub time: i64,
    /// The number of the last message it has heard of (`None` at first).
    #[serde(default)]
    pub since: Option<u64>,
    /// The topics its scripts listen on.
    #[serde(default)]
    pub topics: Vec<String>,
    /// Messages its scripts published.
    #[serde(default)]
    pub messages: Vec<Message>,
    /// Memory store calls, by the server's own number for each.
    #[serde(default)]
    pub ops: Vec<(u64, Op)>,
    /// [`shared_message`] signed with the server's identity.
    pub signature: String,
}

/// What the Hub answers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct SharedTraded {
    /// Send it as the next trade's `since`.
    pub seq: u64,
    /// Messages other servers published on the trade's topics.
    pub messages: Vec<Message>,
    /// The answer to each call, by its number.
    pub answers: Vec<(u64, Answer)>,
    /// More messages are waiting: trade again soon.
    #[serde(default)]
    pub more: bool,
}

/// What a trade's signature covers.
#[allow(clippy::too_many_arguments)]
pub fn shared_message(
    server_id: &str,
    run_id: &str,
    game_id: &str,
    time: i64,
    since: Option<u64>,
    topics: &[String],
    messages: &[Message],
    ops: &[(u64, Op)],
) -> Vec<u8> {
    let body = serde_json::to_string(&(topics, messages, ops)).unwrap_or_default();
    let hash = data_encoding::HEXLOWER.encode(&Sha256::digest(body.as_bytes()));
    let since = since.map_or_else(|| "-".to_owned(), |s| s.to_string());
    format!("playlibre shared\n{server_id}\n{run_id}\n{game_id}\n{time}\n{since}\n{hash}").into_bytes()
}

struct Game {
    bus: GameBus,
    /// Each run's last trade time, and when it was.
    runs: HashMap<String, (i64, Instant)>,
    used_at: Instant,
}

struct Shared {
    games: HashMap<String, Game>,
    /// (server, game) pairs found trusted, and when.
    trusted: HashMap<(String, String), Instant>,
    swept_at: Instant,
}

static START: LazyLock<Instant> = LazyLock::new(Instant::now);
static SHARED: LazyLock<Mutex<Shared>> = LazyLock::new(|| {
    Mutex::new(Shared { games: HashMap::new(), trusted: HashMap::new(), swept_at: Instant::now() })
});

fn bad(why: impl Into<String>) -> Failure {
    (StatusCode::BAD_REQUEST, why.into())
}

/// Takes in a trade for `game_id` from a server already known to be
/// trusted with it.
pub fn trade(game_id: &str, t: SharedTrade) -> Result<SharedTraded, Failure> {
    if t.messages.len() > MAX_SHARED_MESSAGES || t.ops.len() > MAX_SHARED_OPS || t.topics.len() > MAX_TOPICS {
        return Err(bad("that is too much at once"));
    }
    if t.run_id.is_empty() || t.run_id.len() > 64 {
        return Err(bad("a run id is 1 to 64 characters"));
    }
    let now = START.elapsed().as_secs_f64();
    let mut shared = SHARED.lock().unwrap();
    if shared.swept_at.elapsed() > Duration::from_secs(60) {
        shared.swept_at = Instant::now();
        shared.trusted.retain(|_, at| at.elapsed() < TRUST_FOR);
        shared.games.retain(|_, g| {
            g.bus.sweep(now);
            g.runs.retain(|_, (_, at)| at.elapsed() < FORGET_AFTER);
            !(g.bus.is_empty() && g.used_at.elapsed() > FORGET_AFTER)
        });
    }
    let game = shared.games.entry(game_id.to_owned()).or_insert_with(|| Game {
        bus: GameBus::new(),
        runs: HashMap::new(),
        used_at: Instant::now(),
    });
    let run_key = format!("{}\n{}", t.server_id, t.run_id);
    if game.runs.get(&run_key).is_some_and(|(last, _)| t.time <= *last) {
        return Err((StatusCode::CONFLICT, "a newer trade is already here".into()));
    }
    game.runs.insert(run_key, (t.time, Instant::now()));
    game.used_at = Instant::now();
    for message in t.messages {
        game.bus.publish(&t.run_id, message, now).map_err(bad)?;
    }
    let answers = t.ops.into_iter().map(|(n, op)| (n, game.bus.run(op, now))).collect();
    let (seq, messages, more) = game.bus.messages_after(t.since, &t.run_id, &t.topics);
    Ok(SharedTraded { seq, messages, answers, more })
}

pub(crate) async fn trade_shared(
    State(db): State<Db>,
    UrlPath(game_id): UrlPath<String>,
    Json(t): Json<SharedTrade>,
) -> Result<Json<SharedTraded>, Failure> {
    let message =
        shared_message(&t.server_id, &t.run_id, &game_id, t.time, t.since, &t.topics, &t.messages, &t.ops);
    if !verify(&t.server_id, &message, &t.signature) {
        return Err((StatusCode::FORBIDDEN, "the signature does not match".into()));
    }
    if (t.time - now_ms()).abs() > CLOCK_SLACK_MS {
        return Err(bad("this computer's clock is too far off"));
    }
    let pair = (t.server_id.clone(), game_id.clone());
    let known = SHARED.lock().unwrap().trusted.get(&pair).is_some_and(|at| at.elapsed() < TRUST_FOR);
    if !known {
        if !crate::data::trusted(&db.lock().unwrap(), &t.server_id, &game_id) {
            return Err((StatusCode::FORBIDDEN, "only the game's own servers share its messages".into()));
        }
        SHARED.lock().unwrap().trusted.insert(pair, Instant::now());
    }
    trade(&game_id, t).map(Json)
}

#[cfg(test)]
mod tests {
    use super::*;
    use playlibre_bus::MapKind;
    use serde_json::json;

    fn trade_for(run: &str, time: i64, since: Option<u64>) -> SharedTrade {
        SharedTrade {
            server_id: "server".into(),
            run_id: run.into(),
            time,
            since,
            topics: vec!["news".into()],
            messages: Vec::new(),
            ops: Vec::new(),
            signature: String::new(),
        }
    }

    #[test]
    fn servers_of_a_game_hear_each_other_and_share_items() {
        let game = "shared-test-game";
        let first = trade(game, trade_for("a", 1, None)).unwrap();
        let mut send = trade_for("b", 1, None);
        send.messages.push(Message { topic: "news".into(), data: json!("hi"), sent: 0.0 });
        send.ops.push((
            4,
            Op::Set {
                kind: MapKind::Hash,
                map: "m".into(),
                key: "k".into(),
                value: json!(1),
                sort: None,
                expiration: 60.0,
                if_version: None,
            },
        ));
        let sent = trade(game, send).unwrap();
        assert!(matches!(sent.answers[..], [(4, Answer::Set { existed: false, .. })]));
        let mut ask = trade_for("a", 2, Some(first.seq));
        ask.ops.push((1, Op::Get { kind: MapKind::Hash, map: "m".into(), key: "k".into() }));
        let heard = trade(game, ask).unwrap();
        assert_eq!(heard.messages.len(), 1);
        assert!(matches!(&heard.answers[0].1, Answer::Item { value: Some(v), .. } if *v == json!(1)));
        // The same time again is a replay.
        assert!(trade(game, trade_for("a", 2, Some(heard.seq))).is_err());
    }
}
