//! Sound effects (`ReverbSoundEffect`, `EqualizerSoundEffect` and the rest)
//! in a sound or in its sound group, worked in as the sound plays.

use std::f32::consts::{FRAC_1_SQRT_2, PI, TAU};

use playlibre_instance::{InstanceId, InstanceTree, Property, PropertyValue};
use playlibre_script::reflection::default_number;

use crate::mixer::Frame;

#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    Reverb {
        decay: f32,
        /// How long the highs ring, against the rest.
        ratio: f32,
        density: f32,
        diffusion: f32,
        /// Seconds before it starts.
        wait: f32,
        /// Hz it has nothing over.
        cut: f32,
        dry: f32,
        wet: f32,
    },
    Equalizer {
        low: f32,
        mid: f32,
        high: f32,
        from: f32,
        to: f32,
    },
    Echo {
        delay: f32,
        feedback: f32,
        dry: f32,
        wet: f32,
    },
    Distortion {
        level: f32,
    },
    Tremolo {
        depth: f32,
        duty: f32,
        frequency: f32,
    },
    PitchShift {
        octave: f32,
    },
    Chorus {
        depth: f32,
        mix: f32,
        rate: f32,
    },
    Flange {
        depth: f32,
        mix: f32,
        rate: f32,
    },
    Compressor {
        threshold: f32,
        ratio: f32,
        attack: f32,
        release: f32,
        makeup: f32,
        side: Option<u64>,
    },
    Filter {
        kind: String,
        frequency: f32,
        gain: f32,
        q: f32,
    },
}

fn class_of(tree: &InstanceTree, id: InstanceId) -> Option<String> {
    match tree.get(id, Property::OtherClass) {
        Ok(PropertyValue::String(c)) => Some(c),
        _ => None,
    }
}

fn number(tree: &InstanceTree, class: &str, id: InstanceId, name: &str) -> f32 {
    tree.extra_finite(id, name).map_or(default_number(class, name).unwrap_or(0.0) as f32, |n| n as f32)
}

/// A NumberRange kept on an instance.
pub(crate) fn range(tree: &InstanceTree, id: InstanceId, name: &str) -> Option<(f32, f32)> {
    match tree.get_extra(id, name) {
        Ok(Some(PropertyValue::Vec2(v))) => Some((v.x, v.y)),
        Ok(Some(PropertyValue::String(s))) => {
            let mut numbers = s.split_once("NumberRange ")?.1.split(' ').map(|n| n.parse().ok());
            Some((numbers.next()??, numbers.next()??))
        }
        _ => None,
    }
    .filter(|(a, b): &(f32, f32)| a.is_finite() && b.is_finite())
}

