//! Picture files, for image labels, decals and textures.
//!
//! A picture name is a PNG file. A plain name is looked for in each folder
//! given to [`set_folders`] (the editor gives the game file's folder, an
//! `images` folder beside it and the games folder's `images` folder); a full
//! path is used only when it is inside one of those folders. A game is
//! someone else's code, so its names never reach the rest of this computer:
//! no `..`, no network shares (which would make Windows sign in to someone
//! else's computer), and only ordinary files no bigger than [`MAX_FILE`]. Names starting with `playlibre://` are pictures
//! built into PlayLibre: `coin`, `smile`, `star`, `arrow`, `checker`, and
//! chess pieces named `chess-` then `w` or `b` then `k`, `q`, `r`, `b`, `n` or `p`,
//! cards named `card-` then `a`, `2` to `10`, `j`, `q` or `k` then `c`, `d`,
//! `h` or `s` (and `card-back`, `baize`), four-in-a-row tiles `c4-red`, `c4-green`,
//! `c4-hole` and `c4-top`, and draughts pieces `draughts-white`,
//! `draughts-black`, `draughts-white-king` and `draughts-black-king`. The
//! chess and draughts pieces also come carved in wood: `chess-wood-wk`,
//! `draughts-wood-white-king` and so on.
//!
//! Games brought in from the reference editor name their files by asset number
//! (`rbxassetid://123`, or a web address ending `?id=123`). Those are
//! looked for as `123.png` (or `.jpg`, or `123` with no ending) in an `assets` folder
//! inside each of the folders, so a creator can drop in their own files.
//! A number with no file beside the game is looked up in the creators'
//! library on the Hub (see [`set_library`]): the Hub says which of its
//! files the number is, and that file is fetched like any other Hub file.

use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;
#[cfg(feature = "view")]
use std::sync::atomic::AtomicU8;
use std::sync::atomic::{AtomicU64, Ordering};

#[cfg(feature = "view")]
use bevy::asset::RenderAssetUsages;
#[cfg(feature = "view")]
use bevy::image::{CompressedImageFormats, Image, ImageSampler, ImageType};
#[cfg(feature = "view")]
use bevy::render::render_resource::TextureFormat;

/// The start of the names of built-in pictures.
pub const BUILT_IN: &str = playlibre_instance::animation::BUILT_IN;
use playlibre_instance::animation::built_in_name;

#[cfg(not(target_arch = "wasm32"))]
macro_rules! picture {
    ($path:literal) => {
        include_bytes!($path)
    };
}

#[cfg(target_arch = "wasm32")]
macro_rules! picture {
    ($path:literal) => {
        $path.as_bytes()
    };
}

/// Built-in pictures, by name after [`BUILT_IN`]. In a browser each holds
/// its file's path instead, fetched when first used (see [`set_picture_fetch`]).
pub const PICTURES: &[(&str, &[u8])] = &[
    ("coin", picture!("../assets/coin.png")),
    ("smile", picture!("../assets/smile.png")),
    ("star", picture!("../assets/star.png")),
    ("arrow", picture!("../assets/arrow.png")),
    ("checker", picture!("../assets/checker.png")),
    ("chess-wk", picture!("../assets/chess-wk.png")),
    ("chess-wq", picture!("../assets/chess-wq.png")),
    ("chess-wr", picture!("../assets/chess-wr.png")),
    ("chess-wb", picture!("../assets/chess-wb.png")),
    ("chess-wn", picture!("../assets/chess-wn.png")),
    ("chess-wp", picture!("../assets/chess-wp.png")),
    ("chess-bk", picture!("../assets/chess-bk.png")),
    ("chess-bq", picture!("../assets/chess-bq.png")),
    ("chess-br", picture!("../assets/chess-br.png")),
    ("chess-bb", picture!("../assets/chess-bb.png")),
    ("chess-bn", picture!("../assets/chess-bn.png")),
    ("chess-bp", picture!("../assets/chess-bp.png")),
    ("baize", picture!("../assets/cards/baize.jpg")),
    ("card-10c", picture!("../assets/cards/card-10c.png")),
    ("card-10d", picture!("../assets/cards/card-10d.png")),
    ("card-10h", picture!("../assets/cards/card-10h.png")),
    ("card-10s", picture!("../assets/cards/card-10s.png")),
    ("card-2c", picture!("../assets/cards/card-2c.png")),
    ("card-2d", picture!("../assets/cards/card-2d.png")),
    ("card-2h", picture!("../assets/cards/card-2h.png")),
    ("card-2s", picture!("../assets/cards/card-2s.png")),
    ("card-3c", picture!("../assets/cards/card-3c.png")),
    ("card-3d", picture!("../assets/cards/card-3d.png")),
    ("card-3h", picture!("../assets/cards/card-3h.png")),
    ("card-3s", picture!("../assets/cards/card-3s.png")),
    ("card-4c", picture!("../assets/cards/card-4c.png")),
    ("card-4d", picture!("../assets/cards/card-4d.png")),
    ("card-4h", picture!("../assets/cards/card-4h.png")),
    ("card-4s", picture!("../assets/cards/card-4s.png")),
    ("card-5c", picture!("../assets/cards/card-5c.png")),
    ("card-5d", picture!("../assets/cards/card-5d.png")),
    ("card-5h", picture!("../assets/cards/card-5h.png")),
    ("card-5s", picture!("../assets/cards/card-5s.png")),
    ("card-6c", picture!("../assets/cards/card-6c.png")),
    ("card-6d", picture!("../assets/cards/card-6d.png")),
    ("card-6h", picture!("../assets/cards/card-6h.png")),
    ("card-6s", picture!("../assets/cards/card-6s.png")),
    ("card-7c", picture!("../assets/cards/card-7c.png")),
    ("card-7d", picture!("../assets/cards/card-7d.png")),
    ("card-7h", picture!("../assets/cards/card-7h.png")),
    ("card-7s", picture!("../assets/cards/card-7s.png")),
    ("card-8c", picture!("../assets/cards/card-8c.png")),
    ("card-8d", picture!("../assets/cards/card-8d.png")),
    ("card-8h", picture!("../assets/cards/card-8h.png")),
    ("card-8s", picture!("../assets/cards/card-8s.png")),
    ("card-9c", picture!("../assets/cards/card-9c.png")),
    ("card-9d", picture!("../assets/cards/card-9d.png")),
    ("card-9h", picture!("../assets/cards/card-9h.png")),
    ("card-9s", picture!("../assets/cards/card-9s.png")),
    ("card-ac", picture!("../assets/cards/card-ac.png")),
    ("card-ad", picture!("../assets/cards/card-ad.png")),
    ("card-ah", picture!("../assets/cards/card-ah.png")),
    ("card-as", picture!("../assets/cards/card-as.png")),
    ("card-back", picture!("../assets/cards/card-back.png")),
    ("card-jc", picture!("../assets/cards/card-jc.png")),
    ("card-jd", picture!("../assets/cards/card-jd.png")),
    ("card-jh", picture!("../assets/cards/card-jh.png")),
    ("card-js", picture!("../assets/cards/card-js.png")),
    ("card-kc", picture!("../assets/cards/card-kc.png")),
    ("card-kd", picture!("../assets/cards/card-kd.png")),
    ("card-kh", picture!("../assets/cards/card-kh.png")),
    ("card-ks", picture!("../assets/cards/card-ks.png")),
    ("card-qc", picture!("../assets/cards/card-qc.png")),
    ("card-qd", picture!("../assets/cards/card-qd.png")),
    ("card-qh", picture!("../assets/cards/card-qh.png")),
    ("card-qs", picture!("../assets/cards/card-qs.png")),
    ("c4-green", picture!("../assets/connect4/c4-green.png")),
    ("c4-hole", picture!("../assets/connect4/c4-hole.png")),
    ("c4-red", picture!("../assets/connect4/c4-red.png")),
    ("c4-top", picture!("../assets/connect4/c4-top.png")),
    ("draughts-black-king", picture!("../assets/draughts/draughts-black-king.png")),
    ("chess-wood-wk", picture!("../assets/chess-wood-wk.png")),
    ("chess-wood-wq", picture!("../assets/chess-wood-wq.png")),
    ("chess-wood-wr", picture!("../assets/chess-wood-wr.png")),
    ("chess-wood-wb", picture!("../assets/chess-wood-wb.png")),
    ("chess-wood-wn", picture!("../assets/chess-wood-wn.png")),
    ("chess-wood-wp", picture!("../assets/chess-wood-wp.png")),
    ("chess-wood-bk", picture!("../assets/chess-wood-bk.png")),
    ("chess-wood-bq", picture!("../assets/chess-wood-bq.png")),
    ("chess-wood-br", picture!("../assets/chess-wood-br.png")),
    ("chess-wood-bb", picture!("../assets/chess-wood-bb.png")),
    ("chess-wood-bn", picture!("../assets/chess-wood-bn.png")),
    ("chess-wood-bp", picture!("../assets/chess-wood-bp.png")),
    ("draughts-wood-white", picture!("../assets/draughts/draughts-wood-white.png")),
    ("draughts-wood-white-king", picture!("../assets/draughts/draughts-wood-white-king.png")),
    ("draughts-wood-black", picture!("../assets/draughts/draughts-wood-black.png")),
    ("draughts-wood-black-king", picture!("../assets/draughts/draughts-wood-black-king.png")),
    ("draughts-black", picture!("../assets/draughts/draughts-black.png")),
    ("draughts-white-king", picture!("../assets/draughts/draughts-white-king.png")),
    ("draughts-white", picture!("../assets/draughts/draughts-white.png")),
];

