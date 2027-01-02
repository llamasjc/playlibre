//! Games with more than one place, and servers of their own.
//!
//! A game's start place is the place it was published with; its creator
//! can add more (a lobby and its levels, say), each with a number of its
//! own, `game.PlaceId`. `TeleportService` sends players from one place to
//! another, and to reserved servers that only the players sent there join.
//!
//! A private server is a server of a game that its owner, those they
//! invite by link, and (if the owner lets them) their friends play on,
//! away from everyone else: Play on it finds (or starts) that server and
//! only lets them in.

use axum::Json;
use axum::extract::{Extension, Path as UrlPath, Query, State};
use axum::http::{HeaderMap, StatusCode};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::failure::{Failure, bad, internal, on_time};
use crate::limits::{Caller, Limit, Limits, too_many};
use crate::social::fresh;
use crate::{Db, MAX_PLACE, fleet, hidden_sql, manage, now, verify};

/// The most places a game can have, its start place included.
pub const MAX_PLACES: usize = 20;
/// The most private servers a player can have.
pub const MAX_PRIVATE_SERVERS: i64 = 10;
/// The most players invited to one private server.
pub const MAX_MEMBERS: i64 = 50;
/// A place's or private server's name is at most this long.
const MAX_NAME: usize = 50;

pub(crate) fn create_tables(db: &Connection) -> Result<(), String> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS places (
            place_id    INTEGER PRIMARY KEY,
            game_id     TEXT NOT NULL,
            name        TEXT NOT NULL,
            place       TEXT,
            version     INTEGER NOT NULL,
            updated     INTEGER NOT NULL,
            start       INTEGER NOT NULL DEFAULT 0
        );
        CREATE INDEX IF NOT EXISTS places_game ON places(game_id);
        CREATE TABLE IF NOT EXISTS private_servers (
            code        TEXT PRIMARY KEY,
            game_id     TEXT NOT NULL,
            owner_id    TEXT NOT NULL,
            name        TEXT NOT NULL,
            created     INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS private_servers_owner ON private_servers(owner_id);
        CREATE TABLE IF NOT EXISTS private_members (
            code        TEXT NOT NULL,
            player_id   TEXT NOT NULL,
            joined      INTEGER NOT NULL,
            PRIMARY KEY (code, player_id)
        );
        CREATE INDEX IF NOT EXISTS private_members_player ON private_members(player_id);
        CREATE TABLE IF NOT EXISTS reserved_servers (
            code        TEXT PRIMARY KEY,
            game_id     TEXT NOT NULL,
            reserved_by TEXT NOT NULL,
            used        INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS reserved_servers_used ON reserved_servers(used);
        -- Every game has its start place: the place it was published with.
        INSERT INTO places (game_id, name, place, version, updated, start)
            SELECT g.game_id, 'Start', NULL, 1, g.created, 1 FROM games g
            WHERE NOT EXISTS (SELECT 1 FROM places p WHERE p.game_id = g.game_id AND p.start = 1);
        CREATE TRIGGER IF NOT EXISTS games_start_place AFTER INSERT ON games
            WHEN NOT EXISTS (SELECT 1 FROM places p WHERE p.game_id = NEW.game_id AND p.start = 1)
        BEGIN
            INSERT INTO places (game_id, name, place, version, updated, start)
                VALUES (NEW.game_id, 'Start', NULL, 1, NEW.created, 1);
        END;",
    )
    .map_err(|e| format!("could not set up places: {e}"))?;
    let _ = db.execute("ALTER TABLE private_servers ADD COLUMN invite TEXT", []);
    let _ = db.execute("ALTER TABLE private_servers ADD COLUMN friends INTEGER NOT NULL DEFAULT 1", []);
    db.execute_batch("CREATE UNIQUE INDEX IF NOT EXISTS private_servers_invite ON private_servers(invite)")
        .map_err(|e| format!("could not set up places: {e}"))
}

