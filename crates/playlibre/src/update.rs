//! Updates from GitHub releases, checked against a signed `latest.json`.
//!
//! The manifest carries an `expires` time (seconds since 1970) that the
//! release workflow sets and a daily workflow pushes forward, re-signing it.
//! A manifest past it is refused, so someone between a player and GitHub
//! can't keep serving an old signed one to hold back updates.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use data_encoding::{BASE64, HEXLOWER};
use ed25519_dalek::{Signature, VerifyingKey};
use sha2::{Digest, Sha256};

pub const VERSION: &str = match option_env!("PLAYLIBRE_VERSION") {
    Some(v) => v,
    None => env!("CARGO_PKG_VERSION"),
};

pub fn tag() -> String {
    if VERSION.starts_with(|c: char| c.is_ascii_digit()) { format!("v{VERSION}") } else { VERSION.to_owned() }
}

const RELEASES: &str = "https://github.com/llamasjc/playlibre/releases";
const KEY: &str = "eZLyPH2I3vxefEog220wBtSrI3CxSLCMkgKWyRKv0xY=";

static READY: Mutex<Option<Staged>> = Mutex::new(None);
static CHECKING: AtomicBool = AtomicBool::new(false);
static CHECKED: AtomicBool = AtomicBool::new(false);
static DOWNLOADING: AtomicBool = AtomicBool::new(false);
static ASKED: AtomicBool = AtomicBool::new(false);
/// The newest version out, when it is newer than this copy.
static LATEST: Mutex<Option<String>> = Mutex::new(None);
/// Why the last check or download failed.
static FAILED: Mutex<Option<String>> = Mutex::new(None);
static GOT: AtomicU64 = AtomicU64::new(0);
static TOTAL: AtomicU64 = AtomicU64::new(0);
/// An update was downloaded last time and is waiting to be installed.
static AT_START: AtomicBool = AtomicBool::new(false);

/// How many times installing the same update may leave the old copy
/// running before this copy stops trying it.
const TRIES: usize = 2;

/// Where this copy is with updates, for the screens that show it.
#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    /// Not known yet, or this copy doesn't update (a build from source).
    Unknown,
    Checking,
    UpToDate,
    /// A newer version is downloading; how far, from 0 to 1, when known.
    Downloading {
        version: String,
        done: Option<f32>,
    },
    /// Downloaded and checked: installing it restarts the app.
    Ready {
        version: String,
    },
    /// A newer version is out that this copy can't install itself.
    Elsewhere {
        version: String,
        store: bool,
    },
    /// Downloading the newer version failed.
    Failed {
        version: String,
        why: String,
    },
}

/// What installing a ready update does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Install {
    /// Closes the app, installs and opens the new version.
    Restart,
    /// The same, after the computer asks for a password (Linux packages).
    Password,
    /// Opens the download in the browser; the app keeps running.
    Browser,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(target_os = "android", allow(dead_code))]
enum Kind {
    Windows,
    Mac,
    AppImage,
    Deb,
    Android,
}

impl Kind {
    /// The name of this kind of copy in a release's `latest.json`. ARM
    /// Windows and Linux copies have their own, so they never update to an
    /// x86-64 build (the Mac app and the Android app hold both).
    fn key(self) -> &'static str {
        let arm = cfg!(target_arch = "aarch64");
        match self {
            Kind::Windows if arm => "windows-aarch64",
            Kind::Windows => "windows",
            Kind::Mac => "macos",
            Kind::AppImage if arm => "appimage-aarch64",
            Kind::AppImage => "appimage",
            Kind::Deb if arm => "deb-aarch64",
            Kind::Deb => "deb",
            Kind::Android => "android",
        }
    }
}

#[derive(Debug, Clone)]
struct Staged {
    version: String,
    file: PathBuf,
}

#[cfg(target_os = "android")]
fn kind() -> Option<Kind> {
    (!android::from_play()).then_some(Kind::Android)
}

#[cfg(not(target_os = "android"))]
fn kind() -> Option<Kind> {
    let exe = std::env::current_exe().ok()?;
    if cfg!(windows) {
        return exe.with_file_name("unins000.exe").exists().then_some(Kind::Windows);
    }
    if cfg!(target_os = "macos") {
        return bundle(&exe).map(|_| Kind::Mac);
    }
    if std::env::var_os("APPIMAGE").is_some() {
        return Some(Kind::AppImage);
    }
    exe.starts_with("/usr/lib/playlibre").then_some(Kind::Deb)
}

