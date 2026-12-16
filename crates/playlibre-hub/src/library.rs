//! The creators' library: pictures, sounds, meshes and animations a
//! creator puts on the Hub once and then uses in any game by number
//! (`rbxassetid://<number>`), from a property or from a script.
//!
//! Each file is checked for what it says it is before it is kept, and
//! pictures are drawn again (so what the Hub hands out is a plain picture
//! with nothing hidden inside it). The file itself sits with the Hub's other
//! files under its hash (`/assets/<hash>`); the library adds a number, a
//! name and who made it. Games look a number up with `GET /library/<number>`
//! and then fetch the file by hash like any other.
//!
//! Anyone can report a library file. After [`crate::HIDE_AFTER_REPORTS`]
//! reports it stops resolving until a moderator looks; a moderator taking
//! it down also blocks its file, so the same bytes can't be put up again.

use std::io::Cursor;
use std::sync::Arc;

use axum::Json;
use axum::extract::{Extension, Path as UrlPath, Query, State};
use axum::http::StatusCode;
use image::{DynamicImage, ImageFormat, imageops::FilterType};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::assets::{ASSET_PREFIX, asset_hash};
use crate::limits::{Caller, Limit, Limits, too_many};
use crate::social::{Failure, fresh, internal};
use crate::{Db, hidden_sql, now, owner, verify};

/// The biggest file taken, before it is checked.
pub const MAX_LIBRARY_FILE: usize = 10 * 1024 * 1024;
/// Pictures are drawn again to fit inside this many pixels on a side.
pub const LIBRARY_PICTURE_SIDE: u32 = 1024;
/// Names and descriptions, in letters.
pub const MAX_LIBRARY_NAME: usize = 50;
pub const MAX_LIBRARY_ABOUT: usize = 1000;
/// Files one account can put up in a day.
pub const LIBRARY_PER_DAY: i64 = 300;
/// The most listed in one answer.
const PAGE: i64 = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LibraryKind {
    Image,
    Sound,
    Mesh,
    Animation,
}

impl LibraryKind {
    pub const ALL: [LibraryKind; 4] =
        [LibraryKind::Image, LibraryKind::Sound, LibraryKind::Mesh, LibraryKind::Animation];

    pub fn word(self) -> &'static str {
        match self {
            LibraryKind::Image => "image",
            LibraryKind::Sound => "sound",
            LibraryKind::Mesh => "mesh",
            LibraryKind::Animation => "animation",
        }
    }

    pub fn of(word: &str) -> Option<LibraryKind> {
        LibraryKind::ALL.into_iter().find(|k| k.word() == word)
    }

    /// The asset type number scripts see (`AssetTypeId` in product info).
    pub fn asset_type(self) -> u32 {
        match self {
            LibraryKind::Image => 13,
            LibraryKind::Sound => 3,
            LibraryKind::Mesh => 4,
            LibraryKind::Animation => 24,
        }
    }

    /// The kind a file name's ending says, for picking files to put up.
    pub fn of_ending(ending: &str) -> Option<LibraryKind> {
        match ending.to_ascii_lowercase().as_str() {
            "png" | "jpg" | "jpeg" => Some(LibraryKind::Image),
            "ogg" | "wav" | "mp3" => Some(LibraryKind::Sound),
            "obj" | "mesh" => Some(LibraryKind::Mesh),
            "rbxm" | "rbxmx" | "anim" => Some(LibraryKind::Animation),
            _ => None,
        }
    }
}

/// A file in the library.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LibraryItem {
    pub number: u64,
    pub kind: LibraryKind,
    pub name: String,
    #[serde(default)]
    pub about: String,
    pub creator_id: String,
    #[serde(default)]
    pub creator: Option<String>,
    pub hash: String,
    /// The file's ending: png, ogg, wav, mp3, obj, mesh or anim.
    pub ending: String,
    pub size: u64,
    /// Shown when people look through the library. Every file can be used
    /// by its number whether it is listed or not.
    pub listed: bool,
    pub created_secs_ago: i64,
}

