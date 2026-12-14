use axum::http::{HeaderMap, StatusCode};
use hmac::{Hmac, Mac};
use sha2::Sha256;

pub fn signed_by_github(secret: &str, header: &str, body: &[u8]) -> bool {
    let Some(hex) = header.strip_prefix("sha256=") else { return false };
    let Ok(want) = data_encoding::HEXLOWER_PERMISSIVE.decode(hex.as_bytes()) else { return false };
    let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(secret.as_bytes()) else { return false };
    mac.update(body);
    mac.verify_slice(&want).is_ok()
}

pub(crate) async fn github_event(headers: HeaderMap, body: axum::body::Bytes) -> StatusCode {
    let secret = std::env::var("PLAYLIBRE_GITHUB_SECRET").unwrap_or_default();
    let file = std::env::var("PLAYLIBRE_UPDATE_FILE").unwrap_or_default();
    if secret.is_empty() || file.is_empty() {
        return StatusCode::NOT_FOUND;
    }
    let header = headers.get("x-hub-signature-256").and_then(|h| h.to_str().ok()).unwrap_or_default();
    if !signed_by_github(&secret, header, &body) {
        return StatusCode::UNAUTHORIZED;
    }
    let event = headers.get("x-github-event").and_then(|h| h.to_str().ok()).unwrap_or_default();
    if event == "ping" {
        return StatusCode::OK;
    }
    let mut tag = String::new();
    if event == "release"
        && let Ok(json) = serde_json::from_slice::<serde_json::Value>(&body)
        && matches!(json["action"].as_str(), Some("published" | "released"))
    {
        tag = json["release"]["tag_name"].as_str().unwrap_or_default().to_owned();
    }
    match std::fs::write(&file, tag) {
        Ok(()) => StatusCode::ACCEPTED,
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_github_signatures_count() {
        let secret = "It's a Secret to Everybody";
        let good = "sha256=757107ea0eb2509fc211221cce984b8a37570b6d7586c22c46f4379c8b043e17";
        assert!(signed_by_github(secret, good, b"Hello, World!"));
        assert!(!signed_by_github(secret, good, b"Hello, World?"));
        assert!(!signed_by_github("other", good, b"Hello, World!"));
        assert!(!signed_by_github(secret, &good[7..], b"Hello, World!"));
        assert!(!signed_by_github(secret, "", b"Hello, World!"));
    }
}