fn bundle(exe: &Path) -> Option<PathBuf> {
    let app = exe.ancestors().find(|p| p.extension().is_some_and(|e| e == "app"))?;
    let text = app.to_string_lossy().to_ascii_lowercase();
    (!text.contains("/apptranslocation/") && !text.starts_with("/volumes/")).then(|| app.to_path_buf())
}

fn numbers(version: &str) -> Option<Vec<u64>> {
    if version.contains('-') {
        return None;
    }
    version.split('.').map(|n| n.parse().ok()).collect()
}

fn newer(theirs: &str, ours: &str) -> bool {
    match (numbers(theirs), numbers(ours)) {
        (Some(a), Some(b)) => a > b,
        _ => false,
    }
}

fn dir() -> PathBuf {
    crate::server::data_dir().join("update")
}

fn enabled() -> bool {
    option_env!("PLAYLIBRE_VERSION").is_some()
        && numbers(VERSION).is_some()
        && std::env::var_os("PLAYLIBRE_NO_UPDATE").is_none()
}

fn skipped() -> PathBuf {
    crate::server::data_dir().join("update-skipped")
}

fn staged() -> Option<Staged> {
    let text = std::fs::read_to_string(dir().join("ready")).ok()?;
    let (version, name) = text.trim().split_once('\n')?;
    let file = dir().join(name.trim());
    file.exists().then(|| Staged { version: version.trim().to_owned(), file })
}

/// How many times installing `version` was started (from the `tried` file).
fn tries(text: &str, version: &str) -> usize {
    text.lines().filter(|line| line.trim() == version).count()
}

fn note_try(version: &str) {
    let path = dir().join("tried");
    let mut text = std::fs::read_to_string(&path).unwrap_or_default();
    text.push_str(version);
    text.push('\n');
    let _ = std::fs::write(path, text);
}

/// On opening: an update downloaded last time is made ready, so the home
/// screen offers it with a countdown. It is never installed unseen.
pub fn on_start(_args: &[String]) {
    if !enabled() {
        return;
    }
    match staged() {
        Some(s) if newer(&s.version, VERSION) => {
            let tried = std::fs::read_to_string(dir().join("tried")).unwrap_or_default();
            if tries(&tried, &s.version) >= TRIES {
                // Installing it never took: stop, and say a download is needed.
                let _ = std::fs::write(skipped(), &s.version);
                let _ = std::fs::remove_dir_all(dir());
                *LATEST.lock().unwrap() = Some(s.version);
                return;
            }
            AT_START.store(true, Ordering::SeqCst);
            *LATEST.lock().unwrap() = Some(s.version.clone());
            *READY.lock().unwrap() = Some(s);
        }
        _ => {
            let _ = std::fs::remove_dir_all(dir());
        }
    }
}

/// Before anything else runs: an update left from last time, or a newer one
/// out now, is installed and the new version opened with the same arguments.
pub fn first(args: &[String]) {
    if !enabled() || !kind().is_some_and(|k| k != Kind::Android) {
        return;
    }
    if let Some(s) = staged().filter(|s| newer(&s.version, VERSION)) {
        let tried = std::fs::read_to_string(dir().join("tried")).unwrap_or_default();
        if tries(&tried, &s.version) >= TRIES {
            return;
        }
        *READY.lock().unwrap() = Some(s);
    } else {
        CHECKING.store(true, Ordering::SeqCst);
        checked_with(Duration::from_secs(5));
    }
    let Some(s) = READY.lock().unwrap().clone() else { return };
    if let Err(why) = install(&s, args) {
        eprintln!("note: could not update: {why}");
    }
}

pub fn start() {
    if !enabled() {
        return;
    }
    std::thread::spawn(|| {
        if CHECKED.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_secs(30 * 60));
        }
        loop {
            fetch();
            std::thread::sleep(Duration::from_secs(30 * 60));
        }
    });
}

fn fetch() {
    if CHECKING.swap(true, Ordering::SeqCst) {
        return;
    }
    checked();
}

fn checked() {
    checked_with(Duration::from_secs(15));
}

