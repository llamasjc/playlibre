//! Player identity and join codes for PlayLibre.
//!
//! A hosted game listens on a local TCP port (see `playlibre_engine::net`).
//! This crate carries that game between computers over [iroh], which
//! connects two computers directly even when both sit behind home routers,
//! and falls back to a relay server when a direct path cannot be found.
//!
//! - [`Identity`] is a player's keypair, made once and kept on disk. Its
//!   public half is the player's permanent ID and the iroh endpoint ID.
//! - [`HostTunnel`] runs next to a hosted game and hands out a join code.
//! - [`JoinTunnel`] takes a join code and gives back a local address that
//!   `PlaySession::join` connects to as if the host were on this computer.
//!
//! - [`Pinger`] measures how far away hosts are, for server lists.
//!
//! The game also sends datagrams beside its connection, to the same port:
//! things a lost packet shouldn't hold up, such as where parts are this
//! step. A tunnel carries those as QUIC datagrams, which are just as
//! unreliable and unordered, so they never wait behind the connection.
//!
//! Every connection is encrypted end to end, relayed or not.

use std::fmt;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use data_encoding::BASE32_NOPAD;
use iroh::endpoint::{ConnectOptions, Connection, RecvStream, SendDatagramError, SendStream, presets};
use iroh::{Endpoint, EndpointAddr, RelayMode, SecretKey};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::oneshot;

/// The protocol name both sides agree on. Bump the number when the game's
/// wire protocol changes in a way old versions cannot read.
pub const ALPN: &[u8] = b"playlibre/game/1";

pub const JOIN_ALPN: &[u8] = b"playlibre/game/2";

const PROOF_LINE: usize = 256;

/// Every join code starts with this, so the Join box can tell a code from an
/// address.
pub const CODE_PREFIX: &str = "lrx1";

/// The protocol server lists use to time a round trip to a host. A host
/// echoes back whatever arrives on each stream.
pub const PING_ALPN: &[u8] = b"playlibre/ping/1";

/// How long a host waits to reach a relay before handing out a code that
/// only holds its direct addresses.
const ONLINE_WAIT: Duration = Duration::from_secs(8);

/// The longest datagram of the game's carried (it sends at most 1,100
/// bytes); anything longer is not the game's.
const MAX_GAME_DATAGRAM: usize = 2048;

// ---------------------------------------------------------------------------
// Identity
// ---------------------------------------------------------------------------

/// A player's keypair. The secret half never leaves this computer.
#[derive(Clone)]
pub struct Identity {
    key: SecretKey,
}

impl Identity {
    /// A fresh identity that is not saved anywhere.
    pub fn generate() -> Self {
        Self { key: SecretKey::generate() }
    }

    /// The identity saved at `path`, making and saving a new one the first
    /// time. The file holds the 32-byte secret key and nothing else.
    pub fn load_or_create(path: &Path) -> std::io::Result<Self> {
        match std::fs::read(path) {
            Ok(bytes) => {
                let bytes: [u8; 32] = bytes.as_slice().try_into().map_err(|_| {
                    std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        format!("{} is not a PlayLibre identity", path.display()),
                    )
                })?;
                Ok(Self { key: SecretKey::from_bytes(&bytes) })
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let identity = Self::generate();
                if let Some(dir) = path.parent() {
                    std::fs::create_dir_all(dir)?;
                }
                write_private(path, &identity.key.to_bytes())?;
                Ok(identity)
            }
            Err(e) => Err(e),
        }
    }

    /// The identity whose secret key is `bytes`, such as one signed in to
    /// with a password.
    pub fn from_secret_bytes(bytes: &[u8; 32]) -> Self {
        Self { key: SecretKey::from_bytes(bytes) }
    }

    /// The secret key itself. Only for sealing it with a password; never
    /// send it anywhere.
    pub fn secret_bytes(&self) -> [u8; 32] {
        self.key.to_bytes()
    }

    /// Saves this identity at `path` in place of whatever is there. A
    /// different identity already there is kept beside it as
    /// `<name>.old-<seconds since 1970>`, whose path comes back, so no
    /// account is ever lost by signing in to another.
    pub fn save_replacing(&self, path: &Path) -> std::io::Result<Option<std::path::PathBuf>> {
        let mut kept = None;
        match std::fs::read(path) {
            Ok(old) if old == self.key.to_bytes() => return Ok(None),
            Ok(_) => {
                let secs = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_secs());
                let mut name = path.file_name().unwrap_or_default().to_os_string();
                name.push(format!(".old-{secs}"));
                let old_path = path.with_file_name(name);
                std::fs::rename(path, &old_path)?;
                kept = Some(old_path);
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if let Some(dir) = path.parent() {
                    std::fs::create_dir_all(dir)?;
                }
            }
            Err(e) => return Err(e),
        }
        write_private(path, &self.key.to_bytes())?;
        Ok(kept)
    }

    /// Saves this identity at `path`, over whatever is there (for keys
    /// kept somewhere else too, such as accounts saved on this computer).
    pub fn save_over(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let mut name = path.file_name().unwrap_or_default().to_os_string();
        name.push(".new");
        let new = path.with_file_name(name);
        let _ = std::fs::remove_file(&new);
        write_private(&new, &self.key.to_bytes())?;
        std::fs::rename(&new, path)
    }

    /// The player's permanent ID: their public key, as text.
    pub fn player_id(&self) -> String {
        self.key.public().to_string()
    }

    /// `message` signed with this identity's secret key, as hex, for
    /// anyone with the player id to check.
    pub fn sign(&self, message: &[u8]) -> String {
        data_encoding::HEXLOWER.encode(&self.key.sign(message).to_bytes())
    }
}

impl fmt::Debug for Identity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Identity").field("player_id", &self.player_id()).finish_non_exhaustive()
    }
}

#[cfg(unix)]
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(path)?;
    file.write_all(bytes)
}

#[cfg(not(unix))]
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    std::fs::write(path, bytes)
}

// ---------------------------------------------------------------------------
// Join codes
// ---------------------------------------------------------------------------

/// Whether `text` looks like a join code rather than an address.
pub fn is_join_code(text: &str) -> bool {
    text.trim().to_ascii_lowercase().starts_with(CODE_PREFIX)
}

/// The join code for a host reachable at `addr`.
fn encode_code(addr: &EndpointAddr) -> String {
    let json = serde_json::to_vec(addr).expect("an endpoint address always serializes");
    format!("{CODE_PREFIX}{}", BASE32_NOPAD.encode(&json).to_ascii_lowercase())
}

