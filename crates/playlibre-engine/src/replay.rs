//! Replays: the same lines a host sends a joined computer, kept with when
//! they were made, and played back by joining them over a pipe.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::io::{ErrorKind, Read, Write};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

use playlibre_instance::serde_json::{Map, Value as Json, json};
use playlibre_instance::{ClassKind, InstanceId, InstanceTree, Property};
use playlibre_script::SharedTree;
use web_time::Instant;

use crate::character::{Character, CharacterInput};
use crate::net::{self, Conn, Link, Replicator, Side};
use crate::session::PlaySession;

const MAGIC: &[u8; 4] = b"LRXR";
const FORMAT: u32 = 1;
const EVERY: f64 = 1.0 / 30.0;
const KEY_EVERY: f64 = 10.0;
const KEY_EVERY_BIG: f64 = 30.0;
const PHONE: bool = cfg!(any(target_os = "android", target_os = "ios"));
const BIG_KEY: usize = 2 * 1024 * 1024;
pub const KEEP: f64 = 120.0;
const MAX_FILE: usize = 512 * 1024 * 1024;

const DELTA: u8 = 0;
const KEY: u8 = 1;
const WORLD: u8 = 2;
const BRIDGE: u8 = 3;

/// A line, and what it is: a change, a keyframe's first line (`KEY`) and
/// the rest of it (`WORLD`), sent only when watching starts there, or
/// changes at the same moment sent only when it doesn't (`BRIDGE`, which
/// only replays saved by older versions have).
#[derive(Clone)]
pub(crate) struct Frame {
    at: f64,
    kind: u8,
    line: Arc<[u8]>,
}

/// A stretch of a game, ready to watch or save.
#[derive(Clone, Default)]
pub struct Recording {
    frames: Vec<Frame>,
    me: Option<u64>,
}

impl Recording {
    pub fn length(&self) -> f64 {
        self.frames.last().map_or(0.0, |f| f.at)
    }

    pub fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut raw = Vec::new();
        raw.extend_from_slice(&self.me.map_or(0, |m| m.wrapping_add(1)).to_le_bytes());
        for f in &self.frames {
            raw.extend_from_slice(&f.at.to_le_bytes());
            raw.push(f.kind);
            raw.extend_from_slice(&(f.line.len() as u32).to_le_bytes());
            raw.extend_from_slice(&f.line);
        }
        let mut out = Vec::with_capacity(raw.len() / 3);
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&FORMAT.to_le_bytes());
        out.extend_from_slice(&net::PROTOCOL.to_le_bytes());
        let mut enc = flate2::write::DeflateEncoder::new(out, flate2::Compression::fast());
        let _ = enc.write_all(&raw);
        enc.finish().unwrap_or_default()
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, String> {
        let bad = || "not a replay".to_owned();
        let head = bytes.get(..16).ok_or_else(bad)?;
        if &head[..4] != MAGIC || head[4..8] != FORMAT.to_le_bytes() {
            return Err(bad());
        }
        if head[8..16] != net::PROTOCOL.to_le_bytes() {
            return Err("made by another version".to_owned());
        }
        let mut raw = Vec::new();
        flate2::read::DeflateDecoder::new(&bytes[16..])
            .take(MAX_FILE as u64 + 1)
            .read_to_end(&mut raw)
            .map_err(|_| bad())?;
        if raw.len() > MAX_FILE {
            return Err("too big".to_owned());
        }
        let mut rest = raw.as_slice();
        let mut take = |n: usize| -> Option<&[u8]> {
            let (a, b) = rest.split_at_checked(n)?;
            rest = b;
            Some(a)
        };
        let me = u64::from_le_bytes(take(8).ok_or_else(bad)?.try_into().map_err(|_| bad())?);
        let mut frames = Vec::new();
        while let Some(at) = take(8) {
            let at = f64::from_le_bytes(at.try_into().map_err(|_| bad())?);
            let kind = take(1).ok_or_else(bad)?[0];
            let len = u32::from_le_bytes(take(4).ok_or_else(bad)?.try_into().map_err(|_| bad())?);
            let line: Arc<[u8]> = take(len as usize).ok_or_else(bad)?.into();
            if !at.is_finite() || kind > BRIDGE || frames.last().is_some_and(|f: &Frame| f.at > at) {
                return Err(bad());
            }
            frames.push(Frame { at, kind, line });
        }
        if frames.first().is_none_or(|f| f.kind != KEY) {
            return Err(bad());
        }
        Ok(Self { frames, me: me.checked_sub(1) })
    }

    pub fn save(&self, path: &std::path::Path) -> std::io::Result<()> {
        std::fs::write(path, self.to_bytes())
    }

    pub fn load(path: &std::path::Path) -> Result<Self, String> {
        let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
        Self::from_bytes(&bytes)
    }

    fn key_before(&self, at: f64) -> usize {
        self.frames.iter().rposition(|f| f.kind == KEY && f.at <= at).unwrap_or(0)
    }
}