fn checked_with(wait: Duration) {
    match check(wait) {
        Ok(found) => {
            *FAILED.lock().unwrap() = None;
            if let Some(s) = found {
                *READY.lock().unwrap() = Some(s);
            }
        }
        Err(why) => {
            eprintln!("note: could not check for updates: {why}");
            *FAILED.lock().unwrap() = Some(why);
        }
    }
    DOWNLOADING.store(false, Ordering::SeqCst);
    CHECKED.store(true, Ordering::SeqCst);
    CHECKING.store(false, Ordering::SeqCst);
}

/// Checks again now (the Check for updates button).
pub fn check_again() {
    if enabled() && ready().is_none() && !CHECKING.swap(true, Ordering::SeqCst) {
        std::thread::spawn(checked);
    }
}

pub fn recheck() -> bool {
    if !enabled() || kind().is_none() {
        return false;
    }
    if ready().is_none() && !CHECKING.swap(true, Ordering::SeqCst) {
        std::thread::spawn(checked);
    }
    true
}

pub fn downloading() -> bool {
    DOWNLOADING.load(Ordering::SeqCst)
}

pub fn now() {
    if !enabled() || ready().is_some() || ASKED.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(fetch);
}

pub fn checking() -> bool {
    CHECKING.load(Ordering::SeqCst)
}

pub fn ready() -> Option<String> {
    READY.lock().unwrap().as_ref().map(|s| s.version.clone())
}

/// Whether the ready update was downloaded before the app last opened.
pub fn from_last_time() -> bool {
    AT_START.load(Ordering::SeqCst)
}

/// What installing the ready update will do.
pub fn install_kind() -> Install {
    match kind() {
        Some(Kind::Deb) => Install::Password,
        Some(Kind::Android) => Install::Browser,
        _ => Install::Restart,
    }
}

pub fn status() -> Status {
    if !enabled() {
        return Status::Unknown;
    }
    if let Some(version) = ready() {
        return Status::Ready { version };
    }
    let latest = LATEST.lock().unwrap().clone();
    if DOWNLOADING.load(Ordering::SeqCst) {
        let (got, total) = (GOT.load(Ordering::Relaxed), TOTAL.load(Ordering::Relaxed));
        let done = (total > 0).then(|| (got as f64 / total as f64).clamp(0.0, 1.0) as f32);
        return Status::Downloading { version: latest.unwrap_or_default(), done };
    }
    if checking() {
        return Status::Checking;
    }
    let failed = FAILED.lock().unwrap().clone();
    match (latest, failed) {
        (Some(version), Some(why)) if kind().is_some() => Status::Failed { version, why },
        (Some(version), _) => Status::Elsewhere { version, store: kind().is_none() && store_copy() },
        (None, None) if CHECKED.load(Ordering::SeqCst) => Status::UpToDate,
        (None, _) => Status::Unknown,
    }
}

/// Why the last check failed, if it did.
pub fn check_error() -> Option<String> {
    FAILED.lock().unwrap().clone()
}

/// Phone copies from an app store update through the store.
fn store_copy() -> bool {
    cfg!(any(target_os = "android", target_os = "ios"))
}

#[cfg(target_os = "android")]
pub fn from_store() -> bool {
    static FROM: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *FROM.get_or_init(android::from_play)
}

#[cfg(not(target_os = "android"))]
pub fn from_store() -> bool {
    cfg!(target_os = "ios")
}

/// Where to get the newest version by hand: the store listing, or the
/// releases page.
pub fn download_page() -> &'static str {
    if cfg!(target_os = "android") {
        "https://play.google.com/store/apps/details?id=net.playlibre.app"
    } else if cfg!(target_os = "ios") {
        "https://playlibre.net/download"
    } else {
        "https://github.com/llamasjc/playlibre/releases/latest"
    }
}

pub fn restart() -> Result<(), String> {
    let s = READY.lock().unwrap().clone().ok_or("No update is ready")?;
    install(&s, &[])
}

fn get_small(url: &str, wait: Duration) -> Result<Vec<u8>, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(wait)).build().into();
    let mut response = agent.get(url).call().map_err(|e| e.to_string())?;
    response.body_mut().with_config().limit(1 << 20).read_to_vec().map_err(|e| e.to_string())
}

