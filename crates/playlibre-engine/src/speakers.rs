//! The computer's speakers: takes what a [`Mixer`] makes to the sound
//! device, and moves to another when the device goes away or the system's
//! own choice changes.

use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{
    BufferSize, FromSample, SampleFormat, SizedSample, StreamConfig, StreamError, SupportedBufferSize,
};

use crate::mixer::{Control, Mixer, mixer};

/// Frames handed to the device at once, for 48,000 a second.
const BUFFER: u32 = if cfg!(target_arch = "wasm32") { 2048 } else { 1024 };
const MOST_BUFFER: u32 = 4096;

/// Frames a second while nothing is heard.
const DEAF_RATE: u32 = 8000;

const OPENING: u8 = 0;
const OPEN: u8 = 1;
const NONE: u8 = 2;

struct Shared {
    mixer: Mutex<Mixer>,
    state: AtomicU8,
    broken: AtomicBool,
    late: AtomicU32,
    stop: AtomicBool,
}

pub struct Speakers {
    pub control: Control,
    shared: Arc<Shared>,
    /// Part of a frame not yet played, while nothing is heard.
    owed: f64,
    #[cfg(target_arch = "wasm32")]
    page: Option<Page>,
}

/// The page's sound, which browsers hold back until the player clicks.
#[cfg(target_arch = "wasm32")]
struct Page {
    stream: cpal::Stream,
    at: f64,
    held: f64,
}

#[cfg(target_arch = "wasm32")]
impl Page {
    /// Seconds without a move of its clock before it counts as held back.
    const HELD: f64 = 0.3;

    /// Whether it is heard; asks again while it isn't.
    fn heard(&mut self, dt: f64) -> bool {
        let cpal::platform::StreamInner::WebAudio(stream) = self.stream.as_inner();
        let at = stream.audio_context().current_time();
        if at != self.at {
            self.at = at;
            self.held = 0.0;
            return true;
        }
        self.held += dt;
        if self.held < Self::HELD {
            return true;
        }
        if self.held >= Self::HELD + 0.5 {
            self.held = Self::HELD;
            let _ = stream.audio_context().resume();
        }
        false
    }
}

impl Drop for Speakers {
    fn drop(&mut self) {
        self.shared.stop.store(true, Relaxed);
    }
}

impl Speakers {
    fn new(state: u8) -> Speakers {
        let (control, mixer) = mixer(48_000);
        let shared = Arc::new(Shared {
            mixer: Mutex::new(mixer),
            state: AtomicU8::new(state),
            broken: AtomicBool::new(false),
            late: AtomicU32::new(0),
            stop: AtomicBool::new(false),
        });
        Speakers {
            control,
            shared,
            owed: 0.0,
            #[cfg(target_arch = "wasm32")]
            page: None,
        }
    }

    /// No device: sounds play on time but aren't heard.
    pub fn deaf() -> Speakers {
        Speakers::new(NONE)
    }

    pub fn open() -> Speakers {
        #[cfg_attr(not(target_arch = "wasm32"), expect(unused_mut))]
        let mut speakers = Speakers::new(OPENING);
        let shared = speakers.shared.clone();
        #[cfg(not(target_arch = "wasm32"))]
        if std::thread::Builder::new().name("speakers".into()).spawn(move || tend(&shared)).is_err() {
            speakers.shared.state.store(NONE, Relaxed);
        }
        #[cfg(target_arch = "wasm32")]
        match cpal::default_host().default_output_device().and_then(|d| start(&d, BUFFER, &shared)) {
            Some(stream) => {
                shared.state.store(OPEN, Relaxed);
                speakers.page = Some(Page { stream, at: 0.0, held: 0.0 });
            }
            None => shared.state.store(NONE, Relaxed),
        }
        speakers
    }

