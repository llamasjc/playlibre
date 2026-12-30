//! Mixes playing sounds into what the speakers get.
//!
//! The game sends a [`Control`]'s orders to a [`Mixer`], which lives where
//! the sound is made (the speakers' own thread, see [`crate::speakers`]).
//! Each voice reads a [`Clip`], goes through its own effects, volume and
//! place, and into its group; groups go into each other and then out.

use std::collections::HashMap;
use std::io::Cursor;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

use rodio::Source;

use crate::sound_effects::{Chain, Effect, Reverb};

pub type Frame = [f32; 2];

/// Frames mixed at a time.
pub const BLOCK: usize = 128;

/// Clips up to this many seconds are kept unpacked.
const UNPACKED: f64 = 10.0;

/// Seconds a voice takes to go quiet or come back.
const FADE: f32 = 0.005;

const SMALL: bool = cfg!(any(target_os = "android", target_os = "ios", target_arch = "wasm32"));

/// Voices mixed at once; the quietest others keep time without being heard.
const MOST: usize = if SMALL { 24 } else { usize::MAX };

/// Voices quieter than this keep time without being heard.
const QUIET: f32 = 0.0005;

/// A loaded sound file.
pub struct Clip {
    pub bytes: Arc<[u8]>,
    pub rate: u32,
    pub channels: usize,
    /// In seconds.
    pub length: f64,
    pub samples: Option<Arc<[i16]>>,
}

type Decoder = rodio::Decoder<Cursor<Arc<[u8]>>>;

fn decoder(bytes: &Arc<[u8]>) -> Option<Decoder> {
    let (len, bytes) = (bytes.len() as u64, bytes.clone());
    std::panic::catch_unwind(move || {
        rodio::Decoder::builder().with_byte_len(len).with_data(Cursor::new(bytes)).build().ok()
    })
    .ok()
    .flatten()
}

/// The length of an Ogg Vorbis file, from its last page.
fn ogg_length(bytes: &[u8]) -> Option<f64> {
    let head = bytes.get(..256.min(bytes.len()))?.windows(7).position(|w| w == b"\x01vorbis")?;
    let rate = u32::from_le_bytes(bytes.get(head + 12..head + 16)?.try_into().ok()?);
    let last = bytes.windows(4).rposition(|w| w == b"OggS")?;
    let frames = u64::from_le_bytes(bytes.get(last + 6..last + 14)?.try_into().ok()?);
    (rate > 0 && frames < u64::MAX / 2).then(|| frames as f64 / f64::from(rate))
}

impl Clip {
    pub fn load(bytes: Vec<u8>) -> Option<Clip> {
        let bytes: Arc<[u8]> = bytes.into();
        let mut d = decoder(&bytes)?;
        let (rate, channels) = (d.sample_rate().get(), usize::from(d.channels().get()));
        let mut length = d.total_duration().map(|t| t.as_secs_f64()).or_else(|| ogg_length(&bytes));
        let mut samples = None;
        if length.is_none_or(|l| l <= UNPACKED) {
            let most = (UNPACKED * 1.5 * f64::from(rate)) as usize * channels;
            let whole = |x: f32| (x * 32_767.0).clamp(-32_768.0, 32_767.0) as i16;
            let found: Vec<i16> = d.by_ref().take(most).map(whole).collect();
            if found.len() < most {
                length = Some((found.len() / channels) as f64 / f64::from(rate));
                samples = Some(found.into());
            } else if length.is_none() {
                length = Some((most + d.count()) as f64 / (channels as f64 * f64::from(rate)));
            }
        }
        Some(Clip { bytes, rate, channels, length: length?, samples })
    }

    /// Loads it on a worker, or here when there is none.
    #[cfg(target_arch = "wasm32")]
    pub async fn load_away(bytes: Vec<u8>) -> Option<Clip> {
        if let Some(out) = crate::offload::call(crate::offload::SOUND, bytes.clone()).await {
            return sound_done(bytes, &out);
        }
        Clip::load(bytes)
    }
}

pub(crate) fn sound_work(job: &[u8]) -> Vec<u8> {
    let Some(clip) = Clip::load(job.to_vec()) else { return Vec::new() };
    let mut w = crate::offload::Writer::default();
    w.u32(clip.rate);
    w.u32(clip.channels as u32);
    w.u64(clip.length.to_bits());
    if let Some(samples) = &clip.samples {
        w.0.reserve(samples.len() * 2);
        for s in samples.iter() {
            w.0.extend_from_slice(&s.to_le_bytes());
        }
    }
    w.0
}

#[cfg(any(target_arch = "wasm32", test))]
fn sound_done(bytes: Vec<u8>, out: &[u8]) -> Option<Clip> {
    let mut r = crate::offload::Reader(out);
    let (rate, channels, length) = (r.u32()?, r.u32()? as usize, f64::from_bits(r.u64()?));
    (rate > 0 && channels > 0).then_some(())?;
    let samples = (!r.0.is_empty())
        .then(|| r.0.as_chunks::<2>().0.iter().map(|b| i16::from_le_bytes(*b)).collect::<Arc<[i16]>>());
    Some(Clip { bytes: bytes.into(), rate, channels, length, samples })
}

enum Reader {
    Samples(Arc<[i16]>),
    Stream(Box<Decoder>),
}

/// Where in a clip to play, in frames.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Span {
    start: u64,
    end: u64,
    loop_start: u64,
    loop_end: u64,
}

/// Where in a clip to play, in seconds.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Region {
    pub play: Option<(f32, f32)>,
    pub repeat: Option<(f32, f32)>,
}

