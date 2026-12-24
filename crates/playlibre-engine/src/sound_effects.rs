//! Sound effects (`ReverbSoundEffect`, `EqualizerSoundEffect` and the rest)
//! in a sound or in its sound group, applied to the sound's samples.

use std::f32::consts::{PI, TAU};

use bevy::audio::{AudioSource, Decodable, Source};
use playlibre_instance::{InstanceId, InstanceTree, Property, PropertyValue};

#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    Reverb { decay: f32, density: f32, diffusion: f32, dry: f32, wet: f32 },
    Equalizer { low: f32, mid: f32, high: f32, from: f32, to: f32 },
    Echo { delay: f32, feedback: f32, dry: f32, wet: f32 },
    Distortion { level: f32 },
    Tremolo { depth: f32, duty: f32, frequency: f32 },
    PitchShift { octave: f32 },
    Chorus { depth: f32, mix: f32, rate: f32 },
    Flange { depth: f32, mix: f32, rate: f32 },
    Compressor { threshold: f32, ratio: f32, attack: f32, release: f32, makeup: f32 },
    Filter { kind: String, frequency: f32, gain: f32, q: f32 },
}

const LONGEST: f32 = 600.0;

fn class_of(tree: &InstanceTree, id: InstanceId) -> Option<String> {
    match tree.get(id, Property::OtherClass) {
        Ok(PropertyValue::String(c)) => Some(c),
        _ => None,
    }
}

fn number(tree: &InstanceTree, id: InstanceId, name: &str, default: f32) -> f32 {
    match tree.get_extra(id, name) {
        Ok(Some(PropertyValue::Number(n))) if n.is_finite() => n as f32,
        _ => default,
    }
}

fn range(tree: &InstanceTree, id: InstanceId, name: &str, default: (f32, f32)) -> (f32, f32) {
    match tree.get_extra(id, name) {
        Ok(Some(PropertyValue::Vec2(v))) if v.x.is_finite() && v.y.is_finite() => (v.x, v.y),
        _ => default,
    }
}

fn effect(tree: &InstanceTree, id: InstanceId) -> Option<(f32, Effect)> {
    let class = class_of(tree, id)?;
    if matches!(tree.get_extra(id, "Enabled"), Ok(Some(PropertyValue::Bool(false)))) {
        return None;
    }
    let n = |name: &str, default: f32| number(tree, id, name, default);
    let e = match class.as_str() {
        "ReverbSoundEffect" => Effect::Reverb {
            decay: n("DecayTime", 1.5).clamp(0.1, 20.0),
            density: n("Density", 1.0).clamp(0.0, 1.0),
            diffusion: n("Diffusion", 1.0).clamp(0.0, 1.0),
            dry: n("DryLevel", -6.0).clamp(-80.0, 20.0),
            wet: n("WetLevel", 0.0).clamp(-80.0, 20.0),
        },
        "EqualizerSoundEffect" => {
            let (from, to) = range(tree, id, "MidRange", (400.0, 4000.0));
            Effect::Equalizer {
                low: n("LowGain", 0.0).clamp(-80.0, 10.0),
                mid: n("MidGain", -10.0).clamp(-80.0, 10.0),
                high: n("HighGain", 0.0).clamp(-80.0, 10.0),
                from: from.clamp(20.0, 20_000.0),
                to: to.clamp(from.clamp(20.0, 20_000.0), 20_000.0),
            }
        }
        "EchoSoundEffect" => Effect::Echo {
            delay: n("Delay", 1.0).clamp(0.01, 5.0),
            feedback: n("Feedback", 0.5).clamp(0.0, 0.95),
            dry: n("DryLevel", 0.0).clamp(-80.0, 10.0),
            wet: n("WetLevel", 0.0).clamp(-80.0, 10.0),
        },
        "DistortionSoundEffect" => Effect::Distortion { level: n("Level", 0.75).clamp(0.0, 1.0) },
        "TremoloSoundEffect" => Effect::Tremolo {
            depth: n("Depth", 1.0).clamp(0.0, 1.0),
            duty: n("Duty", 0.5).clamp(0.0, 1.0),
            frequency: n("Frequency", 5.0).clamp(0.0, 20.0),
        },
        "PitchShiftSoundEffect" => Effect::PitchShift { octave: n("Octave", 1.25).clamp(0.5, 2.0) },
        "ChorusSoundEffect" => Effect::Chorus {
            depth: n("Depth", 0.15).clamp(0.0, 1.0),
            mix: n("Mix", 0.5).clamp(0.0, 1.0),
            rate: n("Rate", 0.5).clamp(0.0, 20.0),
        },
        "FlangeSoundEffect" => Effect::Flange {
            depth: n("Depth", 0.45).clamp(0.0, 1.0),
            mix: n("Mix", 0.85).clamp(0.0, 1.0),
            rate: n("Rate", 5.0).clamp(0.0, 20.0),
        },
        "CompressorSoundEffect" => Effect::Compressor {
            threshold: n("Threshold", -40.0).clamp(-60.0, 0.0),
            ratio: n("Ratio", 40.0).clamp(1.0, 50.0),
            attack: n("Attack", 0.1).clamp(0.0001, 1.0),
            release: n("Release", 0.1).clamp(0.0001, 5.0),
            makeup: n("GainMakeup", 0.0).clamp(0.0, 30.0),
        },
        _ => return None,
    };
    Some((n("Priority", 0.0), e))
}