/// The host a join code points at.
fn decode_code(code: &str) -> Result<EndpointAddr, String> {
    let code = code.trim().to_ascii_lowercase();
    let body = code.strip_prefix(CODE_PREFIX).ok_or("that is not a join code")?;
    let body: String = body.chars().filter(|c| !c.is_whitespace() && *c != '-').collect();
    let bytes = BASE32_NOPAD
        .decode(body.to_ascii_uppercase().as_bytes())
        .map_err(|_| "that join code is damaged; copy it again".to_owned())?;
    serde_json::from_slice(&bytes).map_err(|_| "that join code is damaged; copy it again".to_owned())
}

// ---------------------------------------------------------------------------
// Networks
// ---------------------------------------------------------------------------

/// Which network a tunnel uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Network {
    /// The internet: direct connections where possible, iroh's public relays
    /// and address lookup otherwise.
    #[default]
    Internet,
    /// The internet, but only ever through a relay: this computer sends the
    /// other side no address of its own, so a host sees the relay's address
    /// instead of the player's. A little slower than a direct path. For
    /// joining and pinging hosts the player doesn't know.
    Private,
    /// Only direct connections, with no relay or lookup servers. For tests
    /// and games on one home network.
    LocalOnly,
}

/// Relays to use before iroh's own, such as the Hub's.
static RELAYS: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Uses the relays at `urls` (such as `https://hub.playlibre.net`) first,
/// with iroh's public ones after them, in tunnels started from now on.
/// Addresses that aren't URLs are left out.
pub fn use_relays(urls: &[String]) {
    let kept = urls.iter().filter(|u| u.parse::<iroh::RelayUrl>().is_ok()).cloned().collect();
    *RELAYS.lock().unwrap() = kept;
}

/// The relays tunnels use: [`use_relays`]' and iroh's own.
fn relay_mode() -> RelayMode {
    let ours: Vec<iroh::RelayUrl> = RELAYS.lock().unwrap().iter().filter_map(|u| u.parse().ok()).collect();
    if ours.is_empty() {
        return iroh::endpoint::default_relay_mode();
    }
    let theirs: Vec<iroh::RelayUrl> = iroh::defaults::prod::default_relay_map().urls();
    RelayMode::custom(ours.into_iter().chain(theirs))
}

/// A relay for tests, used instead of every other (with its self-made
/// certificate trusted).
#[cfg(test)]
static TEST_RELAY: Mutex<Option<iroh::RelayMap>> = Mutex::new(None);

async fn bind(identity: &Identity, network: Network, alpns: Vec<Vec<u8>>) -> Result<Endpoint, String> {
    bind_on(identity, network, alpns, None).await
}

/// [`bind`], on UDP port `udp_port` when given (a server behind a firewall
/// opens that port so players reach it directly, not through a relay).
async fn bind_on(
    identity: &Identity,
    network: Network,
    alpns: Vec<Vec<u8>>,
    udp_port: Option<u16>,
) -> Result<Endpoint, String> {
    let mut builder = match network {
        Network::Internet | Network::Private => Endpoint::builder(presets::N0).relay_mode(relay_mode()),
        Network::LocalOnly => Endpoint::builder(presets::Minimal).relay_mode(RelayMode::Disabled),
    };
    #[cfg(test)]
    if network != Network::LocalOnly
        && let Some(map) = TEST_RELAY.lock().unwrap().clone()
    {
        builder = Endpoint::builder(presets::Minimal)
            .relay_mode(RelayMode::Custom(map))
            .ca_tls_config(iroh::tls::CaTlsConfig::insecure_skip_verify());
    }
    if network == Network::Private {
        // No sockets of its own: everything goes through a relay, so no
        // address of this computer's is ever sent to the other side.
        builder = builder.clear_ip_transports();
    }
    if let Some(port) = udp_port.filter(|_| network != Network::Private) {
        builder = builder
            .bind_addr(SocketAddr::from((Ipv4Addr::UNSPECIFIED, port)))
            .map_err(|e| format!("could not use UDP port {port}: {e}"))?;
    }
    builder
        .secret_key(identity.key.clone())
        .alpns(alpns)
        .bind()
        .await
        .map_err(|e| format!("could not start networking: {e}"))
}

/// Shared between a tunnel and its background thread.
#[derive(Default)]
struct Status {
    code: Mutex<Option<String>>,
    error: Mutex<Option<String>>,
    connections: AtomicUsize,
    /// The endpoint, once bound, so stopping can close it politely and the
    /// other side hears about it at once.
    endpoint: Mutex<Option<Endpoint>>,
    /// Who each of the tunnel's connections to the game is: the local
    /// address it connects from, and the player id the other computer
    /// proved by its key.
    guests: Mutex<std::collections::HashMap<SocketAddr, String>>,
    /// Connections open through the tunnel, by the other computer's id.
    open: Mutex<std::collections::HashMap<String, usize>>,
    /// The tunnel's thread has ended (its endpoint closed).
    finished: AtomicBool,
}

/// Connections open through a host's tunnel at once, from everyone.
const MOST_TUNNELED: usize = 512;
/// The same from one computer.
const MOST_FROM_ONE: usize = 4;

/// A connection counted in [`Status::open`] until dropped.
struct Opened(Arc<Status>, String);

impl Status {
    fn open(self: &Arc<Self>, id: String) -> Option<Opened> {
        let mut open = self.open.lock().unwrap();
        let total: usize = open.values().sum();
        let n = open.entry(id.clone()).or_insert(0);
        if total >= MOST_TUNNELED || *n >= MOST_FROM_ONE {
            if *n == 0 {
                open.remove(&id);
            }
            return None;
        }
        *n += 1;
        Some(Opened(self.clone(), id))
    }
}

impl Drop for Opened {
    fn drop(&mut self) {
        let mut open = self.0.open.lock().unwrap();
        if let Some(n) = open.get_mut(&self.1) {
            *n -= 1;
            if *n == 0 {
                open.remove(&self.1);
            }
        }
    }
}

impl Status {
    fn fail(&self, error: impl Into<String>) {
        *self.error.lock().unwrap() = Some(error.into());
    }
}