/// One of a game's places.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlaceInfo {
    /// `game.PlaceId` in its scripts.
    pub place_id: i64,
    pub game_id: String,
    pub name: String,
    /// The place the game starts in (the one it was published with).
    pub start: bool,
    pub version: u32,
    pub size: u64,
}

fn place_row(r: &rusqlite::Row) -> rusqlite::Result<PlaceInfo> {
    Ok(PlaceInfo {
        place_id: r.get(0)?,
        game_id: r.get(1)?,
        name: r.get(2)?,
        start: r.get(3)?,
        version: r.get::<_, i64>(4)? as u32,
        size: r.get::<_, i64>(5)? as u64,
    })
}

const PLACE_COLUMNS: &str =
    "p.place_id, p.game_id, p.name, p.start, CASE WHEN p.start = 1 THEN g.version ELSE p.version END,
    LENGTH(COALESCE(p.place, g.place))";

pub fn places(db: &Connection, game_id: &str) -> Vec<PlaceInfo> {
    db.prepare(&format!(
        "SELECT {PLACE_COLUMNS} FROM places p JOIN games g ON g.game_id = p.game_id
         WHERE p.game_id = ?1 ORDER BY p.start DESC, p.place_id"
    ))
    .and_then(|mut s| {
        s.query_map(params![game_id], place_row).map(|rows| rows.filter_map(Result::ok).collect())
    })
    .unwrap_or_default()
}

pub fn place(db: &Connection, place_id: i64) -> Option<PlaceInfo> {
    db.query_row(
        &format!(
            "SELECT {PLACE_COLUMNS} FROM places p JOIN games g ON g.game_id = p.game_id WHERE p.place_id = ?1"
        ),
        params![place_id],
        place_row,
    )
    .optional()
    .ok()
    .flatten()
}

/// The start place's number of a game.
pub fn start_place(db: &Connection, game_id: &str) -> Option<i64> {
    db.query_row("SELECT place_id FROM places WHERE game_id = ?1 AND start = 1", params![game_id], |r| {
        r.get(0)
    })
    .optional()
    .ok()
    .flatten()
}

/// What a creator sends to `POST /games/{id}/places`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlaceChange {
    pub player_id: String,
    pub time: i64,
    /// The place to change; 0 adds a new one.
    #[serde(default)]
    pub place_id: i64,
    #[serde(default)]
    pub name: String,
    /// The saved place; `None` removes the place (or, for the start place,
    /// only renames it).
    #[serde(default)]
    pub place: Option<String>,
    pub signature: String,
}

pub fn place_message(player_id: &str, game_id: &str, c: &PlaceChange) -> Vec<u8> {
    let what = c.place.as_ref().map_or_else(
        || "remove".to_owned(),
        |p| data_encoding::HEXLOWER.encode(&Sha256::digest(p.as_bytes())),
    );
    format!("playlibre place\n{player_id}\n{game_id}\n{}\n{}\n{}\n{what}", c.time, c.place_id, c.name)
        .into_bytes()
}