/// The update file, counting the bytes as they come for [`status`].
fn download(url: &str) -> Result<Vec<u8>, String> {
    use std::io::Read;
    GOT.store(0, Ordering::Relaxed);
    TOTAL.store(0, Ordering::Relaxed);
    DOWNLOADING.store(true, Ordering::SeqCst);
    let mut response = ureq::get(url).call().map_err(|e| e.to_string())?;
    let total = response
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(0);
    TOTAL.store(total, Ordering::Relaxed);
    let mut reader = response.body_mut().with_config().limit(1 << 30).reader();
    let mut bytes = Vec::with_capacity(total.min(1 << 30) as usize);
    let mut chunk = vec![0; 1 << 16];
    loop {
        let n = reader.read(&mut chunk).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        bytes.extend_from_slice(&chunk[..n]);
        GOT.fetch_add(n as u64, Ordering::Relaxed);
    }
    Ok(bytes)
}

fn verify(manifest: &[u8], sig: &[u8]) -> Result<(), String> {
    let key: [u8; 32] =
        BASE64.decode(KEY.as_bytes()).ok().and_then(|k| k.try_into().ok()).ok_or("bad key")?;
    let key = VerifyingKey::from_bytes(&key).map_err(|e| e.to_string())?;
    let sig = BASE64.decode(sig.trim_ascii()).map_err(|e| e.to_string())?;
    let sig = Signature::from_slice(&sig).map_err(|e| e.to_string())?;
    key.verify_strict(manifest, &sig).map_err(|_| "the update's signature doesn't match".to_owned())
}

/// Seconds since 1970, by this computer's clock.
fn unix_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Whether a signed manifest is still current at `now`: it must say when it
/// expires, and that must not have passed.
fn fresh(json: &serde_json::Value, now: u64) -> Result<(), String> {
    let expires = json["expires"].as_u64().ok_or("the update list has no expiry time")?;
    if now > expires {
        return Err("the update list is out of date (or this computer's clock is wrong)".into());
    }
    Ok(())
}

fn check(wait: Duration) -> Result<Option<Staged>, String> {
    let manifest = get_small(&format!("{RELEASES}/latest/download/latest.json"), wait)?;
    let sig = get_small(&format!("{RELEASES}/latest/download/latest.json.sig"), wait)?;
    verify(&manifest, &sig)?;
    let json: serde_json::Value = serde_json::from_slice(&manifest).map_err(|e| e.to_string())?;
    fresh(&json, unix_now())?;
    let version = json["version"].as_str().ok_or("no version")?.to_owned();
    if !newer(&version, VERSION) {
        *LATEST.lock().unwrap() = None;
        return Ok(None);
    }
    *LATEST.lock().unwrap() = Some(version.clone());
    // Copies from a store, or not set up by an installer, can only say so.
    let Some(kind) = kind() else { return Ok(None) };
    if std::fs::read_to_string(skipped()).is_ok_and(|v| v.trim() == version) {
        return Ok(None);
    }
    if let Some(s) = staged().filter(|s| s.version == version) {
        return Ok(Some(s));
    }
    let entry = &json["files"][kind.key()];
    let (Some(name), Some(sha)) = (entry["name"].as_str(), entry["sha256"].as_str()) else {
        *LATEST.lock().unwrap() = None;
        return Ok(None);
    };
    if name.contains(['/', '\\']) || name.starts_with('.') {
        return Err("bad file name".into());
    }
    let url = format!("{RELEASES}/download/v{version}/{name}");
    if kind == Kind::Android {
        return Ok(Some(Staged { version, file: PathBuf::from(url) }));
    }
    let bytes = download(&url)?;
    if HEXLOWER.encode(&Sha256::digest(&bytes)) != sha.to_ascii_lowercase() {
        return Err("the download doesn't match the signed checksum".into());
    }
    let _ = std::fs::remove_dir_all(dir());
    std::fs::create_dir_all(dir()).map_err(|e| e.to_string())?;
    let file = dir().join(name);
    std::fs::write(&file, &bytes).map_err(|e| e.to_string())?;
    std::fs::write(dir().join("ready"), format!("{version}\n{name}\n")).map_err(|e| e.to_string())?;
    Ok(Some(Staged { version, file }))
}

