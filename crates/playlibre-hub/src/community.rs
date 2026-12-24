//! Community servers: published games hosted by players their creator
//! trusts, on those players' own computers.
//!
//! - A game's creator (or a group member who may change its games) lets
//!   chosen players host it ([`crate::Change::Host`]). Letting someone host
//!   gives their computer the game's server scripts, so the Hub only takes
//!   it once the creator has seen that warning. What hosts get is the host
//!   copy the app made when the game was published: every script's code
//!   made as hard to read as it can be while running the same.
//! - A host runs servers from the app (Host server) or from a computer with
//!   no screen (`playlibre server --game <id>`). Each server has a key of
//!   its own, linked to the host's account once ([`HostKeyChange`]), so
//!   every server on the list is tied to an account.
//! - A server must run the game's current version: its heartbeat says
//!   which it runs, and the answer says which is current. An older one is
//!   hidden until it has updated.
//! - Credits and purchases stay on the Hub: players buy in their own app,
//!   signed by them, and a host's server never touches a wallet. Saved data
//!   is off on community servers unless the creator lets that host save
//!   (then its server trades data through the Hub, never seeing the store).
//! - There is no limit on how many servers a host runs. Instead the list
//!   ranks servers by their host's standing, worked out like PageRank: time
//!   players spent on a host's servers (from the players' own signed
//!   presence, so a host can't make it up) counts as a vote, weighted by the
//!   voter's own standing (new accounts count for little), and reports,
//!   shutdowns and servers that vanish with players on them pull it down.
//!   Until enough players have vouched, a host is "new": their standing is
//!   a Bayesian average pulled towards a middling prior, so new hosts are
//!   neither buried nor boosted. A host's second and later servers of a game
//!   count for less each, so a flood of servers sinks.
//! - Hosts agree to the hosting terms (`docs/hosting-terms.md`) when they
//!   link a server computer.
//! - The Hub's owners can shut any community server down and stop a player
//!   hosting anything (see `moderate.rs`); players can report a server, and
//!   a game's creator can report a bad host of their game. Taking a host off
//!   a game shuts their servers of it down at once.

use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, Ordering};

use axum::Json;
use axum::extract::{Path as UrlPath, State};
use axum::http::StatusCode;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::social::{Failure, internal, now_ms};
use crate::{Db, now, owner, verify};

/// The most server computers one account can link.
pub const MAX_HOST_KEYS: usize = 20;

/// The most players a game's creator can let host it.
pub const MAX_GAME_HOSTS: usize = 200;

/// What a game's creator must be told before letting someone host it.
pub const HOST_WARNING: &str = "Hosts get a copy of this game's server scripts on their own computer. \
PlayLibre makes that copy as hard to read as it can, but someone determined could still pull it apart \
and read or reuse your server code. Hosts can also change how the game behaves on their servers. \
Only let people you trust host your game.";

/// What a creator must be told before letting a host save players' data.
pub const SAVES_WARNING: &str = "Letting this host save means their servers read and write your game's \
saved data through the Hub. A host you can't trust could change players' progress.";

/// The version of `docs/hosting-terms.md` hosts must agree to.
pub const HOST_TERMS_VERSION: u32 = 1;

/// A host's standing below this (out of 1) puts their servers after
/// everyone else's on the list (only after reports, shutdowns or drops:
/// new hosts start at [`NEW_HOST`]).
pub const SINK_BELOW: f64 = 0.05;

/// The prior every host's standing is pulled towards: where a new host sits.
pub const NEW_HOST: f64 = 0.3;

/// How many hours of settled players' time count as much as the prior.
/// Below this a host is still "new" (unranked).
pub const PRIOR_HOURS: f64 = 10.0;

/// What a server shut down by its game's creator is told.
pub const SHUT_BY_CREATOR: &str = "Shut down by the game's creator: they no longer let this host run it.";

/// How often standings are worked out again.
const RANK_EVERY_SECS: i64 = 600;

/// Players' time on a host's servers counts half as much after this long.
const HALF_LIFE_SECS: f64 = 14.0 * 86_400.0;

/// One player's time on one host counts up to this much (so one player
/// can't carry a host).
const MOST_SECS_PER_PLAYER: f64 = 20.0 * 3600.0;

/// An account must be this old for its time and reports to count in full.
const SETTLED_ACCOUNT_SECS: i64 = 7 * 86_400;

/// Presence updates further apart than this don't count the time between.
const PRESENCE_GAP_SECS: i64 = 60;

/// How long a shutdown keeps a server off the list when no time is given.
pub const SHUTDOWN_HOURS: u32 = 24;

pub(crate) fn create_tables(db: &Connection) -> Result<(), String> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS host_grants (
            game_id     TEXT NOT NULL,
            host_id     TEXT NOT NULL,
            granted_by  TEXT NOT NULL,
            time        INTEGER NOT NULL,
            PRIMARY KEY (game_id, host_id)
        );
        CREATE INDEX IF NOT EXISTS host_grants_host ON host_grants(host_id);
        CREATE TABLE IF NOT EXISTS host_keys (
            server_key  TEXT PRIMARY KEY,
            host_id     TEXT NOT NULL,
            time        INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS host_keys_host ON host_keys(host_id);
        CREATE TABLE IF NOT EXISTS host_bans (
            host_id     TEXT PRIMARY KEY,
            reason      TEXT NOT NULL,
            since       INTEGER NOT NULL,
            until       INTEGER
        );
        CREATE TABLE IF NOT EXISTS server_log (
            server_id   TEXT PRIMARY KEY,
            host_id     TEXT,
            game_id     TEXT,
            name        TEXT NOT NULL,
            game        TEXT NOT NULL,
            first_seen  INTEGER NOT NULL,
            last_seen   INTEGER NOT NULL,
            shut_reason TEXT,
            shut_until  INTEGER,
            shut_at     INTEGER
        );
        CREATE INDEX IF NOT EXISTS server_log_host ON server_log(host_id);
        CREATE TABLE IF NOT EXISTS host_play (
            host_id     TEXT NOT NULL,
            player_id   TEXT NOT NULL,
            seconds     REAL NOT NULL,
            last        INTEGER NOT NULL,
            PRIMARY KEY (host_id, player_id)
        );
        CREATE TABLE IF NOT EXISTS host_rank (
            host_id     TEXT PRIMARY KEY,
            score       REAL NOT NULL,
            hours       REAL NOT NULL DEFAULT 0
        );
        CREATE TABLE IF NOT EXISTS host_terms (
            host_id     TEXT PRIMARY KEY,
            version     INTEGER NOT NULL,
            time        INTEGER NOT NULL
        );",
    )
    .map_err(|e| format!("could not set up community servers: {e}"))?;
    // Who hosts a listed server (its key's account), whether it runs an old
    // version or can't be reached, and its host's standing.
    let _ = db.execute("ALTER TABLE servers ADD COLUMN account_id TEXT", []);
    let _ = db.execute("ALTER TABLE servers ADD COLUMN outdated INTEGER NOT NULL DEFAULT 0", []);
    let _ = db.execute("ALTER TABLE servers ADD COLUMN unreachable INTEGER NOT NULL DEFAULT 0", []);
    let _ = db.execute("ALTER TABLE servers ADD COLUMN score REAL NOT NULL DEFAULT 0", []);
    let _ = db.execute("ALTER TABLE servers ADD COLUMN ranked INTEGER NOT NULL DEFAULT 0", []);
    // Whether a host may save players' data, and how servers ended (for uptime).
    let _ = db.execute("ALTER TABLE host_grants ADD COLUMN saves INTEGER NOT NULL DEFAULT 0", []);
    let _ = db.execute("ALTER TABLE server_log ADD COLUMN players INTEGER NOT NULL DEFAULT 0", []);
    let _ = db.execute("ALTER TABLE server_log ADD COLUMN ended TEXT", []);
    // Which server a report came from, and who hosted it.
    let _ = db.execute("ALTER TABLE reports ADD COLUMN server_id TEXT", []);
    let _ = db.execute("ALTER TABLE reports ADD COLUMN host_id TEXT", []);
    // The copy of a game that hosts get.
    let _ = db.execute("ALTER TABLE games ADD COLUMN host_place TEXT", []);
    let _ = db.execute("ALTER TABLE game_versions ADD COLUMN host_place TEXT", []);
    Ok(())
}