static FOLDERS: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

#[cfg(target_arch = "wasm32")]
struct LatePictures {
    fetch: Option<fn(String)>,
    got: Vec<(String, Option<std::sync::Arc<[u8]>>)>,
}

#[cfg(target_arch = "wasm32")]
static LATE_PICTURES: Mutex<LatePictures> = Mutex::new(LatePictures { fetch: None, got: Vec::new() });

/// Fetches the file of a built-in picture, by name, when a game first uses it.
#[cfg(target_arch = "wasm32")]
pub fn set_picture_fetch(fetch: fn(String)) {
    LATE_PICTURES.lock().unwrap_or_else(|e| e.into_inner()).fetch = Some(fetch);
}

/// The file of a built-in picture came.
#[cfg(target_arch = "wasm32")]
pub fn picture_arrived(file: String, bytes: Vec<u8>) {
    let mut late = LATE_PICTURES.lock().unwrap_or_else(|e| e.into_inner());
    late.got.retain(|(f, _)| *f != file);
    late.got.push((file, Some(bytes.into())));
    drop(late);
    hub_asset_arrived();
}

#[cfg(target_arch = "wasm32")]
fn late_picture(path: &[u8]) -> Option<Vec<u8>> {
    let path = std::str::from_utf8(path).ok()?;
    let file = path.rsplit('/').next()?;
    let mut late = LATE_PICTURES.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, got)) = late.got.iter().find(|(f, _)| f == file) {
        return got.as_ref().map(|b| b.to_vec());
    }
    let fetch = late.fetch?;
    late.got.push((file.to_owned(), None));
    drop(late);
    fetch(file.to_owned());
    None
}

/// The biggest picture, sound or model file read.
pub const MAX_FILE: u64 = 64 * 1024 * 1024;

/// Whether `name` names a network share or a device (`\\server\share`,
/// `//server/share`, `\\?\`, `\\.\`): never opened, since just looking
/// makes Windows hand the other computer the user's sign-in.
fn remote_or_device(name: &str) -> bool {
    let name = name.trim_start();
    let slashes = |s: &str| {
        s.starts_with("\\\\") || s.starts_with("//") || s.starts_with("\\/") || s.starts_with("/\\")
    };
    slashes(name)
        || Path::new(name)
            .components()
            .any(|c| matches!(c, Component::Prefix(p) if !matches!(p.kind(), std::path::Prefix::Disk(_))))
}

/// `relative` if it stays inside whatever folder it is joined to.
fn inside_relative(relative: &str) -> Option<&Path> {
    if relative.is_empty() || remote_or_device(relative) {
        return None;
    }
    if relative.split(['/', '\\']).any(|part| part == "..") {
        return None;
    }
    let path = Path::new(relative);
    path.components().all(|c| matches!(c, Component::Normal(_) | Component::CurDir)).then_some(path)
}

/// Reads an ordinary file of at most [`MAX_FILE`] bytes.
fn read_file(path: &Path) -> Option<Vec<u8>> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_FILE {
        return None;
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path).ok()?.take(MAX_FILE + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= MAX_FILE).then_some(bytes)
}

/// Reads `relative` inside `dir`, if it really is inside (not through a
/// link to somewhere else).
fn read_in(dir: &Path, relative: &str) -> Option<Vec<u8>> {
    let path = dir.join(inside_relative(relative)?);
    let (Ok(real), Ok(root)) = (path.canonicalize(), dir.canonicalize()) else { return None };
    if !real.starts_with(&root) {
        return None;
    }
    read_file(&real)
}

/// Reads a full path, if it is inside one of `folders`.
fn read_absolute(path: &Path, folders: &[PathBuf]) -> Option<Vec<u8>> {
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return None;
    }
    let real = path.canonicalize().ok()?;
    folders
        .iter()
        .filter_map(|f| f.canonicalize().ok())
        .any(|f| real.starts_with(f))
        .then(|| read_file(&real))?
}
static GENERATION: AtomicU64 = AtomicU64::new(0);

pub const HUB_ASSET: &str = "asset://";

pub const ENDINGS: &[&str] = &["png", "jpg", "jpeg", "mesh", "obj", "ogg", "wav", "mp3", "mpg"];

struct HubAssets {
    dir: PathBuf,
    fetch: fn(String),
    ahead: Option<fn(String)>,
    asked: std::collections::HashSet<String>,
    asked_ahead: std::collections::HashSet<String>,
    /// Seals the files kept from the Hub (see [`keep_hub_asset`]).
    key: Option<[u8; 32]>,
    /// Files from the Hub kept in memory instead, where there is no disk to
    /// keep them on (a web page).
    memory: std::collections::HashMap<String, Box<[u8]>>,
}

/// Whether Hub files are kept in memory rather than on disk.
const IN_MEMORY: bool = cfg!(target_arch = "wasm32");

static HUB_ASSETS: Mutex<Option<HubAssets>> = Mutex::new(None);

pub fn set_hub_assets(dir: PathBuf, fetch: fn(String)) {
    let key = if IN_MEMORY { None } else { cache_key(&dir) };
    *HUB_ASSETS.lock().unwrap_or_else(|e| e.into_inner()) = Some(HubAssets {
        dir,
        fetch,
        ahead: None,
        asked: Default::default(),
        asked_ahead: Default::default(),
        key,
        memory: Default::default(),
    });
}

/// Fetches Hub files a game names before anything asks for them, with
/// `fetch` (see [`fetch_ahead`]).
pub fn set_hub_ahead(fetch: fn(String)) {
    if let Some(assets) = HUB_ASSETS.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        assets.ahead = Some(fetch);
    }
}

/// Starts fetching the Hub file `name` names, if it is one not here yet.
pub fn fetch_ahead(name: &str) {
    let Some(hash) = name.trim().strip_prefix(HUB_ASSET).and_then(hub_hash) else { return };
    let (dir, fetch) = {
        let mut assets = HUB_ASSETS.lock().unwrap_or_else(|e| e.into_inner());
        let Some(assets) = assets.as_mut() else { return };
        let Some(fetch) = assets.ahead else { return };
        if assets.memory.contains_key(&hash)
            || assets.asked.contains(&hash)
            || !assets.asked_ahead.insert(hash.clone())
        {
            return;
        }
        (assets.dir.clone(), fetch)
    };
    if IN_MEMORY || !dir.join(format!("{hash}.{SEALED}")).is_file() {
        fetch(hash);
    }
}

fn hub_hash(rest: &str) -> Option<String> {
    let hash = rest.split('.').next().unwrap_or_default();
    (hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit())).then(|| hash.to_ascii_lowercase())
}

/// Files came from the Hub: names that couldn't be read may be readable
/// now. Only those are looked for again (see [`Seen`]); what was read
/// already stays as it is, so nothing being drawn is swapped for a copy.
pub fn hub_asset_arrived() {
    ARRIVALS.fetch_add(1, Ordering::Relaxed);
}

static ARRIVALS: AtomicU64 = AtomicU64::new(0);

/// Changes whenever files came from the Hub.
pub fn arrivals() -> u64 {
    ARRIVALS.load(Ordering::Relaxed)
}

/// What a cache of files read by name should let go of now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Forget {
    Nothing,
    /// Files came from the Hub: the names that couldn't be read.
    Missing,
    /// Other folders (another game): everything.
    All,
}

/// Where a cache of files read by name last looked (see [`Seen::check`]).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Seen {
    generation: u64,
    arrivals: u64,
}

impl Seen {
    /// Before the first look (for a `const` start).
    pub const NEVER: Seen = Seen { generation: 0, arrivals: 0 };

    /// What changed since the last look. Letting go of everything when a
    /// file arrived made every model, picture and sound already showing
    /// load again as a new copy, and the whole world blinked out while
    /// the graphics card took the copies in.
    pub fn check(&mut self) -> Forget {
        let now = Seen { generation: generation(), arrivals: arrivals() };
        let forget = if now.generation != self.generation {
            Forget::All
        } else if now.arrivals != self.arrivals {
            Forget::Missing
        } else {
            Forget::Nothing
        };
        *self = now;
        forget
    }
}

/// Where a kept Hub file is.
const SEALED: &str = "sealed";

/// This computer's own key for the files it keeps from the Hub, made the
/// first time. The pictures, meshes and sounds games use are kept sealed
/// with it (ChaCha20-Poly1305), so the folder holds no files anyone can
/// open or copy into another game; only this app on this computer reads
/// them back. (The app has to hold the key to draw them, so this stops
/// copying by hand, not someone set on taking apart the app itself.)
fn cache_key(dir: &Path) -> Option<[u8; 32]> {
    let path = dir.join(".key");
    if let Ok(bytes) = std::fs::read(&path)
        && let Ok(key) = <[u8; 32]>::try_from(bytes.as_slice())
    {
        return Some(key);
    }
    let mut key = [0u8; 32];
    getrandom::fill(&mut key).ok()?;
    std::fs::create_dir_all(dir).ok()?;
    let part = dir.join(".key.part");
    std::fs::write(&part, key).ok()?;
    std::fs::rename(&part, &path).ok()?;
    Some(key)
}

fn seal(key: &[u8; 32], hash: &str, bytes: &[u8]) -> Option<Vec<u8>> {
    use chacha20poly1305::aead::{Aead, KeyInit, Payload};
    let mut nonce = [0u8; 12];
    getrandom::fill(&mut nonce).ok()?;
    let cipher = chacha20poly1305::ChaCha20Poly1305::new(key.into());
    let sealed = cipher.encrypt((&nonce).into(), Payload { msg: bytes, aad: hash.as_bytes() }).ok()?;
    Some([nonce.as_slice(), &sealed].concat())
}