pub(crate) async fn change_place(
    State(db): State<Db>,
    UrlPath(game_id): UrlPath<String>,
    Json(c): Json<PlaceChange>,
) -> Result<Json<Vec<PlaceInfo>>, Failure> {
    if !verify(&c.player_id, &place_message(&c.player_id, &game_id, &c), &c.signature) {
        return Err((StatusCode::FORBIDDEN, "the signature does not match".into()));
    }
    let name = c.name.trim();
    if name.is_empty() || name.chars().count() > MAX_NAME {
        return Err(bad(format!("a place needs a name of up to {MAX_NAME} characters")));
    }
    if crate::filter::clean(name).as_deref() != Some(name) {
        return Err(bad("pick a friendlier name"));
    }
    if c.place.as_ref().is_some_and(|p| p.len() > MAX_PLACE) {
        return Err(bad("that place is too big to publish here"));
    }
    let db = db.lock().unwrap();
    manage::owned(&db, &game_id, &c.player_id)?;
    fresh(&db, &c.player_id, &format!("place {game_id}"), c.time)?;
    let now = now();
    if c.place_id == 0 {
        let Some(text) = &c.place else { return Err(bad("a new place needs its saved place")) };
        if places(&db, &game_id).len() >= MAX_PLACES {
            return Err(bad(format!("a game can have up to {MAX_PLACES} places")));
        }
        db.execute(
            "INSERT INTO places (game_id, name, place, version, updated, start) VALUES (?1, ?2, ?3, 1, ?4, 0)",
            params![game_id, name, text, now],
        )
        .map_err(internal)?;
    } else {
        let found = place(&db, c.place_id).filter(|p| p.game_id == game_id);
        let Some(found) = found else {
            return Err((StatusCode::NOT_FOUND, "that game has no such place".into()));
        };
        match (&c.place, found.start) {
            (_, true) => {
                // The start place changes by publishing the game.
                db.execute("UPDATE places SET name = ?2 WHERE place_id = ?1", params![c.place_id, name])
            }
            (Some(text), false) => db.execute(
                "UPDATE places SET name = ?2, place = ?3, version = version + 1, updated = ?4 WHERE place_id = ?1",
                params![c.place_id, name, text, now],
            ),
            (None, false) => db.execute("DELETE FROM places WHERE place_id = ?1", params![c.place_id]),
        }
        .map_err(internal)?;
    }
    Ok(Json(places(&db, &game_id)))
}

pub(crate) async fn list_places(
    State(db): State<Db>,
    UrlPath(game_id): UrlPath<String>,
) -> Result<Json<Vec<PlaceInfo>>, Failure> {
    let db = db.lock().unwrap();
    let listed = db
        .query_row(
            &format!("SELECT 1 FROM games WHERE game_id = ?1 AND NOT {}", hidden_sql("game", "game_id")),
            params![game_id],
            |_| Ok(()),
        )
        .optional()
        .map_err(internal)?;
    if listed.is_none() {
        return Err((StatusCode::NOT_FOUND, "there is no published game with that id".into()));
    }
    Ok(Json(places(&db, &game_id)))
}

pub(crate) async fn place_info(
    State(db): State<Db>,
    UrlPath(place_id): UrlPath<i64>,
) -> Result<Json<PlaceInfo>, Failure> {
    place(&db.lock().unwrap(), place_id)
        .map(Json)
        .ok_or((StatusCode::NOT_FOUND, "there is no place with that number".into()))
}

/// What a download of a place other than the start place is signed for
/// (see [`crate::DownloadProof`]).
pub fn place_download_id(place_id: i64) -> String {
    format!("place:{place_id}")
}