// ---------------------------------------------------------------------------
// Who may host
// ---------------------------------------------------------------------------

/// The account a server's key belongs to: the account it was linked to, or
/// the key itself (a player hosting with their own key).
pub fn account_of(db: &Connection, server_key: &str) -> String {
    db.query_row("SELECT host_id FROM host_keys WHERE server_key = ?1", params![server_key], |r| r.get(0))
        .optional()
        .ok()
        .flatten()
        .unwrap_or_else(|| server_key.to_owned())
}

/// Why `host_id` may not host at all right now, if they may not.
pub(crate) fn host_ban(db: &Connection, host_id: &str) -> Option<String> {
    db.query_row(
        "SELECT reason FROM host_bans WHERE host_id = ?1 AND (until IS NULL OR until > ?2)",
        params![host_id, now()],
        |r| r.get(0),
    )
    .optional()
    .ok()
    .flatten()
}

/// Whether the game's creator let `host_id` host it.
pub(crate) fn granted(db: &Connection, game_id: &str, host_id: &str) -> bool {
    db.query_row(
        "SELECT 1 FROM host_grants WHERE game_id = ?1 AND host_id = ?2",
        params![game_id, host_id],
        |_| Ok(()),
    )
    .optional()
    .ok()
    .flatten()
    .is_some()
}

/// Whether the game's creator lets `host_id` save players' data.
pub(crate) fn may_save(db: &Connection, game_id: &str, host_id: &str) -> bool {
    db.query_row(
        "SELECT saves FROM host_grants WHERE game_id = ?1 AND host_id = ?2",
        params![game_id, host_id],
        |r| r.get::<_, bool>(0),
    )
    .optional()
    .ok()
    .flatten()
    .unwrap_or(false)
        && may_host(db, host_id, game_id).is_ok()
}

/// Whether `player_id` made `game_id` (or may change it for its group).
pub(crate) fn makes(db: &Connection, game_id: &str, player_id: &str) -> bool {
    let author: Option<Option<String>> = db
        .query_row("SELECT author_id FROM games WHERE game_id = ?1", params![game_id], |r| r.get(0))
        .optional()
        .ok()
        .flatten();
    author.flatten().as_deref() == Some(player_id) || crate::groups::may_edit(db, game_id, player_id)
}

/// Whether the account `host_id` may host `game_id` on its own computers:
/// its creator, the Hub's owners, and the players its creator let host it.
/// Anyone may host a starter game.
pub(crate) fn may_host(db: &Connection, host_id: &str, game_id: &str) -> Result<(), String> {
    if owner::is_banned(db, host_id) {
        return Err("this account is banned from PlayLibre".into());
    }
    if let Some(why) = host_ban(db, host_id) {
        return Err(format!("this account may not host servers: {why}"));
    }
    if game_id.starts_with("starter:") || owner::is_owner(db, host_id) || makes(db, game_id, host_id) {
        return Ok(());
    }
    if granted(db, game_id, host_id) {
        return Ok(());
    }
    Err("the game's creator hasn't let you host it (they can add you under Hosts in the game's settings)"
        .into())
}

/// Whether a community server signed with `key` may be listed.
pub(crate) fn may_list(db: &Connection, key: Option<&str>) -> Result<(), String> {
    let host: Option<String> = key.and_then(|key| {
        db.query_row("SELECT host_id FROM host_keys WHERE server_key = ?1", params![key], |r| r.get(0))
            .optional()
            .ok()
            .flatten()
    });
    let Some(host) = host else {
        return Err("link this server to your account first (playlibre server prints a link code)".into());
    };
    let terms: u32 = db
        .query_row("SELECT version FROM host_terms WHERE host_id = ?1", params![host], |r| r.get(0))
        .optional()
        .ok()
        .flatten()
        .unwrap_or(0);
    if terms < HOST_TERMS_VERSION {
        return Err("agree to the new hosting terms: link this server again from the app".into());
    }
    Ok(())
}

/// The game's current version, if it's a published game.
pub(crate) fn current_version(db: &Connection, game_id: &str) -> Option<i64> {
    db.query_row("SELECT version FROM games WHERE game_id = ?1", params![game_id], |r| r.get(0))
        .optional()
        .ok()
        .flatten()
}

/// The copy of a game a host gets, if it was published with one.
pub(crate) fn host_place(db: &Connection, game_id: &str) -> Option<String> {
    db.query_row("SELECT host_place FROM games WHERE game_id = ?1", params![game_id], |r| r.get(0))
        .optional()
        .ok()
        .flatten()
        .flatten()
}

// ---------------------------------------------------------------------------
// Heartbeats
// ---------------------------------------------------------------------------

/// What the Hub answers a heartbeat.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct HeartbeatAnswer {
    /// The game's current version, when it is a published game. A server
    /// running an older one should update.
    #[serde(default)]
    pub game_version: Option<i64>,
    /// The server is listed but hidden, and why (an old version, or
    /// players can't reach it).
    #[serde(default)]
    pub hidden: Option<String>,
    /// The account the Hub lists as hosting it.
    #[serde(default)]
    pub host: Option<String>,
}

/// What the Hub worked out about a server from its heartbeat.
pub(crate) struct Beat {
    pub account_id: Option<String>,
    pub outdated: bool,
    pub unreachable: bool,
    pub score: f64,
    /// Enough players have vouched for its host for its standing to count.
    pub ranked: bool,
    pub answer: HeartbeatAnswer,
}