impl LibraryItem {
    /// Where the file itself is, as games name Hub files.
    pub fn address(&self) -> String {
        format!("{ASSET_PREFIX}{}.{}", self.hash, self.ending)
    }

    /// What a creator types in a game to use it.
    pub fn content_id(&self) -> String {
        format!("rbxassetid://{}", self.number)
    }
}

/// What a creator sends to `POST /library`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LibraryUpload {
    pub player_id: String,
    /// Milliseconds since 1970.
    pub time: i64,
    pub kind: LibraryKind,
    pub name: String,
    #[serde(default)]
    pub about: String,
    #[serde(default)]
    pub listed: bool,
    /// The file in base64. Animations are a model file holding one
    /// keyframe sequence, as the app saves them.
    pub file: String,
    /// [`library_upload_message`] signed with the creator's identity.
    pub signature: String,
}

/// What a creator signs to put a file up: the file by its SHA-256.
pub fn library_upload_message(
    player_id: &str,
    time: i64,
    kind: LibraryKind,
    name: &str,
    about: &str,
    listed: bool,
    file: &[u8],
) -> Vec<u8> {
    format!(
        "playlibre library\n{player_id}\n{time}\n{}\n{name}\n{about}\n{listed}\n{}",
        kind.word(),
        asset_hash(file)
    )
    .into_bytes()
}

/// What a creator sends to `POST /library/<number>`: a new name,
/// description or listing, or taking it out of the library.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LibraryChange {
    pub player_id: String,
    pub time: i64,
    pub name: String,
    #[serde(default)]
    pub about: String,
    pub listed: bool,
    /// Takes it out: games using it stop showing it.
    #[serde(default)]
    pub remove: bool,
    pub signature: String,
}

pub fn library_change_message(number: u64, c: &LibraryChange) -> Vec<u8> {
    format!(
        "playlibre library change\n{}\n{}\n{number}\n{}\n{}\n{}\n{}",
        c.player_id, c.time, c.name, c.about, c.listed, c.remove
    )
    .into_bytes()
}

/// `GET /library`: listed files, newest first.
#[derive(Debug, Clone, Default, Deserialize)]
pub(crate) struct LibraryQuery {
    #[serde(default)]
    q: String,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    creator: String,
    #[serde(default)]
    before: Option<u64>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct Signed {
    time: i64,
    signature: String,
}

pub(crate) fn create_tables(db: &Connection) -> Result<(), String> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS library (
            number      INTEGER PRIMARY KEY AUTOINCREMENT,
            creator_id  TEXT NOT NULL,
            kind        TEXT NOT NULL,
            name        TEXT NOT NULL,
            about       TEXT NOT NULL,
            hash        TEXT NOT NULL,
            ending      TEXT NOT NULL,
            size        INTEGER NOT NULL,
            listed      INTEGER NOT NULL,
            created     INTEGER NOT NULL,
            -- 0 in the library, 1 taken out by its creator, 2 taken down by a moderator.
            removed     INTEGER NOT NULL DEFAULT 0
        );
        CREATE INDEX IF NOT EXISTS library_creator ON library(creator_id, created);
        CREATE TABLE IF NOT EXISTS blocked_assets (
            hash        TEXT PRIMARY KEY,
            time        INTEGER NOT NULL
        );",
    )
    .map_err(|e| format!("could not set up the library: {e}"))
}

/// Whether a moderator blocked this file: the Hub won't hand it out or
/// take it again.
pub(crate) fn blocked(db: &Connection, hash: &str) -> bool {
    db.query_row("SELECT 1 FROM blocked_assets WHERE hash = ?1", params![hash], |_| Ok(()))
        .optional()
        .ok()
        .flatten()
        .is_some()
}

const COLUMNS: &str = "l.number, l.kind, l.name, l.about, l.creator_id, COALESCE(a.name, ''), l.hash, l.ending, l.size, \
                       l.listed, l.created";

fn from() -> String {
    "library l LEFT JOIN accounts a ON a.player_id = l.creator_id".to_owned()
}

