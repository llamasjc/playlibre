use std::path::PathBuf;

use playlibre_hub::{Charts, ForYou, GameInfo, OfficialGame};
use serde_json::{Value, json};

use crate::server::data_dir;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Offline {
    NoInternet,
    NoHub,
}

impl Offline {
    pub fn from_error(e: &str) -> Self {
        let e = e.to_ascii_lowercase();
        let no_net = [
            "host not found",
            "failed to lookup",
            "no address associated",
            "name or service not known",
            "temporary failure in name resolution",
            "nodename nor servname",
            "network is unreachable",
            "no route to host",
            "os error 101",
            "os error 113",
            "os error 11001",
            "os error 10051",
        ];
        if no_net.iter().any(|s| e.contains(s)) { Offline::NoInternet } else { Offline::NoHub }
    }
}

#[derive(Default)]
pub struct Saved {
    pub games: Vec<GameInfo>,
    pub official: Vec<OfficialGame>,
    pub charts: Charts,
    pub for_you: Option<ForYou>,
}

fn file() -> PathBuf {
    data_dir().join("hub-list.json")
}

pub fn load() -> Saved {
    let Some(v) = std::fs::read(file()).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()) else {
        return Saved::default();
    };
    let get = |k: &str| v.get(k).cloned().unwrap_or(Value::Null);
    Saved {
        games: serde_json::from_value(get("games")).unwrap_or_default(),
        official: serde_json::from_value(get("official")).unwrap_or_default(),
        charts: serde_json::from_value(get("charts")).unwrap_or_default(),
        for_you: serde_json::from_value(get("for_you")).unwrap_or_default(),
    }
}

pub fn save(saved: &Saved) {
    let v = json!({
        "games": saved.games,
        "official": saved.official,
        "charts": saved.charts,
        "for_you": saved.for_you,
    });
    let Ok(text) = serde_json::to_vec(&v) else { return };
    let path = file();
    let part = path.with_extension("part");
    let _ = path
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|_| std::fs::write(&part, text))
        .and_then(|_| std::fs::rename(&part, &path));
}

fn icon_file(game_id: &str, slot: u32, version: i64) -> PathBuf {
    let safe: String = game_id.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
    data_dir().join("icons").join(format!("{safe}-{slot}-{version}.png"))
}

pub fn icon(game_id: &str, slot: u32, version: i64) -> Option<Vec<u8>> {
    std::fs::read(icon_file(game_id, slot, version)).ok()
}

pub fn keep_icon(game_id: &str, slot: u32, version: i64, bytes: &[u8]) {
    let path = icon_file(game_id, slot, version);
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(path, bytes);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tells_no_internet_from_no_hub() {
        assert_eq!(Offline::from_error("could not reach the Hub: host not found"), Offline::NoInternet);
        assert_eq!(
            Offline::from_error("could not reach the Hub: io: Network is unreachable (os error 101)"),
            Offline::NoInternet
        );
        assert_eq!(
            Offline::from_error("could not reach the Hub: io: Connection refused (os error 111)"),
            Offline::NoHub
        );
        assert_eq!(Offline::from_error("could not reach the Hub: http status: 502"), Offline::NoHub);
    }
}
