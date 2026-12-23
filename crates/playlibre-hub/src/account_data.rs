//! A player's own data: a copy of everything the Hub keeps about them, and
//! closing their account.

use axum::Json;
use axum::extract::{Path as UrlPath, Query, State};
use axum::http::StatusCode;
use rusqlite::types::ValueRef;
use rusqlite::{Connection, OptionalExtension, params};
use serde::Deserialize;
use serde_json::{Map, Value};

use crate::social::now_ms;
use crate::{Db, now, owner, verify};

const CLOCK_SLACK_MS: i64 = 10 * 60 * 1000;

type Failure = (StatusCode, String);

/// The columns that hold players' ids, in every table.
pub(crate) const PERSON_COLUMNS: &[&str] = &[
    "player_id",
    "author_id",
    "creator_id",
    "owner_id",
    "leader_id",
    "host_id",
    "account_id",
    "granted_by",
    "from_id",
    "to_id",
    "buyer_id",
    "seller_id",
    "payer_id",
    "payee_id",
    "reporter_id",
    "blocked_id",
    "moderator_id",
    "reserved_by",
    "old_id",
    "new_id",
    "uploader_id",
];

const SECRET_COLUMNS: &[(&str, &str)] = &[
    ("passwords", "salt"),
    ("passwords", "login_id"),
    ("passwords", "sealed"),
    ("two_step", "secret"),
    ("recovery_codes", "hash"),
    ("resets", "code"),
    ("emails", "code"),
    ("family", "code"),
    ("family", "pin"),
    ("sessions", "session_id"),
    ("games", "secret"),
    ("servers", "secret"),
    ("flagged_images", "data"),
];

const SKIP_TABLES: &[&str] = &["sqlite_sequence", "seal_check", "mod_log", "flagged_images"];

pub fn my_data_message(player_id: &str, time: i64) -> Vec<u8> {
    format!("playlibre my data\n{player_id}\n{time}").into_bytes()
}

pub fn delete_message(player_id: &str, time: i64) -> Vec<u8> {
    format!("playlibre delete account\n{player_id}\n{time}").into_bytes()
}

fn json_of(db: &Connection, value: ValueRef) -> Value {
    match value {
        ValueRef::Null => Value::Null,
        ValueRef::Integer(i) => Value::from(i),
        ValueRef::Real(f) => Value::from(f),
        ValueRef::Text(t) => {
            let text = String::from_utf8_lossy(t).into_owned();
            if text.starts_with("enc1:") {
                db.query_row("SELECT unseal(?1)", params![text], |r| r.get::<_, String>(0))
                    .map_or(Value::Null, Value::from)
            } else {
                Value::from(text)
            }
        }
        ValueRef::Blob(b) => Value::from(format!("({} bytes)", b.len())),
    }
}

pub fn export(db: &Connection, player_id: &str) -> rusqlite::Result<Value> {
    let tables: Vec<String> = db
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")?
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    let mut out = Map::new();
    for table in tables {
        if SKIP_TABLES.contains(&table.as_str()) {
            continue;
        }
        let columns: Vec<String> = db
            .prepare(&format!("PRAGMA table_info(\"{table}\")"))?
            .query_map([], |r| r.get(1))?
            .collect::<Result<_, _>>()?;
        let keys: Vec<&String> = columns.iter().filter(|c| PERSON_COLUMNS.contains(&c.as_str())).collect();
        if keys.is_empty() {
            continue;
        }
        let shown: Vec<&String> =
            columns.iter().filter(|c| !SECRET_COLUMNS.contains(&(table.as_str(), c.as_str()))).collect();
        let sql = format!(
            "SELECT {} FROM \"{table}\" WHERE {}",
            shown.iter().map(|c| format!("\"{c}\"")).collect::<Vec<_>>().join(", "),
            keys.iter().map(|c| format!("\"{c}\" = ?1")).collect::<Vec<_>>().join(" OR ")
        );
        let mut statement = db.prepare(&sql)?;
        let mut rows = statement.query(params![player_id])?;
        let mut list = Vec::new();
        while let Some(row) = rows.next()? {
            let mut object = Map::new();
            for (i, column) in shown.iter().enumerate() {
                object.insert((*column).clone(), json_of(db, row.get_ref(i)?));
            }
            list.push(Value::Object(object));
        }
        if !list.is_empty() {
            out.insert(table, Value::Array(list));
        }
    }
    Ok(Value::Object(out))
}