/// Files that resolve: not taken out, not hidden by reports, and not made
/// by a banned account.
fn live_sql() -> String {
    format!(
        "l.removed = 0 AND NOT {} AND NOT {}",
        hidden_sql("asset", "CAST(l.number AS TEXT)"),
        owner::banned_sql("l.creator_id")
    )
}

fn row(r: &rusqlite::Row, now: i64) -> rusqlite::Result<LibraryItem> {
    let kind: String = r.get(1)?;
    Ok(LibraryItem {
        number: r.get::<_, i64>(0)? as u64,
        kind: LibraryKind::of(&kind).unwrap_or(LibraryKind::Image),
        name: r.get(2)?,
        about: r.get(3)?,
        creator_id: r.get(4)?,
        creator: r.get(5)?,
        hash: r.get(6)?,
        ending: r.get(7)?,
        size: r.get::<_, i64>(8)? as u64,
        listed: r.get(9)?,
        created_secs_ago: now - r.get::<_, i64>(10)?,
    })
}

/// A file by number, if it still resolves.
pub fn library_item(db: &Connection, number: u64) -> Option<LibraryItem> {
    let now = now();
    db.query_row(
        &format!("SELECT {COLUMNS} FROM {} WHERE l.number = ?1 AND {}", from(), live_sql()),
        params![number as i64],
        |r| row(r, now),
    )
    .optional()
    .ok()
    .flatten()
}

/// The newest uploads, for moderators to look over.
pub fn recent_uploads(db: &Connection, limit: i64) -> Vec<LibraryItem> {
    let now = now();
    db.prepare(&format!(
        "SELECT {COLUMNS} FROM {} WHERE l.removed = 0 ORDER BY l.number DESC LIMIT ?1",
        from()
    ))
    .and_then(|mut s| {
        s.query_map(params![limit], |r| row(r, now)).map(|rows| rows.filter_map(Result::ok).collect())
    })
    .unwrap_or_default()
}

fn bad(why: impl Into<String>) -> Failure {
    (StatusCode::BAD_REQUEST, why.into())
}

/// A name or description, trimmed, checked for length and bad words.
fn clean_text(text: &str, most: usize, what: &str, needed: bool) -> Result<String, Failure> {
    let text = text.trim();
    if needed && text.is_empty() {
        return Err(bad(format!("give it a {what}")));
    }
    if text.chars().count() > most {
        return Err(bad(format!("a {what} is up to {most} letters")));
    }
    if text.chars().any(char::is_control) && what == "name" {
        return Err(bad("a name is one line"));
    }
    crate::filter::clean(text).ok_or_else(|| bad(format!("that {what} isn't allowed")))
}

/// Checks a file is what it says, and makes the copy the Hub keeps:
/// (bytes, ending).
pub fn check_library_file(kind: LibraryKind, bytes: &[u8]) -> Result<(Vec<u8>, &'static str), String> {
    if bytes.is_empty() {
        return Err("that file is empty".into());
    }
    if bytes.len() > MAX_LIBRARY_FILE {
        return Err(format!("files can be at most {} MB", MAX_LIBRARY_FILE / 1024 / 1024));
    }
    match kind {
        LibraryKind::Image => redraw_picture(bytes).map(|b| (b, "png")),
        LibraryKind::Sound => {
            let ending = if bytes.starts_with(b"OggS") {
                "ogg"
            } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WAVE") {
                "wav"
            } else if bytes.starts_with(b"ID3")
                || (bytes.len() > 1 && bytes[0] == 0xFF && bytes[1] & 0xE0 == 0xE0)
            {
                "mp3"
            } else {
                return Err("sounds must be OGG, WAV or MP3".into());
            };
            Ok((bytes.to_vec(), ending))
        }
        LibraryKind::Mesh => {
            if bytes.starts_with(b"version ") {
                return Ok((bytes.to_vec(), "mesh"));
            }
            let text =
                std::str::from_utf8(bytes).map_err(|_| "meshes must be OBJ or .mesh files".to_owned())?;
            let lines = || text.lines().map(str::trim_start);
            if !lines().any(|l| l.starts_with("v ")) || !lines().any(|l| l.starts_with("f ")) {
                return Err("that mesh has no faces".into());
            }
            // Material libraries name other files, which aren't here.
            let kept: String = lines()
                .filter(|l| !l.starts_with("mtllib") && !l.starts_with("usemtl"))
                .collect::<Vec<_>>()
                .join("\n");
            Ok((kept.into_bytes(), "obj"))
        }
        LibraryKind::Animation => {
            let doc: serde_json::Value = serde_json::from_slice(bytes)
                .map_err(|_| "animations must be a saved keyframe sequence".to_owned())?;
            let holds_sequence = doc.get("children").and_then(serde_json::Value::as_array).is_some_and(|c| {
                c.iter().any(|n| n.get("class").and_then(|c| c.as_str()) == Some("KeyframeSequence"))
            });
            if !holds_sequence {
                return Err("that file holds no keyframe sequence".into());
            }
            // Written again, so the kept copy is plain JSON with nothing else in it.
            Ok((doc.to_string().into_bytes(), "anim"))
        }
    }
}