impl Region {
    fn span(&self, rate: u32) -> Span {
        let frames = |s: f32| (f64::from(s.max(0.0)) * f64::from(rate)) as u64;
        let pair = |r: Option<(f32, f32)>| {
            r.filter(|(a, b)| b > a && *b > 0.0).map(|(a, b)| (frames(a), frames(b).max(frames(a) + 1)))
        };
        let (start, end) = pair(self.play).unwrap_or((0, u64::MAX));
        let (loop_start, loop_end) = pair(self.repeat).unwrap_or((start, end));
        let loop_start = loop_start.clamp(start, end - 1);
        Span { start, end, loop_start, loop_end: loop_end.clamp(loop_start + 1, end) }
    }
}

/// Reads a clip's frames in the order they are heard.
struct Track {
    clip: Arc<Clip>,
    reader: Reader,
    at: u64,
}

impl Track {
    fn open(clip: Arc<Clip>, at: u64) -> Option<Track> {
        let reader = match &clip.samples {
            Some(samples) => Reader::Samples(samples.clone()),
            None => Reader::Stream(Box::new(decoder(&clip.bytes)?)),
        };
        let mut track = Track { clip, reader, at: 0 };
        track.go_to(at);
        Some(track)
    }

    fn go_to(&mut self, at: u64) {
        if let Reader::Stream(d) = &mut self.reader
            && at != self.at
        {
            let to = Duration::from_secs_f64(at as f64 / f64::from(self.clip.rate));
            if d.try_seek(to).is_err() {
                if at < self.at {
                    let Some(again) = decoder(&self.clip.bytes) else { return };
                    **d = again;
                    self.at = 0;
                }
                for _ in 0..(at - self.at) as usize * self.clip.channels {
                    if d.next().is_none() {
                        break;
                    }
                }
            }
        }
        self.at = at;
    }

    fn read(&mut self) -> Option<Frame> {
        let channels = self.clip.channels;
        let frame = match &mut self.reader {
            Reader::Samples(samples) => {
                let i = usize::try_from(self.at).ok()?.checked_mul(channels)?;
                let frame = samples.get(i..i + channels)?;
                let s = |i: usize| f32::from(frame[i]) / 32_768.0;
                match channels {
                    1 => [s(0); 2],
                    2 => [s(0), s(1)],
                    _ => [s(0) + s(2) * 0.7, s(1) + s(2) * 0.7],
                }
            }
            Reader::Stream(d) => {
                let left = d.next()?;
                if channels == 1 {
                    [left; 2]
                } else {
                    let right = d.next()?;
                    let mut middle = 0.0;
                    for i in 2..channels {
                        let x = d.next()?;
                        if i == 2 {
                            middle = x * 0.7;
                        }
                    }
                    [left + middle, right + middle]
                }
            }
        };
        self.at += 1;
        Some(frame)
    }

    /// The next frame, where it is in the clip, and whether the clip went
    /// back to get it.
    fn next(&mut self, span: &Span, looped: bool) -> Option<(Frame, u64, bool)> {
        let mut back = false;
        for _ in 0..2 {
            if self.at < span.end && !(looped && self.at == span.loop_end) {
                let at = self.at;
                if let Some(frame) = self.read() {
                    return Some((frame, at, back));
                }
            }
            if !looped {
                return None;
            }
            self.go_to(span.loop_start);
            back = true;
        }
        None
    }
}

/// What a voice says back.
#[derive(Default)]
pub struct Told {
    /// Seconds into the clip.
    position: AtomicU64,
    loops: AtomicU32,
    loudness: AtomicU32,
    ended: AtomicBool,
}

impl Told {
    pub fn position(&self) -> f64 {
        f64::from_bits(self.position.load(Relaxed))
    }

    pub fn loops(&self) -> u32 {
        self.loops.load(Relaxed)
    }

    /// From 0 to 1000.
    pub fn loudness(&self) -> f32 {
        f32::from_bits(self.loudness.load(Relaxed))
    }

    pub fn ended(&self) -> bool {
        self.ended.load(Relaxed)
    }
}

/// How a voice plays right now.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct How {
    pub playing: bool,
    pub looped: bool,
    pub volume: f32,
    pub speed: f32,
    /// From -1 on the left to 1 on the right; `None` leaves the clip's own sides.
    pub side: Option<f32>,
    pub region: Region,
    /// The group it plays into; 0 for none.
    pub group: u64,
    /// Whether the place's reverb is heard on it.
    pub ambient: bool,
    /// Whether its effects go on after it ends.
    pub rings: bool,
}

/// How loud a sound on `side` is in each ear: as loud together wherever it is.
fn ears(side: Option<f32>) -> Frame {
    let Some(side) = side else { return [1.0; 2] };
    let turn = (side.clamp(-1.0, 1.0) + 1.0) * std::f32::consts::FRAC_PI_4;
    [turn.cos() * std::f32::consts::SQRT_2, turn.sin() * std::f32::consts::SQRT_2]
}

#[derive(Clone, Copy, Default)]
struct Heard {
    frame: Frame,
    at: u64,
    back: bool,
    over: bool,
}

pub struct Voice {
    track: Track,
    span: Span,
    how: How,
    chain: Chain,
    /// The frame being heard is the second; the others bend the wave between.
    ahead: [Heard; 4],
    between: f64,
    gain: Frame,
    fade: f32,
    leaving: bool,
    ended: bool,
    muted: bool,
    /// Seconds left of its effects ringing on.
    ringing: f32,
    peak: f32,
    told: Arc<Told>,
}