fn effect(tree: &InstanceTree, id: InstanceId) -> Option<(f32, Effect)> {
    let class = class_of(tree, id)?;
    if !class.ends_with("SoundEffect") {
        return None;
    }
    if tree.extra_bool(id, "Enabled") == Some(false) {
        return None;
    }
    let n = |name: &str| number(tree, &class, id, name);
    let e = match class.as_str() {
        "ReverbSoundEffect" => Effect::Reverb {
            decay: n("DecayTime").clamp(0.1, 20.0),
            ratio: 0.5,
            density: n("Density").clamp(0.0, 1.0),
            diffusion: n("Diffusion").clamp(0.0, 1.0),
            wait: 0.02,
            cut: 20_000.0,
            dry: n("DryLevel").clamp(-80.0, 20.0),
            wet: n("WetLevel").clamp(-80.0, 20.0),
        },
        "EqualizerSoundEffect" => {
            let (from, to) = range(tree, id, "MidRange").unwrap_or((400.0, 4000.0));
            let from = from.clamp(20.0, 20_000.0);
            Effect::Equalizer {
                low: n("LowGain").clamp(-80.0, 10.0),
                mid: n("MidGain").clamp(-80.0, 10.0),
                high: n("HighGain").clamp(-80.0, 10.0),
                from,
                to: to.clamp(from, 20_000.0),
            }
        }
        "EchoSoundEffect" => Effect::Echo {
            delay: n("Delay").clamp(0.01, 5.0),
            feedback: n("Feedback").clamp(0.0, 1.0),
            dry: n("DryLevel").clamp(-80.0, 10.0),
            wet: n("WetLevel").clamp(-80.0, 10.0),
        },
        "DistortionSoundEffect" => Effect::Distortion { level: n("Level").clamp(0.0, 1.0) },
        "TremoloSoundEffect" => Effect::Tremolo {
            depth: n("Depth").clamp(0.0, 1.0),
            duty: n("Duty").clamp(0.0, 1.0),
            frequency: n("Frequency").clamp(0.1, 20.0),
        },
        "PitchShiftSoundEffect" => Effect::PitchShift { octave: n("Octave").clamp(0.5, 2.0) },
        "ChorusSoundEffect" => Effect::Chorus {
            depth: n("Depth").clamp(0.0, 1.0),
            mix: n("Mix").clamp(0.0, 1.0),
            rate: n("Rate").clamp(0.0, 20.0),
        },
        "FlangeSoundEffect" => Effect::Flange {
            depth: n("Depth").clamp(0.01, 1.0),
            mix: n("Mix").clamp(0.0, 1.0),
            rate: n("Rate").clamp(0.0, 20.0),
        },
        "CompressorSoundEffect" => Effect::Compressor {
            threshold: n("Threshold").clamp(-80.0, 0.0),
            ratio: n("Ratio").clamp(1.0, 50.0),
            attack: n("Attack").clamp(0.0001, 1.0),
            release: n("Release").clamp(0.0001, 5.0),
            makeup: n("GainMakeup").clamp(-30.0, 30.0),
            side: match tree.get_extra(id, "SideChain") {
                Ok(Some(PropertyValue::Ref(Some(from)))) if tree.exists(from) => Some(from.to_bits()),
                _ => None,
            },
        },
        _ => return None,
    };
    Some((n("Priority"), e))
}

/// The effects in a sound or sound group, in the order they apply.
pub fn effects_in(tree: &InstanceTree, id: InstanceId) -> Vec<(u64, Effect)> {
    let children = tree.children(id).unwrap_or(&[]);
    let mut found: Vec<_> =
        children.iter().filter_map(|c| effect(tree, *c).map(|(p, e)| (p, (c.to_bits(), e)))).collect();
    found.sort_by(|a, b| b.0.total_cmp(&a.0));
    found.into_iter().map(|(_, e)| e).collect()
}

/// The effects a sound is heard through, its groups' last.
pub fn effects_on(tree: &InstanceTree, sound: InstanceId) -> Vec<Effect> {
    let mut found = effects_in(tree, sound);
    for group in crate::sounds::groups_of(tree, sound) {
        found.extend(effects_in(tree, group));
    }
    found.into_iter().map(|(_, e)| e).collect()
}

/// The reverb of a place, heard on top of its sounds.
pub fn ambient(name: &str) -> Option<Effect> {
    // Decay, delay, highs' decay (%), diffusion (%), density (%), cut (Hz), level (dB).
    let (decay, wait, ratio, diffusion, density, cut, wet) = match name {
        "GenericReverb" => (1.5, 18, 83, 100, 100, 14_500, -8.0),
        "PaddedCell" => (0.17, 3, 10, 100, 100, 160, -7.8),
        "Room" => (0.4, 5, 83, 100, 100, 6050, -9.4),
        "Bathroom" => (1.5, 18, 54, 100, 60, 2900, 0.5),
        "LivingRoom" => (0.5, 7, 10, 100, 100, 160, -19.0),
        "StoneRoom" => (2.3, 29, 64, 100, 100, 7800, -8.5),
        "Auditorium" => (4.3, 50, 59, 100, 100, 5850, -11.7),
        "ConcertHall" => (3.9, 49, 70, 100, 100, 5650, -9.8),
        "Cave" => (2.9, 37, 100, 100, 100, 20_000, -11.3),
        "Arena" => (7.2, 50, 33, 100, 100, 4500, -9.6),
        "Hangar" => (10.0, 50, 23, 100, 100, 3400, -7.4),
        "CarpettedHallway" | "CarpetedHallway" => (0.3, 32, 10, 100, 100, 500, -24.0),
        "Hallway" => (1.5, 18, 59, 100, 100, 7800, -5.5),
        "StoneCorridor" => (2.7, 33, 79, 100, 100, 9000, -6.0),
        "Alley" => (1.5, 18, 86, 100, 100, 8300, -9.8),
        "Forest" => (1.5, 250, 54, 79, 100, 760, -12.3),
        "City" => (1.5, 18, 67, 50, 100, 4050, -26.0),
        "Mountains" => (1.5, 400, 21, 27, 100, 1220, -24.0),
        "Quarry" => (1.5, 86, 83, 100, 100, 3400, -5.0),
        "Plain" => (1.5, 279, 50, 21, 100, 1670, -28.0),
        "ParkingLot" => (1.7, 20, 100, 100, 100, 20_000, -19.5),
        "SewerPipe" => (2.8, 35, 14, 80, 60, 3400, 1.2),
        "UnderWater" => (1.5, 18, 10, 100, 100, 500, 7.0),
        _ => return None,
    };
    let part = |percent: i32| percent as f32 / 100.0;
    Some(Effect::Reverb {
        decay,
        ratio: part(ratio),
        density: part(density),
        diffusion: part(diffusion),
        wait: wait as f32 / 1000.0,
        cut: cut as f32,
        dry: -80.0,
        wet,
    })
}

