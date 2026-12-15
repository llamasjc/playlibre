//! Checks uploaded pictures against known child abuse images with
//! Microsoft PhotoDNA, keeps any match sealed as evidence, and bans its
//! uploader, for reporting to NCMEC.
//!
//! | Variable | What |
//! | --- | --- |
//! | `PLAYLIBRE_PHOTODNA_KEY` | the PhotoDNA Cloud Service subscription key |
//! | `PLAYLIBRE_PHOTODNA_URL` | its Match endpoint, if not the usual one |

use std::time::Duration;

use rusqlite::{Connection, params};

use crate::now;

const USUAL_URL: &str = "https://api.microsoftmoderator.com/photodna/v1.0/Match";

pub(crate) fn create_tables(db: &Connection) -> Result<(), String> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS flagged_images (
            flag_id     INTEGER PRIMARY KEY,
            hash        TEXT NOT NULL,
            uploader_id TEXT NOT NULL,
            from_addr   TEXT NOT NULL,
            place       TEXT NOT NULL,
            data        TEXT NOT NULL,
            time        INTEGER NOT NULL,
            report      TEXT NOT NULL DEFAULT ''
        );",
    )
    .map_err(|e| format!("could not set up the Hub's flagged image table: {e}"))
}

#[derive(Clone)]
pub enum Scanner {
    PhotoDna { url: String, key: String },
    Fixed(Vec<String>),
}

impl std::fmt::Debug for Scanner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Scanner::PhotoDna { url, .. } => write!(f, "PhotoDna({url})"),
            Scanner::Fixed(_) => write!(f, "Fixed"),
        }
    }
}

pub enum Verdict {
    Clear,
    Match,
    Unchecked(String),
}

pub fn is_picture(bytes: &[u8]) -> bool {
    image::guess_format(bytes).is_ok()
}

impl Scanner {
    pub fn from_env() -> Option<Scanner> {
        let var = |n: &str| std::env::var(n).ok().map(|v| v.trim().to_owned()).filter(|v| !v.is_empty());
        let key = var("PLAYLIBRE_PHOTODNA_KEY")?;
        Some(Scanner::PhotoDna {
            url: var("PLAYLIBRE_PHOTODNA_URL").unwrap_or_else(|| USUAL_URL.into()),
            key,
        })
    }

    pub fn check(&self, bytes: &[u8]) -> Verdict {
        match self {
            Scanner::Fixed(hashes) => {
                if hashes.contains(&crate::asset_hash(bytes)) {
                    Verdict::Match
                } else {
                    Verdict::Clear
                }
            }
            Scanner::PhotoDna { url, key } => {
                let agent: ureq::Agent = ureq::Agent::config_builder()
                    .timeout_global(Some(Duration::from_secs(10)))
                    .build()
                    .into();
                let answer = agent
                    .post(format!("{url}?enhance=false"))
                    .header("Ocp-Apim-Subscription-Key", key)
                    .send_json(serde_json::json!({
                        "DataRepresentation": "inline",
                        "Value": data_encoding::BASE64.encode(bytes),
                    }))
                    .and_then(|mut r| r.body_mut().read_json::<serde_json::Value>());
                match answer {
                    Ok(v) if v["IsMatch"].as_bool() == Some(true) => Verdict::Match,
                    Ok(v) if v["IsMatch"].as_bool() == Some(false) => Verdict::Clear,
                    Ok(v) => {
                        Verdict::Unchecked(v["Status"]["Description"].as_str().unwrap_or("no answer").into())
                    }
                    Err(e) => Verdict::Unchecked(e.to_string()),
                }
            }
        }
    }
}

pub fn keep(db: &Connection, bytes: &[u8], uploader_id: &str, from: &str, place: &str) {
    let _ = db.execute(
        "INSERT INTO flagged_images (hash, uploader_id, from_addr, place, data, time)
         VALUES (?1, ?2, ?3, ?4, seal(?5), ?6)",
        params![
            crate::asset_hash(bytes),
            uploader_id,
            from,
            place,
            data_encoding::BASE64.encode(bytes),
            now()
        ],
    );
    if !uploader_id.is_empty() && !crate::owner::is_owner(db, uploader_id) {
        let _ = crate::owner::ban_player(db, uploader_id, "illegal content", None);
    }
}