fn effects_in(tree: &InstanceTree, id: InstanceId, out: &mut Vec<(f32, Effect)>) {
    for &child in tree.children(id).unwrap_or(&[]) {
        out.extend(effect(tree, child));
    }
}

/// The effects a sound is heard through, in the order they apply.
pub fn effects_on(tree: &InstanceTree, sound: InstanceId) -> Vec<Effect> {
    let mut found = Vec::new();
    effects_in(tree, sound, &mut found);
    if let Ok(Some(PropertyValue::Ref(Some(group)))) = tree.get_extra(sound, "SoundGroup") {
        effects_in(tree, group, &mut found);
    }
    found.sort_by(|a, b| b.0.total_cmp(&a.0));
    found.into_iter().map(|(_, e)| e).collect()
}

pub fn ambient(name: &str) -> Vec<Effect> {
    let (decay, density, diffusion, wet) = match name {
        "GenericReverb" => (1.5, 1.0, 1.0, -8.0),
        "PaddedCell" => (0.17, 1.0, 1.0, -12.0),
        "Room" => (0.4, 1.0, 1.0, -10.0),
        "Bathroom" => (1.5, 1.0, 1.0, -3.0),
        "LivingRoom" => (0.5, 1.0, 1.0, -12.0),
        "StoneRoom" => (2.3, 1.0, 1.0, -5.0),
        "Auditorium" => (4.3, 1.0, 1.0, -8.0),
        "ConcertHall" => (3.9, 1.0, 1.0, -7.0),
        "Cave" => (2.9, 1.0, 1.0, -4.0),
        "Arena" => (7.2, 1.0, 1.0, -8.0),
        "Hangar" => (10.0, 1.0, 1.0, -6.0),
        "CarpettedHallway" | "CarpetedHallway" => (0.3, 1.0, 1.0, -14.0),
        "Hallway" => (1.5, 1.0, 1.0, -6.0),
        "StoneCorridor" => (2.7, 1.0, 1.0, -6.0),
        "Alley" => (1.5, 1.0, 0.3, -8.0),
        "Forest" => (1.5, 0.8, 0.8, -14.0),
        "City" => (1.5, 0.5, 0.5, -14.0),
        "Mountains" => (1.5, 0.3, 0.3, -16.0),
        "Quarry" => (1.5, 1.0, 1.0, -8.0),
        "Plain" => (1.5, 0.2, 0.2, -18.0),
        "ParkingLot" => (1.7, 1.0, 1.0, -10.0),
        "SewerPipe" => (2.8, 0.8, 0.8, -4.0),
        "UnderWater" => (1.5, 1.0, 1.0, -6.0),
        _ => return Vec::new(),
    };
    let mut out = Vec::new();
    if name == "UnderWater" {
        out.push(Effect::Filter { kind: "Lowpass12dB".to_owned(), frequency: 600.0, gain: 0.0, q: 0.7 });
    }
    out.push(Effect::Reverb { decay, density, diffusion, dry: 0.0, wet });
    out
}