/// Checks a heartbeat from the server with key `key` (`None` if unsigned):
/// whether it may be listed, and how.
pub(crate) fn check_beat(
    db: &Connection,
    server_id: &str,
    key: Option<&str>,
    game_id: Option<&str>,
    game_version: Option<i64>,
    reachable: Option<bool>,
) -> Result<Beat, Failure> {
    let shut: Option<(String, Option<i64>)> = db
        .query_row(
            "SELECT shut_reason, shut_until FROM server_log WHERE server_id = ?1 AND shut_reason IS NOT NULL",
            params![server_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(internal)?;
    if let Some((why, until)) = shut {
        if until.is_none_or(|u| u > now()) {
            return Err((StatusCode::GONE, why));
        }
        let _ = db.execute(
            "UPDATE server_log SET shut_reason = NULL, shut_until = NULL WHERE server_id = ?1",
            params![server_id],
        );
    }
    let Some(key) = key else {
        return Ok(Beat {
            account_id: None,
            outdated: false,
            unreachable: reachable == Some(false),
            score: NEW_HOST,
            ranked: false,
            answer: HeartbeatAnswer::default(),
        });
    };
    let fleet = crate::fleet::is_fleet(db, key);
    let account = account_of(db, key);
    if !fleet && let Some(why) = host_ban(db, &account) {
        return Err((StatusCode::FORBIDDEN, format!("this account may not host servers: {why}")));
    }
    let game_id = game_id.map(str::trim).filter(|g| !g.is_empty());
    let mut outdated = false;
    let mut current = None;
    if let Some(game) = game_id
        && !fleet
        && !game.starts_with("starter:")
    {
        may_host(db, &account, game).map_err(|why| (StatusCode::FORBIDDEN, why))?;
        current = current_version(db, game);
        // Its creator (and the Hub's owners) may host what they're
        // working on; everyone else runs what is published.
        let free = makes(db, game, &account) || owner::is_owner(db, &account);
        outdated = !free && current.is_some() && game_version != current;
    }
    let unreachable = reachable == Some(false);
    let (score, ranked) = if fleet { (1.0, true) } else { standing_of(db, &account) };
    let hidden = if outdated {
        Some(format!(
            "hidden from the list: it runs version {} of the game and version {} is out, so it is updating",
            game_version.map_or_else(|| "?".to_owned(), |v| v.to_string()),
            current.unwrap_or_default()
        ))
    } else if unreachable {
        Some("hidden from the list: players can't reach this computer (see what the server said)".into())
    } else {
        None
    };
    let host = db
        .query_row("SELECT name FROM accounts WHERE player_id = ?1", params![account], |r| r.get(0))
        .optional()
        .map_err(internal)?;
    Ok(Beat {
        account_id: Some(account),
        outdated,
        unreachable,
        score,
        ranked,
        answer: HeartbeatAnswer { game_version: current, hidden, host },
    })
}

/// Notes a listed server in the history the Hub keeps for moderation (a
/// server is gone from the list a minute after it stops; this stays).
pub(crate) fn log_server(
    db: &Connection,
    server_id: &str,
    host_id: Option<&str>,
    game_id: Option<&str>,
    name: &str,
    game: &str,
    players: u32,
) {
    let now = now();
    // A server seen again after it vanished starts a new run.
    let _ = db.execute(
        "INSERT INTO server_log (server_id, host_id, game_id, name, game, first_seen, last_seen, players)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6, ?7)
         ON CONFLICT(server_id) DO UPDATE SET host_id = ?2, game_id = ?3, name = ?4, game = ?5, last_seen = ?6,
             players = ?7, ended = NULL,
             first_seen = CASE WHEN ended IS NOT NULL THEN ?6 ELSE first_seen END",
        params![server_id, host_id, game_id, name, game, now, players],
    );
}

/// A server taken off the list by its host: it ended cleanly.
pub(crate) fn ended_cleanly(db: &Connection, server_id: &str) {
    let _ = db.execute(
        "UPDATE server_log SET ended = 'stopped' WHERE server_id = ?1 AND ended IS NULL",
        params![server_id],
    );
}

/// Servers that stopped announcing themselves without being taken off the
/// list: they crashed or lost the internet. With players on them, that
/// counts against their host's uptime.
fn note_drops(db: &Connection, now: i64) {
    let _ = db.execute(
        "UPDATE server_log SET ended = CASE WHEN players > 0 THEN 'dropped' ELSE 'vanished' END
         WHERE ended IS NULL AND last_seen < ?1",
        params![now - 45],
    );
}

/// How a host's servers have kept going over the last 30 days.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct Uptime {
    /// Runs of their servers.
    pub runs: u32,
    /// Runs that ended by vanishing with players on them.
    pub dropped: u32,
    /// Hours their servers were up.
    pub hours: f64,
}

pub(crate) fn uptime(db: &Connection, host_id: &str) -> Uptime {
    let since = now() - 30 * 86_400;
    db.query_row(
        "SELECT COUNT(*), COALESCE(SUM(ended = 'dropped'), 0), COALESCE(SUM(last_seen - first_seen), 0)
         FROM server_log WHERE host_id = ?1 AND last_seen >= ?2",
        params![host_id, since],
        |r| {
            Ok(Uptime {
                runs: r.get::<_, i64>(0)? as u32,
                dropped: r.get::<_, i64>(1)? as u32,
                hours: r.get::<_, i64>(2)? as f64 / 3600.0,
            })
        },
    )
    .unwrap_or_default()
}

// ---------------------------------------------------------------------------
// Standing
// ---------------------------------------------------------------------------

/// A host's standing, and whether enough players vouched for it to count
/// (until then the host is "new", unranked).
pub(crate) fn standing_of(db: &Connection, host_id: &str) -> (f64, bool) {
    rank_if_due(db);
    db.query_row("SELECT score, hours FROM host_rank WHERE host_id = ?1", params![host_id], |r| {
        Ok((r.get::<_, f64>(0)?, r.get::<_, f64>(1)? >= PRIOR_HOURS))
    })
    .optional()
    .ok()
    .flatten()
    .unwrap_or((NEW_HOST, false))
}

/// Counts a player's time on the server they say they're on (from their
/// own signed presence) towards its host's standing.
pub(crate) fn note_presence(db: &Connection, player_id: &str, server_id: Option<&str>) {
    let Some(server_id) = server_id.filter(|s| !s.is_empty()) else { return };
    let host: Option<Option<String>> = db
        .query_row(
            "SELECT account_id FROM servers WHERE server_id = ?1
                 AND NOT EXISTS (SELECT 1 FROM fleet f WHERE f.server_id = servers.server_id)",
            params![server_id],
            |r| r.get(0),
        )
        .optional()
        .ok()
        .flatten();
    let Some(Some(host)) = host else { return };
    // The host's own accounts' time counts for nothing.
    if host == player_id || account_of(db, player_id) == host {
        return;
    }
    let now = now();
    let last: Option<i64> = db
        .query_row(
            "SELECT last FROM host_play WHERE host_id = ?1 AND player_id = ?2",
            params![host, player_id],
            |r| r.get(0),
        )
        .optional()
        .ok()
        .flatten();
    let gained = last.map_or(0, |l| now - l);
    let gained = if (1..=PRESENCE_GAP_SECS).contains(&gained) { gained } else { 0 };
    let _ = db.execute(
        "INSERT INTO host_play (host_id, player_id, seconds, last) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(host_id, player_id) DO UPDATE SET seconds = MIN(seconds + ?3, ?5), last = ?4",
        params![host, player_id, gained as f64, now, MOST_SECS_PER_PLAYER * 4.0],
    );
}

static RANKED_AT: AtomicI64 = AtomicI64::new(0);

fn rank_if_due(db: &Connection) {
    let now = now();
    let last = RANKED_AT.load(Ordering::Relaxed);
    if now - last < RANK_EVERY_SECS {
        return;
    }
    if RANKED_AT.compare_exchange(last, now, Ordering::Relaxed, Ordering::Relaxed).is_ok() {
        rank(db);
    }
}

/// Works every host's standing out again (see the module's notes).
pub fn rank(db: &Connection) {
    let now = now();
    note_drops(db, now);
    // Players' time on hosts, fading with age.
    let edges: Vec<(String, String, f64)> = db
        .prepare("SELECT player_id, host_id, seconds, last FROM host_play")
        .and_then(|mut s| {
            s.query_map([], |r| {
                let seconds: f64 = r.get(2)?;
                let last: i64 = r.get(3)?;
                let faded = seconds * 0.5f64.powf((now - last).max(0) as f64 / HALF_LIFE_SECS);
                Ok((r.get(0)?, r.get(1)?, faded.min(MOST_SECS_PER_PLAYER)))
            })
            .map(|rows| rows.filter_map(Result::ok).filter(|e| e.2 > 1.0).collect())
        })
        .unwrap_or_default();
    let mut index: HashMap<String, usize> = HashMap::new();
    let mut names: Vec<String> = Vec::new();
    let mut id = |name: &str| -> usize {
        *index.entry(name.to_owned()).or_insert_with(|| {
            names.push(name.to_owned());
            names.len() - 1
        })
    };
    let edges: Vec<(usize, usize, f64)> = edges.iter().map(|(p, h, w)| (id(p), id(h), *w)).collect();
    let n = names.len();
    if n == 0 {
        return;
    }
    // Where a random walk starts again: settled accounts in good standing,
    // so a crowd of brand new accounts can't vote a host up.
    let settled = |player: &str| -> f64 {
        if owner::is_banned(db, player) {
            return 0.0;
        }
        let created: Option<i64> = db
            .query_row("SELECT created FROM accounts WHERE player_id = ?1", params![player], |r| r.get(0))
            .optional()
            .ok()
            .flatten();
        match created {
            Some(c) if now - c >= SETTLED_ACCOUNT_SECS => 1.0,
            Some(_) => 0.02,
            None => 0.0,
        }
    };
    let mut start: Vec<f64> = names.iter().map(|p| settled(p)).collect();
    let total: f64 = start.iter().sum();
    if total <= 0.0 {
        return;
    }
    start.iter_mut().for_each(|s| *s /= total);
    let mut out_weight = vec![0.0; n];
    for &(p, _, w) in &edges {
        out_weight[p] += w;
    }
    const DAMPING: f64 = 0.85;
    let mut rank = start.clone();
    for _ in 0..40 {
        let mut next: Vec<f64> = start.iter().map(|s| (1.0 - DAMPING) * s).collect();
        let mut dangling = 0.0;
        for (i, r) in rank.iter().enumerate() {
            if out_weight[i] == 0.0 {
                dangling += r;
            }
        }
        for (i, s) in start.iter().enumerate() {
            next[i] += DAMPING * dangling * s;
        }
        for &(p, h, w) in &edges {
            next[h] += DAMPING * rank[p] * w / out_weight[p];
        }
        rank = next;
    }
    // Only what flowed in from players counts for a host: take away what
    // every account gets for nothing.
    // Scaled so the best-liked host is 1, then (as review sites rank by a
    // Bayesian average) pulled towards [`NEW_HOST`] by how little settled
    // players' time backs it, then cut by reports, shutdowns and drops.
    let mut hours = vec![0.0f64; n];
    for &(p, h, w) in &edges {
        // A new account's hour counts as a fiftieth of one.
        hours[h] += w / 3600.0 * (start[p] * total).min(1.0);
    }
    let mut scores: Vec<(String, f64, f64)> = Vec::new();
    let hosts: std::collections::HashSet<usize> = edges.iter().map(|e| e.1).collect();
    let mut best = 0.0f64;
    for &h in &hosts {
        best = best.max((rank[h] - (1.0 - DAMPING) * start[h]).max(0.0));
    }
    for h in hosts {
        let host = &names[h];
        let earned = (rank[h] - (1.0 - DAMPING) * start[h]).max(0.0);
        let normal = if best > 0.0 { earned / best } else { 0.0 };
        let bayes = (PRIOR_HOURS * NEW_HOST + hours[h] * normal) / (PRIOR_HOURS + hours[h]);
        scores.push((host.clone(), bayes * penalty(db, host, now), hours[h]));
    }
    let _ = db.execute("DELETE FROM host_rank", []);
    for (host, score, hours) in scores {
        let _ = db.execute(
            "INSERT INTO host_rank (host_id, score, hours) VALUES (?1, ?2, ?3)",
            params![host, score.max(0.0), hours],
        );
    }
    // Hosts with no time yet, but reported or shut down, sink at once.
    let marked: Vec<String> = db
        .prepare(
            "SELECT DISTINCT host_id FROM reports WHERE host_id IS NOT NULL
             UNION SELECT DISTINCT host_id FROM server_log
                 WHERE (shut_at IS NOT NULL OR ended = 'dropped') AND host_id IS NOT NULL",
        )
        .and_then(|mut s| s.query_map([], |r| r.get(0)).map(|rows| rows.filter_map(Result::ok).collect()))
        .unwrap_or_default();
    for host in marked {
        let _ = db.execute(
            "INSERT OR IGNORE INTO host_rank (host_id, score) VALUES (?1, ?2)",
            params![host, NEW_HOST * penalty(db, &host, now)],
        );
    }
    let _ = db.execute(
        "UPDATE servers SET score = COALESCE((SELECT h.score FROM host_rank h WHERE h.host_id = servers.account_id), ?1),
             ranked = COALESCE((SELECT h.hours >= ?2 FROM host_rank h WHERE h.host_id = servers.account_id), 0)",
        params![NEW_HOST, PRIOR_HOURS],
    );
}

/// How much reports, shutdowns and dropped servers cut a host's standing:
/// 1 for none. A report from a game's creator counts as three.
fn penalty(db: &Connection, host_id: &str, now: i64) -> f64 {
    let reports: i64 = db
        .query_row(
            "SELECT COUNT(DISTINCT r.reporter_id) + 2 * COUNT(DISTINCT CASE WHEN r.kind = 'host' THEN r.reporter_id END)
             FROM reports r JOIN accounts a ON a.player_id = r.reporter_id
             WHERE r.host_id = ?1 AND r.time >= ?2 AND a.created <= ?3",
            params![host_id, now - 30 * 86_400, now - SETTLED_ACCOUNT_SECS],
            |r| r.get(0),
        )
        .unwrap_or(0);
    let dropped: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM server_log WHERE host_id = ?1 AND ended = 'dropped' AND last_seen >= ?2",
            params![host_id, now - 30 * 86_400],
            |r| r.get(0),
        )
        .unwrap_or(0);
    let shutdowns: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM server_log WHERE host_id = ?1 AND shut_at >= ?2",
            params![host_id, now - 90 * 86_400],
            |r| r.get(0),
        )
        .unwrap_or(0);
    0.5f64.powi(shutdowns.min(20) as i32) * 0.85f64.powi(dropped.min(40) as i32)
        / (1.0 + 0.5 * reports as f64)
}

