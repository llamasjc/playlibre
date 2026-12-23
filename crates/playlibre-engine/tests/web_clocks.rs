//! The engine, scripts and instances also run in web browsers (the player
//! in crates/playlibre-web), where the standard library's clocks panic the
//! first time they are read. `web_time` has the same types natively and
//! works in a browser, so every clock in these crates must come from it. The
//! same goes for the parts of Bevy kept in `vendor` and for the app's own
//! files that the browser player shares, which use Bevy's clock instead.

use std::path::Path;

fn scan(dir: &Path, found: &mut Vec<String>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            scan(&path, found);
        } else if path.extension().is_some_and(|e| e == "rs") {
            scan_text(&path, &std::fs::read_to_string(&path).unwrap(), found);
        }
    }
}

fn scan_text(path: &Path, text: &str, found: &mut Vec<String>) {
    let mut in_use = false;
    for (n, line) in text.lines().enumerate() {
        let code = line.split("//").next().unwrap_or("");
        // `use std::time::{Duration, Instant};`, possibly over lines.
        if code.trim_start().starts_with("use std::time") {
            in_use = true;
        }
        let bad = code.contains("std::time::Instant")
            || code.contains("std::time::SystemTime")
            || code.contains("std::time::UNIX_EPOCH")
            || (in_use
                && (code.contains("Instant") || code.contains("SystemTime") || code.contains("UNIX_EPOCH")));
        if bad {
            found.push(format!("{}:{}: {}", path.display(), n + 1, line.trim()));
        }
        if in_use && code.contains(';') {
            in_use = false;
        }
    }
}

#[test]
fn clocks_work_in_web_browsers() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut found = Vec::new();
    for name in ["playlibre-engine", "playlibre-script", "playlibre-instance"] {
        scan(&crates.join(name).join("src"), &mut found);
    }
    for entry in std::fs::read_dir(crates.join("../vendor")).unwrap() {
        let dir = entry.unwrap();
        if dir.file_name().to_string_lossy().starts_with("bevy_") {
            scan(&dir.path().join("src"), &mut found);
        }
    }
    // The app's files the browser player is made of, without their tests.
    let web = crates.join("playlibre-web/src");
    scan(&web, &mut found);
    let text = std::fs::read_to_string(web.join("lib.rs")).unwrap();
    let shared: Vec<_> =
        text.lines().filter_map(|l| l.strip_prefix("#[path = \"")?.strip_suffix("\"]")).collect();
    assert!(!shared.is_empty(), "no shared files in playlibre-web's lib.rs");
    for file in shared {
        let path = web.join(file);
        let text = std::fs::read_to_string(&path).unwrap();
        let tests = text.rfind("\n#[cfg(test)]\nmod ").unwrap_or(text.len());
        scan_text(&path, &text[..tests], &mut found);
    }
    assert!(
        found.is_empty(),
        "these read std::time's clocks, which panic in a web browser; use web_time (or bevy::platform::time) instead:\n{}",
        found.join("\n")
    );
}