/// Keeps the last [`KEEP`] seconds of a game.
pub(crate) struct Recorder {
    replicator: Replicator,
    clock: f64,
    frames: VecDeque<Frame>,
    last: f64,
    last_key: f64,
    key_every: f64,
    sized: bool,
    /// The first line of the keyframe being written.
    welcome: Map<String, Json>,
    pub(crate) me: Option<InstanceId>,
    packer: Packer,
}

type Packed = (Arc<[u8]>, Arc<[u8]>);

struct Packer {
    jobs: Option<Sender<Arc<[u8]>>>,
    done: Receiver<Packed>,
}

impl Packer {
    fn new() -> Self {
        let (jobs, todo) = channel::<Arc<[u8]>>();
        let (back, done) = channel();
        let work = move || {
            for line in todo {
                if let Some(packed) = net::pack(&line)
                    && back.send((line, packed.into())).is_err()
                {
                    break;
                }
            }
        };
        let jobs = std::thread::Builder::new().name("replay-pack".into()).spawn(work).ok().map(|_| jobs);
        Self { jobs, done }
    }

    fn line(&self, line: Vec<u8>) -> Arc<[u8]> {
        let Some(jobs) = self.jobs.as_ref().filter(|_| line.len() > net::COMPRESS_OVER) else {
            return net::encode_line(line);
        };
        let line: Arc<[u8]> = line.into();
        let _ = jobs.send(line.clone());
        line
    }
}

impl Recorder {
    pub(crate) fn new() -> Self {
        Self {
            replicator: Replicator::sending(net::Code::LeftOut),
            clock: 0.0,
            frames: VecDeque::new(),
            last: f64::NEG_INFINITY,
            last_key: f64::NEG_INFINITY,
            key_every: if PHONE { KEY_EVERY_BIG } else { KEY_EVERY },
            sized: false,
            welcome: Map::new(),
            me: None,
            packer: Packer::new(),
        }
    }

    pub(crate) fn now(&self) -> f64 {
        self.clock
    }

    pub(crate) fn record(&mut self, tree: &InstanceTree, dt: f32) {
        self.clock += f64::from(dt);
        let now = self.clock;
        if now - self.last < EVERY {
            return;
        }
        self.last = now;
        while let Ok((line, packed)) = self.packer.done.try_recv() {
            if let Some(f) = self.frames.iter_mut().rev().find(|f| Arc::ptr_eq(&f.line, &line)) {
                f.line = packed;
            }
        }
        let first = self.last_key == f64::NEG_INFINITY;
        let ops = self.replicator.delta(tree);
        if first {
            self.last_key = now;
            self.welcome = welcome(tree);
            self.add_keyframe(net::world_lines(&ops), ops.len());
        } else if !ops.is_empty() {
            let line = self.packer.line(net::rep_line(&ops, ""));
            self.frames.push_back(Frame { at: now, kind: DELTA, line });
        }
        if !self.sized && !self.replicator.picturing() && now - self.last_key >= KEY_EVERY {
            self.sized = true;
            let from = self.frames.partition_point(|f| f.at < self.last_key);
            let size: usize = self
                .frames
                .range(from..)
                .take_while(|f| f.at == self.last_key)
                .filter(|f| f.kind == WORLD)
                .map(|f| f.line.len())
                .sum();
            self.key_every = if size > BIG_KEY || PHONE { KEY_EVERY_BIG } else { KEY_EVERY };
        }
        // Later keyframes are written a little at a time, over half the
        // time to the next one: a big world all at once is a long frame.
        if !first && !self.replicator.picturing() && now - self.last_key >= self.key_every {
            self.last_key = now;
            self.welcome = welcome(tree);
            self.replicator.begin_picture(tree, (self.key_every / EVERY / 2.0) as usize);
        }
        if let Some((lines, total)) = self.replicator.picture_part(tree) {
            let lines = lines.into_iter().map(|line| self.packer.line(line)).collect();
            self.add_keyframe(lines, total);
        }
        let cut = now - KEEP;
        let keep_from = self.frames.iter().rposition(|f| f.kind == KEY && f.at <= cut).unwrap_or(0);
        self.frames.drain(..keep_from);
    }