impl Voice {
    pub fn new(clip: Arc<Clip>, from: f64, how: How, effects: &[(u64, Effect)], rate: u32) -> Option<Voice> {
        let span = how.region.span(clip.rate);
        let from = ((from.max(0.0) * f64::from(clip.rate)) as u64).max(span.start);
        let track = Track::open(clip, from)?;
        let mut voice = Voice {
            track,
            span,
            how,
            chain: Chain::new(effects, rate),
            ahead: Default::default(),
            between: 0.0,
            gain: [0.0; 2],
            fade: if from == 0 && how.playing { 1.0 } else { 0.0 },
            leaving: false,
            ended: false,
            muted: false,
            ringing: 0.0,
            peak: 0.0,
            told: Arc::default(),
        };
        voice.gain = voice.wanted();
        for i in 1..4 {
            voice.ahead[i] = voice.pull();
        }
        voice.ahead[0] = voice.ahead[1];
        voice.tell(0.0);
        Some(voice)
    }

    fn wanted(&self) -> Frame {
        ears(self.how.side).map(|e| e * self.how.volume)
    }

    fn pull(&mut self) -> Heard {
        if self.ahead[3].over {
            return self.ahead[3];
        }
        match self.track.next(&self.span, self.how.looped) {
            Some((frame, at, back)) => Heard { frame, at, back, over: false },
            None => Heard { over: true, at: self.track.at, ..Heard::default() },
        }
    }

    fn step(&mut self, by: f64) {
        self.between += by;
        while self.between >= 1.0 {
            self.between -= 1.0;
            let next = self.pull();
            self.ahead = [self.ahead[1], self.ahead[2], self.ahead[3], next];
            if self.ahead[1].back {
                self.told.loops.fetch_add(1, Relaxed);
            }
            if self.ahead[1].over {
                self.between = 0.0;
                return;
            }
        }
    }

    fn sample(&self, cheap: bool) -> Frame {
        let t = self.between as f32;
        if t == 0.0 {
            return self.ahead[1].frame;
        }
        if cheap {
            let [a, b] = [self.ahead[1].frame, self.ahead[2].frame];
            return [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t];
        }
        std::array::from_fn(|c| {
            let [a, b, d, e] = self.ahead.map(|h| h.frame[c]);
            let (m, n) = ((d - a) * 0.5, (e - b) * 0.5);
            let (p, q) = (2.0 * (b - d) + m + n, 3.0 * (d - b) - 2.0 * m - n);
            ((p * t + q) * t + m) * t + b
        })
    }

    fn tell(&self, loudness: f32) {
        let at = (self.ahead[1].at as f64 + self.between) / f64::from(self.track.clip.rate);
        self.told.position.store(at.to_bits(), Relaxed);
        self.told.loudness.store(loudness.to_bits(), Relaxed);
    }

    fn set(&mut self, how: How) {
        if how.region != self.how.region {
            self.span = how.region.span(self.track.clip.rate);
        }
        if how.looped && !self.how.looped && !self.ended && self.ahead[3].over {
            self.how.looped = true;
            let first = self.ahead.iter().position(|h| h.over).unwrap_or(3);
            self.ahead[3].over = false;
            for i in first..4 {
                self.ahead[i] = self.pull();
            }
        }
        self.how = how;
    }

    /// Skips a block nobody hears without reading it; false where it can't.
    fn leap(&mut self, frames: usize, by: f64) -> bool {
        let Reader::Samples(samples) = &self.track.reader else { return false };
        if self.ahead.iter().any(|h| h.over || h.back) {
            return false;
        }
        let total = (samples.len() / self.track.clip.channels.max(1)) as u64;
        let span = self.span;
        let ahead = self.between + by * frames as f64;
        let mut at = self.ahead[1].at + ahead as u64;
        let mut loops = 0;
        if self.how.looped {
            let (start, end) = (span.loop_start, span.loop_end.min(span.end).min(total));
            if end <= start || self.ahead[3].at + 1 >= end {
                return false;
            }
            if at >= end {
                let long = end - start;
                loops = (at - end) / long + 1;
                at = start + (at - end) % long;
            }
        } else if at + 4 >= span.end.min(total) {
            return false;
        }
        self.told.loops.fetch_add(loops as u32, Relaxed);
        self.track.go_to(at);
        self.between = ahead.fract();
        for i in 1..4 {
            self.ahead[i] = self.pull();
        }
        self.ahead[0] = self.ahead[1];
        true
    }

    fn going(&self) -> bool {
        self.how.playing && !self.leaving && self.how.speed > 0.0
    }