fn gain(db: f32) -> f32 {
    if db <= -80.0 { 0.0 } else { 10f32.powf(db / 20.0) }
}

fn tail(e: &Effect) -> f32 {
    match e {
        Effect::Reverb { decay, wait, .. } => decay + wait,
        Effect::Echo { delay, feedback, .. } if *feedback > 0.0 => {
            (delay * (0.001f32.ln() / feedback.min(0.999).ln() + 1.0)).min(60.0)
        }
        Effect::Echo { delay, .. } => *delay,
        Effect::PitchShift { .. } | Effect::Chorus { .. } | Effect::Flange { .. } => 0.05,
        _ => 0.0,
    }
}

/// The past of a sound, to read from a little later.
#[derive(Default)]
struct Line {
    past: Vec<Frame>,
    at: usize,
}

impl Line {
    fn fit(&mut self, frames: usize) {
        if self.past.len() != frames.max(2) {
            *self = Line { past: vec![[0.0; 2]; frames.max(2)], at: 0 };
        }
    }

    #[inline]
    fn push(&mut self, x: Frame) {
        self.at = if self.at + 1 == self.past.len() { 0 } else { self.at + 1 };
        self.past[self.at] = x;
    }

    /// The frame pushed `ago` pushes before the last.
    #[inline]
    fn back(&self, ago: usize) -> Frame {
        let ago = ago.min(self.past.len() - 1);
        self.past[if ago <= self.at { self.at - ago } else { self.at + self.past.len() - ago }]
    }

    #[inline]
    fn between(&self, ago: f32) -> Frame {
        let whole = ago.max(0.0) as usize;
        let t = ago.max(0.0) - whole as f32;
        let (a, b) = (self.back(whole), self.back(whole + 1));
        [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]
    }
}

#[derive(Clone, Copy, Default)]
struct Biquad {
    by: [f32; 5],
    past: [Frame; 2],
}

impl Biquad {
    #[inline]
    fn run(&mut self, x: Frame) -> Frame {
        let [b0, b1, b2, a1, a2] = self.by;
        std::array::from_fn(|c| {
            let y = b0 * x[c] + self.past[0][c];
            self.past[0][c] = b1 * x[c] - a1 * y + self.past[1][c];
            self.past[1][c] = b2 * x[c] - a2 * y;
            y
        })
    }
}

fn biquad(kind: &str, frequency: f32, gain: f32, q: f32, sr: f32) -> [f32; 5] {
    let a = 10f32.powf(gain / 40.0);
    let w0 = TAU * frequency.min(sr * 0.49) / sr;
    let (cw, sw) = (w0.cos(), w0.sin());
    let alpha = sw / (2.0 * q.max(0.01));
    let [b0, b1, b2, a0, a1, a2] = if kind.starts_with("Lowpass") {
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
    };
    [b0 / a0, b1 / a0, b2 / a0, a1 / a0, a2 / a0]
}

fn stages(kind: &str) -> usize {
    kind.strip_suffix("dB")
        .and_then(|k| k.trim_start_matches(|c: char| c.is_alphabetic()).parse::<usize>().ok())
        .map_or(1, |slope| (slope / 12).max(1))
}