fn gain(db: f32) -> f32 {
    if db <= -80.0 { 0.0 } else { 10f32.powf(db / 20.0) }
}

fn tail(e: &Effect) -> f32 {
    match e {
        Effect::Reverb { decay, .. } => decay.min(8.0),
        Effect::Echo { delay, feedback, .. } if *feedback > 0.0 => {
            (delay * (0.001f32.ln() / feedback.ln()).max(1.0)).min(8.0)
        }
        Effect::Echo { delay, .. } => *delay,
        _ => 0.0,
    }
}

/// `bytes` (a sound file) heard through `effects`, as a WAV file.
pub fn apply(bytes: Vec<u8>, effects: &[Effect], looped: bool) -> Option<Vec<u8>> {
    let source = AudioSource { bytes: bytes.into() };
    let decoded = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let d = source.decoder();
        let channels = d.channels().get() as usize;
        let rate = d.sample_rate().get();
        let most = (LONGEST * rate as f32) as usize * channels;
        (channels, rate, d.take(most).collect::<Vec<f32>>())
    }));
    let (channels, rate, samples) = decoded.ok()?;
    if samples.is_empty() {
        return None;
    }
    Some(wav(&process(&samples, channels, rate, effects, looped), channels as u16, rate))
}

/// Interleaved `samples` through `effects`.
pub fn process(samples: &[f32], channels: usize, rate: u32, effects: &[Effect], looped: bool) -> Vec<f32> {
    let channels = channels.max(1);
    let frames = samples.len() / channels;
    let extra = (effects.iter().map(tail).sum::<f32>().min(12.0) * rate as f32) as usize;
    let sr = rate as f32;
    let mut out_channels = Vec::with_capacity(channels);
    for c in 0..channels {
        let mut x: Vec<f32> = (0..frames).map(|i| samples[i * channels + c]).collect();
        x.resize(frames + extra, 0.0);
        for e in effects {
            x = run(e, &x, sr);
        }
        if looped && frames > 0 {
            let (body, rest) = x.split_at_mut(frames);
            for (i, v) in rest.iter().enumerate() {
                body[i % frames] += v;
            }
            x.truncate(frames);
        }
        out_channels.push(x);
    }
    let mut len = out_channels[0].len();
    if !looped {
        while len > frames && out_channels.iter().all(|ch| ch[len - 1].abs() < 1e-4) {
            len -= 1;
        }
    }
    let mut out = Vec::with_capacity(len * channels);
    for i in 0..len {
        for ch in &out_channels {
            out.push(ch[i]);
        }
    }
    out
}

fn delayed(x: &[f32], at: f32) -> f32 {
    if at < 0.0 {
        return 0.0;
    }
    let i = at.floor() as usize;
    let f = at - i as f32;
    let a = x.get(i).copied().unwrap_or(0.0);
    let b = x.get(i + 1).copied().unwrap_or(0.0);
    a + (b - a) * f
}

fn lowpass(x: &[f32], cutoff: f32, sr: f32) -> Vec<f32> {
    let a = 1.0 - (-TAU * cutoff / sr).exp();
    let mut y = 0.0;
    x.iter()
        .map(|v| {
            y += a * (v - y);
            y
        })
        .collect()
}