/// Runs `task` on its own small runtime in a background thread until it
/// ends or `stop` fires.
fn spawn<F>(name: &str, status: Arc<Status>, task: F) -> Result<oneshot::Sender<()>, String>
where
    F: Future<Output = ()> + Send + 'static,
{
    let (stop, stopped) = oneshot::channel::<()>();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name(name)
        .enable_all()
        .build()
        .map_err(|e| format!("could not start networking: {e}"))?;
    let done = status.clone();
    std::thread::Builder::new()
        .name(name.to_owned())
        .spawn(move || {
            runtime.block_on(async move {
                tokio::select! {
                    () = task => {}
                    _ = stopped => {}
                }
                let endpoint = status.endpoint.lock().unwrap().take();
                if let Some(endpoint) = endpoint {
                    let _ = tokio::time::timeout(Duration::from_secs(1), endpoint.close()).await;
                }
            });
            // Dropping the runtime cancels every connection still open.
            runtime.shutdown_timeout(Duration::from_millis(500));
            done.finished.store(true, Ordering::Relaxed);
        })
        .map_err(|e| format!("could not start networking: {e}"))?;
    Ok(stop)
}

/// Carries the game's datagrams between `udp` and the connection's QUIC
/// datagrams until the connection ends. `game` is where the game's side
/// of them is: the host's game, or, joining, the first local address that
/// sends one (the game, which then connects its datagrams to us).
///
/// A datagram too long for the path as QUIC sees it right now (a smaller
/// path than usual) goes on a stream of its own instead of being lost
/// every time; one that is merely lost on the way is lost, as the game
/// expects.
async fn carry_datagrams(udp: Arc<UdpSocket>, connection: Connection, mut game: Option<SocketAddr>) {
    let learn = game.is_none();
    let mut buf = vec![0u8; MAX_GAME_DATAGRAM];
    loop {
        tokio::select! {
            got = udp.recv_from(&mut buf) => {
                // Errors here are word that one of ours found nobody
                // listening; the socket goes on.
                let Ok((n, from)) = got else { continue };
                if !from.ip().is_loopback() || (!learn && Some(from) != game) {
                    continue;
                }
                game = Some(from);
                let datagram = Bytes::copy_from_slice(&buf[..n]);
                match connection.send_datagram(datagram.clone()) {
                    Ok(()) => {}
                    Err(SendDatagramError::TooLarge) => {
                        let connection = connection.clone();
                        tokio::spawn(async move {
                            if let Ok(mut send) = connection.open_uni().await {
                                let _ = send.write_all(&datagram).await;
                                let _ = send.finish();
                            }
                        });
                    }
                    Err(SendDatagramError::ConnectionLost(_)) => return,
                    // The other side takes no datagrams (an older copy):
                    // the game finds out by hearing nothing back.
                    Err(_) => {}
                }
            }
            got = connection.read_datagram() => {
                let Ok(datagram) = got else { return };
                if let Some(to) = game {
                    let _ = udp.send_to(&datagram, to).await;
                }
            }
            got = connection.accept_uni() => {
                let Ok(mut recv) = got else { return };
                let (udp, to) = (udp.clone(), game);
                tokio::spawn(async move {
                    if let (Ok(datagram), Some(to)) = (recv.read_to_end(MAX_GAME_DATAGRAM).await, to) {
                        let _ = udp.send_to(&datagram, to).await;
                    }
                });
            }
        }
    }
}

/// Copies bytes both ways between a TCP connection and an iroh stream until
/// both sides have finished, passing each end-of-stream along so the game on
/// either side sees the other leave. The game's datagrams travel beside
/// them on `udp` while it lasts (see [`carry_datagrams`]).
async fn pipe(
    tcp: TcpStream,
    connection: Connection,
    opened: bool,
    udp: Option<(Arc<UdpSocket>, Option<SocketAddr>)>,
    streams: Option<(SendStream, RecvStream)>,
) {
    let datagrams = udp.map(|(udp, game)| tokio::spawn(carry_datagrams(udp, connection.clone(), game)));
    use tokio::io::AsyncWriteExt;
    let streams = match streams {
        Some(streams) => Ok(streams),
        None if opened => connection.open_bi().await,
        None => connection.accept_bi().await,
    };
    let Ok((mut send, mut recv)) = streams else { return };
    let _ = tcp.set_nodelay(true);
    let (mut tcp_read, mut tcp_write) = tcp.into_split();
    let up = async {
        let _ = tokio::io::copy(&mut tcp_read, &mut send).await;
        let _ = send.finish();
    };
    let down = async {
        let _ = tokio::io::copy(&mut recv, &mut tcp_write).await;
        let _ = tcp_write.shutdown().await;
    };
    tokio::join!(up, down);
    if let Some(datagrams) = datagrams {
        datagrams.abort();
    }
    if opened {
        // Everything the host sent has arrived, so the joiner can hang up.
        connection.close(0u32.into(), b"bye");
    } else {
        // Give the joiner a moment to read the last bytes, then hang up.
        let _ = tokio::time::timeout(Duration::from_secs(5), connection.closed()).await;
    }
}

// ---------------------------------------------------------------------------
// Hosting
// ---------------------------------------------------------------------------

/// Lets players with the join code reach a game hosted on `game_port`.
/// Dropping it stops new and current players from reaching the game.
pub struct HostTunnel {
    status: Arc<Status>,
    _stop: oneshot::Sender<()>,
}

impl HostTunnel {
    /// Starts handing out a join code for the game on local `game_port`.
    /// The code appears in [`code`](Self::code) within a few seconds.
    pub fn start(identity: &Identity, network: Network, game_port: u16) -> Result<Self, String> {
        Self::start_on(identity, network, game_port, None)
    }