fn open(key: &[u8; 32], hash: &str, sealed: &[u8]) -> Option<Vec<u8>> {
    use chacha20poly1305::aead::{Aead, KeyInit, Payload};
    let (nonce, body) = sealed.split_at_checked(12)?;
    let cipher = chacha20poly1305::ChaCha20Poly1305::new(key.into());
    cipher.decrypt(nonce.into(), Payload { msg: body, aad: hash.as_bytes() }).ok()
}

/// Keeps a file that came from the Hub, sealed, in the folder
/// [`set_hub_assets`] named. `hash` must already have been checked.
pub fn keep_hub_asset(hash: &str, bytes: &[u8]) {
    if IN_MEMORY {
        keep_hub_asset_owned(hash, bytes.to_vec());
        return;
    }
    let (dir, key) = {
        let mut assets = HUB_ASSETS.lock().unwrap_or_else(|e| e.into_inner());
        let Some(assets) = assets.as_mut() else { return };
        (assets.dir.clone(), assets.key)
    };
    keep_sealed(&dir, key.as_ref(), hash, bytes);
}

pub fn keep_hub_asset_owned(hash: &str, bytes: Vec<u8>) {
    if !IN_MEMORY {
        keep_hub_asset(hash, &bytes);
    } else if let Some(assets) = HUB_ASSETS.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        assets.memory.insert(hash.to_owned(), bytes.into_boxed_slice());
    }
}

fn keep_sealed(dir: &Path, key: Option<&[u8; 32]>, hash: &str, bytes: &[u8]) {
    // Without a key (a read-only folder, say) nothing is kept: the file
    // is fetched again next time rather than left open on the disk.
    let Some(sealed) = key.and_then(|k| seal(k, hash, bytes)) else { return };
    let part = dir.join(format!("{hash}.part"));
    let _ = std::fs::create_dir_all(dir)
        .and_then(|_| std::fs::write(&part, sealed))
        .and_then(|_| std::fs::rename(&part, dir.join(format!("{hash}.{SEALED}"))));
}

fn hub_asset(rest: &str) -> Option<Vec<u8>> {
    let hash = hub_hash(rest)?;
    let (dir, key) = {
        let assets = HUB_ASSETS.lock().unwrap_or_else(|e| e.into_inner());
        let assets = assets.as_ref()?;
        if let Some(bytes) = assets.memory.get(&hash) {
            return Some(bytes.to_vec());
        }
        (assets.dir.clone(), assets.key)
    };
    if let Some(key) = &key {
        if let Some(bytes) =
            read_file(&dir.join(format!("{hash}.{SEALED}"))).and_then(|s| open(key, &hash, &s))
        {
            return Some(bytes);
        }
        // Kept open by an older copy of the app: seal it now.
        let old = dir.join(&hash);
        if let Some(bytes) = read_file(&old) {
            keep_sealed(&dir, Some(key), &hash, &bytes);
            let _ = std::fs::remove_file(&old);
            return Some(bytes);
        }
    }
    let mut assets = HUB_ASSETS.lock().unwrap_or_else(|e| e.into_inner());
    let assets = assets.as_mut()?;
    if let Some(bytes) = assets.memory.get(&hash) {
        return Some(bytes.to_vec());
    }
    if assets.asked.insert(hash.clone()) {
        (assets.fetch)(hash);
    }
    None
}

fn ending_of(bytes: &[u8]) -> &'static str {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
        "png"
    } else if bytes.starts_with(&[0xFF, 0xD8]) {
        "jpg"
    } else if bytes.starts_with(b"OggS") {
        "ogg"
    } else if bytes.starts_with(b"RIFF") {
        "wav"
    } else if bytes.starts_with(b"ID3") || bytes.starts_with(&[0xFF, 0xFB]) {
        "mp3"
    } else if bytes.starts_with(&[0, 0, 1, 0xBA]) || bytes.starts_with(&[0, 0, 1, 0xB3]) {
        "mpg"
    } else if bytes.starts_with(b"version ") {
        "mesh"
    } else {
        "obj"
    }
}

pub fn local_file(name: &str) -> Option<(Vec<u8>, String)> {
    let name = name.trim();
    let lower = name.to_ascii_lowercase();
    if name.is_empty() || built_in_name(name).is_some() || lower.starts_with(HUB_ASSET) {
        return None;
    }
    if let Some(id) = asset_id(name) {
        let folders = asset_folders();
        return ENDINGS
            .iter()
            .find_map(|e| {
                folders.iter().find_map(|dir| read_in(dir, &format!("{id}.{e}")).map(|b| (b, e.to_string())))
            })
            .or_else(|| {
                folders.iter().find_map(|dir| read_in(dir, &id)).map(|b| {
                    let e = ending_of(&b).to_owned();
                    (b, e)
                })
            });
    }
    let ending = lower.rsplit_once('.').map(|(_, e)| e)?;
    let ending = *ENDINGS.iter().find(|e| **e == ending)?;
    bytes_for(name).map(|b| (b, ending.to_owned()))
}

/// Where plain picture names are looked for, first to last.
pub fn set_folders(folders: Vec<PathBuf>) {
    let mut current = FOLDERS.lock().unwrap_or_else(|e| e.into_inner());
    if *current != folders {
        *current = folders;
        // A different game: names may mean other files now.
        GENERATION.fetch_add(1, Ordering::Relaxed);
    }
}

/// Changes whenever the folders do, so caches know to forget pictures
/// (see [`Seen`] for files arriving from the Hub).
pub fn generation() -> u64 {
    GENERATION.load(Ordering::Relaxed)
}

/// The PNG file a picture name means, if it can be found.
pub fn bytes_for(name: &str) -> Option<Vec<u8>> {
    let name = name.trim();
    if name.is_empty() {
        return None;
    }
    if let Some(built_in) = built_in_name(name) {
        let (_, bytes) = PICTURES.iter().find(|(n, _)| *n == built_in)?;
        #[cfg(target_arch = "wasm32")]
        return late_picture(bytes);
        #[cfg(not(target_arch = "wasm32"))]
        return Some(bytes.to_vec());
    }
    if let Some(rest) = name.strip_prefix(HUB_ASSET) {
        return hub_asset(rest);
    }
    if let Some(id) = asset_id(name) {
        return find_asset(&id, &["png", "jpg", "jpeg"]);
    }
    if let Some(rest) = name.strip_prefix("rbxasset://") {
        return find_file(rest).or_else(|| {
            rest.eq_ignore_ascii_case("textures/face.png")
                .then(|| include_bytes!("../assets/face.png").to_vec())
        });
    }
    if remote_or_device(name) {
        return None;
    }
    let folders = FOLDERS.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let path = Path::new(name);
    if path.is_absolute() || path.has_root() {
        let mut allowed = folders.clone();
        allowed.extend(asset_folders());
        return read_absolute(path, &allowed);
    }
    folders.iter().find_map(|dir| read_in(dir, name)).or_else(|| host_file(name))
}

#[derive(Default)]
struct HostFiles {
    on: bool,
    asked: std::collections::HashSet<String>,
    wanted: Vec<String>,
    got: std::collections::HashMap<String, std::sync::Arc<[u8]>>,
}

static HOST_FILES: Mutex<Option<HostFiles>> = Mutex::new(None);

pub fn use_host_files(on: bool) {
    let mut files = HOST_FILES.lock().unwrap_or_else(|e| e.into_inner());
    match (on, files.as_mut()) {
        (true, Some(f)) => f.on = true,
        (true, None) => *files = Some(HostFiles { on: true, ..HostFiles::default() }),
        (false, _) => *files = None,
    }
}

fn host_file(name: &str) -> Option<Vec<u8>> {
    let mut files = HOST_FILES.lock().unwrap_or_else(|e| e.into_inner());
    let files = files.as_mut().filter(|f| f.on)?;
    if let Some(bytes) = files.got.get(name) {
        return Some(bytes.to_vec());
    }
    if shared_name(name) && files.asked.insert(name.to_owned()) {
        files.wanted.push(name.to_owned());
    }
    None
}

pub fn shared_name(name: &str) -> bool {
    name.len() <= 200 && name.to_ascii_lowercase().ends_with(".obj") && inside_relative(name).is_some()
}

pub fn take_host_wants() -> Vec<String> {
    let mut files = HOST_FILES.lock().unwrap_or_else(|e| e.into_inner());
    files.as_mut().map(|f| std::mem::take(&mut f.wanted)).unwrap_or_default()
}

pub fn keep_host_file(name: &str, bytes: &[u8]) {
    let mut files = HOST_FILES.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(f) = files.as_mut()
        && f.asked.contains(name)
    {
        f.got.insert(name.to_owned(), bytes.into());
        drop(files);
        hub_asset_arrived();
    }
}

/// The asset number in an address such as `rbxassetid://123` or
/// `https://assets.example/asset/?id=123`, if `name` is one.
pub fn asset_id(name: &str) -> Option<String> {
    let name = name.trim();
    let lower = name.to_ascii_lowercase();
    let rest = if let Some(rest) = lower.strip_prefix("rbxassetid://") {
        rest
    } else if lower.starts_with("http://") || lower.starts_with("https://") {
        let at = lower.find("id=")?;
        &lower[at + 3..]
    } else {
        return None;
    };
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    (!digits.is_empty()).then_some(digits)
}