fn biquad(kind: &str, frequency: f32, gain: f32, q: f32, sr: f32) -> [f32; 6] {
    let a = 10f32.powf(gain / 40.0);
    let w0 = TAU * frequency.min(sr * 0.49) / sr;
    let (cw, sw) = (w0.cos(), w0.sin());
    let alpha = sw / (2.0 * q.max(0.01));
    if kind.starts_with("Lowpass") {
        [(1.0 - cw) / 2.0, 1.0 - cw, (1.0 - cw) / 2.0, 1.0 + alpha, -2.0 * cw, 1.0 - alpha]
    } else if kind.starts_with("Highpass") {
        [(1.0 + cw) / 2.0, -(1.0 + cw), (1.0 + cw) / 2.0, 1.0 + alpha, -2.0 * cw, 1.0 - alpha]
    } else if kind == "Bandpass" {
        [alpha, 0.0, -alpha, 1.0 + alpha, -2.0 * cw, 1.0 - alpha]
    } else if kind == "Notch" {
        [1.0, -2.0 * cw, 1.0, 1.0 + alpha, -2.0 * cw, 1.0 - alpha]
    } else if kind == "LowShelf" || kind == "HighShelf" {
        let sa = 2.0 * a.sqrt() * alpha;
        let s = if kind == "LowShelf" { 1.0 } else { -1.0 };
        [
            a * ((a + 1.0) - s * (a - 1.0) * cw + sa),
            s * 2.0 * a * ((a - 1.0) - s * (a + 1.0) * cw),
            a * ((a + 1.0) - s * (a - 1.0) * cw - sa),
            (a + 1.0) + s * (a - 1.0) * cw + sa,
            -s * 2.0 * ((a - 1.0) + s * (a + 1.0) * cw),
            (a + 1.0) + s * (a - 1.0) * cw - sa,
        ]
    } else {
        [1.0 + alpha * a, -2.0 * cw, 1.0 - alpha * a, 1.0 + alpha / a, -2.0 * cw, 1.0 - alpha / a]
    }
}

fn filter(x: &[f32], kind: &str, frequency: f32, gain: f32, q: f32, sr: f32) -> Vec<f32> {
    let [b0, b1, b2, a0, a1, a2] = biquad(kind, frequency, gain, q, sr);
    let stages = kind
        .strip_suffix("dB")
        .and_then(|k| k.trim_start_matches(|c: char| c.is_alphabetic()).parse::<usize>().ok())
        .map_or(1, |slope| (slope / 12).max(1));
    let mut y = x.to_vec();
    for _ in 0..stages {
        let (mut x1, mut x2, mut y1, mut y2) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
        for v in y.iter_mut() {
            let x0 = *v;
            let out = (b0 * x0 + b1 * x1 + b2 * x2 - a1 * y1 - a2 * y2) / a0;
            (x2, x1, y2, y1) = (x1, x0, y1, out);
            *v = out;
        }
    }
    y
}