fn ids(db: &Connection, sql: &str, player_id: &str) -> Vec<String> {
    let Ok(mut s) = db.prepare(sql) else { return Vec::new() };
    s.query_map(params![player_id], |r| r.get::<_, String>(0))
        .map(|rows| rows.filter_map(Result::ok).collect())
        .unwrap_or_default()
}

pub fn delete_account(db: &Connection, player_id: &str) -> Result<(), String> {
    if owner::is_owner(db, player_id) {
        return Err("an owner can't close their account; remove them as one first".into());
    }
    let name: Option<String> = db
        .query_row("SELECT name FROM accounts WHERE player_id = ?1", params![player_id], |r| r.get(0))
        .optional()
        .map_err(|e| e.to_string())?;
    if name.is_none() {
        return Err("there is no such account".into());
    }
    for game in ids(db, "SELECT game_id FROM games WHERE author_id = ?1", player_id) {
        let _ = crate::take_down(db, "game", &game);
    }
    for group in ids(
        db,
        "SELECT CAST(group_id AS TEXT) FROM group_members WHERE player_id = ?1 AND role = 2",
        player_id,
    ) {
        let _ = crate::groups::owner_left(db, &group, player_id);
    }
    for item in ids(
        db,
        "SELECT item_id FROM items i WHERE creator_id = ?1
         AND NOT EXISTS (SELECT 1 FROM owned o WHERE o.item_id = i.item_id AND o.player_id <> ?1)",
        player_id,
    ) {
        let _ = crate::take_down(db, "item", &item);
    }
    for asset in ids(db, "SELECT asset_id FROM market WHERE creator_id = ?1 AND installs = 0", player_id) {
        let _ = crate::market::take_down(db, &asset);
    }
    let _ = crate::parties::leave(db, player_id);
    let by_player = [
        "accounts",
        "avatar_pictures",
        "earned",
        "emails",
        "family",
        "follows",
        "game_comments",
        "game_favorites",
        "game_votes",
        "group_members",
        "group_pending",
        "group_posts",
        "hat_makers",
        "muted",
        "notifications",
        "owned",
        "party_invites",
        "party_members",
        "passwords",
        "played",
        "playtime",
        "presence",
        "rating_clock",
        "recovery_codes",
        "resets",
        "sessions",
        "sign_ins",
        "signed",
        "two_step",
        "verified",
        "wallet_clock",
        "wallets",
        "web_presence",
        "warnings",
        "appeals",
    ];
    for table in by_player {
        let _ = db.execute(&format!("DELETE FROM {table} WHERE player_id = ?1"), params![player_id]);
    }
    let others = [
        "DELETE FROM follows WHERE kind = 'creator' AND target = ?1",
        "DELETE FROM blocks WHERE blocked_id = ?1 OR player_id = ?1",
        "DELETE FROM friends WHERE from_id = ?1 OR to_id = ?1",
        "DELETE FROM messages WHERE from_id = ?1 OR to_id = ?1",
        "DELETE FROM trades WHERE from_id = ?1 OR to_id = ?1",
        "DELETE FROM party_invites WHERE from_id = ?1",
        "DELETE FROM serials WHERE owner_id = ?1",
        "DELETE FROM private_servers WHERE owner_id = ?1",
        "DELETE FROM resale WHERE seller_id = ?1",
        "DELETE FROM servers WHERE host_id = ?1 OR account_id = ?1",
        "DELETE FROM host_grants WHERE host_id = ?1",
        "DELETE FROM host_keys WHERE host_id = ?1",
        "DELETE FROM host_play WHERE host_id = ?1 OR player_id = ?1",
        "DELETE FROM host_rank WHERE host_id = ?1",
        "DELETE FROM host_terms WHERE host_id = ?1",
        "DELETE FROM reports WHERE reporter_id = ?1",
        "DELETE FROM moved WHERE old_id = ?1 OR new_id = ?1",
        "UPDATE market SET creator_id = '' WHERE creator_id = ?1",
        "UPDATE items SET creator_id = '' WHERE creator_id = ?1",
        "UPDATE library SET creator_id = '', listed = 0 WHERE creator_id = ?1",
    ];
    for sql in others {
        let _ = db.execute(sql, params![player_id]);
    }
    if let Some(name) = name {
        let _ = db.execute(
            "INSERT OR REPLACE INTO released_names (name, player_id, released) VALUES (?1, ?2, ?3)",
            params![name, player_id, now()],
        );
    }
    Ok(())
}