/// The folders asset files are looked for in: `assets` inside each folder.
pub fn asset_folders() -> Vec<PathBuf> {
    let folders = FOLDERS.lock().unwrap_or_else(|e| e.into_inner()).clone();
    folders.iter().map(|f| f.join("assets")).collect()
}

/// The file for asset number `id`: `id.ending` for the first of `endings`
/// found, or else a file called just `id`, or else the creators' library
/// file with that number (once the Hub has said which it is and it has
/// arrived).
pub fn find_asset(id: &str, endings: &[&str]) -> Option<Vec<u8>> {
    beside_game(id, endings).or_else(|| match library_file(id) {
        LibraryFile::Ready(bytes) => Some(bytes),
        LibraryFile::Waiting | LibraryFile::Missing => None,
    })
}

/// The file for asset number `id` in the game's own `assets` folders.
fn beside_game(id: &str, endings: &[&str]) -> Option<Vec<u8>> {
    let folders = asset_folders();
    endings
        .iter()
        .find_map(|e| folders.iter().find_map(|dir| read_in(dir, &format!("{id}.{e}"))))
        .or_else(|| folders.iter().find_map(|dir| read_in(dir, id)))
}

/// Numbers looked up in the creators' library on the Hub.
struct Library {
    lookup: fn(String),
    /// What the Hub said: the Hub file's address, or nothing by that number.
    found: std::collections::HashMap<String, Option<String>>,
    asked: std::collections::HashSet<String>,
}

static LIBRARY: Mutex<Option<Library>> = Mutex::new(None);

/// The most numbers kept from the Hub's answers before they're forgotten.
const LIBRARY_KEPT: usize = 20_000;

/// Looks asset numbers with no file beside the game up in the creators'
/// library: `lookup` is called once for each number (on whatever thread
/// asked), and the answer comes back through [`library_found`].
pub fn set_library(lookup: fn(String)) {
    *LIBRARY.lock().unwrap_or_else(|e| e.into_inner()) =
        Some(Library { lookup, found: Default::default(), asked: Default::default() });
}

/// Whether `address` names a Hub file (`asset://<hash>.<ending>`).
pub fn is_hub_address(address: &str) -> bool {
    address.strip_prefix(HUB_ASSET).is_some_and(|rest| {
        let (hash, ending) = rest.split_once('.').unwrap_or((rest, ""));
        hash.len() == 64
            && hash.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            && ending.len() <= 8
            && ending.bytes().all(|b| b.is_ascii_alphanumeric())
    })
}

/// The Hub's answer for library number `number`: the address of its file
/// (`asset://<hash>.<ending>`), or `None` when there is no such file.
pub fn library_found(number: &str, address: Option<String>) {
    {
        let mut library = LIBRARY.lock().unwrap_or_else(|e| e.into_inner());
        let Some(library) = library.as_mut() else { return };
        if library.found.len() >= LIBRARY_KEPT {
            library.found.clear();
            library.asked.clear();
        }
        library.found.insert(number.to_owned(), address.filter(|a| is_hub_address(a)));
    }
    hub_asset_arrived();
}

/// Asking the Hub about `number` failed (no network, say): it is asked
/// again the next time something wants it.
pub fn library_retry(number: &str) {
    {
        let mut library = LIBRARY.lock().unwrap_or_else(|e| e.into_inner());
        let Some(library) = library.as_mut() else { return };
        library.asked.remove(number);
    }
    hub_asset_arrived();
}

/// The library file a number names, as far as is known now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LibraryFile {
    Ready(Vec<u8>),
    /// Being looked up or fetched.
    Waiting,
    /// No such file, or no Hub to ask.
    Missing,
}

/// The Hub address for library number `id`, once known.
pub fn library_address(id: &str) -> Option<String> {
    let library = LIBRARY.lock().unwrap_or_else(|e| e.into_inner());
    library.as_ref()?.found.get(id).cloned().flatten()
}

/// The creators' library file with number `id`, looking it up (and then
/// fetching it) the first time.
pub fn library_file(id: &str) -> LibraryFile {
    if id.is_empty() || id.len() > 19 || !id.bytes().all(|b| b.is_ascii_digit()) {
        return LibraryFile::Missing;
    }
    let address = {
        let mut library = LIBRARY.lock().unwrap_or_else(|e| e.into_inner());
        let Some(library) = library.as_mut() else { return LibraryFile::Missing };
        match library.found.get(id) {
            Some(Some(address)) => address.clone(),
            Some(None) => return LibraryFile::Missing,
            None => {
                if library.asked.insert(id.to_owned()) {
                    (library.lookup)(id.to_owned());
                }
                return LibraryFile::Waiting;
            }
        }
    };
    match address.strip_prefix(HUB_ASSET).and_then(hub_asset) {
        Some(bytes) => LibraryFile::Ready(bytes),
        None if HUB_ASSETS.lock().unwrap_or_else(|e| e.into_inner()).is_some() => LibraryFile::Waiting,
        None => LibraryFile::Missing,
    }
}

/// A path relative to the folders or their `assets` folders.
fn find_file(relative: &str) -> Option<Vec<u8>> {
    let relative = relative.trim_start_matches('/');
    let folders = FOLDERS.lock().unwrap_or_else(|e| e.into_inner()).clone();
    folders.iter().chain(&asset_folders()).find_map(|dir| read_in(dir, relative))
}

/// The file a name means, trying `endings` for asset numbers.
pub fn bytes_for_kind(name: &str, endings: &[&str]) -> Option<Vec<u8>> {
    match asset_id(name) {
        Some(id) => find_asset(&id, endings),
        None => bytes_for(name),
    }
}

/// Where a game's animation files are: a Hub file (`asset://<hash>.anim`),
/// fetched like pictures, or for an asset number, a file beside the game
/// (`assets/<number>.rbxm`). See `playlibre_script::set_animation_files`.
pub fn animation_file(name: &str) -> playlibre_script::AnimationFile {
    use playlibre_script::AnimationFile;
    let name = name.trim();
    if name.get(..HUB_ASSET.len()).is_some_and(|p| p.eq_ignore_ascii_case(HUB_ASSET)) {
        let fetching = HUB_ASSETS.lock().unwrap_or_else(|e| e.into_inner()).is_some();
        return match bytes_for(name) {
            Some(bytes) => AnimationFile::Ready(bytes),
            None if fetching => AnimationFile::Waiting,
            None => AnimationFile::Missing,
        };
    }
    let Some(id) = asset_id(name) else { return AnimationFile::Missing };
    if let Some(bytes) = beside_game(&id, ANIMATION_ENDINGS) {
        return AnimationFile::Ready(bytes);
    }
    match library_file(&id) {
        LibraryFile::Ready(bytes) => AnimationFile::Ready(bytes),
        LibraryFile::Waiting => AnimationFile::Waiting,
        LibraryFile::Missing => AnimationFile::Missing,
    }
}

/// The endings an animation file beside a game may have.
pub const ANIMATION_ENDINGS: &[&str] = &["anim", "rbxm", "rbxmx"];

/// Decodes a PNG (or JPEG) into an image with 8-bit RGBA pixels.
/// The widest or tallest picture decoded, and the most pixels in one. A
/// small file can say it holds a vast picture; this keeps one from taking
/// gigabytes when it is unpacked (a phone would just close the app).
pub const MAX_PICTURE_SIDE: u32 = 8192;
pub const MAX_PICTURE_PIXELS: u64 = 4096 * 4096;

/// The width and height a PNG or JPEG file says it has, read from its
/// header without unpacking it.
pub fn picture_size(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        // The first chunk is IHDR: width then height, big-endian.
        let word = |at: usize| Some(u32::from_be_bytes(bytes.get(at..at + 4)?.try_into().ok()?));
        return (bytes.get(12..16) == Some(b"IHDR")).then(|| Some((word(16)?, word(20)?)))?;
    }
    if bytes.starts_with(&[0xFF, 0xD8]) {
        // Walk the markers to the first start-of-frame, which holds the size.
        let mut at = 2;
        while at + 4 <= bytes.len() {
            if bytes[at] != 0xFF {
                return None;
            }
            let marker = bytes[at + 1];
            if marker == 0xFF {
                at += 1;
                continue;
            }
            let len = u16::from_be_bytes([bytes[at + 2], bytes[at + 3]]) as usize;
            let frame = matches!(marker, 0xC0..=0xCF) && !matches!(marker, 0xC4 | 0xC8 | 0xCC);
            if frame {
                let b = bytes.get(at + 5..at + 9)?;
                let height = u16::from_be_bytes([b[0], b[1]]) as u32;
                let width = u16::from_be_bytes([b[2], b[3]]) as u32;
                return Some((width, height));
            }
            at += 2 + len;
        }
    }
    None
}

/// Whether a picture of this size may be decoded.
#[cfg(feature = "view")]
fn size_ok((width, height): (u32, u32)) -> bool {
    width > 0
        && height > 0
        && width <= MAX_PICTURE_SIDE
        && height <= MAX_PICTURE_SIDE
        && u64::from(width) * u64::from(height) <= MAX_PICTURE_PIXELS
}

#[cfg(feature = "view")]
pub fn decode(bytes: &[u8], sampler: ImageSampler) -> Option<Image> {
    if !picture_size(bytes).is_some_and(size_ok) {
        return None;
    }
    let image = Image::from_buffer(
        bytes,
        // A creator's own asset files may be JPEGs.
        ImageType::Extension(if bytes.starts_with(&[0xFF, 0xD8]) { "jpg" } else { "png" }),
        CompressedImageFormats::NONE,
        true,
        sampler,
        RenderAssetUsages::default(),
    )
    .ok()?;
    match image.texture_descriptor.format {
        TextureFormat::Rgba8UnormSrgb | TextureFormat::Rgba8Unorm => Some(image),
        _ => image.convert(TextureFormat::Rgba8UnormSrgb),
    }
}

