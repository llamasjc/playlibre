//! What whoever runs the Hub can do: name its **owners** (the only accounts
//! that may list Official servers) and **ban** accounts.
//!
//! These are run on the Hub's own computer (`playlibre-hub owners`, `ban`
//! and so on), straight on its database, so no one can do them over the
//! network.

use rusqlite::{Connection, OptionalExtension, params};

use super::now;

pub(crate) fn create_tables(db: &Connection) -> Result<(), String> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS owners (
            player_id   TEXT PRIMARY KEY,
            since       INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS hat_makers (
            player_id   TEXT PRIMARY KEY,
            since       INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS banned (
            player_id   TEXT PRIMARY KEY,
            reason      TEXT NOT NULL,
            since       INTEGER NOT NULL
        );",
    )
    .map_err(|e| format!("could not set up the Hub database: {e}"))?;
    let _ = db.execute("ALTER TABLE banned ADD COLUMN until INTEGER", []);
    Ok(())
}

const BAN_LIVE: &str = "(b.until IS NULL OR b.until > CAST(strftime('%s', 'now') AS INTEGER))";

/// SQL that holds when the player id in `column` is banned.
pub(crate) fn banned_sql(column: &str) -> String {
    format!("EXISTS (SELECT 1 FROM banned b WHERE b.player_id = {column} AND {BAN_LIVE})")
}

pub(crate) fn is_banned(db: &Connection, player_id: &str) -> bool {
    db.query_row(
        &format!("SELECT 1 FROM banned b WHERE b.player_id = ?1 AND {BAN_LIVE}"),
        params![player_id],
        |_| Ok(()),
    )
    .optional()
    .ok()
    .flatten()
    .is_some()
}

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct OwnerRule(pub bool);

pub(crate) fn admin_check(db: &Connection, player_id: &str, rule: OwnerRule) -> Result<(), String> {
    if !is_owner(db, player_id) || is_banned(db, player_id) {
        return Err("only the Hub's owners can do this".into());
    }
    let two_step = db
        .query_row("SELECT 1 FROM two_step WHERE player_id = ?1", params![player_id], |_| Ok(()))
        .optional()
        .ok()
        .flatten()
        .is_some();
    if rule.0 && !two_step {
        return Err("owners need two-step sign-in on".into());
    }
    Ok(())
}

pub(crate) fn is_owner(db: &Connection, player_id: &str) -> bool {
    db.query_row("SELECT 1 FROM owners WHERE player_id = ?1", params![player_id], |_| Ok(()))
        .optional()
        .ok()
        .flatten()
        .is_some()
}

/// Whether `player_id` is a Hat-Maker: for now only Hat-Makers add hats to
/// the catalog. The Hub's owners always are, and give it to others.
pub(crate) fn is_hat_maker(db: &Connection, player_id: &str) -> bool {
    is_owner(db, player_id)
        || db
            .query_row("SELECT 1 FROM hat_makers WHERE player_id = ?1", params![player_id], |_| Ok(()))
            .optional()
            .ok()
            .flatten()
            .is_some()
}

/// Makes `who` (an account name or player id) a Hat-Maker, or takes it
/// away. Returns their player id.
pub fn set_hat_maker(db: &Connection, who: &str, on: bool) -> Result<String, String> {
    let id = resolve(db, who)?;
    if on {
        db.execute("INSERT OR IGNORE INTO hat_makers (player_id, since) VALUES (?1, ?2)", params![id, now()])
            .map_err(|e| e.to_string())?;
    } else if db
        .execute("DELETE FROM hat_makers WHERE player_id = ?1", params![id])
        .map_err(|e| e.to_string())?
        == 0
    {
        return Err(format!("{who} is not a Hat-Maker"));
    }
    Ok(id)
}

/// The Hat-Makers given it by hand (owners are ones too), with their names.
pub fn hat_makers(db: &Connection) -> Vec<(String, Option<String>)> {
    let Ok(mut statement) = db.prepare(
        "SELECT h.player_id, a.name FROM hat_makers h LEFT JOIN accounts a ON a.player_id = h.player_id
         ORDER BY h.since",
    ) else {
        return Vec::new();
    };
    statement
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .map(|rows| rows.filter_map(Result::ok).collect())
        .unwrap_or_default()
}

