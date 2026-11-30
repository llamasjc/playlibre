//! Moves a Hub database from before the rename to PlayLibre (when the
//! project was called Libroxel) to today's names, once: the games and
//! models it keeps are saved in today's format, and the shop's own
//! account is `playlibre`. After that, nothing reads the old names.

use rusqlite::{Connection, params};

use crate::wallet::PLATFORM;

/// The platform's account id from before the rename.
const OLD_PLATFORM: &str = "libroxel";

/// Where saved games and models are kept: table, column.
const SAVED: [(&str, &str); 6] = [
    ("games", "place"),
    ("game_versions", "place"),
    ("places", "place"),
    ("official", "place"),
    ("items", "data"),
    ("market", "data"),
];

pub(crate) fn move_over(db: &Connection) -> Result<(), String> {
    let fail = |e: rusqlite::Error| format!("could not move the Hub's data to PlayLibre's names: {e}");
    db.execute_batch("CREATE TABLE IF NOT EXISTS renamed (id INTEGER PRIMARY KEY CHECK (id = 1));")
        .map_err(fail)?;
    if db.query_row("SELECT 1 FROM renamed", [], |_| Ok(())).is_ok() {
        return Ok(());
    }
    db.execute_batch("BEGIN IMMEDIATE").map_err(fail)?;
    let moved = move_now(db);
    let end = if moved.is_ok() { "COMMIT" } else { "ROLLBACK" };
    db.execute_batch(end).map_err(fail)?;
    moved.map_err(fail)
}

fn move_now(db: &Connection) -> rusqlite::Result<()> {
    for (table, column) in [
        ("items", "creator_id"),
        ("market", "creator_id"),
        ("purchases", "seller_id"),
        ("settled", "seller_id"),
    ] {
        db.execute(
            &format!("UPDATE {table} SET {column} = ?1 WHERE {column} = ?2"),
            params![PLATFORM, OLD_PLATFORM],
        )?;
    }
    // Badges a game awarded are kept in its saved data, in a store named
    // after the platform.
    db.execute(
        "UPDATE OR IGNORE game_data SET store = 'playlibre' || char(31) || 'badges'
         WHERE store = 'libroxel' || char(31) || 'badges'",
        [],
    )?;
    for (table, column) in SAVED {
        let old: Vec<(i64, String)> = db
            .prepare(&format!("SELECT rowid, {column} FROM {table} WHERE instr({column}, 'libroxel') > 0"))?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        for (row, text) in old {
            let new = playlibre_instance::old_names::convert(&text);
            if new == text {
                continue;
            }
            db.execute(&format!("UPDATE {table} SET {column} = ?1 WHERE rowid = ?2"), params![new, row])?;
            if table == "official" {
                let hash = crate::assets::asset_hash(new.as_bytes());
                db.execute("UPDATE official SET hash = ?1 WHERE rowid = ?2", params![hash, row])?;
            }
            if table == "games" {
                let (game_id, owner): (String, String) = db.query_row(
                    "SELECT game_id, COALESCE(author_id, game_id) FROM games WHERE rowid = ?1",
                    params![row],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )?;
                crate::copies::keep(db, &game_id, &owner, &crate::copies::prints(&new))?;
            }
        }
    }
    db.execute("INSERT INTO renamed (id) VALUES (1)", [])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moves_an_old_hub_once() {
        let db = crate::open_db(None).unwrap();
        db.execute("DELETE FROM renamed", []).unwrap();
        db.execute(
            "INSERT INTO games (game_id, secret, title, author, description, place, version, plays, created, updated)
             VALUES ('g', 's', 'T', 'a', '', ?1, 1, 0, 0, 0)",
            params![r#"{"format":"libroxel-place","version":1,"children":[]}"#],
        )
        .unwrap();
        db.execute(
            "INSERT INTO items (item_id, creator_id, name, kind, data, wears, created, price)
             VALUES ('old-hat', 'libroxel', 'Hat', 'hat', '{}', 0, 0, 5)",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT INTO game_data (game_id, store, key, value, size, seq)
             VALUES ('g', 'libroxel' || char(31) || 'badges', '1', '[]', 2, 1)",
            [],
        )
        .unwrap();
        move_over(&db).unwrap();
        let store: String =
            db.query_row("SELECT store FROM game_data WHERE game_id = 'g'", [], |r| r.get(0)).unwrap();
        assert_eq!(store, "playlibre\u{1f}badges");
        let start: String = db
            .query_row("SELECT place FROM places WHERE game_id = 'g' AND place IS NOT NULL", [], |r| r.get(0))
            .unwrap_or_default();
        assert!(!start.contains("libroxel"), "{start}");
        let place: String =
            db.query_row("SELECT place FROM games WHERE game_id = 'g'", [], |r| r.get(0)).unwrap();
        assert!(place.contains(playlibre_instance::place::FORMAT), "{place}");
        let creator: String =
            db.query_row("SELECT creator_id FROM items WHERE item_id = 'old-hat'", [], |r| r.get(0)).unwrap();
        assert_eq!(creator, PLATFORM);
        // Once moved, a Hub leaves its data alone.
        db.execute("UPDATE games SET place = 'libroxel-place' WHERE game_id = 'g'", []).unwrap();
        move_over(&db).unwrap();
        let place: String =
            db.query_row("SELECT place FROM games WHERE game_id = 'g'", [], |r| r.get(0)).unwrap();
        assert_eq!(place, "libroxel-place");
    }
}