/// The widest a picture on a part is drawn, in pixels: anything bigger is
/// scaled down when it's read. A phone or tablet has far less graphics
/// memory, and a part rarely covers more of its screen than this.
#[cfg(feature = "view")]
pub const MAX_SIDE: u32 = if cfg!(any(target_os = "android", target_os = "ios")) { 1024 } else { 2048 };

/// Decodes a picture for drawing on parts in the 3D view: no bigger than
/// [`MAX_SIDE`], with every smaller size made up front (so far-off and
/// slanted parts read a small one, which is quicker and doesn't shimmer),
/// and kept only on the graphics side once it's there, instead of a second
/// copy in memory.
#[cfg(feature = "view")]
pub fn decode_for_view(bytes: &[u8], sampler: ImageSampler) -> Option<Image> {
    let image = decode(bytes, ImageSampler::Default)?;
    let (width, height) = (image.width(), image.height());
    view_from_pixels(image.data?, width, height, sampler, false)
}

#[cfg(feature = "view")]
pub fn full_side(width: u32, height: u32) -> u32 {
    let mut side = width.max(height);
    while side > MAX_SIDE {
        side /= 2;
    }
    side
}

pub const ANISOTROPY: u16 = if cfg!(any(target_os = "android", target_os = "ios")) { 4 } else { 16 };

#[cfg(feature = "view")]
pub fn sharp_sampler(repeat: bool) -> ImageSampler {
    let mode = if repeat {
        bevy::image::ImageAddressMode::Repeat
    } else {
        bevy::image::ImageAddressMode::ClampToEdge
    };
    ImageSampler::Descriptor(bevy::image::ImageSamplerDescriptor {
        address_mode_u: mode,
        address_mode_v: mode,
        anisotropy_clamp: ANISOTROPY,
        ..bevy::image::ImageSamplerDescriptor::linear()
    })
}

#[cfg(feature = "view")]
pub fn decode_for_view_at(bytes: &[u8], sampler: ImageSampler, side: u32) -> Option<(Image, u32)> {
    let image = decode(bytes, ImageSampler::Default)?;
    let (width, height) = (image.width(), image.height());
    let full = full_side(width, height);
    let image =
        view_pixels(image.data?, width, height, sampler, false, PACK.load(Ordering::Relaxed), side.max(1))?;
    Some((image, full))
}

/// RGBA pixels as a picture for the 3D view, as [`decode_for_view`]
/// makes them. `data` pictures (bumps, roughness: numbers, not colours)
/// are averaged as they are, not as light, and aren't marked sRGB.
#[cfg(feature = "view")]
pub fn view_from_pixels(
    level: Vec<u8>,
    width: u32,
    height: u32,
    sampler: ImageSampler,
    data_picture: bool,
) -> Option<Image> {
    view_pixels(level, width, height, sampler, data_picture, PACK.load(Ordering::Relaxed), MAX_SIDE)
}

#[cfg(feature = "view")]
pub fn view_from_pixels_at(
    level: Vec<u8>,
    width: u32,
    height: u32,
    sampler: ImageSampler,
    data_picture: bool,
    side: u32,
) -> Option<(Image, u32)> {
    let full = full_side(width, height);
    let image =
        view_pixels(level, width, height, sampler, data_picture, PACK.load(Ordering::Relaxed), side.max(1))?;
    Some((image, full))
}

#[cfg(feature = "view")]
fn view_pixels(
    mut level: Vec<u8>,
    mut width: u32,
    mut height: u32,
    sampler: ImageSampler,
    data_picture: bool,
    pack: u8,
    max: u32,
) -> Option<Image> {
    if level.len() != (width * height * 4) as usize || width == 0 || height == 0 {
        return None;
    }
    let shrink = if data_picture { halve_plain } else { halve };
    while width.max(height) > max.min(MAX_SIDE) {
        (level, width, height) = shrink(&level, width, height);
    }
    let block = if pack == ASTC { ASTC_BLOCK } else { 4 };
    let pack = if data_picture || width < block || height < block { PLAIN } else { pack };
    if pack != PLAIN && !(width.is_multiple_of(block) && height.is_multiple_of(block)) {
        (level, width, height) = to_blocks(&level, width, height, block);
    }
    let solid = level.as_chunks::<4>().0.iter().all(|p| p[3] == 255);
    let mut data = Vec::new();
    let mut levels = 0;
    let (mut w, mut h) = (width, height);
    loop {
        match pack {
            ETC2 => data.extend(crate::etc::encode(&level, w, h, !solid)),
            BC => data.extend(crate::bc::encode(&level, w, h, !solid)),
            ASTC => data.extend(astc_encode(&level, w, h, !solid)?),
            _ => data.extend_from_slice(&level),
        }
        levels += 1;
        if w == 1 && h == 1 {
            break;
        }
        (level, w, h) = shrink(&level, w, h);
    }
    let format = match (pack, solid, data_picture) {
        (ASTC, _, _) => ASTC_FORMAT,
        (ETC2, true, _) => TextureFormat::Etc2Rgb8UnormSrgb,
        (ETC2, false, _) => TextureFormat::Etc2Rgba8UnormSrgb,
        (BC, true, _) => TextureFormat::Bc1RgbaUnormSrgb,
        (BC, false, _) => TextureFormat::Bc3RgbaUnormSrgb,
        (_, _, true) => TextureFormat::Rgba8Unorm,
        (_, _, false) => TextureFormat::Rgba8UnormSrgb,
    };
    Some(view_image(data, width, height, format, levels, sampler))
}

#[cfg(feature = "view")]
fn view_image(
    data: Vec<u8>,
    width: u32,
    height: u32,
    format: TextureFormat,
    levels: u32,
    sampler: ImageSampler,
) -> Image {
    let mut image = Image::new_uninit(
        bevy::render::render_resource::Extent3d { width, height, depth_or_array_layers: 1 },
        bevy::render::render_resource::TextureDimension::D2,
        format,
        RenderAssetUsages::RENDER_WORLD,
    );
    image.texture_descriptor.mip_level_count = levels;
    image.data = Some(data);
    image.sampler = sampler;
    image
}

#[cfg(feature = "view")]
const FORMATS: [TextureFormat; 7] = [
    TextureFormat::Rgba8UnormSrgb,
    TextureFormat::Rgba8Unorm,
    TextureFormat::Etc2Rgb8UnormSrgb,
    TextureFormat::Etc2Rgba8UnormSrgb,
    ASTC_FORMAT,
    TextureFormat::Bc1RgbaUnormSrgb,
    TextureFormat::Bc3RgbaUnormSrgb,
];

#[cfg(feature = "view")]
pub(crate) async fn view_picture(
    name: String,
    sampler: ImageSampler,
    side: u32,
) -> Option<(Image, u32, bool)> {
    let bytes = bytes_for(&name)?;
    #[cfg(target_arch = "wasm32")]
    {
        let mut w = crate::offload::Writer::default();
        w.u8(PACK.load(Ordering::Relaxed));
        w.u32(side);
        w.bytes(&bytes);
        if let Some(out) = crate::offload::call(crate::offload::PICTURE, w.0).await {
            return picture_done(out, sampler);
        }
    }
    view_picture_now(&bytes, sampler, side, PACK.load(Ordering::Relaxed))
}

#[cfg(feature = "view")]
fn view_picture_now(bytes: &[u8], sampler: ImageSampler, side: u32, pack: u8) -> Option<(Image, u32, bool)> {
    let kept = if pack != PLAIN { packed_name(bytes, side, pack) } else { None };
    if let Some(name) = &kept
        && let Some(done) = read_packed(name).and_then(|out| picture_done(out, sampler.clone()))
    {
        return Some(done);
    }
    let image = decode(bytes, ImageSampler::Default)?;
    let (width, height) = (image.width(), image.height());
    let pixels = image.data?;
    let solid = pixels.as_chunks::<4>().0.iter().all(|p| p[3] == 255);
    let image = view_pixels(pixels, width, height, sampler, false, pack, side.max(1))?;
    let full = full_side(width, height);
    if let Some(name) = kept {
        keep_packed(&name, &picture_bytes(&image, full, solid));
    }
    Some((image, full, solid))
}

#[cfg(feature = "view")]
static PACKED: Mutex<Option<(PathBuf, [u8; 32])>> = Mutex::new(None);

#[cfg(feature = "view")]
const PACKED_MOST: u64 = 256 << 20;

#[cfg(feature = "view")]
pub fn set_packed_dir(dir: PathBuf) {
    if IN_MEMORY {
        return;
    }
    let Some(key) = cache_key(&dir) else { return };
    *PACKED.lock().unwrap_or_else(|e| e.into_inner()) = Some((dir.clone(), key));
    let _ = std::thread::Builder::new().name("pictures".into()).spawn(move || trim_packed(&dir, PACKED_MOST));
}

#[cfg(feature = "view")]
fn packed_name(bytes: &[u8], side: u32, pack: u8) -> Option<String> {
    use blake2::{Blake2s256, Digest};
    PACKED.lock().unwrap_or_else(|e| e.into_inner()).as_ref()?;
    let hash = Blake2s256::digest(bytes);
    let hex: String = hash[..16].iter().map(|b| format!("{b:02x}")).collect();
    Some(format!("{hex}-{}-{pack}", side.max(1)))
}

