use std::sync::Mutex;

use rusqlite::functions::FunctionFlags;
use rusqlite::types::{Value, ValueRef};
use rusqlite::{Connection, params};

const LEVEL: i32 = 9;

pub(crate) const RAW: i64 = 2;
pub(crate) const PACKED: i64 = 1;

pub(crate) fn pack(bytes: &[u8]) -> Vec<u8> {
    zstd::bulk::compress(bytes, LEVEL).expect("zstd compresses any input")
}

pub(crate) fn unpack(bytes: &[u8]) -> Option<Vec<u8>> {
    zstd::stream::decode_all(bytes).ok()
}

pub(crate) fn pack_file(bytes: &[u8]) -> (Vec<u8>, i64) {
    let packed = pack(bytes);
    if packed.len() < bytes.len() { (packed, PACKED) } else { (bytes.to_vec(), RAW) }
}

pub(crate) fn add_functions(db: &Connection) -> rusqlite::Result<()> {
    let flags = FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC;
    db.create_scalar_function("pack_text", 1, flags, |ctx| {
        Ok(match ctx.get_raw(0) {
            ValueRef::Text(text) => Value::Blob(pack(text)),
            other => Value::try_from(other)?,
        })
    })?;
    db.create_scalar_function("unpack_text", 1, flags, |ctx| {
        Ok(match ctx.get_raw(0) {
            ValueRef::Blob(bytes) => {
                let bad = || rusqlite::Error::UserFunctionError("could not unpack".into());
                Value::Text(String::from_utf8(unpack(bytes).ok_or_else(bad)?).map_err(|_| bad())?)
            }
            other => Value::try_from(other)?,
        })
    })
}

pub(crate) fn pack_old_rows(db: &Mutex<Connection>) -> rusqlite::Result<()> {
    let mut changed = false;
    loop {
        let rows: Vec<(i64, Option<String>, Option<String>)> = db
            .lock()
            .unwrap()
            .prepare(
                "SELECT rowid, CASE WHEN typeof(place) = 'text' THEN place END,
                    CASE WHEN typeof(host_place) = 'text' THEN host_place END FROM game_versions
                 WHERE typeof(place) = 'text' OR typeof(host_place) = 'text' LIMIT 20",
            )?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        if rows.is_empty() {
            break;
        }
        changed = true;
        let rows: Vec<_> = rows
            .into_iter()
            .map(|(id, place, host)| {
                (id, place.map(|t| pack(t.as_bytes())), host.map(|t| pack(t.as_bytes())))
            })
            .collect();
        let db = db.lock().unwrap();
        for (id, place, host) in rows {
            db.execute(
                "UPDATE game_versions SET place = COALESCE(?2, place), host_place = COALESCE(?3, host_place)
                 WHERE rowid = ?1",
                params![id, place, host],
            )?;
        }
    }
    loop {
        let rows: Vec<(i64, Vec<u8>)> = db
            .lock()
            .unwrap()
            .prepare("SELECT rowid, data FROM assets WHERE packed = 0 LIMIT 20")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        if rows.is_empty() {
            break;
        }
        changed = true;
        let rows: Vec<_> = rows.into_iter().map(|(id, data)| (id, pack_file(&data))).collect();
        let db = db.lock().unwrap();
        for (id, (data, packed)) in rows {
            db.execute(
                "UPDATE assets SET data = ?2, packed = ?3 WHERE rowid = ?1",
                params![id, data, packed],
            )?;
        }
    }
    if changed {
        db.lock().unwrap().execute_batch("VACUUM")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_rows_are_packed() {
        let db = crate::open_db(None).unwrap();
        let place = "Part { Name = \"Floor\" }\n".repeat(200);
        db.execute(
            "INSERT INTO game_versions (game_id, version, title, place, published) VALUES ('g', 1, 't', ?1, 0)",
            params![place],
        )
        .unwrap();
        db.execute("INSERT INTO assets (hash, data, created) VALUES ('h', ?1, 0)", params![place.as_bytes()])
            .unwrap();
        let db = Mutex::new(db);
        pack_old_rows(&db).unwrap();
        let db = db.lock().unwrap();
        let (kind, back): (String, String) = db
            .query_row("SELECT typeof(place), unpack_text(place) FROM game_versions", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_eq!((kind.as_str(), back), ("blob", place.clone()));
        let (data, packed): (Vec<u8>, i64) =
            db.query_row("SELECT data, packed FROM assets", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        assert_eq!(packed, PACKED);
        assert_eq!(unpack(&data).unwrap(), place.as_bytes());
    }
}
