//! Videos for `VideoFrame`s: MPEG-1 files (`.mpg`), with MP2 or MP3 sound.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use playlibre_instance::{ClassKind, InstanceId, InstanceTree, PropertyValue, Vec2};
use plmpeg::{DecodeStatus, Decoder};

pub const CLASS: &str = "VideoFrame";
pub const SOUND: &str = "playlibre-video://";
pub const ENDINGS: &[&str] = &["mpg", "mpeg", "m1v"];
const MAX_PIXELS: usize = 1920 * 1088;
const CHUNK: usize = 64 * 1024;

pub struct Clip {
    video: Vec<u8>,
    pub audio: Option<Vec<u8>>,
    header: Vec<u8>,
    gops: Vec<(usize, u64)>,
    pub width: usize,
    pub height: usize,
    pub fps: f64,
    pub frames: u64,
}

impl Clip {
    pub fn length(&self) -> f64 {
        self.frames as f64 / self.fps
    }

    pub fn from_bytes(bytes: &[u8]) -> Option<Clip> {
        let (video, audio) = if bytes.starts_with(&[0, 0, 1, 0xBA]) {
            demux(bytes)
        } else if bytes.starts_with(&[0, 0, 1, 0xB3]) {
            (bytes.to_vec(), Vec::new())
        } else {
            return None;
        };
        let start = find(&video, 0, 0xB3)?;
        let mut gops = Vec::new();
        let mut frames = 0u64;
        let mut header_end = None;
        let mut at = start + 4;
        while let Some(code_at) = find_any(&video, at) {
            match video[code_at + 3] {
                0xB8 => {
                    header_end.get_or_insert(code_at);
                    gops.push((code_at, frames));
                }
                0x00 => frames += 1,
                _ => {}
            }
            at = code_at + 4;
        }
        let header = video[start..header_end?].to_vec();
        let h = header.get(4..8)?;
        let width = usize::from(h[0]) << 4 | usize::from(h[1] >> 4);
        let height = usize::from(h[1] & 0x0F) << 8 | usize::from(h[2]);
        let fps = match h[3] & 0x0F {
            1 => 24000.0 / 1001.0,
            2 => 24.0,
            3 => 25.0,
            4 => 30000.0 / 1001.0,
            5 => 30.0,
            6 => 50.0,
            7 => 60000.0 / 1001.0,
            8 => 60.0,
            _ => return None,
        };
        if width == 0 || height == 0 || width * height > MAX_PIXELS || frames == 0 {
            return None;
        }
        let audio = (!audio.is_empty()).then_some(audio);
        Some(Clip { video, audio, header, gops, width, height, fps, frames })
    }
}

fn find(data: &[u8], from: usize, code: u8) -> Option<usize> {
    let mut at = from;
    while let Some(i) = find_any(data, at) {
        if data[i + 3] == code {
            return Some(i);
        }
        at = i + 4;
    }
    None
}

fn find_any(data: &[u8], from: usize) -> Option<usize> {
    let end = data.len().checked_sub(3)?;
    let mut i = from;
    while i < end {
        if data[i + 2] > 1 {
            i += 3;
        } else if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            return Some(i);
        } else {
            i += 1;
        }
    }
    None
}

fn demux(bytes: &[u8]) -> (Vec<u8>, Vec<u8>) {
    let mut video = Vec::new();
    let mut audio = Vec::new();
    let mut audio_id = None;
    let mut at = 0;
    while at + 4 <= bytes.len() {
        if bytes[at..at + 3] != [0, 0, 1] {
            match find_any(bytes, at + 1) {
                Some(next) => at = next,
                None => break,
            }
            continue;
        }
        let id = bytes[at + 3];
        match id {
            0xB9 => break,
            0xBA => {
                let Some(&b) = bytes.get(at + 4) else { break };
                at += if b & 0xC0 == 0x40 {
                    let stuffing = bytes.get(at + 13).map_or(0, |s| usize::from(s & 7));
                    14 + stuffing
                } else {
                    12
                };
            }
            0xBB..=0xFF => {
                let Some(len) =
                    bytes.get(at + 4..at + 6).map(|l| usize::from(u16::from_be_bytes([l[0], l[1]])))
                else {
                    break;
                };
                let end = (at + 6 + len).min(bytes.len());
                let is_video = (0xE0..=0xEF).contains(&id);
                let is_audio = (0xC0..=0xDF).contains(&id);
                if (is_video || is_audio)
                    && let Some(payload) = payload(&bytes[at + 6..end])
                {
                    if is_video {
                        video.extend_from_slice(payload);
                    } else if *audio_id.get_or_insert(id) == id {
                        audio.extend_from_slice(payload);
                    }
                }
                at = end;
            }
            _ => at += 4,
        }
    }
    (video, audio)
}

