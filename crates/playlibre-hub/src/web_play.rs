//! Players in a web browser.
//!
//! A browser can't use the app's join codes (they need UDP), so after
//! `POST /play` has picked one of the Hub's own servers, the page opens a
//! WebSocket to `GET /play/web/{server_id}` and the Hub passes the bytes on
//! to that server's web door (see `playlibre_net::WebDoor`), a TCP port on
//! this computer. The game's own encryption runs end to end inside, as
//! over a tunnel.
//!
//! A signed-in player proves who they are with `player`, `time` and
//! `signature` (of [`web_play_message`]), and the server then knows them by
//! their id, as a player who came through a join code. Without them they
//! play as a guest.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path as UrlPath, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use crate::{Db, fleet::Fleet, now, verify};

/// The most players in web browsers at once, across all servers.
const MAX_BRIDGES: usize = 1024;
/// How far a signature's time may be from the Hub's clock.
const SIGNED_WITHIN: i64 = 300;
/// The longest message a browser may send: what a player sends is small
/// (the game itself takes at most 4 MiB in one message from a player).
const MAX_FROM_BROWSER: usize = 4 * 1024 * 1024;

const SEEN_EVERY: std::time::Duration = std::time::Duration::from_secs(15);

/// The most at once from one address.
const MAX_FROM_ONE: usize = 8;

static BRIDGES: AtomicUsize = AtomicUsize::new(0);

fn from_one() -> &'static std::sync::Mutex<std::collections::HashMap<String, usize>> {
    static FROM: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<String, usize>>> =
        std::sync::OnceLock::new();
    FROM.get_or_init(Default::default)
}

struct FromOne(String);

impl FromOne {
    fn take(who: &str) -> Option<Self> {
        let mut from = from_one().lock().unwrap();
        let n = from.entry(who.to_owned()).or_insert(0);
        if *n >= MAX_FROM_ONE {
            return None;
        }
        *n += 1;
        Some(Self(who.to_owned()))
    }
}

/// A signed-in player's friends see the game they play while this is kept.
struct Seen {
    db: Db,
    player: String,
    server_id: String,
}

impl Seen {
    fn new(db: Db, player: String, server_id: String) -> Self {
        let seen = Self { db, player, server_id };
        seen.again();
        seen
    }

    fn again(&self) {
        crate::social::web_playing(&self.db.lock().unwrap(), &self.player, &self.server_id);
    }
}

impl Drop for Seen {
    fn drop(&mut self) {
        crate::social::web_left(&self.db.lock().unwrap(), &self.player, &self.server_id);
    }
}

impl Drop for FromOne {
    fn drop(&mut self) {
        let mut from = from_one().lock().unwrap();
        if let Some(n) = from.get_mut(&self.0) {
            *n -= 1;
            if *n == 0 {
                from.remove(&self.0);
            }
        }
    }
}

/// What a signed-in player signs to play in a web browser on `server_id`.
pub fn web_play_message(player_id: &str, server_id: &str, time: i64) -> Vec<u8> {
    format!("playlibre web play\n{player_id}\n{server_id}\n{time}").into_bytes()
}

#[derive(Debug, Deserialize)]
pub(crate) struct WebPlay {
    player: Option<String>,
    time: Option<i64>,
    signature: Option<String>,
}

pub(crate) async fn web_play(
    upgrade: WebSocketUpgrade,
    State(db): State<Db>,
    State(fleet): State<Option<Arc<Fleet>>>,
    UrlPath(server_id): UrlPath<String>,
    Query(signed): Query<WebPlay>,
    caller: Option<axum::Extension<crate::limits::Caller>>,
) -> Response {
    let found = door_for(&db, fleet.as_deref(), &server_id, signed);
    if found.is_ok() && BRIDGES.load(Ordering::Relaxed) >= MAX_BRIDGES {
        return (StatusCode::SERVICE_UNAVAILABLE, "too many players in web browsers right now")
            .into_response();
    }
    let who = caller.map_or_else(
        || "unknown".to_owned(),
        |c| c.0.0.parse().map_or_else(|_| c.0.0.clone(), |ip| crate::serve::ip_key(ip).to_string()),
    );
    let slot = match &found {
        Ok(_) => match FromOne::take(&who) {
            Some(slot) => Some(slot),
            None => {
                return (StatusCode::TOO_MANY_REQUESTS, "too many players in web browsers from here")
                    .into_response();
            }
        },
        Err(_) => None,
    };
    upgrade.max_message_size(MAX_FROM_BROWSER).on_upgrade(move |socket| async move {
        let _slot = slot;
        match found {
            Ok((door, player)) => {
                let seen = player.clone().map(|player| Seen::new(db, player, server_id));
                bridge(socket, door, player, seen).await;
            }
            Err(why) => close(socket, why).await,
        }
    })
}