/// A place's saved place, for the game's creator and the Hub's servers.
pub(crate) async fn download_place(
    State(db): State<Db>,
    State(limits): State<std::sync::Arc<Limits>>,
    Extension(caller): Extension<Caller>,
    UrlPath(place_id): UrlPath<i64>,
    headers: HeaderMap,
) -> Result<String, Failure> {
    let db = db.lock().unwrap();
    let found: Option<(String, String, Option<String>)> = db
        .query_row(
            &format!(
                "SELECT p.game_id, COALESCE(p.place, g.place), g.author_id FROM places p
                 JOIN games g ON g.game_id = p.game_id
                 WHERE p.place_id = ?1 AND g.private = 0 AND NOT {}",
                hidden_sql("game", "g.game_id")
            ),
            params![place_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(internal)?;
    let Some((game_id, text, author_id)) = found else {
        return Err((StatusCode::NOT_FOUND, "there is no place with that number".into()));
    };
    let trusted = crate::download_signer(&headers, &place_download_id(place_id)).is_some_and(|signer| {
        author_id.as_deref() == Some(signer.as_str())
            || fleet::runs(&db, &signer, &game_id)
            || crate::groups::may_edit(&db, &game_id, &signer)
    });
    if !trusted {
        if !limits.take_logged(Limit::Download, &caller.0) {
            return Err(too_many("games downloaded"));
        }
        return Err((
            StatusCode::FORBIDDEN,
            "only its creator and the Hub's servers get a game's places".into(),
        ));
    }
    Ok(text)
}

// ---------------------------------------------------------------------------
// Private servers
// ---------------------------------------------------------------------------

/// A private server: its owner, those they invited, and their friends if
/// the owner lets them play on it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrivateServer {
    /// What Play sends to join it (see [`crate::PlayRequest::access_code`]).
    pub code: String,
    pub game_id: String,
    pub game: String,
    pub owner_id: String,
    pub owner: String,
    pub name: String,
    /// Players on it now.
    #[serde(default)]
    pub players: u32,
    /// Whether the owner's friends may play on it without an invite.
    #[serde(default = "yes")]
    pub friends: bool,
    /// Its invite, which a player joins it with; only its owner sees it,
    /// and it is empty when the owner turned the link off.
    #[serde(default)]
    pub invite: String,
    /// Those who joined by invite; only its owner sees them.
    #[serde(default)]
    pub members: Vec<PrivateMember>,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrivateMember {
    pub player_id: String,
    pub name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PrivateAction {
    Create,
    Remove,
    /// A new invite link; the old one stops working.
    Link,
    /// No invite link.
    Unlink,
    FriendsOn,
    FriendsOff,
    /// Joins by invite: `code` is the invite.
    Join,
    Leave,
    /// Removes an invited player: `name` is their id.
    Kick,
}

/// What a player sends to `POST /private-servers`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrivateServerChange {
    pub player_id: String,
    pub action: PrivateAction,
    /// The game, to make one.
    #[serde(default)]
    pub game_id: String,
    #[serde(default)]
    pub name: String,
    /// The server, to change it; the invite, to join it.
    #[serde(default)]
    pub code: String,
    pub time: i64,
    pub signature: String,
}

pub fn private_server_message(c: &PrivateServerChange) -> Vec<u8> {
    let action = match c.action {
        PrivateAction::Create => "create",
        PrivateAction::Remove => "remove",
        PrivateAction::Link => "link",
        PrivateAction::Unlink => "unlink",
        PrivateAction::FriendsOn => "friends-on",
        PrivateAction::FriendsOff => "friends-off",
        PrivateAction::Join => "join",
        PrivateAction::Leave => "leave",
        PrivateAction::Kick => "kick",
    };
    format!(
        "playlibre private server\n{}\n{action}\n{}\n{}\n{}\n{}",
        c.player_id, c.game_id, c.name, c.code, c.time
    )
    .into_bytes()
}

/// What a game's server sends to `POST /reserve` for a code from
/// `TeleportService:ReserveServer`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReserveRequest {
    pub server_id: String,
    pub game_id: String,
    pub code: String,
    pub signature: String,
}

pub fn reserve_message(server_id: &str, game_id: &str, code: &str) -> Vec<u8> {
    format!("playlibre reserve\n{server_id}\n{game_id}\n{code}").into_bytes()
}

/// A reserved server's code is forgotten once nobody has used it for this long.
const RESERVED_FOR_SECS: i64 = 30 * 24 * 60 * 60;

/// The most reserved servers a game keeps.
const MAX_RESERVED: i64 = 10_000;

pub(crate) async fn reserve_server(
    State(db): State<Db>,
    Json(r): Json<ReserveRequest>,
) -> Result<StatusCode, Failure> {
    if !verify(&r.server_id, &reserve_message(&r.server_id, &r.game_id, &r.code), &r.signature) {
        return Err((StatusCode::FORBIDDEN, "the signature does not match".into()));
    }
    if !(8..=64).contains(&r.code.len()) || !r.code.chars().all(|c| c.is_ascii_alphanumeric()) {
        return Err(bad("a server's code is 8 to 64 letters and digits"));
    }
    let db = db.lock().unwrap();
    if !crate::data::trusted(&db, &r.server_id, &r.game_id) {
        return Err((StatusCode::FORBIDDEN, "only the game's own servers reserve servers".into()));
    }
    let now = now();
    db.execute("DELETE FROM reserved_servers WHERE used < ?1", params![now - RESERVED_FOR_SECS])
        .map_err(internal)?;
    if private_owner(&db, &r.code).is_some() {
        return Err((StatusCode::CONFLICT, "that code is taken".into()));
    }
    match reserved_game(&db, &r.code) {
        Some(game) if game == r.game_id => return Ok(StatusCode::NO_CONTENT),
        Some(_) => return Err((StatusCode::CONFLICT, "that code is taken".into())),
        None => {}
    }
    let count: i64 = db
        .query_row("SELECT COUNT(*) FROM reserved_servers WHERE game_id = ?1", params![r.game_id], |r| {
            r.get(0)
        })
        .map_err(internal)?;
    if count >= MAX_RESERVED {
        db.execute(
            "DELETE FROM reserved_servers WHERE code IN
                (SELECT code FROM reserved_servers WHERE game_id = ?1 ORDER BY used LIMIT ?2)",
            params![r.game_id, count - MAX_RESERVED + 1],
        )
        .map_err(internal)?;
    }
    db.execute(
        "INSERT INTO reserved_servers (code, game_id, reserved_by, used) VALUES (?1, ?2, ?3, ?4)",
        params![r.code, r.game_id, r.server_id, now],
    )
    .map_err(internal)?;
    Ok(StatusCode::NO_CONTENT)
}

/// The game a reserved server's code is for.
pub(crate) fn reserved_game(db: &Connection, code: &str) -> Option<String> {
    db.query_row("SELECT game_id FROM reserved_servers WHERE code = ?1", params![code], |r| r.get(0))
        .optional()
        .ok()
        .flatten()
}

pub(crate) fn reserved_used(db: &Connection, code: &str) {
    let _ = db.execute("UPDATE reserved_servers SET used = ?2 WHERE code = ?1", params![code, now()]);
}

pub fn private_servers_message(player_id: &str, time: i64) -> Vec<u8> {
    format!("playlibre private servers\n{player_id}\n{time}").into_bytes()
}

/// The owner of a private server, if `code` names one.
pub(crate) fn private_owner(db: &Connection, code: &str) -> Option<(String, String)> {
    db.query_row("SELECT game_id, owner_id FROM private_servers WHERE code = ?1", params![code], |r| {
        Ok((r.get(0)?, r.get(1)?))
    })
    .optional()
    .ok()
    .flatten()
}

/// Whether `player_id` (who proved who they are, or `None`) may play on
/// the server `code`: anyone with a reserved server's code, but only the
/// owner, those they invited, and their friends if they let them on a
/// private server.
pub(crate) fn may_join(db: &Connection, code: &str, player_id: Option<&str>) -> bool {
    match private_owner(db, code) {
        None => true,
        Some((_, owner)) => {
            player_id.is_some_and(|me| {
                me == owner
                    || (!crate::messages::blocked(db, me, &owner)
                        && (is_member(db, code, me)
                            || (friends_allowed(db, code) && crate::family::are_friends(db, me, &owner))))
            }) && !crate::owner::is_banned(db, &owner)
        }
    }
}

fn is_member(db: &Connection, code: &str, player_id: &str) -> bool {
    db.query_row(
        "SELECT 1 FROM private_members WHERE code = ?1 AND player_id = ?2",
        params![code, player_id],
        |_| Ok(()),
    )
    .optional()
    .ok()
    .flatten()
    .is_some()
}

fn friends_allowed(db: &Connection, code: &str) -> bool {
    db.query_row("SELECT friends FROM private_servers WHERE code = ?1", params![code], |r| r.get(0))
        .unwrap_or(false)
}

/// Whether `player_id` may be told where `server_id` is. A server of its own
/// is only shown to those who may join it as a private server.
pub(crate) fn may_see(db: &Connection, server_id: &str, player_id: &str) -> bool {
    let target: Option<String> = db
        .query_row("SELECT game_id FROM fleet WHERE server_id = ?1", params![server_id], |r| r.get(0))
        .optional()
        .ok()
        .flatten();
    match target.as_deref().and_then(|t| t.split_once('@')) {
        None => true,
        Some((_, code)) => private_owner(db, code).is_some() && may_join(db, code, Some(player_id)),
    }
}

fn private_list(db: &Connection, player_id: &str) -> Vec<PrivateServer> {
    let mut list: Vec<PrivateServer> = db
        .prepare(&format!(
            "SELECT ps.code, ps.game_id, g.title, ps.owner_id, COALESCE(a.name, 'Someone'), ps.name,
             (SELECT COALESCE(SUM(s.players), 0) FROM fleet f JOIN servers s ON s.server_id = f.server_id
              WHERE f.game_id LIKE ps.game_id || '%@' || ps.code),
             ps.friends, CASE WHEN ps.owner_id = ?1 THEN COALESCE(ps.invite, '') ELSE '' END
         FROM private_servers ps JOIN games g ON g.game_id = ps.game_id
         LEFT JOIN accounts a ON a.player_id = ps.owner_id
         WHERE (ps.owner_id = ?1
                OR EXISTS (SELECT 1 FROM private_members m WHERE m.code = ps.code AND m.player_id = ?1)
                OR (ps.friends = 1 AND EXISTS (SELECT 1 FROM friends f WHERE f.accepted = 1
                AND ((f.from_id = ?1 AND f.to_id = ps.owner_id) OR (f.to_id = ?1 AND f.from_id = ps.owner_id)))))
           AND NOT {}
         ORDER BY ps.owner_id = ?1 DESC, ps.created DESC LIMIT 100",
            hidden_sql("game", "g.game_id")
        ))
        .and_then(|mut s| {
            s.query_map(params![player_id], |r| {
                Ok(PrivateServer {
                    code: r.get(0)?,
                    game_id: r.get(1)?,
                    game: r.get(2)?,
                    owner_id: r.get(3)?,
                    owner: r.get(4)?,
                    name: r.get(5)?,
                    players: r.get::<_, i64>(6)? as u32,
                    friends: r.get(7)?,
                    invite: r.get(8)?,
                    members: Vec::new(),
                })
            })
            .map(|rows| rows.filter_map(Result::ok).collect())
        })
        .unwrap_or_default();
    for server in list.iter_mut().filter(|s| s.owner_id == player_id) {
        server.members = members(db, &server.code);
    }
    list
}

fn members(db: &Connection, code: &str) -> Vec<PrivateMember> {
    db.prepare(
        "SELECT m.player_id, COALESCE(a.name, 'Someone') FROM private_members m
         LEFT JOIN accounts a ON a.player_id = m.player_id
         WHERE m.code = ?1 ORDER BY m.joined",
    )
    .and_then(|mut s| {
        s.query_map(params![code], |r| Ok(PrivateMember { player_id: r.get(0)?, name: r.get(1)? }))
            .map(|rows| rows.filter_map(Result::ok).collect())
    })
    .unwrap_or_default()
}

fn owned(db: &Connection, code: &str, owner_id: &str, change: &str) -> Result<(), Failure> {
    let changed = db
        .execute(
            &format!("UPDATE private_servers SET {change} WHERE code = ?1 AND owner_id = ?2"),
            params![code, owner_id],
        )
        .map_err(internal)?;
    if changed == 0 {
        return Err((StatusCode::NOT_FOUND, "you have no private server like that".into()));
    }
    Ok(())
}

fn signed_up(db: &Connection, player_id: &str) -> Result<bool, Failure> {
    Ok(db
        .query_row("SELECT 1 FROM accounts WHERE player_id = ?1", params![player_id], |_| Ok(()))
        .optional()
        .map_err(internal)?
        .is_some())
}

pub(crate) async fn change_private_server(
    State(db): State<Db>,
    Json(c): Json<PrivateServerChange>,
) -> Result<Json<Vec<PrivateServer>>, Failure> {
    if !verify(&c.player_id, &private_server_message(&c), &c.signature) {
        return Err((StatusCode::FORBIDDEN, "the signature does not match".into()));
    }
    let db = db.lock().unwrap();
    fresh(&db, &c.player_id, "private server", c.time)?;
    match c.action {
        PrivateAction::Create => {
            let name = c.name.trim();
            if name.is_empty() || name.chars().count() > MAX_NAME {
                return Err(bad(format!("a private server needs a name of up to {MAX_NAME} characters")));
            }
            if crate::filter::clean(name).as_deref() != Some(name) {
                return Err(bad("pick a friendlier name"));
            }
            let playable = db
                .query_row(
                    &format!(
                        "SELECT 1 FROM games WHERE game_id = ?1 AND private = 0 AND NOT {}",
                        hidden_sql("game", "game_id")
                    ),
                    params![c.game_id],
                    |_| Ok(()),
                )
                .optional()
                .map_err(internal)?;
            if playable.is_none() {
                return Err((StatusCode::NOT_FOUND, "there is no published game with that id".into()));
            }
            if !signed_up(&db, &c.player_id)? {
                return Err((StatusCode::FORBIDDEN, "make an account to have private servers".into()));
            }
            let count: i64 = db
                .query_row(
                    "SELECT COUNT(*) FROM private_servers WHERE owner_id = ?1",
                    params![c.player_id],
                    |r| r.get(0),
                )
                .map_err(internal)?;
            if count >= MAX_PRIVATE_SERVERS {
                return Err(bad(format!("you can have up to {MAX_PRIVATE_SERVERS} private servers")));
            }
            db.execute(
                "INSERT INTO private_servers (code, game_id, owner_id, name, created, invite, friends)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 1)",
                params![crate::random_id(15), c.game_id, c.player_id, name, now(), crate::random_id(15)],
            )
            .map_err(internal)?;
        }
        PrivateAction::Remove => {
            let removed = db
                .execute(
                    "DELETE FROM private_servers WHERE code = ?1 AND owner_id = ?2",
                    params![c.code, c.player_id],
                )
                .map_err(internal)?;
            if removed == 0 {
                return Err((StatusCode::NOT_FOUND, "you have no private server like that".into()));
            }
            db.execute("DELETE FROM private_members WHERE code = ?1", params![c.code]).map_err(internal)?;
        }
        PrivateAction::Link => {
            owned(&db, &c.code, &c.player_id, &format!("invite = '{}'", crate::random_id(15)))?;
        }
        PrivateAction::Unlink => {
            owned(&db, &c.code, &c.player_id, "invite = NULL")?;
        }
        PrivateAction::FriendsOn => {
            owned(&db, &c.code, &c.player_id, "friends = 1")?;
        }
        PrivateAction::FriendsOff => {
            owned(&db, &c.code, &c.player_id, "friends = 0")?;
        }
        PrivateAction::Join => {
            let found: Option<(String, String)> = db
                .query_row(
                    &format!(
                        "SELECT ps.code, ps.owner_id FROM private_servers ps JOIN games g ON g.game_id = ps.game_id
                         WHERE ps.invite = ?1 AND g.private = 0 AND NOT {}",
                        hidden_sql("game", "g.game_id")
                    ),
                    params![c.code],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .map_err(internal)?;
            let Some((code, owner)) = found else {
                return Err((StatusCode::NOT_FOUND, "that invite doesn't work any more".into()));
            };
            if !signed_up(&db, &c.player_id)? {
                return Err((StatusCode::FORBIDDEN, "make an account to join private servers".into()));
            }
            if owner != c.player_id {
                if crate::messages::blocked(&db, &c.player_id, &owner) || crate::owner::is_banned(&db, &owner)
                {
                    return Err((StatusCode::FORBIDDEN, "you can't join that private server".into()));
                }
                let count: i64 = db
                    .query_row("SELECT COUNT(*) FROM private_members WHERE code = ?1", params![code], |r| {
                        r.get(0)
                    })
                    .map_err(internal)?;
                if count >= MAX_MEMBERS && !is_member(&db, &code, &c.player_id) {
                    return Err(bad(format!("a private server has room for {MAX_MEMBERS} invited players")));
                }
                db.execute(
                    "INSERT OR IGNORE INTO private_members (code, player_id, joined) VALUES (?1, ?2, ?3)",
                    params![code, c.player_id, now()],
                )
                .map_err(internal)?;
            }
        }
        PrivateAction::Leave => {
            db.execute(
                "DELETE FROM private_members WHERE code = ?1 AND player_id = ?2",
                params![c.code, c.player_id],
            )
            .map_err(internal)?;
        }
        PrivateAction::Kick => {
            if private_owner(&db, &c.code).is_none_or(|(_, owner)| owner != c.player_id) {
                return Err((StatusCode::NOT_FOUND, "you have no private server like that".into()));
            }
            db.execute(
                "DELETE FROM private_members WHERE code = ?1 AND player_id = ?2",
                params![c.code, c.name],
            )
            .map_err(internal)?;
        }
    }
    Ok(Json(private_list(&db, &c.player_id)))
}

#[derive(Debug, Deserialize)]
pub(crate) struct SignedQuery {
    time: i64,
    signature: String,
}

pub(crate) async fn list_private_servers(
    State(db): State<Db>,
    UrlPath(player_id): UrlPath<String>,
    Query(q): Query<SignedQuery>,
) -> Result<Json<Vec<PrivateServer>>, Failure> {
    if !verify(&player_id, &private_servers_message(&player_id, q.time), &q.signature) {
        return Err((StatusCode::FORBIDDEN, "only you can see your private servers".into()));
    }
    on_time(q.time)?;
    Ok(Json(private_list(&db.lock().unwrap(), &player_id)))
}

/// Forgets a removed game's extra places and private servers.
pub(crate) fn forget(db: &Connection, game_id: &str) {
    let _ = db.execute("DELETE FROM places WHERE game_id = ?1", params![game_id]);
    let _ = db.execute(
        "DELETE FROM private_members WHERE code IN (SELECT code FROM private_servers WHERE game_id = ?1)",
        params![game_id],
    );
    let _ = db.execute("DELETE FROM private_servers WHERE game_id = ?1", params![game_id]);
}

#[cfg(test)]
mod see_tests {
    use super::*;

    #[test]
    fn private_servers_show_only_to_those_let_in() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE fleet (server_id TEXT, game_id TEXT);
             CREATE TABLE private_servers (code TEXT, game_id TEXT, owner_id TEXT, friends INTEGER DEFAULT 1);
             CREATE TABLE private_members (code TEXT, player_id TEXT);
             CREATE TABLE friends (from_id TEXT, to_id TEXT, accepted INTEGER);
             CREATE TABLE blocks (player_id TEXT, blocked_id TEXT);
             CREATE TABLE banned (player_id TEXT);
             INSERT INTO fleet VALUES ('open', 'g'), ('private', 'g#p2@code1234'), ('reserved', 'g@other123');
             INSERT INTO private_servers VALUES ('code1234', 'g', 'ana', 1);
             INSERT INTO private_members VALUES ('code1234', 'dee');
             INSERT INTO friends VALUES ('ana', 'bo', 1), ('bo', 'cy', 1), ('cy', 'ana', 0);",
        )
        .unwrap();
        let sees = |server| ["ana", "bo", "cy", "dee"].map(|who| may_see(&db, server, who));
        assert_eq!(sees("open"), [true, true, true, true]);
        assert_eq!(sees("elsewhere"), [true, true, true, true]);
        assert_eq!(sees("private"), [true, true, false, true]);
        assert_eq!(sees("reserved"), [false, false, false, false]);
        db.execute_batch("UPDATE private_servers SET friends = 0; INSERT INTO blocks VALUES ('ana', 'dee');")
            .unwrap();
        assert_eq!(sees("private"), [true, false, false, false]);
    }
}