    /// Without a device, plays `dt` seconds to nobody.
    pub fn pass(&mut self, dt: f64) {
        #[cfg(target_arch = "wasm32")]
        if let Some(page) = &mut self.page {
            let state = if page.heard(dt) { OPEN } else { NONE };
            self.shared.state.store(state, Relaxed);
        }
        if self.shared.state.load(Relaxed) != NONE {
            return;
        }
        let Ok(mut mixer) = self.shared.mixer.try_lock() else { return };
        mixer.set_rate(DEAF_RATE);
        self.owed += dt.clamp(0.0, 0.25) * f64::from(DEAF_RATE);
        while self.owed >= 1.0 {
            self.owed -= 1.0;
            mixer.frame();
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn tend(shared: &Arc<Shared>) {
    use std::time::Duration;
    let host = cpal::default_host();
    let mut buffer = BUFFER;
    while !shared.stop.load(Relaxed) {
        shared.broken.store(false, Relaxed);
        shared.late.store(0, Relaxed);
        #[cfg(target_os = "android")]
        if let Some(stream) = fast::start(shared) {
            shared.state.store(OPEN, Relaxed);
            let mut runs = 0;
            while !shared.stop.load(Relaxed) && !shared.broken.load(Relaxed) {
                std::thread::sleep(Duration::from_millis(250));
                fast::keep_up(&stream, &mut runs);
            }
            let _ = stream.request_stop();
            continue;
        }
        let device = host.default_output_device();
        let Some((device, stream)) = device.and_then(|d| start(&d, buffer, shared).map(|s| (d, s))) else {
            if shared.state.swap(NONE, Relaxed) == OPENING {
                bevy::log::warn!("no sound device");
            }
            std::thread::sleep(Duration::from_secs(2));
            continue;
        };
        shared.state.store(OPEN, Relaxed);
        let id = device.id().ok();
        let mut looks = 0u32;
        while !shared.stop.load(Relaxed) && !shared.broken.load(Relaxed) {
            std::thread::sleep(Duration::from_millis(250));
            looks += 1;
            if shared.late.load(Relaxed) >= 4 && buffer < MOST_BUFFER {
                buffer *= 2;
                break;
            }
            if looks.is_multiple_of(40) {
                shared.late.store(0, Relaxed);
            }
            if cfg!(any(windows, target_vendor = "apple"))
                && looks.is_multiple_of(4)
                && host.default_output_device().is_some_and(|d| d.id().ok() != id)
            {
                break;
            }
        }
        drop(stream);
    }
}

/// AAudio's low latency path, at the phone's own rate.
#[cfg(target_os = "android")]
mod fast {
    #![allow(unsafe_code)]

    use std::sync::Arc;
    use std::sync::atomic::Ordering::Relaxed;

    use ndk::audio::{
        AudioCallbackResult, AudioDirection, AudioFormat, AudioPerformanceMode, AudioSharingMode,
        AudioStream, AudioStreamBuilder,
    };

    use super::Shared;

    pub fn start(shared: &Arc<Shared>) -> Option<AudioStream> {
        let (to, errors) = (shared.clone(), shared.clone());
        let stream = AudioStreamBuilder::new()
            .ok()?
            .direction(AudioDirection::Output)
            .performance_mode(AudioPerformanceMode::LowLatency)
            .sharing_mode(AudioSharingMode::Shared)
            .format(AudioFormat::PCM_Float)
            .channel_count(2)
            .data_callback(Box::new(move |stream, data, frames| {
                let channels = usize::try_from(stream.channel_count()).unwrap_or(0).max(1);
                let len = usize::try_from(frames).unwrap_or(0) * channels;
                let out = unsafe { std::slice::from_raw_parts_mut(data.cast::<f32>(), len) };
                let mut mixer = to.mixer.lock().unwrap_or_else(|e| e.into_inner());
                mixer.set_rate(u32::try_from(stream.sample_rate()).unwrap_or(48_000));
                for frame in out.chunks_exact_mut(channels) {
                    let [left, right] = mixer.frame();
                    match frame {
                        [one] => *one = (left + right) * 0.5,
                        [l, r, rest @ ..] => {
                            *l = left;
                            *r = right;
                            rest.fill(0.0);
                        }
                        [] => {}
                    }
                }
                AudioCallbackResult::Continue
            }))
            .error_callback(Box::new(move |_, _| errors.broken.store(true, Relaxed)))
            .open_stream()
            .ok()?;
        if stream.format() != AudioFormat::PCM_Float || stream.sample_rate() <= 0 {
            return None;
        }
        let burst = stream.frames_per_burst();
        if burst > 0 {
            let _ = stream.set_buffer_size_in_frames(burst * 2);
        }
        stream.request_start().ok()?;
        Some(stream)
    }

    /// Gives the stream another burst of room each time it runs dry.
    pub fn keep_up(stream: &AudioStream, runs: &mut i32) {
        let now = stream.x_run_count();
        if now > *runs {
            *runs = now;
            let size = stream.buffer_size_in_frames() + stream.frames_per_burst().max(1);
            if size <= stream.buffer_capacity_in_frames() {
                let _ = stream.set_buffer_size_in_frames(size);
            }
        }
    }
}

fn start(device: &cpal::Device, buffer: u32, shared: &Arc<Shared>) -> Option<cpal::Stream> {
    let supported = device.default_output_config().ok()?;
    let mut config = supported.config();
    let frames = (buffer * (config.sample_rate / 40_000).max(1)).max(buffer);
    config.buffer_size = BufferSize::Fixed(match supported.buffer_size() {
        SupportedBufferSize::Range { min, max } if min <= max => frames.clamp(*min, *max),
        _ => frames,
    });
    let build = |config: &StreamConfig| match supported.sample_format() {
        SampleFormat::F32 => feed::<f32>(device, config, shared),
        SampleFormat::F64 => feed::<f64>(device, config, shared),
        SampleFormat::I8 => feed::<i8>(device, config, shared),
        SampleFormat::I16 => feed::<i16>(device, config, shared),
        SampleFormat::I24 => feed::<cpal::I24>(device, config, shared),
        SampleFormat::I32 => feed::<i32>(device, config, shared),
        SampleFormat::U8 => feed::<u8>(device, config, shared),
        SampleFormat::U16 => feed::<u16>(device, config, shared),
        SampleFormat::U32 => feed::<u32>(device, config, shared),
        _ => None,
    };
    build(&config).or_else(|| {
        config.buffer_size = BufferSize::Default;
        build(&config)
    })
}

fn feed<T>(device: &cpal::Device, config: &StreamConfig, shared: &Arc<Shared>) -> Option<cpal::Stream>
where
    T: SizedSample + FromSample<f32>,
{
    let channels = usize::from(config.channels.max(1));
    let rate = config.sample_rate;
    let (to, errors) = (shared.clone(), shared.clone());
    let stream = device
        .build_output_stream(
            config,
            move |data: &mut [T], _: &cpal::OutputCallbackInfo| {
                let mut mixer = to.mixer.lock().unwrap_or_else(|e| e.into_inner());
                mixer.set_rate(rate);
                for frame in data.chunks_mut(channels) {
                    let [left, right] = mixer.frame();
                    match frame {
                        [one] => *one = T::from_sample_((left + right) * 0.5),
                        [l, r, rest @ ..] => {
                            *l = T::from_sample_(left);
                            *r = T::from_sample_(right);
                            rest.fill(T::from_sample_(0.0));
                        }
                        [] => {}
                    }
                }
            },
            move |error| match error {
                StreamError::BufferUnderrun => {
                    errors.late.fetch_add(1, Relaxed);
                }
                StreamError::DeviceNotAvailable | StreamError::StreamInvalidated => {
                    errors.broken.store(true, Relaxed);
                }
                StreamError::BackendSpecific { err } => {
                    bevy::log::warn!("sound: {err}");
                    errors.broken.store(true, Relaxed);
                }
            },
            None,
        )
        .ok()?;
    stream.play().ok()?;
    Some(stream)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mixer::{Clip, How, Region, Voice};

    #[test]
    fn sounds_end_on_time_with_nothing_to_hear_them() {
        let mut speakers = Speakers::deaf();
        let bytes = crate::sounds::bytes_for("playlibre://coin").unwrap();
        let clip = Arc::new(Clip::load(bytes).unwrap());
        assert!((clip.length - 0.4).abs() < 0.01);
        let how = How {
            playing: true,
            looped: false,
            volume: 1.0,
            speed: 1.0,
            side: None,
            region: Region::default(),
            group: 0,
            ambient: false,
            rings: false,
        };
        let told = speakers.control.start(1, Voice::new(clip, 0.0, how, &[], 48_000).unwrap());
        for _ in 0..22 {
            speakers.pass(1.0 / 60.0);
        }
        assert!(!told.ended() && (told.position() - 22.0 / 60.0).abs() < 0.03, "{}", told.position());
        for _ in 0..4 {
            speakers.pass(1.0 / 60.0);
        }
        assert!(told.ended());
    }
}