fn run(e: &Effect, x: &[f32], sr: f32) -> Vec<f32> {
    match *e {
        Effect::Filter { ref kind, frequency, gain, q } => filter(x, kind, frequency, gain, q, sr),
        Effect::Reverb { decay, density, diffusion, dry, wet } => {
            reverb(x, sr, decay, density, diffusion, dry, wet)
        }
        Effect::Equalizer { low, mid, high, from, to } => {
            let lo = lowpass(x, from, sr);
            let hi_cut = lowpass(x, to, sr);
            let (gl, gm, gh) = (gain(low), gain(mid), gain(high));
            (0..x.len())
                .map(|i| {
                    let l = lo[i];
                    let h = x[i] - hi_cut[i];
                    let m = x[i] - l - h;
                    l * gl + m * gm + h * gh
                })
                .collect()
        }
        Effect::Echo { delay, feedback, dry, wet } => {
            let d = ((delay * sr) as usize).max(1);
            let mut line = vec![0.0f32; x.len()];
            for i in 0..x.len() {
                let back = if i >= d { line[i - d] } else { 0.0 };
                line[i] = x[i] + back * feedback;
            }
            let (gd, gw) = (gain(dry), gain(wet));
            (0..x.len()).map(|i| x[i] * gd + if i >= d { line[i - d] * gw } else { 0.0 }).collect()
        }
        Effect::Distortion { level } => {
            let drive = 1.0 + level * 30.0;
            let norm = drive.tanh();
            x.iter().map(|v| (v * drive).tanh() / norm).collect()
        }
        Effect::Tremolo { depth, duty, frequency } => x
            .iter()
            .enumerate()
            .map(|(i, v)| {
                let phase = (i as f32 * frequency / sr).fract();
                let on = if phase < duty.max(0.01) { (PI * phase / duty.max(0.01)).sin() } else { 0.0 };
                v * (1.0 - depth + depth * on)
            })
            .collect(),
        Effect::PitchShift { octave } => {
            let window = 0.05 * sr;
            let step = (1.0 - octave) / window;
            let mut phase = 0.0f32;
            (0..x.len())
                .map(|i| {
                    phase = (phase + step).rem_euclid(1.0);
                    let other = (phase + 0.5).fract();
                    let a = delayed(x, i as f32 - phase * window) * (PI * phase).sin();
                    let b = delayed(x, i as f32 - other * window) * (PI * other).sin();
                    a + b
                })
                .collect()
        }
        Effect::Chorus { depth, mix, rate } => modulated(x, sr, 0.02, 0.01 * depth, rate, mix),
        Effect::Flange { depth, mix, rate } => modulated(x, sr, 0.003, 0.0025 * depth, rate, mix),
        Effect::Compressor { threshold, ratio, attack, release, makeup } => {
            let (up, down) = ((-1.0 / (attack * sr)).exp(), (-1.0 / (release * sr)).exp());
            let mut level = 0.0f32;
            let out = gain(makeup);
            x.iter()
                .map(|v| {
                    let a = v.abs();
                    let k = if a > level { up } else { down };
                    level = a + k * (level - a);
                    let db = 20.0 * level.max(1e-6).log10();
                    let over = (db - threshold).max(0.0);
                    v * gain(-(over - over / ratio)) * out
                })
                .collect()
        }
    }
}

fn modulated(x: &[f32], sr: f32, centre: f32, swing: f32, rate: f32, mix: f32) -> Vec<f32> {
    (0..x.len())
        .map(|i| {
            let t = i as f32 / sr;
            let d = (centre + swing * (TAU * rate * t).sin()) * sr;
            x[i] * (1.0 - mix) + delayed(x, i as f32 - d) * mix
        })
        .collect()
}

fn reverb(x: &[f32], sr: f32, decay: f32, density: f32, diffusion: f32, dry: f32, wet: f32) -> Vec<f32> {
    const COMBS: [f32; 4] = [0.0297, 0.0371, 0.0411, 0.0437];
    const PASSES: [f32; 2] = [0.005, 0.0017];
    let spread = 0.5 + 0.5 * density;
    let mut sum = vec![0.0f32; x.len()];
    for c in COMBS {
        let d = ((c * spread * sr) as usize).max(1);
        let g = 10f32.powf(-3.0 * (d as f32 / sr) / decay);
        let mut line = vec![0.0f32; d];
        let mut damp = 0.0f32;
        for (i, s) in sum.iter_mut().enumerate() {
            let out = line[i % d];
            damp = out * 0.8 + damp * 0.2;
            line[i % d] = x[i] + damp * g;
            *s += out;
        }
    }
    let g = 0.2 + 0.5 * diffusion;
    for p in PASSES {
        let d = ((p * sr) as usize).max(1);
        let mut line = vec![0.0f32; d];
        for (i, s) in sum.iter_mut().enumerate() {
            let back = line[i % d];
            let input = *s;
            let out = back - g * input;
            line[i % d] = input + g * out;
            *s = out;
        }
    }
    let (gd, gw) = (gain(dry), gain(wet) * 0.25);
    (0..x.len()).map(|i| x[i] * gd + sum[i] * gw).collect()
}