/// A picture drawn again as a PNG no bigger than [`LIBRARY_PICTURE_SIDE`].
fn redraw_picture(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let format = image::guess_format(bytes).map_err(|_| "that isn't a picture".to_owned())?;
    if !matches!(format, ImageFormat::Png | ImageFormat::Jpeg) {
        return Err("pictures must be PNG or JPEG".into());
    }
    let mut reader = image::ImageReader::with_format(Cursor::new(bytes), format);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(512 * 1024 * 1024);
    reader.limits(limits);
    let picture = reader.decode().map_err(|e| format!("could not read that picture: {e}"))?;
    let side = LIBRARY_PICTURE_SIDE;
    let picture = if picture.width() > side || picture.height() > side {
        picture.resize(side, side, FilterType::Lanczos3)
    } else {
        picture
    };
    let mut out = Cursor::new(Vec::new());
    DynamicImage::ImageRgba8(picture.to_rgba8())
        .write_to(&mut out, ImageFormat::Png)
        .map_err(|e| e.to_string())?;
    Ok(out.into_inner())
}

pub(crate) async fn upload(
    State(db): State<Db>,
    State(limits): State<Arc<Limits>>,
    State(scanner): State<Option<Arc<crate::Scanner>>>,
    Extension(caller): Extension<Caller>,
    Json(u): Json<LibraryUpload>,
) -> Result<Json<LibraryItem>, Failure> {
    let bytes = data_encoding::BASE64.decode(u.file.as_bytes()).map_err(|_| bad("that file is garbled"))?;
    if bytes.len() > MAX_LIBRARY_FILE {
        return Err(bad(format!("files can be at most {} MB", MAX_LIBRARY_FILE / 1024 / 1024)));
    }
    let message = library_upload_message(&u.player_id, u.time, u.kind, &u.name, &u.about, u.listed, &bytes);
    if !verify(&u.player_id, &message, &u.signature) {
        return Err((StatusCode::FORBIDDEN, "the signature does not match".into()));
    }
    let name = clean_text(&u.name, MAX_LIBRARY_NAME, "name", true)?;
    let about = clean_text(&u.about, MAX_LIBRARY_ABOUT, "description", false)?;
    {
        let db = db.lock().unwrap();
        if owner::is_banned(&db, &u.player_id) {
            return Err((StatusCode::FORBIDDEN, "this account is banned from PlayLibre".into()));
        }
        let today: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM library WHERE creator_id = ?1 AND created > ?2",
                params![u.player_id, now() - 86_400],
                |r| r.get(0),
            )
            .map_err(internal)?;
        if today >= LIBRARY_PER_DAY {
            return Err(too_many("files put in the library today"));
        }
        fresh(&db, &u.player_id, "library", u.time)?;
    }
    if !limits.take(Limit::Library, &caller.0) {
        return Err(too_many("files put in the library"));
    }
    if u.kind == LibraryKind::Image {
        crate::scan::screen(scanner, &db, &bytes, &u.player_id, "", "library").await?;
    }
    let kind = u.kind;
    let (kept, ending) = tokio::task::spawn_blocking(move || check_library_file(kind, &bytes))
        .await
        .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "could not check that file".into()))?
        .map_err(bad)?;
    let hash = asset_hash(&kept);
    let db = db.lock().unwrap();
    if blocked(&db, &hash) {
        return Err((StatusCode::FORBIDDEN, "that file was taken down by a moderator".into()));
    }
    let now = now();
    let tx = db.unchecked_transaction().map_err(internal)?;
    tx.execute(
        "INSERT OR IGNORE INTO assets (hash, data, created) VALUES (?1, ?2, ?3)",
        params![hash, kept, now],
    )
    .map_err(internal)?;
    tx.execute(
        "INSERT INTO library (creator_id, kind, name, about, hash, ending, size, listed, created)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![u.player_id, kind.word(), name, about, hash, ending, kept.len() as i64, u.listed, now],
    )
    .map_err(internal)?;
    let number = tx.last_insert_rowid() as u64;
    tx.commit().map_err(internal)?;
    let item = db
        .query_row(
            &format!("SELECT {COLUMNS} FROM {} WHERE l.number = ?1", from()),
            params![number as i64],
            |r| row(r, now),
        )
        .map_err(internal)?;
    Ok(Json(item))
}

