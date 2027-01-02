use std::collections::{BTreeMap, HashMap};
use std::net::SocketAddr;
use std::process::Child;
use std::time::{Duration, Instant};

use crate::store::Hold;
use crate::{FleetOptions, HubClient, RegionInfo, RegionOrders, RegionPoll};

pub(crate) type Pings = std::sync::Arc<std::sync::Mutex<Option<(Instant, BTreeMap<String, u32>)>>>;

const PINGS_KEPT: Duration = Duration::from_secs(600);

impl HubClient {
    pub fn regions(&self) -> Result<Vec<RegionInfo>, String> {
        self.agent
            .get(format!("{}/regions", self.base))
            .call()
            .and_then(|mut r| r.body_mut().read_json())
            .map_err(|e| format!("could not reach the Hub: {e}"))
    }

    pub fn pings(&self) -> BTreeMap<String, u32> {
        if let Some((at, pings)) = self.pings.hold().as_ref()
            && at.elapsed() < PINGS_KEPT
        {
            return pings.clone();
        }
        let regions = self.regions().unwrap_or_default();
        let threads: Vec<_> = regions
            .into_iter()
            .take(16)
            .map(|r| {
                let url = if r.ping_url.is_empty() { format!("{}/ping", self.base) } else { r.ping_url };
                std::thread::spawn(move || ping(&url).map(|ms| (r.name, ms)))
            })
            .collect();
        let pings: BTreeMap<String, u32> =
            threads.into_iter().filter_map(|t| t.join().ok().flatten()).collect();
        *self.pings.hold() = Some((Instant::now(), pings.clone()));
        pings
    }
}

fn ping(url: &str) -> Option<u32> {
    let local = url.contains("://127.") || url.contains("://localhost") || url.contains("://[::1]");
    let mut config = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(2)));
    if local {
        config = config.proxy(None);
    }
    let agent = ureq::Agent::from(config.build());
    let mut times = Vec::new();
    for _ in 0..4 {
        let at = Instant::now();
        agent.get(url).call().ok()?;
        times.push(at.elapsed());
    }
    let best = times.iter().skip(1).min()?;
    Some((best.as_millis() as u32).max(1))
}

#[derive(Debug, Clone)]
pub struct RegionOptions {
    pub hub: String,
    pub name: String,
    pub token: String,
    pub ping_url: String,
    pub port: u16,
    pub fleet: FleetOptions,
    pub relay_port: Option<u16>,
    pub relay_url: Option<String>,
}

pub fn run_region(o: RegionOptions) -> Result<(), String> {
    let addr = SocketAddr::from(([0, 0, 0, 0], o.port));
    let listener =
        std::net::TcpListener::bind(addr).map_err(|e| format!("could not listen on {addr}: {e}"))?;
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    let relay_port = o.relay_port;
    let (relay_tx, relay_rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("a runtime");
        runtime.block_on(async move {
            let _relay = match relay_port {
                Some(port) => match crate::relay::run(SocketAddr::from(([127, 0, 0, 1], port))).await {
                    Ok(relay) => {
                        let _ = relay_tx.send(Ok(()));
                        Some(relay)
                    }
                    Err(e) => {
                        let _ = relay_tx.send(Err(e));
                        return;
                    }
                },
                None => {
                    let _ = relay_tx.send(Ok(()));
                    None
                }
            };
            let Ok(listener) = tokio::net::TcpListener::from_std(listener) else { return };
            let app = axum::Router::new()
                .route("/ping", axum::routing::get(|| async { axum::http::StatusCode::NO_CONTENT }))
                .layer(axum::middleware::map_response(|mut r: axum::response::Response| async move {
                    r.headers_mut()
                        .insert("access-control-allow-origin", axum::http::HeaderValue::from_static("*"));
                    r
                }));
            crate::serve::serve(listener, app, std::future::pending()).await;
        });
    });
    relay_rx.recv().map_err(|_| "the relay stopped".to_owned())??;
    let relay_url = match (o.relay_port, &o.relay_url) {
        (Some(port), Some(url)) => {
            println!("Relay on http://127.0.0.1:{port}/relay, told to the Hub as {url}");
            url.clone()
        }
        _ => String::new(),
    };
    let hub = o.hub.trim_end_matches('/').to_owned();
    println!(
        "Region {} of {hub}: up to {} game servers of {} players (UDP ports from {}), /ping on {addr}",
        o.name, o.fleet.max_servers, o.fleet.players_per_server, o.fleet.first_udp_port
    );
    let agent = ureq::Agent::from(
        ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(10))).build(),
    );
    let mut children: HashMap<String, (Child, u16)> = HashMap::new();
    loop {
        children.retain(|id, (child, _)| {
            let done = !matches!(child.try_wait(), Ok(None));
            if done {
                println!("Server {id} stopped");
                let _ = std::fs::remove_file(o.fleet.dir.join(format!("{id}.key")));
            }
            !done
        });
        let poll = RegionPoll {
            name: o.name.clone(),
            token: o.token.clone(),
            ping_url: o.ping_url.clone(),
            max_servers: o.fleet.max_servers,
            running: children.keys().cloned().collect(),
            relay_url: relay_url.clone(),
        };
        let orders: RegionOrders = match agent
            .post(format!("{hub}/regions/poll"))
            .send_json(&poll)
            .and_then(|mut r| r.body_mut().read_json())
        {
            Ok(orders) => orders,
            Err(e) => {
                eprintln!("could not reach the Hub: {e}");
                std::thread::sleep(Duration::from_secs(5));
                continue;
            }
        };
        for (id, (child, _)) in &mut children {
            if !orders.servers.contains(id) {
                let _ = child.kill();
            }
        }
        for s in orders.start {
            let key: Option<[u8; 32]> =
                data_encoding::HEXLOWER.decode(s.key.as_bytes()).ok().and_then(|k| k.try_into().ok());
            let used: Vec<u16> = children.values().map(|(_, port)| *port).collect();
            let (Some(key), Some(port)) = (key, crate::fleet::free_port(&o.fleet, &used)) else { continue };
            if crate::player_id_of(&key) != s.server_id {
                continue;
            }
            let started = crate::fleet::spawn(
                &o.fleet,
                &hub,
                &s.server_id,
                &key,
                &s.game_id,
                s.place_id,
                s.access_code.as_deref(),
                s.private_owner.as_deref(),
                port,
            );
            match started {
                Ok(child) => {
                    println!("Starting a server of {} ({}) on UDP port {port}", s.game_id, s.server_id);
                    children.insert(s.server_id, (child, port));
                }
                Err(e) => eprintln!("could not start a server of {}: {e}", s.game_id),
            }
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}