    /// Plays a block into `out`; false once it has nothing more to say.
    fn play(&mut self, out: &mut [Frame], rate: f32, cheap: bool, side: &dyn Fn(u64) -> f32) -> bool {
        out.fill([0.0; 2]);
        self.peak = 0.0;
        let going = self.going();
        let heard = going && !self.muted;
        let wanted = self.wanted();
        if self.fade <= 0.0 && !going {
            self.gain = wanted;
            if self.leaving {
                return false;
            }
            if !self.ended {
                self.told.loudness.store(0, Relaxed);
                return true;
            }
        }
        if !self.ended {
            let by = f64::from(self.track.clip.rate) * f64::from(self.how.speed) / f64::from(rate);
            if self.fade <= 0.0 && !heard && self.leap(out.len(), by) {
                let [l, r] = self.ahead[1].frame;
                let loud = ((l * l + r * r) * 0.5).sqrt() * 1414.0;
                let before = self.told.loudness();
                self.tell(if loud > before { loud } else { before + (loud - before) * 0.15 }.min(1000.0));
                return true;
            }
            let toward = if heard { 1.0 } else { -1.0 } / (FADE * rate);
            let mut power = 0.0;
            let mut sounded = false;
            for frame in out.iter_mut() {
                let hidden = self.fade <= 0.0 && !heard;
                if hidden && !going {
                    break;
                }
                let s = if hidden { self.ahead[1].frame } else { self.sample(cheap) };
                power += s[0] * s[0] + s[1] * s[1];
                if !hidden {
                    *frame = s.map(|x| x * self.fade);
                    self.fade = (self.fade + toward).clamp(0.0, 1.0);
                    sounded = true;
                }
                self.step(by);
                if self.ahead[1].over {
                    self.ended = true;
                    self.told.ended.store(true, Relaxed);
                    self.ringing = if self.how.rings { self.chain.tail() } else { 0.0 };
                    break;
                }
            }
            let loud = (power / (out.len() as f32 * 2.0)).sqrt() * 1414.0;
            let before = self.told.loudness();
            self.tell(if loud > before { loud } else { before + (loud - before) * 0.15 }.min(1000.0));
            if !sounded {
                return true;
            }
        } else if self.ringing <= 0.0 {
            self.told.loudness.store(0, Relaxed);
            return false;
        } else {
            self.ringing -= out.len() as f32 / rate;
            if self.muted {
                return true;
            }
        }
        self.chain.run(out, side);
        let each = 1.0 / out.len() as f32;
        let to: Frame = std::array::from_fn(|c| self.gain[c] + (wanted[c] - self.gain[c]) * 0.35);
        let placed = self.how.side.is_some();
        for (i, frame) in out.iter_mut().enumerate() {
            if placed {
                *frame = [(frame[0] + frame[1]) * 0.5; 2];
            }
            let t = i as f32 * each;
            for c in 0..2 {
                frame[c] *= self.gain[c] + (to[c] - self.gain[c]) * t;
                self.peak = self.peak.max(frame[c].abs());
            }
        }
        self.gain = to;
        true
    }
}

/// A sound group, after the group it is in.
#[derive(Clone, PartialEq, Debug)]
pub struct Group {
    pub id: u64,
    /// The group it is in; 0 for none.
    pub into: u64,
    pub volume: f32,
    pub effects: Vec<(u64, Effect)>,
}

struct Bus {
    group: Group,
    chain: Chain,
    gain: f32,
    /// Its volume after the groups it is in.
    heard: f32,
    buffer: Vec<Frame>,
    ringing: f32,
    peak: f32,
}

enum Order {
    Start(u64, Box<Voice>),
    Set(u64, How),
    Effects(u64, Chain),
    Stop(u64),
    /// Lets the voice's effects ring out.
    Leave(u64),
    Groups(Vec<(Group, Chain)>),
    Ambient(Option<Box<Reverb>>),
    Hush(bool),
}

/// Sends orders to a [`Mixer`].
pub struct Control {
    orders: Sender<Order>,
    done: Receiver<Box<Voice>>,
    rate: Arc<AtomicU32>,
}

impl Control {
    fn send(&self, order: Order) {
        let _ = self.orders.send(order);
    }

    pub fn rate(&self) -> u32 {
        self.rate.load(Relaxed)
    }

    pub fn start(&self, id: u64, voice: Voice) -> Arc<Told> {
        let told = voice.told.clone();
        self.send(Order::Start(id, Box::new(voice)));
        told
    }

    pub fn set(&self, id: u64, how: How) {
        self.send(Order::Set(id, how));
    }

    pub fn effects(&self, id: u64, effects: &[(u64, Effect)]) {
        self.send(Order::Effects(id, Chain::new(effects, self.rate())));
    }

    pub fn stop(&self, id: u64) {
        self.send(Order::Stop(id));
    }

    pub fn leave(&self, id: u64) {
        self.send(Order::Leave(id));
    }

    /// Every group, each after the one it is in.
    pub fn groups(&self, groups: &[Group]) {
        let rate = self.rate();
        let made = groups.iter().map(|g| (g.clone(), Chain::new(&g.effects, rate))).collect();
        self.send(Order::Groups(made));
    }

    pub fn ambient(&self, reverb: Option<&Effect>) {
        self.send(Order::Ambient(reverb.and_then(|e| Reverb::new(e, self.rate())).map(Box::new)));
    }

    pub fn hush(&self, on: bool) {
        self.send(Order::Hush(on));
    }

    /// Lets go of the voices that are done.
    pub fn tidy(&self) {
        while self.done.try_recv().is_ok() {}
    }
}

pub struct Mixer {
    orders: Receiver<Order>,
    done: Sender<Box<Voice>>,
    rate: Arc<AtomicU32>,
    voices: Vec<(u64, Box<Voice>)>,
    buses: Vec<Bus>,
    ambient: Option<Box<Reverb>>,
    echoing: f32,
    hushed: bool,
    block: Vec<Frame>,
    place: Vec<Frame>,
    out: Vec<Frame>,
    taken: usize,
    most: usize,
    cheap: bool,
    ranks: Vec<(f32, usize)>,
    peaks: Vec<(u64, f32)>,
}

pub fn mixer(rate: u32) -> (Control, Mixer) {
    let (orders, orders_in) = channel();
    let (done, done_out) = channel();
    let rate = Arc::new(AtomicU32::new(rate));
    let empty = || vec![[0.0; 2]; BLOCK];
    let mixer = Mixer {
        orders: orders_in,
        done,
        rate: rate.clone(),
        voices: Vec::with_capacity(64),
        buses: Vec::new(),
        ambient: None,
        echoing: 0.0,
        hushed: false,
        block: empty(),
        place: empty(),
        out: empty(),
        taken: BLOCK,
        most: MOST,
        cheap: SMALL,
        ranks: Vec::with_capacity(64),
        peaks: Vec::new(),
    };
    (Control { orders, done: done_out, rate }, mixer)
}