fn install(s: &Staged, args: &[String]) -> Result<(), String> {
    let kind = kind().ok_or("not installed")?;
    // The browser downloads the new app; this one keeps running.
    #[cfg(target_os = "android")]
    if kind == Kind::Android {
        return android::open(&s.file.to_string_lossy());
    }
    note_try(&s.version);
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    match kind {
        Kind::Windows => {
            Command::new(&s.file)
                .args(["/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/NOCANCEL"])
                .spawn()
                .map_err(|e| e.to_string())?;
        }
        Kind::Mac => {
            let app = bundle(&exe).ok_or("not in an app")?;
            let out = dir().join("new");
            let _ = std::fs::remove_dir_all(&out);
            std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
            run(Command::new("tar").arg("-xzf").arg(&s.file).arg("-C").arg(&out))?;
            let new = std::fs::read_dir(&out)
                .map_err(|e| e.to_string())?
                .flatten()
                .map(|e| e.path())
                .find(|p| p.extension().is_some_and(|e| e == "app"))
                .ok_or("no app in the update")?;
            let old = app.with_extension("app.old");
            let _ = std::fs::remove_dir_all(&old);
            std::fs::rename(&app, &old).map_err(|e| e.to_string())?;
            if let Err(e) = std::fs::rename(&new, &app) {
                let _ = std::fs::rename(&old, &app);
                return Err(e.to_string());
            }
            let _ = std::fs::remove_dir_all(&old);
            let mut open = Command::new("open");
            open.arg("-n").arg(&app);
            if !args.is_empty() {
                open.arg("--args").args(args);
            }
            open.spawn().map_err(|e| e.to_string())?;
        }
        Kind::AppImage => {
            let path = PathBuf::from(std::env::var_os("APPIMAGE").ok_or("no AppImage")?);
            let part = path.with_extension("new");
            std::fs::copy(&s.file, &part).map_err(|e| e.to_string())?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&part, std::fs::Permissions::from_mode(0o755))
                    .map_err(|e| e.to_string())?;
            }
            std::fs::rename(&part, &path).map_err(|e| e.to_string())?;
            Command::new(&path).args(args).spawn().map_err(|e| e.to_string())?;
        }
        Kind::Android => {}
        Kind::Deb => {
            Command::new("sh")
                .arg("-c")
                .arg("f=$1; shift; pkexec apt-get install -y --allow-downgrades \"$f\"; exec /usr/bin/playlibre \"$@\"")
                .arg("sh")
                .arg(&s.file)
                .args(args)
                .spawn()
                .map_err(|e| e.to_string())?;
        }
    }
    std::process::exit(0);
}

fn run(cmd: &mut Command) -> Result<(), String> {
    let status = cmd.status().map_err(|e| e.to_string())?;
    status.success().then_some(()).ok_or_else(|| format!("{cmd:?} failed"))
}

#[cfg(target_os = "android")]
#[allow(unsafe_code)]
pub(crate) mod android {
    use jni::objects::{JObject, JString, JValue};
    use jni::{JNIEnv, JavaVM};

    fn with_activity<T>(
        f: impl FnOnce(&mut JNIEnv, &JObject) -> jni::errors::Result<T>,
    ) -> Result<T, String> {
        let app = bevy::android::ANDROID_APP.get().ok_or("no app")?;
        let vm = unsafe { JavaVM::from_raw(app.vm_as_ptr().cast()) }.map_err(|e| e.to_string())?;
        let mut env = vm.attach_current_thread().map_err(|e| e.to_string())?;
        let activity = unsafe { JObject::from_raw(app.activity_as_ptr().cast()) };
        let result = f(&mut env, &activity);
        if env.exception_check().unwrap_or(false) {
            let _ = env.exception_clear();
        }
        result.map_err(|e| e.to_string())
    }

    pub fn from_play() -> bool {
        with_activity(|env, activity| {
            let manager = env
                .call_method(activity, "getPackageManager", "()Landroid/content/pm/PackageManager;", &[])?
                .l()?;
            let name = env.call_method(activity, "getPackageName", "()Ljava/lang/String;", &[])?.l()?;
            let installer = env
                .call_method(
                    &manager,
                    "getInstallerPackageName",
                    "(Ljava/lang/String;)Ljava/lang/String;",
                    &[JValue::Object(&name)],
                )?
                .l()?;
            if installer.is_null() {
                return Ok(false);
            }
            let installer: String = env.get_string(&JString::from(installer))?.into();
            Ok(installer == "com.android.vending")
        })
        .unwrap_or(false)
    }