/// The player id for `who`: an account name, or a player id as it is.
pub(crate) fn resolve(db: &Connection, who: &str) -> Result<String, String> {
    let found: Option<String> = db
        .query_row("SELECT player_id FROM accounts WHERE name = ?1", params![who], |r| r.get(0))
        .optional()
        .map_err(|e| e.to_string())?;
    match found {
        Some(id) => Ok(id),
        None if who.parse::<iroh_base::PublicKey>().is_ok() => Ok(who.to_owned()),
        None => Err(format!("there is no account called {who}")),
    }
}

/// An account, as whoever runs the Hub sees it.
#[derive(Debug, Clone, PartialEq)]
pub struct AccountRow {
    pub player_id: String,
    pub name: String,
    pub joined_secs_ago: i64,
    pub has_password: bool,
    pub owner: bool,
    pub banned: Option<String>,
}

/// Accounts whose names match `search`, by name.
pub fn accounts(db: &Connection, search: &str) -> Vec<AccountRow> {
    let pattern = format!("%{}%", search.trim().replace(['%', '_'], ""));
    let now = now();
    let Ok(mut statement) = db.prepare(&format!(
        "SELECT a.player_id, a.name, a.created,
             EXISTS (SELECT 1 FROM passwords p WHERE p.player_id = a.player_id),
             EXISTS (SELECT 1 FROM owners o WHERE o.player_id = a.player_id),
             (SELECT b.reason FROM banned b WHERE b.player_id = a.player_id AND {BAN_LIVE})
         FROM accounts a WHERE a.name LIKE ?1 ORDER BY a.name"
    )) else {
        return Vec::new();
    };
    statement
        .query_map(params![pattern], |r| {
            Ok(AccountRow {
                player_id: r.get(0)?,
                name: r.get(1)?,
                joined_secs_ago: now - r.get::<_, i64>(2)?,
                has_password: r.get(3)?,
                owner: r.get(4)?,
                banned: r.get(5)?,
            })
        })
        .map(|rows| rows.filter_map(Result::ok).collect())
        .unwrap_or_default()
}

/// Makes `who` (an account name or player id) an owner of the Hub. Returns their player id.
pub fn add_owner(db: &Connection, who: &str) -> Result<String, String> {
    let id = resolve(db, who)?;
    db.execute("INSERT OR IGNORE INTO owners (player_id, since) VALUES (?1, ?2)", params![id, now()])
        .map_err(|e| e.to_string())?;
    Ok(id)
}

