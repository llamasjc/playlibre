use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};

use crate::now;

pub(crate) fn create_tables(db: &Connection) -> Result<(), String> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS review (
            kind        TEXT NOT NULL,
            target      TEXT NOT NULL,
            time        INTEGER NOT NULL,
            held        INTEGER NOT NULL,
            PRIMARY KEY (kind, target)
        );
        CREATE TABLE IF NOT EXISTS review_settings (
            id          INTEGER PRIMARY KEY CHECK (id = 0),
            first       INTEGER NOT NULL
        );
        INSERT OR IGNORE INTO review_settings (id, first) VALUES (0, 0);",
    )
    .map_err(|e| format!("could not set up the Hub database: {e}"))
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Waiting {
    pub kind: String,
    pub target: String,
    pub name: String,
    pub creator_id: Option<String>,
    pub creator: Option<String>,
    pub held: bool,
    pub secs_ago: i64,
}

pub fn first(db: &Connection) -> bool {
    db.query_row("SELECT first FROM review_settings WHERE id = 0", [], |r| r.get(0)).unwrap_or(false)
}

pub fn set_first(db: &Connection, on: bool) -> Result<(), String> {
    db.execute("UPDATE review_settings SET first = ?1 WHERE id = 0", params![on])
        .map(|_| ())
        .map_err(|e| e.to_string())
}

pub(crate) fn queue(db: &Connection, kind: &str, target: &str, new: bool) -> bool {
    let held = new && first(db);
    let _ = db.execute(
        "INSERT INTO review (kind, target, time, held) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(kind, target) DO UPDATE SET time = ?3",
        params![kind, target, now(), held],
    );
    held
}

pub(crate) fn approve(db: &Connection, kind: &str, target: &str) -> Result<bool, String> {
    let held: Option<bool> = rusqlite::OptionalExtension::optional(db.query_row(
        "SELECT held FROM review WHERE kind = ?1 AND target = ?2",
        params![kind, target],
        |r| r.get(0),
    ))
    .map_err(|e| e.to_string())?;
    let held = held.ok_or_else(|| format!("{kind} {target} isn't waiting for review"))?;
    forget(db, kind, target);
    Ok(held)
}

pub(crate) fn forget(db: &Connection, kind: &str, target: &str) {
    let _ = db.execute("DELETE FROM review WHERE kind = ?1 AND target = ?2", params![kind, target]);
}

pub fn waiting(db: &Connection, limit: i64) -> Vec<Waiting> {
    let Ok(mut s) = db.prepare(
        "SELECT v.kind, v.target, g.title, g.author_id, a.name, v.held, v.time
         FROM review v JOIN games g ON v.kind = 'game' AND g.game_id = v.target
         LEFT JOIN accounts a ON a.player_id = g.author_id
         UNION ALL
         SELECT v.kind, v.target, i.name, i.creator_id, a.name, v.held, v.time
         FROM review v JOIN items i ON v.kind = 'item' AND i.item_id = v.target
         LEFT JOIN accounts a ON a.player_id = i.creator_id
         ORDER BY 6 DESC, 7 ASC LIMIT ?1",
    ) else {
        return Vec::new();
    };
    let now = now();
    s.query_map(params![limit], |r| {
        Ok(Waiting {
            kind: r.get(0)?,
            target: r.get(1)?,
            name: r.get(2)?,
            creator_id: r.get(3)?,
            creator: r.get(4)?,
            held: r.get(5)?,
            secs_ago: now - r.get::<_, i64>(6)?,
        })
    })
    .map(|rows| rows.filter_map(Result::ok).collect())
    .unwrap_or_default()
}