/// Keeps the loudest moments from cracking.
fn soften(x: f32) -> f32 {
    let over = x.abs() - 0.9;
    if over <= 0.0 { x } else { (0.9 + 0.1 * (over / 0.1).tanh()).copysign(x) }
}

impl Mixer {
    /// The speakers take this many frames a second.
    pub fn set_rate(&mut self, rate: u32) {
        if self.rate.swap(rate, Relaxed) != rate {
            for (_, v) in &mut self.voices {
                v.chain.set_rate(rate);
            }
            for b in &mut self.buses {
                b.chain.set_rate(rate);
            }
            if let Some(a) = &mut self.ambient {
                a.set_rate(rate);
            }
        }
    }

    fn is_quiet(&self) -> bool {
        self.hushed
            || (self.voices.is_empty() && self.echoing <= 0.0 && self.buses.iter().all(|b| b.ringing <= 0.0))
    }

    fn follow(&mut self) {
        while let Ok(order) = self.orders.try_recv() {
            let rate = self.rate.load(Relaxed);
            let find = |voices: &mut Vec<(u64, Box<Voice>)>, id: u64| {
                voices.iter().position(|(i, v)| *i == id && !v.leaving)
            };
            match order {
                Order::Start(id, mut voice) => {
                    if let Some(i) = find(&mut self.voices, id) {
                        self.voices[i].1.leaving = true;
                    }
                    voice.chain.set_rate(rate);
                    self.voices.push((id, voice));
                }
                Order::Set(id, how) => {
                    if let Some(i) = find(&mut self.voices, id) {
                        self.voices[i].1.set(how);
                    }
                }
                Order::Effects(id, chain) => {
                    if let Some(i) = find(&mut self.voices, id) {
                        self.voices[i].1.chain.become_like(chain);
                    }
                }
                Order::Stop(id) => {
                    if let Some(i) = find(&mut self.voices, id) {
                        self.voices[i].1.leaving = true;
                    }
                }
                Order::Leave(id) => {
                    if let Some(i) = find(&mut self.voices, id) {
                        // Another voice may start under the same name.
                        self.voices[i].0 = 0;
                        if !self.voices[i].1.ended {
                            self.voices[i].1.leaving = true;
                        }
                    }
                }
                Order::Groups(groups) => {
                    let mut old: HashMap<u64, Bus> = self.buses.drain(..).map(|b| (b.group.id, b)).collect();
                    for (group, mut chain) in groups {
                        chain.set_rate(rate);
                        self.buses.push(match old.remove(&group.id) {
                            Some(mut bus) => {
                                bus.chain.become_like(chain);
                                bus.group = group;
                                bus
                            }
                            None => Bus {
                                gain: group.volume,
                                heard: group.volume,
                                group,
                                chain,
                                buffer: vec![[0.0; 2]; BLOCK],
                                ringing: 0.0,
                                peak: 0.0,
                            },
                        });
                    }
                }
                Order::Ambient(reverb) => match (&mut self.ambient, reverb) {
                    (Some(now), Some(new)) => now.become_like(*new),
                    (now, new) => *now = new,
                },
                Order::Hush(on) => self.hushed = on,
            }
        }
    }

    /// Mutes the voices too quiet to hear, and past the most, the quietest.
    fn choose(&mut self) {
        for i in 0..self.buses.len() {
            let into = self.buses[i].group.into;
            let up = self.buses[..i].iter().find(|b| b.group.id == into).map_or(1.0, |b| b.heard);
            self.buses[i].heard = self.buses[i].group.volume * up;
        }
        let volume = crate::sounds::volume();
        self.ranks.clear();
        for (i, (_, v)) in self.voices.iter_mut().enumerate() {
            let going = v.going();
            if !going && v.fade <= 0.0 && !(v.ended && v.ringing > 0.0) {
                continue;
            }
            let into = v.how.group;
            let bus = self.buses.iter().find(|b| into != 0 && b.group.id == into).map_or(1.0, |b| b.heard);
            let [l, r] = v.wanted();
            let loud = l.abs().max(r.abs()) * bus * volume;
            let was = !v.muted;
            v.muted = loud < QUIET;
            if !v.muted {
                self.ranks.push((if was { loud * 1.25 } else { loud }, i));
            }
        }
        if self.ranks.len() > self.most {
            let most = self.most;
            self.ranks.select_nth_unstable_by(most, |a, b| b.0.total_cmp(&a.0));
            for &(_, i) in &self.ranks[most..] {
                self.voices[i].1.muted = true;
            }
        }
    }