const COMBS: [usize; 8] = [1116, 1188, 1277, 1356, 1422, 1491, 1557, 1617];
const PASSES: [usize; 4] = [556, 441, 341, 225];
/// How much later the right side is, so the reverb comes from all around.
const SPREAD: usize = 23;

#[derive(Default)]
struct Loop {
    line: Vec<f32>,
    at: usize,
    keep: f32,
    damp: f32,
    last: f32,
}

impl Loop {
    #[inline]
    fn step(&mut self) {
        self.at = if self.at + 1 == self.line.len() { 0 } else { self.at + 1 };
    }
}

pub struct Reverb {
    effect: Effect,
    rate: u32,
    combs: [Vec<Loop>; 2],
    passes: [Vec<Loop>; 2],
    before: Line,
    cut: Biquad,
    wait: usize,
    level: f32,
    dry: f32,
    wet: f32,
}

impl Reverb {
    pub fn new(effect: &Effect, rate: u32) -> Option<Reverb> {
        matches!(effect, Effect::Reverb { .. }).then(|| Reverb {
            effect: effect.clone(),
            rate,
            combs: Default::default(),
            passes: Default::default(),
            before: Line::default(),
            cut: Biquad::default(),
            wait: 0,
            level: 0.0,
            dry: f32::NAN,
            wet: f32::NAN,
        })
    }

    pub fn become_like(&mut self, other: Reverb) {
        self.set(&other.effect);
    }

    pub fn set_rate(&mut self, rate: u32) {
        if self.rate != rate
            && let Some(fresh) = Reverb::new(&self.effect, rate)
        {
            *self = fresh;
        }
    }

    pub fn tail(&self) -> f32 {
        tail(&self.effect)
    }

    fn set(&mut self, effect: &Effect) {
        if self.effect != *effect {
            self.effect = effect.clone();
            if !self.before.past.is_empty() {
                self.tune();
            }
        }
    }

    fn tune(&mut self) {
        let Effect::Reverb { decay, ratio, density, wait, cut, .. } = self.effect else { return };
        let sr = self.rate as f32;
        let sized = |n: usize| ((n as f32 * sr / 44_100.0) as usize).max(1);
        self.before.fit((sr * 0.45) as usize);
        self.wait = ((wait * sr) as usize).min(self.before.past.len() - 1);
        self.cut.by = biquad("Lowpass", cut, 0.0, FRAC_1_SQRT_2, sr);
        let count = (4.0 + 4.0 * density).round() as usize;
        let turn = (TAU * 5000.0 / sr).min(PI * 0.9).cos();
        let mut power = 0.0;
        for side in 0..2 {
            let (combs, passes) = (&mut self.combs[side], &mut self.passes[side]);
            combs.resize_with(COMBS.len(), Loop::default);
            passes.resize_with(PASSES.len(), Loop::default);
            for (i, comb) in combs.iter_mut().enumerate() {
                let n = sized(COMBS[i] + side * SPREAD);
                comb.line.resize(n, 0.0);
                let once = -3.0 * n as f32 / sr / decay;
                comb.keep = if i < count { 10f32.powf(once) } else { 0.0 };
                let high = 10f32.powf(2.0 * once * (1.0 / ratio.clamp(0.05, 1.0) - 1.0));
                comb.damp = if high >= 0.999 {
                    0.0
                } else {
                    let a = 1.0 - high * turn;
                    let b = 1.0 - high;
                    ((a - (a * a - b * b).max(0.0).sqrt()) / b).clamp(0.0, 0.99)
                };
                if side == 0 && i < count {
                    power += 1.0 / (1.0 - comb.keep * comb.keep);
                }
            }
            for (pass, n) in passes.iter_mut().zip(PASSES) {
                pass.line.resize(sized(n + side * SPREAD), 0.0);
            }
        }
        self.level = 1.0 / power.max(1.0).sqrt();
    }