fn door_for(
    db: &Db,
    fleet: Option<&Fleet>,
    server_id: &str,
    signed: WebPlay,
) -> Result<((u16, String), Option<String>), String> {
    let fleet = fleet.ok_or("this Hub doesn't run game servers")?;
    let db = db.lock().unwrap();
    let door = fleet.web_door(&db, server_id).ok_or("that server isn't running")?;
    let player = match (signed.player, signed.time, signed.signature) {
        (Some(player), Some(time), Some(signature)) => {
            if (now() - time).abs() > SIGNED_WITHIN
                || !verify(&player, &web_play_message(&player, server_id, time), &signature)
            {
                return Err("that signature doesn't check out".into());
            }
            if let Some(why) = crate::family::playtime_up(&db, &player) {
                return Err(why);
            }
            Some(player)
        }
        (None, None, None) => None,
        _ => return Err("player, time and signature go together".into()),
    };
    Ok((door, player))
}

async fn close(mut socket: WebSocket, why: String) {
    let mut end = why.len().min(120);
    while !why.is_char_boundary(end) {
        end -= 1;
    }
    let reason = why[..end].to_owned();
    let frame = CloseFrame { code: 4000, reason: reason.into() };
    let _ = socket.send(Message::Close(Some(frame))).await;
}

/// Passes bytes between the browser and the server's web door until either
/// side hangs up.
async fn bridge(
    socket: WebSocket,
    (port, password): (u16, String),
    player: Option<String>,
    seen: Option<Seen>,
) {
    let mut game = None;
    for _ in 0..10 {
        if let Ok(stream) = TcpStream::connect(("127.0.0.1", port)).await {
            game = Some(stream);
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    }
    let Some(mut game) = game else {
        eprintln!("web play: nothing answers on port {port}");
        close(socket, "the game server isn't taking web players".into()).await;
        return;
    };
    let mut socket = socket;
    BRIDGES.fetch_add(1, Ordering::Relaxed);
    let _ = game.set_nodelay(true);
    let line = format!("{password} {}\n", player.as_deref().unwrap_or("-"));
    let mut heard = false;
    if game.write_all(line.as_bytes()).await.is_ok() {
        let mut buf = vec![0u8; 64 * 1024];
        let mut still_here = tokio::time::interval(SEEN_EVERY);
        loop {
            tokio::select! {
                _ = still_here.tick() => {
                    if let Some(seen) = &seen {
                        seen.again();
                    }
                }
                from_browser = socket.recv() => match from_browser {
                    Some(Ok(Message::Binary(bytes))) => {
                        if game.write_all(&bytes).await.is_err() {
                            break;
                        }
                    }
                    Some(Ok(Message::Ping(_) | Message::Pong(_) | Message::Text(_))) => {}
                    _ => break,
                },
                from_game = game.read(&mut buf) => match from_game {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        heard = true;
                        if socket.send(Message::Binary(buf[..n].to_vec().into())).await.is_err() {
                            break;
                        }
                    }
                },
            }
        }
    }
    if heard {
        let _ = socket.send(Message::Close(None)).await;
    } else {
        eprintln!("web play: the game server on port {port} hung up without answering");
        close(socket, "the game server hung up".into()).await;
    }
    let _ = game.shutdown().await;
    BRIDGES.fetch_sub(1, Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_address_has_only_so_many_web_players() {
        let slots: Vec<_> = (0..MAX_FROM_ONE).map(|_| FromOne::take("198.51.100.20").unwrap()).collect();
        assert!(FromOne::take("198.51.100.20").is_none());
        assert!(FromOne::take("198.51.100.21").is_some());
        drop(slots);
        assert!(FromOne::take("198.51.100.20").is_some());
    }
}