/// A 16-bit WAV file of interleaved `samples`.
pub fn wav(samples: &[f32], channels: u16, rate: u32) -> Vec<u8> {
    let data_len = (samples.len() * 2) as u32;
    let block = channels * 2;
    let mut out = Vec::with_capacity(44 + data_len as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&(rate * block as u32).to_le_bytes());
    out.extend_from_slice(&block.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for s in samples {
        out.extend_from_slice(&((s.clamp(-1.0, 1.0) * i16::MAX as f32) as i16).to_le_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(len: usize) -> Vec<f32> {
        (0..len).map(|i| (TAU * 440.0 * i as f32 / 22_050.0).sin() * 0.5).collect()
    }

    fn energy(x: &[f32]) -> f32 {
        x.iter().map(|v| v * v).sum()
    }

    #[test]
    fn reverb_rings_on() {
        let mut x = tone(2205);
        x.resize(22_050, 0.0);
        let e = Effect::Reverb { decay: 1.5, density: 1.0, diffusion: 1.0, dry: -6.0, wet: 0.0 };
        let y = process(&x, 1, 22_050, &[e], false);
        assert!(y.len() > x.len());
        assert!(energy(&y[4410..]) > 0.01);
        assert_eq!(energy(&x[4410..]), 0.0);
    }

    #[test]
    fn equalizer_cuts_highs() {
        let high: Vec<f32> = (0..22_050).map(|i| (TAU * 8000.0 * i as f32 / 22_050.0).sin()).collect();
        let e = Effect::Equalizer { low: 0.0, mid: 0.0, high: -80.0, from: 400.0, to: 2000.0 };
        let y = process(&high, 1, 22_050, &[e], false);
        assert!(energy(&y) < energy(&high) * 0.2);
        let low: Vec<f32> = (0..22_050).map(|i| (TAU * 100.0 * i as f32 / 22_050.0).sin()).collect();
        let e = Effect::Equalizer { low: 0.0, mid: 0.0, high: -80.0, from: 400.0, to: 2000.0 };
        let y = process(&low, 1, 22_050, &[e], false);
        assert!(energy(&y) > energy(&low) * 0.7);
    }

    #[test]
    fn looped_sounds_keep_their_length() {
        let x = tone(4410);
        let e = Effect::Echo { delay: 0.1, feedback: 0.5, dry: 0.0, wet: 0.0 };
        assert_eq!(process(&x, 1, 22_050, &[e], true).len(), x.len());
    }

    #[test]
    fn every_effect_stays_in_range() {
        let x = tone(4410);
        let all = [
            Effect::Echo { delay: 0.05, feedback: 0.5, dry: 0.0, wet: 0.0 },
            Effect::Distortion { level: 1.0 },
            Effect::Tremolo { depth: 1.0, duty: 0.5, frequency: 5.0 },
            Effect::PitchShift { octave: 2.0 },
            Effect::Chorus { depth: 0.5, mix: 0.5, rate: 1.0 },
            Effect::Flange { depth: 0.5, mix: 0.5, rate: 1.0 },
            Effect::Compressor { threshold: -20.0, ratio: 10.0, attack: 0.01, release: 0.1, makeup: 0.0 },
        ];
        for e in all {
            let y = process(&x, 1, 22_050, std::slice::from_ref(&e), false);
            assert!(y.iter().all(|v| v.is_finite() && v.abs() <= 2.0), "{e:?}");
            assert!(energy(&y) > 0.0, "{e:?}");
        }
    }

    #[test]
    fn wav_files_decode() {
        let x = tone(2205);
        let bytes = wav(&x, 1, 22_050);
        let e = Effect::Distortion { level: 0.5 };
        let out = apply(bytes, &[e], false).expect("decodes");
        assert_eq!(&out[0..4], b"RIFF");
    }
}