    pub fn run(&mut self, frames: &mut [Frame]) {
        if self.before.past.is_empty() {
            self.tune();
        }
        let Effect::Reverb { density, diffusion, dry, wet, .. } = self.effect else { return };
        let count = (4.0 + 4.0 * density).round() as usize;
        let (dry, wet, smooth) = (gain(dry), gain(wet) * self.level, smoothing(self.rate as f32));
        if self.dry.is_nan() {
            (self.dry, self.wet) = (dry, wet);
        }
        let through = 0.5 * diffusion;
        for frame in frames {
            self.dry += (dry - self.dry) * smooth;
            self.wet += (wet - self.wet) * smooth;
            self.before.push(*frame);
            let from = self.cut.run(self.before.back(self.wait));
            for side in 0..2 {
                let x = from[side] * 0.7 + from[1 - side] * 0.3;
                let mut sum = 0.0;
                for (i, comb) in self.combs[side].iter_mut().enumerate().take(count) {
                    let out = comb.line[comb.at];
                    comb.last = out + (comb.last - out) * comb.damp;
                    comb.line[comb.at] = x + comb.last * comb.keep;
                    comb.step();
                    sum += if i % 2 == 0 { out } else { -out };
                }
                for pass in &mut self.passes[side] {
                    let back = pass.line[pass.at];
                    let into = sum + back * through;
                    pass.line[pass.at] = into;
                    pass.step();
                    sum = back - into * through;
                }
                frame[side] = frame[side] * self.dry + sum * self.wet;
            }
        }
    }
}

/// How far a level goes to a new one each frame, so it doesn't click.
fn smoothing(sr: f32) -> f32 {
    1.0 - (-1.0 / (0.005 * sr)).exp()
}

/// One effect at work.
struct Unit {
    id: u64,
    effect: Effect,
    rate: u32,
    filters: Vec<Biquad>,
    line: Line,
    reverb: Option<Box<Reverb>>,
    levels: [f32; 3],
    phase: f32,
    tuned: bool,
    started: bool,
}

impl Unit {
    fn new(id: u64, effect: Effect, rate: u32) -> Unit {
        Unit {
            id,
            reverb: Reverb::new(&effect, rate).map(Box::new),
            effect,
            rate,
            filters: Vec::new(),
            line: Line::default(),
            levels: [0.0; 3],
            phase: 0.0,
            tuned: false,
            started: false,
        }
    }

    fn set(&mut self, effect: Effect) {
        if self.effect != effect {
            if let Some(reverb) = &mut self.reverb {
                reverb.set(&effect);
            }
            self.effect = effect;
            self.tuned = false;
        }
    }

    fn tune(&mut self) {
        let sr = self.rate as f32;
        match &self.effect {
            Effect::Equalizer { from, to, .. } => {
                self.filters.resize(12, Biquad::default());
                let by = |kind, f| biquad(kind, f, 0.0, FRAC_1_SQRT_2, sr);
                let kinds = [
                    (0, "Lowpass", *from),
                    (2, "Highpass", *from),
                    (4, "Lowpass", *to),
                    (6, "Highpass", *to),
                    (8, "Lowpass", *to),
                    (10, "Highpass", *to),
                ];
                for (i, kind, f) in kinds {
                    self.filters[i].by = by(kind, f);
                    self.filters[i + 1].by = by(kind, f);
                }
            }
            Effect::Filter { kind, frequency, gain, q } => {
                self.filters.resize(stages(kind), Biquad::default());
                for f in &mut self.filters {
                    f.by = biquad(kind, *frequency, *gain, *q, sr);
                }
            }
            Effect::Echo { .. } => self.line.fit((sr * 5.1) as usize),
            Effect::PitchShift { .. } | Effect::Chorus { .. } | Effect::Flange { .. } => {
                self.line.fit((sr * 0.1) as usize);
            }
            _ => {}
        }
        self.tuned = true;
    }

    /// Moves the levels toward `to`.
    #[inline]
    fn level(&mut self, to: [f32; 3], smooth: f32) -> [f32; 3] {
        for (l, to) in self.levels.iter_mut().zip(to) {
            *l += (to - *l) * smooth;
        }
        self.levels
    }

    fn turn(&mut self, rate: f32) -> f32 {
        self.phase = (self.phase + rate / self.rate as f32).rem_euclid(1.0);
        self.phase
    }