// ---------------------------------------------------------------------------
// Linking server computers
// ---------------------------------------------------------------------------

/// Starts every link code.
pub const LINK_PREFIX: &str = "plhost1";

/// What a server's key signs to say it may be linked to an account.
pub fn server_link_message(server_key: &str) -> Vec<u8> {
    format!("playlibre server link\n{server_key}").into_bytes()
}

/// The code a server prints for its host to paste into the app: its key
/// and its signature of [`server_link_message`].
pub fn link_code(server_key: &str, signature: &str) -> String {
    format!("{LINK_PREFIX}-{server_key}-{signature}")
}

/// The key and signature in a link code.
pub fn parse_link_code(code: &str) -> Option<(String, String)> {
    let code: String = code.chars().filter(|c| !c.is_whitespace()).collect();
    let mut parts = code.strip_prefix(LINK_PREFIX)?.strip_prefix('-')?.split('-');
    let (key, signature) = (parts.next()?, parts.next()?);
    (parts.next().is_none() && verify(key, &server_link_message(key), signature))
        .then(|| (key.to_owned(), signature.to_owned()))
}

/// Linking a server computer's key to an account, or unlinking it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct HostKeyChange {
    pub host_id: String,
    pub server_key: String,
    /// The server's signature of [`server_link_message`] (from its link
    /// code); needed to link, not to unlink.
    #[serde(default)]
    pub server_signature: String,
    pub link: bool,
    /// Milliseconds since 1970.
    pub time: i64,
    /// The version of the hosting terms they agreed to (needed to link).
    #[serde(default)]
    pub terms: u32,
    /// [`host_key_message`] signed with the host's identity.
    pub signature: String,
}

