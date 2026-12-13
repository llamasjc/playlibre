//! `playlibre shapes <place>`: saves the shapes of a place's unions that
//! the file keeps only online (a published union keeps just its asset
//! number and collision pieces in the file) into the `assets` folder
//! beside it, where opening the file finds them. Without them those
//! unions are drawn from their collision pieces, or as plain blocks.
//!
//! The shapes come from the reference platform's asset delivery service,
//! which only hands them to a creator's Open Cloud API key (with read
//! access to legacy assets), read from a file so it never shows in the
//! terminal's history.

use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::server::Flags;

/// Asset delivery for an Open Cloud API key.
const WITH_KEY: &str = "https://apis.roblox.com/asset-delivery-api/v1/assetId/";

/// The biggest shape file taken.
const LARGEST: u64 = 64 << 20;

/// Rounds of fetching: a saved union can be made of other unions that
/// are online too, which only show up once it is saved.
const ROUNDS: usize = 4;

pub fn run(args: &[String]) -> Result<(), String> {
    let flags = Flags::parse(args, &["--key"])?;
    let place = flags.rest.first().map(PathBuf::from).ok_or("usage: playlibre shapes <place>")?;
    if !playlibre_rbx::is_place_file(&place) {
        return Err(format!("{} isn't a place or model file", place.display()));
    }
    let dir = playlibre_rbx::assets_dir(&place).ok_or("the place file has no folder")?;
    let missing = missing(&place)?;
    if missing.is_empty() {
        println!("Every union in {} has its shape already.", place.display());
        return Ok(());
    }
    if flags.has("--list") {
        println!("{} union shapes are missing from {}:", missing.len(), dir.display());
        for id in &missing {
            println!("{id}");
        }
        return Ok(());
    }
    let key = match flags.get("--key") {
        Some(file) => secret(file)?,
        None => {
            return Err(format!(
                "{} union shapes are online only. Fetching them needs --key <file> \
                 (see `playlibre help`), or save each as {}/<number>.",
                missing.len(),
                dir.display()
            ));
        }
    };
    std::fs::create_dir_all(&dir).map_err(|e| format!("couldn't make {}: {e}", dir.display()))?;
    let agent = agent();
    let (mut saved, mut failed) = (0, Vec::new());
    let mut wanted = missing;
    for _ in 0..ROUNDS {
        let mut progress = false;
        for id in &wanted {
            if failed.iter().any(|(f, _)| f == id) {
                continue;
            }
            match fetch(&agent, &key, id) {
                Ok(bytes) => {
                    let path = dir.join(id);
                    std::fs::write(&path, bytes)
                        .map_err(|e| format!("couldn't write {}: {e}", path.display()))?;
                    println!("saved {id}");
                    saved += 1;
                    progress = true;
                }
                Err(e) => {
                    eprintln!("{id}: {e}");
                    failed.push((id.clone(), e));
                }
            }
        }
        wanted = missing_after(&place, &failed)?;
        if !progress || wanted.is_empty() {
            break;
        }
    }
    println!("Saved {saved} union shapes in {}.", dir.display());
    if !failed.is_empty() {
        return Err(format!("{} couldn't be fetched (listed above)", failed.len()));
    }
    println!("Open {} again to see them.", place.display());
    Ok(())
}

fn missing(place: &Path) -> Result<Vec<String>, String> {
    playlibre_rbx::online_union_shapes(place).map_err(|e| e.to_string())
}

fn missing_after(place: &Path, failed: &[(String, String)]) -> Result<Vec<String>, String> {
    Ok(missing(place)?.into_iter().filter(|id| !failed.iter().any(|(f, _)| f == id)).collect())
}

/// The first line of a file, for a key.
fn secret(file: &str) -> Result<String, String> {
    let text = std::fs::read_to_string(file).map_err(|e| format!("couldn't read {file}: {e}"))?;
    let line = text.lines().map(str::trim).find(|l| !l.is_empty()).ok_or(format!("{file} is empty"))?;
    if line.chars().any(|c| c.is_control()) {
        return Err(format!("{file} doesn't hold a key"));
    }
    Ok(line.to_owned())
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(60)))
        .http_status_as_error(false)
        .build()
        .into()
}