    pub fn open(url: &str) -> Result<(), String> {
        with_activity(|env, activity| {
            let url = env.new_string(url)?;
            let uri = env
                .call_static_method(
                    "android/net/Uri",
                    "parse",
                    "(Ljava/lang/String;)Landroid/net/Uri;",
                    &[JValue::Object(&url)],
                )?
                .l()?;
            let action = env.new_string("android.intent.action.VIEW")?;
            let intent = env.new_object(
                "android/content/Intent",
                "(Ljava/lang/String;Landroid/net/Uri;)V",
                &[JValue::Object(&action), JValue::Object(&uri)],
            )?;
            env.call_method(
                activity,
                "startActivity",
                "(Landroid/content/Intent;)V",
                &[JValue::Object(&intent)],
            )?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        assert!(newer("0.2.0", "0.1.0"));
        assert!(newer("0.10.0", "0.9.3"));
        assert!(!newer("0.1.0", "0.1.0"));
        assert!(!newer("0.2.0-rc1", "0.1.0"));
        assert!(!newer("0.2.0", "dev-abc1234"));
    }

    #[test]
    fn install_tries_are_counted_per_version() {
        assert_eq!(tries("", "0.2.0"), 0);
        assert_eq!(tries("0.2.0\n", "0.2.0"), 1);
        assert_eq!(tries("0.1.9\n0.2.0\n0.2.0\n", "0.2.0"), 2);
        assert_eq!(tries("0.2.0\n", "0.2.1"), 0);
    }

    #[test]
    fn signature() {
        let sig = b"MR3kmvTWMVPjI1erMhmu0TVppH5B08sOcVocj3DqAK39JwFcVkHps6GsOfSwstktc+8G+H8MqLvG/0TTK3DxBQ==";
        assert!(verify(br#"{"version":"0.0.0"}"#, sig).is_ok());
        assert!(verify(br#"{"version":"9.0.0"}"#, sig).is_err());
    }

    #[test]
    fn stale_manifests_are_refused() {
        let at = |expires: serde_json::Value| serde_json::json!({ "version": "9.0.0", "expires": expires });
        assert!(fresh(&at(1_000.into()), 999).is_ok());
        assert!(fresh(&at(1_000.into()), 1_000).is_ok());
        assert!(fresh(&at(1_000.into()), 1_001).is_err());
        // A manifest from before expiry times existed can't be replayed.
        assert!(fresh(&serde_json::json!({ "version": "9.0.0" }), 0).is_err());
        assert!(fresh(&at("2099-01-01".into()), 0).is_err());
        assert!(fresh(&at((-5).into()), 0).is_err());
    }

    /// The release workflow puts an expiry in the manifest it signs, and the
    /// refresh workflow moves it forward, or every copy would refuse it.
    #[test]
    fn the_release_manifest_expires_and_is_refreshed() {
        let release = include_str!("../../../.github/workflows/release.yml");
        let start = release.find("> latest.json").expect("the workflow writes latest.json");
        let manifest = &release[release[..start].rfind("jq -n").expect("built with jq")..start];
        assert!(manifest.contains("expires: $expires"), "latest.json has no expiry");
        let refresh = include_str!("../../../.github/workflows/refresh-update-list.yml");
        assert!(refresh.contains("schedule:") && refresh.contains(".expires = $expires"));
        assert!(refresh.contains("--clobber latest.json latest.json.sig"));
    }

    /// Every kind of copy looks for a name the release workflow writes into
    /// `latest.json`, so none of them stops getting updates.
    #[test]
    fn every_kind_has_a_file_in_the_release_manifest() {
        let workflow = include_str!("../../../.github/workflows/release.yml");
        let start = workflow.find("> latest.json").expect("the workflow writes latest.json");
        let manifest = &workflow[..start];
        let manifest = &manifest[manifest.rfind("jq -n").expect("built with jq")..];
        for kind in [Kind::Windows, Kind::Mac, Kind::AppImage, Kind::Deb, Kind::Android] {
            let key = kind.key();
            assert!(
                manifest.contains(&format!("{key}: $")) || manifest.contains(&format!("\"{key}\": $")),
                "latest.json has no {key:?} entry"
            );
        }
    }
}