pub fn host_key_message(c: &HostKeyChange) -> Vec<u8> {
    format!(
        "playlibre host key\n{}\n{}\n{}\n{}\nterms {}",
        c.host_id,
        c.server_key,
        u8::from(c.link),
        c.time,
        c.terms
    )
    .into_bytes()
}

/// A server computer linked to an account.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LinkedKey {
    pub server_key: String,
    pub linked_secs_ago: i64,
    /// Whether a server with this key is on the list right now.
    #[serde(default)]
    pub live: bool,
}

/// A game someone may host.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct HostableGame {
    pub game_id: String,
    pub title: String,
    pub version: i64,
    /// Theirs (or their group's), rather than one they were let host.
    pub own: bool,
    /// Whether their servers of it save players' data.
    #[serde(default)]
    pub saves: bool,
}

/// What `GET /hosting/{player}` answers: what they may host and with what.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct Hosting {
    pub games: Vec<HostableGame>,
    pub keys: Vec<LinkedKey>,
    /// Why they may not host, if they may not.
    #[serde(default)]
    pub banned: Option<String>,
    /// Their standing (0 to 1), as the list ranks their servers.
    #[serde(default)]
    pub standing: f64,
    /// Whether enough players have vouched for that standing to count.
    #[serde(default)]
    pub ranked: bool,
    #[serde(default)]
    pub uptime: Uptime,
}

/// What `GET /hosting/keys/{key}` answers.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct KeyOwner {
    pub host_id: Option<String>,
    pub host: Option<String>,
}

pub(crate) fn link(db: &Connection, c: &HostKeyChange) -> Result<(), Failure> {
    let refuse = |why: &str| Err((StatusCode::FORBIDDEN, why.to_owned()));
    if !verify(&c.host_id, &host_key_message(c), &c.signature) {
        return refuse("the signature does not match that player");
    }
    if (c.time - now_ms()).abs() > 10 * 60 * 1000 {
        return Err((StatusCode::BAD_REQUEST, "this computer's clock is too far off".into()));
    }
    if c.server_key.parse::<iroh_base::PublicKey>().is_err() {
        return Err((StatusCode::BAD_REQUEST, "that isn't a server's key".into()));
    }
    let linked: Option<String> = db
        .query_row("SELECT host_id FROM host_keys WHERE server_key = ?1", params![c.server_key], |r| r.get(0))
        .optional()
        .map_err(internal)?;
    if !c.link {
        if linked.as_deref() != Some(c.host_id.as_str()) {
            return Err((StatusCode::NOT_FOUND, "that server isn't linked to you".into()));
        }
        db.execute("DELETE FROM host_keys WHERE server_key = ?1", params![c.server_key]).map_err(internal)?;
        return Ok(());
    }
    if owner::is_banned(db, &c.host_id) {
        return refuse("this account is banned from PlayLibre");
    }
    if !verify(&c.server_key, &server_link_message(&c.server_key), &c.server_signature) {
        return refuse("that link code isn't right; copy it again from the server");
    }
    if c.terms < HOST_TERMS_VERSION {
        return Err((StatusCode::BAD_REQUEST, "agree to the hosting terms first".into()));
    }
    if c.server_key == c.host_id {
        return Err((StatusCode::BAD_REQUEST, "that is your own key, not a server's".into()));
    }
    // An account's own key can't be made someone else's server.
    let is_account: bool = db
        .query_row("SELECT 1 FROM accounts WHERE player_id = ?1", params![c.server_key], |_| Ok(()))
        .optional()
        .map_err(internal)?
        .is_some();
    if is_account {
        return refuse("that key belongs to an account");
    }
    match linked {
        Some(h) if h == c.host_id => {}
        Some(_) => return refuse("that server is linked to someone else; they have to unlink it first"),
        None => {
            let count: i64 = db
                .query_row("SELECT COUNT(*) FROM host_keys WHERE host_id = ?1", params![c.host_id], |r| {
                    r.get(0)
                })
                .map_err(internal)?;
            if count as usize >= MAX_HOST_KEYS {
                return Err((
                    StatusCode::BAD_REQUEST,
                    format!("you can link up to {MAX_HOST_KEYS} server computers; unlink one first"),
                ));
            }
            db.execute(
                "INSERT INTO host_keys (server_key, host_id, time) VALUES (?1, ?2, ?3)",
                params![c.server_key, c.host_id, now()],
            )
            .map_err(internal)?;
        }
    }
    db.execute(
        "INSERT INTO host_terms (host_id, version, time) VALUES (?1, ?2, ?3)
         ON CONFLICT(host_id) DO UPDATE SET version = MAX(version, ?2), time = ?3",
        params![c.host_id, c.terms, now()],
    )
    .map_err(internal)?;
    Ok(())
}

pub(crate) fn hosting(db: &Connection, player_id: &str) -> Hosting {
    let now = now();
    let mut games: Vec<HostableGame> = db
        .prepare(&format!(
            "SELECT g.game_id, g.title, g.version, g.author_id = ?1 FROM games g
             WHERE g.private = 0 AND NOT {} AND (g.author_id = ?1
                 OR g.game_id IN (SELECT game_id FROM host_grants WHERE host_id = ?1)
                 OR g.game_id IN (SELECT x.game_id FROM group_games x JOIN group_members m ON m.group_id = x.group_id
                     WHERE m.player_id = ?1 AND (m.role >= 1 OR m.perms & 1 != 0)))
             ORDER BY g.title COLLATE NOCASE LIMIT 500",
            crate::hidden_sql("game", "g.game_id")
        ))
        .and_then(|mut s| {
            s.query_map(params![player_id], |r| {
                Ok(HostableGame {
                    game_id: r.get(0)?,
                    title: r.get(1)?,
                    version: r.get(2)?,
                    own: r.get::<_, Option<bool>>(3)?.unwrap_or(false),
                    saves: false,
                })
            })
            .map(|rows| rows.filter_map(Result::ok).collect())
        })
        .unwrap_or_default();
    for g in &mut games {
        g.own = g.own || makes(db, &g.game_id, player_id);
        g.saves = g.own || may_save(db, &g.game_id, player_id);
    }
    let keys = db
        .prepare(
            "SELECT k.server_key, k.time, EXISTS (SELECT 1 FROM servers s WHERE s.server_id = k.server_key
                 AND s.last_seen >= ?2) FROM host_keys k WHERE k.host_id = ?1 ORDER BY k.time",
        )
        .and_then(|mut s| {
            s.query_map(params![player_id, now - 45], |r| {
                Ok(LinkedKey {
                    server_key: r.get(0)?,
                    linked_secs_ago: now - r.get::<_, i64>(1)?,
                    live: r.get(2)?,
                })
            })
            .map(|rows| rows.filter_map(Result::ok).collect())
        })
        .unwrap_or_default();
    let banned = if owner::is_banned(db, player_id) {
        Some("this account is banned from PlayLibre".to_owned())
    } else {
        host_ban(db, player_id)
    };
    let (standing, ranked) = standing_of(db, player_id);
    Hosting { games, keys, banned, standing, ranked, uptime: uptime(db, player_id) }
}

