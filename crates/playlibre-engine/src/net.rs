//! Playing over a network.
//!
//! One computer **hosts**: it runs the game's scripts and physics for
//! everyone, exactly as a game on one computer does, with a player for each
//! computer that joins. Other computers **join**: they run only the
//! `LocalScript`s of their own player, send what their player does (the
//! movement keys, clicks, prompts, tools and `FireServer`), and show the
//! world the host sends them.
//!
//! The connection is TCP, encrypted (see [`Conn`]), carrying one JSON
//! message per line. After every
//! step the host compares each instance it shares (everything under
//! Workspace, Players, ReplicatedStorage, StarterGui, Lighting and Teams,
//! except cameras and players' GUIs) with what it last sent, using the
//! instances' revisions to skip unchanged ones, and sends the differences:
//! instances created (`c`), updated (`u`) and removed (`d`). A computer that
//! has just joined gets everything as creations. Instances are named by the
//! host's ids; the joined computer keeps a map to its own.
//!
//! Each joined computer moves its own character itself, with or without
//! word from the host, and the host takes where it says.

use std::collections::VecDeque;

// Fast-hashing maps: the host looks every instance up in these each step,
// and a joined computer every instance it is sent.
use bevy::platform::collections::{HashMap, HashSet};
use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream, ToSocketAddrs, UdpSocket};
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::sync::{Condvar, Mutex, PoisonError};
use std::time::Duration;
use web_time::Instant;

use playlibre_instance::serde_json::{self, Map, Value as Json, json};
use playlibre_instance::{
    CFrame, ClassKind, InstanceId, InstanceTree, Kept, ModelStreamingMode, NamedValues, Property,
    PropertyValue, Rotation, StreamOutBehavior, Vec3, place,
};
use playlibre_script::{NetMessage, NetRole, SharedTree, map_instances, threads};

use crate::character::{Character, CharacterInput};
use crate::chunks::{Chunks, Role};
use crate::lane::{self, Lane};
use crate::rep::{self, Field, InOp, Kind};
use crate::session::{Avatar, Blast, Footing, PlaySession};
use crate::snap;

/// The port a hosted game listens on unless told otherwise.
pub const DEFAULT_PORT: u16 = 7420;
/// The version of the messages. Computers with different versions can't play together.
/// 2: long messages are compressed (see [`Conn::send`]).
/// 3: everything is encrypted (see [`Conn`]).
/// 4: streamed terrain comes in chunks (`xs`).
/// 5: a new instance's properties that equal its class's starting values
///    aren't sent (both sides start from them), and numbers are written
///    short. Changing any class's starting value needs a new version; the
///    `starting_values_belong_to_the_protocol` test says when.
/// 7: the material service (and the material variants in it) is shared.
/// 8: compressed messages go as raw bytes (see [`PACKED`]) and moves as
///    binary datagrams.
/// 10: a busy step's moves go on the connection as one binary message.
/// 11: parts have Breakable and BreakSpeed.
/// 12: moves go as quantized snapshots, sent as changes from what the
///     other side has acked (see [`snap`]).
/// 13: vehicle seats have `ThrottleFloat` and `SteerFloat`.
/// 14: the sound service (and the sounds and sound groups in it) is shared.
/// 15: spot lights have `Face`; surface lights have their own settings.
/// 16: parts fall to -500 by default, and anchored parts can be conveyors.
/// 18: a player's computer moves the vehicle they drive, and loose parts
///     that joints hold together.
/// 19: the parts a player's computer moves go as binary datagrams.
/// 20: moves can go as changes from where two acked ones put them, and a
///     player's own moves go as binary datagrams.
/// 21: the world a joining player is sent goes as bytes (see [`rep::write`]).
/// 22: a player's own moves go as bytes on the connection too, and moves
///     over the connection go every other step.
pub const PROTOCOL: u64 = 22;
/// Messages longer than this many bytes are sent compressed.
const PACK_OVER: usize = 256;
pub(crate) const COMPRESS_OVER: usize = 4096;
/// How hard messages sent while playing are compressed.
const QUICK: flate2::Compression = flate2::Compression::new(2);
const WORLD: flate2::Compression = flate2::Compression::new(6);
/// The first byte of a compressed message, followed by the deflated
/// message's length (four bytes, little-endian) and the deflated message.
const PACKED: u8 = 0x01;
const PACKED_HEAD: usize = 5;
/// How much unsent data a connection may build up before it is dropped,
/// and the longest message it takes in.
const MAX_BACKLOG: usize = 64 * 1024 * 1024;
const MAX_QUEUED: usize = 100_000;
const SEND_AHEAD: usize = 2 * 1024 * 1024;
const WRITER_GIVES_UP: Duration = Duration::from_secs(10);
/// A player's connection is behind when more than [`BEHIND`] is unsent, or
/// more than [`ON_WAY`] is on the way and not yet taken in, past what it
/// took in over the last [`RATE_TIME`]: its changes wait and go together
/// once it catches up, instead of every step's piling up on the way.
const BEHIND: usize = 64 * 1024;
const ON_WAY: usize = 16 * 1024;
const RATE_TIME: Duration = Duration::from_secs(1);
/// How many frames apart a joined computer says how far it has got.
const GOT_EVERY: u64 = 3;
/// How often a character standing still says where it is, and how many
/// moves on the connection the host may not have said it took in.
const MOVES_EVERY: Duration = Duration::from_millis(50);
/// How often a joined computer says on the datagram lane that its character
/// turned or changed speed without going anywhere, and which way the player
/// steers: a sixtieth of a second, however many frames are drawn in it.
const TURNS_EVERY: Duration = Duration::from_millis(15);
/// How often it says there where its character went, which is somewhere else
/// in every frame while it walks: about 60 times a second.
const STEPS_EVERY: Duration = Duration::from_millis(12);
const MOVES_ON_WAY: usize = 12;
const ACKS_EVERY: Duration = Duration::from_millis(50);
const ACKS_AT_ONCE: usize = 8;
const READ_BUDGET: usize = 1024 * 1024;
const CHUNK: usize = 500;
const APPLY_BUDGET: Duration = Duration::from_millis(8);
const MEASURED_OPS: u64 = 100;
/// The same while the app's loading screen is up: nothing to keep smooth
/// but its animation, so fewer, fuller frames bring the world in sooner on
/// a slow device (each frame has its own fixed cost).
const LOADING_APPLY_BUDGET: Duration = Duration::from_millis(30);
/// How many instances a streamed player gets when joining, and then each
/// step at most, nearest first.
const STREAM_FIRST: usize = 5_000;
const MAX_REACH: f64 = 2048.0;
const STREAM_STEP: usize = 2_000;
/// How many parts a streamed player's computer holds before far ones go
/// with `StreamOutBehavior.Default`.
const HOLD: usize = 30_000;
/// How many terrain chunks go each step at most, and how many steps apart
/// a streamed player's terrain is looked at when it hasn't changed.
const TERRAIN_STEP: usize = 256;
const TERRAIN_LOOK: u64 = 15;
/// The longest message a host takes from a joined computer. What players
/// send (their moves, clicks and `FireServer` arguments) is small; anything
/// longer is someone trying to fill the host's memory.
pub(crate) const MAX_FROM_GUEST: usize = 4 * 1024 * 1024;
/// How many messages a second a joined computer may send, and how many it
/// may save up for a burst. A player's computer sends a few each frame.
const GUEST_MESSAGES_PER_SECOND: f32 = 600.0;
const GUEST_MESSAGE_BURST: f32 = 1200.0;
/// How many of those may be events, invokes, clicks, prompts and tool use,
/// which run the game's scripts.
const GUEST_ACTIONS_PER_SECOND: f32 = 120.0;
const GUEST_ACTION_BURST: f32 = 240.0;
/// How many computers may be connected without having said hello yet.
const MAX_WAITING: usize = 16;
const MAX_WAITING_PER_IP: usize = 4;
pub(crate) const MAX_PLAYERS: usize = 100;
const MAX_COORD: f32 = 1_000_000.0;
const VOICE_PER_SECOND: f32 = 30.0;
const VOICE_BURST: f32 = 60.0;
const FILES_PER_SECOND: f32 = 200.0;
const FILES_BURST: f32 = 4000.0;
const MAX_SHARED_FILE: usize = 8 * 1024 * 1024;
const MAX_ASKS: usize = 32;
const MOST_ACCEPTS: usize = 64;
/// How long a computer may stay connected without saying hello. Its hello
/// comes right after the key exchange, which a weak connection can hold up
/// for most of [`HANDSHAKE_TIMEOUT`]; at ten seconds, players on poor Wi-Fi
/// were hung up on before they could say it. [`MAX_WAITING`] still bounds
/// how many may wait.
const HELLO_TIMEOUT: Duration = Duration::from_secs(35);
/// Each side says something at least this often (a `ka`, "keep alive",
/// when it has nothing else to say), so the other can tell a quiet game
/// from a connection that went away without hanging up.
const KEEP_ALIVE: Duration = Duration::from_secs(1);
/// How often the host tells joined computers what its clock reads, for
/// `workspace:GetServerTimeNow()` there.
const CLOCK_EVERY: Duration = Duration::from_secs(1);
/// How often a joined computer asks the host what its clock reads (the
/// answer tells how long the trip there and back takes), and how often at
/// first, until it has asked [`CLOCK_ASKS`] times.
const CLOCK_ASK_EVERY: Duration = Duration::from_secs(2);
const CLOCK_ASK_FIRST: Duration = Duration::from_millis(200);
const CLOCK_ASKS: u32 = 10;
/// How long the other side may say nothing before the connection counts
/// as lost (Wi-Fi that dropped, a computer that went to sleep). Only for a
/// side that sends keep-alives: older copies don't.
const ALREADY_IN: Duration = Duration::from_secs(3);

pub const SILENCE_LIMIT: Duration = Duration::from_secs(10);
pub(crate) const LOG_BACKLOG: usize = 5_000;
const LOG_RECENT: usize = 500;
const LOG_LINE: usize = 4_000;

/// The services whose contents every computer sees.
/// How many Actors a joining computer gets, up to 16.
fn shared_actors(tree: &InstanceTree) -> usize {
    let roots: Vec<InstanceId> =
        SHARED.iter().chain(&[ClassKind::StarterPlayer]).filter_map(|c| tree.service(*c)).collect();
    tree.descendants_of_class(tree.root(), ClassKind::Model)
        .into_iter()
        .filter(|m| tree.extra_text(*m, playlibre_instance::STAND_IN) == Some("Actor"))
        .filter(|m| {
            let mut at = *m;
            while let Ok(Some(up)) = tree.parent(at) {
                if roots.contains(&up) {
                    return true;
                }
                at = up;
            }
            false
        })
        .take(16)
        .count()
}

pub(crate) const SHARED: [ClassKind; 8] = [
    ClassKind::Workspace,
    ClassKind::Players,
    ClassKind::ReplicatedStorage,
    ClassKind::StarterGui,
    ClassKind::Lighting,
    ClassKind::Teams,
    ClassKind::MaterialService,
    ClassKind::SoundService,
];

/// Classes that stay on the computer they are on: each has its own camera
/// and its own player GUIs.
fn unshared(class: ClassKind) -> bool {
    matches!(class, ClassKind::Camera | ClassKind::PlayerGui)
}

/// Whether a joined computer can know of `id`: it is in one of the
/// [`SHARED`] services and not inside a camera or someone's GUIs. Like
/// the reference platform, an instance a player's computer names in `FireServer` or
/// `InvokeServer` reaches the game's scripts only when it is one of these,
/// so a cheat can't hand a server script something from `ServerStorage`.
fn shared_with_guests(tree: &InstanceTree, id: InstanceId) -> bool {
    let mut current = id;
    loop {
        let Ok(class) = tree.class(current) else { return false };
        if unshared(class) || tree.is_destroyed(current).unwrap_or(true) {
            return false;
        }
        match tree.parent(current) {
            Ok(Some(parent)) if parent == tree.root() => {
                return SHARED.iter().any(|c| tree.service(*c) == Some(current));
            }
            Ok(Some(parent)) => current = parent,
            _ => return false,
        }
    }
}

/// `args` from a joined computer with every instance it couldn't have been
/// sent made `nil`: anything not [`shared_with_guests`], and, when the game
/// streams, anything not streamed to it.
fn guest_args(tree: &InstanceTree, message: &Json, stream: Option<&Replicator>) -> Json {
    let mut args = message.get("a").cloned().unwrap_or(Json::Array(Vec::new()));
    map_instances(&mut args, &mut |id| known_to_guest(tree, id, stream).then_some(id));
    args
}

fn known_to_guest(tree: &InstanceTree, id: InstanceId, stream: Option<&Replicator>) -> bool {
    let streamed = stream
        .is_none_or(|s| s.sent.contains_key(&id) || SHARED.iter().any(|c| tree.service(*c) == Some(id)));
    streamed && shared_with_guests(tree, id)
}

// ---------------------------------------------------------------------------
// Connections
// ---------------------------------------------------------------------------

/// Which end of a connection this is: the joining computer starts the
/// key exchange, the host answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Side {
    Joining,
    Hosting,
}

/// The Noise handshake every connection starts with: fresh keys on both
/// sides, nothing known in advance. It keeps what's sent private and
/// unchanged on the way, but doesn't prove who the host is. Joining by code
/// does (the tunnel checks the host's key); joining by address, both sides
/// see a [safety code](Conn::safety_code) that someone in the middle can't
/// make match, the way Signal's safety numbers work.
const NOISE: &str = "Noise_NN_25519_ChaChaPoly_BLAKE2s";
/// The first bytes a joining computer sends, so a host can tell an
/// encrypted connection from an older copy of PlayLibre talking plain JSON.
const MAGIC: &[u8; 4] = b"LRXE";
/// The most a Noise message may carry, and so each frame's plain part.
const NOISE_MAX: usize = 65535;
const FRAME_PLAIN: usize = NOISE_MAX - 16;
/// How long the key exchange may take before giving up. Weak Wi-Fi and
/// phone signal lose and resend packets for many seconds, and a join code
/// has to find the host first, so this is generous: running out of time is
/// a network that was too slow, never a sign of a different version.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(30);

/// A byte stream that never blocks, other than a TCP socket: reads and
/// writes that can't go ahead yet fail with [`ErrorKind::WouldBlock`], as a
/// non-blocking socket's do, and a read of 0 bytes means it closed. A web
/// browser's WebSocket is one (see the `playlibre-web` crate); joining over
/// one is [`PlaySession::join_over`].
pub trait Pipe: Read + Write {}

impl<T: Read + Write> Pipe for T {}

/// What a [`Conn`] carries its bytes over.
enum Wire {
    Tcp(TcpStream),
    Pipe(Box<dyn Pipe>),
}

impl Wire {
    /// Whether the other end is on this computer (as an internet tunnel is).
    fn is_local(&self) -> bool {
        match self {
            Wire::Tcp(stream) => stream.peer_addr().is_ok_and(|a| a.ip().is_loopback()),
            Wire::Pipe(_) => false,
        }
    }
}

impl Read for Wire {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Wire::Tcp(stream) => stream.read(buf),
            Wire::Pipe(pipe) => pipe.read(buf),
        }
    }
}

impl Write for Wire {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            Wire::Tcp(stream) => stream.write(buf),
            Wire::Pipe(pipe) => pipe.write(buf),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Wire::Tcp(stream) => stream.flush(),
            Wire::Pipe(pipe) => pipe.flush(),
        }
    }
}

enum Noise {
    /// Exchanging keys; whatever is sent meanwhile waits.
    Handshake(Box<snow::HandshakeState>),
    Ready(Box<snow::TransportState>),
    Failed,
}

/// A connection that never blocks, carrying one JSON message per line,
/// encrypted. On the wire: [`MAGIC`] from the joining side, then frames of a
/// two-byte length and a Noise message, the first two of them the key
/// exchange.
pub(crate) struct Conn {
    stream: Wire,
    side: Side,
    noise: Noise,
    since: Instant,
    /// Whether the joining side's [`MAGIC`] has arrived (on the host).
    magic_seen: bool,
    /// Bytes from the wire not yet decrypted.
    wire_in: Vec<u8>,
    read_buf: Vec<u8>,
    /// Joining: the host answered in plain JSON, as copies of PlayLibre
    /// from before encryption do (see [`disagreed`](Self::disagreed)).
    answered_plain: bool,
    /// Decrypted bytes not yet split into messages.
    received: Vec<u8>,
    /// Messages waiting to be encrypted (until the keys are agreed).
    plain_out: Vec<u8>,
    /// Encrypted bytes waiting to go out.
    unsent: Vec<u8>,
    pub(crate) closed: bool,
    /// The longest message taken in; a longer one closes the connection.
    max_message: usize,
    /// Bytes read off the wire so far, for the speed reports.
    pub(crate) bytes_read: u64,
    bytes_sent: u64,
    /// A thread of its own for reading long messages (a newcomer's world),
    /// started when the first arrives.
    parser: Option<Parser>,
    /// The key exchange's [`safety code`](Self::safety_code), once done.
    safety: Option<String>,
    /// When something last came in, and when something last went out.
    heard: Instant,
    said: Instant,
    /// When whole messages last came out of what had arrived.
    progressed: Instant,
    /// Whether the other side sends keep-alives, so its silence means
    /// something.
    keeps_alive: bool,
    /// Whether `rep` messages are read straight into operations.
    typed: bool,
    /// The datagram lane beside this connection, once the keys are agreed
    /// (see [`crate::lane`]).
    pub(crate) lane: Option<Lane>,
    writer: Option<Writer>,
}

struct Writer {
    bytes: Sender<Vec<u8>>,
    waiting: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    failed: std::sync::Arc<std::sync::atomic::AtomicBool>,
    gone: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl Writer {
    fn start(mut stream: TcpStream) -> Option<Self> {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        let (bytes, inbox) = channel::<Vec<u8>>();
        let waiting = std::sync::Arc::new(AtomicUsize::new(0));
        let failed = std::sync::Arc::new(AtomicBool::new(false));
        let gone = std::sync::Arc::new(AtomicBool::new(false));
        let (left, broke, quit) = (waiting.clone(), failed.clone(), gone.clone());
        std::thread::Builder::new()
            .name("net writer".into())
            .spawn(move || {
                for buf in inbox {
                    let mut at = 0;
                    let mut stuck: Option<Instant> = None;
                    while at < buf.len() {
                        match stream.write(&buf[at..]) {
                            Ok(0) => return broke.store(true, Ordering::Relaxed),
                            Ok(n) => {
                                count_out(n);
                                at += n;
                                left.fetch_sub(n, Ordering::Relaxed);
                                stuck = None;
                            }
                            Err(e) if e.kind() == ErrorKind::WouldBlock => {
                                let since = *stuck.get_or_insert_with(Instant::now);
                                if quit.load(Ordering::Relaxed) && since.elapsed() > WRITER_GIVES_UP {
                                    return;
                                }
                                std::thread::sleep(Duration::from_millis(1));
                            }
                            Err(e) if e.kind() == ErrorKind::Interrupted => {}
                            Err(_) => return broke.store(true, Ordering::Relaxed),
                        }
                    }
                }
            })
            .ok()?;
        Some(Self { bytes, waiting, failed, gone })
    }

    fn waiting(&self) -> usize {
        self.waiting.load(std::sync::atomic::Ordering::Relaxed)
    }

    fn send(&self, bytes: Vec<u8>) -> bool {
        let n = bytes.len();
        self.waiting.fetch_add(n, std::sync::atomic::Ordering::Relaxed);
        !self.failed.load(std::sync::atomic::Ordering::Relaxed) && self.bytes.send(bytes).is_ok()
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        self.gone.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

static NET_IN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static NET_OUT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub(crate) fn count_in(n: usize) {
    NET_IN.fetch_add(n as u64, std::sync::atomic::Ordering::Relaxed);
}

pub(crate) fn count_out(n: usize) {
    NET_OUT.fetch_add(n as u64, std::sync::atomic::Ordering::Relaxed);
}

pub fn take_net_bytes() -> (u64, u64) {
    let take = |c: &std::sync::atomic::AtomicU64| c.swap(0, std::sync::atomic::Ordering::Relaxed);
    (take(&NET_IN), take(&NET_OUT))
}

/// A message that has arrived.
pub(crate) enum Incoming {
    Message(Json),
    /// A `rep` message's operations (on a [`typed`](Conn::typed) connection).
    Rep(Vec<InOp>),
    /// A step's moves, as in a datagram (see [`snap`]).
    Moves(Vec<u8>),
}

/// Eight digits from the key exchange: the same on both ends of one
/// connection, and different on each side when someone sits in the middle
/// (they can't make two exchanges come out alike).
fn safety_code(handshake_hash: &[u8]) -> String {
    let mut bytes = [0u8; 8];
    bytes[..5].copy_from_slice(&handshake_hash[..5]);
    let n = u64::from_le_bytes(bytes) % 100_000_000;
    format!("{:04} {:04}", n / 10_000, n % 10_000)
}

/// Messages longer than this are read on the [`Parser`]'s thread: reading
/// them was most of a joining computer's frame.
const PARSE_OFF_THREAD: usize = 16 * 1024;
/// How many messages may wait there at once (the rest wait their turn).
const PARSE_AHEAD: usize = 8;

/// Turns long lines into messages on another thread, in the order they
/// came, and lets go of messages already acted on there too (freeing a
/// big world's worth of them takes a while as well).
struct Parser {
    jobs: Sender<Job>,
    done: Receiver<Option<Unpacked>>,
    /// Lines sent off whose messages haven't come back yet.
    pending: usize,
}

/// Has the scripts players' computers run in `ops` compiled on other
/// threads, so they are ready when the world is and they start.
fn compile_ahead(ops: &[InOp], compiling: &mut Option<playlibre_script::precompile::Precompiled>) {
    let sources: Vec<std::sync::Arc<str>> = ops
        .iter()
        .filter(|op| {
            matches!(
                op.kind,
                rep::Kind::Create { class: ClassKind::LocalScript | ClassKind::ModuleScript, .. }
            )
        })
        .flat_map(|op| &op.props)
        .filter_map(|(property, field)| match field {
            rep::Field::Value(PropertyValue::String(source)) if *property == Property::Source => {
                Some(source.as_str().into())
            }
            _ => None,
        })
        .collect();
    if sources.is_empty() {
        return;
    }
    match compiling {
        Some(compiling) => compiling.add(sources),
        None => *compiling = Some(playlibre_script::precompile::precompile(sources)),
    }
}

enum Job {
    Parse(Vec<u8>),
    Drop(#[allow(dead_code)] Vec<InOp>),
}

impl Parser {
    fn start(limit: usize, typed: bool) -> Self {
        let (jobs, inbox) = channel::<Job>();
        let (outbox, done) = channel();
        let read = move || {
            // Kept until the connection goes, as the machine code it made is.
            let mut compiling = None;
            for job in inbox {
                let Job::Parse(line) = job else { continue };
                let message = parse_line(&line, limit, typed);
                if let Some(Unpacked::Rep(ops, _)) = &message {
                    compile_ahead(ops, &mut compiling);
                }
                if outbox.send(message).is_err() {
                    break;
                }
            }
        };
        threads::spawn("messages", None, Box::new(read));
        Self { jobs, done, pending: 0 }
    }
}

/// One line as a message: `None` for one that isn't one.
fn parse_line(line: &[u8], limit: usize, typed: bool) -> Option<Unpacked> {
    if let Some(deflated) = line.strip_prefix(&[PACKED]) {
        // It mustn't unpack to more than one message may be, so a small
        // one can't fill this computer's memory.
        return match unpack(deflated.get(PACKED_HEAD - 1..)?, limit, typed) {
            Unpacked::Broken => None,
            other => Some(other),
        };
    }
    if typed && let Some(rep) = rep::read(line) {
        return rep.ok().map(|rep| Unpacked::Rep(rep.ops, 0));
    }
    let message = serde_json::from_slice::<Json>(line).ok()?;
    Some(Unpacked::Message(message, 0))
}

impl Conn {
    pub(crate) fn new(stream: TcpStream, side: Side) -> std::io::Result<Self> {
        Self::with_limit(stream, side, MAX_BACKLOG)
    }

    /// A connection that closes when the other side sends a message longer
    /// than `max_message` bytes.
    pub(crate) fn with_limit(stream: TcpStream, side: Side, max_message: usize) -> std::io::Result<Self> {
        stream.set_nonblocking(true)?;
        stream.set_nodelay(true)?;
        Self::on(Wire::Tcp(stream), side, max_message)
    }

    /// A connection over a [`Pipe`] that isn't a TCP socket.
    pub(crate) fn over(pipe: Box<dyn Pipe>, side: Side) -> std::io::Result<Self> {
        Self::on(Wire::Pipe(pipe), side, MAX_BACKLOG)
    }

    fn on(stream: Wire, side: Side, max_message: usize) -> std::io::Result<Self> {
        let params = NOISE.parse().expect("a valid Noise pattern");
        let builder = snow::Builder::new(params);
        let handshake = match side {
            Side::Joining => builder.build_initiator(),
            Side::Hosting => builder.build_responder(),
        }
        .map_err(|e| std::io::Error::other(e.to_string()))?;
        let mut conn = Self {
            stream,
            side,
            noise: Noise::Handshake(Box::new(handshake)),
            since: Instant::now(),
            magic_seen: false,
            wire_in: Vec::new(),
            read_buf: Vec::new(),
            answered_plain: false,
            received: Vec::new(),
            plain_out: Vec::new(),
            unsent: Vec::new(),
            closed: false,
            max_message,
            bytes_read: 0,
            bytes_sent: 0,
            parser: None,
            safety: None,
            heard: Instant::now(),
            said: Instant::now(),
            progressed: Instant::now(),
            keeps_alive: false,
            typed: false,
            lane: None,
            writer: None,
        };
        if side == Side::Joining {
            conn.unsent.extend_from_slice(MAGIC);
            conn.handshake_step(None);
        }
        Ok(conn)
    }

    /// Whether the keys are agreed and messages flow.
    pub(crate) fn ready(&self) -> bool {
        matches!(self.noise, Noise::Ready(_))
    }

    /// Whether the other side answered but keys could not be agreed: a
    /// copy of PlayLibre too old or too new to talk to (one from before
    /// encryption answers in plain JSON). A key exchange that just never
    /// finished, because the network was too slow or dropped, is not this.
    fn disagreed(&self) -> bool {
        matches!(self.noise, Noise::Failed) || self.answered_plain
    }

    /// Eight digits both ends of this connection see alike, once the keys
    /// are agreed. Someone listening in the middle makes them differ.
    pub(crate) fn safety_code(&self) -> Option<&str> {
        self.safety.as_deref()
    }

    /// How long the other side has said nothing, counting only from when
    /// this side last got through what it sent (a computer busy with a big
    /// world isn't reading, but the host isn't quiet). Half a message left
    /// over from a computer that went away mid-message doesn't count as
    /// busy: nothing more of it is coming.
    fn silent_for(&self, now: Instant) -> Duration {
        if self.parser.as_ref().is_some_and(|p| p.pending > 0) {
            return Duration::ZERO;
        }
        now.saturating_duration_since(self.heard.max(self.progressed))
    }

    /// Whether the other side keeps alive and has been quiet for longer than `limit`.
    fn gone_quiet(&self, limit: Duration, now: Instant) -> bool {
        self.keeps_alive && self.ready() && self.silent_for(now) > limit
    }

    /// Whether it's time to say something so the other side knows we're here.
    pub(crate) fn due_keep_alive(&self, now: Instant) -> bool {
        self.ready() && !self.closed && now.saturating_duration_since(self.said) >= KEEP_ALIVE
    }

    /// Whether the other end is on this computer (as an internet tunnel is).
    fn is_local(&self) -> bool {
        self.stream.is_local()
    }

    /// Queues `message` to go out. A long one goes compressed (see
    /// [`PACKED`]): a newcomer's copy of the world is several times smaller
    /// that way.
    pub(crate) fn send(&mut self, message: &Json) {
        if self.closed {
            return;
        }
        let Some(body) = encode(message) else { return };
        self.send_encoded(&body);
    }

    /// A message [`encode`]d already: the same bytes can go to every
    /// player, so a step's changes are written out and compressed once,
    /// not once per player.
    pub(crate) fn send_encoded(&mut self, body: &[u8]) {
        if self.closed {
            return;
        }
        self.plain_out.extend_from_slice(body);
        if body.first() != Some(&PACKED) {
            self.plain_out.push(b'\n');
        }
        self.said = Instant::now();
        if self.unsent_len() > MAX_BACKLOG {
            self.closed = true;
        }
    }

    /// Lets go of operations already acted on, on the parser's thread if
    /// there is one: freeing a world's worth takes a while.
    pub(crate) fn discard_ops(&self, ops: Vec<InOp>) {
        if let Some(parser) = &self.parser {
            let _ = parser.jobs.send(Job::Drop(ops));
        }
    }

    /// How much is waiting to go out, so a newcomer's world can be paced.
    fn unsent_len(&self) -> usize {
        self.plain_out.len() + self.unsent.len() + self.writer.as_ref().map_or(0, Writer::waiting)
    }

    /// Plain bytes straight into the outgoing stream, for tests that need
    /// to send what a well-behaved computer wouldn't.
    #[cfg(test)]
    pub(crate) fn send_raw(&mut self, bytes: &[u8]) {
        self.plain_out.extend_from_slice(bytes);
        self.seal();
    }

    /// Encrypts what's waiting, once the keys are agreed.
    fn seal(&mut self) {
        if let Noise::Ready(transport) = &mut self.noise
            && !self.plain_out.is_empty()
        {
            for chunk in self.plain_out.chunks(FRAME_PLAIN) {
                let at = self.unsent.len();
                self.unsent.resize(at + 2 + chunk.len() + 16, 0);
                match transport.write_message(chunk, &mut self.unsent[at + 2..]) {
                    Ok(n) => {
                        self.unsent[at..at + 2].copy_from_slice(&(n as u16).to_be_bytes());
                        self.unsent.truncate(at + 2 + n);
                    }
                    Err(_) => {
                        self.unsent.truncate(at);
                        self.closed = true;
                        break;
                    }
                }
            }
            self.plain_out.clear();
        }
        if self.unsent_len() > MAX_BACKLOG {
            self.closed = true;
        }
    }

    /// One step of the key exchange: takes in the other side's message, if
    /// there is one, and sends ours when it's our turn.
    fn handshake_step(&mut self, incoming: Option<&[u8]>) {
        let Noise::Handshake(handshake) = &mut self.noise else { return };
        let mut buf = vec![0u8; NOISE_MAX];
        if let Some(message) = incoming
            && handshake.read_message(message, &mut buf).is_err()
        {
            self.noise = Noise::Failed;
            self.closed = true;
            return;
        }
        if !handshake.is_handshake_finished() && handshake.is_my_turn() {
            match handshake.write_message(&[], &mut buf) {
                Ok(n) => {
                    self.unsent.extend_from_slice(&(n as u16).to_be_bytes());
                    self.unsent.extend_from_slice(&buf[..n]);
                }
                Err(_) => {
                    self.noise = Noise::Failed;
                    self.closed = true;
                    return;
                }
            }
        }
        if handshake.is_handshake_finished() {
            self.safety = Some(safety_code(handshake.get_handshake_hash()));
            let split = handshake.dangerously_get_raw_split();
            self.lane = Some(Lane::new(self.side, split, handshake.get_handshake_hash()));
            let Noise::Handshake(handshake) = std::mem::replace(&mut self.noise, Noise::Failed) else {
                unreachable!()
            };
            match handshake.into_transport_mode() {
                Ok(transport) => {
                    self.noise = Noise::Ready(Box::new(transport));
                    self.seal();
                }
                Err(_) => self.closed = true,
            }
        }
    }

    pub(crate) fn flush(&mut self) {
        self.seal();
        if let Some(writer) = &self.writer {
            if !self.closed && !self.unsent.is_empty() {
                self.bytes_sent += self.unsent.len() as u64;
                if !writer.send(std::mem::take(&mut self.unsent)) {
                    self.closed = true;
                }
            }
            return;
        }
        while !self.closed && !self.unsent.is_empty() {
            match self.stream.write(&self.unsent) {
                Ok(0) => self.closed = true,
                Ok(n) => {
                    count_out(n);
                    self.unsent.drain(..n);
                    self.bytes_sent += n as u64;
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => {
                    if self.side == Side::Hosting
                        && self.ready()
                        && cfg!(not(target_arch = "wasm32"))
                        && let Wire::Tcp(stream) = &self.stream
                    {
                        self.writer = stream.try_clone().ok().and_then(Writer::start);
                        if self.writer.is_some() {
                            self.flush();
                        }
                    }
                    break;
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(_) => self.closed = true,
            }
        }
    }

    /// Takes the frames that have arrived off the wire: the key exchange,
    /// then decrypted messages into `received`.
    fn open_frames(&mut self) {
        if self.side == Side::Hosting && !self.magic_seen {
            if self.wire_in.first() == Some(&b'{') {
                // An older copy of PlayLibre, talking plain JSON: say why,
                // in a way it understands, and hang up.
                let refusal = json!({ "t": "refused", "why": "a different version of PlayLibre" });
                if let Ok(mut line) = serde_json::to_vec(&refusal) {
                    line.push(b'\n');
                    let _ = self.stream.write(&line);
                }
                self.closed = true;
                return;
            }
            if self.wire_in.len() < MAGIC.len() {
                return;
            }
            if &self.wire_in[..MAGIC.len()] != MAGIC {
                self.closed = true;
                return;
            }
            self.wire_in.drain(..MAGIC.len());
            self.magic_seen = true;
        }
        let mut start = 0;
        // What arrived before the other side hung up still counts (a
        // host's last words when it removes a player, say); a frame that
        // fails to open stops it.
        let closed_before = self.closed;
        while self.wire_in.len() >= start + 2 && (closed_before || !self.closed) {
            let length = usize::from(u16::from_be_bytes([self.wire_in[start], self.wire_in[start + 1]]));
            if self.wire_in.len() < start + 2 + length {
                break;
            }
            let frame = start + 2..start + 2 + length;
            start += 2 + length;
            match &mut self.noise {
                Noise::Handshake(_) => {
                    let frame = self.wire_in[frame].to_vec();
                    self.handshake_step(Some(&frame));
                }
                Noise::Ready(transport) => {
                    let at = self.received.len();
                    self.received.resize(at + length, 0);
                    match transport.read_message(&self.wire_in[frame], &mut self.received[at..]) {
                        Ok(n) => self.received.truncate(at + n),
                        // Changed or out of order on the way: nothing after it can be trusted.
                        Err(_) => {
                            self.received.truncate(at);
                            self.closed = true;
                            break;
                        }
                    }
                }
                Noise::Failed => {
                    self.closed = true;
                    break;
                }
            }
        }
        self.wire_in.drain(..start);
    }

    /// Messages the parser's thread has finished, in order.
    fn take_parsed(&mut self, messages: &mut Vec<Incoming>) {
        let Some(parser) = &mut self.parser else { return };
        // Once the other side has hung up, what it sent before still
        // counts (a host's last words when it removes a player): wait for it.
        let hung_up = self.closed;
        while parser.pending > 0 {
            let next = if hung_up {
                parser.done.recv().map_err(|_| TryRecvError::Disconnected)
            } else {
                parser.done.try_recv()
            };
            match next {
                Ok(Some(Unpacked::Message(message, _))) => {
                    parser.pending -= 1;
                    messages.push(Incoming::Message(message));
                }
                Ok(Some(Unpacked::Rep(ops, _))) => {
                    parser.pending -= 1;
                    messages.push(Incoming::Rep(ops));
                }
                Ok(Some(Unpacked::Moves(body))) => {
                    parser.pending -= 1;
                    messages.push(Incoming::Moves(body));
                }
                Ok(Some(Unpacked::TooBig)) => {
                    parser.pending -= 1;
                    self.closed = true;
                }
                Ok(_) => parser.pending -= 1,
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    parser.pending = 0;
                    self.closed = true;
                }
            }
        }
    }

    /// Every whole message that has arrived.
    ///
    /// Takes in at most about one longest message's worth of bytes a call,
    /// so a computer sending without end can't hold up the frame, and closes
    /// the connection when a message runs longer than the limit, so it can't
    /// fill this computer's memory either.
    pub(crate) fn receive(&mut self) -> Vec<Json> {
        self.receive_all()
            .into_iter()
            .filter_map(|m| match m {
                Incoming::Message(message) => Some(message),
                Incoming::Rep(_) | Incoming::Moves(_) => None,
            })
            .collect()
    }

    /// [`receive`](Self::receive), with `rep` messages as operations on a
    /// typed connection.
    pub(crate) fn receive_all(&mut self) -> Vec<Incoming> {
        let mut buf = std::mem::take(&mut self.read_buf);
        buf.resize(256 * 1024, 0);
        let mut taken = 0;
        // Messages still waiting from last time come first: no more is read
        // until they're down to one step's worth.
        let whole = next_message(&self.received, self.max_message).is_some();
        while !self.closed && taken < READ_BUDGET && (self.received.len() < READ_BUDGET || !whole) {
            match self.stream.read(&mut buf) {
                Ok(0) => self.closed = true,
                Ok(n) => {
                    taken += n;
                    self.bytes_read += n as u64;
                    count_in(n);
                    self.heard = Instant::now();
                    self.wire_in.extend_from_slice(&buf[..n]);
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(_) => self.closed = true,
            }
        }
        self.read_buf = buf;
        self.open_frames();
        if !self.ready() && self.since.elapsed() > HANDSHAKE_TIMEOUT {
            // Not PlayLibre, or an older or newer one that can't agree keys.
            self.closed = true;
        }
        // Our side of the key exchange (and anything it let out) goes now.
        if !self.unsent.is_empty() {
            self.flush();
        }
        let mut messages = Vec::new();
        let mut start = 0;
        let limit = self.max_message;
        // What the parser's thread has read, first: those lines came first.
        self.take_parsed(&mut messages);
        // A step takes in about READ_BUDGET bytes of messages, counted
        // unpacked, so a compressed world can't make one step take long.
        let mut parsed = 0;
        while parsed < READ_BUDGET
            && self.parser.as_ref().is_none_or(|p| p.pending < PARSE_AHEAD)
            && let Some(end) = next_message(&self.received[start..], limit)
        {
            let Some(end) = end else {
                self.closed = true;
                break;
            };
            let line = &self.received[start..start + end];
            start += end + usize::from(line.first() != Some(&PACKED));
            parsed += line.len();
            if line.len() > limit {
                self.closed = true;
                break;
            }
            // Long lines, and every line while some wait there (so they
            // stay in order), go to the parser's thread.
            if threads::cores() > 1
                && (line.len() > PARSE_OFF_THREAD || self.parser.as_ref().is_some_and(|p| p.pending > 0))
            {
                let typed = self.typed;
                let parser = self.parser.get_or_insert_with(|| Parser::start(limit, typed));
                if parser.jobs.send(Job::Parse(line.to_vec())).is_ok() {
                    parser.pending += 1;
                    continue;
                }
                // Its thread is gone: read it here.
                self.parser = None;
            }
            match parse_line(line, limit, self.typed) {
                Some(Unpacked::Message(message, size)) => {
                    parsed += size;
                    messages.push(Incoming::Message(message));
                }
                Some(Unpacked::Rep(ops, size)) => {
                    parsed += size;
                    if cfg!(target_arch = "wasm32") {
                        compile_ahead(&ops, &mut None);
                    }
                    messages.push(Incoming::Rep(ops));
                }
                Some(Unpacked::Moves(body)) => {
                    parsed += body.len();
                    messages.push(Incoming::Moves(body));
                }
                Some(Unpacked::TooBig) => {
                    self.closed = true;
                    break;
                }
                _ => {}
            }
        }
        if start > 0 || !messages.is_empty() {
            self.progressed = Instant::now();
        }
        self.received.drain(..start);
        if self.closed {
            self.take_parsed(&mut messages);
        }
        if self.received.len() > self.max_message {
            self.closed = true;
        }
        if self.closed {
            if !self.ready() && self.side == Side::Joining && self.wire_in.first() == Some(&b'{') {
                self.answered_plain = true;
            }
            self.received = Vec::new();
            self.wire_in = Vec::new();
        }
        messages
    }
}

/// Has the system hold only a little of what is sent and not yet on the
/// way, so a slow player's backlog shows here (see [`BEHIND`]).
#[allow(unsafe_code)]
fn keep_little_unsent(stream: &TcpStream) {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        use std::os::fd::AsRawFd;
        let most: libc::c_int = 128 * 1024;
        unsafe {
            libc::setsockopt(
                stream.as_raw_fd(),
                libc::IPPROTO_TCP,
                libc::TCP_NOTSENT_LOWAT,
                (&raw const most).cast(),
                std::mem::size_of::<libc::c_int>() as libc::socklen_t,
            );
        }
    }
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    let _ = stream;
}

/// How long the next message in `received` is, once it has all arrived:
/// up to its newline, or a [`PACKED`] one by its length. `Some(None)` for
/// one longer than `limit`.
fn next_message(received: &[u8], limit: usize) -> Option<Option<usize>> {
    if received.first() != Some(&PACKED) {
        return received.iter().position(|b| *b == b'\n').map(Some);
    }
    let head = received.get(1..PACKED_HEAD)?;
    let length = u32::from_le_bytes(head.try_into().ok()?) as usize;
    if length > limit {
        return Some(None);
    }
    (received.len() >= PACKED_HEAD + length).then_some(Some(PACKED_HEAD + length))
}

/// The whole world written out once, on a thread of its own, for `count`
/// players who join in the same step: one copy of the tree and one pass
/// over it, however many join at once.
fn worlds_for(
    tree: InstanceTree,
    code: Code,
    count: usize,
    primed: Option<Sender<Replicator>>,
) -> Vec<Receiver<Vec<std::sync::Arc<[u8]>>>> {
    let (senders, receivers): (Vec<_>, Vec<_>) = (0..count).map(|_| channel()).unzip();
    std::thread::spawn(move || {
        let mut replicator = Replicator::sending(code);
        let ops = replicator.delta(&tree);
        drop(tree);
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(8);
        for batch in ops.chunks(CHUNK * threads * 2) {
            let lines = world_lines(batch);
            for tx in &senders {
                let _ = tx.send(lines.clone());
            }
        }
        for tx in senders {
            let _ = tx.send(Vec::new());
        }
        if let Some(primed) = primed {
            let _ = primed.send(replicator);
        }
    });
    receivers
}

/// `message` as it goes on the wire, before encryption: JSON, compressed
/// when long (without the newline that ends it).
fn encode(message: &Json) -> Option<std::sync::Arc<[u8]>> {
    Some(encode_line(serde_json::to_vec(message).ok()?))
}

/// A message already written out, as it goes on the wire.
pub(crate) fn encode_line(line: Vec<u8>) -> std::sync::Arc<[u8]> {
    encode_with(line, QUICK)
}

fn encode_with(line: Vec<u8>, level: flate2::Compression) -> std::sync::Arc<[u8]> {
    match (line.len() > PACK_OVER).then(|| deflate_with(&line, level)).flatten() {
        Some(packed) if packed.len() < line.len() => packed.into(),
        _ => line.into(),
    }
}

/// `line` deflated behind a [`PACKED`] head, if that's shorter.
pub(crate) fn pack(line: &[u8]) -> Option<Vec<u8>> {
    deflate(line).filter(|packed| packed.len() < line.len())
}

/// `line` deflated behind a [`PACKED`] head.
fn deflate(line: &[u8]) -> Option<Vec<u8>> {
    deflate_with(line, QUICK)
}

fn deflate_with(line: &[u8], level: flate2::Compression) -> Option<Vec<u8>> {
    use flate2::write::DeflateEncoder;
    let mut packed = Vec::with_capacity(line.len() / 4);
    packed.extend_from_slice(&[PACKED, 0, 0, 0, 0]);
    let mut encoder = DeflateEncoder::new(packed, level);
    encoder.write_all(line).ok()?;
    let mut packed = encoder.finish().ok()?;
    let length = u32::try_from(packed.len() - PACKED_HEAD).ok()?;
    packed[1..PACKED_HEAD].copy_from_slice(&length.to_le_bytes());
    Some(packed)
}

enum Unpacked {
    /// The message, and how long it was unpacked.
    Message(Json, usize),
    Rep(Vec<InOp>, usize),
    Moves(Vec<u8>),
    TooBig,
    Broken,
}

/// A [`PACKED`] message's message, unless it would unpack to more than `limit` bytes.
fn unpack(deflated: &[u8], limit: usize, typed: bool) -> Unpacked {
    use flate2::read::DeflateDecoder;
    let mut line = Vec::new();
    if DeflateDecoder::new(deflated).take(limit as u64 + 1).read_to_end(&mut line).is_err() {
        return Unpacked::Broken;
    }
    if line.len() > limit {
        return Unpacked::TooBig;
    }
    if typed && line.first() == Some(&snap::MARK) {
        return Unpacked::Moves(line);
    }
    if line.first() == Some(&snap::MOVE) {
        return snap::read_move(&line)
            .map_or(Unpacked::Broken, |m| Unpacked::Message(move_message(&m), line.len()));
    }
    if typed && line.first() == Some(&rep::MARK) {
        return rep::read_bytes(&line).map_or(Unpacked::Broken, |rep| Unpacked::Rep(rep.ops, line.len()));
    }
    if typed && let Some(rep) = rep::read(&line) {
        return rep.map_or(Unpacked::Broken, |rep| Unpacked::Rep(rep.ops, line.len()));
    }
    match serde_json::from_slice::<Json>(&line) {
        Ok(inner) => Unpacked::Message(inner, line.len()),
        Err(_) => Unpacked::Broken,
    }
}

/// Lets through so many things a second, with room saved up for a burst.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Allowance {
    per_second: f32,
    most: f32,
    left: f32,
    at: Instant,
}

impl Allowance {
    pub(crate) fn new(per_second: f32, most: f32, now: Instant) -> Self {
        Self { per_second, most, left: most, at: now }
    }

    /// Spends `amount` if that much is left at `now`.
    pub(crate) fn spend(&mut self, amount: f32, now: Instant) -> bool {
        let seconds = now.saturating_duration_since(self.at).as_secs_f32();
        self.at = now;
        self.left = (self.left + seconds * self.per_second).min(self.most);
        if amount <= self.left {
            self.left -= amount;
            true
        } else {
            false
        }
    }
}

/// A message for several players, written out once: as it goes on the
/// connection, and as a datagram when it's unreliable.
struct Shared {
    wire: std::sync::Arc<[u8]>,
    fast: Option<Vec<u8>>,
}

fn shared_events(tree: &InstanceTree, messages: &[NetMessage]) -> Vec<Option<Shared>> {
    messages
        .iter()
        .map(|m| {
            let NetMessage::ClientEvent { remote, args, .. } = m else { return None };
            let line = serde_json::to_vec(&json!({ "t": "event", "r": bits(*remote), "a": args })).ok()?;
            let fast = playlibre_script::is_unreliable(tree, *remote).then(|| line.clone());
            Some(Shared { wire: encode_line(line), fast })
        })
        .collect()
}

fn send_events(
    peer: &mut Peer,
    player: InstanceId,
    messages: &[NetMessage],
    events: &[Option<Shared>],
    wait: bool,
    udp: Option<&UdpSocket>,
    now: Instant,
) {
    for (message, event) in messages.iter().zip(events) {
        match message {
            NetMessage::ClientEvent { player: to, .. } if to.is_none_or(|p| p == player) => {
                let Some(event) = event else { continue };
                let fast = !wait && event.fast.as_ref().is_some_and(|body| peer.send_fast(udp, body, now));
                if !fast {
                    peer.send_or_hold(Out::Encoded(event.wire.clone()), wait);
                }
            }
            NetMessage::InvokeResult { call, player: to, ok, values } if *to == player => {
                peer.send_or_hold(
                    Out::Message(json!({ "t": "result", "call": call, "ok": ok, "a": values })),
                    wait,
                );
            }
            _ => {}
        }
    }
}

/// The session's network side.
#[derive(Default)]
pub(crate) enum Link {
    /// A game on one computer.
    #[default]
    Alone,
    Host(Box<Hosting>),
    Client(Box<Joined>),
}

/// A hosted game: who has joined, and what they have been sent.
pub(crate) struct Hosting {
    listener: TcpListener,
    /// The datagram lane's socket, on the same port as `listener` (see
    /// [`crate::lane`]); `None` when that port's UDP side was taken.
    udp: Option<UdpSocket>,
    peers: Vec<Peer>,
    /// How scripts' code goes to who joins.
    code: Code,
    /// `Workspace.StreamingEnabled` when hosting began (it can't change
    /// while the game runs): each player is sent only what's near them.
    /// Only the game turns it on, however big its map: its scripts were
    /// written for one or the other, and a game written without it counts
    /// on every part being there (`workspace.Shop.Counter`), as it is
    /// when it's played in the editor.
    streaming: bool,
    chunks: Chunks,
    replicator: Option<Replicator>,
    priming: Option<Receiver<Replicator>>,
    /// Teleports found but not sent yet: player, number, where, facing.
    teleports: Vec<(InstanceId, u64, Vec3, f32)>,
    /// Players removed from this game, who can't join again.
    banned: Vec<Ban>,
    /// Who a connection really is, for connections through an internet
    /// tunnel (see [`PlaySession::set_guest_lookup`]).
    who: Option<GuestLookup>,
    /// See [`PlaySession::set_user_id_lookup`].
    user_ids: Option<UserIdLookup>,
    /// How long a joined computer may say nothing before it is let go.
    silence: Duration,
    log_access: Option<LogAccess>,
    chat_muted: Option<ChatMuted>,
    recent_log: VecDeque<Json>,
    /// When joined computers were last told the host's clock.
    clock_told: Option<Instant>,
    rewind: crate::rewind::Rewind,
    /// The moment this step's moves are stamped with (see [`step_stamp`]).
    stamp: Option<f64>,
    sends: SendClock,
}

impl Drop for Hosting {
    /// The game is over: everyone still here is told so, rather than just
    /// finding the connection gone (and trying to come back).
    fn drop(&mut self) {
        for peer in &mut self.peers {
            if peer.player.is_some() && !peer.conn.closed {
                peer.conn.send(&json!({ "t": "ended" }));
                peer.conn.flush();
            }
        }
    }
}

/// Says which player's computer a connection to the game comes from (by
/// the address it connects from), when something can vouch for it.
pub type GuestLookup = Box<dyn Fn(SocketAddr) -> Option<String> + Send + Sync>;

/// How many messages a player may send while their `UserId` is asked for.
const MAX_BEFORE_IN: usize = 2000;

/// The `UserId` of a proved player, as a [`UserIdLookup`] knows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KnownUserId {
    /// Still being asked for: the player waits a moment to come in.
    Asking,
    Is(i64),
    /// The key belongs to nobody any more (their account moved to another
    /// one), so the player gets a number as an unknown one does.
    Nobody,
}

/// Says the `UserId` of the player with a proved id. Asked every step while
/// they wait to come in, so it must not block.
pub type UserIdLookup = Box<dyn Fn(&str) -> KnownUserId + Send + Sync>;

pub type LogAccess = Box<dyn Fn(&str) -> bool + Send + Sync>;

pub type ChatMuted = Box<dyn Fn(&str) -> bool + Send + Sync>;

/// Someone removed from a hosted game.
#[derive(Debug, Clone, PartialEq)]
enum Ban {
    /// A player whose id was proved: renaming doesn't get them back in.
    Account(String),
    /// A player who joined without a proved id, by the name they gave and
    /// the address they came from.
    Unproved { name: String, ip: Option<std::net::IpAddr> },
}

struct Peer {
    conn: Conn,
    /// Their player, once they have said hello.
    player: Option<InstanceId>,
    /// Whether they still need the whole world.
    fresh: bool,
    /// The name they asked to play as.
    asked: String,
    /// Where they connected from, and their player id when it was proved.
    from: Option<SocketAddr>,
    account: Option<String>,
    /// Their hello and what came after it, while their `UserId` is asked for.
    waiting: Vec<(Json, bool)>,
    queue: VecDeque<Out>,
    /// Events and answers kept back while the connection is behind.
    held: Vec<Out>,
    /// Steps sent on the connection that they haven't said they took in,
    /// with their sizes, and the sizes of those taken in lately.
    unheard: VecDeque<(u64, usize)>,
    heard: VecDeque<(Instant, usize)>,
    world: Option<Receiver<Vec<std::sync::Arc<[u8]>>>>,
    /// When they connected.
    since: Instant,
    /// How many more messages, and script-running actions, they may send.
    messages: Allowance,
    actions: Allowance,
    chat: Allowance,
    voice: Allowance,
    files: Allowance,
    asks: Vec<(Json, Json)>,
    /// Whether the host has been told they are sending too much.
    warned: bool,
    /// What their computer has been sent, when the game streams.
    stream: Replicator,
    /// Areas `RequestStreamAroundAsync` asked to send them, until when.
    stream_requests: Vec<(Vec3, Instant)>,
    /// How far their graphics level draws, sent further than the game's
    /// streaming radius when it is bigger.
    reach: f32,
    near: f32,
    /// `PersistentPerPlayer` models `AddPersistentPlayer` added them to.
    persistent: HashSet<InstanceId>,
    logs: bool,
    /// Where their datagrams come from, once one has, and the ones that
    /// came this step.
    fast_from: Option<SocketAddr>,
    fast_in: Vec<Json>,
    /// The number of the newest move of theirs acted on: an older one
    /// that turns up late (datagrams may) is ignored. And how many warps
    /// of theirs have been: a move made after a warp that hasn't arrived
    /// yet (it comes the sure way, so a datagram can overtake it) waits
    /// for nothing and is dropped.
    last_move: u64,
    warps: u64,
    last_parts: u64,
    snaps: snap::Snapshots,
}

enum Out {
    Message(Json),
    /// A message [`encode`]d once for everyone.
    Encoded(std::sync::Arc<[u8]>),
    World,
}

impl Peer {
    fn new(conn: Conn, from: Option<SocketAddr>, code: Code, now: Instant) -> Self {
        Self {
            conn,
            player: None,
            fresh: true,
            asked: String::new(),
            from,
            account: None,
            queue: VecDeque::new(),
            held: Vec::new(),
            unheard: VecDeque::new(),
            heard: VecDeque::new(),
            world: None,
            since: now,
            messages: Allowance::new(GUEST_MESSAGES_PER_SECOND, GUEST_MESSAGE_BURST, now),
            actions: Allowance::new(GUEST_ACTIONS_PER_SECOND, GUEST_ACTION_BURST, now),
            chat: Allowance::new(crate::chat::PER_SECOND, crate::chat::BURST, now),
            voice: Allowance::new(VOICE_PER_SECOND, VOICE_BURST, now),
            files: Allowance::new(FILES_PER_SECOND, FILES_BURST, now),
            asks: Vec::new(),
            warned: false,
            waiting: Vec::new(),
            stream: Replicator { split_motion: true, ..Replicator::sending(code) },
            stream_requests: Vec::new(),
            reach: 0.0,
            near: NEAR_MOVES,
            persistent: HashSet::new(),
            logs: false,
            fast_from: None,
            fast_in: Vec::new(),
            last_move: 0,
            warps: 0,
            last_parts: 0,
            snaps: snap::Snapshots::default(),
        }
    }

    /// Whether datagrams to them are getting through: theirs reach us.
    fn lane_ready(&self, udp: Option<&UdpSocket>, now: Instant) -> bool {
        udp.is_some() && self.fast_from.is_some() && self.conn.lane.as_ref().is_some_and(|l| l.up(now))
    }

    /// Sends `message` on their datagram lane; `false` when it has to go
    /// over the connection instead (the lane isn't working, or it's too
    /// long for a datagram).
    fn send_fast(&mut self, udp: Option<&UdpSocket>, message: &[u8], now: Instant) -> bool {
        if !self.lane_ready(udp, now) {
            return false;
        }
        let (Some(udp), Some(to), Some(lane)) = (udp, self.fast_from, self.conn.lane.as_mut()) else {
            return false;
        };
        let Some(datagram) = lane.seal(message, now) else { return false };
        // A datagram the system has no room for is lost, as any may be.
        let _ = udp.send_to(&datagram, to);
        self.conn.bytes_sent += datagram.len() as u64;
        true
    }

    /// Says hello on the lane now and then, so they know it works.
    fn hello_fast(&mut self, udp: Option<&UdpSocket>, now: Instant) {
        let (Some(udp), Some(to), Some(lane)) = (udp, self.fast_from, self.conn.lane.as_mut()) else {
            return;
        };
        if lane.due_hello(now)
            && let Some(datagram) = lane.seal(br#"{"t":"hi"}"#, now)
        {
            let _ = udp.send_to(&datagram, to);
        }
    }

    fn behind(&self) -> bool {
        let on_way: usize = self.unheard.iter().map(|(_, n)| n).sum();
        let rate: usize = self.heard.iter().map(|(_, n)| n).sum();
        !self.queue.is_empty() || self.conn.unsent_len() > BEHIND || on_way > ON_WAY.max(rate)
    }

    fn sent_step(&mut self, step: u64, bytes: usize) {
        match self.unheard.back_mut() {
            Some((s, n)) if *s == step => *n += bytes,
            _ => {
                if self.unheard.len() >= MAX_QUEUED {
                    self.unheard.pop_front();
                }
                self.unheard.push_back((step, bytes));
            }
        }
    }

    /// They took in everything up to `step`.
    fn took(&mut self, step: u64, now: Instant) {
        while let Some(&(s, n)) = self.unheard.front()
            && s <= step
        {
            self.unheard.pop_front();
            self.heard.push_back((now, n));
        }
        while self.heard.front().is_some_and(|(at, _)| now.duration_since(*at) > RATE_TIME) {
            self.heard.pop_front();
        }
    }

    /// Sends `message` now, or once the connection catches up when `wait`.
    fn send_or_hold(&mut self, out: Out, wait: bool) {
        if wait {
            self.held.push(out);
            if self.held.len() > MAX_QUEUED {
                self.conn.closed = true;
            }
        } else {
            self.send_out(out);
        }
    }

    fn send_out(&mut self, out: Out) {
        match out {
            Out::Message(message) => self.send(message),
            Out::Encoded(body) => self.send_encoded(body),
            Out::World => {}
        }
    }

    fn send(&mut self, message: Json) {
        if self.queue.is_empty() && self.conn.unsent_len() < SEND_AHEAD {
            self.conn.send(&message);
        } else {
            self.queue.push_back(Out::Message(message));
            if self.queue.len() > MAX_QUEUED {
                self.conn.closed = true;
            }
        }
    }

    fn send_encoded(&mut self, body: std::sync::Arc<[u8]>) {
        if self.queue.is_empty() && self.conn.unsent_len() < SEND_AHEAD {
            self.conn.send_encoded(&body);
        } else {
            self.queue.push_back(Out::Encoded(body));
            if self.queue.len() > MAX_QUEUED {
                self.conn.closed = true;
            }
        }
    }

    /// Queues the whole world, as [`worlds_for`] writes it out.
    fn send_world(&mut self, world: Receiver<Vec<std::sync::Arc<[u8]>>>) {
        self.world = Some(world);
        self.queue.push_back(Out::World);
    }

    fn pump(&mut self) {
        for _ in 0..2 {
            while self.conn.unsent_len() < SEND_AHEAD {
                match self.queue.front() {
                    None => break,
                    Some(Out::World) => {
                        let Some(world) = &self.world else {
                            self.queue.pop_front();
                            continue;
                        };
                        match world.try_recv() {
                            Ok(lines) if lines.is_empty() => {
                                self.world = None;
                                self.queue.pop_front();
                            }
                            Ok(lines) => {
                                for line in lines.into_iter().rev() {
                                    self.queue.push_front(Out::Encoded(line));
                                }
                            }
                            Err(TryRecvError::Empty) => break,
                            Err(TryRecvError::Disconnected) => {
                                self.world = None;
                                self.conn.closed = true;
                                break;
                            }
                        }
                    }
                    Some(_) => match self.queue.pop_front() {
                        Some(Out::Message(message)) => self.conn.send(&message),
                        Some(Out::Encoded(body)) => self.conn.send_encoded(&body),
                        _ => {}
                    },
                }
            }
            self.conn.flush();
        }
    }
}

/// What the host said each property that names an instance (a weld's
/// parts, a seat's occupant, an `ObjectValue`'s value) points at, by the
/// host's ids. What one points at may come after it, or go and come back
/// (streamed out and in, or out of the workspace for a while) as a new
/// instance here, and the host doesn't say again where it points.
#[derive(Default)]
struct Links {
    from: HashMap<InstanceId, Vec<(Property, u64)>>,
    to: HashMap<u64, HashSet<(InstanceId, Property)>>,
}

impl Links {
    fn say(&mut self, id: InstanceId, property: Property, target: Option<u64>) {
        let said = self.from.entry(id).or_default();
        if let Some(at) = said.iter().position(|(p, _)| *p == property) {
            let (_, old) = said.swap_remove(at);
            Self::drop_to(&mut self.to, old, (id, property));
        }
        if let Some(target) = target {
            said.push((property, target));
            self.to.entry(target).or_default().insert((id, property));
        } else if said.is_empty() {
            self.from.remove(&id);
        }
    }

    fn drop_to(
        to: &mut HashMap<u64, HashSet<(InstanceId, Property)>>,
        target: u64,
        from: (InstanceId, Property),
    ) {
        if let Some(set) = to.get_mut(&target) {
            set.remove(&from);
            if set.is_empty() {
                to.remove(&target);
            }
        }
    }

    /// `id` is gone, with what it pointed at.
    fn forget(&mut self, id: InstanceId) {
        for (property, target) in self.from.remove(&id).unwrap_or_default() {
            Self::drop_to(&mut self.to, target, (id, property));
        }
    }

    fn wants(&self, target: u64) -> bool {
        self.to.contains_key(&target)
    }

    fn to(&self, target: u64) -> Vec<(InstanceId, Property)> {
        self.to.get(&target).map(|set| set.iter().copied().collect()).unwrap_or_default()
    }

    fn len(&self) -> usize {
        self.from.len() + self.to.len()
    }
}

/// A joined game: the connection and how the host's ids map to ours.
pub(crate) struct Joined {
    conn: Conn,
    reach: f32,
    eye: Option<crate::thin::Eye>,
    thin: bool,
    /// The host's ids (as bits) to ours, and back.
    ids: HashMap<u64, InstanceId>,
    pub(crate) back: HashMap<InstanceId, u64>,
    /// Our player, in the host's ids.
    me: Option<u64>,
    /// Tools whose local scripts have been started.
    started: HashSet<InstanceId>,
    /// The input last sent.
    sent_input: Option<(CharacterInput, Instant)>,
    /// Something the player did is on its way out.
    called: bool,
    /// Seconds since movers last pushed parts here (they do each physics tick).
    movers_wait: f32,
    /// Whether the lost connection has been reported.
    reported: bool,
    /// Whether we move our own character now (it's alive and not sitting).
    /// The host's word on where its parts are is ignored meanwhile.
    owning: bool,
    /// Our character's model, here.
    own_model: Option<InstanceId>,
    /// What our character carries outside its model, and where the host last
    /// had those parts and the body's own.
    along: HashSet<InstanceId>,
    heard: HashMap<InstanceId, crate::weld::Heard>,
    /// The loose part our character stands on, or jumped from and is still over.
    on: Option<InstanceId>,
    /// The latest of the host's teleports of our character we have taken.
    teleports: u64,
    /// The host's recent moves of each part that moves, drawn a little
    /// behind the host between the two around the moment drawn (see
    /// [`crate::smooth`]): the host's updates come unevenly, and set
    /// straight away (or chased) they stutter and jump.
    glide: HashMap<InstanceId, crate::smooth::Track>,
    /// The host's clock as seen from here, and the moment drawn.
    timeline: crate::smooth::Timeline,
    inbox: VecDeque<Incoming>,
    links: Links,
    /// Sound links whose other end hasn't come yet.
    unlinked: Vec<(InstanceId, String, u64)>,
    /// Sounds the host's scripts played.
    played: Vec<InstanceId>,
    total: usize,
    actors: usize,
    got: usize,
    wrong_version: bool,
    /// How the join is going, for the Output.
    clock: JoinClock,
    /// The workspace's loose parts, which our character's physics holds
    /// where the host put them.
    loose: LooseParts,
    /// Where the game is (`host:port`) and who we joined as, to come back.
    address: String,
    name: String,
    /// How we last asked to look, to ask again when we come back.
    look: Option<Json>,
    /// `InvokeServer` calls sent and not answered yet.
    calls: HashSet<u64>,
    /// Whether the host ended the game, or removed or turned us away:
    /// then there is nothing to come back to.
    ended: bool,
    turned_away: bool,
    /// How long the host may say nothing before the connection counts as lost.
    silence: Duration,
    /// The datagram lane's socket, aimed at the host (see [`crate::lane`]).
    udp: Option<UdpSocket>,
    /// The host's step number for each instance's newest move taken in,
    /// and the step the `rep` lines being read now were written at: a
    /// move that turns up after a newer one is ignored.
    motion_at: HashMap<InstanceId, u64>,
    bases: snap::Bases,
    acks: Vec<u64>,
    acked_at: Option<Instant>,
    owned: HashSet<u64>,
    /// Every part we move: those and what they carry.
    drives: HashSet<InstanceId>,
    /// The seat we drive.
    riding: Option<InstanceId>,
    refused: Vec<u64>,
    sent_parts: HashMap<InstanceId, [f32; 12]>,
    part_moves: u64,
    parts_at: Option<Instant>,
    parts_full_at: Option<Instant>,
    stream_step: u64,
    /// Seconds scripts spend on each operation taken in.
    script_cost: f64,
    /// The newest step taken in from the connection, and the one last told the host.
    taken: (u64, u64),
    /// The host's clock when the `rep` lines being read now were written
    /// (hosts before 0.1.30 don't say).
    stream_clock: Option<f64>,
    /// How many moves of our character have been sent, and how many of
    /// them were warps.
    moves: u64,
    warps: u64,
    pub(crate) watching: bool,
    /// Moves sent over the connection and not yet taken in by the host
    /// (once it has said it takes them), and when the last one went.
    moves_on_way: VecDeque<u64>,
    moves_heard: bool,
    last_move: Option<(Instant, [f32; 8])>,
    /// How often the host was asked what its clock reads, and when last.
    clock_asks: (u32, Option<Instant>),
    carry_on: Option<(Vec3, f32, Vec3)>,
}

/// Leaving (Leave, closing the app, joining elsewhere) tells the host
/// straight away, so the player doesn't stand in the game until their
/// silence runs out.
impl Drop for Joined {
    fn drop(&mut self) {
        if self.conn.ready() && !self.conn.closed {
            self.conn.send(&json!({ "t": "bye" }));
            self.conn.flush();
        }
    }
}

/// The unanchored parts in the workspace, kept up from the tree's log of
/// what came, went or was let go: looking for them among every part each frame
/// cost a big map's joined computers a pass over all its parts a frame.
#[derive(Default)]
pub(crate) struct LooseParts {
    ready: bool,
    epoch: u64,
    read: usize,
    parts: HashSet<InstanceId>,
}

impl LooseParts {
    pub(crate) fn update(&mut self, t: &InstanceTree) -> &HashSet<InstanceId> {
        let ws = t.workspace();
        let (epoch, entries) = t.arranged_since(self.read);
        if !self.ready || epoch != self.epoch {
            self.parts = t
                .descendants_of_class(ws, ClassKind::Part)
                .into_iter()
                .filter(|p| t.get_bool(*p, Property::Anchored) == Some(false))
                .collect();
        } else {
            let mut seen = HashSet::new();
            for id in entries {
                if !seen.insert(*id) {
                    continue;
                }
                let mut ids = if t.children(*id).is_ok_and(<[InstanceId]>::is_empty) {
                    Vec::new()
                } else {
                    t.descendants(*id).unwrap_or_default()
                };
                ids.push(*id);
                for id in ids {
                    let loose = t.class(id).is_ok_and(|c| c.is_a(ClassKind::Part))
                        && !t.is_destroyed(id).unwrap_or(true)
                        && t.get_bool(id, Property::Anchored) == Some(false)
                        && t.is_descendant_of(id, ws).unwrap_or(false);
                    if loose {
                        self.parts.insert(id);
                    } else {
                        self.parts.remove(&id);
                    }
                }
            }
        }
        self.ready = true;
        self.epoch = t.arranged_epoch();
        self.read = t.arranged_len();
        &self.parts
    }
}

/// When a join got where, and what took its time, put in the Output as
/// it goes: a report from a slow join then says whether the network, the
/// world arriving or this computer held it up.
struct JoinClock {
    began: Instant,
    frames: u64,
    ready: bool,
    welcomed: bool,
    first: bool,
    done: bool,
    receive: f64,
    apply: f64,
    slowest: f64,
    bytes: u64,
}

impl JoinClock {
    fn new(began: Instant) -> Self {
        Self {
            began,
            frames: 0,
            ready: false,
            welcomed: false,
            first: false,
            done: false,
            receive: 0.0,
            apply: 0.0,
            slowest: 0.0,
            bytes: 0,
        }
    }

    /// `what` happened, with the time since joining began and the frame.
    fn mark(&self, what: &str) -> String {
        format!("⏱ Join: {what} after {:.2} s (frame {})", self.began.elapsed().as_secs_f64(), self.frames)
    }
}

/// How many datagrams are taken in a step at most.
const MOST_DATAGRAMS_IN: usize = 4096;

/// A part put further than this away jumps there.
const GLIDE_JUMP: f32 = 40.0;
const PARTS_EVERY: Duration = Duration::from_millis(30);
/// Further than this from the seat they left, a character was moved by a script.
const OFF_SEAT: f32 = 6.0;
const DRIVEN_EVERY: Duration = Duration::from_millis(15);
const PARTS_FULL_EVERY: Duration = Duration::from_secs(1);
const PARTS_PER_MESSAGE: usize = 5;

/// How often a host sends joined computers what changed, at most, in
/// seconds. A dedicated server steps 60 times a second and sends every step,
/// so this is a little less than that. A host's own screen can draw several
/// times as fast, and looking through the game for changes every one of
/// those frames would slow it down for nothing.
const SEND_EVERY: f32 = 1.0 / 64.0;

/// A player on this computer did something its server should hear of.
static CALLED: Mutex<bool> = Mutex::new(false);
static CALL: Condvar = Condvar::new();

/// Call before a step: it hears of everything done until now.
pub fn hear_calls() {
    *CALLED.lock().unwrap_or_else(PoisonError::into_inner) = false;
}

/// Waits until `end`, or from `soonest` on for a player on this computer to do
/// something. Returns whether one did.
pub fn wait_for_call(soonest: Instant, end: Instant) -> bool {
    std::thread::sleep(soonest.min(end).saturating_duration_since(Instant::now()));
    let called = CALLED.lock().unwrap_or_else(PoisonError::into_inner);
    let left = end.saturating_duration_since(Instant::now());
    let (mut called, _) =
        CALL.wait_timeout_while(called, left, |called| !*called).unwrap_or_else(PoisonError::into_inner);
    std::mem::take(&mut *called)
}

/// Counts the time since the last send. Gives back how much game time the
/// send that is due now covers, if one is.
#[derive(Debug, Default)]
struct SendClock {
    /// Time since the last send.
    since: f32,
    /// Time not yet made up for with a send (or, below 0, sent ahead of), so
    /// that frames that don't fit [`SEND_EVERY`] evenly still get that many
    /// sends a second.
    owed: f32,
}

impl SendClock {
    fn due(&mut self, dt: f32) -> Option<f32> {
        self.since += dt;
        self.owed += dt;
        // A little early will do: a server's steps are never all exactly as
        // long, and one that came a moment short must not go unsent.
        if self.owed < SEND_EVERY * 0.75 {
            return None;
        }
        self.owed = (self.owed - SEND_EVERY).min(SEND_EVERY / 2.0);
        Some(std::mem::take(&mut self.since))
    }
}

/// Something a joined player did, for the host to act on.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum ClientSays {
    /// Pressed a hotbar number (from 0).
    Tool(usize),
    /// Clicked a part.
    Click(InstanceId),
    /// Pressed (or let go of) the mouse button over the world.
    Activate(bool),
    /// Used (or let go of) a proximity prompt.
    Prompt {
        prompt: InstanceId,
        ended: bool,
    },
    Reset,
    /// Pressed on, dragged or let go of a part with a DragDetector, along
    /// a cursor ray.
    Drag {
        phase: playlibre_script::DragPhase,
        part: InstanceId,
        origin: Vec3,
        dir: Vec3,
        key: bool,
    },
}

// ---------------------------------------------------------------------------
// Replication
// ---------------------------------------------------------------------------

/// What sounds and audio objects are joined to, sent by the host's ids.
const SOUND_LINKS: &[&str] = &[
    "SoundGroup",
    "SideChain",
    "SourceInstance",
    "TargetInstance",
    "PositionInstance",
    "playlibre.SourceInstance",
    "playlibre.TargetInstance",
    "playlibre.PositionInstance",
];
const LINK: &str = "\u{1}playlibre-link:";

fn link_from(name: &str, value: &Option<PropertyValue>) -> Option<u64> {
    match value {
        Some(PropertyValue::String(s)) if SOUND_LINKS.contains(&name) => s.strip_prefix(LINK)?.parse().ok(),
        _ => None,
    }
}

/// What was last sent about one instance.
#[derive(Debug, Clone)]
pub(crate) struct Sent {
    /// Shared with the tree until it changes there.
    kept: Kept,
    revision: u64,
    parent: Option<InstanceId>,
    /// The terrain cells' version (0 for anything without cells).
    voxels: u64,
    /// [`InstanceTree::still_revision`] when sent.
    still: u64,
    /// The last whole pass that found it.
    pass: u64,
    /// The last [`Picture`] it was written in.
    pictured: u64,
}

/// One instance as [`PlaySession::shared_world`] shows it.
#[derive(Debug, Clone)]
pub struct SharedInstance {
    pub class: ClassKind,
    pub name: String,
    /// By the host's id.
    pub parent: Option<u64>,
    pub props: Vec<(Property, SharedValue)>,
    pub attributes: NamedValues,
    pub tags: Vec<String>,
    /// Which of `props` a script on this computer set last, not the host:
    /// a player's scripts may show them something else than the others see
    /// (known after [`PlaySession::watch_script_writes`]).
    pub scripted: Vec<Property>,
    /// The same for `attributes`, by name.
    pub scripted_attributes: Vec<String>,
}

/// What scripts on this computer set last, for tests that compare worlds.
#[derive(Default)]
pub(crate) struct ScriptWrites {
    props: HashSet<(InstanceId, Property)>,
    attributes: HashSet<(InstanceId, String)>,
    /// How many of the tree's waiting changes were looked at already.
    pub(crate) seen: usize,
}

impl ScriptWrites {
    fn note(&mut self, changes: &[playlibre_instance::Change], scripts: bool) {
        use playlibre_instance::Change;
        for change in &changes[self.seen.min(changes.len())..] {
            match (change, scripts) {
                (Change::PropertyChanged { id, property }, true) => {
                    self.props.insert((*id, *property));
                }
                (Change::PropertyChanged { id, property }, false) => {
                    self.props.remove(&(*id, *property));
                }
                (Change::AttributeChanged { id, name }, true) => {
                    self.attributes.insert((*id, name.clone()));
                }
                (Change::AttributeChanged { id, name }, false) => {
                    self.attributes.remove(&(*id, name.clone()));
                }
                _ => {}
            }
        }
        self.seen = changes.len();
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum SharedValue {
    Plain(PropertyValue),
    /// An instance by the host's id.
    Instance(Option<u64>),
}

fn snapshot(tree: &InstanceTree, id: InstanceId) -> Option<Sent> {
    Some(Sent {
        kept: tree.keep(id)?.as_shared(),
        revision: tree.revision(id).ok()?,
        parent: tree.parent(id).ok()?,
        voxels: tree.voxels(id).ok()?.version(),
        still: tree.still_revision(id).ok()?,
        pass: 0,
        pictured: 0,
    })
}

/// What a [`Replicator`] writes of scripts' code.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Code {
    /// What players' computers run, made hard to read (see
    /// `playlibre_script::shield`). Server scripts' code stays here.
    #[default]
    Shielded,
    /// The same, as it was written: for a game only this computer can
    /// join, played by whoever has its file.
    AsWritten,
    /// All of it, for people editing the game together.
    Everything,
    /// None: replays run no scripts.
    LeftOut,
}

/// Writes what makes a new instance. One starts with its class's values on
/// the other side too (`tree.create`), so only what differs from them is
/// sent; a service is there already.
fn write_new(
    w: &mut OpWriter,
    id: InstanceId,
    now: &Sent,
    service: bool,
    cells: Option<&str>,
    code: Code,
) -> Option<Op> {
    let class = now.kept.class();
    if service {
        w.start("u", id);
    } else {
        w.start("c", id);
        place::write_str(w.key("k"), class.file_name());
        place::write_str(w.key("n"), now.kept.name());
        write_parent(w.key("p"), now.parent);
    }
    if service {
        for (property, value) in now.kept.properties() {
            w.prop(class, property, value, code);
        }
    } else {
        for (property, value) in now.kept.own_properties() {
            w.prop(class, property, value, code);
        }
    }
    write_map_changes(&mut w.a, None, now.kept.attributes());
    write_map_changes(&mut w.e, None, now.kept.extras());
    if !now.kept.tags().is_empty() {
        let _ = serde_json::to_writer(w.key("g"), now.kept.tags());
    }
    if let Some(text) = cells {
        place::write_str(w.key("x"), text);
    }
    w.finish()
}

fn depth(tree: &InstanceTree, id: InstanceId) -> usize {
    std::iter::successors(tree.parent(id).ok().flatten(), |id| tree.parent(*id).ok().flatten()).count()
}

fn is_shared_service(tree: &InstanceTree, id: InstanceId) -> bool {
    SHARED.iter().any(|c| tree.service(*c) == Some(id))
}

/// The whole world as it was at one moment, written out a little at a time
/// while the game goes on: what changes before its turn is written as it
/// was first.
#[derive(Default)]
struct Picture {
    /// What is left to write, parents after their children (it is taken
    /// from the end).
    left: Vec<InstanceId>,
    /// How many to write each time.
    share: usize,
    early: HashMap<InstanceId, Option<Op>>,
    /// Terrain cells as they were.
    cells: HashMap<InstanceId, String>,
    ops: Vec<Op>,
    bytes: usize,
    total: usize,
    lines: Vec<Vec<u8>>,
}

/// About how many bytes of a [`Picture`] are written at a time.
const PICTURE_BYTES: usize = 48 * 1024;

/// One replication operation, written out as JSON once.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Op(Box<[u8]>);

impl Op {
    fn delete(id: InstanceId) -> Self {
        let mut out = Vec::with_capacity(24);
        out.extend_from_slice(b"{\"d\":");
        write_bits(&mut out, id);
        out.push(b'}');
        Self(out.into())
    }

    /// The operation as a JSON value, for code that looks inside it.
    pub(crate) fn json(&self) -> Json {
        serde_json::from_slice(&self.0).unwrap_or(Json::Null)
    }
}

/// `{"t":"rep","ops":[...]}`, with `extra` (`,"key":value` pairs) before the end.
pub(crate) fn rep_line(ops: &[Op], extra: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(ops.iter().map(|o| o.0.len() + 1).sum::<usize>() + 24 + extra.len());
    out.extend_from_slice(b"{\"t\":\"rep\",\"ops\":[");
    for (i, op) in ops.iter().enumerate() {
        if i > 0 {
            out.push(b',');
        }
        out.extend_from_slice(&op.0);
    }
    out.push(b']');
    out.extend_from_slice(extra.as_bytes());
    out.push(b'}');
    out
}

/// The world as it goes to players joining (see [`rep::write`]).
pub(crate) fn world_lines(ops: &[Op]) -> Vec<std::sync::Arc<[u8]>> {
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(8);
    let share = ops.len().div_ceil(threads).div_ceil(CHUNK).max(1) * CHUNK;
    if threads < 2 || ops.len() <= share {
        return ops.chunks(CHUNK).map(|ops| bytes_line(ops, WORLD)).collect();
    }
    std::thread::scope(|scope| {
        let parts: Vec<_> = ops
            .chunks(share)
            .map(|part| {
                scope.spawn(move || part.chunks(CHUNK).map(|ops| bytes_line(ops, WORLD)).collect::<Vec<_>>())
            })
            .collect();
        parts.into_iter().flat_map(|part| part.join().unwrap_or_default()).collect()
    })
}

/// A `rep` line of `ops` written as bytes.
fn bytes_line(ops: &[Op], level: flate2::Compression) -> std::sync::Arc<[u8]> {
    let read: Vec<InOp> = ops.iter().filter_map(|op| serde_json::from_slice(&op.0).ok()).collect();
    match deflate_with(&rep::write(&read), level) {
        Some(packed) => packed.into(),
        None => encode_with(rep_line(ops, ""), level),
    }
}

pub(crate) fn bits(id: InstanceId) -> Json {
    json!(id.to_bits())
}

fn write_bits(out: &mut Vec<u8>, id: InstanceId) {
    let _ = write!(out, "{}", id.to_bits());
}

fn write_parent(out: &mut Vec<u8>, parent: Option<InstanceId>) {
    match parent {
        Some(p) => write_bits(out, p),
        None => out.extend_from_slice(b"null"),
    }
}

fn write_wire_value(
    out: &mut Vec<u8>,
    class: ClassKind,
    property: Property,
    value: &PropertyValue,
    code: Code,
) {
    match value {
        PropertyValue::Ref(Some(target)) => {
            out.extend_from_slice(b"{\"$i\":");
            write_bits(out, *target);
            out.push(b'}');
        }
        PropertyValue::Ref(None) => out.extend_from_slice(b"null"),
        // Server scripts' code stays on the host, except for people editing it.
        PropertyValue::String(_)
            if class == ClassKind::Script && property == Property::Source && code != Code::Everything =>
        {
            out.extend_from_slice(b"\"\"");
        }
        // Code players' computers run goes with no comments, indentation or
        // local names (see `playlibre_script::shield`).
        PropertyValue::String(source)
            if matches!(class, ClassKind::LocalScript | ClassKind::ModuleScript)
                && property == Property::Source
                && code == Code::Shielded =>
        {
            place::write_str(out, &playlibre_script::shield::shield(source).0);
        }
        other => place::write_value(out, other),
    }
}

/// Writes one operation: its fields go in as they are found, and the
/// properties, attributes and extras in maps of their own.
#[derive(Default)]
struct OpWriter {
    out: Vec<u8>,
    fields: usize,
    created: bool,
    v: Vec<u8>,
    a: Vec<u8>,
    e: Vec<u8>,
}

impl OpWriter {
    fn start(&mut self, key: &str, id: InstanceId) {
        self.out.clear();
        self.v.clear();
        self.a.clear();
        self.e.clear();
        self.fields = 1;
        self.created = key == "c";
        self.out.push(b'{');
        place::write_str(&mut self.out, key);
        self.out.push(b':');
        write_bits(&mut self.out, id);
    }

    fn key(&mut self, key: &str) -> &mut Vec<u8> {
        self.fields += 1;
        self.out.push(b',');
        place::write_str(&mut self.out, key);
        self.out.push(b':');
        &mut self.out
    }

    fn entry(map: &mut Vec<u8>, key: &str) {
        map.push(if map.is_empty() { b'{' } else { b',' });
        place::write_str(map, key);
        map.push(b':');
    }

    fn prop(&mut self, class: ClassKind, property: Property, value: &PropertyValue, code: Code) {
        if code == Code::LeftOut && property == Property::Source {
            return;
        }
        Self::entry(&mut self.v, property.file_name());
        write_wire_value(&mut self.v, class, property, value, code);
    }

    fn attribute(map: &mut Vec<u8>, name: &str, value: Option<&PropertyValue>) {
        Self::entry(map, name);
        match value {
            Some(PropertyValue::Ref(Some(id))) if SOUND_LINKS.contains(&name) => {
                place::write_str(map, &format!("{LINK}{}", id.to_bits()));
            }
            Some(value) => place::write_attribute(map, value),
            None => map.extend_from_slice(b"null"),
        }
    }

    /// The operation, unless it changes nothing.
    fn finish(&mut self) -> Option<Op> {
        let maps = [std::mem::take(&mut self.v), std::mem::take(&mut self.a), std::mem::take(&mut self.e)];
        for (key, map) in ["v", "a", "e"].into_iter().zip(&maps) {
            if !map.is_empty() {
                self.key(key).extend_from_slice(map);
                self.out.push(b'}');
            }
        }
        [self.v, self.a, self.e] = maps;
        self.out.push(b'}');
        (self.fields > 1 || self.created).then(|| Op(self.out.as_slice().into()))
    }
}

/// Writes the changes between two maps of attributes (or extras): new and
/// changed ones with their values, removed ones as `null`.
fn write_map_changes(map: &mut Vec<u8>, old: Option<&NamedValues>, now: &NamedValues) {
    for (name, value) in now {
        if old.and_then(|o| o.get(name)) != Some(value) {
            OpWriter::attribute(map, name, Some(value));
        }
    }
    if let Some(old) = old {
        for name in old.keys().filter(|n| !now.contains_key(n)) {
            OpWriter::attribute(map, name, None);
        }
    }
}

/// Keeps track of what every joined computer has been sent.
type Wanted<'a> = (&'a HashMap<InstanceId, u64>, &'a HashMap<InstanceId, Vec<InstanceId>>);

#[derive(Default)]
pub(crate) struct Replicator {
    sent: HashMap<InstanceId, Sent>,
    /// Whether this shares a game being edited: every service, and the
    /// code of server scripts too.
    edits: bool,
    code: Code,
    /// Steps sent, for parts further away to be updated less often.
    tick: u64,
    /// Terrain chunks sent, when streamed, and their fingerprints.
    chunks: HashMap<(i32, i32, i32), u64>,
    /// The terrain's version when its chunks were last looked at, and
    /// whether some near ones are still to come.
    chunks_version: u64,
    chunks_waiting: bool,
    /// What the last full look found to send, and whether some was left
    /// for later; between full looks only what changed is looked at.
    wanted: Option<HashMap<InstanceId, u64>>,
    waiting: bool,
    /// The characters and models that always went, as of the last step.
    always: HashSet<InstanceId>,
    persistent: HashSet<InstanceId>,
    pass: u64,
    /// Where the last full look was from, and its step.
    looked_from: Vec<Vec3>,
    looked_at: u64,
    /// Character limbs whose moves wait for their turn (see [`LIMB_EVERY`]).
    held: HashSet<InstanceId>,
    /// Where the tree's touched and moved logs were read up to, and its
    /// structure then.
    touched: (u64, usize),
    moved: (u64, usize),
    structure: u64,
    /// Changes held back until their turn.
    later: HashSet<InstanceId>,
    /// Whether [`delta`](Self::delta) has looked at every instance once,
    /// and how many instances the tree held then.
    looked: bool,
    size: usize,
    writer: OpWriter,
    /// The picture being written, and how many were begun.
    picture: Option<Picture>,
    pictures: u64,
    /// Whether moves (`Position` and `Orientation` alone) are kept out of
    /// the operations, for [`take_motion`](Self::take_motion) to send on the
    /// datagram lane.
    pub(crate) split_motion: bool,
    motion: Vec<Motion>,
    /// Instances whose moves went out apart: the step and host clock
    /// reading they last moved at, and whether where they stopped went out
    /// as a move yet. Once one stops, where it stopped goes out as a move
    /// (so a joined computer stops it there rather than carrying it on),
    /// and a little later with the operations too, in case that was lost.
    moving: HashMap<InstanceId, Moving>,
    /// How many times [`take_motion`](Self::take_motion) was called.
    steps: u64,
}

/// One instance's move, sent apart from the other changes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Motion {
    id: InstanceId,
    class: ClassKind,
    position: Vec3,
    orientation: Vec3,
    /// Which of the two changed, for a move sent as an operation (the
    /// datagrams always carry both).
    shifted: bool,
    turned: bool,
    stop: bool,
}

/// An instance whose moves go out apart: when it last moved, and whether
/// word that it stopped went out.
#[derive(Debug, Clone, Copy)]
struct Moving {
    step: u64,
    clock: f64,
    stopped: bool,
}

/// How many steps, and at least how long (host seconds), an instance
/// must keep still before where it stopped goes out as a move. Both: a
/// host drawing faster than physics ticks has steps with nothing moved
/// in the middle of a walk.
const STOP_STEPS: u64 = 2;
const STOP_TIME: f64 = 0.04;

/// How many steps, and at least how long, after its last move an
/// instance's resting place goes out with the operations, for a guest
/// whose last datagram was lost.
const SETTLE_STEPS: u64 = 6;
const SETTLE_TIME: f64 = 0.1;

/// The most a whole step's moves may take as datagrams, per player; past
/// it they go with the operations (a world where everything moves at once
/// is better sent compressed). Datagrams that pass what the connection
/// carries are dropped on the way, so a busy world's moves arrived in
/// bursts and parts jumped: 8 is about 8 KB a step.
const MOTION_DATAGRAMS: usize = 8;

/// The host's clock, in seconds since this program started: what moves
/// are stamped with, so a joined computer can draw them at the pace they
/// were made (see [`crate::smooth`]).
fn host_clock() -> f64 {
    began().elapsed().as_secs_f64()
}

fn began() -> Instant {
    static BEGAN: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    *BEGAN.get_or_init(Instant::now)
}

#[cfg(target_arch = "wasm32")]
thread_local! {
    static FRAME_AT: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
}

#[cfg(target_arch = "wasm32")]
pub fn set_frame_at(at: Option<Instant>) {
    FRAME_AT.set(at);
}

fn frame_clock() -> f64 {
    #[cfg(target_arch = "wasm32")]
    if let Some(at) = FRAME_AT.get() {
        return at.saturating_duration_since(began()).as_secs_f64();
    }
    host_clock()
}

/// How far behind the host's clock a step's stamp may fall.
const STAMP_SLACK: f64 = 0.1;

/// The moment a step that took `dt` of game time is stamped with, after
/// one stamped `last`: steps run in a burst (a slow frame caught up) are
/// still spaced `dt` apart, as they were played, rather than all stamped
/// at once.
fn step_stamp(last: Option<f64>, dt: f64) -> f64 {
    let now = host_clock();
    last.map_or(now, |last| (last + dt).max(now - STAMP_SLACK).min(now))
}

/// `clock` as written in messages: to a tenth of a millisecond.
fn clock_json(clock: f64) -> f64 {
    (clock * 10_000.0).round() / 10_000.0
}

/// A move as an ordinary operation, for players the lane doesn't reach.
fn motion_op(w: &mut OpWriter, m: &Motion) -> Option<Op> {
    w.start("u", m.id);
    if m.shifted {
        w.prop(m.class, Property::Position, &PropertyValue::Vec3(m.position), Code::Shielded);
    }
    if m.turned {
        w.prop(m.class, Property::Orientation, &PropertyValue::Vec3(m.orientation), Code::Shielded);
    }
    w.finish()
}

/// A step with this many operations or more sends them as bytes.
const BYTES_FROM: usize = 64;

/// One step's changes for the players, written out once.
struct StepChanges {
    step: u64,
    clock: f64,
    ops: Vec<Op>,
    motion: Vec<Motion>,
    settled: Vec<Op>,
    /// The `rep` line without the moves.
    fast: Option<Option<std::sync::Arc<[u8]>>>,
    at: Option<Option<std::sync::Arc<[u8]>>>,
    /// `motion` quantized, by index, with where each is in `motion`.
    quantized: Option<Vec<(usize, u64, snap::Values)>>,
}

impl StepChanges {
    fn new(replicator: &mut Replicator, ops: Vec<Op>, clock: f64) -> Self {
        let (motion, settled) = replicator.take_motion(clock);
        let step = replicator.step();
        Self { step, clock, ops, motion, settled, fast: None, at: None, quantized: None }
    }

    fn fast_line(&mut self) -> Option<std::sync::Arc<[u8]>> {
        let (ops, settled) = (&self.ops, &self.settled);
        self.fast
            .get_or_insert_with(|| {
                let all: Vec<Op> = ops.iter().chain(settled).cloned().collect();
                match all.len() {
                    0 => None,
                    n if n >= BYTES_FROM => Some(bytes_line(&all, QUICK)),
                    _ => Some(encode_line(rep_line(&all, ""))),
                }
            })
            .clone()
    }

    /// Sends the step to `peer`: the operations after an `at` with the
    /// step's number and the host's clock, then the moves as snapshots on
    /// its datagram lane when that works, on the connection otherwise.
    fn send(
        &mut self,
        peer: &mut Peer,
        udp: Option<&UdpSocket>,
        now: Instant,
        near: Option<Vec3>,
        theirs: impl Fn(InstanceId) -> bool,
    ) {
        let step = self.step;
        let behind = peer.behind();
        let line = self.fast_line();
        self.send_step(peer, line);
        if behind {
            return;
        }
        let motion = &self.motion;
        let quantized = self.quantized.get_or_insert_with(|| {
            let mut all: Vec<(usize, u64, snap::Values)> = motion
                .iter()
                .enumerate()
                .filter_map(|(i, m)| {
                    let (p, o) = (m.position, m.orientation);
                    Some((i, m.id.to_bits(), snap::quantize([p.x, p.y, p.z, o.x, o.y, o.z])?))
                })
                .collect();
            all.sort_unstable_by_key(|(_, bits, _)| bits & 0xFFFF_FFFF);
            all
        });
        let fast = peer.lane_ready(udp, now);
        let (every, odd) = if fast { (step, false) } else { (step / 2, step % 2 == 1) };
        let moves: Vec<(u64, snap::Values)> = quantized
            .iter()
            .filter(|(i, ..)| {
                let m = &motion[*i];
                !theirs(m.id) && (m.stop || !odd) && near.is_none_or(|at| nearby(every, m, at, peer.near))
            })
            .map(|(_, bits, q)| (*bits, *q))
            .collect();
        if moves.is_empty() {
            return;
        }
        let clock = clock_json(self.clock);
        if fast {
            let written = peer.snaps.write_quantized(step, clock, &moves, Some(lane::ROOM));
            if written.bodies.len() <= MOTION_DATAGRAMS {
                for body in &written.bodies {
                    peer.send_fast(udp, body, now);
                }
                peer.snaps.sent(written);
                return;
            }
        }
        let written = peer.snaps.write_quantized(step, clock, &moves, None);
        for body in &written.bodies {
            if let Some(packed) = deflate(body) {
                let bytes = packed.len();
                peer.send_encoded(packed.into());
                peer.sent_step(step, bytes);
            }
        }
        peer.snaps.delivered(written);
    }

    fn send_step(&mut self, peer: &mut Peer, line: Option<std::sync::Arc<[u8]>>) {
        if let Some(line) = line {
            let (step, clock) = (self.step, self.clock);
            if let Some(at) = self
                .at
                .get_or_insert_with(|| encode(&json!({ "t": "at", "s": step, "c": clock_json(clock) })))
            {
                peer.send_encoded(at.clone());
            }
            let bytes = line.len();
            peer.send_encoded(line);
            peer.sent_step(self.step, bytes);
        }
    }
}

fn nearby(step: u64, m: &Motion, at: Vec3, near: f32) -> bool {
    let distance = (m.position - at).length();
    let every = if distance <= near {
        1
    } else if distance <= near * 2.0 {
        2
    } else if distance <= near * 4.0 {
        4
    } else {
        8
    };
    m.stop || every == 1 || step.wrapping_add(m.id.to_bits()).is_multiple_of(every)
}

const NEAR_MOVES: f32 = 128.0;
const PHONE_NEAR_MOVES: f32 = 64.0;

/// How many steps apart a streamed player's whole share is looked at again
/// when they have moved, and when they haven't.
const FULL_LOOK: u64 = 6;
const IDLE_LOOK: u64 = 30;

impl Replicator {
    /// A replicator for a game being edited together.
    pub(crate) fn edits() -> Self {
        Self { edits: true, code: Code::Everything, ..Self::default() }
    }

    pub(crate) fn sending(code: Code) -> Self {
        Self { code, ..Self::default() }
    }

    /// What changed since the last call, as operations; updates the record.
    /// Only what the tree logged as touched is looked at, and what it logged
    /// as moved when something was made, moved or destroyed, not every
    /// instance.
    pub(crate) fn delta(&mut self, tree: &InstanceTree) -> Vec<Op> {
        let (epoch, touched) = tree.touched_since(self.touched.1);
        let shape = (tree.game_structure(), tree.len());
        let same = shape == (self.structure, self.size);
        // A game being edited can be put back as it was before (undo),
        // logs and all, so its logs aren't enough when its shape changed.
        let moved = Some(tree.moved_since(self.moved.1))
            .filter(|(epoch, _)| !same && !self.edits && *epoch == self.moved.0);
        let ops = if self.looked && epoch == self.touched.0 && (same || moved.is_some()) {
            let mut ops = Vec::new();
            let gone = moved.map_or_else(Vec::new, |(_, moved)| self.came_and_went(tree, moved, &mut ops));
            let services: &[ClassKind] = if self.edits { ClassKind::SERVICES } else { &SHARED };
            let mut done = HashSet::new();
            let held: Vec<InstanceId> = self.held.drain().collect();
            for &id in touched.iter().chain(&held) {
                let Some(old) = self.sent.get(&id) else { continue };
                if !done.insert(id) || tree.revision(id).is_ok_and(|r| r == old.revision) {
                    continue;
                }
                let Ok(class) = tree.class(id) else { continue };
                let service = services.iter().any(|c| tree.service(*c) == Some(id));
                if let Some(op) = self.update(tree, class, id, service, true) {
                    ops.push(op);
                }
            }
            ops.extend(gone);
            ops
        } else {
            self.delta_within(tree, None)
        };
        self.looked = true;
        self.touched = (tree.touched_epoch(), tree.touched_len());
        self.moved = (tree.moved_epoch(), tree.moved_len());
        (self.structure, self.size) = shape;
        ops
    }

    /// Brings the record up to date with what came, went or changed parents
    /// among `moved`: adds the operations for what is there now to `ops`,
    /// and returns those for what is gone, to go after everything else
    /// (something may have moved out of it first).
    fn came_and_went(&mut self, tree: &InstanceTree, moved: &[InstanceId], ops: &mut Vec<Op>) -> Vec<Op> {
        let mut here = Vec::new();
        let mut gone = Vec::new();
        for &id in moved {
            let known = self.sent.get(&id);
            if known.is_some_and(|old| tree.parent(id).is_ok_and(|p| p == old.parent)) {
                continue;
            }
            if shared_with_guests(tree, id) {
                // Something new is made from its topmost new parent down.
                let (mut top, mut depth, mut at, mut current) = (id, 0, 0, id);
                while let Ok(Some(parent)) = tree.parent(current) {
                    if parent == tree.root() {
                        break;
                    }
                    depth += 1;
                    if !self.sent.contains_key(&parent) {
                        (top, at) = (parent, depth);
                    }
                    current = parent;
                }
                here.push((depth - at, top));
            } else if known.is_some() {
                gone.push(id);
            }
        }
        // From the top down, so that nothing goes into something that is
        // still inside it on the other side.
        here.sort_by_key(|(depth, _)| *depth);
        for (_, id) in here {
            let Ok(class) = tree.class(id) else { continue };
            if self.sent.contains_key(&id) {
                ops.extend(self.update(tree, class, id, false, true));
            } else {
                self.visit(tree, id, false, None, ops, &mut 0);
            }
        }
        let mut out = Vec::new();
        for id in gone {
            for id in std::iter::once(id).chain(tree.descendants(id).unwrap_or_default()) {
                if self.forget(tree, id) {
                    out.push(Op::delete(id));
                }
            }
        }
        out
    }

    fn forget(&mut self, tree: &InstanceTree, id: InstanceId) -> bool {
        self.picture_now(tree, id);
        self.sent.remove(&id).is_some()
    }

    /// Starts a picture of the world as the last [`delta`](Self::delta)
    /// left it (call it right after one), to be written over about `steps`
    /// calls of [`picture_part`](Self::picture_part).
    pub(crate) fn begin_picture(&mut self, tree: &InstanceTree, steps: usize) {
        self.pictures += 1;
        let mut picture = Picture::default();
        let mut stack: Vec<InstanceId> = SHARED.iter().rev().filter_map(|c| tree.service(*c)).collect();
        while let Some(id) = stack.pop() {
            let Some(sent) = self.sent.get(&id) else { continue };
            if sent.voxels != 0
                && let Ok(voxels) = tree.voxels(id)
            {
                picture.cells.insert(id, voxels.encode());
            }
            picture.left.push(id);
            stack.extend(tree.children(id).unwrap_or_default().iter().rev());
        }
        picture.left.reverse();
        picture.share = picture.left.len() / steps.max(1) + 1;
        self.picture = Some(picture);
    }

    pub(crate) fn picturing(&self) -> bool {
        self.picture.is_some()
    }

    /// Writes the next part of the picture. Once it is whole: its lines,
    /// and how many operations they hold.
    pub(crate) fn picture_part(&mut self, tree: &InstanceTree) -> Option<(Vec<Vec<u8>>, usize)> {
        let number = self.pictures;
        let code = self.code;
        let picture = self.picture.as_mut()?;
        let mut written = 0;
        for _ in 0..picture.share {
            let Some(id) = picture.left.pop() else { break };
            let op = match picture.early.remove(&id) {
                Some(op) => op,
                None => self.sent.get_mut(&id).and_then(|sent| {
                    sent.pictured = number;
                    let cells = picture.cells.remove(&id);
                    write_new(&mut self.writer, id, sent, is_shared_service(tree, id), cells.as_deref(), code)
                }),
            };
            if let Some(op) = op {
                written += op.0.len();
                picture.ops.push(op);
                picture.total += 1;
            }
            if written > PICTURE_BYTES {
                break;
            }
        }
        picture.bytes += written;
        let whole = picture.left.is_empty();
        if !picture.ops.is_empty() && (whole || picture.ops.len() >= CHUNK || picture.bytes >= PICTURE_BYTES)
        {
            picture.lines.push(rep_line(&picture.ops, ""));
            picture.ops.clear();
            picture.bytes = 0;
        }
        if !whole {
            return None;
        }
        self.picture.take().map(|p| (p.lines, p.total))
    }

    /// Writes `id` in the picture under way as it was, before it changes.
    fn picture_now(&mut self, tree: &InstanceTree, id: InstanceId) {
        let Some(picture) = &mut self.picture else { return };
        let Some(sent) = self.sent.get_mut(&id).filter(|s| s.pictured != self.pictures) else { return };
        sent.pictured = self.pictures;
        let cells = picture.cells.remove(&id);
        let service = is_shared_service(tree, id);
        let op = write_new(&mut self.writer, id, sent, service, cells.as_deref(), self.code);
        picture.early.insert(id, op);
    }

    /// The moves [`delta`](Self::delta) kept apart this step, and the
    /// operations that put instances that stopped moving where they
    /// stopped. Call once a step, after `delta`.
    pub(crate) fn take_motion(&mut self, clock: f64) -> (Vec<Motion>, Vec<Op>) {
        self.steps += 1;
        let mut motion = std::mem::take(&mut self.motion);
        let steps = self.steps;
        for m in &motion {
            self.moving.insert(m.id, Moving { step: steps, clock, stopped: false });
        }
        let mut stopped = Vec::new();
        let mut still = Vec::new();
        for (id, m) in &mut self.moving {
            if steps - m.step >= SETTLE_STEPS && clock - m.clock >= SETTLE_TIME {
                still.push(*id);
            } else if !m.stopped && steps - m.step >= STOP_STEPS && clock - m.clock >= STOP_TIME {
                m.stopped = true;
                stopped.push(*id);
            }
        }
        let mut settled = Vec::new();
        for (id, last) in
            stopped.into_iter().map(|id| (id, false)).chain(still.into_iter().map(|id| (id, true)))
        {
            if last {
                self.moving.remove(&id);
            }
            let Some(sent) = self.sent.get(&id) else { continue };
            let find = |property| match sent.kept.get(property) {
                Some(PropertyValue::Vec3(v)) => Some(*v),
                _ => None,
            };
            let (Some(position), Some(orientation)) = (find(Property::Position), find(Property::Orientation))
            else {
                continue;
            };
            let stop = Motion {
                id,
                class: sent.kept.class(),
                position,
                orientation,
                shifted: true,
                turned: true,
                stop: true,
            };
            if last {
                settled.extend(motion_op(&mut self.writer, &stop));
            } else {
                motion.push(stop);
            }
        }
        (motion, settled)
    }

    /// How many steps' moves have been taken: the number moves and
    /// operations are stamped with, so a joined computer keeps the newest.
    pub(crate) fn step(&self) -> u64 {
        self.steps
    }

    /// [`delta`](Self::delta) as JSON values.
    pub(crate) fn delta_json(&mut self, tree: &InstanceTree) -> Vec<Json> {
        self.delta(tree).iter().map(Op::json).collect()
    }

    /// Whether this player's computer has more than `most` parts.
    pub(crate) fn holds_over(&self, chunks: &Chunks, most: usize) -> bool {
        self.sent.len() > most
            && self.sent.keys().filter(|id| chunks.role(**id) == Some(Role::Part)).count() > most
    }

    /// [`delta`](Self::delta) for a player whose computer is streamed to:
    /// only the parts of the workspace `focus` says are near enough.
    /// Parts that stop being near are sent as removed (streamed out), and
    /// come back as new ones when near again.
    pub(crate) fn delta_streamed(&mut self, tree: &InstanceTree, focus: &Focus) -> Vec<Op> {
        self.tick += 1;
        let (epoch, touched) = tree.touched_since(self.touched.1);
        let (arranged_epoch, arranged) = tree.arranged_since(self.moved.1);
        let followed = self.wanted.is_some()
            && epoch == self.touched.0
            && arranged_epoch == self.moved.0
            && focus.always == self.always
            && focus.persistent == self.persistent;
        let mut ops = if !followed {
            // A full look finds again what's still held back; without this,
            // a game whose structure changes every step (anything made or
            // destroyed) only ever added to it.
            self.later.clear();
            let (wanted, waiting) =
                focus.wanted(tree, &self.sent, self.wanted.as_ref().map_or(0, HashMap::len));
            self.waiting = waiting;
            self.looked_from.clone_from(&focus.points);
            self.looked_at = self.tick;
            let ops = self.delta_within(tree, Some(&wanted));
            self.wanted = Some(wanted);
            self.always.clone_from(&focus.always);
            self.persistent.clone_from(&focus.persistent);
            ops
        } else {
            let mut ops = Vec::new();
            // Parts that weren't near enough may have come near.
            let come = touched
                .iter()
                .filter(|id| !self.sent.contains_key(*id) && focus.chunks.role(**id) == Some(Role::Part));
            let news: Vec<InstanceId> = arranged.iter().chain(come).copied().collect();
            let gone = self.came_near_and_went(tree, &news, focus, &mut ops);
            let mut ids: Vec<InstanceId> = touched.to_vec();
            ids.extend(self.later.drain());
            ids.extend(self.held.drain());
            let mut done = HashSet::new();
            for id in ids {
                if done.insert(id) {
                    self.changed(tree, id, &mut ops);
                }
            }
            ops.extend(gone);
            if self.waiting || self.due_look(focus) {
                self.look(tree, focus, &mut ops);
            }
            ops
        };
        self.touched = (tree.touched_epoch(), tree.touched_len());
        self.moved = (tree.arranged_epoch(), tree.arranged_len());
        self.looked = false;
        if let Some(terrain) = tree.terrain().filter(|t| self.sent.contains_key(t))
            && let Some(op) = self.terrain_chunks(tree, terrain, focus)
        {
            ops.push(op);
        }
        ops
    }

    /// [`came_and_went`](Self::came_and_went) for a streamed player: what
    /// came goes only when `focus` wants it.
    fn came_near_and_went(
        &mut self,
        tree: &InstanceTree,
        moved: &[InstanceId],
        focus: &Focus,
        ops: &mut Vec<Op>,
    ) -> Vec<Op> {
        let mut wanted = self.wanted.take().unwrap_or_default();
        let mut here = Vec::new();
        let mut gone = Vec::new();
        let mut waiting = Vec::new();
        let mut done = HashSet::new();
        let mut stack = Vec::new();
        for &id in moved {
            let known = self.sent.get(&id);
            if known.is_some_and(|old| tree.parent(id).is_ok_and(|p| p == old.parent)) {
                continue;
            }
            if !shared_with_guests(tree, id) {
                if known.is_some() {
                    gone.push(id);
                }
                continue;
            }
            // What it is in may have become something that goes too.
            let (mut top, mut at) = (id, tree.parent(id).ok().flatten());
            while let Some(above) = at {
                if focus.chunks.role(above) == Some(Role::Plain) && !self.sent.contains_key(&above) {
                    top = above;
                }
                at = tree.parent(above).ok().flatten();
            }
            stack.push(top);
            while let Some(id) = stack.pop() {
                let whole = match focus.chunks.role(id) {
                    None => {
                        if done.insert(id) {
                            here.push((depth(tree, id), id, true));
                            wanted.remove(&id);
                            let _ = tree.visit_descendants(id, |d| _ = wanted.remove(&d));
                        }
                        continue;
                    }
                    Some(Role::Plain) => {
                        if done.insert(id) && !tree.class(id).is_ok_and(unshared) {
                            wanted.insert(id, 1);
                            here.push((depth(tree, id), id, false));
                            stack.extend(tree.children(id).unwrap_or_default());
                        }
                        continue;
                    }
                    Some(Role::Inside) => focus.chunks.whole_of(tree, id),
                    Some(_) => Some(id),
                };
                let Some(whole) = whole.filter(|id| done.insert(*id)) else { continue };
                match focus.turn(tree, whole, &self.sent) {
                    Turn::Now(every) => {
                        Focus::all(tree, whole, every, &mut wanted);
                        here.push((depth(tree, whole), whole, true));
                    }
                    Turn::Waits(distance) => waiting.push((distance, whole)),
                    Turn::Never => gone.push(whole),
                }
            }
        }
        let budget = focus.budget;
        self.waiting |= focus.add_waiting(tree, waiting, budget, &mut wanted, |id| {
            here.push((depth(tree, id), id, true));
        });
        // From the top down, as in `came_and_went`.
        here.sort_by_key(|(depth, ..)| *depth);
        for (_, id, deep) in here {
            let cells = focus.chunks.role(id).is_none();
            self.bring(tree, id, cells, deep, ops);
        }
        let mut out = Vec::new();
        for id in gone {
            for id in std::iter::once(id).chain(tree.descendants(id).unwrap_or_default()) {
                wanted.remove(&id);
                if self.forget(tree, id) {
                    out.push(Op::delete(id));
                }
            }
        }
        self.wanted = Some(wanted);
        out
    }

    /// Adds the operations that make `id` (and what is in it, when `deep`)
    /// what it is now.
    fn bring(&mut self, tree: &InstanceTree, id: InstanceId, cells: bool, deep: bool, ops: &mut Vec<Op>) {
        let Ok(class) = tree.class(id) else { return };
        if unshared(class) || tree.is_destroyed(id).unwrap_or(true) {
            return;
        }
        let (revision, parent) = (tree.revision(id).unwrap_or(0), tree.parent(id).ok().flatten());
        if self.sent.get(&id).is_none_or(|old| old.revision != revision || old.parent != parent) {
            ops.extend(self.update(tree, class, id, false, cells));
        }
        if deep {
            for child in tree.children(id).unwrap_or_default() {
                self.bring(tree, *child, cells, true, ops);
            }
        }
    }

    /// Looks again at what is near enough: adds what came near and takes out
    /// what is too far now. What was sent is up to date already.
    fn look(&mut self, tree: &InstanceTree, focus: &Focus, ops: &mut Vec<Op>) {
        let old = self.wanted.take().unwrap_or_default();
        let (wanted, waiting) = focus.wanted(tree, &self.sent, old.len());
        self.waiting = waiting;
        self.looked_from.clone_from(&focus.points);
        self.looked_at = self.tick;
        let mut new: Vec<(usize, InstanceId)> = wanted
            .keys()
            .filter(|id| !self.sent.contains_key(*id))
            .map(|id| (depth(tree, *id), *id))
            .collect();
        new.sort_unstable_by_key(|(depth, id)| (*depth, id.to_bits()));
        for (_, id) in new {
            // Nothing in a camera goes.
            if tree.parent(id).ok().flatten().is_some_and(|p| self.sent.contains_key(&p)) {
                self.bring(tree, id, false, false, ops);
            }
        }
        for id in old.keys().filter(|id| !wanted.contains_key(*id)) {
            if self.forget(tree, *id) {
                ops.push(Op::delete(*id));
            }
        }
        self.wanted = Some(wanted);
    }

    fn due_look(&self, focus: &Focus) -> bool {
        let since = self.tick - self.looked_at;
        if since < FULL_LOOK {
            return false;
        }
        let near = (focus.radius / 64.0).clamp(2.0, 16.0);
        since >= IDLE_LOOK
            || focus.points.len() != self.looked_from.len()
            || focus.points.iter().zip(&self.looked_from).any(|(a, b)| (*a - *b).length() > near)
    }

    /// The terrain chunks near enough that are new or changed, nearest
    /// first, and those gone or too far now, as air.
    fn terrain_chunks(&mut self, tree: &InstanceTree, terrain: InstanceId, focus: &Focus) -> Option<Op> {
        let voxels = tree.voxels(terrain).ok()?;
        if voxels.version() == self.chunks_version
            && !self.chunks_waiting
            && !self.tick.is_multiple_of(TERRAIN_LOOK)
        {
            return None;
        }
        self.chunks_version = voxels.version();
        let size = playlibre_instance::voxels::CHUNK_STUDS;
        let half = size * 0.75f32.sqrt();
        let distance = |(x, y, z): (i32, i32, i32)| {
            let centre = Vec3::new(x as f32 + 0.5, y as f32 + 0.5, z as f32 + 0.5) * size;
            focus.points.iter().map(|p| (centre - *p).length() - half).fold(f32::INFINITY, f32::min)
        };
        let mut send: Vec<(f32, (i32, i32, i32), u64)> = Vec::new();
        let mut gone = Vec::new();
        for chunk in voxels.chunks() {
            let print = voxels.chunk_fingerprint(chunk);
            let d = distance(chunk);
            match self.chunks.get(&chunk) {
                Some(_) if d > focus.keep => gone.push(chunk),
                Some(old) if *old == print => {}
                Some(_) => send.push((d, chunk, print)),
                None if d <= focus.radius => send.push((d, chunk, print)),
                None => {}
            }
        }
        gone.extend(self.chunks.keys().copied().filter(|c| voxels.chunk_fingerprint(*c) == 0));
        send.sort_by(|a, b| a.0.total_cmp(&b.0));
        self.chunks_waiting = send.len() > TERRAIN_STEP;
        send.truncate(TERRAIN_STEP);
        for chunk in &gone {
            self.chunks.remove(chunk);
        }
        for (_, chunk, print) in &send {
            self.chunks.insert(*chunk, *print);
        }
        if gone.is_empty() && send.is_empty() {
            return None;
        }
        let air = playlibre_instance::voxels::Voxels::new().encode_chunks(gone);
        let near = voxels.encode_chunks(send.into_iter().map(|(_, c, _)| c));
        let text = [air, near].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join(";");
        let w = &mut self.writer;
        w.start("u", terrain);
        place::write_str(w.key("xs"), &text);
        w.finish()
    }

    /// The update for one instance already sent, between full looks.
    fn changed(&mut self, tree: &InstanceTree, id: InstanceId, ops: &mut Vec<Op>) {
        let Some(old) = self.sent.get(&id) else { return };
        let Ok(class) = tree.class(id) else { return };
        if tree.is_destroyed(id).unwrap_or(true) || tree.parent(id).ok().flatten() != old.parent {
            return;
        }
        let every = self.wanted.as_ref().and_then(|w| w.get(&id)).copied().unwrap_or(1);
        if every > 1 && !self.tick.wrapping_add(id.to_bits()).is_multiple_of(every) {
            self.later.insert(id);
            return;
        }
        if tree.revision(id).unwrap_or(0) == old.revision {
            return;
        }
        let service = is_shared_service(tree, id);
        if let Some(op) = self.update(tree, class, id, service, false) {
            ops.push(op);
        }
    }

    fn delta_within(
        &mut self,
        tree: &InstanceTree,
        workspace_filter: Option<&HashMap<InstanceId, u64>>,
    ) -> Vec<Op> {
        let mut ops = Vec::new();
        self.pass += 1;
        let mut seen = 0;
        let services: &[ClassKind] = if self.edits { ClassKind::SERVICES } else { &SHARED };
        let kids = workspace_filter.map(|wanted| {
            let mut kids: HashMap<InstanceId, Vec<InstanceId>> = HashMap::new();
            for id in wanted.keys() {
                if let Ok(Some(parent)) = tree.parent(*id) {
                    kids.entry(parent).or_default().push(*id);
                }
            }
            for list in kids.values_mut() {
                list.sort_unstable_by_key(|id| id.to_bits());
            }
            kids
        });
        for &class in services {
            if let Some(service) = tree.service(class) {
                let filter =
                    if class == ClassKind::Workspace { workspace_filter.zip(kids.as_ref()) } else { None };
                self.visit(tree, service, true, filter, &mut ops, &mut seen);
            }
        }
        if seen != self.sent.len() {
            let pass = self.pass;
            let gone: Vec<InstanceId> =
                self.sent.iter().filter(|(_, s)| s.pass != pass).map(|(id, _)| *id).collect();
            for id in gone {
                self.forget(tree, id);
                ops.push(Op::delete(id));
            }
        }
        ops
    }

    fn visit(
        &mut self,
        tree: &InstanceTree,
        id: InstanceId,
        service: bool,
        filter: Option<Wanted>,
        ops: &mut Vec<Op>,
        seen: &mut usize,
    ) {
        let Ok(class) = tree.class(id) else { return };
        if unshared(class) || tree.is_destroyed(id).unwrap_or(true) {
            return;
        }
        let every = match filter {
            Some((wanted, _)) if !service => match wanted.get(&id) {
                Some(every) => *every,
                None => return,
            },
            _ => 1,
        };
        let revision = tree.revision(id).unwrap_or(0);
        let parent = tree.parent(id).ok().flatten();
        let pass = self.pass;
        let (new, stale) = match self.sent.get_mut(&id) {
            Some(old) => {
                old.pass = pass;
                *seen += 1;
                (false, old.revision != revision || old.parent != parent)
            }
            None => (true, true),
        };
        let due = new || every <= 1 || self.tick.wrapping_add(id.to_bits()).is_multiple_of(every);
        if stale && !due {
            self.later.insert(id);
        } else if stale {
            if let Some(op) = self.update(tree, class, id, service, filter.is_none()) {
                ops.push(op);
            }
            if new && let Some(sent) = self.sent.get_mut(&id) {
                sent.pass = pass;
                *seen += 1;
            }
        }
        let children = tree.children(id).unwrap_or_default();
        match filter {
            Some((wanted, kids)) => {
                let few = kids.get(&id).map_or(&[][..], Vec::as_slice);
                if few.len() * 8 < children.len() {
                    for child in few {
                        self.visit(tree, *child, false, filter, ops, seen);
                    }
                } else {
                    for child in children {
                        if wanted.contains_key(child) {
                            self.visit(tree, *child, false, filter, ops, seen);
                        }
                    }
                }
            }
            None => {
                for child in children {
                    self.visit(tree, *child, false, filter, ops, seen);
                }
            }
        }
    }

    /// The operation that brings what was sent about `id` (nothing, for a
    /// new instance) up to the tree, and the record up to date with it.
    /// Terrain cells that changed go with it when `cells`.
    fn update(
        &mut self,
        tree: &InstanceTree,
        class: ClassKind,
        id: InstanceId,
        service: bool,
        cells: bool,
    ) -> Option<Op> {
        self.picture_now(tree, id);
        let code = self.code;
        let w = &mut self.writer;
        let Some(old) = self.sent.get_mut(&id) else {
            let mut now = snapshot(tree, id)?;
            // Not in a picture begun before it came.
            now.pictured = self.pictures;
            let text = (cells && now.voxels != 0).then(|| tree.voxels(id).map(|v| v.encode()).ok()).flatten();
            let op = write_new(w, id, &now, service, text.as_deref(), code);
            self.sent.insert(id, now);
            return op;
        };
        w.start("u", id);
        old.revision = tree.revision(id).ok()?;
        let still = tree.still_revision(id).ok()?;
        let hold = self.split_motion && limb_waits(tree, id, self.steps + 1);
        let mut held = false;
        let parent = tree.parent(id).ok()?;
        if old.still == still && old.parent == parent {
            let (mut shifted, mut turned) = (false, false);
            let split = self.split_motion;
            old.kept.follow_place(tree, id, |property, now| {
                if hold {
                    held = true;
                    return false;
                }
                if !split {
                    w.prop(class, property, now, code);
                }
                shifted |= property == Property::Position;
                turned |= property == Property::Orientation;
                true
            });
            if held {
                old.revision = 0;
                self.hold(id);
            }
            if self.split_motion && (shifted || turned) {
                self.motion_or_props(tree, class, id, shifted, turned);
            }
            return self.writer.finish();
        }
        old.still = still;
        let name = tree.name(id).ok()?;
        if old.kept.name() != name {
            if !service {
                place::write_str(w.key("n"), name);
            }
            old.kept.set_name(name);
        }
        if old.parent != parent {
            if !service {
                write_parent(w.key("p"), parent);
            }
            old.parent = parent;
        }
        let (mut shifted, mut turned) = (false, false);
        let split = self.split_motion;
        old.kept.follow(tree, id, |property, now| {
            if tree.turned_here(id, property) {
                return false;
            }
            if split && matches!(property, Property::Position | Property::Orientation) {
                if hold {
                    held = true;
                    return false;
                }
                shifted |= property == Property::Position;
                turned |= property == Property::Orientation;
            } else {
                w.prop(class, property, now, code);
            }
            true
        });
        for (property, value) in tree.turned_for_others(id) {
            let value = PropertyValue::Vec3(value);
            if old.kept.get(property) != Some(&value) {
                w.prop(class, property, &value, code);
                old.kept.put(property, value);
            }
        }
        if held {
            old.revision = 0;
            self.hold(id);
        }
        if shifted || turned {
            self.motion_or_props(tree, class, id, shifted, turned);
        }
        let w = &mut self.writer;
        let old = self.sent.get_mut(&id)?;
        if let Some(was) = old.kept.follow_named(tree, id) {
            let now = &old.kept;
            if was.attributes() != now.attributes() {
                write_map_changes(&mut w.a, Some(was.attributes()), now.attributes());
            }
            if was.extras() != now.extras() && !tree.transformed_here(id) {
                write_map_changes(&mut w.e, Some(was.extras()), now.extras());
            }
            if was.tags() != now.tags() {
                let _ = serde_json::to_writer(w.key("g"), now.tags());
            }
        }
        let voxels = tree.voxels(id).ok()?;
        if voxels.version() != old.voxels {
            if cells {
                place::write_str(w.key("x"), &voxels.encode());
            }
            old.voxels = voxels.version();
        }
        w.finish()
    }
}

fn focus_of(t: &InstanceTree, player: InstanceId) -> Option<Vec3> {
    let position_of = |id: InstanceId| -> Option<Vec3> {
        if let Some(at) = t.get_vec3(id, Property::Position) {
            return Some(at);
        }
        let part = t.get_ref(id, Property::PrimaryPart).or_else(|| {
            t.descendants(id).ok()?.into_iter().find(|d| t.class(*d).is_ok_and(ClassKind::is_physical))
        })?;
        t.get_vec3(part, Property::Position)
    };
    t.get_ref(player, Property::ReplicationFocus)
        .and_then(position_of)
        .or_else(|| t.get_ref(player, Property::Character).and_then(position_of))
}

/// How many steps apart a character's limbs' moves go: its root part's
/// go every step.
const LIMB_EVERY: u64 = 3;

/// Whether `id` is a character's limb whose move isn't due at `step`.
fn limb_waits(tree: &InstanceTree, id: InstanceId, step: u64) -> bool {
    let Ok(Some(model)) = tree.parent(id) else { return false };
    if step.wrapping_add(model.to_bits()).is_multiple_of(LIMB_EVERY) {
        return false;
    }
    tree.class(model) == Ok(ClassKind::Model)
        && tree.get_ref(model, Property::PrimaryPart) != Some(id)
        && tree.name(id).is_ok_and(|n| n != "HumanoidRootPart")
        && tree.find_first_child_of_class(model, ClassKind::Humanoid).ok().flatten().is_some()
}

impl Replicator {
    /// Keeps `id`'s move for a later step, and it counted as moving meanwhile.
    fn hold(&mut self, id: InstanceId) {
        self.held.insert(id);
        if let Some(m) = self.moving.get_mut(&id) {
            m.step = self.steps + 1;
        }
    }

    fn motion_or_props(
        &mut self,
        tree: &InstanceTree,
        class: ClassKind,
        id: InstanceId,
        shifted: bool,
        turned: bool,
    ) {
        let position = tree.get_vec3(id, Property::Position);
        let orientation = tree.get_vec3(id, Property::Orientation);
        match (position, orientation) {
            (Some(position), Some(orientation)) => {
                self.motion.push(Motion { id, class, position, orientation, shifted, turned, stop: false });
            }
            // Not something that moves as a whole: as usual, then.
            _ => {
                for property in [Property::Position, Property::Orientation] {
                    if let Some(now) = tree.peek(id, property) {
                        self.writer.prop(class, property, now, self.code);
                    }
                }
            }
        }
    }
}

/// Where a streamed player's computer wants parts, and how far out, as
/// `Workspace.StreamingEnabled` games do it.
#[derive(Debug, Clone)]
pub(crate) struct Focus<'a> {
    /// The places parts are sent around: their `ReplicationFocus` or
    /// character (or the spawn, before it), and any
    /// `RequestStreamAroundAsync` areas.
    pub(crate) points: Vec<Vec3>,
    /// Parts this near are sent: `StreamingTargetRadius`, or further when
    /// the player's computer draws further.
    pub(crate) radius: f32,
    /// `StreamingTargetRadius`: changes this near go most often.
    pub(crate) near: f32,
    /// How far parts already sent may go before they're let go:
    /// `StreamOutBehavior.Opportunistic` lets go of them a little past the
    /// radius; otherwise they stay until the player holds more than
    /// [`HOLD`] parts.
    pub(crate) keep: f32,
    /// Characters, always sent.
    pub(crate) always: HashSet<InstanceId>,
    /// `PersistentPerPlayer` models this player was added to, always sent too.
    pub(crate) persistent: HashSet<InstanceId>,
    /// How many instances not sent yet may go this step, nearest first.
    pub(crate) budget: usize,
    pub(crate) chunks: &'a Chunks,
}

enum Turn {
    /// Now, and its changes this many steps apart.
    Now(u64),
    /// It isn't there yet: in its turn, as near as this.
    Waits(f32),
    Never,
}

impl Focus<'_> {
    /// The workspace's descendants to send, each with how many steps apart
    /// its changes go: every step near, less often further out. Models,
    /// folders and anything not inside a part always go (as
    /// `ModelStreamingMode.Default` and `Nonatomic`); a part goes, with
    /// everything in it, when it's near; an `Atomic` model goes whole when
    /// any of its parts is near; a `Persistent` model, terrain and
    /// characters always go whole.
    /// Also says whether some was left for later.
    pub(crate) fn wanted(
        &self,
        tree: &InstanceTree,
        sent: &HashMap<InstanceId, Sent>,
        size: usize,
    ) -> (HashMap<InstanceId, u64>, bool) {
        let chunks = self.chunks;
        let mut wanted = HashMap::with_capacity(size + size / 8);
        let mut waiting = Vec::new();
        for &id in &chunks.plain {
            wanted.insert(id, 1);
        }
        let mut parts = HashSet::new();
        let kept = !self.keep.is_finite();
        chunks.near(&self.points, if kept { self.radius } else { self.radius.max(self.keep) }, &mut parts);
        let held = sent.keys().copied().filter(|id| kept && chunks.role(*id) == Some(Role::Part));
        let near = parts.into_iter().filter(|id| !kept || !sent.contains_key(id));
        for id in near.chain(held).chain(chunks.whole.iter().copied()) {
            match self.turn(tree, id, sent) {
                Turn::Now(every) => Self::all(tree, id, every, &mut wanted),
                Turn::Waits(distance) => waiting.push((distance, id)),
                Turn::Never => {}
            }
        }
        for &id in &self.persistent {
            if chunks.per_player(tree, id) {
                Self::all(tree, id, self.every(self.nearest_part(tree, id, sent).0), &mut wanted);
            }
        }
        let more = self.add_waiting(tree, waiting, self.budget, &mut wanted, |_| {});
        (wanted, more)
    }

    /// Adds as many of `waiting` as `budget` allows, nearest first, and
    /// says whether some are left.
    fn add_waiting(
        &self,
        tree: &InstanceTree,
        mut waiting: Vec<(f32, InstanceId)>,
        budget: usize,
        wanted: &mut HashMap<InstanceId, u64>,
        mut added: impl FnMut(InstanceId),
    ) -> bool {
        waiting.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.to_bits().cmp(&b.1.to_bits())));
        let mut left = budget;
        for (distance, id) in waiting {
            if left == 0 {
                return true;
            }
            let before = wanted.len();
            Self::all(tree, id, self.every(distance), wanted);
            left = left.saturating_sub(wanted.len() - before);
            added(id);
        }
        false
    }

    /// Whether something that goes whole goes now, in its turn or not at all.
    fn turn(&self, tree: &InstanceTree, id: InstanceId, sent: &HashMap<InstanceId, Sent>) -> Turn {
        let Ok(class) = tree.class(id) else { return Turn::Never };
        if tree.is_destroyed(id).unwrap_or(true) {
            return Turn::Never;
        }
        let near = if self.chunks.role(id) == Some(Role::Part) {
            Some(self.distance(tree, id)).filter(|d| *d <= self.reach(id, sent))
        } else if class == ClassKind::Terrain {
            return Turn::Now(1);
        } else {
            let (nearest, near) = self.nearest_part(tree, id, sent);
            if class != ClassKind::Model
                || self.always.contains(&id)
                || tree.get_enum(id, Property::ModelStreamingMode)
                    != Some(playlibre_instance::EnumValue::ModelStreamingMode(ModelStreamingMode::Atomic))
            {
                return Turn::Now(self.every(nearest));
            }
            Some(near).filter(|d| d.is_finite())
        };
        if let Some(model) = self.persistent_over(tree, id) {
            return Turn::Now(self.every(self.nearest_part(tree, model, sent).0));
        }
        match near {
            Some(d) if sent.contains_key(&id) => Turn::Now(self.every(d)),
            Some(d) => Turn::Waits(d),
            None => Turn::Never,
        }
    }

    /// The model given to this player with everything in it that `id` is in.
    fn persistent_over(&self, tree: &InstanceTree, id: InstanceId) -> Option<InstanceId> {
        if self.persistent.is_empty() {
            return None;
        }
        std::iter::successors(tree.parent(id).ok().flatten(), |id| tree.parent(*id).ok().flatten())
            .find(|id| self.persistent.contains(id) && self.chunks.per_player(tree, *id))
    }

    /// How many steps apart changes go to something this far away.
    fn every(&self, distance: f32) -> u64 {
        if distance <= self.near * 0.25 {
            1
        } else if distance <= self.near * 0.6 {
            3
        } else if distance <= self.near {
            8
        } else if distance <= self.radius {
            20
        } else {
            30
        }
    }

    fn distance(&self, tree: &InstanceTree, part: InstanceId) -> f32 {
        let (Some(at), size) = (
            tree.get_vec3(part, Property::Position),
            tree.get_vec3(part, Property::Size).unwrap_or_default(),
        ) else {
            return 0.0;
        };
        let half = size.length() * 0.5;
        self.points.iter().map(|p| (at - *p).length() - half).fold(f32::INFINITY, f32::min)
    }

    fn reach(&self, id: InstanceId, sent: &HashMap<InstanceId, Sent>) -> f32 {
        if sent.contains_key(&id) { self.keep } else { self.radius }
    }

    fn all(tree: &InstanceTree, id: InstanceId, every: u64, wanted: &mut HashMap<InstanceId, u64>) {
        wanted.insert(id, every);
        for child in tree.children(id).unwrap_or_default() {
            Self::all(tree, *child, every, wanted);
        }
    }

    /// How near the nearest part in a model is, and how near one that may
    /// be sent is.
    fn nearest_part(
        &self,
        tree: &InstanceTree,
        id: InstanceId,
        sent: &HashMap<InstanceId, Sent>,
    ) -> (f32, f32) {
        let mut nearest = (f32::INFINITY, f32::INFINITY);
        for &child in tree.children(id).unwrap_or_default() {
            let (d, ok) = if tree.class(child).is_ok_and(ClassKind::is_physical) {
                let d = self.distance(tree, child);
                (d, if d <= self.reach(child, sent) { d } else { f32::INFINITY })
            } else {
                (f32::INFINITY, f32::INFINITY)
            };
            let inner = self.nearest_part(tree, child, sent);
            nearest = (nearest.0.min(d).min(inner.0), nearest.1.min(ok).min(inner.1));
        }
        nearest
    }
}

impl Joined {
    fn send_now(&mut self) {
        self.conn.flush();
        if std::mem::take(&mut self.called) && self.conn.is_local() {
            *CALLED.lock().unwrap_or_else(PoisonError::into_inner) = true;
            CALL.notify_all();
        }
    }

    pub(crate) fn local(&self, bits: u64) -> Option<InstanceId> {
        self.ids.get(&bits).copied()
    }

    /// Our id for one of the host's in a message.
    fn local_of(&self, json: &Json) -> Option<InstanceId> {
        json.as_u64().and_then(|b| self.local(b))
    }

    /// Applies the host's operations to our tree.
    fn apply(&mut self, tree: &mut InstanceTree, ops: &[InOp]) {
        let mut links: Vec<(InstanceId, Property, Option<u64>)> = Vec::new();
        let mut made = Vec::new();
        for op in ops {
            let (host, name, parent) = match &op.kind {
                Kind::Create { host, class, name, parent } if !self.ids.contains_key(host) => {
                    if tree.held() >= playlibre_instance::MOST_INSTANCES {
                        continue;
                    }
                    let Ok(id) = tree.create(*class, name.as_str()) else { continue };
                    self.ids.insert(*host, id);
                    self.back.insert(id, *host);
                    if self.links.wants(*host) {
                        made.push(*host);
                    }
                    Self::fields(tree, id, op, false, &mut links);
                    self.note_links(id, op);
                    let _ = tree.set_parent(id, parent.and_then(|p| self.local(p)));
                    continue;
                }
                Kind::Create { host, name, parent, .. } => (*host, Some(name), Some(*parent)),
                Kind::Update { host, name, parent } => (*host, name.as_ref(), *parent),
                Kind::Delete(host) => {
                    if let Some(id) = self.ids.remove(host) {
                        self.back.remove(&id);
                        self.motion_at.remove(&id);
                        self.links.forget(id);
                        let _ = tree.destroy(id);
                    }
                    continue;
                }
                Kind::Broken => continue,
            };
            let Some(id) = self.local(host) else { continue };
            self.note_links(id, op);
            let update = matches!(op.kind, Kind::Update { .. });
            if update
                && op.extras.iter().any(|(name, value)| {
                    name == playlibre_script::names::sound::PLAYED
                        && matches!(value, Some(PropertyValue::Number(at)) if *at > 0.0)
                })
            {
                self.played.push(id);
            }
            if let Some(name) = name {
                let _ = tree.set_name(id, name);
            }
            // While we move our character, its parts are where we say.
            let carried = self.carries(tree, id);
            let ours = carried || self.drives.contains(&id);
            // A newer move already came by datagram: this one is out of date.
            let moves = op.moves();
            let stale = moves && self.motion_at.get(&id).is_some_and(|at| *at > self.stream_step);
            if moves && !stale {
                self.motion_at.insert(id, self.stream_step);
            }
            if ours || stale {
                let steered = self.riding == Some(id);
                Self::fields_but(tree, id, op, &mut links, |p| {
                    matches!(p, Property::Position | Property::Orientation) || steered && is_control(p)
                });
                if carried && !stale && moves {
                    let was = self.heard.get(&id).map(|h| h.1).or_else(|| tree.pose(id)).unwrap_or_default();
                    let at = op.vec3(Property::Position).unwrap_or(was.0);
                    let turn = op.vec3(Property::Orientation).unwrap_or(was.1);
                    self.heard.insert(id, (self.stream_step, (at, turn)));
                }
            } else {
                let at = op.moves().then(|| {
                    Some((tree.get_vec3(id, Property::Position)?, tree.get_vec3(id, Property::Orientation)?))
                });
                let at = at.flatten();
                Self::fields(tree, id, op, at.is_some(), &mut links);
                if let Some((from, turn)) = at {
                    // What the operation leaves out stays where the host
                    // last said (not where it's drawn on the way there).
                    let (was, was_turned) = self
                        .glide
                        .get(&id)
                        .and_then(|t| t.newest())
                        .map_or((from, turn), |n| (n.position, n.orientation));
                    let to = op.vec3(Property::Position).unwrap_or(was);
                    let to_turn = op.vec3(Property::Orientation).unwrap_or(was_turned);
                    let stamp = self.stamp(self.stream_clock);
                    self.glide_to(tree, id, (from, turn), (to, to_turn), stamp);
                }
            }
            if let Some(parent) = parent {
                let _ = tree.set_parent(id, parent.and_then(|p| self.local(p)));
            }
        }
        // Links last: they may point at instances made later in the batch.
        for (id, property, target) in links {
            self.links.say(id, property, target);
            let local = target.and_then(|t| self.local(t));
            let _ = tree.set(id, property, PropertyValue::Ref(local));
        }
        for id in &self.played {
            if tree.class(*id) == Ok(ClassKind::Sound) {
                let _ = tree.set(*id, Property::Playing, PropertyValue::Bool(true));
            }
        }
        self.link_sounds(tree);
        // What came now may be what earlier links point at: a seat's
        // occupant whose character wasn't in the world yet, or a weld's
        // part that hadn't streamed in or had been away.
        for host in made {
            let Some(target) = self.local(host) else { continue };
            for (id, property) in self.links.to(host) {
                // Anything else there now, a script here put.
                let free = tree.get_ref(id, property).is_none_or(|t| tree.is_destroyed(t).unwrap_or(true));
                if free && tree.exists(id) {
                    let _ = tree.set(id, property, PropertyValue::Ref(Some(target)));
                }
            }
        }
    }

    fn note_links(&mut self, id: InstanceId, op: &InOp) {
        for (name, value) in &op.extras {
            if SOUND_LINKS.contains(&name.as_str()) {
                self.unlinked.retain(|(i, n, _)| (i, n) != (&id, name));
            }
            if let Some(target) = link_from(name, value) {
                self.unlinked.push((id, name.clone(), target));
            }
        }
    }

    fn link_sounds(&mut self, tree: &mut InstanceTree) {
        for (id, name, target) in std::mem::take(&mut self.unlinked) {
            match self.local(target) {
                Some(local) => {
                    let _ = tree.set_extra(id, &name, Some(PropertyValue::Ref(Some(local))));
                }
                None if tree.exists(id) => self.unlinked.push((id, name, target)),
                None => {}
            }
        }
    }

    /// Sets an operation's properties, attributes, cells and tags on `id`
    /// (but not where it is, when `placed` by us); links go in `links`.
    fn fields(
        tree: &mut InstanceTree,
        id: InstanceId,
        op: &InOp,
        placed: bool,
        links: &mut Vec<(InstanceId, Property, Option<u64>)>,
    ) {
        Self::fields_but(tree, id, op, links, |p| {
            placed && matches!(p, Property::Position | Property::Orientation)
        });
    }

    fn fields_but(
        tree: &mut InstanceTree,
        id: InstanceId,
        op: &InOp,
        links: &mut Vec<(InstanceId, Property, Option<u64>)>,
        skip: impl Fn(Property) -> bool,
    ) {
        for (property, field) in &op.props {
            if skip(*property) {
                continue;
            }
            match field {
                Field::Link(to) => links.push((id, *property, *to)),
                Field::Value(value) => {
                    let _ = tree.set(id, *property, value.clone());
                }
            }
        }
        for (name, value) in &op.attributes {
            let _ = tree.set_attribute(id, name, value.clone());
        }
        for (name, value) in &op.extras {
            if link_from(name, value).is_none() {
                let _ = tree.set_extra(id, name, value.clone());
            }
        }
        if let Some(text) = &op.voxels {
            let _ = tree.edit_voxels(id, |v| *v = playlibre_instance::voxels::Voxels::decode(text));
        }
        if let Some(text) = &op.voxel_patch {
            let _ = tree.edit_voxels(id, |v| v.patch(text));
        }
        if let Some(want) = &op.tags {
            let have: Vec<String> = tree.tags(id).map(|t| t.to_vec()).unwrap_or_default();
            for tag in have.iter().filter(|t| !want.contains(t)) {
                let _ = tree.remove_tag(id, tag);
            }
            for tag in want {
                let _ = tree.add_tag(id, tag);
            }
        }
    }

    /// The host moment a move stamped `clock` was made at; a move from a
    /// host that doesn't stamp them counts as made when it came.
    fn stamp(&mut self, clock: Option<f64>) -> f64 {
        match clock.filter(|c| c.is_finite()) {
            Some(clock) => clock,
            None => {
                let now = host_clock();
                self.timeline.heard(now, now);
                now
            }
        }
    }

    /// Adds the host's move of `id` to `to` (made at host moment `stamp`)
    /// to the ones it is drawn between; `id` is drawn at `from` now. A
    /// part put further than [`GLIDE_JUMP`] away jumps there, and so does
    /// an anchored part of no character that wasn't moving: scripts here
    /// read where the host put it, not a point on the way.
    fn glide_to(
        &mut self,
        tree: &mut InstanceTree,
        id: InstanceId,
        from: (Vec3, Vec3),
        to: (Vec3, Vec3),
        stamp: f64,
    ) {
        use crate::smooth::{Snap, Track};
        let snap = Snap { at: stamp, position: to.0, orientation: to.1 };
        let near = |p: Vec3| (to.0 - p).length() < GLIDE_JUMP;
        match self.glide.get_mut(&id) {
            Some(track) if track.newest().is_none_or(|n| near(n.position)) => track.push(snap),
            _ if near(from.0)
                && (tree.get_bool(id, Property::Anchored) != Some(true) || in_body(tree, id)) =>
            {
                let track = Track::starting(self.timeline.shown(), from.0, from.1, snap);
                self.glide.insert(id, track);
            }
            _ => {
                let _ = tree.set_pose(id, to.0, to.1);
                self.glide.insert(id, Track::at(snap));
            }
        }
    }

    /// The moves in an `mo` datagram: each newer than the last one taken
    /// in for its instance glides it there.
    /// Notes when an `mo` message stamped `clock` came; returns the host
    /// moment its moves were made at.
    fn heard_move(&mut self, clock: Option<f64>) -> f64 {
        match clock.filter(|c| c.is_finite()) {
            Some(clock) => {
                self.timeline.heard(clock, host_clock());
                clock
            }
            None => self.stamp(None),
        }
    }

    /// A snapshot of moves (see [`snap`]): the step it was written at.
    fn take_moves(&mut self, tree: &mut InstanceTree, body: &[u8], fast: bool) -> Option<u64> {
        let snapshot = self.bases.read(body)?;
        if fast && snapshot.whole {
            self.acks.push(snapshot.seq);
        }
        let stamp = self.heard_move(Some(snapshot.clock));
        for (bits, v) in snapshot.moves {
            self.take_move(tree, snapshot.step, stamp, bits, v);
        }
        Some(snapshot.step)
    }

    /// Whether to ask the host now what its clock reads (then it counts as
    /// asked).
    fn clock_ask_due(&mut self, now: Instant) -> bool {
        let (asks, last) = self.clock_asks;
        let every = if asks < CLOCK_ASKS { CLOCK_ASK_FIRST } else { CLOCK_ASK_EVERY };
        let due = last.is_none_or(|at| now.saturating_duration_since(at) >= every);
        if due {
            self.clock_asks = (asks.saturating_add(1), Some(now));
        }
        due
    }

    fn send_acks(&mut self, now: Instant) {
        if self.acks.is_empty()
            || self.acks.len() < ACKS_AT_ONCE
                && self.acked_at.is_some_and(|at| now.saturating_duration_since(at) < ACKS_EVERY)
        {
            return;
        }
        self.acked_at = Some(now);
        for body in snap::acks(&std::mem::take(&mut self.acks), lane::ROOM) {
            self.send_fast_bytes(&body, now);
        }
    }

    /// One move from an `mo` datagram: the host's instance `bits` was at
    /// position `v[..3]` and orientation `v[3..]` on `step`, at host
    /// moment `stamp`.
    fn take_move(&mut self, tree: &mut InstanceTree, step: u64, stamp: f64, bits: u64, v: [f32; 6]) {
        let Some(id) = self.local(bits) else { return };
        if !v.iter().all(|v| v.is_finite()) || self.motion_at.get(&id).is_some_and(|at| *at >= step) {
            return;
        }
        if self.carries(tree, id) {
            let at = (Vec3::new(v[0], v[1], v[2]), Vec3::new(v[3], v[4], v[5]));
            self.motion_at.insert(id, step);
            self.heard.insert(id, (step, at));
            return;
        }
        if self.drives.contains(&id) {
            return;
        }
        let Some((from, turn)) = tree.pose(id) else {
            return;
        };
        self.motion_at.insert(id, step);
        let to = (Vec3::new(v[0], v[1], v[2]), Vec3::new(v[3], v[4], v[5]));
        self.glide_to(tree, id, (from, turn), to, stamp);
    }

    fn take_own(
        &mut self,
        tree: &mut InstanceTree,
        physics: &mut crate::physics::Physics,
        welds: &mut crate::weld::Welds,
        message: &Json,
    ) {
        let rows = |key: &str| -> Vec<(u64, Vec<f32>)> {
            message
                .get(key)
                .and_then(Json::as_array)
                .into_iter()
                .flatten()
                .filter_map(|r| {
                    let r = r.as_array()?;
                    let bits = r.first()?.as_u64()?;
                    let v: Vec<f32> = r[1..]
                        .iter()
                        .filter_map(Json::as_f64)
                        .map(|x| x as f32)
                        .filter(|x| x.is_finite())
                        .collect();
                    Some((bits, v))
                })
                .collect()
        };
        for (bits, v) in rows("drop") {
            self.owned.remove(&bits);
            let Some(id) = self.local(bits) else { continue };
            self.sent_parts.remove(&id);
            self.drives.remove(&id);
            let carried = welds.let_go(id);
            let to = <[f32; 6]>::try_from(v).ok().map(pose_from);
            let stamp = self.stamp(self.timeline.newest());
            for (part, offset) in carried.into_iter().chain([(id, CFrame::default())]) {
                self.drives.remove(&part);
                self.glide.remove(&part);
                if let (Some((p, o)), Some(from)) = (to, tree.pose(part)) {
                    let at = CFrame::new(p, Rotation::from_orientation(o)) * offset;
                    let to = if part == id { (p, o) } else { (at.pos, at.rot.to_orientation()) };
                    self.glide_to(tree, part, from, to, stamp);
                }
            }
        }
        type Parts = Option<Vec<(InstanceId, CFrame)>>;
        let mut with: HashMap<u64, (u64, Parts)> = HashMap::new();
        for row in message.get("with").and_then(Json::as_array).into_iter().flatten() {
            let Some([unit, root, parts @ ..]) = row.as_array().map(Vec::as_slice) else { continue };
            let (Some(unit), Some(root)) = (unit.as_u64(), root.as_u64()) else { continue };
            let parts = parts
                .iter()
                .map(|p| {
                    let p = p.as_array()?;
                    let id = self.local_of(p.first()?)?;
                    let v: Vec<f32> = p[1..].iter().filter_map(Json::as_f64).map(|x| x as f32).collect();
                    let (p, o) = pose_from(v.try_into().ok()?);
                    Some((id, CFrame::new(p, Rotation::from_orientation(o))))
                })
                .collect();
            with.insert(root, (unit, parts));
        }
        let missing: HashSet<u64> = with
            .iter()
            .filter(|(root, (_, parts))| parts.is_none() || self.local(**root).is_none())
            .map(|(_, (unit, _))| *unit)
            .collect();
        self.refused.extend(&missing);
        for (bits, v) in rows("add") {
            let (unit, parts) = with.remove(&bits).unwrap_or((bits, None));
            if missing.contains(&unit) {
                continue;
            }
            let Some(id) = self.local(bits) else {
                self.refused.push(bits);
                continue;
            };
            let Ok(v) = <[f32; 12]>::try_from(v) else { continue };
            self.owned.insert(bits);
            let parts = parts.unwrap_or_default();
            for part in parts.iter().map(|(p, _)| *p).chain([id]) {
                self.glide.remove(&part);
                self.drives.insert(part);
            }
            let _ = tree.set(id, Property::Position, PropertyValue::Vec3(Vec3::new(v[0], v[1], v[2])));
            let _ = tree.set(id, Property::Orientation, PropertyValue::Vec3(Vec3::new(v[3], v[4], v[5])));
            welds.take_on(id, &parts);
            welds.put_on(tree, id);
            physics.set_velocity(id, Vec3::new(v[6], v[7], v[8]));
            physics.set_angular_velocity(id, Vec3::new(v[9], v[10], v[11]));
        }
        for (bits, v) in rows("push") {
            let (Some(id), &[set, x, y, z, ax, ay, az, spin, wx, wy, wz]) = (self.local(bits), v.as_slice())
            else {
                continue;
            };
            if !self.owned.contains(&bits) {
                continue;
            }
            let push = crate::own::Push {
                set: (set != 0.0).then_some(Vec3::new(x, y, z)),
                add: Vec3::new(ax, ay, az),
                spin: (spin != 0.0).then_some(Vec3::new(wx, wy, wz)),
            };
            physics.set_velocity(id, push.on(physics.velocity(id)));
            if let Some(spin) = push.spin {
                physics.set_angular_velocity(id, spin);
            }
        }
    }

    /// Whether `id` is our own character's, or goes along with it, while we move it.
    fn carries(&self, tree: &InstanceTree, id: InstanceId) -> bool {
        (self.owning || self.riding.is_some())
            && (self.along.contains(&id)
                || self.own_model.is_some_and(|m| id == m || tree.is_descendant_of(id, m).unwrap_or(false)))
    }

    /// Our character carries the parts in `now` from here on; the others go
    /// back to where the host has them.
    fn take_along(&mut self, tree: &mut InstanceTree, now: &[InstanceId]) {
        if self.along.len() == now.len() && now.iter().all(|id| self.along.contains(id)) {
            return;
        }
        let was = std::mem::replace(&mut self.along, now.iter().copied().collect());
        for id in now {
            self.glide.remove(id);
        }
        for id in was {
            if !self.along.contains(&id)
                && let (Some((_, to)), Some(from)) = (self.heard.remove(&id), tree.pose(id))
            {
                let stamp = self.stamp(self.timeline.newest());
                self.glide_to(tree, id, from, to, stamp);
            }
        }
    }

    fn owned_parts(&self) -> HashSet<InstanceId> {
        self.owned.iter().filter_map(|b| self.local(*b)).collect()
    }

    fn report_parts(&mut self, tree: &InstanceTree, physics: &crate::physics::Physics, now: Instant) {
        if !self.refused.is_empty() {
            let refused = std::mem::take(&mut self.refused);
            self.conn.send(&json!({ "t": "unown", "p": refused }));
        }
        if self.owned.is_empty() {
            self.sent_parts.clear();
            return;
        }
        let fast = self.fast_up(now);
        let every = if self.riding.is_some() && fast { DRIVEN_EVERY } else { PARTS_EVERY };
        if self.parts_at.is_some_and(|at| now.saturating_duration_since(at) < every)
            || !fast && self.conn.unsent_len() >= 2048
        {
            return;
        }
        self.parts_at = Some(now);
        let full = self.parts_full_at.is_none_or(|at| now.saturating_duration_since(at) >= PARTS_FULL_EVERY);
        if full {
            self.parts_full_at = Some(now);
        }
        let mut rows = Vec::new();
        let owned: Vec<u64> = self.owned.iter().copied().collect();
        for bits in owned {
            let Some(id) = self.local(bits) else {
                self.refused.push(bits);
                self.owned.remove(&bits);
                continue;
            };
            let (Some(p), Some(o)) =
                (tree.get_vec3(id, Property::Position), tree.get_vec3(id, Property::Orientation))
            else {
                continue;
            };
            let (v, w) = (physics.velocity(id), physics.angular_velocity(id));
            let row = [p.x, p.y, p.z, o.x, o.y, o.z, v.x, v.y, v.z, w.x, w.y, w.z];
            let same = self
                .sent_parts
                .get(&id)
                .is_some_and(|was| was.iter().zip(&row).all(|(a, b)| (a - b).abs() < 1e-3));
            if same && !full {
                continue;
            }
            self.sent_parts.insert(id, row);
            rows.push((bits, row));
        }
        if fast {
            let mut n = self.part_moves;
            let bodies = snap::write_parts(&rows, lane::ROOM, || {
                n += 1;
                n
            });
            self.part_moves = n;
            if bodies.iter().all(|(body, _)| self.send_fast_bytes(body, now)) {
                return;
            }
        }
        for chunk in rows.chunks(PARTS_PER_MESSAGE) {
            self.part_moves += 1;
            let p: Vec<Json> = chunk
                .iter()
                .map(|(bits, row)| {
                    Json::Array(std::iter::once(json!(bits)).chain(row.iter().map(|x| short(*x))).collect())
                })
                .collect();
            self.conn.send(&json!({ "t": "pm", "n": self.part_moves, "p": p }));
        }
    }

    /// Sends `message` on the datagram lane; `false` when it has to go
    /// over the connection instead.
    fn fast_up(&self, now: Instant) -> bool {
        self.udp.is_some() && self.conn.lane.as_ref().is_some_and(|l| l.up(now))
    }

    /// Whether a move may go over the connection now: a slow upload
    /// otherwise piles moves up ahead of everything else sent.
    fn move_due(&self) -> bool {
        (!self.moves_heard || self.moves_on_way.len() < MOVES_ON_WAY) && self.conn.unsent_len() < 2048
    }

    fn sent_move(&mut self, now: Instant, row: [f32; 8]) {
        self.last_move = Some((now, row));
        if self.moves_on_way.len() >= MOVES_ON_WAY * 4 {
            self.moves_on_way.pop_front();
        }
        self.moves_on_way.push_back(self.moves);
    }

    fn send_fast(&mut self, message: &Json, now: Instant) -> bool {
        serde_json::to_vec(message).is_ok_and(|body| self.send_fast_bytes(&body, now))
    }

    fn send_fast_bytes(&mut self, body: &[u8], now: Instant) -> bool {
        let (Some(udp), Some(lane)) = (&self.udp, self.conn.lane.as_mut()) else { return false };
        if !lane.up(now) {
            return false;
        }
        let Some(datagram) = lane.seal(body, now) else { return false };
        // A datagram the system has no room for is lost, as any may be.
        let _ = udp.send(&datagram);
        true
    }

    /// What came on the datagram lane since last time.
    fn receive_fast(&mut self, now: Instant) -> Vec<Vec<u8>> {
        let mut messages = Vec::new();
        let (Some(udp), Some(lane)) = (&self.udp, self.conn.lane.as_mut()) else { return messages };
        let mut buf = [0u8; 2048];
        for _ in 0..MOST_DATAGRAMS_IN {
            match udp.recv(&mut buf) {
                Ok(n) => {
                    if let Some((body, _)) = lane.open(&buf[..n], now) {
                        messages.push(body);
                    }
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                // Such as word that a datagram found nobody listening.
                Err(_) => {}
            }
        }
        // Say hello now and then, so the host knows the lane works.
        if lane.due_hello(now)
            && let Some(datagram) = lane.seal(br#"{"t":"hi"}"#, now)
        {
            let _ = udp.send(&datagram);
        }
        messages
    }

    /// Puts each part the host moves where it was a moment ago on the
    /// host (see [`crate::smooth`]).
    fn glide(&mut self, tree: &mut InstanceTree) {
        if self.glide.is_empty() {
            return;
        }
        let Some(moment) = self.timeline.advance(frame_clock()) else { return };
        let delay = self.timeline.delay();
        let mut moved = Vec::new();
        let (eye, frame) = (self.eye, self.clock.frames);
        let mut bands: HashMap<InstanceId, (u64, u64)> = HashMap::new();
        self.glide.retain(|id, track| {
            let Some((at, turn)) = tree.pose(*id) else {
                return false;
            };
            if let Some(eye) = eye {
                let up = tree.parent(*id).ok().flatten().unwrap_or(*id);
                let (key, every) = *bands.entry(up).or_insert_with(|| (up.to_bits(), eye.every(at, 4.0)));
                if !crate::thin::due(frame, key, every) {
                    return true;
                }
            }
            // A script here moved it since: it's the script's until the
            // host moves it again.
            if track.drawn.is_some_and(|drawn| drawn != (at, turn)) {
                return false;
            }
            let Some((pos, orientation, forget)) = track.sample(moment, delay) else { return false };
            track.before = track.drawn;
            if (pos, orientation) != (at, turn) || track.drawn.is_none() {
                let _ = tree.set_pose(*id, pos, orientation);
                // As the tree keeps it (it may round).
                track.drawn = tree.pose(*id);
                moved.push(*id);
            }
            !forget
        });
        // The bodies whose parts moved: their eyes and hats go along.
        let mut models = HashSet::new();
        for id in moved {
            let mut up = tree.parent(id).ok().flatten();
            if up.is_some_and(|p| tree.class(p) == Ok(ClassKind::Accessory)) {
                up = up.and_then(|p| tree.parent(p).ok().flatten());
            }
            models.extend(up);
        }
        for model in models {
            crate::character::put_on_head(tree, model);
        }
    }

    /// Rewrites instances in script values from the host's ids to ours.
    fn to_local(&self, json: &mut Json) {
        map_instances(json, &mut |id| self.local(id.to_bits()));
    }

    /// Rewrites instances in script values from our ids to the host's.
    fn to_host(&self, json: &mut Json) {
        map_instances(json, &mut |id| self.back.get(&id).map(|b| InstanceId::from_bits(*b)));
    }
}

/// Whether `id` is in a model with a humanoid.
pub(crate) fn in_body(tree: &InstanceTree, id: InstanceId) -> bool {
    let mut up = tree.parent(id).ok().flatten();
    while let Some(model) = up.filter(|m| tree.class(*m).is_ok_and(|c| c.is_a(ClassKind::Model))) {
        if tree.find_first_child_of_class(model, ClassKind::Humanoid).ok().flatten().is_some() {
            return true;
        }
        up = tree.parent(model).ok().flatten();
    }
    false
}

/// Sets the name-less fields of an operation (properties, attributes, cells
/// and tags) on `id`. Links to other instances are left in `links`, each
/// with the target as sent (`null` for none), to be set once every instance
/// in the batch exists.
pub(crate) fn set_fields(
    tree: &mut InstanceTree,
    id: InstanceId,
    op: &Json,
    links: &mut Vec<(InstanceId, Property, Json)>,
) {
    if let Some(props) = op.get("v").and_then(Json::as_object) {
        for (file_name, value) in props {
            let Some(property) = Property::from_file_name(file_name) else { continue };
            if property.expected_kind() == "ref" {
                links.push((id, property, value.get("$i").cloned().unwrap_or(Json::Null)));
            } else if let Some(value) = place::value_from_json(property, value) {
                let _ = tree.set(id, property, value);
            }
        }
    }
    if let Some(attributes) = op.get("a").and_then(Json::as_object) {
        for (name, value) in attributes {
            let _ = tree.set_attribute(id, name, place::attribute_from_json(value));
        }
    }
    if let Some(extras) = op.get("e").and_then(Json::as_object) {
        for (name, value) in extras {
            let _ = tree.set_extra(id, name, place::attribute_from_json(value));
        }
    }
    if let Some(text) = op.get("x").and_then(Json::as_str) {
        let _ = tree.edit_voxels(id, |v| *v = playlibre_instance::voxels::Voxels::decode(text));
    }
    if let Some(text) = op.get("xs").and_then(Json::as_str) {
        let _ = tree.edit_voxels(id, |v| v.patch(text));
    }
    if let Some(tags) = op.get("g").and_then(Json::as_array) {
        let want: Vec<&str> = tags.iter().filter_map(Json::as_str).collect();
        let have: Vec<String> = tree.tags(id).map(|t| t.to_vec()).unwrap_or_default();
        for tag in have.iter().filter(|t| !want.contains(&t.as_str())) {
            let _ = tree.remove_tag(id, tag);
        }
        for tag in want {
            let _ = tree.add_tag(id, tag);
        }
    }
}

fn move_message(m: &snap::Move) -> Json {
    json!({
        "t": "move",
        "part": m.part,
        "at": m.at,
        "m": m.model,
        "seq": m.seq,
        "n": m.n,
        "w": m.warps,
        "pos": m.pos,
        "yaw": m.yaw,
        "vel": m.vel,
        "on": m.on,
        "warp": false,
    })
}

fn move_json(input: CharacterInput) -> Json {
    json!({
        "t": "input",
        "move": [input.move_dir.x, input.move_dir.z],
        "jump": input.jump,
        "throttle": input.throttle,
        "steer": input.steer,
    })
}

/// A number as a message carries it, to a thousandth.
fn short(x: f32) -> Json {
    json!((f64::from(x) * 1000.0).round() / 1000.0)
}

fn exact(x: f32) -> Json {
    json!(x.to_string().parse::<f64>().unwrap_or(f64::from(x)))
}

fn pose_from(v: [f32; 6]) -> (Vec3, Vec3) {
    (Vec3::new(v[0], v[1], v[2]), Vec3::new(v[3], v[4], v[5]))
}

fn is_control(p: Property) -> bool {
    matches!(p, Property::ThrottleFloat | Property::SteerFloat | Property::Throttle | Property::Steer)
}

/// Whether a wall stands between two places a vehicle went.
fn wall_across(tree: &InstanceTree, physics: &crate::physics::Physics, from: Vec3, to: Vec3) -> bool {
    let step = to - from;
    let length = step.length();
    if length < 0.25 {
        return false;
    }
    let solid = |part: InstanceId| {
        tree.class(part).is_ok_and(|c| c != ClassKind::Terrain)
            && tree.get_bool(part, Property::CanCollide) != Some(false)
            && tree.get_bool(part, Property::Anchored) == Some(true)
    };
    [0.0, 1.5, 4.0].iter().all(|up| {
        let start = Vec3::new(from.x, from.y + up, from.z);
        physics.raycast(tree, start, step, solid).is_some_and(|hit| hit.distance < length - 0.1)
    })
}

/// How far a vehicle went. Falling is free.
fn travelled(from: Vec3, to: Vec3) -> f32 {
    let d = Vec3::new(to.x - from.x, 0.0, to.z - from.z).length() + (to.y - from.y).max(0.0);
    if d.is_finite() { d } else { f32::INFINITY }
}

fn vec3_from(json: Option<&Json>) -> Option<Vec3> {
    let items = json?.as_array().filter(|a| a.len() == 3)?;
    let f = |i: usize| items[i].as_f64().map(|v| v as f32).filter(|v| v.is_finite());
    Some(Vec3::new(f(0)?, f(1)?, f(2)?))
}

fn input_from(message: &Json) -> CharacterInput {
    let f = |v: Option<&Json>| v.and_then(Json::as_f64).unwrap_or(0.0) as f32;
    let dir = message.get("move").and_then(Json::as_array);
    let at = |i: usize| f(dir.and_then(|d| d.get(i)));
    let mut move_dir = Vec3::new(at(0), 0.0, at(1));
    if !move_dir.x.is_finite() || !move_dir.z.is_finite() {
        move_dir = Vec3::ZERO;
    }
    CharacterInput {
        move_dir,
        jump: message.get("jump").and_then(Json::as_bool).unwrap_or(false),
        throttle: f(message.get("throttle")).clamp(-1.0, 1.0),
        steer: f(message.get("steer")).clamp(-1.0, 1.0),
        face: None,
    }
}

/// `host:port`, with the default port when none is given.
pub(crate) fn with_port(address: &str) -> String {
    let address = address.trim();
    let has_port =
        address.rsplit_once(':').is_some_and(|(_, p)| p.parse::<u16>().is_ok()) && !address.ends_with(']');
    if has_port { address.to_owned() } else { format!("{address}:{DEFAULT_PORT}") }
}

// ---------------------------------------------------------------------------
// The session's network side
// ---------------------------------------------------------------------------

impl PlaySession {
    /// Hosts the game on `port` (0 picks a free one): starts every script,
    /// adds a player for this computer when `play_here`, and lets other
    /// computers join with [`join`](Self::join).
    pub fn host(
        tree: SharedTree,
        port: u16,
        saved_data: Option<&str>,
        play_here: bool,
    ) -> Result<Self, String> {
        Self::host_on("0.0.0.0", tree, port, saved_data, play_here, Code::Shielded)
    }

    /// [`host`](Self::host) on a free port only this computer can reach,
    /// with no player of its own.
    pub fn host_here_only(tree: SharedTree, saved_data: Option<&str>) -> Result<Self, String> {
        Self::host_on("127.0.0.1", tree, 0, saved_data, false, Code::AsWritten)
    }

    fn host_on(
        ip: &str,
        tree: SharedTree,
        port: u16,
        saved_data: Option<&str>,
        play_here: bool,
        code: Code,
    ) -> Result<Self, String> {
        let listener =
            TcpListener::bind((ip, port)).map_err(|e| format!("could not host on port {port}: {e}"))?;
        listener.set_nonblocking(true).map_err(|e| e.to_string())?;
        // The datagram lane, on the same port number. Without it everything
        // goes over the connections, as it did before there was one.
        let udp = listener
            .local_addr()
            .and_then(|a| UdpSocket::bind((ip, a.port())))
            .and_then(|u| u.set_nonblocking(true).map(|()| u))
            .ok();
        let mut session = Self::start_inner(tree, play_here, saved_data, NetRole::Server)?;
        let streaming = {
            let t = session.runtime.tree().borrow();
            // The code players' computers will get is made hard to read
            // now, on other threads, rather than while the first player
            // joins (see `playlibre_script::shield::warm`).
            if code == Code::Shielded {
                let server_only =
                    [ClassKind::ServerStorage, ClassKind::ServerScriptService].map(|c| t.service(c));
                let sources = t
                    .children(t.root())
                    .unwrap_or_default()
                    .iter()
                    .filter(|s| !server_only.contains(&Some(**s)))
                    .flat_map(|s| t.descendants(*s).unwrap_or_default())
                    .filter(|id| {
                        t.class(*id)
                            .is_ok_and(|c| matches!(c, ClassKind::LocalScript | ClassKind::ModuleScript))
                    })
                    .filter_map(|id| match t.get(id, Property::Source) {
                        Ok(PropertyValue::String(source)) if !source.trim().is_empty() => {
                            Some(source.as_str().into())
                        }
                        _ => None,
                    })
                    .collect();
                playlibre_script::shield::warm(sources);
            }
            t.get_bool(t.workspace(), Property::StreamingEnabled).unwrap_or(false)
        };
        session.link = Link::Host(Box::new(Hosting {
            listener,
            udp,
            peers: Vec::new(),
            code,
            streaming,
            chunks: Chunks::default(),
            replicator: None,
            priming: None,
            teleports: Vec::new(),
            banned: Vec::new(),
            who: None,
            user_ids: None,
            silence: SILENCE_LIMIT,
            log_access: None,
            chat_muted: None,
            recent_log: VecDeque::new(),
            clock_told: None,
            rewind: Default::default(),
            stamp: None,
            sends: SendClock::default(),
        }));
        Ok(session)
    }

    /// Joins the game hosted at `address` (`host` or `host:port`) as `name`,
    /// showing it in `tree`, which is emptied first. The world arrives over
    /// the next few steps.
    pub fn join(tree: SharedTree, address: &str, name: &str) -> Result<Self, String> {
        let began = Instant::now();
        let address = with_port(address);
        let target: SocketAddr = address
            .to_socket_addrs()
            .map_err(|e| format!("could not find that address: {e}"))?
            .next()
            .ok_or_else(|| "could not find that address".to_owned())?;
        let stream = TcpStream::connect_timeout(&target, Duration::from_secs(5))
            .map_err(|e| format!("could not reach the host: {e}"))?;
        let reached = began.elapsed().as_secs_f64();
        // The datagram lane, aimed at the same address and port.
        let any: SocketAddr = if target.is_ipv4() { ([0, 0, 0, 0], 0).into() } else { ([0u16; 8], 0).into() };
        let udp = UdpSocket::bind(any)
            .and_then(|u| u.connect(target).map(|()| u))
            .and_then(|u| u.set_nonblocking(true).map(|()| u))
            .ok();
        let conn = Conn::new(stream, Side::Joining).map_err(|e| e.to_string())?;
        Self::join_on(tree, conn, udp, address, name, began, reached, false)
    }

    /// [`join`](Self::join)s a game over `pipe`, a connection already made
    /// some other way than TCP, such as a web browser's WebSocket to the
    /// Hub. `label` names the game in the log; [`reconnect`](Self::reconnect)
    /// doesn't work for these (make a new pipe and join again). There is no
    /// datagram lane: moves go over the pipe.
    pub fn join_over(tree: SharedTree, pipe: Box<dyn Pipe>, label: &str, name: &str) -> Result<Self, String> {
        let began = Instant::now();
        let conn = Conn::over(pipe, Side::Joining).map_err(|e| e.to_string())?;
        Self::join_on(tree, conn, None, label.to_owned(), name, began, 0.0, false)
    }

    pub(crate) fn watch_over(tree: SharedTree, pipe: Box<dyn Pipe>) -> Result<Self, String> {
        let conn = Conn::over(pipe, Side::Joining).map_err(|e| e.to_string())?;
        Self::join_on(tree, conn, None, String::new(), "", Instant::now(), 0.0, true)
    }

    #[allow(clippy::too_many_arguments)]
    fn join_on(
        tree: SharedTree,
        mut conn: Conn,
        udp: Option<UdpSocket>,
        address: String,
        name: &str,
        began: Instant,
        reached: f64,
        watching: bool,
    ) -> Result<Self, String> {
        conn.typed = true;
        let join = if watching { None } else { crate::session::take_next_join_data() };
        let mut hello = json!({ "t": "hello", "name": name, "version": PROTOCOL, "ka": true });
        if let Some(join) = &join {
            hello["join"] = join.clone();
        }
        conn.send(&hello);
        conn.flush();
        *tree.borrow_mut() = InstanceTree::new();
        let mut session = Self::empty(tree, NetRole::Client)?;
        if let Some(join) = &join {
            session.runtime.set_local_join_data(crate::session::join_data_of(join));
        }
        session.link = Link::Client(Box::new(Joined {
            conn,
            ids: HashMap::new(),
            back: HashMap::new(),
            me: None,
            started: HashSet::new(),
            sent_input: None,
            called: false,
            movers_wait: 0.0,
            reported: false,
            owning: false,
            own_model: None,
            along: HashSet::new(),
            heard: HashMap::new(),
            teleports: 0,
            on: None,
            glide: HashMap::new(),
            timeline: crate::smooth::Timeline::default(),
            inbox: VecDeque::new(),
            links: Links::default(),
            unlinked: Vec::new(),
            played: Vec::new(),
            total: 0,
            actors: 0,
            got: 0,
            wrong_version: false,
            clock: JoinClock::new(began),
            loose: LooseParts::default(),
            address: address.clone(),
            name: name.to_owned(),
            look: None,
            reach: 0.0,
            eye: None,
            thin: false,
            calls: HashSet::new(),
            ended: false,
            turned_away: false,
            silence: SILENCE_LIMIT,
            udp,
            motion_at: HashMap::new(),
            bases: snap::Bases::default(),
            acks: Vec::new(),
            acked_at: None,
            owned: HashSet::new(),
            drives: HashSet::new(),
            riding: None,
            refused: Vec::new(),
            sent_parts: HashMap::new(),
            part_moves: 0,
            parts_at: None,
            parts_full_at: None,
            stream_step: 0,
            script_cost: 0.0,
            taken: (0, 0),
            stream_clock: None,
            moves: 0,
            warps: 0,
            watching,
            moves_on_way: VecDeque::new(),
            moves_heard: false,
            last_move: None,
            clock_asks: (0, None),
            carry_on: None,
        }));
        if watching {
            return Ok(session);
        }
        session.info("🔗 Joining the game (its address stays hidden here)".to_owned());
        session.info(format!("⏱ Join: reached the host after {reached:.2} s"));
        session.info(format!(
            "⏱ Join: this computer is {} ({}-bit), {}",
            std::env::consts::ARCH,
            usize::BITS,
            std::env::consts::OS,
        ));
        Ok(session)
    }

    /// Whether the datagram lane works (see [`crate::lane`]): for a joined
    /// computer, to the host; for a host, to every joined computer. While
    /// it doesn't, moves and unreliable events go over the connection.
    pub fn fast_lane(&self) -> bool {
        let now = Instant::now();
        match &self.link {
            Link::Client(joined) => {
                joined.udp.is_some() && joined.conn.lane.as_ref().is_some_and(|l| l.up(now))
            }
            Link::Host(host) => {
                let mut players = host.peers.iter().filter(|p| p.player.is_some()).peekable();
                players.peek().is_some() && players.all(|p| p.lane_ready(host.udp.as_ref(), now))
            }
            Link::Alone => false,
        }
    }

    /// Tells the host how far this computer draws, when joined.
    pub fn set_view_reach(&mut self, far: f32) {
        if let Link::Client(joined) = &mut self.link
            && ((joined.reach - far).abs() > 1.0 || joined.thin != joined.eye.is_some())
        {
            joined.thin = joined.eye.is_some();
            let near = if joined.thin { PHONE_NEAR_MOVES } else { NEAR_MOVES };
            joined.conn.send(&json!({ "t": "reach", "far": far, "near": near }));
            joined.reach = far;
        }
    }

    /// The phone's camera, for bringing far and unseen things up to date less often.
    pub fn set_thin(&mut self, eye: Option<crate::thin::Eye>) {
        self.npcs.eye = eye;
        if let Link::Client(joined) = &mut self.link {
            joined.eye = eye;
        }
    }

    /// Tells the host how this computer's player looks, when joined.
    pub(crate) fn send_look(&mut self, look: crate::character::Look) {
        if let Link::Client(joined) = &mut self.link {
            let look = look.to_json();
            joined.conn.send(&json!({ "t": "look", "look": look }));
            joined.look = Some(look);
        }
    }

    /// How long the other side may say nothing before the connection
    /// counts as lost ([`SILENCE_LIMIT`] unless changed): for a host, each
    /// joined computer; for a joined computer, the host.
    pub fn set_silence_limit(&mut self, limit: Duration) {
        match &mut self.link {
            Link::Host(host) => host.silence = limit,
            Link::Client(joined) => joined.silence = limit,
            Link::Alone => {}
        }
    }

    /// Whether `id` is the host's, here in a joined game: the host may
    /// still change it or put it back, whatever scripts here did with it.
    pub(crate) fn is_the_hosts(&self, id: InstanceId) -> bool {
        matches!(&self.link, Link::Client(joined) if joined.back.contains_key(&id))
    }

    /// Lets go of what the network side remembers about instances freed
    /// since (see [`tidy`](Self::tidy)).
    pub(crate) fn tidy_link(&mut self, freed: &[InstanceId]) {
        let Link::Client(joined) = &mut self.link else { return };
        for id in freed {
            joined.started.remove(id);
            joined.glide.remove(id);
            joined.motion_at.remove(id);
            joined.along.remove(id);
            joined.heard.remove(id);
        }
    }

    /// Whether this joined game lost its connection in a way worth trying
    /// again: not because the host ended the game, removed us or turned us
    /// away.
    pub fn can_reconnect(&self) -> bool {
        matches!(&self.link, Link::Client(j)
            if j.conn.closed && !j.ended && !j.turned_away && !j.wrong_version && !j.watching)
    }

    /// Where this joined game is (`host:port`), to see whether it answers
    /// again before [`reconnect`](Self::reconnect)ing.
    pub fn joined_address(&self) -> Option<String> {
        match &self.link {
            Link::Client(joined) => Some(joined.address.clone()),
            _ => None,
        }
    }

    /// Joins the same game again after the connection was lost (see
    /// [`can_reconnect`](Self::can_reconnect)), as the same name and look.
    /// The host sees a player leave and come back; this computer gets the
    /// world as it is now, and its local scripts start over.
    pub fn reconnect(&mut self) -> Result<(), String> {
        let Link::Client(joined) = &self.link else { return Err("not a joined game".to_owned()) };
        let (address, name, look, silence) =
            (joined.address.clone(), joined.name.clone(), joined.look.clone(), joined.silence);
        let mut again = Self::join(self.runtime.tree().clone(), &address, &name)?;
        if let Link::Client(joined) = &mut again.link {
            joined.silence = silence;
            if let Some(look) = look {
                joined.conn.send(&json!({ "t": "look", "look": look }));
                joined.look = Some(look);
            }
        }
        let mut log = std::mem::take(&mut self.log);
        log.append(&mut again.log);
        again.log = log;
        self.stop();
        *self = again;
        Ok(())
    }

    /// Starts joining the same game again after the connection was lost
    /// (see [`can_reconnect`](Self::can_reconnect)), as the same name and
    /// look, but into a world of its own: this session keeps showing what
    /// it had meanwhile. Step both; once the new one has
    /// [`arrived`](Self::arrived), show it in place of this one (see
    /// [`EngineState::take_over_rejoin`](crate::view::EngineState)). If it
    /// loses its connection before then, drop it and try again later.
    ///
    /// On a weak connection the world can take a long while to come again;
    /// [`reconnect`](Self::reconnect) empties the world first, so players
    /// stared at an empty sky all that time.
    pub fn rejoin(&self) -> Result<Self, String> {
        let Link::Client(joined) = &self.link else { return Err("not a joined game".to_owned()) };
        let tree: SharedTree = std::rc::Rc::new(std::cell::RefCell::new(InstanceTree::new()));
        let mut again = Self::join(tree, &joined.address, &joined.name)?;
        if let Link::Client(fresh) = &mut again.link {
            fresh.silence = joined.silence;
            if let Some(look) = joined.look.clone() {
                fresh.conn.send(&json!({ "t": "look", "look": look }));
                fresh.look = Some(look);
            }
        }
        Ok(again)
    }

    pub fn take_place_of(&mut self, old: &PlaySession) {
        let Link::Client(joined) = &mut self.link else { return };
        let Some(c) = old.character() else { return };
        let t = old.runtime.tree().borrow();
        if c.is_dead(&t) {
            return;
        }
        let Some(pos) = t.get_vec3(c.root, Property::Position) else { return };
        let yaw = t.get_vec3(c.root, Property::Orientation).unwrap_or_default().y;
        joined.carry_on = Some((pos, yaw, old.physics.velocity(c.root)));
    }

    /// Whether this joined game has its whole world and the player in it,
    /// and is still connected: a [`rejoin`](Self::rejoin) ready to be shown.
    pub fn arrived(&self) -> bool {
        matches!(&self.link, Link::Client(j) if !j.conn.closed && j.me.is_some())
    }

    /// How long the host of this joined game has said nothing (it sends
    /// something at least every second while all is well), or `None` when
    /// not joined or no longer connected. A few seconds means the network
    /// between is struggling.
    pub fn host_quiet(&self) -> Option<Duration> {
        match &self.link {
            Link::Client(j) if !j.conn.closed && j.conn.keeps_alive && j.conn.ready() => {
                Some(j.conn.silent_for(Instant::now()))
            }
            _ => None,
        }
    }

    /// How many instances the session keeps records about besides the
    /// world itself (what was sent, ids matched up, effects seen): for
    /// checking that a long game doesn't keep growing.
    pub fn bookkeeping_len(&self) -> usize {
        let own = self.exploded.len() + self.died.len() + self.npcs.dead_len();
        own + match &self.link {
            Link::Alone => 0,
            Link::Host(host) => {
                host.replicator.as_ref().map_or(0, |r| r.sent.len() + r.later.len())
                    + host.peers.iter().map(|p| p.stream.sent.len() + p.stream.later.len()).sum::<usize>()
            }
            Link::Client(j) => j.ids.len() + j.back.len() + j.glide.len() + j.started.len() + j.links.len(),
        }
    }

    /// What this side holds of the world every computer shares, by the
    /// host's ids: for a host everything players are sent, for a joined
    /// computer everything it was sent (not what its own scripts made).
    /// Comparing the two finds what went out of step.
    pub fn shared_world(&self) -> std::collections::HashMap<u64, SharedInstance> {
        let t = self.runtime.tree().borrow();
        let host_id = |id: InstanceId| match &self.link {
            Link::Client(j) => j.back.get(&id).copied(),
            _ => Some(id.to_bits()),
        };
        let mut world = std::collections::HashMap::new();
        for service in SHARED.iter().filter_map(|c| t.service(*c)) {
            for id in t.descendants(service).unwrap_or_default() {
                let Some(key) = host_id(id) else { continue };
                if !shared_with_guests(&t, id) {
                    continue;
                }
                let Some(sent) = snapshot(&t, id) else { continue };
                let scripted = sent
                    .kept
                    .properties()
                    .map(|(p, _)| p)
                    .filter(|p| self.script_writes.as_ref().is_some_and(|w| w.props.contains(&(id, *p))))
                    .collect();
                let scripted_attributes = self
                    .script_writes
                    .iter()
                    .flat_map(|w| {
                        t.attributes(id).into_iter().flat_map(|a| a.iter()).map(move |(name, _)| (w, name))
                    })
                    .filter(|(w, name)| w.attributes.contains(&(id, name.to_string())))
                    .map(|(_, name)| name.to_string())
                    .collect();
                let props = sent
                    .kept
                    .properties()
                    .filter(|(p, _)| *p != Property::Source)
                    .map(|(p, v)| match v {
                        PropertyValue::Ref(target) => (p, SharedValue::Instance(target.and_then(host_id))),
                        other => (p, SharedValue::Plain(other.clone())),
                    })
                    .collect();
                world.insert(
                    key,
                    SharedInstance {
                        class: sent.kept.class(),
                        name: sent.kept.name().to_owned(),
                        parent: sent.parent.and_then(host_id),
                        props,
                        attributes: sent.kept.attributes().clone(),
                        tags: sent.kept.tags().to_vec(),
                        scripted,
                        scripted_attributes,
                    },
                );
            }
        }
        world
    }

    /// Keeps track from now on of what this computer's scripts change, for
    /// [`shared_world`](Self::shared_world) to say (for tests).
    pub fn watch_script_writes(&mut self) {
        self.script_writes.get_or_insert_default();
    }

    /// Notes what changed since the last call as put there by scripts, or not
    /// (the host's word, physics), when anyone wants to know.
    pub(crate) fn note_writes(&mut self, scripts: bool) {
        let Some(writes) = &mut self.script_writes else { return };
        writes.note(self.runtime.tree().borrow().changes(), scripts);
    }

    /// Takes the tree's changes, for their events.
    pub(crate) fn take_changes(&mut self, into: &mut Vec<playlibre_instance::Change>) {
        self.runtime.tree().borrow_mut().take_changes(into);
        if let Some(writes) = &mut self.script_writes {
            writes.seen = 0;
        }
    }

    /// Removes `player` from the game, telling them `why`: a joined
    /// computer is sent the reason and let go (and can't come back this
    /// game); the player on this computer just leaves.
    pub fn kick(&mut self, player: InstanceId, why: &str) {
        let shown = self.runtime.tree().borrow().name(player).unwrap_or("A player").to_owned();
        if let Link::Host(host) = &mut self.link
            && let Some(peer) = host.peers.iter_mut().find(|p| p.player == Some(player))
        {
            peer.conn.send(&json!({ "t": "kicked", "why": why }));
            peer.conn.flush();
            peer.conn.closed = true;
            host.banned.push(match &peer.account {
                Some(id) => Ban::Account(id.clone()),
                None => Ban::Unproved {
                    name: peer.asked.clone(),
                    ip: peer.from.map(|f| f.ip()).filter(|ip| !ip.is_loopback()),
                },
            });
            self.info(format!("{shown} was removed: {why}"));
            return;
        }
        if self.avatar_of(player).is_some() {
            self.warn(format!("{shown} was removed from the game: {why}"));
            self.leave(player);
        }
    }

    pub(crate) fn give_badge(&mut self, user: i64, badge: String) {
        let player = self.avatars.iter().map(|a| a.player).find(|p| {
            self.runtime.tree().borrow().get_number(*p, Property::UserId).map(|n| n as i64) == Some(user)
        });
        let Some(player) = player else { return };
        if let Link::Host(host) = &mut self.link
            && let Some(peer) = host.peers.iter_mut().find(|p| p.player == Some(player))
        {
            peer.conn.send(&json!({ "t": "badge", "id": badge }));
            return;
        }
        if self.avatar_of(player).is_some_and(|i| !self.avatars[i].remote) {
            self.earned_badges.push(badge);
        }
    }

    /// Sends an ask to a player on another computer.
    pub(crate) fn send_ask(&mut self, player: InstanceId, ask: Json) {
        if let Link::Host(host) = &mut self.link
            && let Some(peer) = host.peers.iter_mut().find(|p| p.player == Some(player))
        {
            if ask.get("kind").is_some_and(|k| k != "teleport") {
                if peer.asks.len() >= MAX_ASKS {
                    peer.asks.remove(0);
                }
                peer.asks.push((ask["kind"].clone(), ask.get("id").cloned().unwrap_or_default()));
            }
            peer.conn.send(&json!({ "t": "ask", "a": ask }));
        }
    }

    /// Sends an answer to the host.
    pub(crate) fn send_answer(&mut self, answer: Json) {
        if let Link::Client(joined) = &mut self.link {
            joined.conn.send(&json!({ "t": "answer", "a": answer }));
        }
    }

    /// The players who joined from other computers, for the host to see.
    pub fn joined_players(&self) -> Vec<(InstanceId, String)> {
        let Link::Host(host) = &self.link else { return Vec::new() };
        let tree = self.runtime.tree().borrow();
        host.peers
            .iter()
            .filter_map(|p| p.player)
            .map(|p| (p, tree.name(p).unwrap_or("Player").to_owned()))
            .collect()
    }

    /// The proved player id of a player who joined from another computer,
    /// when their connection came through a tunnel that vouches for it
    /// (see [`set_guest_lookup`](Self::set_guest_lookup)). A player's name
    /// is whatever they typed; this is who they really are.
    pub fn account_of(&self, player: InstanceId) -> Option<String> {
        let Link::Host(host) = &self.link else { return None };
        host.peers.iter().find(|p| p.player == Some(player)).and_then(|p| p.account.clone())
    }

    /// While hosting: how to tell who a connection really is, such as
    /// `playlibre_net::HostTunnel::guest_lookup`. Players removed from the
    /// game are then kept out by who they are, not by the name they give.
    ///
    /// From then on only connections from this computer (the tunnel's) are
    /// taken, so nobody on the network gets in without the join code.
    pub fn set_guest_lookup(&mut self, lookup: GuestLookup) {
        if let Link::Host(host) = &mut self.link {
            host.who = Some(lookup);
        }
    }

    /// While hosting: how to find the `UserId` of a player whose id is
    /// proved. Without it, it comes from their key alone.
    pub fn set_user_id_lookup(&mut self, lookup: UserIdLookup) {
        if let Link::Host(host) = &mut self.link {
            host.user_ids = Some(lookup);
        }
    }

    pub fn set_log_access(&mut self, access: LogAccess) {
        if let Link::Host(host) = &mut self.link {
            host.log_access = Some(access);
        }
    }

    pub fn set_chat_muted(&mut self, muted: ChatMuted) {
        if let Link::Host(host) = &mut self.link {
            host.chat_muted = Some(muted);
        }
    }

    /// Where a hosted game listens.
    pub fn host_address(&self) -> Option<SocketAddr> {
        match &self.link {
            Link::Host(host) => host.listener.local_addr().ok(),
            _ => None,
        }
    }

    /// How many computers have joined this hosted game.
    pub fn joined_count(&self) -> usize {
        match &self.link {
            Link::Host(host) => host.peers.iter().filter(|p| p.player.is_some()).count(),
            _ => 0,
        }
    }

    /// Bytes sent to joined computers so far.
    pub fn bytes_sent(&self) -> u64 {
        match &self.link {
            Link::Host(host) => host.peers.iter().map(|p| p.conn.bytes_sent).sum(),
            _ => 0,
        }
    }

    /// Whether this is a joined game whose connection to the host is gone.
    pub fn disconnected(&self) -> bool {
        matches!(&self.link, Link::Client(joined) if joined.conn.closed)
    }

    pub fn joining(&self) -> Option<f32> {
        let Link::Client(joined) = &self.link else { return None };
        if joined.conn.closed || joined.me.is_some() || (joined.watching && joined.clock.first) {
            return None;
        }
        let part = if joined.total == 0 { 0.0 } else { joined.got as f32 / joined.total as f32 };
        Some(part.clamp(0.0, 1.0))
    }

    pub fn wrong_version(&self) -> bool {
        matches!(&self.link, Link::Client(joined) if joined.wrong_version)
    }

    /// Whether this computer has joined someone else's game.
    pub fn is_joined(&self) -> bool {
        matches!(self.link, Link::Client(_))
    }

    /// Whether this game is hosted or joined.
    pub fn online(&self) -> bool {
        !matches!(self.link, Link::Alone)
    }

    /// Sends one frame of this computer's voice ([`crate::voice::FRAME`] samples at [`crate::voice::RATE`]).
    pub fn speak(&mut self, samples: &[i16]) {
        if self.online() && !samples.is_empty() {
            let frame = &samples[..samples.len().min(crate::voice::FRAME)];
            self.voice.say(crate::voice::to_wire(frame));
        }
    }

    /// The voice heard since the last call: who spoke, and what.
    pub fn take_heard(&mut self) -> Vec<(InstanceId, Vec<i16>)> {
        std::mem::take(&mut self.voice.heard)
    }

    /// Says `text` in the chat box. The game's scripts on this computer
    /// hear it (the local player's `Chatted`, slash commands), so admin
    /// commands work in solo play too; online, it also goes to the others
    /// (and from a client, to the server's scripts).
    pub fn say(&mut self, text: &str) -> Option<String> {
        let text = crate::chat::clean(text)?;
        if let Some(me) = self.local_player() {
            let errors = self.runtime.player_chatted(me, &text);
            self.collect(errors);
        }
        if self.online() {
            self.chat.say(text.clone());
        }
        Some(text)
    }

    pub fn take_chat(&mut self) -> Vec<(InstanceId, String)> {
        std::mem::take(&mut self.chat.heard)
    }

    pub(crate) fn send_to_server(&mut self, says: ClientSays) {
        let Link::Client(joined) = &mut self.link else { return };
        let host_id = |id: InstanceId| joined.back.get(&id).copied();
        let seen = joined.timeline.shown().map(clock_json);
        let message = match says {
            ClientSays::Tool(slot) => json!({ "t": "tool", "slot": slot }),
            ClientSays::Activate(down) => json!({ "t": "activate", "down": down, "v": seen }),
            ClientSays::Reset => json!({ "t": "reset" }),
            ClientSays::Click(part) => match host_id(part) {
                Some(p) => json!({ "t": "click", "p": p }),
                None => return,
            },
            ClientSays::Prompt { prompt, ended } => match host_id(prompt) {
                Some(p) => json!({ "t": "prompt", "p": p, "ended": ended }),
                None => return,
            },
            ClientSays::Drag { phase, part, origin, dir, key } => match host_id(part) {
                Some(p) => {
                    let phase = match phase {
                        playlibre_script::DragPhase::Start => 0,
                        playlibre_script::DragPhase::Move => 1,
                        playlibre_script::DragPhase::End => 2,
                    };
                    json!({
                        "t": "drag", "p": p, "ph": phase, "k": key,
                        "o": [origin.x, origin.y, origin.z], "d": [dir.x, dir.y, dir.z],
                    })
                }
                None => return,
            },
        };
        joined.conn.send(&message);
        joined.called = true;
    }

    /// Has the next step's changes sent whenever the last ones were.
    pub fn answer_now(&mut self) {
        if let Link::Host(host) = &mut self.link {
            host.sends.owed = host.sends.owed.max(SEND_EVERY);
        }
    }

    // --- Hosting -----------------------------------------------------------

    /// Lets new computers in and acts on what joined players sent.
    pub(crate) fn serve_incoming(&mut self) {
        let Link::Host(mut host) = std::mem::take(&mut self.link) else { return };
        // Something may have moved a character since the last step (a
        // command, say); catch it before the player's moves overwrite it.
        host.teleports.extend(self.find_teleports());
        let now = Instant::now();
        for _ in 0..MOST_ACCEPTS {
            let Ok((stream, from)) = host.listener.accept() else { break };
            keep_little_unsent(&stream);
            // With a tunnel, everyone comes through it (and so has a proved
            // id and needs the code).
            if host.who.is_some() && !from.ip().is_loopback() {
                continue;
            }
            // Computers that connect and never say hello are hung up on, and
            // only a few may wait at once, so they can't pile up.
            let waiting = host.peers.iter().filter(|p| p.player.is_none() && !p.conn.closed).count();
            let same_ip = host
                .peers
                .iter()
                .filter(|p| {
                    p.player.is_none() && !p.conn.closed && p.from.is_some_and(|f| f.ip() == from.ip())
                })
                .count();
            if waiting >= MAX_WAITING || (same_ip >= MAX_WAITING_PER_IP && !from.ip().is_loopback()) {
                continue;
            }
            if let Ok(conn) = Conn::with_limit(stream, Side::Hosting, MAX_FROM_GUEST) {
                host.peers.push(Peer::new(conn, Some(from), host.code, now));
            }
        }
        // What came on the datagram lane: each datagram names its
        // connection, and only opens with that connection's keys.
        if let Some(udp) = &host.udp {
            let mut buf = [0u8; 2048];
            for _ in 0..MOST_DATAGRAMS_IN {
                let (n, from) = match udp.recv_from(&mut buf) {
                    Ok(got) => got,
                    Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                    // Such as word that a datagram found nobody listening.
                    Err(_) => continue,
                };
                // With a tunnel only, datagrams come through it too.
                if host.who.is_some() && !from.ip().is_loopback() {
                    continue;
                }
                let Some(id) = lane::id_of(&buf[..n]) else { continue };
                let Some(peer) =
                    host.peers.iter_mut().find(|p| p.conn.lane.as_ref().is_some_and(|l| l.id() == id))
                else {
                    continue;
                };
                let Some((body, newest)) = peer.conn.lane.as_mut().and_then(|l| l.open(&buf[..n], now))
                else {
                    continue;
                };
                // Their newest datagram says where to answer (a phone that
                // moved to another network keeps its lane).
                if newest {
                    peer.fast_from = Some(from);
                }
                if let Some(seqs) = snap::read_acks(&body) {
                    for seq in seqs {
                        peer.snaps.ack(seq);
                    }
                    continue;
                }
                if peer.fast_in.len() >= MOST_DATAGRAMS_IN {
                    continue;
                }
                if let Some((n, rows)) = snap::read_parts(&body) {
                    let p: Vec<Json> = rows
                        .into_iter()
                        .map(|(bits, row)| {
                            Json::Array(std::iter::once(json!(bits)).chain(row.map(|x| json!(x))).collect())
                        })
                        .collect();
                    peer.fast_in.push(json!({ "t": "pm", "n": n, "p": p }));
                } else if let Some(m) = snap::read_move(&body) {
                    peer.fast_in.push(move_message(&m));
                } else if let Ok(message) = serde_json::from_slice::<Json>(&body) {
                    peer.fast_in.push(message);
                }
            }
        }
        let mut quiet = Vec::new();
        for peer in &mut host.peers {
            if peer.player.is_none() && now.saturating_duration_since(peer.since) > HELLO_TIMEOUT {
                peer.conn.closed = true;
            }
            // A computer that went away without hanging up (its Wi-Fi
            // dropped, it went to sleep) is let go, not kept as a player
            // standing still forever with the world piling up for it.
            if peer.player.is_some() && !peer.conn.closed && peer.conn.gone_quiet(host.silence, now) {
                peer.conn.closed = true;
                quiet.extend(peer.player);
            }
        }
        let mut too_much = Vec::new();
        let tree = self.runtime.tree().clone();
        let id_in = |message: &Json, key: &str, stream: Option<&Replicator>| {
            message.get(key).and_then(Json::as_u64).map(InstanceId::from_bits).filter(|id| {
                let t = tree.borrow();
                t.exists(*id) && known_to_guest(&t, *id, stream)
            })
        };
        let mut playing = host.peers.iter().filter(|p| p.player.is_some() && !p.conn.closed).count();
        let mut in_game: HashSet<String> = host
            .peers
            .iter()
            .filter(|p| p.player.is_some() && !p.conn.closed && !p.conn.gone_quiet(ALREADY_IN, now))
            .filter_map(|p| p.account.clone())
            .collect();
        for peer in &mut host.peers {
            let mut arrived = std::mem::take(&mut peer.waiting);
            arrived.extend(peer.conn.receive().into_iter().map(|m| (m, false)));
            arrived.extend(std::mem::take(&mut peer.fast_in).into_iter().map(|m| (m, true)));
            let mut moved = false;
            let mut arrived = arrived.into_iter();
            while let Some((message, by_datagram)) = arrived.next() {
                let kind = message.get("t").and_then(Json::as_str).unwrap_or("");
                let mut known = None;
                if peer.player.is_none()
                    && kind == "hello"
                    && let Some(user_ids) = &host.user_ids
                    && let Some(account) = peer.from.and_then(|from| host.who.as_ref()?(from))
                    && !in_game.contains(&account)
                {
                    known = Some(user_ids(&account));
                    if known == Some(KnownUserId::Asking) {
                        peer.waiting.push((message, by_datagram));
                        peer.waiting.extend(arrived);
                        if peer.waiting.len() > MAX_BEFORE_IN {
                            peer.conn.closed = true;
                        }
                        break;
                    }
                }
                // Only moves and unreliable events come by datagram (and
                // hellos, which only say the lane works).
                if by_datagram && (peer.player.is_none() || !matches!(kind, "move" | "fire" | "pm")) {
                    continue;
                }
                let action = matches!(
                    kind,
                    "fire"
                        | "invoke"
                        | "click"
                        | "prompt"
                        | "tool"
                        | "activate"
                        | "look"
                        | "reset"
                        | "answer"
                );
                if !peer.messages.spend(1.0, now) || (action && !peer.actions.spend(1.0, now)) {
                    // Too much at once: the rest is dropped, and the host told
                    // once. A call is answered, so the script that made it
                    // doesn't wait for ever.
                    if kind == "invoke"
                        && let Some(call) = message.get("call").and_then(Json::as_u64)
                    {
                        peer.send(json!({ "t": "result", "call": call, "ok": false, "a": "too many calls to the server at once" }));
                    }
                    if !peer.warned {
                        peer.warned = true;
                        too_much.push(peer.player);
                    }
                    continue;
                }
                let Some(player) = peer.player else {
                    if kind == "hello" {
                        if message.get("version").and_then(Json::as_u64) != Some(PROTOCOL) {
                            peer.conn
                                .send(&json!({ "t": "refused", "why": "a different version of PlayLibre" }));
                            peer.conn.flush();
                            peer.conn.closed = true;
                            break;
                        }
                        let name: String = message
                            .get("name")
                            .and_then(Json::as_str)
                            .unwrap_or("Player")
                            .chars()
                            .filter(|c| c.is_alphanumeric() || *c == '_')
                            .take(20)
                            .collect();
                        // No bad words in names.
                        let name = if name.is_empty() || playlibre_script::filter::filter(&name) != name {
                            "Player".to_owned()
                        } else {
                            name
                        };
                        peer.account = peer
                            .from
                            .and_then(|from| host.who.as_ref().and_then(|who| who(from)))
                            .filter(|account| !in_game.contains(account));
                        let ip = peer.from.map(|f| f.ip()).filter(|ip| !ip.is_loopback());
                        let banned = host.banned.iter().any(|ban| match (ban, &peer.account) {
                            (Ban::Account(id), Some(account)) => id == account,
                            (Ban::Unproved { name: n, ip: i }, None) => {
                                n == &name || (i.is_some() && *i == ip)
                            }
                            _ => false,
                        });
                        if banned {
                            peer.conn.send(
                                &json!({ "t": "refused", "why": "the host removed you from this game" }),
                            );
                            peer.conn.flush();
                            peer.conn.closed = true;
                            break;
                        }
                        if playing >= MAX_PLAYERS {
                            peer.conn.send(&json!({ "t": "refused", "why": "the game is full" }));
                            peer.conn.flush();
                            peer.conn.closed = true;
                            break;
                        }
                        peer.asked = name.clone();
                        peer.conn.keeps_alive = message.get("ka").and_then(Json::as_bool) == Some(true);
                        // Players with a proved key keep their UserId from server to server.
                        let user_id = match (known, &peer.account) {
                            (Some(KnownUserId::Is(user_id)), _) => user_id,
                            (None, Some(account)) => crate::session::user_id_for_key(account),
                            _ => self.next_user_id(),
                        };
                        if let Some(join) = message.get("join").filter(|j| j.to_string().len() <= 80 * 1024) {
                            self.runtime.set_join_data(user_id, crate::session::join_data_of(join));
                        }
                        let player = self.add_player_as(&name, true, user_id);
                        peer.player = Some(player);
                        in_game.extend(peer.account.clone());
                        playing += 1;
                        let shown = tree.borrow().name(player).unwrap_or("A player").to_owned();
                        match peer.conn.safety_code() {
                            // By address: the host can check the player sees the same digits.
                            Some(code) if peer.account.is_none() && !peer.conn.is_local() => {
                                self.info(format!("{shown} joined (safety code {code})"));
                            }
                            _ => self.info(format!("{shown} joined")),
                        }
                    }
                    continue;
                };
                if kind == "ka" {
                    peer.conn.keeps_alive = true;
                    continue;
                }
                // The player closed the game or the app: they leave now,
                // not when their silence runs out.
                if kind == "bye" {
                    peer.conn.closed = true;
                    break;
                }
                // What does the host's clock read? The question goes back
                // with the answer, so whoever asked knows when that was.
                if kind == "clock" {
                    let asked = message.get("c").and_then(Json::as_f64).unwrap_or(0.0);
                    // (Behind a world still on its way it would say nothing.)
                    if peer.conn.unsent_len() < SEND_AHEAD {
                        let clock = self.runtime.server_time_now();
                        peer.conn.send(&json!({ "t": "time", "s": clock, "c": asked }));
                    }
                    continue;
                }
                if kind == "got" {
                    peer.took(message.get("s").and_then(Json::as_u64).unwrap_or(0), now);
                    continue;
                }
                if kind == "reach" {
                    peer.reach =
                        message.get("far").and_then(Json::as_f64).unwrap_or(0.0).clamp(0.0, MAX_REACH) as f32;
                    peer.near = message
                        .get("near")
                        .and_then(Json::as_f64)
                        .map_or(NEAR_MOVES, |n| (n as f32).clamp(PHONE_NEAR_MOVES, NEAR_MOVES));
                    continue;
                }
                let Some(index) = self.avatar_of(player) else { continue };
                let seen = message.get("v").and_then(Json::as_f64);
                match kind {
                    "input" => self.avatars[index].input = input_from(&message),
                    "look" => {
                        let usual = crate::character::Look::for_player(index);
                        let look = message.get("look").map_or_else(
                            || usual.clone(),
                            |l| crate::character::Look::from_json(l, usual.clone()),
                        );
                        self.set_look(player, look);
                    }
                    "move" => {
                        moved |= !by_datagram;
                        // Moves are numbered; one older than a move already
                        // taken (a datagram that came late) is out of date.
                        let warp = message.get("warp").and_then(Json::as_bool) == Some(true);
                        let warps = message.get("w").and_then(Json::as_u64).unwrap_or(peer.warps);
                        if !warp && warps > peer.warps {
                            continue;
                        }
                        if let Some(n) = message.get("n").and_then(Json::as_u64) {
                            if n <= peer.last_move {
                                continue;
                            }
                            peer.last_move = n;
                        }
                        if warp {
                            peer.warps = peer.warps.max(warps);
                        }
                        self.welds.note_new(&tree.borrow());
                        self.remote_move(index, &message, now);
                    }
                    "pm" => {
                        if let Some(n) = message.get("n").and_then(Json::as_u64) {
                            if n <= peer.last_parts {
                                continue;
                            }
                            peer.last_parts = n;
                        }
                        let near = self.avatars[index]
                            .character
                            .and_then(|c| tree.borrow().get_vec3(c.root, Property::Position));
                        self.take_part_moves(player, near, &message);
                    }
                    "unown" => {
                        let parts = message.get("p").and_then(Json::as_array).into_iter().flatten();
                        for part in parts.filter_map(Json::as_u64).map(InstanceId::from_bits) {
                            if self.owners.owned.get(&part).is_some_and(|o| o.player == player) {
                                self.owners.refused.insert(part);
                            }
                        }
                    }
                    "fire" => {
                        let stream = host.streaming.then_some(&peer.stream);
                        let remote = id_in(&message, "r", stream)
                            .filter(|r| tree.borrow().class(*r) == Ok(ClassKind::RemoteEvent));
                        if let Some(remote) = remote {
                            let unreliable = playlibre_script::is_unreliable(&tree.borrow(), remote);
                            if by_datagram && !unreliable {
                                continue;
                            }
                            let args = guest_args(&tree.borrow(), &message, stream);
                            if unreliable
                                && playlibre_script::wire_size(&args) > playlibre_script::UNRELIABLE_LIMIT
                            {
                                continue;
                            }
                            let errors = self.rewound(&host.rewind, seen, index, |s| {
                                s.runtime.deliver_server_event(remote, player, &args)
                            });
                            self.collect(errors);
                        }
                    }
                    "invoke" => {
                        let call = message.get("call").and_then(Json::as_u64).unwrap_or(0);
                        let stream = host.streaming.then_some(&peer.stream);
                        let remote = id_in(&message, "r", stream)
                            .filter(|r| tree.borrow().class(*r) == Ok(ClassKind::RemoteFunction));
                        if let Some(remote) = remote {
                            let args = guest_args(&tree.borrow(), &message, stream);
                            let errors = self.rewound(&host.rewind, seen, index, |s| {
                                s.runtime.deliver_invoke(call, remote, player, &args)
                            });
                            self.collect(errors);
                        } else {
                            // Gone from the server since (or never there): say
                            // so, or the call would wait for ever.
                            peer.send(json!({ "t": "result", "call": call, "ok": false, "a": "that RemoteFunction isn't on the server" }));
                        }
                    }
                    "click" => {
                        if let Some(part) = id_in(&message, "p", host.streaming.then_some(&peer.stream)) {
                            self.click_part_for(index, part);
                        }
                    }
                    "drag" => {
                        if let Some(part) = id_in(&message, "p", host.streaming.then_some(&peer.stream)) {
                            let vec = |k: &str| {
                                let a = message.get(k).and_then(Json::as_array);
                                let n = |i: usize| {
                                    a.and_then(|a| a.get(i)).and_then(Json::as_f64).unwrap_or(0.0) as f32
                                };
                                Vec3::new(n(0), n(1), n(2))
                            };
                            let phase = match message.get("ph").and_then(Json::as_u64) {
                                Some(0) => playlibre_script::DragPhase::Start,
                                Some(1) => playlibre_script::DragPhase::Move,
                                _ => playlibre_script::DragPhase::End,
                            };
                            let key = message.get("k").and_then(Json::as_bool).unwrap_or(false);
                            self.drag_for(Some(index), phase, part, vec("o"), vec("d"), key);
                        }
                    }
                    "prompt" => {
                        if let Some(prompt) = id_in(&message, "p", host.streaming.then_some(&peer.stream)) {
                            let ended = message.get("ended").and_then(Json::as_bool).unwrap_or(false);
                            self.remote_prompt(index, prompt, ended);
                        }
                    }
                    "tool" => {
                        if let Some(slot) = message.get("slot").and_then(Json::as_u64) {
                            self.toggle_tool_for(index, slot as usize);
                        }
                    }
                    "reset" => self.reset_character_for(index),
                    "files" => {
                        for name in message.get("n").and_then(Json::as_array).into_iter().flatten().take(64) {
                            let Some(name) = name.as_str().filter(|n| crate::pictures::shared_name(n)) else {
                                continue;
                            };
                            if !peer.files.spend(1.0, now) {
                                break;
                            }
                            let text = crate::pictures::local_file(name)
                                .and_then(|(bytes, _)| String::from_utf8(bytes).ok())
                                .filter(|t| t.len() <= MAX_SHARED_FILE);
                            peer.send(json!({ "t": "file", "n": name, "s": text }));
                        }
                    }
                    "answer" => {
                        let asked = |a: &Json| {
                            let key = (
                                a.get("kind").cloned().unwrap_or_default(),
                                a.get("id").cloned().unwrap_or_default(),
                            );
                            peer.asks.iter().position(|k| *k == key)
                        };
                        if let Some(answer) = message.get("a").filter(|a| a.is_object())
                            && let Some(at) = asked(answer)
                            && self.player_answers.len() < 256
                        {
                            peer.asks.swap_remove(at);
                            self.player_answers.push((player, answer.clone()));
                        }
                    }
                    "voice" => {
                        if let Some(text) = message.get("d").and_then(Json::as_str)
                            && peer.voice.spend(1.0, now)
                            && let Some(samples) = crate::voice::from_wire(text)
                        {
                            if self.avatars.iter().any(|a| !a.remote) {
                                self.voice.hear(player, samples);
                            }
                            self.voice.relay.push((player, text.to_owned()));
                        }
                    }
                    "chat" => {
                        if let Some(text) =
                            message.get("s").and_then(Json::as_str).and_then(crate::chat::clean)
                            && peer.chat.spend(1.0, now)
                            && !host
                                .chat_muted
                                .as_ref()
                                .is_some_and(|muted| peer.account.as_deref().is_some_and(muted))
                        {
                            if self.avatars.iter().any(|a| !a.remote) {
                                self.chat.hear(player, text.clone());
                            }
                            // The server's scripts hear players' chat: admin commands live there.
                            let errors = self.runtime.player_chatted(player, &text);
                            self.collect(errors);
                            self.chat.relay.push((player, text));
                        }
                    }
                    "activate" => {
                        let down = message.get("down").and_then(Json::as_bool).unwrap_or(false);
                        let tool = self.avatars[index].character.and_then(|c| {
                            tree.borrow().find_first_child_of_class(c.model, ClassKind::Tool).ok().flatten()
                        });
                        if let Some(tool) = tool {
                            let errors = self
                                .rewound(&host.rewind, seen, index, |s| s.runtime.activate_tool(tool, down));
                            self.collect(errors);
                        }
                    }
                    _ => {}
                }
            }
            if moved {
                peer.send(json!({ "t": "mv", "n": peer.last_move }));
            }
        }
        for player in too_much {
            let shown = player
                .and_then(|p| tree.borrow().name(p).ok().map(str::to_owned))
                .unwrap_or_else(|| "A computer that hasn't joined".to_owned());
            self.info(format!("{shown} is sending too much; some of it was ignored"));
        }
        // Players whose computers went away leave the game.
        let (gone, kept): (Vec<Peer>, Vec<Peer>) =
            std::mem::take(&mut host.peers).into_iter().partition(|p| p.conn.closed);
        host.peers = kept;
        for peer in gone {
            if let Some(player) = peer.player {
                let shown = tree.borrow().name(player).unwrap_or("A player").to_owned();
                self.leave(player);
                if quiet.contains(&player) {
                    self.info(format!("{shown} left (their connection went quiet)"));
                } else {
                    self.info(format!("{shown} left"));
                }
            }
        }
        self.link = Link::Host(host);
    }

    fn rewound<T>(
        &mut self,
        rewind: &crate::rewind::Rewind,
        seen: Option<f64>,
        index: usize,
        act: impl FnOnce(&mut Self) -> T,
    ) -> T {
        let Some(seen) = seen else { return act(self) };
        let tree = self.runtime.tree().clone();
        let skip = self.avatars[index].character.map(|c| c.model);
        let now = rewind.newest().unwrap_or_else(host_clock);
        let undo = rewind.back_to(&mut tree.borrow_mut(), seen, now, skip);
        let out = act(self);
        crate::rewind::Rewind::undo(&mut tree.borrow_mut(), undo);
        out
    }

    fn share_log(&mut self, host: &mut Hosting) {
        let lines: Vec<Json> = std::mem::take(&mut self.shared_log).iter().map(log_json).collect();
        host.recent_log.extend(lines.iter().cloned());
        let extra = host.recent_log.len().saturating_sub(LOG_RECENT);
        host.recent_log.drain(..extra);
        let Some(access) = &host.log_access else { return };
        for peer in &mut host.peers {
            if peer.player.is_none() {
                continue;
            }
            if !peer.logs {
                if !peer.account.as_deref().is_some_and(access) {
                    continue;
                }
                peer.logs = true;
                peer.send(json!({ "t": "logs" }));
                let recent: Vec<Json> = host.recent_log.iter().cloned().collect();
                if !recent.is_empty() {
                    peer.send(json!({ "t": "log", "l": recent }));
                }
            } else if !lines.is_empty() {
                peer.send(json!({ "t": "log", "l": lines }));
            }
        }
    }

    /// Sends joined computers what changed since the last time and what
    /// scripts sent them, every [`SEND_EVERY`] at most.
    pub(crate) fn serve_outgoing(&mut self, dt: f32) {
        let Link::Host(host) = &mut self.link else { return };
        let Some(dt) = host.sends.due(dt) else { return };
        let Link::Host(mut host) = std::mem::take(&mut self.link) else { return };
        host.stamp = Some(step_stamp(host.stamp, f64::from(dt)));
        let tree = self.runtime.tree().clone();
        let messages = self.runtime.take_net_messages();
        let mut said = std::mem::take(&mut self.voice.relay);
        let out = std::mem::take(&mut self.voice.out);
        if let Some(me) = self.avatars.iter().find(|a| !a.remote).map(|a| a.player) {
            said.extend(out.into_iter().map(|d| (me, d)));
        }
        let now = Instant::now();
        let tell_clock = host.clock_told.is_none_or(|t| now.saturating_duration_since(t) >= CLOCK_EVERY);
        if tell_clock {
            host.clock_told = Some(now);
        }
        let clock = self.runtime.server_time_now();
        let owner_news = self.assign_owners(&host);
        let voice: Vec<_> =
            said.iter().map(|(from, d)| encode(&json!({ "t": "voice", "p": bits(*from), "d": d }))).collect();
        let time = encode(&json!({ "t": "time", "s": clock }));
        for peer in &mut host.peers {
            let Some(player) = peer.player else { continue };
            if peer.conn.due_keep_alive(now) {
                peer.send(json!({ "t": "ka" }));
            }
            for (to, news) in &owner_news {
                if *to == player {
                    peer.send(news.clone());
                }
            }
            if tell_clock
                && !peer.fresh
                && let Some(time) = &time
            {
                peer.send_encoded(time.clone());
            }
            peer.hello_fast(host.udp.as_ref(), now);
            for ((from, _), line) in said.iter().zip(&voice) {
                if *from != player
                    && !peer.fresh
                    && peer.queue.is_empty()
                    && peer.conn.unsent_len() < SEND_AHEAD
                    && let Some(line) = line
                {
                    peer.conn.send_encoded(line);
                }
            }
        }
        let mut lines = std::mem::take(&mut self.chat.relay);
        let out = std::mem::take(&mut self.chat.out);
        if let Some(me) = self.avatars.iter().find(|a| !a.remote).map(|a| a.player) {
            lines.extend(out.into_iter().map(|s| (me, s)));
        }
        let chat: Vec<_> =
            lines.iter().map(|(from, s)| encode(&json!({ "t": "chat", "p": bits(*from), "s": s }))).collect();
        for peer in &mut host.peers {
            let Some(player) = peer.player else { continue };
            for ((from, _), line) in lines.iter().zip(&chat) {
                if *from != player
                    && !peer.fresh
                    && let Some(line) = line
                {
                    peer.send_encoded(line.clone());
                }
            }
        }
        self.share_log(&mut host);
        if host.peers.iter().all(|p| p.player.is_none()) {
            host.rewind.clear();
            // No one to send to: forget what was sent, so the first to join gets everything.
            host.replicator = None;
            host.priming = None;
            host.teleports.clear();
            for peer in &mut host.peers {
                peer.pump();
            }
            self.link = Link::Host(host);
            return;
        }
        host.rewind.record(&tree.borrow(), host.stamp.unwrap_or_else(host_clock));
        let mut teleports = std::mem::take(&mut host.teleports);
        teleports.extend(self.find_teleports());
        if host.streaming {
            self.serve_streamed(&mut host, teleports, messages);
            self.link = Link::Host(host);
            return;
        }
        let fresh = host.peers.iter().any(|p| p.fresh && p.player.is_some());
        let mut primed = None;
        if fresh && host.replicator.is_none() && host.priming.is_none() {
            let (tx, rx) = channel();
            host.priming = Some(rx);
            primed = Some(tx);
        }
        if host.replicator.is_none() && host.priming.is_none() && !fresh {
            host.replicator = Some(Replicator::sending(host.code));
        }
        if let Some(priming) = &host.priming {
            match priming.try_recv() {
                Ok(replicator) => {
                    host.replicator = Some(replicator);
                    host.priming = None;
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => host.priming = None,
            }
        }
        if let Some(replicator) = &mut host.replicator {
            replicator.split_motion = true;
        }
        let mut changes = host.replicator.as_mut().map(|r| {
            let ops = r.delta(&tree.borrow());
            StepChanges::new(r, ops, host.stamp.unwrap_or_else(host_clock))
        });
        let centres: HashMap<InstanceId, Vec3> = {
            let t = tree.borrow();
            host.peers.iter().filter_map(|p| p.player).filter_map(|p| Some((p, focus_of(&t, p)?))).collect()
        };
        // Everyone joining this step shares one copy of the world.
        let joining = host.peers.iter().filter(|p| p.fresh && p.player.is_some()).count();
        let mut worlds = if joining > 0 {
            let t = tree.borrow();
            // The logs are read up to here, in the copy: what changes again
            // from now on must be logged again.
            let _ = (t.touched_len(), t.moved_len());
            worlds_for(t.clone_to_follow(), host.code, joining, primed.take())
        } else {
            Vec::new()
        };
        let events = shared_events(&tree.borrow(), &messages);
        for peer in &mut host.peers {
            let Some(player) = peer.player else { continue };
            for (who, seq, pos, yaw) in &teleports {
                if *who == player {
                    peer.send(
                        json!({ "t": "teleport", "seq": seq, "pos": [pos.x, pos.y, pos.z], "yaw": yaw }),
                    );
                }
            }
            if peer.fresh {
                let t = tree.borrow();
                let services: Map<String, Json> = SHARED
                    .iter()
                    .filter_map(|c| Some((c.file_name().to_owned(), bits(t.service(*c)?))))
                    .collect();
                let total: usize = SHARED
                    .iter()
                    .filter_map(|c| t.service(*c))
                    .map(|s| t.descendants(s).map_or(0, |d| d.len()))
                    .sum();
                let actors = shared_actors(&t);
                peer.send(json!({ "t": "welcome", "services": services, "total": total, "actors": actors, "ka": true, "s": clock }));
                drop(t);
                if let Some(world) = worlds.pop() {
                    peer.send_world(world);
                }
                peer.send(json!({ "t": "you", "player": bits(player) }));
                peer.fresh = false;
            } else if let Some(changes) = &mut changes {
                let owned = &self.owners.owned;
                let theirs = |id| owned.get(&id).is_some_and(|o| o.player == player && o.heard);
                changes.send(peer, host.udp.as_ref(), now, centres.get(&player).copied(), theirs);
            }
            send_events(peer, player, &messages, &events, false, host.udp.as_ref(), now);
            peer.pump();
        }
        self.link = Link::Host(host);
    }

    /// [`serve_outgoing`](Self::serve_outgoing) for a game whose workspace
    /// streams: each player's computer gets its own share of the workspace.
    fn serve_streamed(
        &mut self,
        host: &mut Hosting,
        teleports: Vec<(InstanceId, u64, Vec3, f32)>,
        messages: Vec<NetMessage>,
    ) {
        let tree = self.runtime.tree().clone();
        let now = Instant::now();
        for (model, player, add) in self.runtime.take_persistent_players() {
            if let Some(peer) = host.peers.iter_mut().find(|p| p.player == Some(player)) {
                if add {
                    peer.persistent.insert(model);
                } else {
                    peer.persistent.remove(&model);
                }
            }
        }
        for (player, at, seconds) in self.runtime.take_stream_requests() {
            if let Some(peer) = host.peers.iter_mut().find(|p| p.player == Some(player)) {
                peer.stream_requests.push((at, now + Duration::from_secs_f32(seconds)));
            }
        }
        let t = tree.borrow();
        let ws = t.workspace();
        let radius = t
            .get_number(ws, Property::StreamingTargetRadius)
            .unwrap_or(1024.0)
            .max(t.get_number(ws, Property::StreamingMinRadius).unwrap_or(64.0)) as f32;
        let opportunistic = t.get_enum(ws, Property::StreamOutBehavior)
            == Some(playlibre_instance::EnumValue::StreamOutBehavior(StreamOutBehavior::Opportunistic));
        let keep = if opportunistic { radius * 1.5 } else { f32::INFINITY };
        let players = t
            .service(ClassKind::Players)
            .map(|p| t.children(p).unwrap_or_default().to_vec())
            .unwrap_or_default();
        let always: HashSet<InstanceId> =
            players.iter().filter_map(|p| t.get_ref(*p, Property::Character)).collect();
        host.chunks.refresh(&t, &always);
        let spawn = t
            .descendants_of_class(ws, ClassKind::SpawnLocation)
            .first()
            .and_then(|s| t.get_vec3(*s, Property::Position))
            .unwrap_or_default();
        let events = shared_events(&t, &messages);
        for peer in &mut host.peers {
            let Some(player) = peer.player else { continue };
            peer.stream_requests.retain(|(_, until)| *until > now);
            let mut points: Vec<Vec3> = peer.stream_requests.iter().map(|(at, _)| *at).collect();
            let centre = focus_of(&t, player).unwrap_or(spawn);
            points.push(centre);
            let far = radius.max(peer.reach);
            let focus = Focus {
                points,
                radius: far,
                near: radius,
                keep: if opportunistic || peer.stream.holds_over(&host.chunks, HOLD) {
                    far * 1.5
                } else {
                    keep
                },
                always: always.clone(),
                persistent: peer.persistent.clone(),
                budget: if peer.fresh { STREAM_FIRST } else { STREAM_STEP },
                chunks: &host.chunks,
            };
            for (who, seq, pos, yaw) in &teleports {
                if *who == player {
                    peer.send(
                        json!({ "t": "teleport", "seq": seq, "pos": [pos.x, pos.y, pos.z], "yaw": yaw }),
                    );
                }
            }
            let wait = !peer.fresh && peer.behind();
            if !wait && peer.fresh {
                let ops = peer.stream.delta_streamed(&t, &focus);
                let services: Map<String, Json> = SHARED
                    .iter()
                    .filter_map(|c| Some((c.file_name().to_owned(), bits(t.service(*c)?))))
                    .collect();
                peer.send(json!({ "t": "welcome", "services": services, "total": ops.len(), "actors": shared_actors(&t), "ka": true, "s": self.runtime.server_time_now() }));
                for line in world_lines(&ops) {
                    peer.queue.push_back(Out::Encoded(line));
                }
                peer.send(json!({ "t": "you", "player": bits(player) }));
                peer.fresh = false;
                // Moves seen while sending the world are in it already.
                peer.stream.take_motion(host.stamp.unwrap_or_else(host_clock));
            } else if !wait {
                let ops = peer.stream.delta_streamed(&t, &focus);
                let owned = &self.owners.owned;
                let theirs = |id| owned.get(&id).is_some_and(|o| o.player == player && o.heard);
                StepChanges::new(&mut peer.stream, ops, host.stamp.unwrap_or_else(host_clock)).send(
                    peer,
                    host.udp.as_ref(),
                    now,
                    None,
                    theirs,
                );
            }
            if !wait {
                for out in std::mem::take(&mut peer.held) {
                    peer.send_out(out);
                }
            }
            send_events(peer, player, &messages, &events, wait, host.udp.as_ref(), now);
            peer.pump();
        }
    }

    // --- Joined ------------------------------------------------------------

    /// Sends the host what scripts here fired and asked it.
    fn send_calls(&mut self, joined: &mut Joined) {
        let tree = self.runtime.tree().clone();
        for message in self.runtime.take_net_messages() {
            match message {
                NetMessage::ServerEvent { remote, mut args } => {
                    let Some(r) = joined.back.get(&remote).copied() else { continue };
                    joined.to_host(&mut args);
                    let fire = json!({ "t": "fire", "r": r, "a": args, "v": joined.timeline.shown().map(clock_json) });
                    let unreliable = playlibre_script::is_unreliable(&tree.borrow(), remote);
                    if !(unreliable && joined.send_fast(&fire, Instant::now())) {
                        joined.conn.send(&fire);
                        joined.called |= !unreliable;
                    }
                }
                NetMessage::Invoke { call, remote, mut args } => {
                    let Some(r) = joined.back.get(&remote).copied() else {
                        // Made here, so the server has never heard of it.
                        self.runtime.deliver_invoke_result(
                            call,
                            false,
                            json!("that RemoteFunction isn't on the server"),
                        );
                        continue;
                    };
                    if joined.conn.closed {
                        self.runtime.deliver_invoke_result(
                            call,
                            false,
                            json!("lost the connection to the server"),
                        );
                        continue;
                    }
                    joined.to_host(&mut args);
                    let seen = joined.timeline.shown().map(clock_json);
                    joined.conn.send(&json!({ "t": "invoke", "call": call, "r": r, "a": args, "v": seen }));
                    joined.calls.insert(call);
                    joined.called = true;
                }
                _ => {}
            }
        }
    }

    /// One step of a joined game: take in what the host sent, run our local
    /// scripts, and send our input and what our scripts sent.
    pub(crate) fn client_step(&mut self, dt: f32, input: CharacterInput) {
        let Link::Client(mut joined) = std::mem::take(&mut self.link) else { return };
        self.note_writes(true);
        let tree = self.runtime.tree().clone();
        let started = Instant::now();
        // What the player just did needn't wait for this step to be done.
        if joined.me.is_some() {
            self.send_calls(&mut joined);
            joined.send_now();
        }
        let read_before = joined.conn.bytes_read;
        let incoming = joined.conn.receive_all();
        let received = started.elapsed().as_secs_f64();
        let bytes_in = joined.conn.bytes_read - read_before;
        joined.inbox.extend(incoming);
        let mut applying = 0.0;
        let mut slowest_apply = 0.0f64;
        let mut ops_applied = 0u64;
        let mut marks: Vec<String> = Vec::new();
        let mut infos: Vec<String> = Vec::new();
        joined.clock.frames += 1;
        if !joined.clock.ready && joined.conn.ready() {
            joined.clock.ready = true;
            marks.push(joined.clock.mark("keys agreed with the host"));
        }
        let budget = if loading_screen() { LOADING_APPLY_BUDGET } else { APPLY_BUDGET };
        let began = web_time::Instant::now();
        while began.elapsed().as_secs_f64() + joined.script_cost * (ops_applied as f64) < budget.as_secs_f64()
            && let Some(incoming) = joined.inbox.pop_front()
        {
            let (mut message, mut typed) = match incoming {
                Incoming::Message(message) => (message, None),
                Incoming::Rep(ops) => (Json::Null, Some(ops)),
                Incoming::Moves(body) => {
                    let at = Instant::now();
                    self.note_writes(true);
                    if let Some(step) = joined.take_moves(&mut tree.borrow_mut(), &body, false) {
                        joined.taken.0 = joined.taken.0.max(step);
                    }
                    self.note_writes(false);
                    applying += at.elapsed().as_secs_f64();
                    continue;
                }
            };
            let kind =
                if typed.is_some() { "rep" } else { message.get("t").and_then(Json::as_str).unwrap_or("") };
            match kind {
                "ka" => joined.conn.keeps_alive = true,
                "own" => {
                    joined.take_own(&mut tree.borrow_mut(), &mut self.physics, &mut self.welds, &message);
                }
                // What the host's clock read when it sent this.
                "time" => {
                    if let Some(s) = message.get("s").and_then(Json::as_f64) {
                        let asked = message.get("c").and_then(Json::as_f64);
                        self.runtime.hear_server_clock(s, asked);
                    }
                }
                "mv" => {
                    let n = message.get("n").and_then(Json::as_u64).unwrap_or(0);
                    joined.moves_heard = true;
                    while joined.moves_on_way.front().is_some_and(|m| *m <= n) {
                        joined.moves_on_way.pop_front();
                    }
                    continue;
                }
                // The host's step the next `rep` line was written at.
                "at" => {
                    if let Some(step) = message.get("s").and_then(Json::as_u64) {
                        joined.stream_step = step;
                        joined.taken.0 = joined.taken.0.max(step);
                    }
                    joined.stream_clock = message.get("c").and_then(Json::as_f64);
                    if let Some(clock) = joined.stream_clock {
                        joined.timeline.heard(clock, host_clock());
                    }
                }
                "ended" => {
                    self.warn("The host ended the game".to_owned());
                    joined.reported = true;
                    joined.ended = true;
                    joined.conn.closed = true;
                }
                "welcome" => {
                    joined.conn.keeps_alive |= message.get("ka").and_then(Json::as_bool) == Some(true);
                    self.runtime.forget_server_clock();
                    if let Some(s) = message.get("s").and_then(Json::as_f64) {
                        self.runtime.hear_server_clock(s, None);
                    }
                    joined.total = message.get("total").and_then(Json::as_u64).unwrap_or(0) as usize;
                    joined.actors = message.get("actors").and_then(Json::as_u64).unwrap_or(0) as usize;
                    joined.got = 0;
                    if !joined.clock.welcomed {
                        if let Some(code) = joined.conn.safety_code().filter(|_| !joined.conn.is_local()) {
                            infos.push(format!(
                                "Connected. Safety code {code}: the host sees the same one unless someone is listening in"
                            ));
                        }
                        joined.clock.welcomed = true;
                        marks.push(joined.clock.mark(&format!(
                            "the host said hello, {} instances in the first batch,",
                            joined.total
                        )));
                    }
                    let t = tree.borrow();
                    let services =
                        message.get("services").and_then(Json::as_object).cloned().unwrap_or_default();
                    for (file_name, host_id) in services {
                        let (Some(class), Some(host_id)) =
                            (ClassKind::from_file_name(&file_name), host_id.as_u64())
                        else {
                            continue;
                        };
                        if let Some(id) = t.service(class) {
                            joined.ids.insert(host_id, id);
                            joined.back.insert(id, host_id);
                        }
                    }
                }
                "rep" => {
                    let ops = typed.take().unwrap_or_else(|| {
                        rep::from_json(message.get_mut("ops").map(Json::take).unwrap_or_default())
                    });
                    if joined.me.is_none() {
                        joined.got += ops.len();
                    }
                    let at = Instant::now();
                    self.note_writes(true);
                    joined.apply(&mut tree.borrow_mut(), &ops);
                    self.note_writes(false);
                    self.sound_restarts.append(&mut joined.played);
                    let took = at.elapsed().as_secs_f64();
                    let count = ops.len() as u64;
                    joined.conn.discard_ops(ops);
                    applying += took;
                    slowest_apply = slowest_apply.max(took);
                    ops_applied += count;
                    if !joined.clock.first {
                        joined.clock.first = true;
                        marks.push(joined.clock.mark("the first instances arrived"));
                    }
                }
                "you" => {
                    joined.me = message.get("player").and_then(Json::as_u64);
                    if !joined.clock.done {
                        joined.clock.done = true;
                        // What this frame has spent so far counts too.
                        let c = &joined.clock;
                        let receive = c.receive + received;
                        let apply = c.apply + applying;
                        marks.push(c.mark(&format!("the first batch is in ({} instances)", joined.got)));
                        marks.push(format!(
                            "⏱ Join: so far {:.1} MB from the host, {receive:.2} s taking it in, {apply:.2} s putting it in the world (slowest message {:.0} ms)",
                            (c.bytes + bytes_in) as f64 / 1_000_000.0,
                            c.slowest.max(slowest_apply) * 1000.0,
                        ));
                    }
                }
                "ask" => {
                    if let Some(ask) = message.get("a").filter(|a| a.is_object())
                        && self.host_asks.len() < 64
                    {
                        self.host_asks.push(ask.clone());
                    }
                }
                "logs" => self.sees_server_log = true,
                "log" if self.sees_server_log => {
                    for line in message.get("l").and_then(Json::as_array).into_iter().flatten() {
                        if self.server_log.len() >= LOG_BACKLOG {
                            break;
                        }
                        if let Some(entry) = log_from(line) {
                            self.server_log.push(entry);
                        }
                    }
                }
                "badge" => {
                    if let Some(id) = message.get("id").and_then(Json::as_str) {
                        self.earned_badges.push(id.chars().take(64).collect());
                    }
                }
                "kicked" => {
                    let why =
                        message.get("why").and_then(Json::as_str).unwrap_or("You were removed from the game");
                    self.warn(format!("The host removed you: {why}"));
                    joined.reported = true;
                    joined.turned_away = true;
                    joined.conn.closed = true;
                }
                "teleport" => {
                    let seq = message.get("seq").and_then(Json::as_u64).unwrap_or(0);
                    let pos = vec3_from(message.get("pos"));
                    let yaw = message.get("yaw").and_then(Json::as_f64).unwrap_or(0.0) as f32;
                    if let (Some(pos), Some(c), Some(local)) = (pos, self.character(), self.local()) {
                        let mut t = tree.borrow_mut();
                        let _ = t.set(c.root, Property::Position, PropertyValue::Vec3(pos));
                        let _ = t.set(
                            c.root,
                            Property::Orientation,
                            PropertyValue::Vec3(Vec3::new(0.0, yaw, 0.0)),
                        );
                        c.follow(&mut t, &mut self.avatars[local].body);
                        self.physics.set_velocity(c.root, Vec3::ZERO);
                    }
                    joined.teleports = joined.teleports.max(seq);
                }
                "event" => {
                    if let Some(remote) = message.get("r").and_then(|r| joined.local_of(r)) {
                        let mut args = message.get("a").cloned().unwrap_or(Json::Array(Vec::new()));
                        joined.to_local(&mut args);
                        let errors = self.runtime.deliver_client_event(remote, &args);
                        self.collect(errors);
                    }
                }
                "result" => {
                    let call = message.get("call").and_then(Json::as_u64).unwrap_or(0);
                    joined.calls.remove(&call);
                    let ok = message.get("ok").and_then(Json::as_bool).unwrap_or(false);
                    let mut values = message.get("a").cloned().unwrap_or(Json::Null);
                    joined.to_local(&mut values);
                    self.runtime.deliver_invoke_result(call, ok, values);
                }
                "voice" => {
                    let from = message.get("p").and_then(|p| joined.local_of(p));
                    let samples = message.get("d").and_then(Json::as_str).and_then(crate::voice::from_wire);
                    if let (Some(from), Some(samples)) = (from, samples) {
                        self.voice.hear(from, samples);
                    }
                }
                "chat" => {
                    let from = message.get("p").and_then(|p| joined.local_of(p));
                    let text = message.get("s").and_then(Json::as_str).and_then(crate::chat::clean);
                    if let (Some(from), Some(text)) = (from, text) {
                        self.chat.hear(from, text);
                    }
                }
                "file" => {
                    if let (Some(name), Some(text)) =
                        (message.get("n").and_then(Json::as_str), message.get("s").and_then(Json::as_str))
                    {
                        crate::pictures::keep_host_file(name, text.as_bytes());
                    }
                }
                "refused" => {
                    let why = message.get("why").and_then(Json::as_str).unwrap_or("no reason given");
                    joined.wrong_version |= why.contains("version");
                    joined.turned_away = true;
                    self.warn(format!("The game turned us away: {why}"));
                }
                _ => {}
            }
        }
        let waiting = joined.inbox.len();
        if joined.actors > 0
            && waiting == 0
            && joined.me.is_none()
            && !joined.conn.closed
            && began.elapsed() < budget / 2
        {
            self.runtime.make_lane_ahead(joined.actors);
        }
        if !joined.clock.done {
            let c = &mut joined.clock;
            c.receive += received;
            c.apply += applying;
            c.slowest = c.slowest.max(slowest_apply);
            c.bytes += bytes_in;
        }
        if !joined.watching {
            for line in infos {
                self.info(line);
            }
            for mark in marks {
                self.info(mark);
            }
        }
        if joined.conn.closed && !joined.conn.ready() && joined.conn.disagreed() {
            joined.wrong_version = true;
        }
        if !joined.conn.closed && joined.conn.gone_quiet(joined.silence, Instant::now()) {
            // The host went away without hanging up (or the network
            // between did): don't wait for ever.
            joined.conn.closed = true;
            joined.reported = true;
            self.warn("Lost the connection to the game: the host stopped answering".to_owned());
        }
        if joined.conn.closed && joined.inbox.is_empty() && !joined.reported {
            joined.reported = true;
            self.warn("Lost the connection to the game");
        }
        if joined.conn.closed && joined.inbox.is_empty() {
            // No answer is coming: calls waiting for one fail, and the
            // scripts that made them go on.
            for call in joined.calls.drain() {
                self.runtime.deliver_invoke_result(call, false, json!("lost the connection to the server"));
            }
        }

        self.adopt_player(&mut joined);
        self.note_writes(true);
        joined.glide(&mut tree.borrow_mut());
        // Our own character moves before the scripts run, so they see it
        // this frame where it is drawn.
        let ticks = self.physics.tick_due(dt);
        if ticks {
            self.physics.set_collision_rules(self.runtime.collision_rules());
        }
        let input = self.newest_input(input);
        let mut physics = 0.0;
        let own = self.avatars.iter().position(|a| !a.remote);
        if let Some(index) = own {
            self.advance_hold(index, dt);
            let at = Instant::now();
            let held = std::mem::take(&mut self.held);
            self.move_own_character(&mut joined, index, input, dt, &held);
            self.held = held;
            physics = at.elapsed().as_secs_f64();
            self.refresh_hotbar(index);
        }
        self.note_writes(false);
        let before_scripts = self.touched_now();

        let at = Instant::now();
        let mut changes = std::mem::take(&mut self.changes);
        self.take_changes(&mut changes);
        let errors = self.runtime.fire_changes(&changes);
        self.collect(errors);
        self.changes = changes;
        let mut change_events = at.elapsed().as_secs_f64();
        if ops_applied >= MEASURED_OPS {
            let each = change_events / ops_applied as f64;
            joined.script_cost = each.max(joined.script_cost * 0.9 + each * 0.1);
        }
        let at = Instant::now();
        let errors = self.runtime.advance(dt as f64);
        self.collect(errors);
        let mut scripts = at.elapsed().as_secs_f64();
        let at = Instant::now();
        self.settle_changes();
        change_events += at.elapsed().as_secs_f64();
        self.look(dt);
        let at = Instant::now();
        let errors = self.runtime.finish_step(dt as f64);
        self.collect(errors);
        scripts += at.elapsed().as_secs_f64();
        let at = Instant::now();
        self.settle_changes();
        self.camera_moved = self.runtime.take_camera_set();
        self.note_scripted(before_scripts);
        change_events += at.elapsed().as_secs_f64();
        let (held, on_heads, _) = self.welds.pose_joints(&mut tree.borrow_mut(), dt, &|id| {
            !joined.back.contains_key(&id) || joined.drives.contains(&id)
        });
        self.physics.set_on_heads(on_heads);
        joined.movers_wait += dt;
        if let Some(model) = joined.own_model.filter(|_| own.is_some()) {
            let mut t = tree.borrow_mut();
            self.welds.pose_joints_within(&mut t, model, &|id| !joined.back.contains_key(&id));
            if joined.owning || joined.riding.is_some() {
                self.welds.carry_within(&mut t, model, &|id| joined.heard.get(&id).copied());
            }
        }
        if own.is_none() {
            joined.riding = None;
        }
        if own.is_none() || !(joined.owning || joined.riding.is_some()) {
            let at = Instant::now();
            let mut t = tree.borrow_mut();
            if ticks {
                let mut others = self.replicated_loose(&mut joined, &t);
                others.extend(held.iter().copied());
                self.physics.set_assemblies(others, []);
            }
            self.move_given(&joined, &mut t, dt, ticks);
            self.push_local_parts(&mut joined, &mut t, None, ticks);
            self.physics.hear_touches([]);
            self.physics.step(&mut t, dt);
            self.welds.put_given(&mut t);
            physics += at.elapsed().as_secs_f64();
        }
        self.held = held;
        self.note_writes(false);
        joined.report_parts(&tree.borrow(), &self.physics, Instant::now());
        self.share_roots();
        self.runtime.set_velocities(self.physics.velocities().iter().map(|(k, v)| (*k, *v)).collect());
        self.runtime.set_angular_velocities(
            self.physics.angular_velocities().iter().map(|(k, v)| (*k, *v)).collect(),
        );
        // Explosions only flash here: the host does what they do.
        let at = Instant::now();
        let fresh: Vec<(InstanceId, Vec3, f32)> = {
            let t = tree.borrow();
            t.descendants_of_class(t.workspace(), ClassKind::Explosion)
                .into_iter()
                .filter(|e| !self.exploded.contains(e))
                .map(|e| {
                    let at = t.get_vec3(e, Property::Position).unwrap_or_default();
                    (e, at, t.get_number(e, Property::BlastRadius).unwrap_or(4.0) as f32)
                })
                .collect()
        };
        let explosion_scan = at.elapsed().as_secs_f64();
        for (explosion, position, radius) in fresh {
            self.exploded.insert(explosion);
            self.blasts.push(Blast { position, radius, age: 0.0 });
        }
        self.blasts.retain_mut(|b| {
            b.age += dt;
            b.age < crate::session::BLAST_TIME
        });
        self.emits.extend(self.runtime.take_emit_requests());
        crate::session::keep_newest(&mut self.emits, crate::session::MOST_EMITS);

        let t = &mut self.frame_times;
        t.frames += 1;
        t.receive += received;
        t.apply += applying;
        t.change_events += change_events;
        t.scripts += scripts;
        t.physics += physics;
        t.explosion_scan += explosion_scan;
        t.other += (started.elapsed().as_secs_f64()
            - received
            - applying
            - change_events
            - scripts
            - physics
            - explosion_scan)
            .max(0.0);
        t.bytes_in += bytes_in;
        t.ops_applied += ops_applied;
        t.slowest_apply = t.slowest_apply.max(slowest_apply);
        t.most_waiting = t.most_waiting.max(waiting);

        if joined.taken.0 > joined.taken.1 && joined.clock.frames % GOT_EVERY == 0 {
            joined.conn.send(&json!({ "t": "got", "s": joined.taken.0 }));
            joined.taken.1 = joined.taken.0;
        }
        // What came on the datagram lane: moves of the host's parts, and
        // unreliable events.
        let now = Instant::now();
        for body in joined.receive_fast(now) {
            if body.first() == Some(&snap::MARK) {
                self.note_writes(true);
                joined.take_moves(&mut tree.borrow_mut(), &body, true);
                self.note_writes(false);
                continue;
            }
            let Ok(message) = serde_json::from_slice::<Json>(&body) else { continue };
            if message.get("t").and_then(Json::as_str) == Some("event") {
                let remote = message.get("r").and_then(|r| joined.local_of(r));
                if let Some(remote) = remote.filter(|r| playlibre_script::is_unreliable(&tree.borrow(), *r)) {
                    let mut args = message.get("a").cloned().unwrap_or(Json::Array(Vec::new()));
                    joined.to_local(&mut args);
                    let errors = self.runtime.deliver_client_event(remote, &args);
                    self.collect(errors);
                }
            }
        }
        joined.send_acks(now);

        let input = CharacterInput { face: None, ..input };
        // (Steering changes every frame while the camera turns; the buttons
        // go at once.)
        let due = joined.sent_input.is_none_or(|(was, at)| {
            was != input
                && ((was.jump, was.throttle, was.steer) != (input.jump, input.throttle, input.steer)
                    || now.saturating_duration_since(at) >= TURNS_EVERY)
        });
        if due {
            joined.sent_input = Some((input, now));
            joined.conn.send(&move_json(input));
        }
        self.send_calls(&mut joined);
        let out = std::mem::take(&mut self.voice.out);
        if joined.me.is_some() {
            for d in out {
                joined.conn.send(&json!({ "t": "voice", "d": d }));
            }
        }
        crate::pictures::use_host_files(true);
        for names in crate::pictures::take_host_wants().chunks(64) {
            joined.conn.send(&json!({ "t": "files", "n": names }));
        }
        let out = std::mem::take(&mut self.chat.out);
        if joined.me.is_some() {
            for s in out {
                joined.conn.send(&json!({ "t": "chat", "s": s }));
            }
        }
        let now = Instant::now();
        if joined.clock.welcomed && joined.clock_ask_due(now) {
            joined.conn.send(&json!({ "t": "clock", "c": playlibre_script::ScriptRuntime::local_clock() }));
        }
        if joined.conn.due_keep_alive(now) {
            joined.conn.send(&json!({ "t": "ka" }));
        }
        joined.send_now();
        self.link = Link::Client(joined);
    }

    /// On the host: a joined player's computer says where its character is.
    /// A joined computer saying where its character went. A move further
    /// than the character could have gone is refused: the character stays,
    /// and the teleport returned puts it back on that computer too.
    fn remote_move(&mut self, index: usize, message: &Json, now: Instant) {
        let tree = self.runtime.tree().clone();
        let avatar = &self.avatars[index];
        let Some(c) = avatar.character else { return };
        let current = message.get("m").and_then(Json::as_u64) == Some(c.model.to_bits());
        let seq = message.get("seq").and_then(Json::as_u64).unwrap_or(0);
        if !current || seq != avatar.teleports || !avatar.moves_itself(&tree.borrow()) {
            return;
        }
        let Some(pos) =
            vec3_from(message.get("pos")).filter(|p| [p.x, p.y, p.z].iter().all(|v| v.abs() <= MAX_COORD))
        else {
            return;
        };
        let vel =
            vec3_from(message.get("vel")).filter(|v| [v.x, v.y, v.z].iter().all(|v| v.abs() <= MAX_COORD));
        let yaw = message.get("yaw").and_then(Json::as_f64).filter(|y| y.is_finite()).unwrap_or(0.0) as f32;
        let on = message.get("part").and_then(Json::as_u64).zip(vec3_from(message.get("at")));
        let on = on.map(|(part, at)| (InstanceId::from_bits(part), at));
        let pos = self.avatars[index].ride.put(&tree.borrow(), pos, on, now);
        {
            let mut t = tree.borrow_mut();
            let _ = t.set(c.root, Property::Position, PropertyValue::Vec3(pos));
            let _ = t.set(c.root, Property::Orientation, PropertyValue::Vec3(Vec3::new(0.0, yaw, 0.0)));
        }
        let v = vel.unwrap_or_default();
        self.physics.set_velocity(c.root, v);
        let avatar = &mut self.avatars[index];
        avatar.moved_to = Some(pos);
        avatar.footing = message.get("on").and_then(Json::as_u64).map_or_else(
            || if v.y.abs() < 1.0 { Footing::Ground } else { Footing::Air },
            Footing::from_number,
        );
    }

    /// On the host: joined players' characters that something here moved
    /// (a script, a respawn) since their computer last said where they
    /// were. Each gets a new teleport number, and later moves from before it
    /// are ignored.
    fn find_teleports(&mut self) -> Vec<(InstanceId, u64, Vec3, f32)> {
        let tree = self.runtime.tree().clone();
        let t = tree.borrow();
        let mut found = Vec::new();
        for avatar in &mut self.avatars {
            if !avatar.moves_itself(&t) {
                avatar.left = avatar.seating.seat();
                avatar.moved_to = None;
                continue;
            }
            let Some(c) = avatar.character else { continue };
            let Some(pos) = t.get_vec3(c.root, Property::Position) else { continue };
            // A script put them somewhere as they got up.
            let put = avatar
                .left
                .take()
                .and_then(|seat| crate::seat::place_on(&t, seat))
                .filter(|(at, _)| (*at - pos).length() > OFF_SEAT)
                .map(|(at, _)| at);
            match avatar.moved_to.or(put) {
                Some(at) if (at - pos).length() > 0.05 => {
                    avatar.teleports += 1;
                    avatar.moved_to = Some(pos);
                    let yaw = crate::character::upright_yaw(
                        t.get_vec3(c.root, Property::Orientation).unwrap_or_default(),
                    );
                    found.push((avatar.player, avatar.teleports, pos, yaw));
                }
                Some(_) => {}
                None => avatar.moved_to = Some(pos),
            }
        }
        found
    }

    fn take_part_moves(&mut self, player: InstanceId, near: Option<Vec3>, message: &Json) {
        use crate::own::{KEEP, MOST_SPEED, MOST_SPIN};
        let cap = |v: Vec3, most: f32| {
            let l = v.length();
            if l > most { v * (most / l) } else { v }
        };
        let tree = self.runtime.tree().clone();
        let now = Instant::now();
        let seat = self.avatar_of(player).and_then(|i| self.avatars[i].seating.seat());
        let driven = seat.map(|s| self.welds.root_for(s));
        let unit = driven.and_then(|root| self.owners.owned.get(&root)).map(|o| o.unit);
        let mut t = tree.borrow_mut();
        for row in message.get("p").and_then(Json::as_array).into_iter().flatten() {
            let Some(row) = row.as_array().filter(|r| r.len() == 13) else { continue };
            let Some(part) = row[0].as_u64().map(InstanceId::from_bits) else { continue };
            let Some(owned) = self.owners.owned.get_mut(&part).filter(|o| o.player == player) else {
                continue;
            };
            let v: Vec<f32> = row[1..]
                .iter()
                .filter_map(Json::as_f64)
                .map(|x| x as f32)
                .filter(|x| x.is_finite())
                .collect();
            if v.len() != 12 {
                continue;
            }
            let pos = Vec3::new(v[0], v[1], v[2]);
            if near.is_none_or(|n| (n - pos).length() > KEEP * 2.0) && Some(owned.unit) != unit {
                continue;
            }
            let from = owned.placed.0;
            let travel =
                owned.travel.get_or_insert_with(|| Allowance::new(MOST_SPEED, MOST_SPEED * 0.5, now));
            let through = driven == Some(part) && wall_across(&t, &self.physics, from, pos);
            if through || !travel.spend(travelled(from, pos), now) {
                self.owners.refused.insert(part);
                continue;
            }
            let _ = t.set(part, Property::Position, PropertyValue::Vec3(pos));
            let _ = t.set(part, Property::Orientation, PropertyValue::Vec3(Vec3::new(v[3], v[4], v[5])));
            let (Some(p), Some(o)) =
                (t.get_vec3(part, Property::Position), t.get_vec3(part, Property::Orientation))
            else {
                continue;
            };
            owned.placed = (p, o);
            owned.velocity = cap(Vec3::new(v[6], v[7], v[8]), MOST_SPEED);
            owned.spin = cap(Vec3::new(v[9], v[10], v[11]), MOST_SPIN);
            owned.heard = true;
            self.welds.put_on(&mut t, part);
        }
    }

    fn assign_owners(&mut self, host: &Hosting) -> Vec<(InstanceId, Json)> {
        use crate::own::{COOL, Candidate, EVERY, KEEP, MOST, MOST_PARTS, Owned, choose, unit};
        let tree = self.runtime.tree().clone();
        let now = Instant::now();
        for (part, owner) in self.runtime.take_owner_requests() {
            let root = self.welds.root_for(part);
            match owner {
                Some(o) => self.owners.explicit.insert(root, o),
                None => self.owners.explicit.remove(&root),
            };
        }
        let t = tree.borrow();
        let ws = t.workspace();
        let joined: HashSet<InstanceId> =
            host.peers.iter().filter(|p| !p.fresh && !p.conn.closed).filter_map(|p| p.player).collect();
        let players: Vec<Candidate> = self
            .avatars
            .iter()
            .filter_map(|a| {
                let c = a.character.filter(|c| !c.is_dead(&t))?;
                let at = t.get_vec3(c.root, Property::Position)?;
                Some(Candidate { player: a.player, at, remote: a.remote && joined.contains(&a.player) })
            })
            .collect();
        let (welds, physics) = (&self.welds, &self.physics);
        let mut drops: Vec<(InstanceId, InstanceId)> = Vec::new();
        let mut adds: Vec<(InstanceId, InstanceId)> = Vec::new();
        let mut pushes: Vec<(InstanceId, Json)> = Vec::new();
        let crate::own::Owners { owned, cool, pushed, explicit, frame, loose, refused, seats } =
            &mut self.owners;
        let mut gone: HashMap<InstanceId, bool> = HashMap::new();
        cool.retain(|_, until| *until > now);
        for (part, push) in std::mem::take(pushed) {
            let Some(o) = owned.get_mut(&part) else {
                if cool.contains_key(&part) {
                    cool.insert(part, now + COOL);
                }
                continue;
            };
            if !o.pushed(now) {
                gone.insert(o.unit, true);
                continue;
            }
            let row = |v: Option<Vec3>| {
                let v3 = v.unwrap_or_default();
                [f32::from(v.is_some()), v3.x, v3.y, v3.z]
            };
            let (set, add, spin) = (row(push.set), push.add, row(push.spin));
            let numbers = set.into_iter().chain([add.x, add.y, add.z]).chain(spin).map(short);
            pushes.push((o.player, std::iter::once(json!(bits(part))).chain(numbers).collect()));
        }
        explicit.retain(|part, _| t.exists(*part) && !t.is_destroyed(*part).unwrap_or(true));
        for (part, o) in owned.iter() {
            let live = t.exists(*part)
                && !t.is_destroyed(*part).unwrap_or(true)
                && t.get_bool(*part, Property::Anchored) == Some(false)
                && t.is_descendant_of(*part, ws).unwrap_or(false)
                && !welds.is_carried(*part)
                && players.iter().any(|c| c.player == o.player && c.remote);
            let moved = o.heard
                && t.pose(*part).is_some_and(|(p, r)| {
                    (p - o.placed.0).length() > 0.01 || (r - o.placed.1).length() > 0.01
                });
            if !live || moved || refused.contains(part) {
                *gone.entry(o.unit).or_default() |= live;
            }
        }
        refused.clear();
        owned.retain(|part, o| {
            let Some(cools) = gone.get(&o.unit) else { return true };
            if *cools {
                cool.insert(*part, now + COOL);
            }
            drops.push((o.player, *part));
            false
        });
        let sitting: Vec<(InstanceId, InstanceId)> =
            self.avatars.iter().filter_map(|a| Some((a.seating.seat()?, a.player))).collect();
        let sat = *seats != sitting;
        *frame = frame.wrapping_add(1);
        if (sat || (*frame).is_multiple_of(EVERY)) && players.iter().any(|c| c.remote) {
            let held = |p: InstanceId| t.get_bool(p, Property::Anchored) != Some(false);
            let mut links: HashMap<InstanceId, Vec<InstanceId>> = HashMap::new();
            for (a, b) in physics.joined_pairs() {
                let (a, b) = (welds.root_for(a), welds.root_for(b));
                if a != b && !held(a) && !held(b) {
                    links.entry(a).or_default().push(b);
                    links.entry(b).or_default().push(a);
                }
            }
            let drivers: HashMap<InstanceId, InstanceId> = sitting
                .iter()
                .filter(|(seat, _)| t.class(*seat) == Ok(ClassKind::VehicleSeat))
                .map(|(seat, player)| (welds.root_for(*seat), *player))
                .collect();
            let asked: HashMap<InstanceId, Option<InstanceId>> =
                explicit.iter().map(|(part, owner)| (welds.root_for(*part), *owner)).collect();
            let mut count: HashMap<InstanceId, usize> = HashMap::new();
            for o in owned.values() {
                *count.entry(o.player).or_default() += 1;
            }
            let loose = loose.update(&t);
            let first = drivers.keys().copied().filter(|root| loose.contains(root));
            let all: Vec<InstanceId> = first.chain(loose.iter().copied()).collect();
            let mut seen: HashSet<InstanceId> = HashSet::new();
            for part in all {
                if seen.contains(&part) || welds.is_carried(part) {
                    continue;
                }
                let Some(pos) = t.get_vec3(part, Property::Position) else { continue };
                let near = players.iter().any(|c| c.remote && (c.at - pos).length() <= KEEP);
                if !near
                    && !owned.contains_key(&part)
                    && !drivers.contains_key(&part)
                    && !asked.contains_key(&part)
                {
                    continue;
                }
                let roots = unit(part, &links);
                seen.extend(&roots);
                let current = roots.iter().find_map(|r| owned.get(r)).map(|o| o.player);
                let wanted = roots.iter().find_map(|r| asked.get(r).copied());
                let driver = roots.iter().find_map(|r| drivers.get(r)).copied();
                let with: Vec<(InstanceId, Vec<InstanceId>)> = roots
                    .iter()
                    .map(|root| {
                        let mut parts: Vec<InstanceId> = welds.carried_by(*root).collect();
                        parts.sort_unstable();
                        (*root, parts)
                    })
                    .collect();
                let size = with.iter().map(|(_, parts)| parts.len() + 1).sum::<usize>();
                let free = (size <= MOST_PARTS || driver.is_some())
                    && !roots.iter().any(|r| cool.contains_key(r))
                    && with
                        .iter()
                        .flat_map(|(root, parts)| parts.iter().chain([root]))
                        .all(|p| crate::own::free_part(&t, *p));
                let want = match (free, wanted, driver) {
                    (false, ..) => None,
                    (_, None, Some(driver)) => {
                        players.iter().find(|c| c.player == driver && c.remote).map(|c| c.player)
                    }
                    _ => choose(current, pos, &players, wanted),
                };
                let same = with.iter().all(|(root, parts)| {
                    owned.get(root).map(|o| (o.player, o.unit)) == want.map(|p| (p, roots[0]))
                        && owned.get(root).is_none_or(|o| o.parts == *parts)
                });
                if same {
                    continue;
                }
                for root in &roots {
                    if let Some(o) = owned.remove(root) {
                        *count.entry(o.player).or_default() -= 1;
                        drops.push((o.player, *root));
                    }
                }
                let Some(p) = want else { continue };
                let n = count.entry(p).or_default();
                if *n + roots.len() > MOST && driver.is_none() {
                    continue;
                }
                *n += roots.len();
                for (root, parts) in with {
                    owned.insert(
                        root,
                        Owned {
                            player: p,
                            heard: false,
                            placed: t.pose(root).unwrap_or_default(),
                            velocity: physics.velocity(root),
                            spin: physics.angular_velocity(root),
                            unit: roots[0],
                            parts,
                            travel: None,
                            pushes: None,
                        },
                    );
                    adds.push((p, root));
                }
            }
        }
        *seats = sitting;
        if drops.is_empty() && adds.is_empty() && pushes.is_empty() {
            return Vec::new();
        }
        #[derive(Default)]
        struct News {
            add: Vec<Json>,
            with: Vec<Json>,
            drop: Vec<Json>,
            push: Vec<Json>,
        }
        let mut news: HashMap<InstanceId, News> = HashMap::new();
        let flat = |(p, o): (Vec3, Vec3)| [p.x, p.y, p.z, o.x, o.y, o.z];
        for (player, part) in &drops {
            let mut row = vec![json!(bits(*part))];
            row.extend(flat(t.pose(*part).unwrap_or_default()).map(exact));
            news.entry(*player).or_default().drop.push(Json::Array(row));
        }
        for (player, part) in &adds {
            let Some(own) = owned.get(part) else { continue };
            let (v, w) = (own.velocity, own.spin);
            let mut row = vec![json!(bits(*part))];
            row.extend(flat(own.placed).into_iter().chain([v.x, v.y, v.z, w.x, w.y, w.z]).map(exact));
            let news = news.entry(*player).or_default();
            news.add.push(Json::Array(row));
            let mut with = vec![json!(bits(own.unit)), json!(bits(*part))];
            for p in &own.parts {
                let offset = welds.offset_of(*p).unwrap_or_default();
                let mut row = vec![json!(bits(*p))];
                row.extend(flat((offset.pos, offset.rot.to_orientation())).map(exact));
                with.push(Json::Array(row));
            }
            news.with.push(Json::Array(with));
        }
        for (player, row) in pushes {
            news.entry(player).or_default().push.push(row);
        }
        drop(t);
        if !drops.is_empty() || !adds.is_empty() {
            self.runtime.set_network_owners(self.owners.owners());
        }
        news.into_iter()
            .map(|(player, n)| {
                (player, json!({ "t": "own", "add": n.add, "with": n.with, "drop": n.drop, "push": n.push }))
            })
            .collect()
    }

    /// On a joined computer: walks our own character here, straight away,
    /// and tells the host where it got to. Everything else stays where the
    /// host puts it.
    /// The loose parts the host moves: here they only follow what it sends.
    fn replicated_loose(&self, joined: &mut Joined, t: &InstanceTree) -> HashSet<InstanceId> {
        let owned = joined.owned_parts();
        let back = &joined.back;
        joined
            .loose
            .update(t)
            .iter()
            .copied()
            .filter(|p| back.contains_key(p) && !owned.contains(p))
            .collect()
    }

    /// Scripts' pushes on the parts this computer moves: its own character
    /// and the loose parts its scripts made.
    /// Movers push when a physics tick comes (`ticks`), for all the time
    /// since the last.
    fn push_local_parts(
        &mut self,
        joined: &mut Joined,
        t: &mut InstanceTree,
        own: Option<InstanceId>,
        ticks: bool,
    ) {
        let mut belts = Vec::new();
        for (id, request) in self.runtime.take_velocity_requests() {
            let ours = !joined.back.contains_key(&id)
                || joined.drives.contains(&id)
                || own.is_some_and(|m| t.is_descendant_of(id, m).unwrap_or(false));
            let root = self.welds.assembly_root(t, id);
            if t.get_bool(root, Property::Anchored) == Some(true) {
                belts.extend([id, root].map(|part| (part, request)));
                continue;
            }
            let id = self.moved_by(t, id);
            if !ours || t.get_bool(id, Property::Anchored) != Some(false) {
                continue;
            }
            match request {
                playlibre_script::VelocityRequest::Set(v) => self.physics.set_velocity(id, v),
                playlibre_script::VelocityRequest::Add(dv) => {
                    let v = self.physics.velocity(id) + dv;
                    self.physics.set_velocity(id, v);
                }
                playlibre_script::VelocityRequest::Spin(spin) => self.physics.set_angular_velocity(id, spin),
            }
        }
        for (part, request) in belts {
            match request {
                playlibre_script::VelocityRequest::Set(v) => {
                    self.physics.set_belt(t, part, playlibre_script::names::BELT, v);
                }
                playlibre_script::VelocityRequest::Spin(v) => {
                    self.physics.set_belt(t, part, playlibre_script::names::BELT_SPIN, v);
                }
                playlibre_script::VelocityRequest::Add(_) => {}
            }
        }
        if ticks {
            let goals = self.runtime.drag_goals();
            let dt = std::mem::take(&mut joined.movers_wait);
            let mut ties = crate::movers::apply(t, &self.welds, &mut self.physics, &goals, dt);
            if joined.drives.is_empty() {
                self.physics.set_joints(Vec::new());
            } else {
                let ours = |p: InstanceId| joined.drives.contains(&p);
                ties.retain(|j| ours(j.part0) || ours(j.part1));
                self.hinges.before_physics(t, &mut self.physics, dt, ties, &self.welds, &ours);
            }
        }
    }

    /// On a joined computer: readies the parts it moves for physics.
    fn move_given(&mut self, joined: &Joined, t: &mut InstanceTree, dt: f32, ticks: bool) {
        if !joined.drives.is_empty() {
            crate::seat::drive_vehicles(t, &mut self.physics, dt, &|seat| {
                joined.drives.contains(&seat).then(|| self.welds.root_for(seat))
            });
        }
        if ticks {
            self.welds.hold_given(t, &mut self.physics);
        }
    }

    /// The seat our own character drives from here: one of the parts we move.
    fn driven_seat(&self, joined: &Joined, t: &InstanceTree, c: Character) -> Option<InstanceId> {
        t.get_ref(c.humanoid, Property::SeatPart).filter(|s| joined.drives.contains(s) && !c.is_dead(t))
    }

    /// Drives the vehicle our own character `c` sits in, and keeps everyone in it on their seats.
    fn drive_own(
        &mut self,
        joined: &mut Joined,
        t: &mut InstanceTree,
        (c, seat): (Character, InstanceId),
        input: CharacterInput,
        dt: f32,
        held: &[InstanceId],
    ) {
        if t.class(seat) == Ok(ClassKind::VehicleSeat) {
            let (throttle, steer) = crate::seat::vehicle_input(t, seat, &input);
            crate::seat::set_controls(t, seat, throttle, steer);
        }
        let ticks = self.physics.tick_due(dt);
        let people: Vec<(InstanceId, Option<InstanceId>)> = t
            .service(ClassKind::Players)
            .map(|players| t.children(players).unwrap_or_default())
            .unwrap_or_default()
            .iter()
            .filter_map(|player| t.get_ref(*player, Property::Character))
            .map(|model| {
                let humanoid = t.find_first_child_of_class(model, ClassKind::Humanoid).ok().flatten();
                (model, humanoid.and_then(|h| t.get_ref(h, Property::SeatPart)))
            })
            .collect();
        if ticks {
            self.carry_others(joined, t, c, held);
            let solid = |p: &InstanceId| t.get_bool(*p, Property::CanCollide) == Some(true);
            let bodies: Vec<InstanceId> = people
                .iter()
                .flat_map(|(model, _)| t.descendants_of_class(*model, ClassKind::Part))
                .filter(solid)
                .collect();
            for part in joined.drives.iter().filter(|p| solid(p)) {
                for body in &bodies {
                    self.physics.pass_through(*part, *body);
                }
            }
        }
        self.move_given(joined, t, dt, ticks);
        self.push_local_parts(joined, t, Some(c.model), ticks);
        self.physics.carry(c.root, &[]);
        self.physics.hear_touches([]);
        self.physics.set_own(None);
        self.physics.step(t, dt);
        self.welds.put_given(t);
        for (model, seat) in people {
            let Some(seat) = seat.filter(|s| joined.drives.contains(s)) else { continue };
            let Ok(Some(root)) = t.find_first_child(model, playlibre_script::names::character::ROOT_PART)
            else {
                continue;
            };
            let (Some(to), Some(from)) = (crate::seat::place_on(t, seat), t.pose(root)) else { continue };
            if to == from {
                self.physics.ride(t, root, seat);
                continue;
            }
            let frame = |(p, o): (Vec3, Vec3)| CFrame::new(p, Rotation::from_orientation(o));
            let by = frame(to) * frame(from).inverse();
            for part in t.descendants_of_class(model, ClassKind::Part) {
                let Some(at) = t.pose(part) else { continue };
                let at = by * frame(at);
                let (p, o) = if part == root { to } else { (at.pos, at.rot.to_orientation()) };
                let _ = t.set_pose(part, p, o);
            }
            self.physics.ride(t, root, seat);
        }
    }

    /// Tells physics what our own character `c` meets this tick: the loose
    /// parts the host moves stand still here.
    fn carry_others(&mut self, joined: &mut Joined, t: &InstanceTree, c: Character, held: &[InstanceId]) {
        let mut others = self.replicated_loose(joined, t);
        others.remove(&c.root);
        others.extend(held.iter().copied());
        others.extend(self.welds.all_carried());
        // Other players' characters are where the host last put
        // them. Bumping into them here as well as on the host made
        // two players on one spot push each other up into the sky,
        // so here our character passes through them and the host
        // alone sorts out who stands where.
        let theirs: Vec<(InstanceId, InstanceId)> = t
            .service(ClassKind::Players)
            .map(|players| t.children(players).unwrap_or_default())
            .unwrap_or_default()
            .iter()
            .filter_map(|player| t.get_ref(*player, Property::Character))
            .filter(|model| *model != c.model)
            .flat_map(|model| t.descendants_of_class(model, ClassKind::Part))
            .map(|part| (c.root, part))
            .chain(joined.along.iter().map(|part| (c.root, *part)))
            .collect();
        self.physics.set_assemblies(others, theirs);
    }

    /// Has the part the host moves under `root`, our own character's, carry it along.
    fn ride(&mut self, joined: &Joined, t: &InstanceTree, root: InstanceId, dt: f32) {
        let Some(part) = self.physics.standing_on(root) else { return };
        let Some(at) = t.get_vec3(root, Property::Position) else { return };
        let base = self.welds.assembly_root(t, part);
        let v = if t.get_bool(base, Property::Anchored) == Some(true) {
            self.physics.surface_velocity(t, base, at)
        } else if let Some(track) = joined.glide.get(&part) {
            if in_body(t, part) { Vec3::ZERO } else { track.carries(at, dt) }
        } else {
            return;
        };
        self.physics.set_ground(root, v);
    }

    fn move_own_character(
        &mut self,
        joined: &mut Joined,
        index: usize,
        input: CharacterInput,
        dt: f32,
        held: &[InstanceId],
    ) {
        let tree = self.runtime.tree().clone();
        let requests = self.runtime.take_move_requests();
        let Some(c) = self.avatars[index].character else {
            joined.owning = false;
            joined.riding = None;
            self.welds.along.clear();
            joined.take_along(&mut tree.borrow_mut(), &[]);
            return;
        };
        joined.own_model = Some(c.model);
        let mut input = input;
        let mut walks_ended = Vec::new();
        let mut asked = false;
        for (humanoid, request) in requests {
            if humanoid == c.humanoid {
                asked = matches!(request, playlibre_script::MoveRequest::Along(_));
                walks_ended.extend(self.npcs.ask(humanoid, request).map(|h| (h, false)));
            }
        }
        self.npcs.follow_parts(&tree.borrow());
        let pos = tree.borrow().get_vec3(c.root, Property::Position);
        let by = (asked, self.controls_steer());
        walks_ended.extend(self.npcs.steer(c.humanoid, pos, &mut input, by).map(|h| (h, false)));
        self.runtime.watch_moves(Some(c.root));
        let mut warped = self.runtime.take_watched_moved();
        if let Some((pos, yaw, v)) = joined.carry_on.take() {
            let mut t = tree.borrow_mut();
            if !c.is_dead(&t) && t.get_ref(c.humanoid, Property::SeatPart).is_none() {
                let _ = t.set(c.root, Property::Position, PropertyValue::Vec3(pos));
                let _ = t.set(c.root, Property::Orientation, PropertyValue::Vec3(Vec3::new(0.0, yaw, 0.0)));
                c.follow(&mut t, &mut self.avatars[index].body);
                self.physics.set_velocity(c.root, v);
                warped = true;
            }
        }
        if joined.owning && self.welds.changed_within() {
            // What scripts welded on since comes along from the start.
            self.welds.carry_within(&mut tree.borrow_mut(), c.model, &|id| joined.heard.get(&id).copied());
        }
        let riding = self.driven_seat(joined, &tree.borrow(), c);
        if let Some(left) = joined.riding.filter(|s| riding != Some(*s) && joined.drives.contains(s)) {
            crate::seat::set_controls(&mut tree.borrow_mut(), left, 0.0, 0.0);
        }
        joined.riding = riding;
        if let Some(seat) = riding {
            self.drive_own(joined, &mut tree.borrow_mut(), (c, seat), input, dt, held);
        }
        joined.owning = {
            let mut t = tree.borrow_mut();
            let owning = !c.is_dead(&t) && t.get_ref(c.humanoid, Property::SeatPart).is_none();
            if owning {
                if t.get_bool(c.humanoid, Property::Jump) == Some(true) {
                    input.jump = true;
                    let _ = t.set(c.humanoid, Property::Jump, PropertyValue::Bool(false));
                }
                let ticks = self.physics.tick_due(dt);
                if ticks {
                    self.carry_others(joined, &t, c, held);
                }
                self.move_given(joined, &mut t, dt, ticks);
                self.push_local_parts(joined, &mut t, Some(c.model), ticks);
                self.ride(joined, &t, c.root, dt);
                c.drive(&t, &mut self.physics, input, dt);
                c.share_moving(&mut t, &self.physics);
                self.physics.hear_touches([]);
                self.physics.set_own(Some(c.root));
                self.physics.step(&mut t, dt);
                self.ride(joined, &t, c.root, dt);
            }
            owning
        };
        walks_ended
            .extend(self.npcs.finish_walks(&tree.borrow(), dt, |h| (h == c.humanoid).then_some(c.root)));
        // The body is posed on its root below; until then only the walk's
        // handlers see it, and nothing poses the dead.
        if joined.owning && (!walks_ended.is_empty() || c.is_dead(&tree.borrow())) {
            c.follow(&mut tree.borrow_mut(), &mut self.avatars[index].body);
        }
        for (humanoid, reached) in walks_ended {
            let errors = self.runtime.move_finished(humanoid, reached);
            self.collect(errors);
        }
        self.pose_character(index, input, dt);
        self.welds.pose_joints_within(&mut tree.borrow_mut(), c.model, &|id| !joined.back.contains_key(&id));
        if !joined.owning && riding.is_none() {
            self.welds.along.clear();
            joined.take_along(&mut tree.borrow_mut(), &[]);
            return;
        }
        self.welds.carry_within(&mut tree.borrow_mut(), c.model, &|id| joined.heard.get(&id).copied());
        joined.take_along(&mut tree.borrow_mut(), &self.welds.along);
        if riding.is_some() {
            return;
        }
        let (Some(model), Some(pos)) =
            (joined.back.get(&c.model).copied(), tree.borrow().get_vec3(c.root, Property::Position))
        else {
            return;
        };
        let now = Instant::now();
        let fast = joined.fast_up(now);
        if !warped && !fast && !joined.move_due() {
            return;
        }
        let yaw = crate::character::upright_yaw(
            tree.borrow().get_vec3(c.root, Property::Orientation).unwrap_or_default(),
        );
        let v = self.physics.velocity(c.root);
        let on = Footing::of(&tree.borrow(), &self.physics, c) as u8;
        let row = [pos.x, pos.y, pos.z, yaw, v.x, v.y, v.z, f32::from(on)];
        if !warped
            && joined.last_move.is_some_and(|(at, was)| {
                let every = match was {
                    _ if was[..3] != row[..3] => STEPS_EVERY,
                    _ if was == row => MOVES_EVERY,
                    _ => TURNS_EVERY,
                };
                now.saturating_duration_since(at) < every
            })
        {
            return;
        }
        joined.moves += 1;
        joined.warps += u64::from(warped);
        if let Some(part) = self.physics.standing_on(c.root) {
            joined.on = Some(part);
        }
        let at = joined.on.and_then(|part| crate::ride::spot_on(&tree.borrow(), part, pos));
        joined.on = joined.on.filter(|_| at.is_some());
        let part = joined.on.and_then(|part| joined.back.get(&part)).copied();
        if !warped {
            let body = snap::write_move(&snap::Move {
                model,
                seq: joined.teleports,
                n: joined.moves,
                warps: joined.warps,
                pos: [pos.x, pos.y, pos.z],
                yaw,
                vel: [v.x, v.y, v.z],
                on,
                part,
                at: at.map(|p| [p.x, p.y, p.z]),
            });
            if let Some(body) = body {
                if fast && joined.send_fast_bytes(&body, now) {
                    joined.last_move = Some((now, row));
                    return;
                }
                if let Some(packed) = deflate(&body) {
                    joined.conn.send_encoded(&packed);
                    joined.sent_move(now, row);
                    return;
                }
            }
        }
        let message = json!({
            "t": "move",
            "part": part,
            "at": at.map(|p| [p.x, p.y, p.z]),
            "m": model,
            "seq": joined.teleports,
            "n": joined.moves,
            "w": joined.warps,
            "pos": [pos.x, pos.y, pos.z],
            "yaw": yaw,
            "vel": [v.x, v.y, v.z],
            "on": on,
            "warp": warped,
        });
        // Each move is out of date by the next frame, so it goes as a
        // datagram: a lost one isn't sent again, and holds nothing up. A
        // warp (a script moving us) has to arrive, so it goes the sure way.
        let sent_fast = !warped && joined.send_fast(&message, now);
        if sent_fast {
            joined.last_move = Some((now, row));
        } else {
            joined.conn.send(&message);
            joined.sent_move(now, row);
        }
    }

    /// Keeps our player, character and tools in step with what the host sent.
    fn adopt_player(&mut self, joined: &mut Joined) {
        let tree = self.runtime.tree().clone();
        let Some(player) = joined.me.and_then(|me| joined.local(me)) else { return };
        if !self.avatars.iter().any(|a| a.player == player) {
            let mut avatar = Avatar::new(player, false);
            {
                let mut t = tree.borrow_mut();
                let gui = t.create(ClassKind::PlayerGui, "PlayerGui").expect("player GUIs can be created");
                let _ = t.set_parent(gui, Some(player));
                avatar.gui = Some(gui);
                crate::session::add_touch_gui(&mut t, gui);
            }
            self.avatars.push(avatar);
            self.runtime.set_local_player(Some(player));
            let index = self.avatars.len() - 1;
            self.run_first_scripts();
            self.copy_starter_gui(index, false);
            let name = tree.borrow().name(player).unwrap_or("").to_owned();
            self.info(format!("Joined as {name}"));
        }
        let Some(index) = self.avatars.iter().position(|a| a.player == player) else { return };
        if self.avatars[index].backpack.is_none() {
            let t = tree.borrow();
            self.avatars[index].backpack =
                t.find_first_child_of_class(player, ClassKind::Backpack).ok().flatten();
        }
        let model = tree.borrow().get_ref(player, Property::Character);
        if model != self.avatars[index].character.map(|c| c.model) {
            let character = model.and_then(|m| Character::from_model(&tree.borrow(), m));
            if character.is_some() || model.is_none() {
                let had = std::mem::replace(&mut self.avatars[index].character, character);
                if let Some(c) = character {
                    if had.is_some() {
                        self.copy_starter_gui(index, true);
                    }
                    let errors = self.runtime.character_added(player, c.model);
                    self.collect(errors);
                }
            }
        }
        // Start the local scripts of tools, of the player's scripts and of
        // the character's scripts as they arrive.
        let avatar = &self.avatars[index];
        let arrived: Vec<InstanceId> = {
            let t = tree.borrow();
            let scripts = t.find_first_child_of_class(player, ClassKind::PlayerScripts).ok().flatten();
            [avatar.backpack, avatar.character.map(|c| c.model), scripts]
                .into_iter()
                .flatten()
                .flat_map(|c| t.children(c).unwrap_or_default().iter().copied())
                .filter(|id| !joined.started.contains(id))
                .collect()
        };
        for id in arrived {
            if joined.started.insert(id) {
                let errors = self.runtime.run_local_scripts(id);
                self.collect(errors);
            }
        }
    }
}

fn log_json(entry: &crate::session::LogEntry) -> Json {
    use crate::session::LogLevel;
    let level = match entry.level {
        LogLevel::Info => 0,
        LogLevel::Warn => 1,
        LogLevel::Error => 2,
    };
    let text: String = entry.text.chars().take(LOG_LINE).collect();
    json!([level, (entry.time * 100.0).round() / 100.0, text])
}

fn log_from(line: &Json) -> Option<crate::session::LogEntry> {
    use crate::session::LogLevel;
    let level = match line.get(0)?.as_u64()? {
        0 => LogLevel::Info,
        1 => LogLevel::Warn,
        _ => LogLevel::Error,
    };
    let time = line.get(1)?.as_f64()?;
    let text = line.get(2)?.as_str()?.chars().take(LOG_LINE).collect();
    Some(crate::session::LogEntry { level, time, text })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn busy_tree() -> InstanceTree {
        let mut tree = InstanceTree::new();
        let ws = tree.workspace();
        let model = tree.create(ClassKind::Model, "Shop \"1\"").unwrap();
        tree.set_parent(model, Some(ws)).unwrap();
        tree.set_attribute(model, "Price", Some(PropertyValue::Number(12.5))).unwrap();
        tree.set_attribute(
            model,
            "Tint",
            Some(PropertyValue::Color3(playlibre_instance::Color3::new(1.0, 0.5, 0.0))),
        )
        .unwrap();
        tree.add_tag(model, "Shop").unwrap();
        for i in 0..5 {
            let part = tree.create(ClassKind::Part, format!("Shelf{i}")).unwrap();
            tree.set_parent(part, Some(model)).unwrap();
            tree.set(part, Property::Position, PropertyValue::Vec3(Vec3::new(i as f32 * 1.1, 2.0, -3.25)))
                .unwrap();
            tree.set(part, Property::Transparency, PropertyValue::Number(0.5)).unwrap();
            if i == 0 {
                tree.set(model, Property::PrimaryPart, PropertyValue::Ref(Some(part))).unwrap();
            }
        }
        let script = tree.create(ClassKind::LocalScript, "Ui").unwrap();
        tree.set(script, Property::Source, PropertyValue::String("-- note\nlocal x = 1 print(x)".into()))
            .unwrap();
        tree.set_parent(script, Some(model)).unwrap();
        tree
    }

    /// However fast the host's screen draws, joined computers are sent the
    /// changes at most 64 times a second, and no time goes missing.
    #[test]
    fn hosts_send_no_oftener_than_servers() {
        for fps in [30.0f32, 60.0, 75.0, 144.0, 300.0] {
            let mut clock = SendClock::default();
            let mut covered = 0.0;
            let mut sends = 0;
            for _ in 0..(fps as usize * 10) {
                if let Some(dt) = clock.due(1.0 / fps) {
                    covered += dt;
                    sends += 1;
                }
            }
            let expected = fps.min(64.0) * 10.0;
            assert!((sends as f32 / expected - 1.0).abs() <= 0.01, "{sends} sends in 10 s at {fps} fps");
            assert!((covered - 10.0).abs() < 0.05, "{covered} s covered at {fps} fps");
        }
        // A server's uneven steps are all sent.
        let mut clock = SendClock::default();
        for step in 0..600 {
            let uneven = if step % 2 == 0 { 0.0145 } else { 0.0188 };
            assert!(clock.due(uneven).is_some(), "step {step}");
        }
    }

    #[test]
    fn operations_read_the_same_typed_or_as_json() {
        let mut tree = busy_tree();
        let mut replicator = Replicator::default();
        let mut batches = vec![replicator.delta(&tree)];
        let ws = tree.workspace();
        let model = tree.children(ws).unwrap()[0];
        let part = tree.children(model).unwrap()[1];
        tree.set(part, Property::Position, PropertyValue::Vec3(Vec3::new(9.0, 9.5, 9.0))).unwrap();
        tree.set_name(part, "Moved").unwrap();
        tree.set_attribute(model, "Price", None).unwrap();
        tree.remove_tag(model, "Shop").unwrap();
        batches.push(replicator.delta(&tree));
        assert_eq!(batches[1].len(), 2, "only what changed is sent");
        tree.destroy(part).unwrap();
        batches.push(replicator.delta(&tree));
        for ops in batches {
            let line = rep_line(&ops, "");
            let sorted = |mut ops: Vec<InOp>| {
                for op in &mut ops {
                    op.props.sort_by_key(|(p, _)| p.file_name());
                }
                ops
            };
            let typed = sorted(rep::read(&line).unwrap().unwrap().ops);
            let json: Json = serde_json::from_slice(&line).unwrap();
            assert_eq!(typed, sorted(rep::from_json(json["ops"].clone())));
            assert_eq!(typed.len(), ops.len());
            assert!(typed.iter().all(|op| op.kind != Kind::Broken));
        }
    }

    #[test]
    fn an_update_says_only_what_changed() {
        let mut tree = busy_tree();
        let mut replicator = Replicator::default();
        let first = replicator.delta(&tree);
        let made = first.iter().filter(|op| op.json().get("c").is_some()).count();
        assert_eq!(made, 7);
        assert!(replicator.delta(&tree).is_empty());
        let ws = tree.workspace();
        let model = tree.children(ws).unwrap()[0];
        let part = tree.children(model).unwrap()[2];
        tree.set(part, Property::Transparency, PropertyValue::Number(1.0)).unwrap();
        let ops: Vec<Json> = replicator.delta(&tree).iter().map(Op::json).collect();
        assert_eq!(ops, vec![json!({ "u": part.to_bits(), "v": { "transparency": 1.0 } })]);
        // Moving it to another parent is looked at in full.
        tree.set_parent(part, Some(ws)).unwrap();
        let ops: Vec<Json> = replicator.delta(&tree).iter().map(Op::json).collect();
        assert_eq!(ops, vec![json!({ "u": part.to_bits(), "p": ws.to_bits() })]);
    }

    /// What a joined computer has: its instances' parents.
    fn follow(ops: &[Op], mirror: &mut HashMap<u64, u64>) {
        for op in ops {
            let op = op.json();
            let bits = |key: &str| op.get(key).and_then(Json::as_u64);
            if let Some(id) = bits("d") {
                assert!(mirror.remove(&id).is_some(), "{id} deleted twice");
                continue;
            }
            let id = bits("c").or(bits("u")).unwrap();
            assert_eq!(op.get("c").is_some(), !mirror.contains_key(&id), "{op}");
            let Some(parent) = bits("p") else { continue };
            let mut above = Some(parent);
            while let Some(at) = above {
                assert_ne!(at, id, "put into itself");
                assert!(mirror.contains_key(&at), "{op}: its parent isn't there");
                above = mirror.get(&at).copied().filter(|p| *p != 0);
            }
            mirror.insert(id, parent);
        }
    }

    /// Makes, moves, changes and destroys things at random, some of them in
    /// places players don't see.
    fn stir(tree: &mut InstanceTree, made: &mut Vec<InstanceId>, random: &mut impl FnMut(usize) -> usize) {
        let homes = [
            tree.workspace(),
            tree.service(ClassKind::ReplicatedStorage).unwrap(),
            tree.service(ClassKind::ServerStorage).unwrap(),
        ];
        made.retain(|id| tree.is_destroyed(*id) == Ok(false));
        let some = |made: &[InstanceId], random: &mut dyn FnMut(usize) -> usize| match random(3) {
            0 => homes[random(3)],
            _ => made.get(random(made.len().max(1))).copied().unwrap_or(homes[0]),
        };
        match random(9) {
            8 if !made.is_empty() => {
                // (Often of something that changed in this same step.)
                let copy = tree.clone_subtree(made[random(made.len())]).unwrap();
                let _ = tree.set_parent(copy, Some(some(made, random)));
                made.push(copy);
            }
            0..3 => {
                let class = [ClassKind::Folder, ClassKind::Part, ClassKind::PlayerGui][random(12).min(2) % 3];
                let id = tree.create(class, format!("New{}", random(1000))).unwrap();
                let _ = tree.set_parent(id, Some(some(made, random)));
                made.push(id);
            }
            3..5 if !made.is_empty() => {
                let id = made[random(made.len())];
                let to = (random(8) > 0).then(|| some(made, random));
                let _ = tree.set_parent(id, to);
            }
            5 if random(3) == 0 => {
                let id = some(made, random);
                let _ = tree.destroy(id);
                if random(2) == 0 {
                    tree.purge_destroyed();
                }
            }
            _ if !made.is_empty() => {
                let id = made[random(made.len())];
                let _ = tree.set_attribute(id, "Count", Some(PropertyValue::Number(random(50) as f64)));
                let at = Vec3::new(random(50) as f32, 0.0, 0.0);
                let _ = tree.set(id, Property::Position, PropertyValue::Vec3(at));
            }
            _ => {}
        }
    }

    fn dice(mut seed: u64) -> impl FnMut(usize) -> usize {
        move |below| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 20) as usize % below
        }
    }

    #[test]
    fn what_came_and_went_is_sent_like_the_whole_world_looked_at_again() {
        for seed in 1..=40 {
            let mut random = dice(seed * 7919);
            let mut tree = InstanceTree::new();
            let mut made = Vec::new();
            let mut replicator = Replicator::default();
            let mut mirror: HashMap<u64, u64> =
                SHARED.iter().map(|c| (tree.service(*c).unwrap().to_bits(), 0)).collect();
            follow(&replicator.delta(&tree), &mut mirror);
            for _ in 0..80 {
                for _ in 0..=random(12) {
                    stir(&mut tree, &mut made, &mut random);
                }
                follow(&replicator.delta(&tree), &mut mirror);
                assert_eq!(replicator.pass, 1, "looked at everything again");
                let mut fresh = Replicator::default();
                fresh.delta(&tree);
                assert_eq!(replicator.sent.len(), fresh.sent.len());
                assert_eq!(mirror.len(), fresh.sent.len());
                for (id, now) in &fresh.sent {
                    let had = &replicator.sent[id];
                    assert_eq!((had.revision, had.parent), (now.revision, now.parent));
                    assert!(had.kept.properties().eq(now.kept.properties()));
                    assert_eq!(had.kept.attributes(), now.kept.attributes());
                    let parent = mirror[&id.to_bits()];
                    assert!(parent == 0 || Some(parent) == now.parent.map(InstanceId::to_bits));
                }
            }
        }
    }

    #[test]
    fn a_streamed_player_is_sent_the_same_as_when_everything_is_looked_at_again() {
        const FAR: f32 = 100.0;
        for seed in 1..=60 {
            let mut random = dice(seed * 104_729);
            let mut tree = InstanceTree::new();
            let ws = tree.workspace();
            let mut made = Vec::new();
            let mut replicator = Replicator::default();
            let mut mirror: HashMap<u64, u64> =
                SHARED.iter().map(|c| (tree.service(*c).unwrap().to_bits(), 0)).collect();
            let mut chunks = Chunks::default();
            let mut point = Vec3::ZERO;
            let mut always = HashSet::new();
            let mut persistent = HashSet::new();
            for step in 0..80 {
                for _ in 0..=random(8) {
                    stir(&mut tree, &mut made, &mut random);
                    let class = [ClassKind::Part, ClassKind::Model, ClassKind::Folder, ClassKind::Camera]
                        [[0, 0, 0, 1, 1, 2, 3][random(7)]];
                    if let Ok(id) = tree.create(class, format!("Near{}", random(1000))) {
                        let at = Vec3::new(random(1000) as f32, 0.0, 0.0);
                        let _ = tree.set(id, Property::Position, PropertyValue::Vec3(at));
                        let home = made.get(random(made.len() * 2 + 1)).copied().unwrap_or(ws);
                        let _ = tree.set_parent(id, Some(home));
                        made.push(id);
                    }
                    let id = made[random(made.len())];
                    if random(2) == 0 {
                        let at = Vec3::new(random(1000) as f32, 0.0, 0.0);
                        let _ = tree.set(id, Property::Position, PropertyValue::Vec3(at));
                    } else if tree.class(id) == Ok(ClassKind::Model) {
                        let mode = [
                            ModelStreamingMode::Default,
                            ModelStreamingMode::Atomic,
                            ModelStreamingMode::Persistent,
                            ModelStreamingMode::PersistentPerPlayer,
                        ][random(4)];
                        let mode = playlibre_instance::EnumValue::ModelStreamingMode(mode);
                        let _ = tree.set(id, Property::ModelStreamingMode, PropertyValue::Enum(mode));
                        match random(12) {
                            0 => always = [id].into_iter().collect(),
                            1 => persistent = [id].into_iter().collect(),
                            _ => {}
                        }
                    }
                }
                if random(6) == 0 {
                    point.x = random(1000) as f32;
                }
                chunks.refresh(&tree, &always);
                let look = |replicator: &mut Replicator| {
                    let focus = Focus {
                        points: vec![point],
                        radius: FAR,
                        near: 1.0e6,
                        keep: FAR,
                        always: always.clone(),
                        persistent: persistent.clone(),
                        budget: usize::MAX,
                        chunks: &chunks,
                    };
                    replicator.delta_streamed(&tree, &focus)
                };
                let news = look(&mut replicator);
                follow(&news, &mut mirror);
                if step % 3 == 0 {
                    replicator.waiting = true;
                    let news = look(&mut replicator);
                    follow(&news, &mut mirror);
                    let mut fresh = Replicator::default();
                    look(&mut fresh);
                    let ids = |r: &Replicator| r.sent.keys().copied().collect::<HashSet<_>>();
                    assert_eq!(ids(&replicator), ids(&fresh), "seed {seed}, step {step}");
                }
                assert_eq!(mirror.len(), replicator.sent.len());
                for (id, had) in &replicator.sent {
                    let now = had.revision == tree.revision(*id).unwrap();
                    assert!(now || replicator.later.contains(id), "seed {seed}, step {step}");
                    assert_eq!(had.parent, tree.parent(*id).unwrap());
                    let parent = mirror[&id.to_bits()];
                    assert!(parent == 0 || Some(parent) == had.parent.map(InstanceId::to_bits));
                }
            }
        }
    }

    #[test]
    fn a_picture_written_bit_by_bit_is_the_world_as_it_was() {
        let read = |lines: Vec<std::sync::Arc<[u8]>>| -> Vec<InOp> {
            let read = |line: &std::sync::Arc<[u8]>| match line.first() {
                Some(&PACKED) => match unpack(&line[PACKED_HEAD..], 1 << 24, true) {
                    Unpacked::Rep(ops, _) => ops,
                    _ => panic!("not operations"),
                },
                _ => rep::read(line).unwrap().unwrap().ops,
            };
            lines.iter().flat_map(read).collect()
        };
        for seed in 1..=20 {
            let mut random = dice(seed * 104_729);
            let mut tree = busy_tree();
            let terrain = tree.create(ClassKind::Terrain, "Terrain").unwrap();
            tree.set_parent(terrain, Some(tree.workspace())).unwrap();
            let dig = |tree: &mut InstanceTree, x: f32| {
                let at = Vec3::new(x, 0.0, 0.0);
                let stone = playlibre_instance::Material::Slate;
                tree.edit_voxels(terrain, |v| v.fill_ball(at, 9.0, Some(stone))).unwrap();
            };
            dig(&mut tree, 0.0);
            let mut made = Vec::new();
            for _ in 0..300 {
                stir(&mut tree, &mut made, &mut random);
            }
            let mut replicator = Replicator::default();
            replicator.delta(&tree);
            for round in 0..3 {
                replicator.begin_picture(&tree, 25);
                let want = read(world_lines(&Replicator::default().delta(&tree)));
                let (lines, total) = loop {
                    if let Some(whole) = replicator.picture_part(&tree) {
                        break whole;
                    }
                    for _ in 0..random(12) {
                        stir(&mut tree, &mut made, &mut random);
                    }
                    dig(&mut tree, random(100) as f32 + round as f32);
                    replicator.delta(&tree);
                };
                let got = read(lines.into_iter().map(encode_line).collect());
                assert_eq!(total, got.len());
                assert_eq!(got, want);
            }
        }
    }

    #[test]
    fn moves_go_apart_and_a_part_that_stops_is_settled_with_the_operations() {
        let mut tree = busy_tree();
        let mut replicator = Replicator { split_motion: true, ..Replicator::default() };
        let mut clock = 10.0;
        let mut tick = || {
            clock += 1.0 / 60.0;
            clock
        };
        replicator.delta(&tree);
        replicator.take_motion(tick());
        let ws = tree.workspace();
        let model = tree.children(ws).unwrap()[0];
        let part = tree.children(model).unwrap()[2];
        let to = Vec3::new(4.0, 5.0, 6.0);
        tree.set(part, Property::Position, PropertyValue::Vec3(to)).unwrap();
        tree.set(part, Property::Transparency, PropertyValue::Number(1.0)).unwrap();
        // The move goes apart; what else changed goes as usual.
        let ops: Vec<Json> = replicator.delta(&tree).iter().map(Op::json).collect();
        assert_eq!(ops, vec![json!({ "u": part.to_bits(), "v": { "transparency": 1.0 } })]);
        let (motion, settled) = replicator.take_motion(tick());
        assert!(settled.is_empty());
        assert_eq!(motion.len(), 1);
        assert_eq!((motion[0].id, motion[0].position), (part, to));
        // Once it has kept still a moment, where it stopped goes out as a
        // move, once (so a joined computer stops it there); a little later
        // it goes with the operations too, once, in case that was lost.
        let mut settles = Vec::new();
        let mut stops = Vec::new();
        for _ in 0..SETTLE_STEPS + 3 {
            assert!(replicator.delta(&tree).is_empty());
            let (motion, settled) = replicator.take_motion(tick());
            stops.extend(motion);
            settles.extend(settled.iter().map(Op::json));
        }
        assert_eq!(stops.len(), 1, "{stops:?}");
        assert_eq!((stops[0].id, stops[0].position), (part, to));
        assert_eq!(settles.len(), 1, "{settles:?}");
        assert_eq!(settles[0]["u"], json!(part.to_bits()));
        let read = rep::from_json(json!([settles[0].clone()]));
        assert_eq!(read[0].vec3(Property::Position), Some(to), "{settles:?}");
        // Without the lane, a move is an ordinary operation, as before.
        let mut plain = Replicator::default();
        plain.delta(&tree);
        tree.set(part, Property::Position, PropertyValue::Vec3(Vec3::new(1.0, 1.0, 1.0))).unwrap();
        let ops: Vec<Json> = plain.delta(&tree).iter().map(Op::json).collect();
        assert_eq!(ops.len(), 1);
        assert!(ops[0]["v"].get("position").is_some(), "{ops:?}");
        assert!(plain.take_motion(tick()).0.is_empty());
    }

    #[test]
    fn a_fast_host_between_physics_ticks_doesnt_stop_a_walk() {
        // A host drawing at 240 frames a second moves a walker only every
        // fourth step: the steps between are not a stop.
        let mut tree = busy_tree();
        let mut replicator = Replicator { split_motion: true, ..Replicator::default() };
        replicator.delta(&tree);
        let ws = tree.workspace();
        let model = tree.children(ws).unwrap()[0];
        let part = tree.children(model).unwrap()[2];
        let mut stops = 0;
        let mut settles = 0;
        for step in 0..120 {
            if step % 4 == 0 {
                let to = Vec3::new(step as f32 * 0.1, 5.0, 6.0);
                tree.set(part, Property::Position, PropertyValue::Vec3(to)).unwrap();
            }
            replicator.delta(&tree);
            let (motion, settled) = replicator.take_motion(step as f64 / 240.0);
            stops += motion.iter().filter(|m| m.position.x != step as f32 * 0.1).count();
            settles += settled.len();
        }
        assert_eq!((stops, settles), (0, 0));
    }

    #[test]
    fn far_moves_go_less_often_but_stops_always_go() {
        let at = |x: f32, stop| Motion {
            id: InstanceId::from_bits(5),
            class: ClassKind::Part,
            position: Vec3::new(x, 0.0, 0.0),
            orientation: Vec3::ZERO,
            shifted: true,
            turned: true,
            stop,
        };
        let sent = |x, stop| (0..64u64).filter(|s| nearby(*s, &at(x, stop), Vec3::ZERO, NEAR_MOVES)).count();
        assert_eq!(sent(10.0, false), 64);
        assert_eq!(sent(200.0, false), 32);
        assert_eq!(sent(400.0, false), 16);
        assert_eq!(sent(5000.0, false), 8);
        assert_eq!(sent(5000.0, true), 64);
        let phone =
            |x| (0..64u64).filter(|s| nearby(*s, &at(x, false), Vec3::ZERO, PHONE_NEAR_MOVES)).count();
        assert_eq!(phone(10.0), 64);
        assert_eq!(phone(100.0), 32);
        assert_eq!(phone(200.0), 16);
        assert_eq!(phone(400.0), 8);
    }

    #[test]
    fn a_steps_moves_fill_datagrams_that_each_fit() {
        let moves: Vec<(u64, [f32; 6])> = (0..200u64)
            .map(|i| (1_000_000 + i, [i as f32 * 0.375, -12.125, 1e5, 0.0, 90.5, -179.99]))
            .chain([(7, [f32::NAN, 0.0, 0.0, 0.0, 0.0, 0.0])])
            .collect();
        let written = snap::Snapshots::default().write(42, 3.25, &moves, Some(lane::ROOM));
        assert!(written.bodies.len() > 1);
        let mut bases = snap::Bases::default();
        let mut seen = 0;
        for body in &written.bodies {
            assert!(body.len() <= lane::ROOM, "{}", body.len());
            let snapshot = bases.read(body).unwrap();
            assert_eq!((snapshot.step, snapshot.clock), (42, 3.25));
            for (id, v) in snapshot.moves {
                assert_eq!(id, 1_000_000 + seen);
                assert_eq!(v[0], seen as f32 * 0.375);
                assert_eq!(v[2], 1e5);
                assert!((v[4] - 90.5).abs() < 6e-3);
                assert!((v[5] + 179.99).abs() < 6e-3);
                seen += 1;
            }
        }
        assert_eq!(seen, 200);
    }

    #[test]
    fn a_busy_steps_moves_go_as_one_message() {
        let moves: Vec<(u64, [f32; 6])> =
            (0..3000u64).map(|i| (i, [i as f32, 2.0, 0.0, 0.0, 0.0, 0.0])).collect();
        let written = snap::Snapshots::default().write(7, 1.5, &moves, None);
        assert_eq!(written.bodies.len(), 1);
        let packed = deflate(&written.bodies[0]).unwrap();
        let Some(Unpacked::Moves(body)) = parse_line(&packed, MAX_BACKLOG, true) else { panic!() };
        let snapshot = snap::Bases::default().read(&body).unwrap();
        assert_eq!((snapshot.step, snapshot.clock, snapshot.moves.len()), (7, 1.5, 3000));
        assert_eq!(snapshot.moves[2999], (2999, [2999.0, 2.0, 0.0, 0.0, 0.0, 0.0]));
    }

    /// A host's end of a connection on this machine, taking messages up to
    /// `limit` long, and the joining end, plain.
    fn raw_pair(limit: usize) -> (Conn, TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let other = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (stream, _) = listener.accept().unwrap();
        (Conn::with_limit(stream, Side::Hosting, limit).unwrap(), other)
    }

    /// A host's end and a joining end, both encrypted.
    fn pair(limit: usize) -> (Conn, Conn) {
        let (host, other) = raw_pair(limit);
        (host, Conn::new(other, Side::Joining).unwrap())
    }

    /// A new instance's properties are left out when they equal its
    /// class's starting values, so both sides must agree on those: any
    /// change to them changes this number, and needs a new [`PROTOCOL`].
    #[test]
    fn starting_values_belong_to_the_protocol() {
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for class in ClassKind::ALL {
            for property in class.properties() {
                let line = format!("{class:?} {property:?} {:?}\n", class.default_value(*property));
                for byte in line.bytes() {
                    hash = (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
                }
            }
        }
        assert_eq!(
            (PROTOCOL, hash),
            (22, 16103249109964775563),
            "a class's starting values changed: raise PROTOCOL and put the new pair here"
        );
    }

    #[test]
    fn both_ends_see_the_same_safety_code() {
        let (mut host, mut guest) = pair(MAX_BACKLOG);
        connect(&mut host, &mut guest);
        let code = host.safety_code().unwrap().to_owned();
        assert_eq!(guest.safety_code(), Some(code.as_str()));
        assert_eq!(code.len(), 9, "{code}");
        // Another connection gets other digits.
        let (mut host2, mut guest2) = pair(MAX_BACKLOG);
        connect(&mut host2, &mut guest2);
        assert_ne!(host2.safety_code(), Some(code.as_str()));
    }

    #[test]
    fn guests_can_only_name_what_they_were_sent() {
        let mut tree = InstanceTree::new();
        let ws = tree.workspace();
        let shared = tree.create(ClassKind::Part, "Coin").unwrap();
        tree.set_parent(shared, Some(ws)).unwrap();
        let storage = tree.service(ClassKind::ServerStorage).unwrap();
        let sword = tree.create(ClassKind::Tool, "AdminSword").unwrap();
        tree.set_parent(sword, Some(storage)).unwrap();
        let message = json!({ "t": "fire", "a": [
            { "$i": shared.to_bits() },
            { "$i": sword.to_bits() },
            { "list": [{ "$i": sword.to_bits() }] },
            { "$i": storage.to_bits() },
            { "$i": ws.to_bits() },
        ]});
        let args = guest_args(&tree, &message, None);
        assert_eq!(
            args,
            json!([{ "$i": shared.to_bits() }, null, { "list": [null] }, null, { "$i": ws.to_bits() }])
        );
    }

    #[test]
    fn guests_cant_reach_remotes_kept_on_the_server() {
        let mut tree = InstanceTree::new();
        let shared = tree.create(ClassKind::RemoteEvent, "Hit").unwrap();
        let rs = tree.service(ClassKind::ReplicatedStorage).unwrap();
        tree.set_parent(shared, Some(rs)).unwrap();
        let hidden = tree.create(ClassKind::RemoteEvent, "Give").unwrap();
        tree.set_parent(hidden, Some(tree.service(ClassKind::ServerStorage).unwrap())).unwrap();
        assert!(known_to_guest(&tree, shared, None));
        assert!(!known_to_guest(&tree, hidden, None));
        assert!(!known_to_guest(&tree, shared, Some(&Replicator::default())));
    }

    /// Steps both ends until their keys are agreed.
    fn connect(host: &mut Conn, guest: &mut Conn) {
        let start = Instant::now();
        while !(host.ready() && guest.ready()) && start.elapsed() < Duration::from_secs(1) {
            guest.flush();
            let _ = host.receive();
            let _ = guest.receive();
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(host.ready() && guest.ready(), "keys agreed");
    }

    /// Lets `guest` send and `host` take in until `done` says so, or a
    /// second has gone by.
    fn deliver(host: &mut Conn, guest: &mut Conn, done: impl Fn(&Conn, &[Json]) -> bool) -> Vec<Json> {
        let mut all = Vec::new();
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(1) {
            guest.flush();
            let _ = guest.receive();
            all.extend(host.receive());
            if done(host, &all) {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        all
    }

    #[test]
    fn messages_within_the_limit_arrive() {
        let (mut host, mut guest) = pair(1024);
        guest.send_raw(b"{\"t\":\"a\"}\n{\"t\":\"b\"}\nnot json\n{\"t\":");
        let got = deliver(&mut host, &mut guest, |_, m| m.len() >= 2);
        assert_eq!(got, vec![json!({"t": "a"}), json!({"t": "b"})]);
        guest.send_raw(b"\"c\"}\n");
        let got = deliver(&mut host, &mut guest, |_, m| !m.is_empty());
        assert_eq!(got, vec![json!({"t": "c"})]);
        assert!(host.ready() && guest.ready() && !host.closed);
        // Back the other way too.
        host.send(&json!({ "t": "welcome" }));
        host.flush();
        let mut back = Vec::new();
        let start = Instant::now();
        while back.is_empty() && start.elapsed() < Duration::from_secs(1) {
            back = guest.receive();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(back, vec![json!({ "t": "welcome" })]);
    }

    #[test]
    fn nothing_readable_goes_over_the_wire() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut host =
            Conn::new(TcpStream::connect(listener.local_addr().unwrap()).unwrap(), Side::Hosting).unwrap();
        let (stream, _) = listener.accept().unwrap();
        // Listen in on what the joining side sends.
        let mut guest = Conn::new(stream, Side::Joining).unwrap();
        guest.send(&json!({ "t": "hello", "name": "SecretName", "password": "hunter2" }));
        connect(&mut host, &mut guest);
        guest.send(&json!({ "t": "fire", "a": ["SecretName says hunter2"] }));
        guest.seal();
        let wire = String::from_utf8_lossy(&guest.unsent).into_owned();
        assert!(
            !wire.contains("SecretName") && !wire.contains("hunter2") && !wire.contains("fire"),
            "{wire}"
        );
        let got = deliver(&mut host, &mut guest, |_, m| m.len() >= 2);
        assert_eq!(got[1]["a"][0], "SecretName says hunter2");
    }

    #[test]
    fn a_changed_byte_on_the_way_closes_the_connection() {
        let (mut host, mut guest) = pair(1024);
        connect(&mut host, &mut guest);
        guest.send(&json!({ "t": "input" }));
        guest.seal();
        let last = guest.unsent.len() - 1;
        guest.unsent[last] ^= 1;
        let got = deliver(&mut host, &mut guest, |c, _| c.closed);
        assert!(got.is_empty() && host.closed);
    }

    #[test]
    fn own_moves_go_as_bytes_on_the_connection() {
        let m = snap::Move {
            model: 42,
            seq: 1,
            n: 7,
            warps: 0,
            pos: [1.5, 3.0, -2.25],
            yaw: 90.0,
            vel: [16.0, 0.0, 0.0],
            on: 1,
            part: None,
            at: None,
        };
        let packed = deflate(&snap::write_move(&m).unwrap()).unwrap();
        let Some(Unpacked::Message(message, _)) = parse_line(&packed, 1 << 20, false) else { panic!() };
        assert_eq!(message["t"], "move");
        assert_eq!(message["m"], 42);
        assert_eq!(message["n"], 7);
        assert_eq!(message["warp"], false);
        assert_eq!(vec3_from(message.get("pos")), Some(Vec3::new(1.5, 3.0, -2.25)));
    }

    #[test]
    fn an_older_copy_talking_plain_json_is_told_why_it_cant_join() {
        let (mut host, mut old) = raw_pair(1024);
        old.write_all(b"{\"t\":\"hello\",\"version\":2,\"name\":\"Bea\"}\n").unwrap();
        let start = Instant::now();
        while !host.closed && start.elapsed() < Duration::from_secs(1) {
            let _ = host.receive();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(host.closed);
        old.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
        let mut answer = String::new();
        let _ = old.read_to_string(&mut answer);
        assert!(answer.contains("refused") && answer.contains("a different version"), "{answer}");
    }

    #[test]
    fn a_message_longer_than_the_limit_closes_the_connection() {
        let (mut host, mut guest) = pair(1024);
        // No newline ever comes: before, this grew without end.
        guest.send_raw(&[b'x'; 4096]);
        deliver(&mut host, &mut guest, |c, _| c.closed);
        assert!(host.closed);
        assert!(host.received.is_empty(), "what came in is let go");

        let (mut host, mut guest) = pair(1024);
        let mut long = vec![b'"'; 1];
        long.extend([b'y'; 2000]);
        long.extend(b"\"\n");
        guest.send_raw(&long);
        let got = deliver(&mut host, &mut guest, |c, _| c.closed);
        assert!(got.is_empty() && host.closed);
    }

    #[test]
    fn long_messages_travel_compressed_and_arrive_whole() {
        let (mut host, mut guest) = pair(MAX_FROM_GUEST);
        connect(&mut host, &mut guest);
        // A world's worth of parts: long, and much the same over and over.
        let parts: Vec<Json> = (0..2000)
            .map(|i| json!({ "class": "Part", "name": format!("Brick{i}"), "size": [4, 1, 2], "anchored": true }))
            .collect();
        let big = json!({ "t": "rep", "ops": parts });
        let small = json!({ "t": "input", "move": [1.0, 0.0] });
        let plain_length = serde_json::to_vec(&big).unwrap().len();
        guest.send(&big);
        guest.send(&small);
        assert!(guest.unsent.len() * 4 < plain_length, "{} vs {plain_length}", guest.unsent.len());
        let got = deliver(&mut host, &mut guest, |_, m| m.len() >= 2);
        assert_eq!(got, vec![big, small]);
        assert!(!host.closed);
    }

    #[test]
    fn a_message_longer_than_a_steps_reading_arrives_in_pieces() {
        let (mut host, mut guest) = pair(MAX_FROM_GUEST);
        connect(&mut host, &mut guest);
        let mut seed = 1u64;
        let text: String = (0..3 * READ_BUDGET)
            .map(|_| {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                char::from(b'a' + (seed >> 60) as u8)
            })
            .collect();
        let big = json!({ "t": "big", "s": text });
        host.send(&big);
        host.seal();
        let wire = std::mem::take(&mut host.unsent);
        let mut got = Vec::new();
        for piece in wire.chunks(64 * 1024) {
            let mut at = 0;
            while at < piece.len() {
                match host.stream.write(&piece[at..]) {
                    Ok(n) => at += n,
                    Err(e) if e.kind() == ErrorKind::WouldBlock => {}
                    Err(e) => panic!("{e}"),
                }
                got.extend(guest.receive());
            }
            got.extend(guest.receive());
        }
        let start = Instant::now();
        while got.is_empty() && start.elapsed() < Duration::from_secs(2) {
            got.extend(guest.receive());
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(got, vec![big]);
        assert!(!guest.closed);
    }

    #[test]
    fn a_compressed_message_that_unpacks_too_big_closes_the_connection() {
        let (mut host, mut guest) = pair(64 * 1024);
        // A few kilobytes that unpack to megabytes.
        let bomb = format!("\"{}\"", "a".repeat(8 * 1024 * 1024));
        let packed = pack(bomb.as_bytes()).unwrap();
        assert!(packed.len() < 64 * 1024);
        guest.send_raw(&packed);
        let got = deliver(&mut host, &mut guest, |c, _| c.closed);
        assert!(got.is_empty() && host.closed);
        // Rubbish inside a compressed message is skipped, not taken in.
        let (mut host, mut guest) = pair(64 * 1024);
        guest.send_raw(b"\x01\x03\x00\x00\x00abc{\"t\":\"ok\"}\n");
        let got = deliver(&mut host, &mut guest, |_, m| !m.is_empty());
        assert_eq!(got, vec![json!({ "t": "ok" })]);
    }

    #[test]
    fn an_allowance_refills_over_time_up_to_its_most() {
        let start = Instant::now();
        let mut a = Allowance::new(10.0, 20.0, start);
        assert!(a.spend(20.0, start));
        assert!(!a.spend(1.0, start));
        assert!(a.spend(5.0, start + Duration::from_millis(500)));
        assert!(!a.spend(1.0, start + Duration::from_millis(500)));
        // Waiting a long time saves up no more than the most.
        assert!(!a.spend(21.0, start + Duration::from_secs(60)));
        assert!(a.spend(20.0, start + Duration::from_secs(60)));
    }

    #[test]
    fn nearer_parts_stream_in_first_and_update_more_often() {
        let mut tree = InstanceTree::new();
        let ws = tree.workspace();
        let part = |tree: &mut InstanceTree, x: f32| {
            let id = tree.create(ClassKind::Part, "P").unwrap();
            tree.set_parent(id, Some(ws)).unwrap();
            tree.set(id, Property::Position, PropertyValue::Vec3(Vec3::new(x, 0.0, 0.0))).unwrap();
            tree.set(id, Property::Size, PropertyValue::Vec3(Vec3::new(1.0, 1.0, 1.0))).unwrap();
            id
        };
        let (near, mid, far, gone) =
            (part(&mut tree, 10.0), part(&mut tree, 500.0), part(&mut tree, 900.0), part(&mut tree, 5000.0));
        let mut chunks = Chunks::default();
        chunks.refresh(&tree, &HashSet::new());
        let mut focus = Focus {
            points: vec![Vec3::new(0.0, 0.0, 0.0)],
            radius: 1024.0,
            near: 1024.0,
            keep: 1536.0,
            always: HashSet::new(),
            persistent: HashSet::new(),
            budget: 2,
            chunks: &chunks,
        };
        let mut replicator = Replicator::default();
        let (first, more) = focus.wanted(&tree, &replicator.sent, 0);
        assert!(more);
        assert!(first.contains_key(&near) && first.contains_key(&mid));
        assert!(!first.contains_key(&far) && !first.contains_key(&gone));
        replicator.delta_streamed(&tree, &focus);
        focus.budget = 100;
        let (next, _) = focus.wanted(&tree, &replicator.sent, 0);
        assert_eq!((next[&near], next[&mid], next[&far]), (1, 3, 8));
        assert!(!next.contains_key(&gone));
    }

    #[test]
    fn parts_stream_by_chunk_as_they_move_and_come() {
        let mut tree = InstanceTree::new();
        let ws = tree.workspace();
        let part = |tree: &mut InstanceTree, parent: InstanceId, x: f32| {
            let id = tree.create(ClassKind::Part, "P").unwrap();
            tree.set(id, Property::Position, PropertyValue::Vec3(Vec3::new(x, 0.0, 0.0))).unwrap();
            tree.set(id, Property::Size, PropertyValue::Vec3(Vec3::new(1.0, 1.0, 1.0))).unwrap();
            tree.set_parent(id, Some(parent)).unwrap();
            id
        };
        let near = part(&mut tree, ws, 10.0);
        let far = part(&mut tree, ws, 3000.0);
        let wide = part(&mut tree, ws, 3000.0);
        tree.set(wide, Property::Size, PropertyValue::Vec3(Vec3::new(6000.0, 1.0, 1.0))).unwrap();
        let wanted = |tree: &InstanceTree, chunks: &mut Chunks| {
            chunks.refresh(tree, &HashSet::new());
            let focus = Focus {
                points: vec![Vec3::ZERO],
                radius: 256.0,
                near: 256.0,
                keep: f32::INFINITY,
                always: HashSet::new(),
                persistent: HashSet::new(),
                budget: 100,
                chunks,
            };
            focus.wanted(tree, &HashMap::new(), 0).0
        };
        let mut chunks = Chunks::default();
        let first = wanted(&tree, &mut chunks);
        assert!(first.contains_key(&near) && first.contains_key(&wide) && !first.contains_key(&far));

        tree.set(far, Property::Position, PropertyValue::Vec3(Vec3::new(40.0, 0.0, 0.0))).unwrap();
        let model = tree.create(ClassKind::Model, "M").unwrap();
        let inner = part(&mut tree, model, -20.0);
        tree.set_parent(model, Some(ws)).unwrap();
        let next = wanted(&tree, &mut chunks);
        assert!(next.contains_key(&far) && next.contains_key(&model) && next.contains_key(&inner));

        tree.set(
            model,
            Property::ModelStreamingMode,
            PropertyValue::Enum(playlibre_instance::EnumValue::ModelStreamingMode(
                ModelStreamingMode::Atomic,
            )),
        )
        .unwrap();
        tree.set(inner, Property::Position, PropertyValue::Vec3(Vec3::new(-5000.0, 0.0, 0.0))).unwrap();
        tree.destroy(near).unwrap();
        let last = wanted(&tree, &mut chunks);
        assert!(!last.contains_key(&model) && !last.contains_key(&inner) && !last.contains_key(&near));
        assert_eq!(chunks.role(inner), Some(Role::Inside));
    }

    use std::cell::RefCell;
    use std::rc::Rc;

    /// A small, repeatable random source for the hostile peer tests.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }

        fn below(&mut self, n: usize) -> usize {
            (self.next() % n.max(1) as u64) as usize
        }

        fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
            &items[self.below(items.len())]
        }

        /// An id: one that was sent, a small one, or nonsense.
        fn id(&mut self, known: &[u64]) -> Json {
            match self.below(4) {
                0 | 1 if !known.is_empty() => json!(*self.pick(known)),
                2 => json!(self.below(64)),
                _ => self.value(0),
            }
        }

        /// Any JSON value, odd ones often.
        fn value(&mut self, depth: usize) -> Json {
            match self.below(if depth > 2 { 9 } else { 12 }) {
                0 => Json::Null,
                1 => json!(self.below(2) == 0),
                2 => json!(*self.pick(&[0u64, 1, 7, u64::MAX, u32::MAX as u64 + 1])),
                3 => json!(*self.pick(&[-1i64, i64::MIN, -0x7fff_ffff])),
                4 => json!(*self.pick(&[1e300f64, -1e300, 1e-300, 0.5, -0.0, 3.4e38, 1e39])),
                5 => json!(*self.pick(&["", "x", "part", "Position", "terrain", "z", "\u{0}", "🙂"])),
                6 => json!("w".repeat(self.below(5000))),
                7 => json!([self.value(depth + 1), self.value(depth + 1), self.value(depth + 1)]),
                8 => json!([1e39, -1e39, 1e300]),
                9 => Json::Array((0..self.below(6)).map(|_| self.value(depth + 1)).collect()),
                10 => json!({ "$i": self.value(depth + 1) }),
                _ => {
                    let mut map = Map::new();
                    for _ in 0..self.below(5) {
                        let key = self.property_key();
                        map.insert(key, self.value(depth + 1));
                    }
                    Json::Object(map)
                }
            }
        }

        fn property_key(&mut self) -> String {
            let all = Property::ALL;
            match self.below(4) {
                0 => "nonsense".into(),
                _ => all[self.below(all.len())].file_name().to_owned(),
            }
        }

        /// Properties as they're sent: real names, any values.
        fn properties(&mut self) -> Json {
            let mut map = Map::new();
            for _ in 0..self.below(8) {
                let key = self.property_key();
                map.insert(key, self.value(1));
            }
            Json::Object(map)
        }

        fn class(&mut self) -> Json {
            let all = ClassKind::ALL;
            if self.below(8) == 0 { self.value(1) } else { json!(all[self.below(all.len())].file_name()) }
        }

        /// Terrain text, well formed or not.
        fn cells(&mut self) -> Json {
            let n = self.pick(&["1", "4096", "18446744073709551615", "-1", "x", ""]).to_string();
            let at = self.pick(&["0,0,0", "1,2", "2147483647,-2147483648,0", "a,b,c"]).to_string();
            json!(format!("{at}:{}*{n},{}*{n};{at}:3", self.below(30), self.below(300)))
        }
    }

    /// Everything a joined computer may send, filled in at random.
    fn guest_message(rng: &mut Rng, known: &[u64]) -> Json {
        let kind = *rng.pick(&[
            "input", "look", "move", "fire", "invoke", "click", "prompt", "tool", "reset", "voice",
            "activate", "hello", "nonsense",
        ]);
        let mut map = Map::new();
        map.insert("t".into(), json!(kind));
        for key in
            ["r", "p", "a", "call", "pos", "vel", "yaw", "look", "d", "seq", "name", "dir", "jump", "slot"]
        {
            if rng.below(2) == 0 {
                let value = if matches!(key, "r" | "p") { rng.id(known) } else { rng.value(0) };
                map.insert(key.into(), value);
            }
        }
        if kind == "voice" && rng.below(2) == 0 {
            map.insert("d".into(), json!(data_encoding::BASE64.encode(&vec![0xFF; rng.below(20000)])));
        }
        Json::Object(map)
    }

    /// Everything a host may send, filled in at random.
    fn host_message(rng: &mut Rng, made: &mut Vec<u64>) -> Json {
        match rng.below(10) {
            0..=4 => {
                let mut ops = Vec::new();
                for _ in 0..rng.below(40) {
                    let mut op = Map::new();
                    match rng.below(4) {
                        0 => {
                            let id = rng.next() % 4000;
                            made.push(id);
                            op.insert("c".into(), json!(id));
                            op.insert("k".into(), rng.class());
                        }
                        1 | 2 => {
                            op.insert("u".into(), rng.id(made));
                        }
                        _ => {
                            op.insert("d".into(), rng.id(made));
                        }
                    }
                    if rng.below(2) == 0 {
                        op.insert("p".into(), rng.id(made));
                    }
                    if rng.below(3) == 0 {
                        op.insert("n".into(), rng.value(1));
                    }
                    op.insert("v".into(), rng.properties());
                    for key in ["a", "e", "g"] {
                        if rng.below(4) == 0 {
                            op.insert(key.into(), rng.value(0));
                        }
                    }
                    if rng.below(6) == 0 {
                        let key = if rng.below(2) == 0 { "x" } else { "xs" };
                        op.insert(key.into(), rng.cells());
                    }
                    ops.push(Json::Object(op));
                }
                json!({ "t": "rep", "ops": ops })
            }
            5 => json!({ "t": "welcome", "total": rng.value(0), "services": rng.value(0) }),
            6 => json!({ "t": "you", "player": rng.id(made) }),
            7 => json!({ "t": "teleport", "seq": rng.value(0), "pos": rng.value(0), "yaw": rng.value(0) }),
            8 => json!({ "t": *rng.pick(&["event", "result", "voice", "kicked", "refused", "z"]),
                         "r": rng.id(made), "a": rng.value(0), "call": rng.value(0), "ok": rng.value(0),
                         "p": rng.id(made), "d": rng.value(0), "why": rng.value(0) }),
            _ => rng.value(0),
        }
    }

    fn quietly<T>(run: impl FnOnce() -> T) -> std::thread::Result<T> {
        let quiet = std::panic::take_hook();
        std::panic::set_hook(Box::new(|_| {}));
        let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(run));
        std::panic::set_hook(quiet);
        ran
    }

    fn panic_text(why: Box<dyn std::any::Any + Send>) -> String {
        why.downcast_ref::<String>()
            .cloned()
            .or_else(|| why.downcast_ref::<&str>().map(|s| s.to_string()))
            .unwrap_or_default()
    }

    /// A joined computer that sends nonsense can't crash the host or keep it busy.
    #[test]
    fn a_hostile_guest_cannot_crash_the_host() {
        let rounds: usize = std::env::var("FUZZ_ROUNDS").ok().and_then(|n| n.parse().ok()).unwrap_or(4);
        let ran = quietly(|| {
            let mut tree = InstanceTree::new();
            let ws = tree.workspace();
            for i in 0..20 {
                let part = tree.create(ClassKind::Part, format!("P{i}")).unwrap();
                tree.set_parent(part, Some(ws)).unwrap();
            }
            let remote = tree.create(ClassKind::RemoteEvent, "Remote").unwrap();
            tree.set_parent(remote, Some(tree.service(ClassKind::ReplicatedStorage).unwrap())).unwrap();
            let script = tree.create(ClassKind::Script, "Listen").unwrap();
            tree.set_parent(script, Some(ws)).unwrap();
            tree.set(script, Property::Source, PropertyValue::String(
                "game.ReplicatedStorage.Remote.OnServerEvent:Connect(function(p, ...) local t = {...} for _, v in t do tostring(v) end end)".into(),
            )).unwrap();
            let known: Vec<u64> =
                tree.descendants(tree.root()).unwrap().iter().map(|i| i.to_bits()).collect();
            let mut host = PlaySession::host(Rc::new(RefCell::new(tree)), 0, None, false).unwrap();
            let port = host.host_address().unwrap().port();
            let mut rng = Rng(0x5eed_0000_1111_2222);
            let mut slowest = Duration::ZERO;
            for _ in 0..rounds {
                let stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
                let mut guest = Conn::new(stream, Side::Joining).unwrap();
                guest.send(&json!({ "t": "hello", "name": rng.value(0), "version": PROTOCOL }));
                guest.send(&json!({ "t": "hello", "name": "Fuzz", "version": PROTOCOL }));
                for frame in 0..120 {
                    for _ in 0..rng.below(30) {
                        guest.send(&guest_message(&mut rng, &known));
                    }
                    if frame % 40 == 39 {
                        // Garbage straight onto the wire, past the encryption.
                        guest.send_raw(&[0xFF, 0xFF, 1, 2, 3]);
                    }
                    guest.flush();
                    let _ = guest.receive();
                    let began = Instant::now();
                    host.step(1.0 / 60.0, CharacterInput::default());
                    slowest = slowest.max(began.elapsed());
                }
            }
            slowest
        });
        match ran {
            Ok(slowest) => assert!(slowest < Duration::from_secs(2), "a host step took {slowest:?}"),
            Err(why) => panic!("the host crashed: {}", panic_text(why)),
        }
    }

    /// A host that sends nonsense can't crash a computer that joins it.
    #[test]
    fn a_hostile_host_cannot_crash_a_joined_computer() {
        let rounds: usize = std::env::var("FUZZ_ROUNDS").ok().and_then(|n| n.parse().ok()).unwrap_or(4);
        let mut rng = Rng(0x5eed_3333_4444_5555);
        for round in 0..rounds {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let address = listener.local_addr().unwrap().to_string();
            let tree: SharedTree = Rc::new(RefCell::new(InstanceTree::new()));
            let ran = quietly(|| {
                let mut joined = PlaySession::join(tree.clone(), &address, "Fuzz").unwrap();
                let (stream, _) = listener.accept().unwrap();
                let mut host = Conn::new(stream, Side::Hosting).unwrap();
                let mut made = Vec::new();
                let mut slowest = Duration::ZERO;
                for frame in 0..150 {
                    let _ = host.receive();
                    if host.ready() {
                        if frame < 3 {
                            let services: Map<String, Json> =
                                [ClassKind::Workspace, ClassKind::Players, ClassKind::ReplicatedStorage]
                                    .iter()
                                    .map(|c| (c.file_name().to_owned(), json!(c.file_name().len())))
                                    .collect();
                            made.extend(services.values().filter_map(Json::as_u64));
                            host.send(&json!({ "t": "welcome", "total": 10, "services": services }));
                        }
                        for _ in 0..rng.below(6) {
                            host.send(&host_message(&mut rng, &mut made));
                        }
                    }
                    host.flush();
                    let began = Instant::now();
                    joined.step(
                        1.0 / 60.0,
                        CharacterInput { move_dir: Vec3::new(1.0, 0.0, 0.0), ..Default::default() },
                    );
                    slowest = slowest.max(began.elapsed());
                    std::thread::sleep(Duration::from_millis(1));
                }
                slowest
            });
            match ran {
                Ok(slowest) => {
                    assert!(slowest < Duration::from_secs(2), "round {round}: a step took {slowest:?}")
                }
                Err(why) => panic!("round {round}: the joined computer crashed: {}", panic_text(why)),
            }
        }
    }
}

#[cfg(test)]
#[path = "steal_tests.rs"]
mod steal_tests;

#[cfg(feature = "view")]
fn loading_screen() -> bool {
    crate::view::LOADING_SCREEN.load(std::sync::atomic::Ordering::Relaxed)
}

#[cfg(not(feature = "view"))]
fn loading_screen() -> bool {
    false
}
