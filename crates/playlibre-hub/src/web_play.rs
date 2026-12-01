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

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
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

static BRIDGES: AtomicUsize = AtomicUsize::new(0);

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
) -> Response {
    let Some(fleet) = fleet else {
        return (StatusCode::NOT_FOUND, "this Hub doesn't run game servers").into_response();
    };
    let (door, player) = {
        let db = db.lock().unwrap();
        let Some(door) = fleet.web_door(&db, &server_id) else {
            return (StatusCode::NOT_FOUND, "that server isn't running").into_response();
        };
        let player = match (signed.player, signed.time, signed.signature) {
            (Some(player), Some(time), Some(signature)) => {
                if (now() - time).abs() > SIGNED_WITHIN
                    || !verify(&player, &web_play_message(&player, &server_id, time), &signature)
                {
                    return (StatusCode::FORBIDDEN, "that signature doesn't check out").into_response();
                }
                if let Some(why) = crate::family::playtime_up(&db, &player) {
                    return (StatusCode::FORBIDDEN, why).into_response();
                }
                Some(player)
            }
            (None, None, None) => None,
            _ => return (StatusCode::BAD_REQUEST, "player, time and signature go together").into_response(),
        };
        (door, player)
    };
    if BRIDGES.load(Ordering::Relaxed) >= MAX_BRIDGES {
        return (StatusCode::SERVICE_UNAVAILABLE, "too many players in web browsers right now")
            .into_response();
    }
    upgrade.max_message_size(MAX_FROM_BROWSER).on_upgrade(move |socket| bridge(socket, door, player))
}

/// Passes bytes between the browser and the server's web door until either
/// side hangs up.
async fn bridge(mut socket: WebSocket, (port, password): (u16, String), player: Option<String>) {
    BRIDGES.fetch_add(1, Ordering::Relaxed);
    let Ok(mut game) = TcpStream::connect(("127.0.0.1", port)).await else {
        BRIDGES.fetch_sub(1, Ordering::Relaxed);
        let _ = socket.send(Message::Close(None)).await;
        return;
    };
    let _ = game.set_nodelay(true);
    let line = format!("{password} {}\n", player.as_deref().unwrap_or("-"));
    if game.write_all(line.as_bytes()).await.is_ok() {
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            tokio::select! {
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
                        if socket.send(Message::Binary(buf[..n].to_vec().into())).await.is_err() {
                            break;
                        }
                    }
                },
            }
        }
    }
    let _ = socket.send(Message::Close(None)).await;
    let _ = game.shutdown().await;
    BRIDGES.fetch_sub(1, Ordering::Relaxed);
}