#[cfg(feature = "view")]
fn read_packed(name: &str) -> Option<Vec<u8>> {
    let (dir, key) = PACKED.lock().unwrap_or_else(|e| e.into_inner()).clone()?;
    let path = dir.join(format!("{name}.{SEALED}"));
    let bytes = open(&key, name, &read_file(&path)?)?;
    let _ = std::fs::File::options()
        .write(true)
        .open(&path)
        .and_then(|f| f.set_modified(std::time::SystemTime::now()));
    Some(bytes)
}

#[cfg(feature = "view")]
fn keep_packed(name: &str, bytes: &[u8]) {
    let Some((dir, key)) = PACKED.lock().unwrap_or_else(|e| e.into_inner()).clone() else { return };
    keep_sealed(&dir, Some(&key), name, bytes);
}

#[cfg(feature = "view")]
fn trim_packed(dir: &Path, most: u64) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let mut files: Vec<_> = entries
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == SEALED))
        .filter_map(|e| {
            let meta = e.metadata().ok()?;
            Some((meta.modified().ok()?, meta.len(), e.path()))
        })
        .collect();
    files.sort_by(|a, b| b.0.cmp(&a.0));
    let mut total = 0;
    for (_, len, path) in files {
        total += len;
        if total > most {
            let _ = std::fs::remove_file(path);
        }
    }
}

#[cfg(feature = "view")]
pub(crate) fn picture_work(job: &[u8]) -> Vec<u8> {
    let mut r = crate::offload::Reader(job);
    let (Some(pack), Some(side), Some(bytes)) = (r.u8(), r.u32(), r.bytes()) else { return vec![0] };
    let Some((image, full, solid)) = view_picture_now(bytes, ImageSampler::Default, side, pack) else {
        return vec![0];
    };
    picture_bytes(&image, full, solid)
}

#[cfg(feature = "view")]
fn picture_bytes(image: &Image, full: u32, solid: bool) -> Vec<u8> {
    let format = FORMATS.iter().position(|f| *f == image.texture_descriptor.format).unwrap_or(0);
    let (width, height, levels) = (image.width(), image.height(), image.texture_descriptor.mip_level_count);
    let mut w = crate::offload::Writer(image.data.clone().unwrap_or_default());
    w.0.reserve_exact(PICTURE_TAIL);
    w.u8(format as u8);
    w.u32(width);
    w.u32(height);
    w.u32(levels);
    w.u32(full);
    w.u8(u8::from(solid));
    w.u8(1);
    w.0
}

#[cfg(feature = "view")]
const PICTURE_TAIL: usize = 19;

#[cfg(feature = "view")]
fn picture_done(mut out: Vec<u8>, sampler: ImageSampler) -> Option<(Image, u32, bool)> {
    let at = out.len().checked_sub(PICTURE_TAIL)?;
    let mut r = crate::offload::Reader(&out[at..]);
    let format = *FORMATS.get(usize::from(r.u8()?))?;
    let (width, height, levels, full) = (r.u32()?, r.u32()?, r.u32()?, r.u32()?);
    let solid = r.u8()? != 0;
    (r.u8()? == 1).then_some(())?;
    out.truncate(at);
    Some((view_image(out, width, height, format, levels, sampler), full, solid))
}

#[cfg(feature = "view")]
static PACK: AtomicU8 = AtomicU8::new(PLAIN);

#[cfg(feature = "view")]
const PLAIN: u8 = 0;
#[cfg(feature = "view")]
const ETC2: u8 = 1;
#[cfg(feature = "view")]
const ASTC: u8 = 2;
#[cfg(feature = "view")]
const BC: u8 = 3;

#[cfg(feature = "view")]
const ASTC_BLOCK: u32 = 6;

#[cfg(feature = "view")]
const ASTC_FORMAT: TextureFormat = TextureFormat::Astc {
    block: bevy::render::render_resource::AstcBlock::B6x6,
    channel: bevy::render::render_resource::AstcChannel::UnormSrgb,
};

#[cfg(feature = "view")]
const HAS_ASTC: bool = cfg!(all(target_arch = "aarch64", any(target_os = "android", target_os = "ios")));

#[cfg(all(
    feature = "view",
    any(
        all(target_arch = "aarch64", any(target_os = "android", target_os = "ios")),
        all(test, target_arch = "x86_64")
    )
))]
fn astc_encode(pixels: &[u8], width: u32, height: u32, alpha: bool) -> Option<Vec<u8>> {
    crate::astc::encode(pixels, width, height, alpha)
}

#[cfg(all(
    feature = "view",
    not(any(
        all(target_arch = "aarch64", any(target_os = "android", target_os = "ios")),
        all(test, target_arch = "x86_64")
    ))
))]
fn astc_encode(_: &[u8], _: u32, _: u32, _: bool) -> Option<Vec<u8>> {
    None
}

#[cfg(feature = "view")]
fn pick_pack(phone: bool, web: bool, astc: bool, formats: CompressedImageFormats) -> u8 {
    if web && !phone && formats.contains(CompressedImageFormats::BC) {
        BC
    } else if !phone && !web {
        PLAIN
    } else if astc && formats.contains(CompressedImageFormats::ASTC_LDR) {
        ASTC
    } else if formats.contains(CompressedImageFormats::ETC2) {
        ETC2
    } else {
        PLAIN
    }
}

#[cfg(feature = "view")]
pub fn use_gpu_formats(formats: CompressedImageFormats, phone: bool) {
    let phone = phone || cfg!(any(target_os = "android", target_os = "ios"));
    PACK.store(pick_pack(phone, crate::physics::WEB, HAS_ASTC, formats), Ordering::Relaxed);
}

#[cfg(feature = "view")]
pub fn note_gpu_formats(
    support: Option<bevy::prelude::Res<bevy::image::CompressedImageFormatSupport>>,
    quality: Option<bevy::prelude::Res<crate::view::GraphicsQuality>>,
) {
    let phone = quality.is_some_and(|q| q.is_phone());
    use_gpu_formats(support.map_or(CompressedImageFormats::NONE, |s| s.0), phone);
}

#[cfg(feature = "view")]
fn to_blocks(pixels: &[u8], width: u32, height: u32, block: u32) -> (Vec<u8>, u32, u32) {
    let (w, h) = (width / block * block, height / block * block);
    let mut out = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        let sy = ((y as f32 + 0.5) * height as f32 / h as f32 - 0.5).max(0.0);
        let (y0, fy) = (sy as u32, sy.fract());
        let y1 = (y0 + 1).min(height - 1);
        for x in 0..w {
            let sx = ((x as f32 + 0.5) * width as f32 / w as f32 - 0.5).max(0.0);
            let (x0, fx) = (sx as u32, sx.fract());
            let x1 = (x0 + 1).min(width - 1);
            let at = |x: u32, y: u32, c: usize| f32::from(pixels[((y * width + x) * 4) as usize + c]);
            for c in 0..4 {
                let top = at(x0, y0, c) + (at(x1, y0, c) - at(x0, y0, c)) * fx;
                let bottom = at(x0, y1, c) + (at(x1, y1, c) - at(x0, y1, c)) * fx;
                out.push((top + (bottom - top) * fy).round() as u8);
            }
        }
    }
    (out, w, h)
}

/// Brightness of each sRGB byte as light (pictures are averaged as light,
/// or they'd darken as they shrink).
#[cfg(feature = "view")]
fn to_light() -> &'static [f32; 256] {
    static TABLE: std::sync::OnceLock<[f32; 256]> = std::sync::OnceLock::new();
    TABLE.get_or_init(|| {
        std::array::from_fn(|i| {
            let c = i as f32 / 255.0;
            if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
        })
    })
}

/// The sRGB byte for an amount of light (0 to 1), from a table of 4096 steps.
#[cfg(feature = "view")]
fn from_light(light: f32) -> u8 {
    static TABLE: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    let table = TABLE.get_or_init(|| {
        (0..4096)
            .map(|i| {
                let l = i as f32 / 4095.0;
                let c = if l <= 0.003_130_8 { l * 12.92 } else { 1.055 * l.powf(1.0 / 2.4) - 0.055 };
                (c * 255.0).round().clamp(0.0, 255.0) as u8
            })
            .collect()
    });
    table[(light.clamp(0.0, 1.0) * 4095.0).round() as usize]
}

/// RGBA pixels at half the size each way, `times` over.
#[cfg(feature = "view")]
pub fn smaller(mut size: [usize; 2], mut pixels: Vec<u8>, times: u32) -> ([usize; 2], Vec<u8>) {
    for _ in 0..times {
        let (half, w, h) = halve(&pixels, size[0] as u32, size[1] as u32);
        (size, pixels) = ([w as usize, h as usize], half);
    }
    (size, pixels)
}

/// RGBA pixels at half the size each way (an odd last row or column is
/// folded into the one before), each the average of the up to four it covers.
#[cfg(feature = "view")]
fn halve(pixels: &[u8], width: u32, height: u32) -> (Vec<u8>, u32, u32) {
    let light = to_light();
    let (w, h) = ((width / 2).max(1), (height / 2).max(1));
    let mut out = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        let rows =
            if height == 1 { 0..1 } else { y * 2..(y * 2 + 2 + u32::from(y + 1 == h && height % 2 == 1)) };
        for x in 0..w {
            let cols =
                if width == 1 { 0..1 } else { x * 2..(x * 2 + 2 + u32::from(x + 1 == w && width % 2 == 1)) };
            let mut sum = [0.0f32; 4];
            let mut n = 0.0;
            for py in rows.clone() {
                for px in cols.clone() {
                    let i = ((py * width + px) * 4) as usize;
                    let p = &pixels[i..i + 4];
                    // Weighted by how solid each is, so see-through pixels'
                    // colour doesn't bleed into the edge.
                    let a = f32::from(p[3]) / 255.0;
                    for c in 0..3 {
                        sum[c] += light[p[c] as usize] * a;
                    }
                    sum[3] += a;
                    n += 1.0;
                }
            }
            let a = sum[3] / n;
            for c in sum.iter().take(3) {
                out.push(if sum[3] > 0.0 { from_light(c / sum[3]) } else { 0 });
            }
            out.push((a * 255.0).round() as u8);
        }
    }
    (out, w, h)
}