    fn run(&mut self, frames: &mut [Frame], side: &dyn Fn(u64) -> f32) {
        if !self.tuned {
            self.tune();
        }
        let sr = self.rate as f32;
        let smooth = if self.started { smoothing(sr) } else { 1.0 };
        self.started = true;
        match self.effect.clone() {
            Effect::Filter { .. } => {
                for frame in frames {
                    for f in &mut self.filters {
                        *frame = f.run(*frame);
                    }
                }
            }
            Effect::Reverb { .. } => {
                if let Some(reverb) = &mut self.reverb {
                    reverb.run(frames);
                }
            }
            Effect::Equalizer { low, mid, high, .. } => {
                let to = [gain(low), gain(mid), gain(high)];
                for frame in frames {
                    let [gl, gm, gh] = self.level(to, smooth);
                    let f = &mut self.filters;
                    let mut two = |i: usize, x: Frame| {
                        let once = f[i].run(x);
                        f[i + 1].run(once)
                    };
                    let (l, rest) = (two(0, *frame), two(2, *frame));
                    let (m, h) = (two(4, rest), two(6, rest));
                    let (a, b) = (two(8, l), two(10, l));
                    *frame = std::array::from_fn(|c| (a[c] + b[c]) * gl + m[c] * gm + h[c] * gh);
                }
            }
            Effect::Echo { delay, feedback, dry, wet } => {
                let to = [gain(dry), gain(wet), feedback];
                let ago = ((delay * sr) as usize).max(1) - 1;
                for frame in frames {
                    let [gd, gw, fb] = self.level(to, smooth);
                    let back = self.line.back(ago);
                    self.line.push([frame[0] + back[0] * fb, frame[1] + back[1] * fb]);
                    *frame = [frame[0] * gd + back[0] * gw, frame[1] * gd + back[1] * gw];
                }
            }
            Effect::Distortion { level } => {
                let level = level.min(0.99);
                let k = 2.0 * level / (1.0 - level);
                for frame in frames {
                    let [k, ..] = self.level([k, 0.0, 0.0], smooth);
                    *frame = frame.map(|x| (1.0 + k) * x / (1.0 + k * x.abs()));
                }
            }
            Effect::Tremolo { depth, duty, frequency } => {
                let duty = duty.max(0.01);
                for frame in frames {
                    let phase = self.turn(frequency);
                    let [depth, ..] = self.level([depth, 0.0, 0.0], smooth);
                    let on = if phase < duty { (PI * phase / duty).sin() } else { 0.0 };
                    *frame = frame.map(|x| x * (1.0 - depth + depth * on));
                }
            }
            Effect::PitchShift { octave } => {
                let window = 0.05 * sr;
                for frame in frames {
                    self.line.push(*frame);
                    let phase = self.turn((1.0 - octave) / 0.05);
                    let other = (phase + 0.5).fract();
                    let (a, b) = (self.line.between(phase * window), self.line.between(other * window));
                    let (ga, gb) = ((PI * phase).sin(), (PI * other).sin());
                    *frame = [a[0] * ga + b[0] * gb, a[1] * ga + b[1] * gb];
                }
            }
            Effect::Chorus { depth, mix, rate } => self.sway(frames, 0.02, 0.01 * depth, rate, mix, smooth),
            Effect::Flange { depth, mix, rate } => {
                self.sway(frames, 0.02 * depth, 0.02 * depth, rate, mix, smooth);
            }
            Effect::Compressor { threshold, ratio, attack, release, makeup, side: from } => {
                let (up, down) = ((-1.0 / (attack * sr)).exp(), (-1.0 / (release * sr)).exp());
                let (out, from) = (gain(makeup), from.map(side));
                for frame in frames {
                    let loud = from.unwrap_or(frame[0].abs().max(frame[1].abs()));
                    let db = 20.0 * loud.max(1e-6).log10();
                    let over = (db - threshold).max(0.0) * (1.0 - 1.0 / ratio);
                    let k = if over > self.phase { up } else { down };
                    self.phase = over + (self.phase - over) * k;
                    let g = 10f32.powf(-self.phase / 20.0) * out;
                    *frame = frame.map(|x| x * g);
                }
            }
        }
    }

    fn sway(&mut self, frames: &mut [Frame], centre: f32, swing: f32, rate: f32, mix: f32, smooth: f32) {
        let sr = self.rate as f32;
        for frame in frames {
            self.line.push(*frame);
            let turn = (TAU * self.turn(rate)).sin();
            let [centre, swing, mix] = self.level([centre, swing, mix], smooth);
            let late = self.line.between((centre + swing * turn) * sr);
            *frame = std::array::from_fn(|c| frame[c] * (1.0 - mix) + late[c] * mix);
        }
    }
}

