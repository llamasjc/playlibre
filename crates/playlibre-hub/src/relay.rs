//! The Hub's relay: players who join a community server through it reach
//! the host without the host ever seeing their address, only the relay's.
//!
//! It is iroh's relay server, the same kind the app falls back to when two
//! computers can't reach each other directly. It speaks plain HTTP on this
//! computer only; the web server in front of the Hub (Caddy) gives it HTTPS
//! and passes `/relay` on to it, so it needs no name or certificate of its
//! own. What goes through it is encrypted end to end between player and host:
//! the relay can't read it, and only sees who talks to whom.

use std::net::SocketAddr;
use std::num::NonZeroU32;

use iroh_relay::server::{ClientRateLimit, Limits, RelayConfig, Server, ServerConfig};

/// The most one player may send through it each second. A busy game sends
/// well under 100 KB/s; this leaves room for loading big places.
const BYTES_PER_SECOND: u32 = 2 * 1024 * 1024;
/// How much of that may come in one go.
const BURST_BYTES: u32 = 8 * 1024 * 1024;
/// Players' keys kept to check their signatures quickly.
const KEY_CACHE: usize = 100_000;

/// Starts the relay on `addr` (keep it on this computer). It stops when the
/// returned server is dropped.
pub async fn run(addr: SocketAddr) -> Result<Server, String> {
    let mut relay = RelayConfig::new(addr);
    let mut rate = ClientRateLimit::new(NonZeroU32::new(BYTES_PER_SECOND).expect("not zero"));
    rate.max_burst_bytes = NonZeroU32::new(BURST_BYTES);
    let mut limits = Limits::default();
    limits.client_rx = Some(rate);
    relay.limits = limits;
    relay.key_cache_capacity = Some(KEY_CACHE);
    let mut config = ServerConfig::default();
    config.relay = Some(relay);
    Server::spawn(config).await.map_err(|e| format!("could not start the relay on {addr}: {e}"))
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn the_relay_answers_on_this_computer() {
        let server = super::run(([127, 0, 0, 1], 0).into()).await.unwrap();
        let addr = server.http_addr().expect("it listens");
        assert!(addr.ip().is_loopback());
        // Its own health check, which a web server in front can use too.
        let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        stream
            .write_all(b"GET /ping HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).await.unwrap();
        assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    }
}