/// Like [`halve`], for pictures of numbers: each byte averaged as it is.
#[cfg(feature = "view")]
fn halve_plain(pixels: &[u8], width: u32, height: u32) -> (Vec<u8>, u32, u32) {
    let (w, h) = ((width / 2).max(1), (height / 2).max(1));
    let mut out = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let mut sum = [0u32; 4];
            let mut n = 0;
            for py in (y * 2)..(y * 2 + 2).min(height) {
                for px in (x * 2)..(x * 2 + 2).min(width) {
                    let i = ((py * width + px) * 4) as usize;
                    for (c, total) in sum.iter_mut().enumerate() {
                        *total += u32::from(pixels[i + c]);
                    }
                    n += 1;
                }
            }
            out.extend(sum.map(|t| (t / n.max(1)) as u8));
        }
    }
    (out, w, h)
}

#[cfg(feature = "view")]
pub(crate) enum Got<T = bevy::asset::Handle<Image>> {
    Ready(T),
    Missing,
    Loading,
}

#[cfg(feature = "view")]
type Load = bevy::tasks::Task<Option<(Image, u32)>>;

#[cfg(feature = "view")]
pub(crate) struct Loads<K> {
    pub(crate) loaded: std::collections::HashMap<K, Option<bevy::asset::Handle<Image>>>,
    loading: std::collections::HashMap<K, (Load, bool)>,
}

#[cfg(feature = "view")]
impl<K> Default for Loads<K> {
    fn default() -> Self {
        Self { loaded: Default::default(), loading: Default::default() }
    }
}

#[cfg(feature = "view")]
impl<K: Clone + Eq + std::hash::Hash> Loads<K> {
    pub(crate) fn forget_unused(&mut self) {
        self.loaded.retain(|_, p| p.as_ref().is_none_or(crate::view::in_use));
    }

    pub(crate) fn forget(&mut self, forget: Forget) {
        match forget {
            Forget::All => {
                self.loaded.clear();
                self.loading.clear();
            }
            Forget::Missing => {
                self.loaded.retain(|_, p| p.is_some());
                for (_, again) in self.loading.values_mut() {
                    *again = true;
                }
            }
            Forget::Nothing => {}
        }
    }

    pub(crate) fn poll(
        &mut self,
        images: &mut bevy::asset::Assets<Image>,
        mut added: impl FnMut(&K, &bevy::asset::Handle<Image>, &Image, u32),
    ) -> bool {
        if self.loading.is_empty() {
            return false;
        }
        let loaded = &mut self.loaded;
        let mut arrived = false;
        self.loading.retain(|key, (task, again)| {
            if !task.is_finished() {
                return true;
            }
            arrived = true;
            match bevy::tasks::block_on(bevy::tasks::poll_once(task)).flatten() {
                Some((image, full)) => {
                    let handle = images.add(image);
                    if let Some(image) = images.get(&handle) {
                        added(key, &handle, image, full);
                    }
                    loaded.insert(key.clone(), Some(handle));
                }
                None if *again => {}
                None => {
                    loaded.insert(key.clone(), None);
                }
            }
            false
        });
        arrived
    }

    pub(crate) fn get(
        &mut self,
        key: &K,
        load: impl bevy::tasks::ConditionalSendFuture<Output = Option<(Image, u32)>> + 'static,
    ) -> Got {
        if let Some(found) = self.loaded.get(key) {
            return found.clone().map_or(Got::Missing, Got::Ready);
        }
        if !self.loading.contains_key(key) {
            let pool = bevy::tasks::AsyncComputeTaskPool::get_or_init(bevy::tasks::TaskPool::default);
            self.loading.insert(key.clone(), (pool.spawn(load), false));
        }
        Got::Loading
    }
}