pub(crate) async fn get_item(
    State(db): State<Db>,
    UrlPath(number): UrlPath<String>,
) -> Result<Json<LibraryItem>, StatusCode> {
    let number: u64 = number.trim().parse().map_err(|_| StatusCode::NOT_FOUND)?;
    let db = db.lock().unwrap();
    library_item(&db, number).map(Json).ok_or(StatusCode::NOT_FOUND)
}

pub(crate) async fn list(State(db): State<Db>, Query(q): Query<LibraryQuery>) -> Json<Vec<LibraryItem>> {
    let db = db.lock().unwrap();
    let now = now();
    let pattern = format!("%{}%", q.q.trim().replace(['%', '_'], ""));
    let kind = LibraryKind::of(q.kind.trim()).map(LibraryKind::word).unwrap_or("");
    let creator = q.creator.trim();
    let creator = if creator.is_empty() {
        String::new()
    } else {
        owner::resolve(&db, creator).unwrap_or_else(|_| creator.to_owned())
    };
    let before = q.before.map_or(i64::MAX, |b| b as i64);
    let found = db
        .prepare(&format!(
            "SELECT {COLUMNS} FROM {} WHERE {} AND l.listed = 1 AND l.number < ?1
               AND (?2 = '' OR l.kind = ?2) AND (?3 = '' OR l.creator_id = ?3)
               AND (l.name LIKE ?4 OR l.about LIKE ?4)
             ORDER BY l.number DESC LIMIT ?5",
            from(),
            live_sql()
        ))
        .and_then(|mut s| {
            s.query_map(params![before, kind, creator, pattern, PAGE], |r| row(r, now))
                .map(|rows| rows.filter_map(Result::ok).collect())
        })
        .unwrap_or_default();
    Json(found)
}

/// Everything a creator has in the library, listed or not.
pub(crate) async fn mine(
    State(db): State<Db>,
    UrlPath(id): UrlPath<String>,
    Query(s): Query<Signed>,
) -> Result<Json<Vec<LibraryItem>>, Failure> {
    if !verify(&id, &crate::creator_message(&id, s.time), &s.signature) {
        return Err((StatusCode::FORBIDDEN, "only you can see your whole library".into()));
    }
    if (s.time - crate::social::now_ms()).abs() > 10 * 60 * 1000 {
        return Err(bad("this computer's clock is too far off"));
    }
    let db = db.lock().unwrap();
    let now = now();
    let found = db
        .prepare(&format!(
            "SELECT {COLUMNS} FROM {} WHERE l.creator_id = ?1 AND l.removed = 0 ORDER BY l.number DESC LIMIT 1000",
            from()
        ))
        .and_then(|mut st| {
            st.query_map(params![id], |r| row(r, now)).map(|rows| rows.filter_map(Result::ok).collect())
        })
        .map_err(internal)?;
    Ok(Json(found))
}