fn payload(packet: &[u8]) -> Option<&[u8]> {
    if packet.first()? & 0xC0 == 0x80 {
        let skip = 3 + usize::from(*packet.get(2)?);
        return packet.get(skip..);
    }
    let mut i = 0;
    while *packet.get(i)? == 0xFF {
        i += 1;
    }
    if packet[i] & 0xC0 == 0x40 {
        i += 2;
    }
    let b = *packet.get(i)?;
    i += match b & 0xF0 {
        0x20 => 5,
        0x30 => 10,
        _ => 1,
    };
    packet.get(i..)
}

struct Clips {
    seen: crate::pictures::Seen,
    loaded: HashMap<String, Option<Arc<Clip>>>,
}

static CLIPS: Mutex<Option<Clips>> = Mutex::new(None);

pub fn bytes_for(name: &str) -> Option<Vec<u8>> {
    crate::pictures::bytes_for_kind(name, ENDINGS)
}

pub fn clip(name: &str) -> Option<Arc<Clip>> {
    let name = name.trim();
    if name.is_empty() {
        return None;
    }
    let mut clips = CLIPS.lock().unwrap_or_else(|e| e.into_inner());
    let clips = clips.get_or_insert_with(|| Clips { seen: Default::default(), loaded: HashMap::new() });
    match clips.seen.check() {
        crate::pictures::Forget::All => clips.loaded.clear(),
        crate::pictures::Forget::Missing => clips.loaded.retain(|_, c| c.is_some()),
        crate::pictures::Forget::Nothing => {}
    }
    clips
        .loaded
        .entry(name.to_owned())
        .or_insert_with(|| bytes_for(name).and_then(|b| Clip::from_bytes(&b)).map(Arc::new))
        .clone()
}

pub fn sound_bytes(name: &str) -> Option<Vec<u8>> {
    clip(name)?.audio.clone()
}

pub struct Player {
    clip: Arc<Clip>,
    decoder: Decoder,
    fed: usize,
    shown: i64,
    broken: bool,
    pub rgba: Vec<u8>,
}

impl Player {
    pub fn new(clip: Arc<Clip>) -> Player {
        let rgba = vec![0; clip.width * clip.height * 4];
        let mut player = Player { clip, decoder: Decoder::new(), fed: 0, shown: -1, broken: false, rgba };
        player.seek(0);
        player
    }

    pub fn clip(&self) -> &Arc<Clip> {
        &self.clip
    }

    fn seek(&mut self, frame: u64) {
        let (offset, first) = self
            .clip
            .gops
            .iter()
            .rev()
            .find(|(_, f)| *f <= frame)
            .copied()
            .unwrap_or((self.clip.gops.first().map_or(0, |g| g.0), 0));
        self.decoder = Decoder::new();
        self.broken = self.decoder.push(&self.clip.header).is_err();
        self.fed = offset;
        self.shown = first as i64 - 1;
    }

    fn next(&mut self, convert: bool) -> bool {
        loop {
            match self.decoder.decode() {
                Ok(DecodeStatus::FrameReady) => {
                    self.shown += 1;
                    if convert && let Some(frame) = self.decoder.frame() {
                        to_rgba(frame, &mut self.rgba);
                    }
                    return true;
                }
                Ok(DecodeStatus::NeedMoreData) => {
                    let video = &self.clip.video;
                    if self.fed >= video.len() {
                        self.decoder.finish();
                        continue;
                    }
                    let end = (self.fed + CHUNK).min(video.len());
                    if self.decoder.push(&video[self.fed..end]).is_err() {
                        self.broken = true;
                        return false;
                    }
                    self.fed = end;
                }
                Ok(DecodeStatus::EndOfStream) => return false,
                Err(_) => {
                    self.broken = true;
                    return false;
                }
            }
        }
    }

    /// Brings the picture to `time` seconds in; true when it changed.
    pub fn show(&mut self, time: f64, most: usize) -> bool {
        if self.broken {
            return false;
        }
        let last = self.clip.frames.saturating_sub(1);
        let target = ((time.max(0.0) * self.clip.fps) as u64).min(last) as i64;
        if target == self.shown {
            return false;
        }
        let ahead = self.clip.fps * 2.0;
        if target < self.shown || (target - self.shown) as f64 > ahead {
            self.seek(target as u64);
        }
        let mut changed = false;
        for _ in 0..most {
            if self.shown >= target {
                break;
            }
            let convert = self.shown + 1 >= target;
            if !self.next(convert) {
                break;
            }
            changed |= convert;
        }
        changed
    }
}