    /// Puts a keyframe in where it was begun: after that moment's changes,
    /// before the ones since.
    fn add_keyframe(&mut self, world: Vec<Arc<[u8]>>, total: usize) {
        let at = self.last_key;
        let mut welcome = std::mem::take(&mut self.welcome);
        welcome.insert("total".to_owned(), json!(total));
        let line = net::encode_line(playlibre_instance::serde_json::to_vec(&welcome).unwrap_or_default());
        self.sized = false;
        let since = self.frames.split_off(self.frames.partition_point(|f| f.at <= at));
        self.frames.push_back(Frame { at, kind: KEY, line });
        self.frames.extend(world.into_iter().map(|line| Frame { at, kind: WORLD, line }));
        self.frames.extend(since);
    }

    /// What was kept from `from` (this recorder's seconds) on, from the
    /// keyframe before it, with times counted from that keyframe.
    pub(crate) fn recording(&self, from: f64) -> (Recording, f64) {
        let start = self.frames.iter().rposition(|f| f.kind == KEY && f.at <= from).unwrap_or(0);
        let Some(base) = self.frames.get(start).map(|f| f.at) else { return (Recording::default(), 0.0) };
        let frames = self.frames.iter().skip(start).map(|f| Frame { at: f.at - base, ..f.clone() }).collect();
        (Recording { frames, me: self.me.map(InstanceId::to_bits) }, base)
    }
}

fn welcome(tree: &InstanceTree) -> Map<String, Json> {
    let services: Map<String, Json> = net::SHARED
        .iter()
        .filter_map(|c| Some((c.file_name().to_owned(), net::bits(tree.service(*c)?))))
        .collect();
    let line = json!({ "t": "welcome", "services": services, "ka": true });
    line.as_object().cloned().unwrap_or_default()
}

#[derive(Default)]
struct Shared {
    bytes: VecDeque<u8>,
    closed: bool,
}

/// One end of a two-way pipe in memory.
pub(crate) struct End {
    read: Rc<RefCell<Shared>>,
    write: Rc<RefCell<Shared>>,
}

impl Drop for End {
    fn drop(&mut self) {
        self.write.borrow_mut().closed = true;
    }
}

impl Read for End {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let mut s = self.read.borrow_mut();
        if s.bytes.is_empty() {
            return if s.closed { Ok(0) } else { Err(ErrorKind::WouldBlock.into()) };
        }
        let n = buf.len().min(s.bytes.len());
        for (b, v) in buf.iter_mut().zip(s.bytes.drain(..n)) {
            *b = v;
        }
        Ok(n)
    }
}