    /// [`start`](Self::start), taking players on UDP port `udp_port` when
    /// given rather than any free one.
    pub fn start_on(
        identity: &Identity,
        network: Network,
        game_port: u16,
        udp_port: Option<u16>,
    ) -> Result<Self, String> {
        let status = Arc::new(Status::default());
        let identity = identity.clone();
        let shared = status.clone();
        let stop = spawn("playlibre-host-net", status.clone(), async move {
            let endpoint = match bind_on(
                &identity,
                network,
                vec![JOIN_ALPN.to_vec(), ALPN.to_vec(), PING_ALPN.to_vec()],
                udp_port,
            )
            .await
            {
                Ok(endpoint) => endpoint,
                Err(e) => return shared.fail(e),
            };
            *shared.endpoint.lock().unwrap() = Some(endpoint.clone());
            let me = endpoint.id();
            if network == Network::Internet {
                // Wait for a relay so the code works from anywhere; a code
                // with only direct addresses still works nearby.
                let _ = tokio::time::timeout(ONLINE_WAIT, endpoint.online()).await;
            }
            *shared.code.lock().unwrap() = Some(encode_code(&endpoint.addr()));
            while let Some(incoming) = endpoint.accept().await {
                let shared = shared.clone();
                tokio::spawn(async move {
                    let Ok(connection) = incoming.await else { return };
                    let Some(_opened) = shared.open(connection.remote_id().to_string()) else {
                        connection.close(2u32.into(), b"too many connections");
                        return;
                    };
                    if connection.alpn() == PING_ALPN {
                        return answer_pings(connection).await;
                    }
                    let (player, streams) = if connection.alpn() == JOIN_ALPN {
                        let Ok(Ok((send, mut recv))) =
                            tokio::time::timeout(REACH_WAIT, connection.accept_bi()).await
                        else {
                            return;
                        };
                        let Some(player) = read_proof(&mut recv, me, connection.remote_id()).await else {
                            connection.close(3u32.into(), b"bad proof");
                            return;
                        };
                        (player, Some((send, recv)))
                    } else {
                        (Some(connection.remote_id().to_string()), None)
                    };
                    let Ok(tcp) = TcpStream::connect((Ipv4Addr::LOCALHOST, game_port)).await else {
                        connection.close(1u32.into(), b"game not running");
                        return;
                    };
                    // Noted before any of the player's bytes reach the game,
                    // so the game always finds them.
                    let from = tcp.local_addr().ok();
                    if let (Some(from), Some(player)) = (from, player) {
                        shared.guests.lock().unwrap().insert(from, player);
                    }
                    // The player's datagrams reach the game from a socket of
                    // their own, so the game tells players apart by it.
                    let udp = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))
                        .await
                        .ok()
                        .map(|udp| (Arc::new(udp), Some(SocketAddr::from((Ipv4Addr::LOCALHOST, game_port)))));
                    shared.connections.fetch_add(1, Ordering::Relaxed);
                    pipe(tcp, connection, false, udp, streams).await;
                    shared.connections.fetch_sub(1, Ordering::Relaxed);
                    if let Some(from) = from {
                        shared.guests.lock().unwrap().remove(&from);
                    }
                });
            }
        })?;
        Ok(Self { status, _stop: stop })
    }

    /// The code others paste into Join, once networking is ready.
    pub fn code(&self) -> Option<String> {
        self.status.code.lock().unwrap().clone()
    }

    /// Why hosting over the internet stopped working, if it did.
    pub fn error(&self) -> Option<String> {
        self.status.error.lock().unwrap().clone()
    }

    /// How many players are connected through the tunnel right now.
    pub fn connections(&self) -> usize {
        self.status.connections.load(Ordering::Relaxed)
    }

    /// Tells the game who connected: give it the address a connection to
    /// the game came from, and it says which player's computer is at the
    /// other end of the tunnel. The id is proved by that computer's key,
    /// so unlike the name a player gives, it can't be made up. `None` for
    /// connections that didn't come through this tunnel.
    pub fn guest_lookup(&self) -> impl Fn(SocketAddr) -> Option<String> + Send + Sync + 'static {
        let status = self.status.clone();
        move |from| status.guests.lock().unwrap().get(&from).cloned()
    }
}

/// Echoes each ping stream back until the pinger hangs up.
async fn answer_pings(connection: Connection) {
    while let Ok(Ok((mut send, mut recv))) =
        tokio::time::timeout(Duration::from_secs(10), connection.accept_bi()).await
    {
        tokio::spawn(async move {
            if let Ok(bytes) = recv.read_to_end(64).await {
                let _ = send.write_all(&bytes).await;
                let _ = send.finish();
            }
        });
    }
}

fn proof_message(host: iroh::EndpointId, device: iroh::EndpointId) -> Vec<u8> {
    format!("playlibre join {host} {device}").into_bytes()
}

fn proof_line(account: &Identity, host: iroh::EndpointId, device: iroh::EndpointId) -> Vec<u8> {
    let mut line =
        format!("{} {}", account.player_id(), account.sign(&proof_message(host, device))).into_bytes();
    line.push(b'\n');
    line
}

async fn read_proof(
    recv: &mut RecvStream,
    host: iroh::EndpointId,
    device: iroh::EndpointId,
) -> Option<Option<String>> {
    let mut line = Vec::new();
    let read = async {
        let mut byte = [0u8; 1];
        while line.len() < PROOF_LINE {
            recv.read_exact(&mut byte).await.ok()?;
            if byte[0] == b'\n' {
                return Some(());
            }
            line.push(byte[0]);
        }
        None
    };
    tokio::time::timeout(Duration::from_secs(10), read).await.ok()??;
    let line = String::from_utf8(line).ok()?;
    if line == "-" {
        return Some(None);
    }
    let (player, signature) = line.split_once(' ')?;
    let key = player.parse::<iroh::PublicKey>().ok()?;
    let bytes = data_encoding::HEXLOWER.decode(signature.as_bytes()).ok()?;
    let bytes = <[u8; 64]>::try_from(bytes.as_slice()).ok()?;
    key.verify(&proof_message(host, device), &iroh::Signature::from_bytes(&bytes)).ok()?;
    Some(Some(player.to_owned()))
}

// ---------------------------------------------------------------------------
// Players in a web browser
// ---------------------------------------------------------------------------

/// What a server's identity signs to make its [`WebDoor`]'s password. The
/// Hub that started the server has its key too, so it works the same
/// password out without it being stored or sent anywhere else.
pub const WEB_DOOR_MESSAGE: &[u8] = b"playlibre web door";

/// The longest first line a [`WebDoor`] reads.
const DOOR_LINE: usize = 512;

/// Lets players in a web browser into a game hosted on this computer.
///
/// A browser can't use the join-code tunnel (it has no UDP), so it opens a
/// WebSocket to the Hub instead, and the Hub, which started this server,
/// passes the bytes on to this door: a TCP port on this computer only. Each
/// connection starts with one line, `<password> <player id>` (`-` for a
/// player who isn't signed in), the password being this server's
/// signature of [`WEB_DOOR_MESSAGE`]; the Hub has already checked the
/// player's own signature. After that it is a connection to the game like
/// any other, and [`HostTunnel::guest_lookup`] knows who it is.
///
/// Dropping it closes the door; players already in carry on.
pub struct WebDoor {
    _stop: oneshot::Sender<()>,
}