    fn mix(&mut self) {
        self.follow();
        self.out.fill([0.0; 2]);
        if self.is_quiet() {
            return;
        }
        self.choose();
        let rate = self.rate.load(Relaxed) as f32;
        let mut peaks = std::mem::take(&mut self.peaks);
        peaks.clear();
        if self.voices.iter().any(|(_, v)| v.chain.listens()) || self.buses.iter().any(|b| b.chain.listens())
        {
            peaks.extend(self.voices.iter().map(|(id, v)| (*id, v.peak)));
            peaks.extend(self.buses.iter().map(|b| (b.group.id, b.peak)));
        }
        let peak = |id: u64| peaks.iter().filter(|(i, _)| *i == id).map(|(_, p)| *p).fold(0.0, f32::max);
        self.place.fill([0.0; 2]);
        for b in &mut self.buses {
            b.buffer.fill([0.0; 2]);
        }
        let add = |to: &mut [Frame], from: &[Frame]| {
            for (a, b) in to.iter_mut().zip(from) {
                a[0] += b[0];
                a[1] += b[1];
            }
        };
        let reverb_tail = self.ambient.as_ref().map_or(0.0, |r| r.tail() + 0.1);
        let mut i = 0;
        while i < self.voices.len() {
            let voice = &mut self.voices[i].1;
            if !voice.play(&mut self.block, rate, self.cheap, &peak) {
                let (_, voice) = self.voices.swap_remove(i);
                let _ = self.done.send(voice);
                continue;
            }
            if voice.peak > 0.0 {
                if voice.how.ambient && self.ambient.is_some() {
                    add(&mut self.place, &self.block);
                    self.echoing = reverb_tail;
                }
                let into = voice.how.group;
                match self.buses.iter_mut().find(|b| into != 0 && b.group.id == into) {
                    Some(bus) => {
                        add(&mut bus.buffer, &self.block);
                        bus.ringing = bus.chain.tail() + 0.1;
                    }
                    None => add(&mut self.out, &self.block),
                }
            }
            i += 1;
        }
        for i in (0..self.buses.len()).rev() {
            let (before, rest) = self.buses.split_at_mut(i);
            let bus = &mut rest[0];
            bus.peak = 0.0;
            let from = bus.gain;
            bus.gain += (bus.group.volume - bus.gain) * 0.35;
            if bus.ringing <= 0.0 {
                continue;
            }
            bus.ringing -= BLOCK as f32 / rate;
            bus.chain.run(&mut bus.buffer, &peak);
            for (n, frame) in bus.buffer.iter_mut().enumerate() {
                let g = from + (bus.gain - from) * (n as f32 / BLOCK as f32);
                *frame = frame.map(|x| x * g);
                bus.peak = bus.peak.max(frame[0].abs()).max(frame[1].abs());
            }
            match before.iter_mut().find(|b| b.group.id == bus.group.into) {
                Some(up) => {
                    add(&mut up.buffer, &bus.buffer);
                    up.ringing = up.ringing.max(up.chain.tail() + 0.1);
                }
                None => add(&mut self.out, &bus.buffer),
            }
        }
        if self.echoing > 0.0 {
            self.echoing -= BLOCK as f32 / rate;
            match &mut self.ambient {
                Some(reverb) => {
                    reverb.run(&mut self.place);
                    add(&mut self.out, &self.place);
                }
                None => self.echoing = 0.0,
            }
        }
        self.peaks = peaks;
        let volume = crate::sounds::volume();
        for frame in &mut self.out {
            *frame = frame.map(|x| soften(x * volume));
        }
    }

