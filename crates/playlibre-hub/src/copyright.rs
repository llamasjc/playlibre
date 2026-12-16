//! Copyright notices (DMCA): anyone can send one about a game, item or
//! marketplace item; whoever runs the Hub takes it down or rejects it, the
//! creator can send a counter notice, and accounts with too many notices
//! upheld are banned.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Extension, Path as UrlPath, Query, State};
use axum::http::StatusCode;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::email::Mail;
use crate::limits::{Caller, Limit, Limits, too_many};
use crate::social::now_ms;
use crate::{Db, now, verify};

type Failure = (StatusCode, String);

pub const STRIKES_TO_BAN: i64 = 3;
pub const RESTORE_AFTER_DAYS: i64 = 10;
const CLOCK_SLACK_MS: i64 = 10 * 60 * 1000;
const MAX_FIELD: usize = 2000;

pub(crate) fn create_tables(db: &Connection) -> Result<(), String> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS copyright_notices (
            notice_id   INTEGER PRIMARY KEY,
            kind        TEXT NOT NULL,
            target      TEXT NOT NULL,
            uploader_id TEXT NOT NULL,
            claimant    TEXT NOT NULL,
            work        TEXT NOT NULL,
            time        INTEGER NOT NULL,
            state       TEXT NOT NULL DEFAULT 'open',
            note        TEXT NOT NULL DEFAULT '',
            counter     TEXT NOT NULL DEFAULT '',
            countered   INTEGER,
            decided     INTEGER
        );
        CREATE INDEX IF NOT EXISTS copyright_uploader ON copyright_notices(uploader_id);
        CREATE TABLE IF NOT EXISTS copyright_holds (
            kind        TEXT NOT NULL,
            target      TEXT NOT NULL,
            notice_id   INTEGER NOT NULL,
            PRIMARY KEY (kind, target)
        );",
    )
    .map_err(|e| format!("could not set up the Hub's copyright tables: {e}"))
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Contact {
    pub name: String,
    pub email: String,
    pub address: String,
    #[serde(default)]
    pub phone: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Notice {
    pub kind: String,
    pub target: String,
    pub contact: Contact,
    pub work: String,
    pub good_faith: bool,
    pub accurate: bool,
    pub signed_name: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CounterNotice {
    pub player_id: String,
    pub contact: Contact,
    pub reason: String,
    pub consent: bool,
    pub signed_name: String,
    pub time: i64,
    pub signature: String,
}

pub fn counter_message(notice_id: i64, c: &CounterNotice) -> Vec<u8> {
    format!(
        "playlibre counter notice\n{notice_id}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}",
        c.player_id,
        c.contact.name,
        c.contact.email,
        c.contact.address,
        c.contact.phone,
        c.reason,
        c.consent,
        c.signed_name,
        c.time
    )
    .into_bytes()
}

pub fn notices_message(player_id: &str, time: i64) -> Vec<u8> {
    format!("playlibre copyright\n{player_id}\n{time}").into_bytes()
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct NoticeInfo {
    pub notice_id: i64,
    pub kind: String,
    pub target: String,
    pub uploader_id: String,
    pub claimant: Contact,
    pub work: String,
    pub time: i64,
    pub state: String,
    pub note: String,
    pub counter: Option<Contact>,
    pub counter_reason: String,
    pub countered: Option<i64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Counter {
    contact: Contact,
    reason: String,
}

fn uploader_of(db: &Connection, kind: &str, target: &str) -> Option<String> {
    let sql = match kind {
        "game" => "SELECT author_id FROM games WHERE game_id = ?1",
        "item" => "SELECT creator_id FROM items WHERE item_id = ?1",
        "market" => "SELECT creator_id FROM market WHERE asset_id = ?1",
        "asset" => "SELECT creator_id FROM library WHERE CAST(number AS TEXT) = ?1",
        _ => return None,
    };
    db.query_row(sql, params![target], |r| r.get::<_, Option<String>>(0)).optional().ok().flatten().flatten()
}

fn clean(text: &str) -> String {
    text.trim().chars().take(MAX_FIELD).collect()
}

fn valid_contact(c: &Contact) -> bool {
    !c.name.trim().is_empty() && c.email.contains('@') && !c.address.trim().is_empty()
}

pub fn file(db: &Connection, n: &Notice) -> Result<i64, String> {
    if !valid_contact(&n.contact) {
        return Err("give your name, email and address".into());
    }
    if n.work.trim().is_empty() {
        return Err("say which work is yours".into());
    }
    if !n.good_faith || !n.accurate {
        return Err("both statements are needed".into());
    }
    if n.signed_name.trim().is_empty() {
        return Err("sign with your full name".into());
    }
    let target = if n.kind == "game" && !n.target.is_empty() && n.target.bytes().all(|b| b.is_ascii_digit()) {
        db.query_row("SELECT game_id FROM game_numbers WHERE number = ?1", params![n.target], |r| r.get(0))
            .optional()
            .map_err(|e| e.to_string())?
            .unwrap_or_else(|| n.target.clone())
    } else {
        n.target.clone()
    };
    let uploader = uploader_of(db, &n.kind, &target).ok_or("there is no such game or item")?;
    let claimant = serde_json::to_string(&Contact {
        name: clean(&n.contact.name),
        email: clean(&n.contact.email),
        address: clean(&n.contact.address),
        phone: clean(&n.contact.phone),
    })
    .map_err(|e| e.to_string())?;
    let work = format!("{}\n\nSigned: {}", clean(&n.work), clean(&n.signed_name));
    db.execute(
        "INSERT INTO copyright_notices (kind, target, uploader_id, claimant, work, time)
         VALUES (?1, ?2, ?3, seal(?4), ?5, ?6)",
        params![n.kind, target, uploader, claimant, work, now()],
    )
    .map_err(|e| e.to_string())?;
    Ok(db.last_insert_rowid())
}

fn info_row(r: &rusqlite::Row) -> rusqlite::Result<NoticeInfo> {
    let claimant: String = r.get(4)?;
    let counter: String = r.get(9)?;
    let counter: Option<Counter> = serde_json::from_str(&counter).ok();
    Ok(NoticeInfo {
        notice_id: r.get(0)?,
        kind: r.get(1)?,
        target: r.get(2)?,
        uploader_id: r.get(3)?,
        claimant: serde_json::from_str(&claimant).unwrap_or_default(),
        work: r.get(5)?,
        time: r.get(6)?,
        state: r.get(7)?,
        note: r.get(8)?,
        counter_reason: counter.as_ref().map(|c| c.reason.clone()).unwrap_or_default(),
        counter: counter.map(|c| c.contact),
        countered: r.get(10)?,
    })
}

const COLUMNS: &str = "notice_id, kind, target, uploader_id, unseal(claimant), work, time, state, note,
    CASE counter WHEN '' THEN '' ELSE unseal(counter) END, countered";

pub fn notices(db: &Connection, open_only: bool) -> Vec<NoticeInfo> {
    let filter = if open_only { "WHERE state IN ('open', 'countered')" } else { "" };
    let Ok(mut s) =
        db.prepare(&format!("SELECT {COLUMNS} FROM copyright_notices {filter} ORDER BY notice_id"))
    else {
        return Vec::new();
    };
    s.query_map([], info_row).map(|rows| rows.filter_map(Result::ok).collect()).unwrap_or_default()
}

pub fn notice(db: &Connection, id: i64) -> Option<NoticeInfo> {
    db.query_row(
        &format!("SELECT {COLUMNS} FROM copyright_notices WHERE notice_id = ?1"),
        params![id],
        info_row,
    )
    .optional()
    .ok()
    .flatten()
}

pub fn notices_against(db: &Connection, player_id: &str) -> Vec<NoticeInfo> {
    let Ok(mut s) = db.prepare(&format!(
        "SELECT {COLUMNS} FROM copyright_notices WHERE uploader_id = ?1 AND state <> 'open' ORDER BY notice_id DESC"
    )) else {
        return Vec::new();
    };
    s.query_map(params![player_id], info_row)
        .map(|rows| rows.filter_map(Result::ok).collect())
        .unwrap_or_default()
}

pub fn strikes(db: &Connection, player_id: &str) -> i64 {
    db.query_row(
        "SELECT COUNT(*) FROM copyright_notices WHERE uploader_id = ?1 AND state IN ('removed', 'countered')",
        params![player_id],
        |r| r.get(0),
    )
    .unwrap_or(0)
}

fn mail_to(mail: &Mail, to: &str, subject: &str, body: &str) {
    if to.contains('@') {
        let _ = mail.send_letter(to, "", subject, body);
    }
}

/// Takes the content down. Returns whether its creator was banned as a repeat infringer.
pub fn remove(db: &Connection, mail: &Mail, id: i64) -> Result<bool, String> {
    let n = notice(db, id).ok_or(format!("there is no notice {id}"))?;
    if n.state != "open" {
        return Err(format!("notice {id} is already {}", n.state));
    }
    db.execute(
        "INSERT OR REPLACE INTO copyright_holds (kind, target, notice_id) VALUES (?1, ?2, ?3)",
        params![n.kind, n.target, id],
    )
    .map_err(|e| e.to_string())?;
    db.execute(
        "UPDATE copyright_notices SET state = 'removed', decided = ?2 WHERE notice_id = ?1",
        params![id, now()],
    )
    .map_err(|e| e.to_string())?;
    if let Some((email, _)) = crate::email::email_of(db, &n.uploader_id) {
        mail_to(
            mail,
            &email,
            "PlayLibre took down something you published",
            &format!(
                "Hello,\n\nWe received a copyright notice about your {} {} and took it down.\n\n\
                 Claimant: {}\nWork: {}\n\nIf you think this is a mistake, you can send a counter notice \
                 from your profile (notice {id}).\n",
                n.kind, n.target, n.claimant.name, n.work
            ),
        );
    }
    let banned = strikes(db, &n.uploader_id) >= STRIKES_TO_BAN && !crate::owner::is_owner(db, &n.uploader_id);
    if banned {
        crate::owner::ban_player(db, &n.uploader_id, "repeat copyright infringement", None)?;
    }
    Ok(banned)
}

pub fn reject(db: &Connection, id: i64, note: &str) -> Result<(), String> {
    let changed = db
        .execute(
            "UPDATE copyright_notices SET state = 'rejected', note = ?2, decided = ?3
             WHERE notice_id = ?1 AND state = 'open'",
            params![id, note.trim(), now()],
        )
        .map_err(|e| e.to_string())?;
    if changed == 0 {
        return Err(format!("no notice {id} is open"));
    }
    Ok(())
}

pub fn restore(db: &Connection, id: i64, at: i64) -> Result<(), String> {
    let n = notice(db, id).ok_or(format!("there is no notice {id}"))?;
    let Some(countered) = n.countered.filter(|_| n.state == "countered") else {
        return Err(format!("notice {id} has no counter notice"));
    };
    let ready = countered + RESTORE_AFTER_DAYS * 86_400;
    if at < ready {
        return Err(format!(
            "wait {} more day(s) for the claimant to go to court",
            (ready - at + 86_399) / 86_400
        ));
    }
    db.execute("DELETE FROM copyright_holds WHERE notice_id = ?1", params![id]).map_err(|e| e.to_string())?;
    db.execute(
        "UPDATE copyright_notices SET state = 'restored', decided = ?2 WHERE notice_id = ?1",
        params![id, at],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

pub fn counter(db: &Connection, mail: &Mail, id: i64, c: &CounterNotice) -> Result<(), String> {
    let n = notice(db, id).ok_or(format!("there is no notice {id}"))?;
    if n.uploader_id != c.player_id {
        return Err("only its creator can answer this notice".into());
    }
    if n.state != "removed" {
        return Err("only something taken down can get a counter notice".into());
    }
    if !valid_contact(&c.contact)
        || c.reason.trim().is_empty()
        || !c.consent
        || c.signed_name.trim().is_empty()
    {
        return Err("fill in every part and sign with your full name".into());
    }
    let counter = serde_json::to_string(&Counter {
        contact: Contact {
            name: clean(&c.contact.name),
            email: clean(&c.contact.email),
            address: clean(&c.contact.address),
            phone: clean(&c.contact.phone),
        },
        reason: format!("{}\n\nSigned: {}", clean(&c.reason), clean(&c.signed_name)),
    })
    .map_err(|e| e.to_string())?;
    db.execute(
        "UPDATE copyright_notices SET state = 'countered', counter = seal(?2), countered = ?3 WHERE notice_id = ?1",
        params![id, counter, now()],
    )
    .map_err(|e| e.to_string())?;
    mail_to(
        mail,
        &n.claimant.email,
        "Counter notice to your PlayLibre copyright notice",
        &format!(
            "Hello,\n\nThe creator of the {} {} you sent a copyright notice about (notice {id}) sent a counter \
             notice.\n\nName: {}\nEmail: {}\nAddress: {}\nPhone: {}\n\n{}\n\nThey consent to the jurisdiction \
             of the federal court for their address and will accept service from you. Unless we hear within \
             {RESTORE_AFTER_DAYS} business days that you have filed a court action, we will put it back.\n",
            n.kind, n.target, c.contact.name, c.contact.email, c.contact.address, c.contact.phone, c.reason,
        ),
    );
    Ok(())
}

pub(crate) async fn send_notice(
    State(db): State<Db>,
    State(limits): State<Arc<Limits>>,
    Extension(caller): Extension<Caller>,
    Json(n): Json<Notice>,
) -> Result<Json<i64>, Failure> {
    if !limits.take(Limit::Report, &caller.0) {
        return Err(too_many("reports"));
    }
    let db = db.lock().unwrap();
    file(&db, &n).map(Json).map_err(|e| (StatusCode::BAD_REQUEST, e))
}

#[derive(Debug, Deserialize)]
pub(crate) struct SignedQuery {
    time: i64,
    signature: String,
}

pub(crate) async fn mine(
    State(db): State<Db>,
    UrlPath(id): UrlPath<String>,
    Query(q): Query<SignedQuery>,
) -> Result<Json<Vec<NoticeInfo>>, Failure> {
    if !verify(&id, &notices_message(&id, q.time), &q.signature) {
        return Err((StatusCode::FORBIDDEN, "only you can see this".into()));
    }
    if (q.time - now_ms()).abs() > CLOCK_SLACK_MS {
        return Err((StatusCode::BAD_REQUEST, "this computer's clock is too far off".into()));
    }
    let db = db.lock().unwrap();
    let mut list = notices_against(&db, &id);
    for n in &mut list {
        n.claimant.address.clear();
        n.claimant.phone.clear();
    }
    Ok(Json(list))
}

pub(crate) async fn send_counter(
    State(db): State<Db>,
    State(mail): State<Arc<Mail>>,
    UrlPath(id): UrlPath<i64>,
    Json(c): Json<CounterNotice>,
) -> Result<StatusCode, Failure> {
    if !verify(&c.player_id, &counter_message(id, &c), &c.signature) {
        return Err((StatusCode::FORBIDDEN, "the signature does not match".into()));
    }
    if (c.time - now_ms()).abs() > CLOCK_SLACK_MS {
        return Err((StatusCode::BAD_REQUEST, "this computer's clock is too far off".into()));
    }
    let db = db.lock().unwrap();
    counter(&db, &mail, id, &c).map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn game(db: &Connection, id: &str, author: &str) {
        db.execute(
            "INSERT INTO games (game_id, secret, title, author, description, place, version, plays, created, updated, author_id)
             VALUES (?1, 's', 'T', 'a', '', x'00', 1, 0, 0, 0, ?2)",
            params![id, author],
        )
        .unwrap();
    }

    fn visible(db: &Connection, id: &str) -> bool {
        db.query_row(
            &format!(
                "SELECT COUNT(*) FROM games WHERE game_id = ?1 AND NOT {}",
                crate::hidden_sql("game", "game_id")
            ),
            params![id],
            |r| r.get::<_, i64>(0),
        )
        .unwrap()
            == 1
    }

    fn notice_for(target: &str) -> Notice {
        Notice {
            kind: "game".into(),
            target: target.into(),
            contact: Contact {
                name: "Cy".into(),
                email: "cy@example.com".into(),
                address: "1 Road".into(),
                phone: String::new(),
            },
            work: "My game".into(),
            good_faith: true,
            accurate: true,
            signed_name: "Cy Claim".into(),
        }
    }

    #[test]
    fn takedown_counter_restore_and_strikes() {
        let db = crate::open_db(None).unwrap();
        let mail = Mail::Off;
        for g in ["g1", "g2", "g3"] {
            game(&db, g, "ann");
        }
        db.execute(
            "INSERT INTO accounts (player_id, name, about, look, signed_at, created, number) VALUES ('ann', 'Ann', '', '{}', 0, 0, 1)",
            [],
        )
        .unwrap();
        let id = file(&db, &notice_for("g1")).unwrap();
        assert!(visible(&db, "g1"));
        assert!(!remove(&db, &mail, id).unwrap());
        assert!(!visible(&db, "g1"));
        let c = CounterNotice {
            player_id: "ann".into(),
            contact: Contact {
                name: "Ann".into(),
                email: "ann@example.com".into(),
                address: "2 Road".into(),
                phone: String::new(),
            },
            reason: "I made it".into(),
            consent: true,
            signed_name: "Ann A".into(),
            time: 0,
            signature: String::new(),
        };
        counter(&db, &mail, id, &c).unwrap();
        assert!(restore(&db, id, now()).is_err());
        restore(&db, id, now() + RESTORE_AFTER_DAYS * 86_400).unwrap();
        assert!(visible(&db, "g1"));
        let a = file(&db, &notice_for("g2")).unwrap();
        let b = file(&db, &notice_for("g3")).unwrap();
        let c2 = file(&db, &notice_for("g1")).unwrap();
        assert!(!remove(&db, &mail, a).unwrap());
        assert!(!remove(&db, &mail, b).unwrap());
        assert!(remove(&db, &mail, c2).unwrap());
        let r = file(&db, &notice_for("g2"));
        assert!(r.is_ok());
        reject(&db, r.unwrap(), "fair use").unwrap();
        assert!(file(&db, &Notice { good_faith: false, ..notice_for("g1") }).is_err());
    }

    #[test]
    fn a_notice_holds_a_library_file() {
        let db = crate::open_db(None).unwrap();
        db.execute(
            "INSERT INTO library (creator_id, kind, name, about, hash, ending, size, listed, created)
             VALUES ('ann', 'image', 'Logo', '', 'h', 'png', 1, 1, 0)",
            [],
        )
        .unwrap();
        let shown = |db: &Connection| -> i64 {
            db.query_row(
                &format!(
                    "SELECT COUNT(*) FROM library WHERE NOT {}",
                    crate::hidden_sql("asset", "CAST(number AS TEXT)")
                ),
                [],
                |r| r.get(0),
            )
            .unwrap()
        };
        let id = file(&db, &Notice { kind: "asset".into(), ..notice_for("1") }).unwrap();
        assert_eq!(notice(&db, id).unwrap().uploader_id, "ann");
        assert_eq!(shown(&db), 1);
        remove(&db, &Mail::Off, id).unwrap();
        assert_eq!(shown(&db), 0);
        assert!(file(&db, &Notice { kind: "asset".into(), ..notice_for("99") }).is_err());
    }
}