// ---------------------------------------------------------------------------
// A game's hosts
// ---------------------------------------------------------------------------

/// Someone a game's creator lets host it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct GameHost {
    pub player_id: String,
    pub name: Option<String>,
    pub since_secs_ago: i64,
    /// Their servers of this game on the list right now.
    #[serde(default)]
    pub servers: u32,
    #[serde(default)]
    pub standing: f64,
    #[serde(default)]
    pub ranked: bool,
    /// Whether the creator lets them save players' data.
    #[serde(default)]
    pub saves: bool,
    #[serde(default)]
    pub uptime: Uptime,
}

pub(crate) fn game_hosts(db: &Connection, game_id: &str) -> Vec<GameHost> {
    let now = now();
    db.prepare(
        "SELECT h.host_id, a.name, h.time,
             (SELECT COUNT(*) FROM servers s WHERE s.account_id = h.host_id AND s.game_id = ?1 AND s.last_seen >= ?3),
             h.saves
         FROM host_grants h LEFT JOIN accounts a ON a.player_id = h.host_id
         WHERE h.game_id = ?1 ORDER BY h.time",
    )
    .and_then(|mut s| {
        s.query_map(params![game_id, now, now - 45], |r| {
            Ok(GameHost {
                player_id: r.get(0)?,
                name: r.get(1)?,
                since_secs_ago: now - r.get::<_, i64>(2)?,
                servers: r.get::<_, i64>(3)? as u32,
                standing: 0.0,
                ranked: false,
                saves: r.get(4)?,
                uptime: Uptime::default(),
            })
        })
        .map(|rows| rows.filter_map(Result::ok).collect::<Vec<_>>())
    })
    .unwrap_or_default()
    .into_iter()
    .map(|mut h| {
        (h.standing, h.ranked) = standing_of(db, &h.player_id);
        h.uptime = uptime(db, &h.player_id);
        h
    })
    .collect()
}

/// Lets `who` (an account name or player id) host `game_id`, or stops it.
/// Their servers of it come off the list at once when stopped.
pub(crate) fn set_host(
    db: &Connection,
    game_id: &str,
    by: &str,
    who: &str,
    allow: bool,
    warned: bool,
    saves: bool,
) -> Result<(), Failure> {
    let bad = |why: &str| Err((StatusCode::BAD_REQUEST, why.to_owned()));
    let host = owner::resolve(db, who.trim()).map_err(|e| (StatusCode::NOT_FOUND, e))?;
    if !allow {
        db.execute("DELETE FROM host_grants WHERE game_id = ?1 AND host_id = ?2", params![game_id, host])
            .map_err(internal)?;
        // Their servers of it stop at once, saying why.
        let now = now();
        db.execute(
            "UPDATE server_log SET shut_reason = ?3, shut_until = ?4, shut_at = NULL
             WHERE game_id = ?1 AND host_id = ?2 AND last_seen >= ?5",
            params![game_id, host, SHUT_BY_CREATOR, now + 600, now - 45],
        )
        .map_err(internal)?;
        db.execute("DELETE FROM servers WHERE game_id = ?1 AND account_id = ?2", params![game_id, host])
            .map_err(internal)?;
        return Ok(());
    }
    if !warned {
        return bad(
            "confirm you understand that hosts get a copy of the game's server scripts, which they could pull apart",
        );
    }
    if host == by || makes(db, game_id, &host) {
        return bad("they can already host it");
    }
    if granted(db, game_id, &host) {
        // Already a host: only whether they save changes.
        db.execute(
            "UPDATE host_grants SET saves = ?3 WHERE game_id = ?1 AND host_id = ?2",
            params![game_id, host, saves],
        )
        .map_err(internal)?;
        return Ok(());
    }
    if owner::is_banned(db, &host) {
        return bad("that account is banned");
    }
    if let Some(why) = host_ban(db, &host) {
        return Err((StatusCode::FORBIDDEN, format!("that account may not host servers: {why}")));
    }
    // Let in again soon after being taken off: their servers may run at once.
    db.execute(
        "UPDATE server_log SET shut_reason = NULL, shut_until = NULL
         WHERE game_id = ?1 AND host_id = ?2 AND shut_reason = ?3",
        params![game_id, host, SHUT_BY_CREATOR],
    )
    .map_err(internal)?;
    let has_account: bool = db
        .query_row("SELECT 1 FROM accounts WHERE player_id = ?1", params![host], |_| Ok(()))
        .optional()
        .map_err(internal)?
        .is_some();
    if !has_account {
        return bad("hosts need an account");
    }
    let count: i64 = db
        .query_row("SELECT COUNT(*) FROM host_grants WHERE game_id = ?1", params![game_id], |r| r.get(0))
        .map_err(internal)?;
    if count as usize >= MAX_GAME_HOSTS {
        return bad("that game has as many hosts as it can have");
    }
    db.execute(
        "INSERT OR IGNORE INTO host_grants (game_id, host_id, granted_by, time, saves) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![game_id, host, by, now(), saves],
    )
    .map_err(internal)?;
    Ok(())
}

pub(crate) fn forget_game(db: &Connection, game_id: &str) {
    let _ = db.execute("DELETE FROM host_grants WHERE game_id = ?1", params![game_id]);
}

// ---------------------------------------------------------------------------
// Moderation
// ---------------------------------------------------------------------------

/// Shuts a server down: it comes off the list, and its next heartbeat
/// tells it to stop, for `hours` (0: [`SHUTDOWN_HOURS`]).
pub(crate) fn shut_down(
    db: &Connection,
    server_id: &str,
    reason: &str,
    hours: u32,
) -> Result<String, String> {
    let host: Option<Option<String>> = db
        .query_row("SELECT host_id FROM server_log WHERE server_id = ?1", params![server_id], |r| r.get(0))
        .optional()
        .map_err(|e| e.to_string())?;
    let Some(host) = host else {
        return Err("there is no community server with that id".into());
    };
    if crate::fleet::is_fleet(db, server_id) {
        return Err("that's one of the Hub's own servers".into());
    }
    let hours = if hours == 0 { SHUTDOWN_HOURS } else { hours.min(24 * 365) };
    let now = now();
    let reason = if reason.trim().is_empty() { "it broke the rules" } else { reason.trim() };
    let message = format!("Shut down by PlayLibre's moderators: {reason}");
    db.execute(
        "UPDATE server_log SET shut_reason = ?2, shut_until = ?3, shut_at = ?4 WHERE server_id = ?1",
        params![server_id, message, now + i64::from(hours) * 3600, now],
    )
    .map_err(|e| e.to_string())?;
    db.execute("DELETE FROM servers WHERE server_id = ?1", params![server_id]).map_err(|e| e.to_string())?;
    Ok(host.unwrap_or_default())
}