    /// The next frame for the speakers.
    #[inline]
    pub fn frame(&mut self) -> Frame {
        if self.taken >= BLOCK {
            self.mix();
            self.taken = 0;
        }
        let frame = self.out[self.taken];
        self.taken += 1;
        frame
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sounds_load_the_same_on_a_worker() {
        let samples: Vec<f32> = (0..4800).map(|i| (i as f32 * 0.05).sin() * 0.5).collect();
        let bytes = crate::sounds::wav(&samples);
        let here = Clip::load(bytes.clone()).unwrap();
        let away = sound_done(bytes.clone(), &sound_work(&bytes)).unwrap();
        assert_eq!((away.rate, away.channels, away.length), (here.rate, here.channels, here.length));
        assert_eq!(away.samples, here.samples);
        assert!(sound_done(Vec::new(), &sound_work(b"not a sound")).is_none());
    }

    const RATE: u32 = 48_000;

    /// A clip whose samples say where in it they are.
    fn ramp(frames: usize) -> Arc<Clip> {
        let samples: Vec<i16> = (0..frames).map(|i| i as i16).collect();
        Arc::new(Clip {
            bytes: Arc::from([]),
            rate: RATE,
            channels: 1,
            length: frames as f64 / f64::from(RATE),
            samples: Some(samples.into()),
        })
    }

    fn steady(frames: usize, level: f32) -> Arc<Clip> {
        let samples = vec![(level * 32_768.0) as i16; frames];
        Arc::new(Clip {
            bytes: Arc::from([]),
            rate: RATE,
            channels: 1,
            length: frames as f64 / f64::from(RATE),
            samples: Some(samples.into()),
        })
    }

    fn how() -> How {
        How {
            playing: true,
            looped: false,
            volume: 1.0,
            speed: 1.0,
            side: None,
            region: Region::default(),
            group: 0,
            ambient: false,
            rings: false,
        }
    }

    fn start(control: &Control, id: u64, clip: Arc<Clip>, how: How) -> Arc<Told> {
        control.start(id, Voice::new(clip, 0.0, how, &[], RATE).unwrap())
    }

    fn run(mixer: &mut Mixer, frames: usize) -> Vec<Frame> {
        (0..frames).map(|_| mixer.frame()).collect()
    }

    fn number(frame: Frame) -> i32 {
        (frame[0] * 32_768.0).round() as i32
    }

    #[test]
    fn plays_once_and_ends() {
        let (control, mut mixer) = mixer(RATE);
        let told = start(&control, 1, ramp(1000), how());
        let heard = run(&mut mixer, 1280);
        assert!((0..1000).all(|i| number(heard[i]) == i as i32));
        assert!(heard[1000..].iter().all(|f| *f == [0.0; 2]));
        assert!(told.ended());
        assert_eq!(told.loops(), 0);
    }

    #[test]
    fn loops_without_a_gap() {
        let (control, mut mixer) = mixer(RATE);
        let told = start(&control, 1, ramp(1000), How { looped: true, ..how() });
        let heard = run(&mut mixer, 2560);
        assert!((0..2560).all(|i| number(heard[i]) == i as i32 % 1000), "a gap at a loop");
        assert_eq!(told.loops(), 2);
        assert!(!told.ended());
        control.set(1, how());
        run(&mut mixer, 1280);
        assert!(told.ended());
    }

    #[test]
    fn looped_can_be_turned_on_near_the_end() {
        let (control, mut mixer) = mixer(RATE);
        // 1,025 frames: after 8 blocks only one is left, and it's already read ahead.
        let told = start(&control, 1, ramp(1025), how());
        run(&mut mixer, 1024);
        control.set(1, How { looped: true, ..how() });
        let heard = run(&mut mixer, 128);
        assert_eq!(number(heard[0]), 1024);
        assert!((1..128).all(|i| number(heard[i]) == i as i32 - 1));
        assert!(!told.ended());
        assert_eq!(told.loops(), 1);
    }

    #[test]
    fn regions_bound_what_plays() {
        let at = |frames: f32| frames / RATE as f32;
        let region = Region { play: Some((at(100.5), at(900.5))), repeat: Some((at(200.5), at(300.5))) };
        let (control, mut mixer) = mixer(RATE);
        let told = start(&control, 1, ramp(1000), How { looped: true, region, ..how() });
        let heard: Vec<i32> = run(&mut mixer, 1280).into_iter().map(number).collect();
        // The start fades in.
        let steady = &heard[300..];
        assert!(steady.iter().all(|n| (200..300).contains(n)), "{steady:?}");
        assert!(told.loops() > 5);

        let (control, mut mixer) = super::mixer(RATE);
        let told = start(&control, 1, ramp(1000), How { region, ..how() });
        run(&mut mixer, 768);
        assert!(!told.ended());
        run(&mut mixer, 128);
        assert!(told.ended());
    }

    #[test]
    fn speed_changes_while_playing() {
        let (control, mut mixer) = mixer(RATE);
        let told = start(&control, 1, ramp(30_000), how());
        run(&mut mixer, 1280);
        assert!((told.position() * 48_000.0 - 1280.0).abs() < 1.0);
        control.set(1, How { speed: 2.0, ..how() });
        let heard = run(&mut mixer, 1280);
        assert_eq!(number(heard[1]) - number(heard[0]), 2);
        assert!((told.position() * 48_000.0 - 3840.0).abs() < 1.0);
        control.set(1, How { speed: 0.0, ..how() });
        run(&mut mixer, 1280);
        let held = told.position();
        assert!(run(&mut mixer, 1280).iter().all(|f| *f == [0.0; 2]));
        assert_eq!(told.position(), held);
        assert!(!told.ended());
    }

    #[test]
    fn pauses_and_carries_on() {
        let (control, mut mixer) = mixer(RATE);
        let told = start(&control, 1, steady(20_000, 0.5), how());
        run(&mut mixer, 1280);
        control.set(1, How { playing: false, ..how() });
        run(&mut mixer, 1280);
        let held = told.position();
        assert!(run(&mut mixer, 1280).iter().all(|f| *f == [0.0; 2]));
        assert_eq!(told.position(), held);
        assert_eq!(told.loudness(), 0.0);
        control.set(1, how());
        let heard = run(&mut mixer, 1280);
        assert!(heard.windows(2).all(|w| (w[1][0] - w[0][0]).abs() < 0.01), "a click");
        assert!((heard[1279][0] - 0.5).abs() < 0.01);
        assert!(told.position() > held);
    }

    #[test]
    fn only_the_loudest_are_mixed() {
        let (control, mut mixer) = mixer(RATE);
        mixer.most = 2;
        let told: Vec<_> = [0.2, 0.05, 0.1]
            .into_iter()
            .enumerate()
            .map(|(i, v)| start(&control, i as u64 + 1, steady(20_000, 0.5), How { volume: v, ..how() }))
            .collect();
        let heard = run(&mut mixer, 1280);
        assert!((heard[1279][0] - 0.15).abs() < 1e-3, "{:?}", heard[1279]);
        assert!(told.iter().all(|t| (t.position() * 48_000.0 - 1280.0).abs() < 1.0));
        assert!(told.iter().all(|t| t.loudness() > 300.0));
        control.set(2, How { volume: 0.3, ..how() });
        let heard = run(&mut mixer, 1280);
        assert!((heard[1279][0] - 0.25).abs() < 3e-3, "{:?}", heard[1279]);
        assert!(heard.windows(2).all(|w| (w[1][0] - w[0][0]).abs() < 0.01), "a click");
    }

    #[test]
    fn cheap_bends_in_straight_lines() {
        let (control, mut mixer) = mixer(RATE);
        mixer.cheap = true;
        start(&control, 1, ramp(30_000), How { speed: 1.5, ..how() });
        let heard: Vec<i32> = run(&mut mixer, 1280).into_iter().map(number).collect();
        assert!(heard[300..].windows(3).all(|w| w[2] - w[0] == 3), "{:?}", &heard[300..310]);
    }

    #[test]
    fn too_quiet_keeps_time() {
        let (control, mut mixer) = mixer(RATE);
        let told = start(&control, 1, ramp(3000), How { volume: 0.0001, ..how() });
        assert!(run(&mut mixer, 1280).iter().skip(256).all(|f| *f == [0.0; 2]));
        assert!((told.position() * 48_000.0 - 1280.0).abs() < 1.0);
        run(&mut mixer, 1920);
        assert!(told.ended());
    }

    #[test]
    fn unheard_voices_keep_time_like_heard_ones() {
        let at = |frames: f32| frames / RATE as f32;
        let region = Region { play: None, repeat: Some((at(300.5), at(1700.5))) };
        for (how, frames) in [
            (How { looped: true, speed: 1.37, ..how() }, 2000),
            (How { looped: true, speed: 0.6, region, ..how() }, 2000),
            (How { speed: 1.1, ..how() }, 5000),
        ] {
            let (control, mut unheard) = mixer(RATE);
            unheard.most = 0;
            let skipped = start(&control, 1, ramp(frames), how);
            let (control, mut heard) = mixer(RATE);
            let read = start(&control, 1, ramp(frames), how);
            for _ in 0..50 {
                run(&mut unheard, 128);
                run(&mut heard, 128);
                assert!((skipped.position() - read.position()).abs() < 1e-9);
                assert_eq!(skipped.loops(), read.loops());
                assert_eq!(skipped.ended(), read.ended());
            }
            unheard.most = usize::MAX;
            let back: Vec<i32> = run(&mut unheard, 1280).into_iter().map(number).collect();
            let all: Vec<i32> = run(&mut heard, 1280).into_iter().map(number).collect();
            assert!(
                (640..1280).all(|i| (back[i] - all[i]).abs() <= 1),
                "{:?} {:?}",
                &back[640..650],
                &all[640..650]
            );
        }
    }

    #[test]
    fn sides_are_heard_in_their_ear() {
        let hear = |side| {
            let (control, mut mixer) = mixer(RATE);
            start(&control, 1, steady(10_000, 0.25), How { side: Some(side), ..how() });
            run(&mut mixer, 512)[511]
        };
        let [left, right] = hear(1.0);
        assert!(left.abs() < 1e-3 && right > 0.3);
        let [left, right] = hear(-1.0);
        assert!(right.abs() < 1e-3 && left > 0.3);
        let [left, right] = hear(0.0);
        assert!((left - 0.25).abs() < 1e-3 && (right - 0.25).abs() < 1e-3);
    }

    #[test]
    fn groups_multiply_and_can_change() {
        let (control, mut mixer) = mixer(RATE);
        let group = |id, into, volume| Group { id, into, volume, effects: Vec::new() };
        control.groups(&[group(10, 0, 0.5), group(11, 10, 0.5)]);
        start(&control, 1, steady(40_000, 0.8), How { group: 11, ..how() });
        assert!((run(&mut mixer, 1280)[1279][0] - 0.2).abs() < 1e-3);
        control.groups(&[group(10, 0, 0.0), group(11, 10, 0.5)]);
        assert!(run(&mut mixer, 6400)[6399][0].abs() < 1e-3);
        control.groups(&[]);
        assert!((run(&mut mixer, 6400)[6399][0] - 0.8).abs() < 1e-3);
    }

    #[test]
    fn a_side_chain_ducks() {
        let duck = Effect::Compressor {
            threshold: -40.0,
            ratio: 50.0,
            attack: 0.001,
            release: 0.05,
            makeup: 0.0,
            side: Some(2),
        };
        let (control, mut mixer) = mixer(RATE);
        control.start(1, Voice::new(steady(90_000, 0.25), 0.0, how(), &[(5, duck)], RATE).unwrap());
        assert!((run(&mut mixer, 6400)[6399][0] - 0.25).abs() < 0.01);
        start(&control, 2, steady(20_000, 0.5), how());
        let both = run(&mut mixer, 12_800)[12_799][0];
        assert!(both < 0.6, "{both}");
        let after = run(&mut mixer, 48_000)[47_999][0];
        assert!((after - 0.25).abs() < 0.02, "{after}");
    }

    #[test]
    fn starting_again_replaces_the_voice() {
        let (control, mut mixer) = mixer(RATE);
        start(&control, 1, steady(40_000, 0.5), how());
        run(&mut mixer, 1280);
        let again = start(&control, 1, steady(40_000, 0.25), how());
        assert!((run(&mut mixer, 1280)[1279][0] - 0.25).abs() < 1e-3);
        assert_eq!(mixer.voices.len(), 1);
        assert!(!again.ended());
        control.stop(1);
        run(&mut mixer, 1280);
        assert!(mixer.voices.is_empty());
    }

    #[test]
    fn broken_files_are_not_clips() {
        assert!(Clip::load(Vec::new()).is_none());
        assert!(Clip::load(b"RIFF nothing much here".to_vec()).is_none());
        let clip = Clip::load(crate::sounds::wav(&[0.1; 2205])).unwrap();
        assert!((clip.length - 0.1).abs() < 1e-3);
        assert!(clip.samples.is_some());
    }

    #[test]
    fn long_files_are_read_as_they_play() {
        let wave: Vec<f32> = (0..22_050 * 12).map(|i| (i / 22_050) as f32 / 20.0).collect();
        let clip = Arc::new(Clip::load(crate::sounds::wav(&wave)).unwrap());
        assert!(clip.samples.is_none());
        assert!((clip.length - 12.0).abs() < 1e-3);
        let (control, mut mixer) = mixer(44_100);
        control.start(1, Voice::new(clip, 7.0, how(), &[], 44_100).unwrap());
        let heard = run(&mut mixer, 4410)[4409][0];
        assert!((heard - 7.0 / 20.0).abs() < 0.01, "{heard}");
    }
}