impl Write for End {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.write.borrow_mut().bytes.extend(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

pub(crate) fn pipe() -> (End, End) {
    let a = Rc::new(RefCell::new(Shared::default()));
    let b = Rc::new(RefCell::new(Shared::default()));
    (End { read: a.clone(), write: b.clone() }, End { read: b, write: a })
}

/// Plays a recording to a joined session, as its host.
pub(crate) struct Feed {
    conn: Conn,
    pub(crate) recording: Rc<Recording>,
    next: usize,
    pub(crate) clock: f64,
    pub(crate) until: f64,
    pub(crate) speed: f32,
    pub(crate) paused: bool,
    started: bool,
}

impl Feed {
    pub(crate) fn new(
        end: End,
        recording: Rc<Recording>,
        from: f64,
        until: Option<f64>,
    ) -> std::io::Result<Self> {
        let length = recording.length();
        Ok(Self {
            conn: Conn::over(Box::new(end), Side::Hosting)?,
            next: 0,
            clock: from.clamp(0.0, length),
            until: until.unwrap_or(length).min(length),
            recording,
            speed: 1.0,
            paused: false,
            started: false,
        })
    }

    pub(crate) fn pump(&mut self, dt: f32) {
        let _ = self.conn.receive_all();
        if !self.conn.ready() {
            return;
        }
        let frames = &self.recording.frames;
        if !self.started {
            self.started = true;
            self.next = self.recording.key_before(self.clock);
            let at = frames.get(self.next).map_or(0.0, |f| f.at);
            while let Some(f) = frames.get(self.next).filter(|f| f.at == at && f.kind != DELTA) {
                if f.kind != BRIDGE {
                    self.conn.send_encoded(&f.line);
                }
                self.next += 1;
            }
        } else if !self.paused {
            self.clock = (self.clock + f64::from(dt * self.speed)).min(self.until);
        }
        while let Some(f) = frames.get(self.next).filter(|f| f.at <= self.clock) {
            if matches!(f.kind, DELTA | BRIDGE) {
                self.conn.send(&json!({ "t": "at", "s": self.next, "c": f.at }));
                self.conn.send_encoded(&f.line);
            }
            self.next += 1;
        }
        if self.conn.due_keep_alive(Instant::now()) {
            self.conn.send(&json!({ "t": "ka" }));
        }
        self.conn.flush();
    }

    pub(crate) fn done(&self) -> bool {
        self.started && self.clock >= self.until
    }
}

const BEFORE: f64 = 4.0;
const AFTER: f64 = 1.5;

pub(crate) struct Fallen {
    humanoid: InstanceId,
    at: f64,
    by: Option<u64>,
    shown: bool,
}

fn killer(tree: &InstanceTree, humanoid: InstanceId, me: Option<InstanceId>) -> Option<u64> {
    let tag = tree.find_first_child(humanoid, "creator").ok().flatten()?;
    let by = tree.get_ref(tag, Property::ObjectValue)?;
    if Some(by) == me || tree.is_destroyed(by).unwrap_or(true) {
        return None;
    }
    let model =
        if tree.class(by) == Ok(ClassKind::Player) { tree.get_ref(by, Property::Character)? } else { by };
    (tree.find_first_child_of_class(model, ClassKind::Humanoid).ok().flatten() != Some(humanoid))
        .then_some(by.to_bits())
}

impl PlaySession {
    /// Watches `recording` from `from` seconds in.
    pub fn watch(tree: SharedTree, recording: Rc<Recording>, from: f64) -> Result<Self, String> {
        let follow = recording.me;
        Self::watch_part(tree, recording, from, None, follow)
    }

    fn watch_part(
        tree: SharedTree,
        recording: Rc<Recording>,
        from: f64,
        until: Option<f64>,
        follow: Option<u64>,
    ) -> Result<Self, String> {
        let (here, there) = pipe();
        let feed = Feed::new(there, recording, from, until).map_err(|e| e.to_string())?;
        let mut session = Self::watch_over(tree, Box::new(here))?;
        session.feed = Some(Box::new(feed));
        session.follow = follow;
        Ok(session)
    }

    pub fn set_recording(&mut self, on: bool) {
        if !on {
            self.recorder = None;
        } else if self.recorder.is_none() && self.feed.is_none() {
            self.recorder = Some(Box::new(Recorder::new()));
        }
    }

    /// The last [`KEEP`] seconds.
    pub fn recording(&self) -> Option<Recording> {
        let r = self.recorder.as_ref()?;
        Some(r.recording(f64::NEG_INFINITY).0).filter(|r| !r.is_empty())
    }

    pub fn replay(&self) -> Option<Rc<Recording>> {
        self.feed.as_ref().map(|f| f.recording.clone())
    }

    /// Where a replay is, and how long it is.
    pub fn replay_time(&self) -> Option<(f64, f64)> {
        self.feed.as_ref().map(|f| (f.clock, f.until))
    }

    pub fn replay_paused(&self) -> bool {
        self.feed.as_ref().is_some_and(|f| f.paused)
    }

    pub fn set_replay_paused(&mut self, paused: bool) {
        if let Some(f) = &mut self.feed {
            f.paused = paused;
        }
    }

    pub fn replay_speed(&self) -> f32 {
        self.feed.as_ref().map_or(1.0, |f| f.speed)
    }

    pub fn set_replay_speed(&mut self, speed: f32) {
        if let Some(f) = &mut self.feed {
            f.speed = speed.clamp(0.125, 8.0);
        }
    }

    pub fn replay_done(&self) -> bool {
        self.feed.as_ref().is_some_and(|f| f.done())
    }

    /// Follows the next player in a replay.
    pub fn follow_next(&mut self) {
        let Link::Client(joined) = &self.link else { return };
        let tree = self.runtime.tree().borrow();
        let Some(players) = tree.service(ClassKind::Players) else { return };
        let mut all: Vec<u64> = tree
            .children(players)
            .unwrap_or_default()
            .iter()
            .filter(|p| tree.class(**p) == Ok(ClassKind::Player))
            .filter_map(|p| joined.back.get(p).copied())
            .collect();
        all.sort_unstable();
        let next = match self.follow.and_then(|f| all.iter().position(|p| *p == f)) {
            Some(i) => all.get(i + 1).or(all.first()),
            None => all.first(),
        };
        self.follow = next.copied();
    }

    pub(crate) fn followed(&self, follow: u64) -> Option<InstanceId> {
        let Link::Client(joined) = &self.link else { return None };
        let id = joined.local(follow)?;
        let tree = self.runtime.tree().borrow();
        let model =
            if tree.class(id) == Ok(ClassKind::Player) { tree.get_ref(id, Property::Character)? } else { id };
        Character::from_model(&tree, model)
            .map(|c| c.root)
            .or_else(|| tree.get_ref(model, Property::PrimaryPart))
    }

    pub fn in_killcam(&self) -> bool {
        self.killcam.is_some()
    }

    /// The session being drawn: a killcam while one plays.
    pub fn shown(&self) -> &PlaySession {
        self.killcam.as_deref().unwrap_or(self)
    }

    pub fn shown_mut(&mut self) -> &mut PlaySession {
        if self.killcam.is_some() {
            return self.killcam.as_deref_mut().expect("checked");
        }
        self
    }

    pub fn shown_tree(&self) -> SharedTree {
        self.shown().runtime.tree().clone()
    }

    pub(crate) fn after_step(&mut self, dt: f32) {
        if let Some(k) = &mut self.killcam {
            k.step(dt, CharacterInput::default());
            if k.replay_done() || k.disconnected() {
                self.killcam = None;
            }
        }
        let me = self.local_player();
        let character = self.character();
        let Some(recorder) = &mut self.recorder else { return };
        recorder.me = me;
        let tree = self.runtime.tree().clone();
        recorder.record(&tree.borrow(), dt);
        let now = recorder.now();
        let t = tree.borrow();
        let dead = character.filter(|c| t.get_number(c.humanoid, Property::Health).is_some_and(|h| h <= 0.0));
        match (&mut self.fallen, dead) {
            (None, Some(c)) => {
                let by = killer(&t, c.humanoid, me);
                self.fallen = Some(Fallen { humanoid: c.humanoid, at: now, by, shown: false });
            }
            (Some(f), dead) if self.killcam.is_none() && dead.is_none_or(|c| c.humanoid != f.humanoid) => {
                self.fallen = None;
            }
            _ => {}
        }
        drop(t);
        let Some(f) = self.fallen.as_mut().filter(|f| !f.shown && now >= f.at + AFTER) else { return };
        f.shown = true;
        let (Some(by), Some(recorder)) = (f.by, &self.recorder) else { return };
        let (recording, base) = recorder.recording(f.at - BEFORE);
        let (from, until) = (f.at - BEFORE - base, f.at + AFTER - base);
        let fresh = Rc::new(RefCell::new(InstanceTree::new()));
        if let Ok(k) = Self::watch_part(fresh, Rc::new(recording), from, Some(until), Some(by)) {
            self.killcam = Some(Box::new(k));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use playlibre_instance::{PropertyValue, Vec3};

    fn shared(tree: InstanceTree) -> SharedTree {
        Rc::new(RefCell::new(tree))
    }

    fn world() -> (InstanceTree, InstanceId) {
        let mut tree = InstanceTree::new();
        let ws = tree.workspace();
        let part = tree.create(ClassKind::Part, "Mover").unwrap();
        tree.set(part, Property::Anchored, PropertyValue::Bool(true)).unwrap();
        tree.set_parent(part, Some(ws)).unwrap();
        (tree, part)
    }

    fn mover_x(tree: &SharedTree) -> Option<f32> {
        let t = tree.borrow();
        let part = t.find_first_child(t.workspace(), "Mover").ok().flatten()?;
        t.get_vec3(part, Property::Position).map(|p| p.x)
    }

    fn played(moves: usize) -> (Recording, f64) {
        let (tree, part) = world();
        let tree = shared(tree);
        let mut session = PlaySession::start(tree.clone(), false).unwrap();
        session.set_recording(true);
        for i in 0..moves {
            tree.borrow_mut()
                .set(part, Property::Position, PropertyValue::Vec3(Vec3::new(i as f32, 0.0, 0.0)))
                .unwrap();
            session.step(0.05, CharacterInput::default());
        }
        let recording = session.recording().unwrap();
        let length = recording.length();
        (recording, length)
    }

    #[test]
    fn a_recording_reads_back_the_same() {
        let (recording, length) = played(40);
        let again = Recording::from_bytes(&recording.to_bytes()).unwrap();
        assert_eq!(again.frames.len(), recording.frames.len());
        assert_eq!(again.length(), length);
        assert!(Recording::from_bytes(b"LRXRnope").is_err());
        let mut broken = recording.to_bytes();
        broken.truncate(broken.len() / 2);
        assert!(Recording::from_bytes(&broken).is_err());
    }

    #[test]
    fn only_the_last_stretch_is_kept() {
        let (recording, length) = played(((KEEP + 2.0 * KEY_EVERY) / 0.05) as usize);
        assert!(length <= KEEP + KEY_EVERY + 0.1, "{length}");
        assert!(length >= KEEP - 0.1, "{length}");
        assert_eq!(recording.frames[0].kind, KEY);
    }

    fn watch_until(
        tree: &SharedTree,
        watching: &mut PlaySession,
        done: impl Fn(&SharedTree) -> bool,
    ) -> bool {
        for _ in 0..400 {
            watching.step(0.05, CharacterInput::default());
            std::thread::sleep(std::time::Duration::from_millis(5));
            if done(tree) {
                return true;
            }
        }
        false
    }

    #[test]
    fn a_replay_shows_the_world_as_it_was() {
        let (recording, _) = played(60);
        let recording = Rc::new(recording);
        let tree = shared(InstanceTree::new());
        let mut watching = PlaySession::watch(tree.clone(), recording.clone(), 0.0).unwrap();
        assert!(watch_until(&tree, &mut watching, |t| mover_x(t).is_some()));
        assert!(mover_x(&tree).unwrap() < 10.0);
        assert!(watching.joining().is_none());
        assert!(watch_until(&tree, &mut watching, |t| mover_x(t) == Some(59.0)), "{:?}", mover_x(&tree));
        assert!(watching.replay_done());
        assert!(watching.take_log().iter().all(|l| l.level != crate::session::LogLevel::Warn));

        let tree = shared(InstanceTree::new());
        let mut later = PlaySession::watch(tree.clone(), recording, 2.0).unwrap();
        assert!(watch_until(&tree, &mut later, |t| mover_x(t).is_some()));
        let x = mover_x(&tree).unwrap();
        assert!((35.0..=45.0).contains(&x), "{x}");
    }

    #[test]
    fn keyframes_along_the_way_dont_make_things_twice() {
        let (recording, length) = played(((KEY_EVERY * 2.5) / 0.05) as usize);
        assert!(recording.frames.iter().filter(|f| f.kind == KEY).count() >= 3);
        let last = (length / 0.05).round() as f32;
        let tree = shared(InstanceTree::new());
        let mut watching = PlaySession::watch(tree.clone(), Rc::new(recording), 0.0).unwrap();
        watching.set_replay_speed(8.0);
        assert!(watch_until(&tree, &mut watching, |t| mover_x(t) == Some(last)), "{:?}", mover_x(&tree));
        let t = tree.borrow();
        assert_eq!(
            t.children(t.workspace()).unwrap().iter().filter(|c| t.name(**c) == Ok("Mover")).count(),
            1
        );
    }

    #[test]
    fn watching_from_a_later_keyframe_shows_that_moment() {
        // The keyframe at ten seconds is written over the seconds after it,
        // while the part moves on and others come and go.
        let (tree, part) = world();
        let tree = shared(tree);
        let mut session = PlaySession::start(tree.clone(), false).unwrap();
        session.set_recording(true);
        let mut others = VecDeque::new();
        for i in 0..400 {
            {
                let mut t = tree.borrow_mut();
                t.set(part, Property::Position, PropertyValue::Vec3(Vec3::new(i as f32, 0.0, 0.0))).unwrap();
                let ws = t.workspace();
                let new = t.create(ClassKind::Part, format!("Item{i}")).unwrap();
                t.set(new, Property::Anchored, PropertyValue::Bool(true)).unwrap();
                t.set_parent(new, Some(ws)).unwrap();
                others.push_back(new);
                if others.len() > 5 {
                    t.destroy(others.pop_front().unwrap()).unwrap();
                }
            }
            session.step(0.05, CharacterInput::default());
        }
        let recording = session.recording().unwrap();
        let key = recording.frames.iter().rfind(|f| f.kind == KEY).unwrap().at;
        assert!((9.9..10.2).contains(&key), "{key}");
        let shown = shared(InstanceTree::new());
        let mut watching = PlaySession::watch(shown.clone(), Rc::new(recording), key + 0.01).unwrap();
        watching.set_replay_paused(true);
        assert!(watch_until(&shown, &mut watching, |t| mover_x(t).is_some()));
        let x = mover_x(&shown).unwrap();
        assert!((198.0..=204.0).contains(&x), "{x}");
        let items = |tree: &SharedTree| {
            let t = tree.borrow();
            let named = |c: &InstanceId| t.name(*c).ok().filter(|n| n.starts_with("Item")).map(str::to_owned);
            t.children(t.workspace()).unwrap().iter().filter_map(named).collect::<Vec<_>>()
        };
        let last: usize = x as usize;
        assert_eq!(items(&shown), (last - 4..=last).map(|i| format!("Item{i}")).collect::<Vec<_>>());
        watching.set_replay_paused(false);
        watching.set_replay_speed(8.0);
        assert!(watch_until(&shown, &mut watching, |t| mover_x(t) == Some(399.0)), "{:?}", mover_x(&shown));
        assert_eq!(items(&shown), items(&tree));
    }

    #[test]
    fn a_paused_replay_stays_put() {
        let (recording, _) = played(60);
        let tree = shared(InstanceTree::new());
        let mut watching = PlaySession::watch(tree.clone(), Rc::new(recording), 1.0).unwrap();
        watching.set_replay_paused(true);
        assert!(watch_until(&tree, &mut watching, |t| mover_x(t).is_some()));
        let settle = |w: &mut PlaySession| {
            for _ in 0..60 {
                w.step(0.05, CharacterInput::default());
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        };
        settle(&mut watching);
        settle(&mut watching);
        let x = mover_x(&tree);
        settle(&mut watching);
        assert_eq!(mover_x(&tree), x);
        assert_eq!(watching.replay_time().unwrap().0, 1.0);
    }

    #[test]
    fn being_knocked_out_by_someone_shows_them_doing_it() {
        let (tree, _) = world();
        let tree = shared(tree);
        let mut session = PlaySession::start(tree.clone(), true).unwrap();
        session.set_recording(true);
        let rival = session.add_player("Rival", true);
        session.load_characters_now();
        for _ in 0..100 {
            session.step(0.05, CharacterInput::default());
        }
        let humanoid = session.character().unwrap().humanoid;
        {
            let mut t = tree.borrow_mut();
            let tag = t.create(ClassKind::ObjectValue, "creator").unwrap();
            t.set(tag, Property::ObjectValue, PropertyValue::Ref(Some(rival))).unwrap();
            t.set_parent(tag, Some(humanoid)).unwrap();
            t.set(humanoid, Property::Health, PropertyValue::Number(0.0)).unwrap();
        }
        let mut shown = false;
        for _ in 0..40 {
            session.step(0.05, CharacterInput::default());
            shown |= session.in_killcam();
        }
        assert!(shown);
        let mut followed = false;
        for _ in 0..200 {
            session.step(0.05, CharacterInput::default());
            if let Some(k) = session.killcam.as_deref() {
                followed |= k.focus().is_some();
                assert!(!Rc::ptr_eq(&session.shown_tree(), &tree));
            }
        }
        assert!(followed);
        assert!(!session.in_killcam());
        assert!(Rc::ptr_eq(&session.shown_tree(), &tree));
    }

    #[test]
    fn a_joined_player_knocked_out_by_the_host_sees_the_host() {
        let (tree, _) = world();
        let host_tree = shared(tree);
        let mut host = PlaySession::host(host_tree.clone(), 0, None, true).unwrap();
        let port = host.host_address().unwrap().port();
        let guest_tree = shared(InstanceTree::new());
        let mut guest = PlaySession::join(guest_tree.clone(), &format!("127.0.0.1:{port}"), "Guest").unwrap();
        guest.set_recording(true);
        let run = |host: &mut PlaySession, guest: &mut PlaySession, steps: usize| {
            let mut shown = false;
            for _ in 0..steps {
                host.step(1.0 / 30.0, CharacterInput::default());
                guest.step(1.0 / 30.0, CharacterInput::default());
                shown |= guest.in_killcam();
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            shown
        };
        run(&mut host, &mut guest, 240);
        assert!(guest.character().is_some(), "the guest never got a character");
        let (me, them) = (host.local_player().unwrap(), {
            let t = host_tree.borrow();
            let players = t.service(ClassKind::Players).unwrap();
            t.children(players).unwrap().iter().copied().find(|p| Some(*p) != host.local_player()).unwrap()
        });
        {
            let mut t = host_tree.borrow_mut();
            let model = t.get_ref(them, Property::Character).unwrap();
            let humanoid = t.find_first_child_of_class(model, ClassKind::Humanoid).unwrap().unwrap();
            let tag = t.create(ClassKind::ObjectValue, "creator").unwrap();
            t.set(tag, Property::ObjectValue, PropertyValue::Ref(Some(me))).unwrap();
            t.set_parent(tag, Some(humanoid)).unwrap();
            t.set(humanoid, Property::Health, PropertyValue::Number(0.0)).unwrap();
        }
        assert!(run(&mut host, &mut guest, 120));
        let followed = guest.killcam.as_deref().and_then(|k| k.focus());
        assert!(followed.is_some());
    }

    #[test]
    fn falling_alone_shows_no_killcam() {
        let (tree, _) = world();
        let tree = shared(tree);
        let mut session = PlaySession::start(tree.clone(), true).unwrap();
        session.set_recording(true);
        for _ in 0..40 {
            session.step(0.05, CharacterInput::default());
        }
        let humanoid = session.character().unwrap().humanoid;
        tree.borrow_mut().set(humanoid, Property::Health, PropertyValue::Number(0.0)).unwrap();
        for _ in 0..100 {
            session.step(0.05, CharacterInput::default());
            assert!(!session.in_killcam());
        }
    }
}