/// Stops `host_id` hosting anything for `hours` (0: for good), and shuts
/// every server of theirs down.
pub(crate) fn ban_host(db: &Connection, host_id: &str, reason: &str, hours: u32) -> Result<(), String> {
    if owner::is_owner(db, host_id) {
        return Err("that's an owner".into());
    }
    let now = now();
    let until = (hours > 0).then(|| now + i64::from(hours) * 3600);
    let reason = if reason.trim().is_empty() { "broke the hosting rules" } else { reason.trim() };
    db.execute(
        "INSERT INTO host_bans (host_id, reason, since, until) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(host_id) DO UPDATE SET reason = ?2, since = ?3, until = ?4",
        params![host_id, reason, now, until],
    )
    .map_err(|e| e.to_string())?;
    db.execute(
        "UPDATE server_log SET shut_reason = ?2, shut_until = ?3 WHERE host_id = ?1 AND last_seen >= ?4",
        params![
            host_id,
            format!("Shut down by PlayLibre's moderators: this host may not host servers ({reason})"),
            until.unwrap_or(now + 86_400 * 3650),
            now - 45
        ],
    )
    .map_err(|e| e.to_string())?;
    db.execute(
        "DELETE FROM servers WHERE account_id = ?1 OR host_id = ?1
             OR host_id IN (SELECT server_key FROM host_keys WHERE host_id = ?1)",
        params![host_id],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

pub(crate) fn unban_host(db: &Connection, host_id: &str) -> Result<(), String> {
    match db.execute("DELETE FROM host_bans WHERE host_id = ?1", params![host_id]) {
        Ok(0) => Err("they may already host".into()),
        Ok(_) => {
            let _ = db.execute(
                "UPDATE server_log SET shut_reason = NULL, shut_until = NULL
                 WHERE host_id = ?1 AND shut_reason LIKE '%may not host servers%'",
                params![host_id],
            );
            Ok(())
        }
        Err(e) => Err(e.to_string()),
    }
}

/// A community server, as moderators see it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CommunityServer {
    pub server_id: String,
    pub name: String,
    pub game: String,
    pub game_id: Option<String>,
    pub host_id: Option<String>,
    pub host: Option<String>,
    pub players: u32,
    pub standing: f64,
    /// Reports about it (and from players on it).
    pub reports: u32,
    pub live: bool,
    pub seen_secs_ago: i64,
    /// Why it was shut down, while it is.
    #[serde(default)]
    pub shut: Option<String>,
}

/// Servers players host (not the Hub's own): live ones, then reported or
/// shut-down ones from the last week.
pub(crate) fn community_servers(db: &Connection) -> Vec<CommunityServer> {
    let now = now();
    db.prepare(
        "SELECT l.server_id, l.name, l.game, l.game_id, l.host_id, a.name,
             COALESCE(s.players, 0), COALESCE(h.score, ?3),
             (SELECT COUNT(*) FROM reports r WHERE r.server_id = l.server_id
                 OR (r.kind = 'server' AND r.target = l.server_id)),
             s.server_id IS NOT NULL AND s.last_seen >= ?1, l.last_seen,
             CASE WHEN l.shut_until IS NULL OR l.shut_until > ?2 THEN l.shut_reason END
         FROM server_log l
         LEFT JOIN servers s ON s.server_id = l.server_id
         LEFT JOIN accounts a ON a.player_id = l.host_id
         LEFT JOIN host_rank h ON h.host_id = l.host_id
         WHERE NOT EXISTS (SELECT 1 FROM fleet f WHERE f.server_id = l.server_id)
           AND (l.last_seen >= ?1 OR l.shut_at >= ?2 - 7 * 86400
                OR EXISTS (SELECT 1 FROM reports r WHERE r.server_id = l.server_id
                           OR (r.kind = 'server' AND r.target = l.server_id)))
         ORDER BY (l.last_seen >= ?1) DESC, 9 DESC, l.last_seen DESC LIMIT 300",
    )
    .and_then(|mut s| {
        s.query_map(params![now - 45, now, NEW_HOST], |r| {
            Ok(CommunityServer {
                server_id: r.get(0)?,
                name: r.get(1)?,
                game: r.get(2)?,
                game_id: r.get(3)?,
                host_id: r.get(4)?,
                host: r.get(5)?,
                players: r.get::<_, i64>(6)? as u32,
                standing: r.get(7)?,
                reports: r.get::<_, i64>(8)? as u32,
                live: r.get(9)?,
                seen_secs_ago: now - r.get::<_, i64>(10)?,
                shut: r.get(11)?,
            })
        })
        .map(|rows| rows.filter_map(Result::ok).collect())
    })
    .unwrap_or_default()
}

/// A player stopped from hosting: (player id, name, reason, since, until).
pub(crate) type HostBan = (String, Option<String>, String, i64, Option<i64>);

/// Players stopped from hosting.
pub(crate) fn host_bans(db: &Connection) -> Vec<HostBan> {
    db.prepare(
        "SELECT b.host_id, a.name, b.reason, b.since, b.until FROM host_bans b
         LEFT JOIN accounts a ON a.player_id = b.host_id
         WHERE b.until IS NULL OR b.until > ?1 ORDER BY b.since DESC LIMIT 500",
    )
    .and_then(|mut s| {
        s.query_map(params![now()], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))
            .map(|rows| rows.filter_map(Result::ok).collect())
    })
    .unwrap_or_default()
}

/// A server a report names: what moderators see about where it came from.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ServerRef {
    pub server_id: String,
    pub name: Option<String>,
    pub game: Option<String>,
    pub host_id: Option<String>,
    pub host: Option<String>,
}