/// Checks `bytes` if they are a picture. `Err` refuses the upload.
pub(crate) async fn screen(
    scanner: Option<std::sync::Arc<Scanner>>,
    db: &crate::Db,
    bytes: &[u8],
    uploader_id: &str,
    from: &str,
    place: &str,
) -> Result<(), (axum::http::StatusCode, String)> {
    let Some(scanner) = scanner else { return Ok(()) };
    if !is_picture(bytes) {
        return Ok(());
    }
    let copy = bytes.to_vec();
    let verdict = tokio::task::spawn_blocking(move || scanner.check(&copy))
        .await
        .unwrap_or_else(|e| Verdict::Unchecked(e.to_string()));
    match verdict {
        Verdict::Clear => Ok(()),
        Verdict::Match => {
            keep(&db.lock().unwrap(), bytes, uploader_id, from, place);
            Err((axum::http::StatusCode::FORBIDDEN, "that picture can't be uploaded".into()))
        }
        Verdict::Unchecked(why) => {
            eprintln!("could not check a picture: {why}");
            Err((
                axum::http::StatusCode::SERVICE_UNAVAILABLE,
                "pictures can't be checked right now; try again soon".into(),
            ))
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Flagged {
    pub flag_id: i64,
    pub hash: String,
    pub uploader_id: String,
    pub from_addr: String,
    pub place: String,
    pub time: i64,
    pub report: String,
}

pub fn flagged(db: &Connection, all: bool) -> Vec<Flagged> {
    let filter = if all { "" } else { "WHERE report = ''" };
    let Ok(mut s) = db.prepare(&format!(
        "SELECT flag_id, hash, uploader_id, from_addr, place, time, report FROM flagged_images {filter} ORDER BY flag_id"
    )) else {
        return Vec::new();
    };
    s.query_map([], |r| {
        Ok(Flagged {
            flag_id: r.get(0)?,
            hash: r.get(1)?,
            uploader_id: r.get(2)?,
            from_addr: r.get(3)?,
            place: r.get(4)?,
            time: r.get(5)?,
            report: r.get(6)?,
        })
    })
    .map(|rows| rows.filter_map(Result::ok).collect())
    .unwrap_or_default()
}

pub fn evidence(db: &Connection, id: i64) -> Result<Vec<u8>, String> {
    let text: String = db
        .query_row("SELECT unseal(data) FROM flagged_images WHERE flag_id = ?1", params![id], |r| r.get(0))
        .map_err(|_| format!("there is no flagged picture {id}"))?;
    data_encoding::BASE64.decode(text.as_bytes()).map_err(|e| e.to_string())
}

pub fn reported(db: &Connection, id: i64, report: &str) -> Result<(), String> {
    let changed = db
        .execute("UPDATE flagged_images SET report = ?2 WHERE flag_id = ?1", params![id, report.trim()])
        .map_err(|e| e.to_string())?;
    if changed == 0 {
        return Err(format!("there is no flagged picture {id}"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png() -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(4, 4).write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    #[test]
    fn a_match_is_kept_sealed_and_bans() {
        let db = crate::open_db(None).unwrap();
        db.execute(
            "INSERT INTO accounts (player_id, name, about, look, signed_at, created, number) VALUES ('eve', 'Eve', '', '{}', 0, 0, 1)",
            [],
        )
        .unwrap();
        let bad = png();
        let scanner = Scanner::Fixed(vec![crate::asset_hash(&bad)]);
        assert!(matches!(scanner.check(&bad), Verdict::Match));
        assert!(matches!(scanner.check(b"other"), Verdict::Clear));
        keep(&db, &bad, "eve", "1.2.3.4", "asset");
        let list = flagged(&db, false);
        assert_eq!(list.len(), 1);
        assert_eq!(evidence(&db, list[0].flag_id).unwrap(), bad);
        let banned: i64 =
            db.query_row("SELECT COUNT(*) FROM banned WHERE player_id = 'eve'", [], |r| r.get(0)).unwrap();
        assert_eq!(banned, 1);
        reported(&db, list[0].flag_id, "12345").unwrap();
        assert!(flagged(&db, false).is_empty());
        assert!(is_picture(&bad));
    }
}