fn check(player_id: &str, message: &[u8], signature: &str, time: i64) -> Result<(), Failure> {
    if !verify(player_id, message, signature) {
        return Err((StatusCode::FORBIDDEN, "only you can do this".into()));
    }
    if (time - now_ms()).abs() > CLOCK_SLACK_MS {
        return Err((StatusCode::BAD_REQUEST, "this computer's clock is too far off".into()));
    }
    Ok(())
}

#[derive(Debug, Deserialize)]
pub(crate) struct SignedQuery {
    time: i64,
    signature: String,
}

pub(crate) async fn my_data(
    State(db): State<Db>,
    UrlPath(id): UrlPath<String>,
    Query(q): Query<SignedQuery>,
) -> Result<Json<Value>, Failure> {
    check(&id, &my_data_message(&id, q.time), &q.signature, q.time)?;
    let db = db.lock().unwrap();
    export(&db, &id).map(Json).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
}

#[derive(Debug, Clone, serde::Serialize, Deserialize)]
pub struct CloseAccount {
    pub player_id: String,
    pub time: i64,
    pub signature: String,
}

pub(crate) async fn close(
    State(db): State<Db>,
    State(mail): State<std::sync::Arc<crate::Mail>>,
    Json(c): Json<CloseAccount>,
) -> Result<StatusCode, Failure> {
    check(&c.player_id, &delete_message(&c.player_id, c.time), &c.signature, c.time)?;
    let db = db.lock().unwrap();
    let email = crate::email::email_of(&db, &c.player_id).filter(|(_, proved)| *proved);
    delete_account(&db, &c.player_id).map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    if let Some((email, _)) = email {
        crate::security::notify_to(
            &mail,
            &email,
            "closed",
            "Your PlayLibre account was closed",
            "Your PlayLibre account and its data were deleted.",
        );
    }
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn export_and_delete() {
        let db = crate::open_db(None).unwrap();
        db.execute(
            "INSERT INTO accounts (player_id, name, about, look, signed_at, created, number)
             VALUES ('ann', 'Ann', 'hi', '{}', 0, 0, 1)",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT INTO emails (player_id, email, verified, code, code_until, tries, sent_at)
             VALUES ('ann', seal('ann@example.com'), 1, 'x', 0, 0, 0)",
            [],
        )
        .unwrap();
        db.execute("INSERT INTO friends (from_id, to_id, accepted, since) VALUES ('bob', 'ann', 1, 0)", [])
            .unwrap();
        db.execute("INSERT INTO ledger (player_id, amount, reason, reference, time) VALUES ('ann', 5, 'buy', 'r', 0)", [])
            .unwrap();
        db.execute(
            "INSERT INTO library (creator_id, kind, name, about, hash, ending, size, listed, created)
             VALUES ('ann', 'image', 'Logo', '', 'h', 'png', 1, 1, 0)",
            [],
        )
        .unwrap();
        for sql in [
            "INSERT INTO follows (player_id, kind, target, time) VALUES ('bob', 'creator', 'ann', 0)",
            "INSERT INTO resale (item_id, serial, seller_id, price, time) VALUES ('hat', 1, 'ann', 5, 0)",
            "INSERT INTO host_keys (server_key, host_id, time) VALUES ('key', 'ann', 0)",
        ] {
            db.execute(sql, []).unwrap();
        }
        let data = export(&db, "ann").unwrap();
        assert_eq!(data["accounts"][0]["name"], "Ann");
        assert_eq!(data["library"][0]["name"], "Logo");
        assert_eq!(data["emails"][0]["email"], "ann@example.com");
        assert!(data["emails"][0].get("code").is_none());
        assert_eq!(data["friends"].as_array().unwrap().len(), 1);
        delete_account(&db, "ann").unwrap();
        let left = export(&db, "ann").unwrap();
        assert!(left.get("accounts").is_none());
        assert!(left.get("emails").is_none());
        assert!(left.get("friends").is_none() && left.get("resale").is_none());
        assert!(left.get("host_keys").is_none());
        assert_eq!(crate::follows::followers(&db, crate::FollowKind::Creator, "ann"), 0);
        assert!(left.get("ledger").is_some());
        assert!(left.get("library").is_none());
        let kept = crate::library::library_item(&db, 1).expect("games keep the file");
        assert!(!kept.listed && kept.creator_id.is_empty());
        let taken: i64 =
            db.query_row("SELECT COUNT(*) FROM released_names WHERE name = 'Ann'", [], |r| r.get(0)).unwrap();
        assert_eq!(taken, 1);
        assert!(delete_account(&db, "ann").is_err());
    }
}