pub(crate) fn server_ref(db: &Connection, server_id: &str) -> ServerRef {
    let found: Option<(String, String, Option<String>, Option<String>)> = db
        .query_row(
            "SELECT l.name, l.game, l.host_id, a.name FROM server_log l
             LEFT JOIN accounts a ON a.player_id = l.host_id WHERE l.server_id = ?1",
            params![server_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()
        .ok()
        .flatten();
    match found {
        Some((name, game, host_id, host)) => {
            ServerRef { server_id: server_id.to_owned(), name: Some(name), game: Some(game), host_id, host }
        }
        None => {
            ServerRef { server_id: server_id.to_owned(), name: None, game: None, host_id: None, host: None }
        }
    }
}

/// The host of a server the Hub has seen, if it knows one.
pub(crate) fn host_of_server(db: &Connection, server_id: &str) -> Option<String> {
    db.query_row("SELECT host_id FROM server_log WHERE server_id = ?1", params![server_id], |r| r.get(0))
        .optional()
        .ok()
        .flatten()
        .flatten()
}

// ---------------------------------------------------------------------------
// Web handlers
// ---------------------------------------------------------------------------

pub(crate) async fn change_key(
    State(db): State<Db>,
    Json(c): Json<HostKeyChange>,
) -> Result<StatusCode, Failure> {
    let db = db.lock().unwrap();
    link(&db, &c)?;
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) async fn get_hosting(State(db): State<Db>, UrlPath(id): UrlPath<String>) -> Json<Hosting> {
    let db = db.lock().unwrap();
    Json(hosting(&db, &id))
}

pub(crate) async fn key_owner(State(db): State<Db>, UrlPath(key): UrlPath<String>) -> Json<KeyOwner> {
    let db = db.lock().unwrap();
    let host_id: Option<String> = db
        .query_row("SELECT host_id FROM host_keys WHERE server_key = ?1", params![key], |r| r.get(0))
        .optional()
        .ok()
        .flatten();
    let host = host_id.as_ref().and_then(|id| {
        db.query_row("SELECT name FROM accounts WHERE player_id = ?1", params![id], |r| r.get(0))
            .optional()
            .ok()
            .flatten()
    });
    Json(KeyOwner { host_id, host })
}

pub(crate) async fn list_game_hosts(
    State(db): State<Db>,
    UrlPath(id): UrlPath<String>,
) -> Json<Vec<GameHost>> {
    let db = db.lock().unwrap();
    Json(game_hosts(&db, &id))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn standing(db: &Connection, host_id: &str) -> f64 {
        standing_of(db, host_id).0
    }

    fn key(seed: u8) -> [u8; 32] {
        [seed; 32]
    }

    fn account(db: &Connection, seed: u8, name: &str, age_days: i64) -> String {
        let id = crate::player_id_of(&key(seed));
        db.execute(
            "INSERT INTO accounts (player_id, name, about, look, signed_at, created) VALUES (?1, ?2, '', '{}', 0, ?3)",
            params![id, name, now() - age_days * 86_400],
        )
        .unwrap();
        id
    }

    fn game(db: &Connection, author: &str) -> String {
        db.execute(
            "INSERT INTO games (game_id, secret, title, author, description, place, version, plays, created, updated, author_id)
             VALUES ('g1', 's', 'Obby', 'a', '', 'place', 3, 0, 0, 0, ?1)",
            params![author],
        )
        .unwrap();
        "g1".into()
    }

    #[test]
    fn only_hosts_the_creator_picked_may_host() {
        let db = crate::open_db(None).unwrap();
        let creator = account(&db, 1, "maker", 30);
        let friend = account(&db, 2, "friend", 30);
        let game = game(&db, &creator);
        assert!(may_host(&db, &creator, &game).is_ok());
        assert!(may_host(&db, &friend, &game).is_err());
        assert!(
            set_host(&db, &game, &creator, "friend", true, false, false).is_err(),
            "the warning must be seen"
        );
        set_host(&db, &game, &creator, "friend", true, true, false).unwrap();
        assert!(may_host(&db, &friend, &game).is_ok());
        assert_eq!(game_hosts(&db, &game).len(), 1);
        ban_host(&db, &friend, "spam", 0).unwrap();
        assert!(may_host(&db, &friend, &game).is_err());
        unban_host(&db, &friend).unwrap();
        set_host(&db, &game, &creator, "friend", false, false, false).unwrap();
        assert!(may_host(&db, &friend, &game).is_err());
    }

    #[test]
    fn server_keys_link_only_with_both_signatures() {
        let db = crate::open_db(None).unwrap();
        let host = account(&db, 1, "host", 30);
        let server = crate::player_id_of(&key(9));
        let server_signature = crate::sign(&key(9), &server_link_message(&server));
        let code = link_code(&server, &server_signature);
        assert_eq!(parse_link_code(&code), Some((server.clone(), server_signature.clone())));
        assert_eq!(parse_link_code(&code.replace(&server, &host)), None);
        let mut change = HostKeyChange {
            host_id: host.clone(),
            server_key: server.clone(),
            server_signature: "00".into(),
            link: true,
            time: now_ms(),
            terms: HOST_TERMS_VERSION,
            signature: String::new(),
        };
        change.signature = crate::sign(&key(1), &host_key_message(&change));
        assert!(link(&db, &change).is_err(), "the server must have signed");
        change.server_signature = server_signature;
        change.signature = crate::sign(&key(1), &host_key_message(&change));
        link(&db, &change).unwrap();
        assert_eq!(account_of(&db, &server), host);
        let other = account(&db, 3, "other", 30);
        let mut steal = change.clone();
        steal.host_id = other;
        steal.signature = crate::sign(&key(3), &host_key_message(&steal));
        assert!(link(&db, &steal).is_err(), "a linked server stays its host's");
    }

    #[test]
    fn old_versions_are_hidden_and_shut_servers_stop() {
        let db = crate::open_db(None).unwrap();
        let creator = account(&db, 1, "maker", 30);
        let host = account(&db, 2, "host", 30);
        let game = game(&db, &creator);
        set_host(&db, &game, &creator, &host, true, true, false).unwrap();
        let beat = check_beat(&db, "s1", Some(&host), Some(&game), Some(2), Some(true)).unwrap();
        assert!(beat.outdated);
        assert_eq!(beat.answer.game_version, Some(3));
        let beat = check_beat(&db, "s1", Some(&host), Some(&game), Some(3), Some(true)).unwrap();
        assert!(!beat.outdated && beat.answer.hidden.is_none());
        // The creator hosts whatever they're working on.
        assert!(!check_beat(&db, "s2", Some(&creator), Some(&game), None, None).unwrap().outdated);
        log_server(&db, "s1", Some(&host), Some(&game), "Fun", "Obby", 3);
        shut_down(&db, "s1", "spam", 1).unwrap();
        let gone = check_beat(&db, "s1", Some(&host), Some(&game), Some(3), Some(true));
        assert_eq!(gone.err().map(|e| e.0), Some(StatusCode::GONE));
    }

    #[test]
    fn standing_comes_from_settled_players_and_reports_pull_it_down() {
        let db = crate::open_db(None).unwrap();
        let good = account(&db, 1, "good", 30);
        let spam = account(&db, 2, "spam", 30);
        let players: Vec<String> = (10..20).map(|i| account(&db, i, &format!("p{i}"), 60)).collect();
        let alts: Vec<String> = (30..60).map(|i| account(&db, i, &format!("alt{i}"), 0)).collect();
        let now = now();
        for p in &players {
            db.execute(
                "INSERT INTO host_play (host_id, player_id, seconds, last) VALUES (?1, ?2, 3600, ?3)",
                params![good, p, now],
            )
            .unwrap();
        }
        for a in &alts {
            db.execute(
                "INSERT INTO host_play (host_id, player_id, seconds, last) VALUES (?1, ?2, 72000, ?3)",
                params![spam, a, now],
            )
            .unwrap();
        }
        rank(&db);
        let (g, s) = (standing(&db, &good), standing(&db, &spam));
        assert!(g > s * 2.5, "real players count for more than new accounts: {g} vs {s}");
        assert!(s < NEW_HOST, "a crowd of new accounts pulls a host down, not up: {s}");
        for p in &players[..4] {
            db.execute(
                "INSERT INTO reports (kind, target, reporter_id, reason, time, host_id) VALUES ('server', 'x', ?1, 'bad', ?2, ?3)",
                params![p, now, good],
            )
            .unwrap();
        }
        rank(&db);
        assert!(standing(&db, &good) < g);
    }
}