pub fn remove_owner(db: &Connection, who: &str) -> Result<(), String> {
    let id = resolve(db, who)?;
    match db.execute("DELETE FROM owners WHERE player_id = ?1", params![id]) {
        Ok(0) => Err(format!("{who} is not an owner")),
        Ok(_) => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}

/// The owners' player ids and account names (if they have one).
pub fn owners(db: &Connection) -> Vec<(String, Option<String>)> {
    let Ok(mut statement) = db.prepare(
        "SELECT o.player_id, a.name FROM owners o LEFT JOIN accounts a ON a.player_id = o.player_id ORDER BY o.since",
    ) else {
        return Vec::new();
    };
    statement
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .map(|rows| rows.filter_map(Result::ok).collect())
        .unwrap_or_default()
}

/// Bans `who`: they can't change their account, sign in, host, publish,
/// share, report or befriend anyone, and their page, games and items stop
/// being listed. Their name stays taken. Returns their player id.
pub fn ban(db: &Connection, who: &str, reason: &str) -> Result<String, String> {
    ban_until(db, who, reason, None)
}

pub fn ban_until(db: &Connection, who: &str, reason: &str, until: Option<i64>) -> Result<String, String> {
    let id = resolve(db, who)?;
    if is_owner(db, &id) {
        return Err(format!("{who} is an owner; remove them as one first"));
    }
    ban_player(db, &id, reason, until)?;
    Ok(id)
}

pub(crate) fn ban_player(db: &Connection, id: &str, reason: &str, until: Option<i64>) -> Result<(), String> {
    db.execute(
        "INSERT INTO banned (player_id, reason, since, until) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(player_id) DO UPDATE SET reason = ?2, since = ?3, until = ?4",
        params![id, reason.trim(), now(), until],
    )
    .map_err(|e| e.to_string())?;
    let _ = db.execute("DELETE FROM presence WHERE player_id = ?1", params![id]);
    let _ = db.execute("DELETE FROM web_presence WHERE player_id = ?1", params![id]);
    let _ = db.execute("DELETE FROM web_playing WHERE player_id = ?1", params![id]);
    let _ = crate::parties::leave(db, id);
    let _ = db.execute("DELETE FROM servers WHERE host_id = ?1", params![id]);
    Ok(())
}

/// Renames `who` to `name`, if no one else has it. The old name is freed.
pub fn rename(db: &Connection, who: &str, name: &str) -> Result<String, String> {
    if !super::valid_account_name(name) {
        return Err("a name is 3 to 20 letters, digits or underscores".into());
    }
    let id = resolve(db, who)?;
    let taken: Option<String> = db
        .query_row("SELECT player_id FROM accounts WHERE name = ?1", params![name], |r| r.get(0))
        .optional()
        .map_err(|e| e.to_string())?;
    if taken.is_some_and(|owner| owner != id) {
        return Err(format!("someone already has the name {name}"));
    }
    let changed = db
        .execute("UPDATE accounts SET name = ?2 WHERE player_id = ?1", params![id, name])
        .map_err(|e| e.to_string())?;
    if changed == 0 {
        return Err(format!("{who} has no account here"));
    }
    db.execute("DELETE FROM released_names WHERE name = ?1", params![name]).map_err(|e| e.to_string())?;
    db.execute("DELETE FROM held_names WHERE name = ?1", params![name]).map_err(|e| e.to_string())?;
    Ok(id)
}

pub(crate) fn is_held(db: &Connection, name: &str) -> bool {
    db.query_row("SELECT 1 FROM held_names WHERE name = ?1", params![name], |_| Ok(())).is_ok()
}

pub fn hold(db: &Connection, name: &str) -> Result<(), String> {
    if !super::valid_account_name(name) {
        return Err("a name is 3 to 20 letters, digits or underscores".into());
    }
    if let Some(owner) = db
        .query_row("SELECT name FROM accounts WHERE name = ?1", params![name], |r| r.get::<_, String>(0))
        .optional()
        .map_err(|e| e.to_string())?
    {
        return Err(format!("{owner} is already an account"));
    }
    db.execute("INSERT OR IGNORE INTO held_names (name, since) VALUES (?1, ?2)", params![name, now()])
        .map_err(|e| e.to_string())?;
    Ok(())
}

pub fn unhold(db: &Connection, name: &str) -> Result<(), String> {
    match db.execute("DELETE FROM held_names WHERE name = ?1", params![name]) {
        Ok(0) => Err(format!("{name} is not held")),
        Ok(_) => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}

pub fn held(db: &Connection) -> Vec<String> {
    let Ok(mut statement) = db.prepare("SELECT name FROM held_names ORDER BY name COLLATE NOCASE") else {
        return Vec::new();
    };
    statement
        .query_map([], |r| r.get(0))
        .map(|rows| rows.filter_map(Result::ok).collect())
        .unwrap_or_default()
}

pub fn unban(db: &Connection, who: &str) -> Result<(), String> {
    let id = resolve(db, who)?;
    match db.execute("DELETE FROM banned WHERE player_id = ?1", params![id]) {
        Ok(0) => Err(format!("{who} is not banned")),
        Ok(_) => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}

#[cfg(test)]
mod rule_tests {
    use super::*;

    #[test]
    fn owners_may_need_two_step() {
        let db = crate::open_db(None).unwrap();
        db.execute("INSERT INTO owners (player_id, since) VALUES ('boss', 0)", []).unwrap();
        assert!(admin_check(&db, "boss", OwnerRule(false)).is_ok());
        assert!(admin_check(&db, "boss", OwnerRule(true)).is_err());
        assert!(admin_check(&db, "someone", OwnerRule(false)).is_err());
        db.execute("INSERT INTO two_step (player_id, secret, last_step) VALUES ('boss', 'x', 0)", [])
            .unwrap();
        assert!(admin_check(&db, "boss", OwnerRule(true)).is_ok());
    }
}