impl HostTunnel {
    /// Opens a [`WebDoor`] on `web_port` (on this computer only) into the
    /// game on local `game_port`, for the server with `identity`.
    pub fn open_web_door(
        &self,
        identity: &Identity,
        game_port: u16,
        web_port: u16,
    ) -> Result<WebDoor, String> {
        let password = identity.sign(WEB_DOOR_MESSAGE);
        let guests = self.status.clone();
        let status = Arc::new(Status::default());
        let shared = status.clone();
        let stop = spawn("playlibre-web-door", status, async move {
            let listener = match TcpListener::bind((Ipv4Addr::LOCALHOST, web_port)).await {
                Ok(listener) => listener,
                Err(e) => return shared.fail(format!("could not open the web door on port {web_port}: {e}")),
            };
            while let Ok((visitor, _)) = listener.accept().await {
                let (guests, password) = (guests.clone(), password.clone());
                tokio::spawn(async move {
                    if let Some((visitor, player)) = door_line(visitor, &password).await {
                        let _ = let_in(visitor, player, game_port, &guests).await;
                    }
                });
            }
        })?;
        Ok(WebDoor { _stop: stop })
    }
}

/// Reads a web door connection's first line: the player it is for (`None`
/// for one who isn't signed in), or `None` overall when the password is
/// wrong or the line never comes. Bytes after the line stay unread.
async fn door_line(mut visitor: TcpStream, password: &str) -> Option<(TcpStream, Option<String>)> {
    use tokio::io::AsyncReadExt;
    let mut line = Vec::new();
    let read = async {
        let mut byte = [0u8; 1];
        while line.len() < DOOR_LINE {
            if visitor.read(&mut byte).await.ok()? == 0 {
                return None;
            }
            if byte[0] == b'\n' {
                return Some(());
            }
            line.push(byte[0]);
        }
        None
    };
    tokio::time::timeout(Duration::from_secs(10), read).await.ok()??;
    let line = String::from_utf8(line).ok()?;
    let (given, player) = line.trim().split_once(' ')?;
    // Compared in full whatever the first difference, so timing says nothing.
    let same = given.len() == password.len()
        && given.bytes().zip(password.bytes()).fold(0u8, |acc, (a, b)| acc | (a ^ b)) == 0;
    if !same {
        return None;
    }
    let player = (player != "-" && player.parse::<iroh::EndpointId>().is_ok()).then(|| player.to_owned());
    Some((visitor, player))
}

/// Connects a web door's visitor to the game, noting who they are first.
async fn let_in(
    mut visitor: TcpStream,
    player: Option<String>,
    game_port: u16,
    guests: &Status,
) -> std::io::Result<()> {
    let mut game = TcpStream::connect((Ipv4Addr::LOCALHOST, game_port)).await?;
    let _ = game.set_nodelay(true);
    let from = game.local_addr()?;
    if let Some(player) = player {
        guests.guests.lock().unwrap().insert(from, player);
    }
    guests.connections.fetch_add(1, Ordering::Relaxed);
    let _ = tokio::io::copy_bidirectional(&mut visitor, &mut game).await;
    guests.connections.fetch_sub(1, Ordering::Relaxed);
    guests.guests.lock().unwrap().remove(&from);
    Ok(())
}

// ---------------------------------------------------------------------------
// Pinging
// ---------------------------------------------------------------------------

/// How long a ping may take before the host counts as unreachable.
const PING_TIMEOUT: Duration = Duration::from_secs(8);

/// What a ping found.
pub type PingResult = Result<Duration, String>;

/// Times round trips to hosts from a background thread, like a server
/// browser does. Ask with [`ping`](Self::ping); the answer shows up in
/// [`result`](Self::result) a moment later.
pub struct Pinger {
    asks: tokio::sync::mpsc::UnboundedSender<String>,
    results: Arc<Mutex<std::collections::HashMap<String, PingResult>>>,
    _stop: oneshot::Sender<()>,
}

impl Pinger {
    /// Starts pinging with a throwaway identity.
    pub fn start(network: Network) -> Result<Self, String> {
        let (asks, mut asked) = tokio::sync::mpsc::unbounded_channel::<String>();
        let results: Arc<Mutex<std::collections::HashMap<String, PingResult>>> = Arc::default();
        let shared = results.clone();
        let status = Arc::new(Status::default());
        let keep = status.clone();
        let stop = spawn("playlibre-ping", status, async move {
            let endpoint = match bind(&Identity::generate(), network, Vec::new()).await {
                Ok(endpoint) => endpoint,
                Err(e) => return keep.fail(e),
            };
            *keep.endpoint.lock().unwrap() = Some(endpoint.clone());
            while let Some(code) = asked.recv().await {
                let (endpoint, shared) = (endpoint.clone(), shared.clone());
                tokio::spawn(async move {
                    let result = match tokio::time::timeout(PING_TIMEOUT, ping_once(&endpoint, &code)).await {
                        Ok(result) => result,
                        Err(_) => Err("no answer".to_owned()),
                    };
                    shared.lock().unwrap().insert(code, result);
                });
            }
        })?;
        Ok(Self { asks, results, _stop: stop })
    }

    /// Pings the host behind `code` (again, if it was pinged before).
    pub fn ping(&self, code: &str) {
        let _ = self.asks.send(code.trim().to_owned());
    }

    /// The last ping to `code`'s host, once it has come back.
    pub fn result(&self, code: &str) -> Option<PingResult> {
        self.results.lock().unwrap().get(code.trim()).cloned()
    }
}

/// Connects to a host and returns the fastest of a few round trips.
async fn ping_once(endpoint: &Endpoint, code: &str) -> PingResult {
    ping_addr(endpoint, decode_code(code)?).await
}

async fn ping_addr(endpoint: &Endpoint, host: EndpointAddr) -> PingResult {
    let connection =
        endpoint.connect(host, PING_ALPN).await.map_err(|e| format!("could not reach it: {e}"))?;
    let mut best = None::<Duration>;
    for i in 0..3u8 {
        let started = std::time::Instant::now();
        let (mut send, mut recv) = connection.open_bi().await.map_err(|e| e.to_string())?;
        send.write_all(&[i; 8]).await.map_err(|e| e.to_string())?;
        let _ = send.finish();
        let back = recv.read_to_end(64).await.map_err(|e| e.to_string())?;
        if back != [i; 8] {
            return Err("the host answered oddly".into());
        }
        let took = started.elapsed();
        best = Some(best.map_or(took, |b| b.min(took)));
    }
    connection.close(0u32.into(), b"pinged");
    best.ok_or_else(|| "no answer".into())
}

// ---------------------------------------------------------------------------
// Checking a host can be reached
// ---------------------------------------------------------------------------