/// Effects one after the other.
pub struct Chain(Vec<Unit>);

impl Chain {
    pub fn new(effects: &[(u64, Effect)], rate: u32) -> Chain {
        Chain(effects.iter().map(|(id, e)| Unit::new(*id, e.clone(), rate)).collect())
    }

    /// Takes on the effects of `other`; those it has already carry on.
    pub fn become_like(&mut self, other: Chain) {
        let mut old = std::mem::take(&mut self.0);
        self.0 = other.0;
        for unit in &mut self.0 {
            let same = |u: &Unit| {
                u.id == unit.id && std::mem::discriminant(&u.effect) == std::mem::discriminant(&unit.effect)
            };
            if let Some(i) = old.iter().position(same) {
                let mut was = old.swap_remove(i);
                was.set(unit.effect.clone());
                *unit = was;
            }
        }
    }

    pub fn set_rate(&mut self, rate: u32) {
        for unit in &mut self.0 {
            if unit.rate != rate {
                *unit = Unit::new(unit.id, unit.effect.clone(), rate);
            }
        }
    }

    /// Seconds it goes on after what goes in has stopped.
    pub fn tail(&self) -> f32 {
        self.0.iter().map(|u| tail(&u.effect)).sum()
    }

    /// Whether another sound's loudness changes it.
    pub fn listens(&self) -> bool {
        self.0.iter().any(|u| matches!(u.effect, Effect::Compressor { side: Some(_), .. }))
    }

