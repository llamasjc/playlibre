//! Serving the Hub's connections, with limits on how many and how slow.

use std::collections::HashMap;
use std::convert::Infallible;
use std::future::Future;
use std::net::{IpAddr, SocketAddr};
use std::pin::pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::store::Hold;
use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::StatusCode;
use axum::http::header::UPGRADE;
use axum::response::{IntoResponse, Response};
use hyper::body::Incoming;
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use hyper_util::server::conn::auto::Builder;
use hyper_util::server::graceful::GracefulShutdown;
use hyper_util::service::TowerToHyperService;
use tokio::net::TcpListener;
use tokio::runtime::Handle;
use tokio::sync::Semaphore;
use tower::ServiceExt;

/// Connections open at once, from everyone.
const MOST_CONNECTIONS: usize = 4096;
/// Connections open at once from one address (a web server on this
/// computer passing callers on isn't counted).
const MOST_FROM_ONE: usize = 64;
/// How long a caller has to send a request's headers, and how long a
/// connection may sit idle between requests.
const HEADER_WAIT: Duration = Duration::from_secs(20);
/// How long connections get to finish once the Hub is stopping.
const STOP_WAIT: Duration = Duration::from_secs(10);
const MOST_BODY: usize = crate::MAX_PLACE * 4 + 64 * 1024;

/// Counts connections by address.
#[derive(Default)]
struct Open(Mutex<HashMap<IpAddr, usize>>);

struct Slot(Arc<Open>, IpAddr);

impl Open {
    fn take(self: &Arc<Self>, ip: IpAddr, most: usize) -> Option<Slot> {
        let mut open = self.0.hold();
        let n = open.entry(ip).or_insert(0);
        if *n >= most {
            return None;
        }
        *n += 1;
        Some(Slot(self.clone(), ip))
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        let mut open = (self.0).0.hold();
        if let Some(n) = open.get_mut(&self.1) {
            *n -= 1;
            if *n == 0 {
                open.remove(&self.1);
            }
        }
    }
}

pub(crate) fn ip_key(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => IpAddr::V4(v4),
            None => {
                let s = v6.segments();
                IpAddr::V6(std::net::Ipv6Addr::new(s[0], s[1], s[2], s[3], 0, 0, 0, 0))
            }
        },
        v4 => v4,
    }
}

/// Serves `app` on `listener` until `stop` finishes.
pub(crate) async fn serve(listener: TcpListener, app: Router, stop: impl Future<Output = ()>) {
    serve_waiting(listener, app, stop, HEADER_WAIT).await
}

async fn serve_waiting(listener: TcpListener, app: Router, stop: impl Future<Output = ()>, wait: Duration) {
    let open = Arc::new(Open::default());
    let total = Arc::new(Semaphore::new(MOST_CONNECTIONS));
    let graceful = GracefulShutdown::new();
    let mut stop = pin!(stop);
    loop {
        let (stream, peer) = tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok(accepted) => accepted,
                Err(_) => {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    continue;
                }
            },
            () = &mut stop => break,
        };
        let Ok(permit) = total.clone().try_acquire_owned() else { continue };
        let most = if peer.ip().is_loopback() { MOST_CONNECTIONS } else { MOST_FROM_ONE };
        let Some(slot) = open.take(ip_key(peer.ip()), most) else { continue };
        let _ = stream.set_nodelay(true);
        let app = app.clone();
        let service = tower::service_fn(move |mut request: hyper::Request<Incoming>| {
            request.extensions_mut().insert(ConnectInfo::<SocketAddr>(peer));
            answer(app.clone(), request)
        });
        let mut builder = Builder::new(TokioExecutor::new());
        builder.http1().timer(TokioTimer::new()).header_read_timeout(wait);
        builder.http2().timer(TokioTimer::new()).keep_alive_interval(wait);
        let connection = builder
            .serve_connection_with_upgrades(TokioIo::new(stream), TowerToHyperService::new(service))
            .into_owned();
        let connection = graceful.watch(connection);
        tokio::spawn(async move {
            let _ = connection.await;
            drop((permit, slot));
        });
    }
    let _ = tokio::time::timeout(STOP_WAIT, graceful.shutdown()).await;
}