fn to_rgba(frame: &plmpeg::Frame, out: &mut Vec<u8>) {
    let (w, h) = (frame.width, frame.height);
    out.resize(w * h * 4, 255);
    for row in 0..h {
        let y_row = &frame.y.data[row * frame.y.width..];
        let cb_row = &frame.cb.data[(row / 2) * frame.cb.width..];
        let cr_row = &frame.cr.data[(row / 2) * frame.cr.width..];
        let line = &mut out[row * w * 4..(row + 1) * w * 4];
        for (col, px) in line.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let y = (i32::from(y_row[col]) - 16) * 298;
            let cb = i32::from(cb_row[col / 2]) - 128;
            let cr = i32::from(cr_row[col / 2]) - 128;
            px[0] = ((y + 409 * cr + 128) >> 8).clamp(0, 255) as u8;
            px[1] = ((y - 100 * cb - 208 * cr + 128) >> 8).clamp(0, 255) as u8;
            px[2] = ((y + 516 * cb + 128) >> 8).clamp(0, 255) as u8;
            px[3] = 255;
        }
    }
}

pub fn is_video_frame(tree: &InstanceTree, id: InstanceId) -> bool {
    matches!(
        tree.get_extra(id, playlibre_script::names::STAND_IN),
        Ok(Some(PropertyValue::String(s))) if s == CLASS
    )
}

pub fn video_frames(tree: &InstanceTree) -> Vec<InstanceId> {
    let mut roots = vec![tree.workspace()];
    roots.extend(tree.service(ClassKind::Players));
    roots
        .into_iter()
        .flat_map(|root| tree.descendants_of_class(root, ClassKind::Frame))
        .filter(|id| is_video_frame(tree, *id))
        .collect()
}

pub fn text(tree: &InstanceTree, id: InstanceId, key: &str) -> String {
    match tree.get_extra(id, key) {
        Ok(Some(PropertyValue::String(s))) => s,
        _ => String::new(),
    }
}

pub fn flag(tree: &InstanceTree, id: InstanceId, key: &str) -> bool {
    matches!(tree.get_extra(id, key), Ok(Some(PropertyValue::Bool(true))))
}

pub fn number(tree: &InstanceTree, id: InstanceId, key: &str) -> Option<f64> {
    match tree.get_extra(id, key) {
        Ok(Some(PropertyValue::Number(n))) if n.is_finite() => Some(n),
        _ => None,
    }
}

pub fn time_position(tree: &InstanceTree, id: InstanceId) -> f64 {
    number(tree, id, "TimePosition").unwrap_or(0.0).max(0.0)
}

#[derive(Default)]
struct Clock {
    name: String,
    playing: bool,
    position: f64,
    written: f64,
    loaded: bool,
}

#[derive(Default)]
pub struct Clocks {
    clocks: HashMap<InstanceId, Clock>,
    /// The video frames found last, for the tree (its address) as it was
    /// shaped then: looking for them walks every Frame in the players'
    /// screens, which took about a millisecond a frame in a game with a big
    /// GUI. A frame is marked as a video frame when it is made, before it
    /// is put anywhere, so a new one always changes the shape.
    found: Option<(usize, u64, Vec<InstanceId>)>,
}

pub enum Event {
    Played,
    Paused,
    Ended,
    DidLoop,
    Loaded,
}

impl Event {
    pub fn name(&self) -> &'static str {
        match self {
            Event::Played => "Played",
            Event::Paused => "Paused",
            Event::Ended => "Ended",
            Event::DidLoop => "DidLoop",
            Event::Loaded => "Loaded",
        }
    }
}