    pub fn run(&mut self, frames: &mut [Frame], side: &dyn Fn(u64) -> f32) {
        if self.0.is_empty() {
            return;
        }
        // Keeps the maths away from numbers too small to be quick with.
        for frame in frames.iter_mut() {
            *frame = frame.map(|x| x + 1e-15);
        }
        for unit in &mut self.0 {
            unit.run(frames, side);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 48_000;

    fn tone(hz: f32, frames: usize) -> Vec<Frame> {
        (0..frames).map(|i| [(TAU * hz * i as f32 / RATE as f32).sin() * 0.5; 2]).collect()
    }

    fn power(x: &[Frame]) -> f32 {
        x.iter().map(|v| v[0] * v[0]).sum::<f32>() / x.len() as f32
    }

    fn heard(effect: Effect, mut x: Vec<Frame>) -> Vec<Frame> {
        let mut chain = Chain::new(&[(1, effect)], RATE);
        for block in x.chunks_mut(128) {
            chain.run(block, &|_| 0.0);
        }
        x
    }

    fn reverb(decay: f32) -> Effect {
        Effect::Reverb {
            decay,
            ratio: 0.8,
            density: 1.0,
            diffusion: 1.0,
            wait: 0.01,
            cut: 20_000.0,
            dry: -80.0,
            wet: 0.0,
        }
    }

    #[test]
    fn reverb_rings_as_long_as_its_decay() {
        let ring = |decay| {
            let mut x = tone(440.0, 4800);
            x.resize(4 * RATE as usize, [0.0; 2]);
            let y = heard(reverb(decay), x);
            let at = |s: f32| power(&y[(s * RATE as f32) as usize..][..4800]);
            10.0 * (at(0.3) / at(0.3 + decay / 2.0).max(1e-20)).log10()
        };
        for decay in [0.5, 1.5, 3.0] {
            let fell = ring(decay);
            assert!((22.0..42.0).contains(&fell), "{decay}: {fell} dB in half its decay");
        }
    }

    #[test]
    fn equalizer_turns_each_band_down() {
        let eq = |low, mid, high| Effect::Equalizer { low, mid, high, from: 400.0, to: 4000.0 };
        let change = |e: Effect, hz: f32| {
            let y = heard(e, tone(hz, 9600));
            10.0 * (power(&y[4800..]) / power(&tone(hz, 9600)[4800..])).log10()
        };
        for hz in [60.0, 400.0, 1200.0, 4000.0, 9000.0] {
            assert!(change(eq(0.0, 0.0, 0.0), hz).abs() < 0.5, "{hz}: {}", change(eq(0.0, 0.0, 0.0), hz));
        }
        assert!(change(eq(-40.0, 0.0, 0.0), 100.0) < -30.0);
        assert!(change(eq(0.0, -40.0, 0.0), 1200.0) < -20.0);
        assert!(change(eq(0.0, 0.0, -40.0), 9000.0) < -20.0);
        assert!(change(eq(0.0, 0.0, -40.0), 300.0).abs() < 1.0);
    }

    #[test]
    fn echo_comes_back_after_its_delay() {
        let mut x = vec![[0.0; 2]; 9600];
        x[0] = [1.0; 2];
        let y = heard(Effect::Echo { delay: 0.05, feedback: 0.5, dry: 0.0, wet: 0.0 }, x);
        for (at, want) in [(0, 1.0), (2399, 0.0), (2400, 1.0), (4800, 0.5)] {
            assert!((y[at][0] - want).abs() < 1e-6, "{at}: {}", y[at][0]);
        }
    }

    #[test]
    fn pitch_goes_up_an_octave() {
        let y = heard(Effect::PitchShift { octave: 2.0 }, tone(440.0, 48_000));
        let crossings = y[9600..].windows(2).filter(|w| w[0][0] <= 0.0 && w[1][0] > 0.0).count();
        assert!((600..800).contains(&crossings), "{crossings}");
    }

    #[test]
    fn effects_keep_going_when_they_change() {
        let echo = |wet| [(1, Effect::Echo { delay: 0.05, feedback: 0.0, dry: 0.0, wet })];
        let mut chain = Chain::new(&echo(0.0), RATE);
        let mut x = vec![[0.0; 2]; 1200];
        x[0] = [1.0; 2];
        chain.run(&mut x, &|_| 0.0);
        chain.become_like(Chain::new(&echo(-6.0), RATE));
        let mut y = vec![[0.0; 2]; 2400];
        chain.run(&mut y, &|_| 0.0);
        assert!((y[1200][0] - 0.5).abs() < 0.02, "{}", y[1200][0]);
    }

    #[test]
    fn a_compressor_ducks_for_another_sound() {
        let duck = Effect::Compressor {
            threshold: -40.0,
            ratio: 50.0,
            attack: 0.01,
            release: 0.1,
            makeup: 0.0,
            side: Some(7),
        };
        let run = |loud: f32| {
            let mut chain = Chain::new(&[(1, duck.clone())], RATE);
            let mut x = tone(440.0, 9600);
            chain.run(&mut x, &|id| if id == 7 { loud } else { 0.0 });
            power(&x[4800..])
        };
        assert!((run(0.0) - power(&tone(440.0, 9600)[4800..])).abs() < 1e-4);
        assert!(run(0.5) < 0.001);
    }

    #[test]
    fn every_effect_stays_in_range() {
        let all = [
            reverb(1.5),
            Effect::Echo { delay: 0.05, feedback: 0.5, dry: 0.0, wet: 0.0 },
            Effect::Distortion { level: 1.0 },
            Effect::Tremolo { depth: 1.0, duty: 0.5, frequency: 5.0 },
            Effect::Chorus { depth: 0.5, mix: 0.5, rate: 1.0 },
            Effect::Flange { depth: 0.5, mix: 0.5, rate: 1.0 },
            Effect::Filter { kind: "Lowpass24dB".into(), frequency: 500.0, gain: 0.0, q: 0.7 },
        ];
        for e in all {
            let y = heard(e.clone(), tone(440.0, 24_000));
            assert!(y.iter().flatten().all(|v| v.is_finite() && v.abs() <= 2.0), "{e:?}");
            assert!(power(&y) > 0.0, "{e:?}");
        }
    }

    #[test]
    fn a_number_range_is_read_however_it_is_kept() {
        let mut tree = InstanceTree::new();
        let id = tree.workspace();
        let text = "\u{1}playlibre-attribute:NumberRange 1.5 3".to_owned();
        tree.set_extra(id, "PlaybackRegion", Some(PropertyValue::String(text))).unwrap();
        assert_eq!(range(&tree, id, "PlaybackRegion"), Some((1.5, 3.0)));
        assert_eq!(range(&tree, id, "LoopRegion"), None);
    }
}