/// What a host found when it checked players elsewhere can reach it.
///
/// A host is reached three ways, all on by default: straight to an address
/// of its that is on the internet (its router's, mapped for it by UPnP,
/// NAT-PMP or PCP, or one a relay saw it use), by both sides punching a hole
/// through their routers at once, or through a relay when neither works.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Reachability {
    /// Its addresses on the internet, if it found any.
    pub public: Vec<SocketAddr>,
    /// Whether its code names a relay, the way in when nothing else works.
    pub relay: bool,
    /// Whether a connection made from outside its own network's addresses
    /// (only its public addresses and relay) got an answer.
    pub answered: bool,
    /// What went wrong, if it didn't.
    pub error: Option<String>,
}

impl Reachability {
    /// Whether players on other networks can join.
    pub fn reachable(&self) -> bool {
        self.answered
    }

    /// A line for the host to read.
    pub fn describe(&self) -> String {
        match (self.answered, self.public.first(), self.relay) {
            (true, Some(addr), _) => format!(
                "Players anywhere can reach this server (directly at {addr}, through the router's opened port or hole punching)."
            ),
            (true, None, _) => "Players anywhere can reach this server, but only through a relay: the router didn't                                 open a port (turn on UPnP on the router, or forward the UDP port), so it may lag."
                .to_owned(),
            (false, _, false) => format!(
                "Players on other networks can't reach this server: no relay and no public address{}. Check the                  internet connection and firewall, or forward a UDP port on the router and start with --udp-port.",
                self.error.as_deref().map(|e| format!(" ({e})")).unwrap_or_default()
            ),
            (false, _, true) => format!(
                "Players on other networks couldn't reach this server{}. Check the firewall lets this app use UDP,                  or forward a UDP port on the router and start with --udp-port.",
                self.error.as_deref().map(|e| format!(" ({e})")).unwrap_or_default()
            ),
        }
    }
}

/// Whether `ip` is an address on the internet rather than on a home or
/// office network (or this computer).
fn is_public(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            !(v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || v4.is_documentation()
                || (v4.octets()[0] == 100 && (v4.octets()[1] & 0xc0) == 64))
        }
        std::net::IpAddr::V6(v6) => {
            let first = v6.segments()[0];
            !(v6.is_loopback()
                || v6.is_unspecified()
                || (first & 0xfe00) == 0xfc00
                || (first & 0xffc0) == 0xfe80)
        }
    }
}

/// Checks the host behind `code` (normally this computer's own) can be
/// reached from elsewhere: connects to it with a new identity using only
/// its public addresses and relay, as a player on another network would.
/// Takes up to about ten seconds.
pub fn check_reachable(code: &str) -> Reachability {
    let addr = match decode_code(code) {
        Ok(addr) => addr,
        Err(e) => return Reachability { error: Some(e), ..Default::default() },
    };
    let public: Vec<SocketAddr> = addr.ip_addrs().filter(|a| is_public(a.ip())).copied().collect();
    let relay = addr.relay_urls().next().is_some();
    let outside = EndpointAddr::from_parts(
        addr.id,
        addr.addrs
            .iter()
            .filter(|a| match a {
                iroh::TransportAddr::Ip(ip) => is_public(ip.ip()),
                _ => true,
            })
            .cloned(),
    );
    let mut found = Reachability { public, relay, ..Default::default() };
    if outside.is_empty() {
        found.error = Some("its join code holds no address players elsewhere could use".into());
        return found;
    }
    let runtime = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(runtime) => runtime,
        Err(e) => {
            found.error = Some(e.to_string());
            return found;
        }
    };
    let result = runtime.block_on(async move {
        let endpoint = bind(&Identity::generate(), Network::Internet, Vec::new()).await?;
        let pinged =
            tokio::time::timeout(PING_TIMEOUT + Duration::from_secs(4), ping_addr(&endpoint, outside))
                .await
                .unwrap_or_else(|_| Err("no answer".to_owned()));
        endpoint.close().await;
        pinged
    });
    match result {
        Ok(_) => found.answered = true,
        Err(e) => found.error = Some(e),
    }
    found
}

// ---------------------------------------------------------------------------
// Joining
// ---------------------------------------------------------------------------

/// How long a join may spend finding and reaching the host before the game
/// is told it couldn't (it then tries again).
const REACH_WAIT: Duration = Duration::from_secs(25);

/// A local address that leads to the host a join code points at, each
/// time the game connects to it. Dropping it ends the connection.
pub struct JoinTunnel {
    local: SocketAddr,
    code: String,
    status: Arc<Status>,
    _stop: oneshot::Sender<()>,
}

async fn bound(
    slot: &mut Option<Endpoint>,
    key: &Identity,
    network: Network,
    shared: &Status,
) -> Option<Endpoint> {
    if let Some(endpoint) = slot {
        return Some(endpoint.clone());
    }
    match bind(key, network, Vec::new()).await {
        Ok(endpoint) => {
            *shared.endpoint.lock().unwrap() = Some(endpoint.clone());
            *slot = Some(endpoint.clone());
            Some(endpoint)
        }
        Err(e) => {
            shared.fail(e);
            None
        }
    }
}

async fn reach(endpoint: &Endpoint, host: &EndpointAddr, old_host: bool) -> Result<Connection, String> {
    let connect = async {
        if old_host {
            return endpoint.connect(host.clone(), ALPN).await.map_err(|e| e.to_string());
        }
        let options = ConnectOptions::new().with_additional_alpns(vec![ALPN.to_vec()]);
        let connecting =
            endpoint.connect_with_opts(host.clone(), JOIN_ALPN, options).await.map_err(|e| e.to_string())?;
        connecting.await.map_err(|e| e.to_string())
    };
    match tokio::time::timeout(REACH_WAIT, connect).await {
        Ok(Ok(connection)) => Ok(connection),
        Ok(Err(e)) => Err(format!("could not reach the host: {e}")),
        Err(_) => Err("could not reach the host: no answer".to_owned()),
    }
}

impl JoinTunnel {
    /// Starts connecting to the host behind `code`. Connect to
    /// [`local_addr`](Self::local_addr) straight away: what is sent waits
    /// until the host is reached.
    /// The join code this tunnel joined with.
    pub fn code(&self) -> &str {
        &self.code
    }