async fn answer(app: Router, request: hyper::Request<Incoming>) -> Result<Response, Infallible> {
    let (parts, body) = request.into_parts();
    let body = if parts.headers.contains_key(UPGRADE) {
        Body::new(body)
    } else {
        match axum::body::to_bytes(Body::new(body), MOST_BODY).await {
            Ok(bytes) => Body::from(bytes),
            Err(_) => return Ok(StatusCode::PAYLOAD_TOO_LARGE.into_response()),
        }
    };
    let request = hyper::Request::from_parts(parts, body);
    let runtime = Handle::current();
    match tokio::task::spawn_blocking(move || runtime.block_on(app.oneshot(request))).await {
        Ok(response) => response,
        Err(_) => Ok(StatusCode::INTERNAL_SERVER_ERROR.into_response()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_address_has_only_so_many_connections() {
        let open = Arc::new(Open::default());
        let ip: IpAddr = "203.0.113.9".parse().unwrap();
        let slots: Vec<_> = (0..3).map(|_| open.take(ip, 3).unwrap()).collect();
        assert!(open.take(ip, 3).is_none());
        assert!(open.take("203.0.113.10".parse().unwrap(), 3).is_some());
        drop(slots);
        assert!(open.take(ip, 3).is_some());
        assert!(open.0.hold().len() <= 1);
    }

    #[test]
    fn one_ipv6_network_counts_as_one_address() {
        let a = ip_key("2001:db8:1:2:aaaa::1".parse().unwrap());
        let b = ip_key("2001:db8:1:2:bbbb::9".parse().unwrap());
        assert_eq!(a, b);
        assert_ne!(a, ip_key("2001:db8:1:3::1".parse().unwrap()));
        assert_eq!(ip_key("::ffff:198.51.100.7".parse().unwrap()), "198.51.100.7".parse::<IpAddr>().unwrap());
    }

    #[tokio::test]
    async fn a_caller_who_never_finishes_is_hung_up_on() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new().route("/", axum::routing::get(|| async { "hi" }));
        tokio::spawn(serve_waiting(listener, app, std::future::pending(), Duration::from_millis(300)));
        let mut slow = tokio::net::TcpStream::connect(addr).await.unwrap();
        slow.write_all(b"GET / HTTP/1.1\r\nHost: x\r\n").await.unwrap();
        let mut buf = Vec::new();
        let read = tokio::time::timeout(Duration::from_secs(5), slow.read_to_end(&mut buf)).await;
        assert!(read.is_ok(), "still open");
        let mut fine = tokio::net::TcpStream::connect(addr).await.unwrap();
        fine.write_all(b"GET / HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").await.unwrap();
        let mut buf = Vec::new();
        fine.read_to_end(&mut buf).await.unwrap();
        assert!(String::from_utf8_lossy(&buf).ends_with("hi"));
    }

    async fn ask(addr: SocketAddr, request: &str) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut buf = vec![0; 4096];
        let mut got = Vec::new();
        while let Ok(Ok(n)) = tokio::time::timeout(Duration::from_secs(1), stream.read(&mut buf)).await {
            if n == 0 {
                break;
            }
            got.extend_from_slice(&buf[..n]);
        }
        String::from_utf8_lossy(&got).into_owned()
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn slow_and_broken_routes_leave_the_rest_answering() {
        use axum::extract::ws::{Message, WebSocketUpgrade};
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new()
            .route("/", axum::routing::get(|| async { "hi" }))
            .route("/slow", axum::routing::get(|| async { std::thread::sleep(Duration::from_secs(3)) }))
            .route("/broken", axum::routing::get(|| async { panic!("broken") }))
            .route(
                "/ws",
                axum::routing::get(|ws: WebSocketUpgrade| async {
                    ws.on_upgrade(|mut socket| async move {
                        let _ = socket.send(Message::Text("hello".into())).await;
                    })
                }),
            );
        tokio::spawn(serve(listener, app, std::future::pending()));
        let close = "HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n";
        tokio::spawn(async move { ask(addr, &format!("GET /slow {close}")).await });
        tokio::time::sleep(Duration::from_millis(200)).await;
        let started = std::time::Instant::now();
        assert!(ask(addr, &format!("GET / {close}")).await.ends_with("hi"));
        assert!(started.elapsed() < Duration::from_secs(2));
        assert!(ask(addr, &format!("GET /broken {close}")).await.starts_with("HTTP/1.1 500"));
        let ws = ask(
            addr,
            "GET /ws HTTP/1.1\r\nHost: x\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\
             Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n",
        )
        .await;
        assert!(ws.starts_with("HTTP/1.1 101"), "{ws}");
        assert!(ws.contains("hello"), "{ws}");
    }
}