pub(crate) async fn change(
    State(db): State<Db>,
    UrlPath(number): UrlPath<String>,
    Json(c): Json<LibraryChange>,
) -> Result<Json<Option<LibraryItem>>, Failure> {
    let number: u64 = number.trim().parse().map_err(|_| (StatusCode::NOT_FOUND, "no such file".into()))?;
    if !verify(&c.player_id, &library_change_message(number, &c), &c.signature) {
        return Err((StatusCode::FORBIDDEN, "the signature does not match".into()));
    }
    let name = clean_text(&c.name, MAX_LIBRARY_NAME, "name", true)?;
    let about = clean_text(&c.about, MAX_LIBRARY_ABOUT, "description", false)?;
    let db = db.lock().unwrap();
    let owner_id: Option<(String, i64)> = db
        .query_row("SELECT creator_id, removed FROM library WHERE number = ?1", params![number as i64], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .optional()
        .map_err(internal)?;
    match owner_id {
        Some((creator, 0)) if creator == c.player_id => {}
        Some((creator, _)) if creator == c.player_id => {
            return Err((StatusCode::GONE, "that file isn't in the library any more".into()));
        }
        Some(_) => return Err((StatusCode::FORBIDDEN, "that isn't your file".into())),
        None => return Err((StatusCode::NOT_FOUND, "no such file".into())),
    }
    fresh(&db, &c.player_id, &format!("library {number}"), c.time)?;
    if c.remove {
        db.execute("UPDATE library SET removed = 1 WHERE number = ?1", params![number as i64])
            .map_err(internal)?;
        return Ok(Json(None));
    }
    db.execute(
        "UPDATE library SET name = ?2, about = ?3, listed = ?4 WHERE number = ?1",
        params![number as i64, name, about, c.listed],
    )
    .map_err(internal)?;
    let now = now();
    let item = db
        .query_row(
            &format!("SELECT {COLUMNS} FROM {} WHERE l.number = ?1", from()),
            params![number as i64],
            |r| row(r, now),
        )
        .map_err(internal)?;
    Ok(Json(Some(item)))
}

/// A moderator takes a file down: out of the library, and its bytes
/// blocked everywhere on the Hub. Returns how many were taken down.
pub(crate) fn take_down(db: &Connection, target: &str) -> rusqlite::Result<usize> {
    let Ok(number) = target.trim().parse::<i64>() else { return Ok(0) };
    let hash: Option<String> = db
        .query_row("SELECT hash FROM library WHERE number = ?1", params![number], |r| r.get(0))
        .optional()?;
    let Some(hash) = hash else { return Ok(0) };
    db.execute("INSERT OR IGNORE INTO blocked_assets (hash, time) VALUES (?1, ?2)", params![hash, now()])?;
    db.execute("DELETE FROM assets WHERE hash = ?1", params![hash])?;
    // Every copy of the same file goes, whoever put it up.
    db.execute("UPDATE library SET removed = 2 WHERE hash = ?1", params![hash])
}

impl crate::HubClient {
    /// Puts a file in the library; the Hub answers with its number.
    pub fn library_upload(&self, upload: &LibraryUpload) -> Result<LibraryItem, String> {
        self.post_signed("/library", upload)
    }

    /// A library file by number. `Ok(None)` when there is none (or it was
    /// taken out or down).
    pub fn library_item(&self, number: u64) -> Result<Option<LibraryItem>, String> {
        let mut r = self
            .agent
            .get(format!("{}/library/{number}", self.base))
            .config()
            .http_status_as_error(false)
            .build()
            .call()
            .map_err(|e| format!("could not reach the Hub: {e}"))?;
        match r.status().as_u16() {
            404 | 410 => Ok(None),
            s if (200..300).contains(&s) => r.body_mut().read_json().map(Some).map_err(|e| e.to_string()),
            _ => Err(r.body_mut().read_to_string().unwrap_or_else(|_| r.status().to_string())),
        }
    }

    /// Listed library files: matching `search`, of `kind` (or any), by
    /// `creator` (or anyone), older than `before`.
    pub fn library(
        &self,
        search: &str,
        kind: Option<LibraryKind>,
        creator: &str,
        before: Option<u64>,
    ) -> Result<Vec<LibraryItem>, String> {
        let mut request = self
            .agent
            .get(format!("{}/library", self.base))
            .query("q", search)
            .query("kind", kind.map(LibraryKind::word).unwrap_or(""))
            .query("creator", creator);
        if let Some(before) = before {
            request = request.query("before", before.to_string());
        }
        request
            .call()
            .and_then(|mut r| r.body_mut().read_json())
            .map_err(|e| format!("could not reach the Hub: {e}"))
    }

    /// Everything in `player_id`'s library, listed or not (signed with
    /// [`crate::creator_message`]).
    pub fn my_library(
        &self,
        player_id: &str,
        time: i64,
        signature: &str,
    ) -> Result<Vec<LibraryItem>, String> {
        let request = self
            .agent
            .get(format!("{}/creator/{}/library", self.base, crate::assets::encode(player_id)))
            .query("time", time.to_string())
            .query("signature", signature)
            .config()
            .http_status_as_error(false)
            .build()
            .call();
        self.answer(request)
    }

    /// Renames, lists or unlists, or takes out a library file.
    pub fn change_library(&self, number: u64, change: &LibraryChange) -> Result<Option<LibraryItem>, String> {
        self.post_signed(&format!("/library/{number}"), change)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(w: u32, h: u32) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        DynamicImage::new_rgba8(w, h).write_to(&mut out, ImageFormat::Png).unwrap();
        out.into_inner()
    }

    #[test]
    fn pictures_are_drawn_again_and_shrunk() {
        let (kept, ending) = check_library_file(LibraryKind::Image, &png(3000, 1500)).unwrap();
        assert_eq!(ending, "png");
        let back = image::load_from_memory(&kept).unwrap();
        assert_eq!((back.width(), back.height()), (1024, 512));
        assert!(check_library_file(LibraryKind::Image, b"GIF89a....").is_err());
    }

    #[test]
    fn sounds_must_be_sounds() {
        assert_eq!(check_library_file(LibraryKind::Sound, b"OggS\0\x02rest").unwrap().1, "ogg");
        assert_eq!(check_library_file(LibraryKind::Sound, b"RIFF\0\0\0\0WAVEfmt ").unwrap().1, "wav");
        assert_eq!(check_library_file(LibraryKind::Sound, b"ID3\x04rest").unwrap().1, "mp3");
        assert!(check_library_file(LibraryKind::Sound, &png(2, 2)).is_err());
    }

    #[test]
    fn meshes_lose_material_files() {
        let obj = b"mtllib evil.mtl\nv 0 0 0\nv 1 0 0\nv 0 1 0\nusemtl x\nf 1 2 3\n";
        let (kept, ending) = check_library_file(LibraryKind::Mesh, obj).unwrap();
        assert_eq!(ending, "obj");
        assert!(!String::from_utf8(kept).unwrap().contains("mtl"));
        assert!(check_library_file(LibraryKind::Mesh, b"v 0 0 0\n").is_err());
        assert_eq!(check_library_file(LibraryKind::Mesh, b"version 2.00\n...").unwrap().1, "mesh");
    }

    #[test]
    fn animations_need_a_sequence() {
        let good = br#"{"format":"x","children":[{"class":"KeyframeSequence","name":"Wave"}]}"#;
        assert_eq!(check_library_file(LibraryKind::Animation, good).unwrap().1, "anim");
        let bad = br#"{"children":[{"class":"Part"}]}"#;
        assert!(check_library_file(LibraryKind::Animation, bad).is_err());
    }

    #[test]
    fn kinds_by_ending() {
        assert_eq!(LibraryKind::of_ending("PNG"), Some(LibraryKind::Image));
        assert_eq!(LibraryKind::of_ending("rbxm"), Some(LibraryKind::Animation));
        assert_eq!(LibraryKind::of_ending("exe"), None);
        for k in LibraryKind::ALL {
            assert_eq!(LibraryKind::of(k.word()), Some(k));
        }
    }
}
