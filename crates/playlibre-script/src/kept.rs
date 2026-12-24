use std::path::{Path, PathBuf};
use std::sync::Mutex;
use web_time::{Duration, SystemTime};

const FORMAT: u32 = 2;
const UNUSED: Duration = Duration::from_secs(30 * 24 * 60 * 60);

static DIR: Mutex<Option<PathBuf>> = Mutex::new(None);

/// Where compiled scripts are kept between runs (none: not kept).
pub fn set_script_cache(dir: Option<PathBuf>) {
    if let Some(dir) = dir.clone() {
        let _ = std::thread::Builder::new().name("script-cache".into()).spawn(move || prune(&dir));
    }
    *DIR.lock().unwrap_or_else(|e| e.into_inner()) = dir;
}

fn dir() -> Option<PathBuf> {
    DIR.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

pub(crate) fn bytecode(source: &str) -> Option<Vec<u8>> {
    find("", source, || crate::compiler().compile(source).ok())
}

/// What `make` makes of `source`, kept under `kind`. Never starts with a 0.
pub(crate) fn find(kind: &str, source: &str, make: impl FnOnce() -> Option<Vec<u8>>) -> Option<Vec<u8>> {
    let dir = dir()?;
    let hex = key(kind, source).to_hex();
    let file = dir.join(&hex[..2]).join(&hex[2..]);
    if let Some(made) = read(&file) {
        return Some(made);
    }
    let made = make()?;
    write(&file, &made);
    Some(made)
}

fn key(kind: &str, source: &str) -> blake3::Hash {
    let mut h = blake3::Hasher::new();
    h.update(&FORMAT.to_le_bytes());
    h.update(env!("CARGO_PKG_VERSION").as_bytes());
    h.update(kind.as_bytes());
    h.update(&[0]);
    h.update(source.as_bytes());
    h.finalize()
}

fn read(file: &Path) -> Option<Vec<u8>> {
    let bytes = std::fs::read(file).ok()?;
    let (sum, code) = bytes.split_at_checked(32)?;
    if blake3::hash(code).as_bytes() != sum || code.first().is_none_or(|&v| v == 0) {
        let _ = std::fs::remove_file(file);
        return None;
    }
    if let Ok(f) = std::fs::File::options().append(true).open(file) {
        let _ = f.set_modified(SystemTime::now());
    }
    Some(code.to_vec())
}

fn write(file: &Path, code: &[u8]) {
    let Some(dir) = file.parent() else { return };
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }
    let mut bytes = Vec::with_capacity(32 + code.len());
    bytes.extend_from_slice(blake3::hash(code).as_bytes());
    bytes.extend_from_slice(code);
    let part = file.with_extension(format!("part{}", std::process::id()));
    if std::fs::write(&part, &bytes).is_err() || std::fs::rename(&part, file).is_err() {
        let _ = std::fs::remove_file(&part);
    }
}

fn prune(dir: &Path) {
    let Ok(groups) = std::fs::read_dir(dir) else { return };
    let now = SystemTime::now();
    for group in groups.flatten() {
        let Ok(files) = std::fs::read_dir(group.path()) else { continue };
        for file in files.flatten() {
            let old = file
                .metadata()
                .and_then(|m| m.modified())
                .is_ok_and(|t| now.duration_since(t).is_ok_and(|age| age > UNUSED));
            if old {
                let _ = std::fs::remove_file(file.path());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_and_checks() {
        let dir = std::env::temp_dir().join(format!("script-cache-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        set_script_cache(Some(dir.clone()));
        let source = "local x = 1 return x + 1";
        let first = bytecode(source).unwrap();
        let hex = key("", source).to_hex();
        let file = dir.join(&hex[..2]).join(&hex[2..]);
        assert!(file.exists());
        assert_eq!(bytecode(source).unwrap(), first);

        let mut bytes = std::fs::read(&file).unwrap();
        let last = bytes.len() - 1;
        bytes[last] ^= 0xff;
        std::fs::write(&file, &bytes).unwrap();
        assert!(read(&file).is_none());
        assert!(!file.exists());
        assert_eq!(bytecode(source).unwrap(), first);

        assert!(bytecode("local = ").is_none());

        let lua = mlua::Lua::new();
        let n: i64 = lua.load(first.as_slice()).set_mode(mlua::chunk::ChunkMode::Binary).eval().unwrap();
        assert_eq!(n, 2);

        let (hidden, how) = crate::shield::shield("local kept_name = 1 return kept_name");
        let again = find("shield", "local kept_name = 1 return kept_name", || None).unwrap();
        assert_eq!((again[0], &again[1..]), (1, hidden.as_bytes()));
        assert_eq!(how, crate::shield::Shielded::Renamed);

        set_script_cache(None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