/// A PNG's size and pixels (RGBA, 8 bits each, row by row).
#[cfg(feature = "view")]
pub fn decode_png(bytes: &[u8]) -> Option<([usize; 2], Vec<u8>)> {
    let image = decode(bytes, ImageSampler::Default)?;
    let size = [image.width() as usize, image.height() as usize];
    let data = image.data?;
    (data.len() == size[0] * size[1] * 4).then_some((size, data))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_for_parts_come_with_every_smaller_size() {
        let bytes = bytes_for(&format!("{BUILT_IN}coin")).unwrap();
        let image = decode_for_view(&bytes, ImageSampler::linear()).unwrap();
        // 64, 32, 16, 8, 4, 2 and 1 pixels wide.
        assert_eq!(image.texture_descriptor.mip_level_count, 7);
        let total: u32 = (0..7).map(|l| (64u32 >> l).pow(2) * 4).sum();
        assert_eq!(image.data.as_ref().map(Vec::len), Some(total as usize));
        assert_eq!(image.asset_usage, RenderAssetUsages::RENDER_WORLD);
        // The smallest is the whole coin averaged: partly see-through, gold.
        let last = &image.data.as_ref().unwrap()[total as usize - 4..];
        assert!(last[3] > 0 && last[3] < 255, "{last:?}");
        assert!(last[0] > last[2], "{last:?}");
    }

    #[test]
    fn pictures_from_a_worker_come_back_whole() {
        let bytes = bytes_for(&format!("{BUILT_IN}baize")).unwrap();
        let mut job = crate::offload::Writer::default();
        job.u8(0);
        job.u32(128);
        job.bytes(&bytes);
        let (image, full, solid) = picture_done(picture_work(&job.0), ImageSampler::linear()).unwrap();
        let (here, here_full, here_solid) =
            view_picture_now(&bytes, ImageSampler::linear(), 128, PLAIN).unwrap();
        assert_eq!(
            (image.width(), image.height(), full, solid),
            (here.width(), here.height(), here_full, here_solid)
        );
        assert_eq!(image.texture_descriptor.mip_level_count, here.texture_descriptor.mip_level_count);
        assert_eq!(image.data, here.data);
        assert!(picture_done(vec![0], ImageSampler::linear()).is_none());
    }

    #[test]
    fn packed_pictures_are_kept_for_next_time() {
        let dir = std::env::temp_dir().join(format!("packed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        set_packed_dir(dir.clone());
        let bytes = bytes_for(&format!("{BUILT_IN}baize")).unwrap();
        let (first, full, solid) = view_picture_now(&bytes, ImageSampler::linear(), 256, ETC2).unwrap();
        let kept = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == SEALED))
            .count();
        assert_eq!(kept, 1);
        let (again, again_full, again_solid) =
            view_picture_now(&bytes, ImageSampler::linear(), 256, ETC2).unwrap();
        assert_eq!((full, solid), (again_full, again_solid));
        assert_eq!(first.texture_descriptor, again.texture_descriptor);
        assert_eq!(first.data, again.data);
        trim_packed(&dir, 0);
        assert!(read_packed(&packed_name(&bytes, 256, ETC2).unwrap()).is_none());
        *PACKED.lock().unwrap() = None;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pictures_can_start_small() {
        let bytes = bytes_for(&format!("{BUILT_IN}baize")).unwrap();
        let (image, full) = decode_for_view_at(&bytes, ImageSampler::linear(), 128).unwrap();
        assert_eq!((image.width(), image.height(), full), (128, 128, 512));
        assert_eq!(image.texture_descriptor.mip_level_count, 8);
        let (image, _) = decode_for_view_at(&bytes, ImageSampler::linear(), 4096).unwrap();
        assert_eq!(image.width(), 512);
    }

    #[test]
    fn only_phones_pack_pictures() {
        use_gpu_formats(CompressedImageFormats::NONE, true);
        assert_eq!(PACK.load(Ordering::Relaxed), PLAIN);
        let both = CompressedImageFormats::ETC2 | CompressedImageFormats::ASTC_LDR;
        assert_eq!(pick_pack(false, false, true, both), PLAIN);
        assert_eq!(pick_pack(true, false, true, both), ASTC);
        assert_eq!(pick_pack(true, false, false, both), ETC2);
        assert_eq!(pick_pack(true, false, true, CompressedImageFormats::ETC2), ETC2);
        assert_eq!(pick_pack(true, false, true, CompressedImageFormats::NONE), PLAIN);
        let all = both | CompressedImageFormats::BC;
        assert_eq!(pick_pack(false, false, false, all), PLAIN);
        assert_eq!(pick_pack(false, true, false, all), BC);
        assert_eq!(pick_pack(false, true, false, both), ETC2);
        assert_eq!(pick_pack(false, true, false, CompressedImageFormats::NONE), PLAIN);
        assert_eq!(pick_pack(true, true, false, all), ETC2);
        if cfg!(any(target_os = "android", target_os = "ios")) {
            return;
        }
        use_gpu_formats(both, false);
        assert_eq!(PACK.load(Ordering::Relaxed), PLAIN);
    }

    #[test]
    fn packed_levels_are_whole_blocks() {
        let pixels = vec![200u8; 162 * 252 * 4];
        let image = view_pixels(pixels, 162, 252, ImageSampler::linear(), false, ETC2, MAX_SIDE).unwrap();
        assert_eq!(image.texture_descriptor.format, TextureFormat::Etc2Rgba8UnormSrgb);
        assert_eq!((image.width(), image.height()), (160, 252));
        assert_eq!(image.texture_descriptor.mip_level_count, 8);
        let blocks: u32 =
            (0..8).map(|l| (160u32 >> l).max(1).div_ceil(4) * (252u32 >> l).max(1).div_ceil(4)).sum();
        assert_eq!(image.data.as_ref().map(Vec::len), Some(blocks as usize * 16));
        let solid = [[90u8, 120, 30, 255]; 64].concat();
        let image = view_pixels(solid.clone(), 8, 8, ImageSampler::linear(), false, ETC2, MAX_SIDE).unwrap();
        assert_eq!(image.texture_descriptor.format, TextureFormat::Etc2Rgb8UnormSrgb);
        let bumps = view_pixels(solid, 8, 8, ImageSampler::linear(), true, ETC2, MAX_SIDE).unwrap();
        assert_eq!(bumps.texture_descriptor.format, TextureFormat::Rgba8Unorm);
    }

    #[test]
    fn bc_levels_are_whole_blocks() {
        let pixels = vec![200u8; 162 * 252 * 4];
        let image = view_pixels(pixels, 162, 252, ImageSampler::linear(), false, BC, MAX_SIDE).unwrap();
        assert_eq!(image.texture_descriptor.format, TextureFormat::Bc3RgbaUnormSrgb);
        assert_eq!((image.width(), image.height()), (160, 252));
        let blocks: u32 =
            (0..8).map(|l| (160u32 >> l).max(1).div_ceil(4) * (252u32 >> l).max(1).div_ceil(4)).sum();
        assert_eq!(image.data.as_ref().map(Vec::len), Some(blocks as usize * 16));
        let solid = [[90u8, 120, 30, 255]; 64].concat();
        let image = view_pixels(solid, 8, 8, ImageSampler::linear(), false, BC, MAX_SIDE).unwrap();
        assert_eq!(image.texture_descriptor.format, TextureFormat::Bc1RgbaUnormSrgb);
        let bytes = bytes_for(&format!("{BUILT_IN}baize")).unwrap();
        let (image, full, solid) = view_picture_now(&bytes, ImageSampler::linear(), 256, BC).unwrap();
        let (back, _, _) = picture_done(picture_bytes(&image, full, solid), ImageSampler::linear()).unwrap();
        assert_eq!(back.texture_descriptor.format, image.texture_descriptor.format);
        assert_eq!(back.data, image.data);
    }

    #[cfg(target_arch = "x86_64")]
    #[test]
    fn astc_levels_are_whole_blocks() {
        let pixels = vec![200u8; 130 * 128 * 4];
        let image = view_pixels(pixels, 130, 128, ImageSampler::linear(), false, ASTC, MAX_SIDE).unwrap();
        assert_eq!(image.texture_descriptor.format, ASTC_FORMAT);
        assert_eq!((image.width(), image.height()), (126, 126));
        assert_eq!(image.texture_descriptor.mip_level_count, 7);
        let blocks: u32 = (0..7).map(|l| (126u32 >> l).max(1).div_ceil(6).pow(2)).sum();
        assert_eq!(image.data.as_ref().map(Vec::len), Some(blocks as usize * 16));
        let small = vec![200u8; 4 * 4 * 4];
        let image = view_pixels(small, 4, 4, ImageSampler::linear(), false, ASTC, MAX_SIDE).unwrap();
        assert_eq!(image.texture_descriptor.format, TextureFormat::Rgba8UnormSrgb);
    }

    #[cfg(target_arch = "x86_64")]
    #[test]
    fn astc_pictures_come_back_whole() {
        let bytes = bytes_for(&format!("{BUILT_IN}baize")).unwrap();
        let (image, full, solid) = view_picture_now(&bytes, ImageSampler::linear(), 256, ASTC).unwrap();
        let (back, back_full, back_solid) =
            picture_done(picture_bytes(&image, full, solid), ImageSampler::linear()).unwrap();
        assert_eq!(back.texture_descriptor.format, ASTC_FORMAT);
        assert_eq!((back.width(), back_full, back_solid), (252, full, solid));
        assert_eq!(back.data, image.data);
    }

    #[test]
    fn halving_keeps_flat_colour_and_odd_sizes() {
        let grey = [[200u8, 100, 50, 255]; 15].concat();
        let (half, w, h) = halve(&grey, 5, 3);
        assert_eq!((w, h), (2, 1));
        assert_eq!(&half[..4], &[200, 100, 50, 255]);
        assert_eq!(&half[4..], &[200, 100, 50, 255]);
        let (one, w, h) = halve(&[10, 20, 30, 255], 1, 1);
        assert_eq!((w, h, one), (1, 1, vec![10, 20, 30, 255]));
    }

    #[test]
    fn big_pictures_are_scaled_down() {
        let side = MAX_SIDE * 2;
        let (half, w, h) = halve(&vec![255; (side * 8 * 4) as usize], side, 8);
        assert_eq!((w, h, half.len()), (MAX_SIDE, 4, (MAX_SIDE * 4 * 4) as usize));
    }

    #[test]
    fn built_in_pictures_decode() {
        for (name, _) in PICTURES {
            let bytes = bytes_for(&format!("{BUILT_IN}{name}")).expect("built in");
            let (size, pixels) = decode_png(&bytes).expect("decodes");
            let want = match *name {
                n if n.starts_with("card-") => [162, 252],
                "baize" => [512, 512],
                n if n.starts_with("chess-") || n.starts_with("c4-") || n.starts_with("draughts-") => {
                    [128, 128]
                }
                _ => [64, 64],
            };
            assert_eq!(size, want, "{name}");
            assert_eq!(pixels.len(), size[0] * size[1] * 4);
        }
        // The coin's corners are see-through and its middle is gold.
        let (_, pixels) = decode_png(PICTURES[0].1).unwrap();
        assert_eq!(pixels[3], 0);
        let middle = (32 * 64 + 40) * 4;
        assert!(pixels[middle] > 150 && pixels[middle + 3] == 255, "{:?}", &pixels[middle..middle + 4]);
        assert!(bytes_for("playlibre://nothing").is_none());
        assert!(bytes_for("  ").is_none());
    }

    #[test]
    fn asset_numbers_are_found_in_addresses() {
        assert_eq!(asset_id("rbxassetid://12345").as_deref(), Some("12345"));
        assert_eq!(asset_id(" rbxassetid://77/ ").as_deref(), Some("77"));
        assert_eq!(asset_id("http://assets.example/asset/?id=987").as_deref(), Some("987"));
        assert_eq!(asset_id("https://assets.example/asset?id=5&v=2").as_deref(), Some("5"));
        assert_eq!(asset_id("coin.png"), None);
        assert_eq!(asset_id("rbxassetid://"), None);
        assert!(find_file("../secret").is_none());
    }

    #[test]
    fn pictures_that_claim_to_be_huge_are_not_unpacked() {
        let (_, bytes) = PICTURES[0];
        assert_eq!(picture_size(bytes), Some((64, 64)));
        assert_eq!(picture_size(include_bytes!("../assets/cards/baize.jpg")), Some((512, 512)));
        // A real PNG header that says 60000 by 60000 pixels.
        let mut bomb = bytes.to_vec();
        bomb[16..20].copy_from_slice(&60_000u32.to_be_bytes());
        bomb[20..24].copy_from_slice(&60_000u32.to_be_bytes());
        assert_eq!(picture_size(&bomb), Some((60_000, 60_000)));
        assert!(decode(&bomb, ImageSampler::Default).is_none());
        assert!(decode(b"not a picture", ImageSampler::Default).is_none());
    }

    #[test]
    fn a_game_cant_read_files_outside_its_folders() {
        let root = std::env::temp_dir().join(format!("playlibre-pictures-{}", std::process::id()));
        let game = root.join("game");
        let outside = root.join("private");
        std::fs::create_dir_all(&game).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(game.join("ok.png"), b"inside").unwrap();
        std::fs::write(outside.join("secret.png"), b"secret").unwrap();
        let folders = vec![game.clone()];
        assert_eq!(read_in(&game, "ok.png").as_deref(), Some(&b"inside"[..]));
        assert!(read_in(&game, "../private/secret.png").is_none());
        assert!(read_in(&game, "..\\private\\secret.png").is_none());
        assert_eq!(read_absolute(&game.join("ok.png"), &folders).as_deref(), Some(&b"inside"[..]));
        assert!(read_absolute(&outside.join("secret.png"), &folders).is_none());
        assert!(read_absolute(&game.join("../private/secret.png"), &folders).is_none());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(outside.join("secret.png"), game.join("link.png")).unwrap();
            assert!(read_in(&game, "link.png").is_none(), "a link out of the folder is not followed");
            assert!(read_absolute(Path::new("/dev/zero"), &[PathBuf::from("/dev")]).is_none());
        }
        for share in ["\\\\evil\\share\\x.png", "//evil/share/x.png", "\\\\?\\C:\\x.png", "\\\\.\\pipe\\x"] {
            assert!(remote_or_device(share), "{share}");
            assert!(inside_relative(share).is_none(), "{share}");
        }
        assert!(!remote_or_device("images/coin.png"));
        let _ = std::fs::remove_dir_all(&root);
    }
}