impl Clocks {
    /// Moves every video frame's time on by `dt` seconds. Returns the
    /// events to fire and the frames whose sound starts over.
    pub fn step(
        &mut self,
        tree: &mut InstanceTree,
        dt: f64,
    ) -> (Vec<(InstanceId, Event, String)>, Vec<InstanceId>) {
        let shape = (std::ptr::from_ref(tree) as usize, tree.game_structure());
        let ids = match &self.found {
            Some((at, structure, ids)) if (*at, *structure) == shape => ids.clone(),
            _ => {
                let ids = video_frames(tree);
                self.found = Some((shape.0, shape.1, ids.clone()));
                ids
            }
        };
        if ids.is_empty() && self.clocks.is_empty() {
            return (Vec::new(), Vec::new());
        }
        self.clocks.retain(|id, _| ids.contains(id));
        let mut events = Vec::new();
        let mut restarts = Vec::new();
        for id in ids {
            let name = text(tree, id, "Video");
            let asked = time_position(tree, id);
            let clock = self.clocks.entry(id).or_insert_with(|| Clock {
                name: name.clone(),
                position: asked,
                written: asked,
                ..Default::default()
            });
            let clip = clip(&name);
            if clock.name != name {
                clock.name = name.clone();
                clock.loaded = false;
                if asked == clock.written {
                    clock.position = 0.0;
                } else {
                    clock.position = asked;
                }
                clock.written = asked;
                restarts.push(id);
            } else if asked != clock.written {
                clock.position = asked;
                restarts.push(id);
            }
            if !clock.loaded
                && let Some(clip) = &clip
            {
                clock.loaded = true;
                let _ = tree.set_extra(id, "TimeLength", Some(PropertyValue::Number(clip.length())));
                let _ = tree.set_extra(id, "IsLoaded", Some(PropertyValue::Bool(true)));
                let size = Vec2::new(clip.width as f32, clip.height as f32);
                let _ = tree.set_extra(id, "Resolution", Some(PropertyValue::Vec2(size)));
                events.push((id, Event::Loaded, name.clone()));
            }
            let length = clip.as_ref().map_or(0.0, |c| c.length());
            let playing = flag(tree, id, "Playing");
            if playing != clock.playing {
                clock.playing = playing;
                if playing {
                    if length > 0.0 && clock.position >= length {
                        clock.position = 0.0;
                        restarts.push(id);
                    }
                    events.push((id, Event::Played, name.clone()));
                } else {
                    events.push((id, Event::Paused, name.clone()));
                }
            }
            if clock.playing && length > 0.0 {
                clock.position += dt;
                if clock.position >= length {
                    if flag(tree, id, "Looped") {
                        clock.position %= length;
                        events.push((id, Event::DidLoop, name.clone()));
                    } else {
                        clock.position = length;
                        clock.playing = false;
                        let _ = tree.set_extra(id, "Playing", Some(PropertyValue::Bool(false)));
                        events.push((id, Event::Ended, name.clone()));
                    }
                }
            }
            if clock.written != clock.position {
                let _ = tree.set_extra(id, "TimePosition", Some(PropertyValue::Number(clock.position)));
                clock.written = clock.position;
            }
        }
        (events, restarts)
    }
}

pub fn sounds(tree: &InstanceTree, out: &mut Vec<(InstanceId, crate::sounds::SoundState)>) {
    for id in video_frames(tree) {
        let name = text(tree, id, "Video");
        if clip(&name).is_none_or(|c| c.audio.is_none()) {
            continue;
        }
        out.push((
            id,
            crate::sounds::SoundState {
                name: format!("{SOUND}{name}"),
                playing: flag(tree, id, "Playing"),
                looped: flag(tree, id, "Looped"),
                volume: number(tree, id, "Volume").unwrap_or(1.0).clamp(0.0, 10.0) as f32,
                speed: 1.0,
                position: None,
                effects: Vec::new(),
                from: time_position(tree, id) as f32,
            },
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn program_stream_packets_split_into_picture_and_sound() {
        let mut file = vec![0, 0, 1, 0xBA, 0x21, 0, 1, 0, 1, 0x80, 0, 1];
        let video = [0, 0, 1, 0xB3, 9, 9];
        let sound = [0xFF, 0xFD, 7];
        for (id, body) in [(0xE0u8, &video[..]), (0xC0, &sound[..]), (0xE0, &video[..])] {
            let mut packet = vec![0xFF, 0x21, 0, 1, 0, 1];
            packet.extend_from_slice(body);
            file.extend_from_slice(&[0, 0, 1, id]);
            file.extend_from_slice(&(packet.len() as u16).to_be_bytes());
            file.extend_from_slice(&packet);
        }
        file.extend_from_slice(&[0, 0, 1, 0xB9]);
        let (v, a) = demux(&file);
        assert_eq!(v, [video, video].concat());
        assert_eq!(a, sound);
    }

    #[test]
    fn start_codes_are_found() {
        let data = [9, 0, 0, 1, 0xB3, 0, 0, 0, 1, 0xB8];
        assert_eq!(find_any(&data, 0), Some(1));
        assert_eq!(find(&data, 0, 0xB8), Some(6));
        assert_eq!(find(&data, 0, 0x00), None);
    }

    #[test]
    fn not_a_video() {
        assert!(Clip::from_bytes(b"\x89PNG").is_none());
        assert!(Clip::from_bytes(&[0, 0, 1, 0xBA]).is_none());
    }
}