/// One union's asset, as served.
fn fetch(agent: &ureq::Agent, key: &str, id: &str) -> Result<Vec<u8>, String> {
    let request = || agent.get(format!("{WITH_KEY}{id}")).header("x-api-key", key);
    let text = with_retries(|| {
        let mut response = request().call().map_err(|e| (e.to_string(), false))?;
        let status = response.status().as_u16();
        let body = response.body_mut().read_to_string().unwrap_or_default();
        match status {
            200 => Ok(body),
            429 | 500..=599 => Err((format!("the service said {status}"), true)),
            401 | 403 => Err((format!("not allowed ({status}): check the key can read this asset"), false)),
            _ => Err((format!("the service said {status}: {}", short(&body)), false)),
        }
    })?;
    let location = location(&text)?;
    let bytes = with_retries(|| {
        let mut response = agent.get(&location).call().map_err(|e| (e.to_string(), false))?;
        let status = response.status().as_u16();
        if status != 200 {
            return Err((format!("the download said {status}"), matches!(status, 429 | 500..=599)));
        }
        response.body_mut().with_config().limit(LARGEST).read_to_vec().map_err(|e| (e.to_string(), false))
    })?;
    if !playlibre_rbx::is_union_asset(&bytes) {
        return Err("what came back isn't a union's shape".to_owned());
    }
    Ok(bytes)
}

/// Runs `f` again after a pause while it fails in a way worth retrying.
fn with_retries<T>(mut f: impl FnMut() -> Result<T, (String, bool)>) -> Result<T, String> {
    let mut wait = Duration::from_secs(2);
    for _ in 0..4 {
        match f() {
            Ok(v) => return Ok(v),
            Err((_, true)) => {
                std::thread::sleep(wait);
                wait *= 2;
            }
            Err((e, false)) => return Err(e),
        }
    }
    f().map_err(|(e, _)| e)
}

/// Where the asset can be downloaded, from the service's answer.
fn location(text: &str) -> Result<String, String> {
    let json: serde_json::Value =
        serde_json::from_str(text).map_err(|_| format!("unexpected answer: {}", short(text)))?;
    if let Some(error) = json["errors"].as_array().and_then(|e| e.first()) {
        let message = error["message"].as_str().or(error["Message"].as_str()).unwrap_or("unknown error");
        return Err(message.to_owned());
    }
    let url = json["location"]
        .as_str()
        .or(json["Location"].as_str())
        .ok_or("the answer has no download address")?;
    if !url.starts_with("https://") {
        return Err("the download address isn't https".to_owned());
    }
    Ok(url.to_owned())
}

fn short(text: &str) -> String {
    text.chars().take(200).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_download_address_is_read_from_the_answer() {
        let ok = r#"{"location":"https://c0.example/abc","requestId":"x","isArchived":false}"#;
        assert_eq!(location(ok).unwrap(), "https://c0.example/abc");
        let error = r#"{"errors":[{"code":403,"message":"User is not authorized to access Asset."}]}"#;
        assert_eq!(location(error).unwrap_err(), "User is not authorized to access Asset.");
        assert!(location(r#"{"location":"http://plain.example/a"}"#).is_err());
        assert!(location("<html>").is_err());
    }

    #[test]
    fn keys_are_read_from_their_first_line() {
        let dir = std::env::temp_dir().join(format!("playlibre-shapes-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("key.txt");
        std::fs::write(&file, "\n  _abc123  \nsecond line\n").unwrap();
        assert_eq!(secret(file.to_str().unwrap()).unwrap(), "_abc123");
        std::fs::write(&file, "key-value\n").unwrap();
        assert_eq!(secret(file.to_str().unwrap()).unwrap(), "key-value");
        std::fs::write(&file, "\n\n").unwrap();
        assert!(secret(file.to_str().unwrap()).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }
}