    pub fn start(identity: &Identity, network: Network, code: &str) -> Result<Self, String> {
        let host = decode_code(code)?;
        // The game sends its datagrams to the port it connects to, so the
        // tunnel takes both on one port number.
        let (listener, udp) = (0..16)
            .find_map(|_| {
                let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).ok()?;
                let port = listener.local_addr().ok()?.port();
                let udp = std::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, port)).ok()?;
                Some((listener, udp))
            })
            .ok_or("could not start networking: no free local port")?;
        let local = listener.local_addr().map_err(|e| e.to_string())?;
        listener.set_nonblocking(true).map_err(|e| e.to_string())?;
        udp.set_nonblocking(true).map_err(|e| e.to_string())?;
        let status = Arc::new(Status::default());
        let identity = identity.clone();
        let shared = status.clone();
        let stop = spawn("playlibre-join-net", status.clone(), async move {
            let Ok(listener) = TcpListener::from_std(listener) else {
                return shared.fail("could not start networking");
            };
            let Ok(udp) = UdpSocket::from_std(udp) else {
                return shared.fail("could not start networking");
            };
            let udp = Arc::new(udp);
            let mut device: Option<Endpoint> = None;
            let mut account: Option<Endpoint> = None;
            let mut old_host = false;
            let mut last: Option<Connection> = None;
            while let Ok((tcp, _)) = listener.accept().await {
                if let Some(old) = last.take() {
                    old.close(0u32.into(), b"again");
                }
                let mut connection = None;
                for _ in 0..2 {
                    let (slot, key) = if old_host {
                        (&mut account, identity.clone())
                    } else {
                        (&mut device, Identity::generate())
                    };
                    let Some(ready) = bound(slot, &key, network, &shared).await else { break };
                    match reach(&ready, &host, old_host).await {
                        Ok(reached) if !old_host && reached.alpn() == ALPN => {
                            reached.close(0u32.into(), b"again");
                            old_host = true;
                        }
                        Ok(reached) => {
                            connection = Some((reached, ready.id()));
                            break;
                        }
                        Err(e) => {
                            shared.fail(e);
                            break;
                        }
                    }
                }
                let Some((connection, me)) = connection else { continue };
                let streams = if connection.alpn() == JOIN_ALPN {
                    let line = proof_line(&identity, host.id, me);
                    let opened = async {
                        let (mut send, recv) = connection.open_bi().await.ok()?;
                        send.write_all(&line).await.ok()?;
                        Some((send, recv))
                    };
                    let Some(streams) = opened.await else {
                        shared.fail("could not reach the host: it hung up");
                        continue;
                    };
                    Some(streams)
                } else {
                    None
                };
                *shared.error.lock().unwrap() = None;
                last = Some(connection.clone());
                let (shared, udp) = (shared.clone(), udp.clone());
                tokio::spawn(async move {
                    shared.connections.fetch_add(1, Ordering::Relaxed);
                    pipe(tcp, connection, true, Some((udp, None)), streams).await;
                    shared.connections.fetch_sub(1, Ordering::Relaxed);
                });
            }
        })?;
        Ok(Self { local, code: code.trim().to_owned(), status, _stop: stop })
    }

    /// Where `PlaySession::join` should connect.
    pub fn local_addr(&self) -> SocketAddr {
        self.local
    }

    /// Why the host could not be reached, if it could not.
    pub fn error(&self) -> Option<String> {
        self.status.error.lock().unwrap().clone()
    }

    /// Whether the host has been reached and the connection is open.
    pub fn connected(&self) -> bool {
        self.status.connections.load(Ordering::Relaxed) > 0
    }

    /// Hangs up politely, waiting at most about `limit`: what the game
    /// said last (that the player is leaving) reaches the host, and the
    /// host hears the connection end at once rather than when it times
    /// out. For when the app is closing, which would otherwise cut the
    /// tunnel off mid-way. Drop the game's own connection first.
    pub fn close(self, limit: Duration) {
        let until = std::time::Instant::now() + limit;
        // The game hung up, so the tunnel ends once the host has too.
        while self.connected() && std::time::Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        let status = self.status.clone();
        drop(self);
        let until = std::time::Instant::now() + Duration::from_secs(2);
        while !status.finished.load(Ordering::Relaxed) && std::time::Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_round_trip() {
        let id = Identity::generate();
        let addr = EndpointAddr::new(id.key.public());
        let code = encode_code(&addr);
        assert!(is_join_code(&code));
        assert!(is_join_code(&format!("  {}  ", code.to_ascii_uppercase())));
        assert!(!is_join_code("192.168.1.20"));
        assert_eq!(decode_code(&code).unwrap(), addr);
        assert!(decode_code("lrx1notacode!").is_err());
    }

    #[test]
    fn hosts_answer_pings() {
        // A host with nothing behind it still answers pings.
        let host = HostTunnel::start(&Identity::generate(), Network::LocalOnly, 1).unwrap();
        let started = std::time::Instant::now();
        let code = loop {
            if let Some(code) = host.code() {
                break code;
            }
            assert!(started.elapsed() < Duration::from_secs(10), "no code");
            std::thread::sleep(Duration::from_millis(20));
        };
        let pinger = Pinger::start(Network::LocalOnly).unwrap();
        pinger.ping(&code);
        let result = loop {
            if let Some(result) = pinger.result(&code) {
                break result;
            }
            assert!(started.elapsed() < Duration::from_secs(15), "no answer");
            std::thread::sleep(Duration::from_millis(20));
        };
        let took = result.unwrap();
        assert!(took < Duration::from_secs(1), "{took:?}");
        // Nobody was counted as a player.
        assert_eq!(host.connections(), 0);
        pinger.ping("lrx1notacode");
        std::thread::sleep(Duration::from_millis(300));
        assert!(pinger.result("lrx1notacode").unwrap().is_err());
    }

    #[test]
    fn closing_a_join_tunnel_hangs_up_on_the_game_at_once() {
        use std::io::{Read, Write};
        // The hosted game: takes one connection and reads until it ends.
        let game = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = game.local_addr().unwrap().port();
        let host = HostTunnel::start(&Identity::generate(), Network::LocalOnly, port).unwrap();
        let started = std::time::Instant::now();
        let code = loop {
            if let Some(code) = host.code() {
                break code;
            }
            assert!(started.elapsed() < Duration::from_secs(10), "no code");
            std::thread::sleep(Duration::from_millis(20));
        };
        let join = JoinTunnel::start(&Identity::generate(), Network::LocalOnly, &code).unwrap();
        let mut player = std::net::TcpStream::connect(join.local_addr()).unwrap();
        player.write_all(b"hello").unwrap();
        let (mut at_game, _) = game.accept().unwrap();
        at_game.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let mut got = [0u8; 5];
        at_game.read_exact(&mut got).unwrap();
        assert_eq!(&got, b"hello");
        // The app closes: the game's connection first, then the tunnel.
        player.write_all(b"bye").unwrap();
        drop(player);
        let closing = std::time::Instant::now();
        join.close(Duration::from_millis(1500));
        assert!(closing.elapsed() < Duration::from_secs(4), "closing took {:?}", closing.elapsed());
        // Everything sent arrived, then the hang-up, without waiting for
        // the connection to time out.
        at_game.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let mut rest = Vec::new();
        at_game.read_to_end(&mut rest).expect("the game heard the hang-up");
        assert_eq!(rest, b"bye");
    }

    #[test]
    fn one_account_joins_from_two_computers_at_once() {
        use std::io::{Read, Write};
        let game = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = game.local_addr().unwrap().port();
        let host = HostTunnel::start(&Identity::generate(), Network::LocalOnly, port).unwrap();
        let started = std::time::Instant::now();
        let code = loop {
            if let Some(code) = host.code() {
                break code;
            }
            assert!(started.elapsed() < Duration::from_secs(10), "no code");
            std::thread::sleep(Duration::from_millis(20));
        };
        let me = Identity::generate();
        let who = host.guest_lookup();
        let joins: Vec<_> =
            (0..2).map(|_| JoinTunnel::start(&me, Network::LocalOnly, &code).unwrap()).collect();
        let mut players: Vec<_> =
            joins.iter().map(|j| std::net::TcpStream::connect(j.local_addr()).unwrap()).collect();
        for (i, player) in players.iter_mut().enumerate() {
            player.write_all(&[b'a' + i as u8]).unwrap();
        }
        let mut seen = Vec::new();
        for _ in 0..2 {
            let (mut at_game, from) = game.accept().unwrap();
            at_game.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
            let mut got = [0u8; 1];
            at_game.read_exact(&mut got).unwrap();
            assert_eq!(who(from), Some(me.player_id()));
            at_game.write_all(&got).unwrap();
            seen.push(got[0]);
        }
        seen.sort();
        assert_eq!(seen, b"ab");
        for (i, player) in players.iter_mut().enumerate() {
            player.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
            let mut back = [0u8; 1];
            player.read_exact(&mut back).unwrap();
            assert_eq!(back[0], b'a' + i as u8);
        }
    }

    #[test]
    fn identity_is_kept() {
        let dir = std::env::temp_dir().join(format!("playlibre-net-test-{}", std::process::id()));
        let path = dir.join("identity.key");
        let _ = std::fs::remove_file(&path);
        let first = Identity::load_or_create(&path).unwrap();
        let again = Identity::load_or_create(&path).unwrap();
        assert_eq!(first.player_id(), again.player_id());
        std::fs::write(&path, b"short").unwrap();
        assert!(Identity::load_or_create(&path).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod private {
    use super::*;
    use std::io::{Read, Write};

    /// A "game" that sends back whatever it is sent.
    fn echo() -> u16 {
        let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                std::thread::spawn(move || {
                    let mut buf = [0u8; 1024];
                    while let Ok(n) = stream.read(&mut buf) {
                        if n == 0 || stream.write_all(&buf[..n]).is_err() {
                            return;
                        }
                    }
                });
            }
        });
        port
    }

    fn wait_for<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> T {
        let started = std::time::Instant::now();
        loop {
            if let Some(t) = f() {
                return t;
            }
            assert!(started.elapsed() < Duration::from_secs(20), "no {what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn private_joins_go_through_the_relay_and_send_no_address() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let (map, _url, _relay) = runtime.block_on(iroh::test_utils::run_relay_server()).unwrap();
        *TEST_RELAY.lock().unwrap() = Some(map);

        // A private endpoint has no sockets of its own, so it has no
        // address to give anyone: only its relay.
        runtime.block_on(async {
            let endpoint = bind(&Identity::generate(), Network::Private, Vec::new()).await.unwrap();
            assert!(endpoint.bound_sockets().is_empty(), "{:?}", endpoint.bound_sockets());
            endpoint.online().await;
            let addr = endpoint.addr();
            assert_eq!(addr.ip_addrs().count(), 0, "{addr:?}");
            assert_eq!(addr.relay_urls().count(), 1, "{addr:?}");
            endpoint.close().await;
        });

        // And a player joining that way still plays: what the game sends
        // comes back through the host.
        let host = HostTunnel::start(&Identity::generate(), Network::Internet, echo()).unwrap();
        let code = wait_for("code", || host.code());
        let join = JoinTunnel::start(&Identity::generate(), Network::Private, &code).unwrap();
        let mut game = std::net::TcpStream::connect(join.local_addr()).unwrap();
        game.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        game.write_all(b"hello through the relay").unwrap();
        let mut back = [0u8; 23];
        game.read_exact(&mut back).unwrap();
        assert_eq!(&back, b"hello through the relay");
        assert!(join.connected());
        assert_eq!(join.error(), None);
        *TEST_RELAY.lock().unwrap() = None;
    }

    #[test]
    fn hub_relays_go_first_and_bad_ones_are_left_out() {
        use_relays(&["https://hub.example.net".into(), "not a url".into()]);
        let RelayMode::Custom(map) = relay_mode() else { panic!("not a custom map") };
        let urls: Vec<iroh::RelayUrl> = map.urls();
        assert!(urls.iter().any(|u| u.as_str().starts_with("https://hub.example.net")), "{urls:?}");
        assert!(urls.len() > 1, "iroh's own are kept: {urls:?}");
        use_relays(&[]);
        assert!(!matches!(relay_mode(), RelayMode::Custom(_)));
    }
}

#[cfg(test)]
mod limits {
    use super::*;

    #[test]
    fn one_computer_has_only_so_many_connections() {
        let status = Arc::new(Status::default());
        let mine: Vec<_> = (0..MOST_FROM_ONE).map(|_| status.open("a".into()).unwrap()).collect();
        assert!(status.open("a".into()).is_none());
        let theirs: Vec<_> = (0..MOST_FROM_ONE).map(|_| status.open("b".into()).unwrap()).collect();
        drop(mine);
        assert!(status.open("a".into()).is_some());
        drop(theirs);
        assert!(status.open.lock().unwrap().is_empty());
        let many: Vec<_> =
            (0..MOST_TUNNELED).map(|i| status.open(format!("{}", i / MOST_FROM_ONE)).unwrap()).collect();
        assert!(status.open("new".into()).is_none());
        assert!(!status.open.lock().unwrap().contains_key("new"));
        drop(many);
    }
}
