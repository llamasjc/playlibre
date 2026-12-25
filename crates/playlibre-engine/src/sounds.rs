//! Sounds: playing `Sound` instances while a game runs.
//!
//! A sound name is a WAV or OGG file, looked for in the same folders as
//! pictures (see [`crate::pictures::set_folders`]). Names starting with
//! `playlibre://` are sounds made by PlayLibre itself: `coin`, `jump`, `boom`,
//! `click`, `splash`, `chime` and `hum` (which loops smoothly); game sounds
//! in four sets, `wood/`, `glass/`, `retro/` and `digital/`, each with
//! [`EVENTS`] (`move`, `capture`, `check` and so on); `table/` sounds
//! (`drop`, `bad`, `win`, `lose`) and `cards/` sounds (`click`, `slide`,
//! `win`, `lose`). All are made here, as sound waves; older names some
//! games used are kept (see [`renamed`]).
//!
//! A sound inside a part or an attachment comes from that spot: it sounds
//! quieter the further the camera is from it, as its `RollOffMode`,
//! `RollOffMinDistance` and `RollOffMaxDistance` say (see [`roll_off`]),
//! and louder in the ear on its side. Sounds anywhere else play at their
//! own volume, the same in both ears.

use std::collections::HashMap;
use std::f32::consts::TAU;

use bevy::audio::{
    AudioPlayer, AudioSink, AudioSinkPlayback, AudioSource, PlaybackMode, PlaybackSettings, SpatialAudioSink,
    SpatialListener, SpatialScale, Volume,
};
use bevy::prelude::*;
use playlibre_instance::{ClassKind, InstanceId, InstanceTree, Property, PropertyValue};

#[cfg(test)]
use crate::pictures::BUILT_IN;
use crate::view::{EngineState, to_bevy};

/// Built-in sounds that aren't in a set, by name after [`BUILT_IN`](crate::pictures::BUILT_IN).
pub const SOUNDS: &[&str] = &[
    "coin",
    "jump",
    "boom",
    "click",
    "splash",
    "chime",
    "hum",
    "wood/social",
    "table/drop",
    "table/bad",
    "table/win",
    "table/lose",
    "cards/click",
    "cards/slide",
    "cards/win",
    "cards/lose",
];

/// The game sound sets: each has every one of [`EVENTS`].
pub const SETS: &[&str] = &["wood", "glass", "retro", "digital"];

/// What happens in a game that a set has a sound for.
pub const EVENTS: &[&str] = &[
    "move",
    "capture",
    "check",
    "notify",
    "victory",
    "defeat",
    "draw",
    "lowtime",
    "confirm",
    "challenge",
    "message",
];

/// The sound an older name stands for. Games once used sound files from
/// other projects under these names; they're made here now.
pub fn renamed(name: &str) -> Option<String> {
    if let Some(rest) = name.strip_prefix("lichess/") {
        let (set, event) = rest.split_once('/')?;
        let ours = match set {
            "sfx" => "wood",
            "piano" => "glass",
            "nes" => "retro",
            "futuristic" => "digital",
            _ => return None,
        };
        return Some(format!("{ours}/{event}"));
    }
    if let Some(event) = name.strip_prefix("lidraughts/") {
        return Some(format!("glass/{event}"));
    }
    let new = match name {
        "four-in-a-row/slide" => "table/drop",
        "four-in-a-row/bad" => "table/bad",
        "four-in-a-row/bonus" => "table/win",
        "four-in-a-row/reverse" => "table/lose",
        "aisleriot/click" => "cards/click",
        "aisleriot/slide" => "cards/slide",
        "aisleriot/victory" => "cards/win",
        "aisleriot/splat" => "cards/lose",
        _ => return None,
    };
    Some(new.to_owned())
}

/// Samples per second of the built-in sounds.
const RATE: u32 = 22_050;

/// Within this many studs a sound in a part plays at its full volume,
/// unless it says otherwise (`RollOffMinDistance`).
const NEAR: f32 = 10.0;

/// Past this many studs a sound in a part can't be heard, unless it says
/// otherwise (`RollOffMaxDistance`).
pub const HEARING_DISTANCE: f32 = 10_000.0;

/// The file a sound name means, if it can be found.
pub fn bytes_for(name: &str) -> Option<Vec<u8>> {
    let name = name.trim();
    if let Some(video) = name.strip_prefix(crate::video::SOUND) {
        return crate::video::sound_bytes(video);
    }
    if let Some(built_in) = playlibre_instance::animation::built_in_name(name) {
        let name = renamed(built_in).unwrap_or_else(|| built_in.to_owned());
        return synth(&name).map(|samples| wav(&samples));
    }
    crate::pictures::bytes_for_kind(name, &["ogg", "wav", "mp3"])
}

/// How loud a sound in a part is, from 0 to 1, `distance` studs away,
/// when it doesn't say how it falls off: as the public API docs' defaults
/// (inverse, full within 10 studs, silent past 10,000).
pub fn falloff(distance: f32) -> f32 {
    roll_off(distance, NEAR, HEARING_DISTANCE, playlibre_script::names::sound::ROLL_OFF_INVERSE, 1.0)
}

/// How loud a sound is `distance` studs away when it says how it falls
/// off: full within `near`, silent past `far`, and in between:
///
/// - Inverse: `near / distance`; with a `scale` (SoundService's
///   `RolloffScale`) other than 1, `near / (near + scale * (distance - near))`,
///   so 2 falls off twice as fast and 0 not at all.
/// - Linear: a straight line from full at `near` to nothing at `far`.
/// - LinearSquare: that line squared.
/// - InverseTapered: whichever of Inverse and LinearSquare is quieter, so it
///   falls off as one over the distance close by and tapers to nothing at `far`.
pub fn roll_off(distance: f32, near: f32, far: f32, mode: u32, scale: f32) -> f32 {
    use playlibre_script::names::sound as names;
    let near = near.max(0.0);
    let far = far.max(near);
    if !distance.is_finite() || distance >= far {
        return 0.0;
    }
    if distance <= near {
        return 1.0;
    }
    let inverse =
        if near <= 0.0 { 0.0 } else { (near / (near + scale.max(0.0) * (distance - near))).min(1.0) };
    let line = (far - distance) / (far - near);
    match mode {
        names::ROLL_OFF_LINEAR => line,
        names::ROLL_OFF_LINEAR_SQUARE => line * line,
        names::ROLL_OFF_INVERSE_TAPERED => inverse.min(line * line),
        _ => inverse,
    }
}

/// How loud the sound `id` (in a part or attachment) is `distance` studs
/// away, as its roll-off properties say (the docs' defaults where unset).
fn sound_falloff(tree: &InstanceTree, id: InstanceId, distance: f32, scale: f32) -> f32 {
    use playlibre_script::names::sound as names;
    let number = |key: &str| match tree.get_extra(id, key) {
        Ok(Some(PropertyValue::Number(n))) if n.is_finite() => Some(n as f32),
        _ => None,
    };
    roll_off(
        distance,
        number(names::ROLL_OFF_MIN_DISTANCE).unwrap_or(NEAR),
        number(names::ROLL_OFF_MAX_DISTANCE).unwrap_or(HEARING_DISTANCE),
        number(names::ROLL_OFF_MODE).map_or(names::ROLL_OFF_INVERSE, |m| m as u32),
        scale,
    )
}

/// SoundService's `RolloffScale` (from the game file or a script), or 1.
fn rolloff_scale(tree: &InstanceTree) -> f32 {
    tree.service(ClassKind::SoundService)
        .and_then(|service| match tree.get_extra(service, ROLLOFF_SCALE) {
            Ok(Some(PropertyValue::Number(n))) if n.is_finite() => Some(n as f32),
            _ => None,
        })
        .unwrap_or(1.0)
}

/// SoundService's property for how fast inverse roll-off falls.
const ROLLOFF_SCALE: &str = "RolloffScale";

const TIME_POSITION: &str = "TimePosition";
const SEEK: &str = "playlibre.seek";

fn service_number(tree: &InstanceTree, key: &str) -> Option<f32> {
    let service = tree.service(ClassKind::SoundService)?;
    match tree.get_extra(service, key) {
        Ok(Some(PropertyValue::Number(n))) if n.is_finite() => Some(n as f32),
        _ => None,
    }
}

fn ambient_reverb(tree: &InstanceTree) -> String {
    let Some(service) = tree.service(ClassKind::SoundService) else { return String::new() };
    match tree.get_extra(service, "AmbientReverb") {
        Ok(Some(PropertyValue::Number(n))) if n >= 0.0 => {
            playlibre_script::reflection::enum_item("SoundService", "AmbientReverb", n as u32)
                .unwrap_or_default()
                .to_owned()
        }
        Ok(Some(PropertyValue::String(s))) => s.rsplit('.').next().unwrap_or_default().to_owned(),
        _ => String::new(),
    }
}

/// Speed of sound in studs per second.
fn sound_speed(tree: &InstanceTree) -> f32 {
    343.0 * service_number(tree, "DistanceFactor").unwrap_or(3.33).max(0.01)
}

fn doppler_target(speed_of_sound: f32, scale: f32, receding: f32) -> f32 {
    if scale <= 0.0 || !receding.is_finite() || receding.abs() > speed_of_sound * 0.9 {
        return 1.0;
    }
    (speed_of_sound / (speed_of_sound + receding * scale)).clamp(0.5, 2.0)
}

/// Where sounds are heard from: the camera, or what `SoundService:SetListener` set.
fn listener(tree: &InstanceTree, camera: Option<GlobalTransform>) -> Option<GlobalTransform> {
    let Some(service) = tree.service(ClassKind::SoundService) else { return camera };
    let Ok(Some(PropertyValue::String(kind))) = tree.get_extra(service, "playlibre.listener") else {
        return camera;
    };
    let vec = |key: &str| match tree.get_extra(service, key) {
        Ok(Some(PropertyValue::Vec3(v))) if v.x.is_finite() && v.y.is_finite() && v.z.is_finite() => {
            Some(to_bevy(v))
        }
        _ => None,
    };
    let object = match tree.get_extra(service, "playlibre.listenerObject") {
        Ok(Some(PropertyValue::Ref(Some(id)))) if tree.exists(id) => Some(id),
        _ => None,
    };
    let placed = |object: InstanceId| -> Option<(Vec3, Quat)> {
        let class = tree.class(object).ok()?;
        if class == ClassKind::Camera {
            return camera.map(|c| (c.translation(), c.rotation()));
        }
        let at = if class == ClassKind::Attachment {
            crate::movers::attachment_world(tree, object)?.0
        } else if class == ClassKind::Model {
            tree.get_vec3(tree.get_ref(object, Property::PrimaryPart)?, Property::Position)?
        } else {
            tree.get_vec3(object, Property::Position)?
        };
        let rot = playlibre_instance::Rotation::from_orientation(
            tree.get_vec3(object, Property::Orientation).unwrap_or_default(),
        );
        let look = to_bevy(rot.apply(playlibre_instance::Vec3::new(0.0, 0.0, -1.0)));
        let up = to_bevy(rot.apply(playlibre_instance::Vec3::new(0.0, 1.0, 0.0)));
        let turn = Transform::IDENTITY.looking_to(look, up).rotation;
        Some((to_bevy(at), turn))
    };
    let turn = camera.map_or(Quat::IDENTITY, |c| c.rotation());
    let found = match kind.as_str() {
        "CFrame" => vec("playlibre.listenerAt").map(|at| {
            let look = vec("playlibre.listenerLook").unwrap_or(Vec3::NEG_Z);
            let up = vec("playlibre.listenerUp").unwrap_or(Vec3::Y);
            (at, Transform::IDENTITY.looking_to(look, up).rotation)
        }),
        "ObjectPosition" => object.and_then(placed).map(|(at, _)| (at, turn)),
        "ObjectCFrame" => object.and_then(placed),
        _ => None,
    };
    match found {
        Some((at, turn)) if at.is_finite() => {
            Some(GlobalTransform::from(Transform::from_translation(at).with_rotation(turn)))
        }
        _ => camera,
    }
}

/// What the sound groups a sound is in do to its volume: its `SoundGroup`'s
/// `Volume`, times that of each sound group that group sits in. A sound
/// that only sits inside a group, without naming it, isn't in it.
pub fn group_volume(tree: &InstanceTree, sound: InstanceId) -> f32 {
    let Ok(Some(PropertyValue::Ref(Some(mut group)))) = tree.get_extra(sound, SOUND_GROUP) else {
        return 1.0;
    };
    let mut volume = 1.0;
    // A few groups deep at most (and no going round in circles).
    for _ in 0..8 {
        if !is_sound_group(tree, group) {
            break;
        }
        let own = match tree.get_extra(group, "Volume") {
            Ok(Some(PropertyValue::Number(n))) if n.is_finite() => n.clamp(0.0, 10.0) as f32,
            _ => GROUP_VOLUME,
        };
        volume *= own;
        match tree.parent(group) {
            Ok(Some(parent)) => group = parent,
            _ => break,
        }
    }
    volume
}

/// A sound's property naming the sound group it is in.
const SOUND_GROUP: &str = "SoundGroup";
/// A sound group's `Volume` when nothing set it.
const GROUP_VOLUME: f32 = 0.5;

fn is_sound_group(tree: &InstanceTree, id: InstanceId) -> bool {
    tree.class(id) == Ok(ClassKind::Folder)
        && matches!(
            tree.get_extra(id, playlibre_script::names::STAND_IN),
            Ok(Some(PropertyValue::String(class))) if class == SOUND_GROUP
        )
}

/// Where a sound comes from, if it comes from somewhere: the part it's in,
/// or the attachment it's in.
fn sound_position(tree: &InstanceTree, id: InstanceId) -> Option<playlibre_instance::Vec3> {
    let parent = tree.parent(id).ok().flatten()?;
    match tree.class(parent).ok()? {
        ClassKind::Attachment => crate::movers::attachment_world(tree, parent).map(|(at, _)| at),
        c if c.is_physical() => tree.get_vec3(parent, Property::Position),
        _ => None,
    }
}

/// A small, repeatable noise source.
struct Noise(u32);

impl Noise {
    fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        (self.0 as f32 / u32::MAX as f32) * 2.0 - 1.0
    }
}

/// The samples of a built-in sound, from -1 to 1.
pub fn synth(name: &str) -> Option<Vec<f32>> {
    let rate = RATE as f32;
    let len = |seconds: f32| (seconds * rate) as usize;
    let t = |i: usize| i as f32 / rate;
    let mut noise = Noise(0x9e37_79b9);
    let samples: Vec<f32> = match name {
        // Two bright notes, the second ringing out.
        "coin" => (0..len(0.4))
            .map(|i| {
                let t = t(i);
                let (freq, start) = if t < 0.07 { (988.0, 0.0) } else { (1319.0, 0.07) };
                let tone = (TAU * freq * t).sin().signum() * 0.35 + (TAU * freq * t).sin() * 0.25;
                tone * (-(t - start) * 9.0).exp()
            })
            .collect(),
        // A soft, short lift.
        "jump" => {
            let mut phase = 0.0f32;
            let mut soft = 0.0f32;
            (0..len(0.12))
                .map(|i| {
                    let t = t(i);
                    phase += TAU * (300.0 + 1100.0 * t) / rate;
                    soft += (noise.next() - soft) * 0.08;
                    let tone = phase.sin() + 0.15 * (2.0 * phase).sin();
                    (tone * 0.28 + soft * 0.25) * (t * 250.0).min(1.0) * (-t * 30.0).exp()
                })
                .collect()
        }
        // A rumble that dies away.
        "boom" => {
            let mut low = 0.0f32;
            (0..len(1.2))
                .map(|i| {
                    let t = t(i);
                    low += (noise.next() - low) * 0.04;
                    let thump = (TAU * 48.0 * t).sin() * (-t * 5.0).exp();
                    ((low * 5.0 + thump * 0.6) * (-t * 3.0).exp()).clamp(-0.9, 0.9)
                })
                .collect()
        }
        // A very short tick.
        "click" => (0..len(0.03))
            .map(|i| {
                let t = t(i);
                ((TAU * 1800.0 * t).sin() * 0.5 + noise.next() * 0.2) * (-t * 160.0).exp()
            })
            .collect(),
        // Hissing water that swells and fades.
        "splash" => {
            let mut soft = 0.0f32;
            (0..len(0.7))
                .map(|i| {
                    let t = t(i);
                    soft += (noise.next() - soft) * 0.3;
                    soft * 0.9 * (t * 40.0).min(1.0) * (-t * 5.0).exp()
                })
                .collect()
        }
        // A bell: a note and its overtones, each fading at its own pace.
        "chime" => (0..len(1.5))
            .map(|i| {
                let t = t(i);
                [(1.0, 0.4, 3.0), (2.0, 0.2, 5.0), (3.01, 0.1, 8.0)]
                    .iter()
                    .map(|(n, amp, decay)| (TAU * 880.0 * n * t).sin() * amp * (-t * decay).exp())
                    .sum()
            })
            .collect(),
        // One second of a soft low chord; every note fits a whole number of
        // times, so it loops without a click.
        "hum" => (0..len(1.0))
            .map(|i| {
                let t = t(i);
                (TAU * 110.0 * t).sin() * 0.25
                    + (TAU * 165.0 * t).sin() * 0.15
                    + (TAU * 220.0 * t).sin() * 0.08
            })
            .collect(),
        // Wood's other events: the bell for an ending, the pluck for people.
        "wood/victory" | "wood/defeat" | "wood/draw" => return synth("wood/notify"),
        "wood/challenge" | "wood/message" => return synth("wood/social"),
        "wood/check" => (0..len(0.6)).map(|i| bell(t(i), 988.0, 0.0) + bell(t(i), 1319.0, 0.1)).collect(),
        // Table games.
        "table/drop" => (0..len(0.3))
            .map(|i| {
                let t = t(i);
                knock(t, 180.0, 0.0, &mut noise)
                    + knock(t, 150.0, 0.07, &mut noise) * 0.5
                    + knock(t, 130.0, 0.12, &mut noise) * 0.3
            })
            .collect(),
        "table/bad" => (0..len(0.28))
            .map(|i| {
                let t = t(i);
                (TAU * 110.0 * t).sin().signum() * 0.25 * (1.0 - t / 0.28) + (TAU * 117.0 * t).sin() * 0.15
            })
            .collect(),
        "table/win" => return synth("glass/victory"),
        "table/lose" => return synth("glass/defeat"),
        "cards/click" => (0..len(0.06)).map(|i| knock(t(i), 900.0, 0.0, &mut noise) * 0.8).collect(),
        "cards/slide" => {
            let mut soft = 0.0f32;
            (0..len(0.2))
                .map(|i| {
                    let t = t(i);
                    soft += (noise.next() - soft) * 0.5;
                    soft * 0.6 * (t * 60.0).min(1.0) * (1.0 - t / 0.2)
                })
                .collect()
        }
        "cards/win" => return synth("digital/victory"),
        "cards/lose" => return synth("digital/defeat"),
        "wood/move" => (0..len(0.1)).map(|i| knock(t(i), 240.0, 0.0, &mut noise)).collect(),
        "wood/capture" => (0..len(0.16))
            .map(|i| {
                let t = t(i);
                knock(t, 300.0, 0.0, &mut noise) * 0.9 + knock(t, 190.0, 0.022, &mut noise) * 0.8
            })
            .collect(),
        // A soft two-note bell.
        "wood/notify" => (0..len(1.0)).map(|i| bell(t(i), 784.0, 0.0) + bell(t(i), 587.0, 0.17)).collect(),
        // Three quiet beeps.
        "wood/lowtime" => (0..len(0.42))
            .map(|i| {
                let t = t(i);
                let k = (t / 0.14).floor();
                let local = t - k * 0.14;
                if local < 0.05 {
                    (TAU * 988.0 * t).sin() * 0.35 * (1.0 - local / 0.05) * (1.0 - k * 0.25)
                } else {
                    0.0
                }
            })
            .collect(),
        // A small pop.
        "wood/confirm" => {
            let mut phase = 0.0f32;
            (0..len(0.09))
                .map(|i| {
                    let t = t(i);
                    phase += TAU * (520.0 + 4000.0 * t) / rate;
                    phase.sin() * 0.5 * (-t * 45.0).exp()
                })
                .collect()
        }
        // Two plucked notes.
        "wood/social" => (0..len(0.5))
            .map(|i| {
                let t = t(i);
                let pluck = |f: f32, at: f32| {
                    if t < at {
                        0.0
                    } else {
                        let u = t - at;
                        ((TAU * f * u).sin() + 0.4 * (TAU * 2.0 * f * u).sin()) * 0.3 * (-u * 13.0).exp()
                    }
                };
                pluck(1047.0, 0.0) + pluck(1319.0, 0.09)
            })
            .collect(),
        name => {
            let (set, event) = name.split_once('/')?;
            if !["glass", "retro", "digital"].contains(&set) {
                return None;
            }
            let notes = motif(event)?;
            let tail = match set {
                "glass" => 0.8,
                "retro" => 0.03,
                _ => 0.35,
            };
            let end = notes.iter().map(|(_, at, long)| at + long).fold(0.0f32, f32::max) + tail;
            (0..len(end))
                .map(|i| {
                    let t = t(i);
                    notes.iter().map(|&(freq, at, long)| voice(set, freq, t - at, long)).sum::<f32>()
                })
                .collect()
        }
    };
    Some(samples)
}

/// A piece set down on a wooden board: a short thud with a click on top,
/// starting `at` seconds in.
fn knock(t: f32, freq: f32, at: f32, noise: &mut Noise) -> f32 {
    let grit = noise.next();
    if t < at {
        return 0.0;
    }
    let u = t - at;
    let body = (TAU * (freq - 60.0 * u / 0.1) * u).sin() * (-u * 60.0).exp();
    let click = grit * (-u * 900.0).exp();
    body * 0.75 + click * 0.45
}

/// A bell note starting `at` seconds in.
/// Each event's tune: notes as (frequency, when, how long), in seconds.
fn motif(event: &str) -> Option<&'static [(f32, f32, f32)]> {
    Some(match event {
        "move" => &[(880.0, 0.0, 0.08)],
        "capture" => &[(660.0, 0.0, 0.07), (440.0, 0.05, 0.1)],
        "check" => &[(988.0, 0.0, 0.09), (1319.0, 0.1, 0.14)],
        "confirm" => &[(784.0, 0.0, 0.06), (1175.0, 0.05, 0.08)],
        "notify" => &[(784.0, 0.0, 0.2), (587.0, 0.17, 0.3)],
        "message" => &[(1047.0, 0.0, 0.12), (1319.0, 0.09, 0.2)],
        "challenge" => &[(523.0, 0.0, 0.1), (659.0, 0.1, 0.1), (784.0, 0.2, 0.25)],
        "lowtime" => &[(988.0, 0.0, 0.05), (988.0, 0.14, 0.05), (988.0, 0.28, 0.05)],
        "victory" => &[(523.0, 0.0, 0.11), (659.0, 0.11, 0.11), (784.0, 0.22, 0.11), (1047.0, 0.33, 0.45)],
        "defeat" => &[(523.0, 0.0, 0.16), (440.0, 0.16, 0.16), (349.0, 0.32, 0.16), (262.0, 0.48, 0.45)],
        "draw" => &[(587.0, 0.0, 0.18), (587.0, 0.22, 0.3)],
        _ => return None,
    })
}

/// One note of a set's instrument, `u` seconds after it starts.
fn voice(set: &str, freq: f32, u: f32, long: f32) -> f32 {
    if u < 0.0 {
        return 0.0;
    }
    let attack = (u * 400.0).min(1.0);
    match set {
        // A struck glass: the note and a high overtone, ringing out.
        "glass" => {
            ((TAU * freq * u).sin()
                + 0.3 * (TAU * 2.76 * freq * u).sin()
                + 0.08 * (TAU * 5.4 * freq * u).sin())
                * 0.22
                * attack
                * (-u * 4.5).exp()
        }
        // An old game console: a square wave held for the note.
        "retro" => {
            let held = if u < long { 1.0 } else { (1.0 - (u - long) / 0.03).max(0.0) };
            (TAU * freq * u).sin().signum() * 0.16 * held * attack
        }
        // A bright synth: one wave bending another.
        _ => {
            let bend = 1.6 * (-u * 8.0).exp();
            (TAU * freq * u + bend * (TAU * 2.0 * freq * u).sin()).sin() * 0.28 * attack * (-u * 7.0).exp()
        }
    }
}

fn bell(t: f32, freq: f32, at: f32) -> f32 {
    if t < at {
        return 0.0;
    }
    let u = t - at;
    ((TAU * freq * u).sin() + 0.25 * (TAU * 2.76 * freq * u).sin()) * 0.32 * (-u * 5.0).exp()
}

/// A mono 16-bit WAV file of `samples`.
pub fn wav(samples: &[f32]) -> Vec<u8> {
    let data_len = (samples.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + data_len as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // plain samples
    out.extend_from_slice(&1u16.to_le_bytes()); // one channel
    out.extend_from_slice(&RATE.to_le_bytes());
    out.extend_from_slice(&(RATE * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for s in samples {
        out.extend_from_slice(&((s.clamp(-1.0, 1.0) * i16::MAX as f32) as i16).to_le_bytes());
    }
    out
}

/// Plays `Sound`s during a game. Needs Bevy's audio plugin (part of
/// `DefaultPlugins`); without it, it does nothing.
pub struct SoundPlugin;

impl Plugin for SoundPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Playing>()
            .init_resource::<Captions>()
            .add_systems(Startup, add_ears)
            .init_resource::<VideoClocks>()
            .add_systems(
                Update,
                (
                    follow_lifecycle,
                    step_videos.after(crate::view::EngineSet::Sync),
                    play_sounds.after(crate::view::EngineSet::Sync),
                )
                    .chain(),
            );
    }
}

/// The app is in the background (a phone switched to another app, or
/// locked): it makes no sound and doesn't listen.
static SILENT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether the app is in the background, where it is silent.
pub fn silent() -> bool {
    SILENT.load(std::sync::atomic::Ordering::Relaxed)
}

/// Goes silent as the system puts the app in the background, and back as
/// it returns.
fn follow_lifecycle(mut events: MessageReader<bevy::window::AppLifecycle>) {
    use bevy::window::AppLifecycle as L;
    for event in events.read() {
        let quiet = match event {
            L::WillSuspend | L::Suspended => true,
            L::WillResume | L::Running => false,
            L::Idle => continue,
        };
        SILENT.store(quiet, std::sync::atomic::Ordering::Relaxed);
    }
}

/// One sound being played.
struct Voice {
    entity: Entity,
    name: String,
    looped: bool,
    /// Comes from somewhere, so plays louder in the ear on its side.
    placed: bool,
    effects: Vec<crate::sound_effects::Effect>,
    volume: f32,
    speed: f32,
    position: f64,
    loops: u32,
    heard_at: Option<f32>,
    doppler: f32,
}

/// How far apart the ears are. Placed sounds are put in the direction they
/// come from, half this far from the middle of the head, so both ears are
/// within one unit of them and the audio library's own fall-off (which only
/// starts past one unit) never adds to [`roll_off`].
const EAR_GAP: f32 = 1.0;

/// A sound straight ahead is played at 3/4 volume in each ear (and one to
/// the side at full volume in the near ear, half in the far one); this
/// brings straight ahead back to the sound's own volume.
const PLACED_GAIN: f32 = 4.0 / 3.0;

/// The ears placed sounds are heard with: still at the middle of the
/// world, facing ahead; each sound is put around them as it is around the
/// camera (see [`EAR_GAP`]).
#[derive(Component)]
struct Ears;

fn add_ears(mut commands: Commands) {
    commands.spawn((Ears, SpatialListener::new(EAR_GAP), Transform::IDENTITY));
}

/// Where a sound at `at` (in the renderer's space) is put around [`Ears`]:
/// its direction from the camera, as the camera faces, half the ear gap
/// out. Within a stud of the camera it's put closer in, so it moves
/// smoothly to the middle rather than jumping from ear to ear.
fn around_ears(camera: Option<&GlobalTransform>, at: Vec3) -> Vec3 {
    let Some(camera) = camera else { return Vec3::ZERO };
    let local = camera.affine().inverse().transform_point3(at);
    if !local.is_finite() {
        return Vec3::ZERO;
    }
    local / local.length().max(1.0) * (EAR_GAP / 2.0)
}

#[derive(Resource, Default)]
struct Playing {
    voices: HashMap<InstanceId, Voice>,
    /// Loaded sounds by name (`None` when the file couldn't be found).
    loaded: HashMap<String, Option<Handle<AudioSource>>>,
    baking: HashMap<String, bevy::tasks::Task<Option<Vec<u8>>>>,
    waiting: Vec<(playlibre_script::LocalSound, f32)>,
    lengths: HashMap<String, Option<Measured>>,
    measuring: HashMap<String, bevy::tasks::Task<Option<Measured>>>,
    seen: crate::pictures::Seen,
}

#[derive(Clone)]
struct Measured {
    length: f64,
    loudness: std::sync::Arc<[f32]>,
}

impl Measured {
    fn loudness_at(&self, at: f64) -> f32 {
        let i = (at.max(0.0) * f64::from(LOUDNESS_RATE)) as usize;
        self.loudness.get(i).copied().unwrap_or(0.0)
    }
}

const LOUDNESS_RATE: u32 = 30;

/// How one sound should be playing right now.
pub struct SoundState {
    pub name: String,
    pub playing: bool,
    pub looped: bool,
    /// Volume after distance, 0 to 10.
    pub volume: f32,
    pub speed: f32,
    /// Where it comes from (in the renderer's space), for a sound in a part
    /// or attachment; `None` plays the same in both ears.
    pub position: Option<Vec3>,
    pub effects: Vec<crate::sound_effects::Effect>,
    pub from: f32,
}

/// The sounds that can be heard: those in the workspace, under players
/// or in the sound service (heard the same everywhere).
pub fn audible_sounds(tree: &InstanceTree, listener: Option<Vec3>) -> Vec<(InstanceId, SoundState)> {
    sounds_heard(tree, listener, |_| true)
}

/// The playing sounds, and the stopped ones `keep` asks for.
pub fn sounds_heard(
    tree: &InstanceTree,
    listener: Option<Vec3>,
    keep: impl Fn(InstanceId) -> bool,
) -> Vec<(InstanceId, SoundState)> {
    let mut roots = vec![tree.workspace()];
    roots.extend(tree.service(ClassKind::Players));
    roots.extend(tree.service(ClassKind::SoundService));
    let scale = rolloff_scale(tree);
    let ambient = crate::sound_effects::ambient(&ambient_reverb(tree));
    let mut out = Vec::new();
    for root in roots {
        for id in tree.descendants_of_class(root, ClassKind::Sound) {
            let playing = tree.get_bool(id, Property::Playing) == Some(true);
            if !playing && !keep(id) {
                continue;
            }
            let name = tree.get_string(id, Property::SoundId).unwrap_or_default();
            let mut volume = tree.get_number(id, Property::Volume).unwrap_or(0.5).clamp(0.0, 10.0) as f32
                * group_volume(tree, id);
            let position = sound_position(tree, id).map(to_bevy);
            if let (Some(at), Some(listener)) = (position, listener) {
                volume *= sound_falloff(tree, id, at.distance(listener), scale);
            }
            let mut effects = crate::sound_effects::effects_on(tree, id);
            if position.is_some() {
                effects.extend(ambient.iter().cloned());
            }
            let from = match tree.get_extra(id, TIME_POSITION) {
                Ok(Some(PropertyValue::Number(n))) if n.is_finite() && n > 0.0 => n as f32,
                _ => 0.0,
            };
            out.push((
                id,
                SoundState {
                    name,
                    playing,
                    looped: tree.get_bool(id, Property::Looped) == Some(true),
                    volume,
                    speed: tree.get_number(id, Property::PlaybackSpeed).unwrap_or(1.0).clamp(0.05, 20.0)
                        as f32,
                    position,
                    effects,
                    from,
                },
            ));
        }
    }
    crate::audio::audible_players(tree, listener, &crate::session::local_player_name(), &mut out);
    crate::video::sounds(tree, &mut out);
    out
}

#[derive(Resource, Default)]
struct VideoClocks(crate::video::Clocks);

fn step_videos(mut engine: NonSendMut<EngineState>, mut clocks: ResMut<VideoClocks>, time: Res<Time>) {
    let engine = &mut *engine;
    let Some(session) = engine.session.as_mut() else {
        clocks.0 = Default::default();
        return;
    };
    let dt = if silent() { 0.0 } else { f64::from(time.delta_secs()) };
    let (events, restarts) = clocks.0.step(&mut engine.tree.borrow_mut(), dt);
    for id in restarts {
        session.restart_sound(id);
    }
    for (id, event, video) in events {
        session.video_event(id, event.name(), &video);
    }
}

/// A voice's sinks: plain, spatial, and where a spatial one sits.
type VoiceSinks<'a> =
    (Option<&'a mut AudioSink>, Option<&'a mut SpatialAudioSink>, Option<&'a mut Transform>);

fn play_sounds(
    mut engine: NonSendMut<EngineState>,
    mut playing: ResMut<Playing>,
    sources: Option<ResMut<Assets<AudioSource>>>,
    mut sinks: Query<VoiceSinks, Without<Camera3d>>,
    camera: Query<&GlobalTransform, (With<Camera3d>, Without<crate::rehearse::Understudy>)>,
    (mut captions, time): (ResMut<Captions>, Res<Time>),
    mut commands: Commands,
) {
    let Some(mut sources) = sources else { return };
    let playing = &mut *playing;
    let engine = &mut *engine;
    let Some(session) = engine.session.as_mut().map(|s| s.shown_mut()) else {
        captions.lines.clear();
        // Stopped: everything goes quiet.
        for (_, voice) in playing.voices.drain() {
            commands.entity(voice.entity).despawn();
        }
        playing.waiting.clear();
        return;
    };
    // In the background: everything pauses, and carries on where it was after.
    if silent() {
        // Nobody hears what PlayLocalSound starts now.
        session.take_local_sounds();
        playing.waiting.clear();
        for voice in playing.voices.values() {
            if let Ok((plain, placed, _)) = sinks.get_mut(voice.entity) {
                if let Some(sink) = plain {
                    sink.pause();
                }
                if let Some(sink) = placed {
                    sink.pause();
                }
            }
        }
        return;
    }
    match playing.seen.check() {
        crate::pictures::Forget::All => {
            playing.loaded.clear();
            playing.baking.clear();
            playing.lengths.clear();
            playing.measuring.clear();
        }
        crate::pictures::Forget::Missing => {
            playing.loaded.retain(|_, s| s.is_some());
            playing.lengths.retain(|_, l| l.is_some());
            // (These may have looked before the file came.)
            playing.measuring.clear();
        }
        crate::pictures::Forget::Nothing => {}
    }
    let lengths = &mut playing.lengths;
    playing.measuring.retain(|name, task| {
        if !task.is_finished() {
            return true;
        }
        lengths.insert(name.clone(), bevy::tasks::block_on(bevy::tasks::poll_once(task)).flatten());
        false
    });
    // Play and Stop start a sound over.
    for id in session.take_sound_restarts() {
        if let Some(voice) = playing.voices.remove(&id) {
            commands.entity(voice.entity).despawn();
        }
    }
    let dt = time.delta_secs();
    let camera = camera.iter().next().copied();
    let (ears, ambient, speed_of_sound, doppler_scale) = {
        let tree = engine.tree.borrow();
        (
            listener(&tree, camera),
            crate::sound_effects::ambient(&ambient_reverb(&tree)),
            sound_speed(&tree),
            service_number(&tree, "DopplerScale").unwrap_or(1.0),
        )
    };
    let ears = ears.as_ref();
    let listener = ears.map(|t| t.translation());
    // Copies PlayLocalSound started: each plays once and then goes.
    let mut locals = std::mem::take(&mut playing.waiting);
    locals.extend(session.take_local_sounds().into_iter().map(|copy| (copy, 0.0)));
    for (copy, waited) in locals {
        let (position, volume, effects) = {
            let tree = engine.tree.borrow();
            let id = copy.sound;
            if tree.class(id) == Ok(ClassKind::Sound) {
                let position = sound_position(&tree, id).map(to_bevy);
                let mut volume = copy.volume * group_volume(&tree, id);
                if let (Some(at), Some(listener)) = (position, listener) {
                    volume *= sound_falloff(&tree, id, at.distance(listener), rolloff_scale(&tree));
                }
                let mut effects = crate::sound_effects::effects_on(&tree, id);
                if position.is_some() {
                    effects.extend(ambient.iter().cloned());
                }
                (position, volume, effects)
            } else {
                (None, copy.volume, Vec::new())
            }
        };
        let handle = match load(playing, &mut sources, &copy.sound_id, false, &effects) {
            Load::Ready(handle) => handle,
            Load::Wait => {
                if waited < LONGEST_WAIT {
                    playing.waiting.push((copy, waited + dt));
                }
                continue;
            }
            Load::Missing => continue,
        };
        let placed = position.is_some();
        let settings = PlaybackSettings {
            mode: PlaybackMode::Despawn,
            volume: Volume::Linear(if placed { volume * PLACED_GAIN } else { volume }),
            speed: copy.speed,
            spatial: placed,
            spatial_scale: Some(SpatialScale::new(1.0)),
            ..default()
        };
        let mut player = commands.spawn((AudioPlayer(handle), settings));
        if let Some(at) = position {
            player.insert(Transform::from_translation(around_ears(ears, at)));
        }
    }
    let sounds = sounds_heard(&engine.tree.borrow(), listener, |id| playing.voices.contains_key(&id));
    let mut plain_sounds = std::collections::HashSet::new();
    {
        let mut tree = engine.tree.borrow_mut();
        for (id, sound) in &sounds {
            let plain = tree.class(*id) == Ok(ClassKind::Sound);
            if plain {
                plain_sounds.insert(*id);
                if matches!(tree.get_extra(*id, SEEK), Ok(Some(_))) {
                    let _ = tree.set_extra(*id, SEEK, None);
                    if let Some(voice) = playing.voices.remove(id) {
                        commands.entity(voice.entity).despawn();
                    }
                }
            } else if !crate::audio::is_player(&tree, *id) {
                continue;
            }
            if sound.name.trim().is_empty() || sound.name.starts_with(crate::video::SOUND) {
                continue;
            }
            let Some(measured) = playing.lengths.get(&sound.name) else {
                if !playing.measuring.contains_key(&sound.name) {
                    let name = sound.name.clone();
                    let pool = bevy::tasks::AsyncComputeTaskPool::get_or_init(bevy::tasks::TaskPool::default);
                    playing.measuring.insert(sound.name.clone(), pool.spawn(async move { measure(&name) }));
                }
                continue;
            };
            if let Some(measured) = measured
                && matches!(tree.get_extra(*id, "TimeLength"), Ok(None))
            {
                let _ = tree.set_extra(*id, "TimeLength", Some(PropertyValue::Number(measured.length)));
            }
        }
    }

    let live: std::collections::HashSet<InstanceId> = sounds.iter().map(|(id, _)| *id).collect();
    playing.voices.retain(|id, voice| {
        let keep = live.contains(id);
        if !keep {
            commands.entity(voice.entity).despawn();
        }
        keep
    });

    let mut ended = Vec::new();
    let mut looped = Vec::new();
    let mut heard = Vec::new();
    let mut times = Vec::new();
    for (id, mut sound) in sounds {
        let plain = plain_sounds.contains(&id);
        let placed = sound.position.is_some();
        let captioned = captions.on
            && sound.playing
            && sound.volume > 0.05
            && !sound.name.starts_with(crate::video::SOUND);
        let side = sound.position.map(|at| around_ears(ears, at).x / (EAR_GAP / 2.0));
        // A different file or looping now, or moved into or out of a part:
        // start again from scratch.
        if let Some(voice) = playing.voices.get(&id)
            && (voice.name != sound.name
                || voice.looped != sound.looped
                || voice.placed != placed
                || voice.effects != sound.effects)
        {
            if plain && voice.name != sound.name {
                sound.from = 0.0;
                times.push((id, 0.0, 0.0));
            }
            commands.entity(voice.entity).despawn();
            playing.voices.remove(&id);
        }
        let around = sound.position.map_or(Vec3::ZERO, |at| around_ears(ears, at));
        let volume = if placed { sound.volume * PLACED_GAIN } else { sound.volume };
        match playing.voices.get_mut(&id) {
            Some(voice) => {
                let Ok((plain_sink, spatial, transform)) = sinks.get_mut(voice.entity) else { continue };
                let sink: &mut dyn AudioSinkPlayback = match (plain_sink, spatial) {
                    (Some(sink), _) => sink.into_inner(),
                    (None, Some(sink)) => sink.into_inner(),
                    (None, None) => continue,
                };
                if let Some(mut transform) = transform {
                    transform.set_if_neq(Transform::from_translation(around));
                }
                if captioned && sound.looped {
                    heard.push((id, side));
                }
                if voice.volume != volume {
                    voice.volume = volume;
                    sink.set_volume(Volume::Linear(volume));
                }
                let mut speed = sound.speed;
                if let (Some(at), Some(listener)) = (sound.position, listener) {
                    let distance = at.distance(listener);
                    if let Some(before) = voice.heard_at
                        && dt > 0.0
                    {
                        let target = doppler_target(speed_of_sound, doppler_scale, (distance - before) / dt);
                        voice.doppler += (target - voice.doppler) * (dt * 8.0).min(1.0);
                    }
                    voice.heard_at = Some(distance);
                    speed *= voice.doppler;
                }
                if (voice.speed - speed).abs() > 1e-3 {
                    voice.speed = speed;
                    sink.set_speed(speed);
                }
                if sink.empty() {
                    if sound.playing && !sound.looped && !sound.name.starts_with(crate::video::SOUND) {
                        ended.push(id);
                    }
                    if plain {
                        times.push((id, 0.0, 0.0));
                    }
                    commands.entity(voice.entity).despawn();
                    playing.voices.remove(&id);
                    continue;
                } else if sound.playing && sink.is_paused() {
                    sink.play();
                } else if !sound.playing && !sink.is_paused() {
                    sink.pause();
                }
                let measured = playing.lengths.get(&voice.name).and_then(Option::as_ref);
                if sound.playing {
                    voice.position += f64::from(dt * voice.speed);
                    if let Some(m) = measured
                        && m.length > 0.0
                        && voice.position >= m.length
                    {
                        if sound.looped {
                            voice.position %= m.length;
                            voice.loops += 1;
                            looped.push((id, voice.name.clone(), voice.loops));
                        } else {
                            voice.position = m.length;
                        }
                    }
                }
                if plain {
                    let loud = match measured {
                        Some(m) if sound.playing => m.loudness_at(voice.position),
                        _ => 0.0,
                    };
                    times.push((id, voice.position, loud));
                }
            }
            None if sound.playing => {
                let handle = match load(playing, &mut sources, &sound.name, sound.looped, &sound.effects) {
                    Load::Ready(handle) => handle,
                    Load::Wait | Load::Missing => continue,
                };
                if captioned {
                    heard.push((id, side));
                }
                let settings = PlaybackSettings {
                    mode: if sound.looped { PlaybackMode::Loop } else { PlaybackMode::Once },
                    volume: Volume::Linear(volume),
                    speed: sound.speed,
                    spatial: placed,
                    spatial_scale: Some(SpatialScale::new(1.0)),
                    start_position: (sound.from > 0.0)
                        .then(|| std::time::Duration::from_secs_f32(sound.from)),
                    ..default()
                };
                let mut player = commands.spawn((AudioPlayer(handle), settings));
                if placed {
                    player.insert(Transform::from_translation(around));
                }
                let entity = player.id();
                playing.voices.insert(
                    id,
                    Voice {
                        entity,
                        name: sound.name,
                        looped: sound.looped,
                        placed,
                        effects: sound.effects,
                        volume,
                        speed: sound.speed,
                        position: f64::from(sound.from),
                        loops: 0,
                        heard_at: None,
                        doppler: 1.0,
                    },
                );
            }
            None => {}
        }
    }
    if !times.is_empty() {
        let mut tree = engine.tree.borrow_mut();
        for (id, at, loud) in times {
            let _ = tree.set_extra(id, TIME_POSITION, Some(PropertyValue::Number(at)));
            let _ = tree.set_extra(id, "PlaybackLoudness", Some(PropertyValue::Number(f64::from(loud))));
        }
    }
    for id in ended {
        session.sound_ended(id);
    }
    for (id, name, loops) in looped {
        session.sound_looped(id, &name, loops);
    }
    if captions.on || !captions.lines.is_empty() {
        let tree = engine.tree.borrow();
        let heard = heard.into_iter().filter_map(|(id, side)| Some((caption(&tree, id)?, side))).collect();
        captions.hear(time.delta_secs(), heard);
    }
}

/// How long a `PlayLocalSound` copy waits for its effects to be worked in.
const LONGEST_WAIT: f32 = 5.0;

const CAPTION_TIME: f32 = 3.0;
const MOST_CAPTIONS: usize = 4;

/// Sounds as text, for players who can't hear them.
#[derive(Resource, Default)]
pub struct Captions {
    pub on: bool,
    pub lines: Vec<Caption>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Caption {
    pub text: String,
    /// -1 on the left to 1 on the right; `None` for sounds from nowhere.
    pub side: Option<f32>,
    pub age: f32,
}

impl Captions {
    fn hear(&mut self, dt: f32, heard: Vec<(String, Option<f32>)>) {
        for line in &mut self.lines {
            line.age += dt;
        }
        for (text, side) in heard {
            match self.lines.iter_mut().find(|l| l.text == text) {
                Some(line) => {
                    line.age = 0.0;
                    line.side = side;
                }
                None => self.lines.push(Caption { text, side, age: 0.0 }),
            }
        }
        self.lines.retain(|l| l.age < CAPTION_TIME);
        let extra = self.lines.len().saturating_sub(MOST_CAPTIONS);
        self.lines.drain(..extra);
    }
}

/// A sound's caption: its name, or its parent's when it has the class's own.
fn caption(tree: &InstanceTree, id: InstanceId) -> Option<String> {
    let plain = |n: &str| n.trim().is_empty() || matches!(n, "Sound" | "AudioPlayer");
    let mut name = tree.name(id).ok()?;
    if plain(name)
        && let Some(parent) = tree.parent(id).ok().flatten()
        && parent != tree.workspace()
    {
        name = tree.name(parent).ok()?;
    }
    if plain(name) {
        return None;
    }
    Some(words(name))
}

/// `SwordSlash_2` as `Sword slash 2`.
fn words(name: &str) -> String {
    let mut spaced = String::new();
    let mut prev: Option<char> = None;
    for c in name.chars() {
        if c == '_' || c == '-' {
            spaced.push(' ');
        } else {
            if c.is_uppercase() && prev.is_some_and(|p| p.is_lowercase() || p.is_ascii_digit()) {
                spaced.push(' ');
            }
            if c.is_ascii_digit() && prev.is_some_and(char::is_alphabetic) {
                spaced.push(' ');
            }
            spaced.push(c);
        }
        prev = Some(c);
    }
    spaced
        .split_whitespace()
        .enumerate()
        .map(|(i, w)| {
            let caps =
                w.chars().filter(|c| c.is_alphabetic()).all(char::is_uppercase) && w.chars().count() > 1;
            if i == 0 || caps { w.to_owned() } else { w.to_lowercase() }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

enum Load {
    Ready(Handle<AudioSource>),
    Wait,
    Missing,
}

/// The loaded sound `name` (with `effects` worked in, away from the frame).
fn load(
    playing: &mut Playing,
    sources: &mut Assets<AudioSource>,
    name: &str,
    looped: bool,
    effects: &[crate::sound_effects::Effect],
) -> Load {
    let key = if effects.is_empty() { name.to_owned() } else { format!("{name}\n{looped}\n{effects:?}") };
    let found = |h: &Option<Handle<AudioSource>>| h.clone().map_or(Load::Missing, Load::Ready);
    if let Some(handle) = playing.loaded.get(&key) {
        return found(handle);
    }
    let bytes = if effects.is_empty() {
        bytes_for(name)
    } else if let Some(task) = playing.baking.get_mut(&key) {
        if !task.is_finished() {
            return Load::Wait;
        }
        let bytes = bevy::tasks::block_on(bevy::tasks::poll_once(task)).flatten();
        playing.baking.remove(&key);
        bytes
    } else {
        let (name, effects) = (name.to_owned(), effects.to_vec());
        let pool = bevy::tasks::AsyncComputeTaskPool::get_or_init(bevy::tasks::TaskPool::default);
        let task = pool.spawn(async move {
            let bytes = bytes_for(&name)?;
            Some(crate::sound_effects::apply(bytes.clone(), &effects, looped).unwrap_or(bytes))
        });
        playing.baking.insert(key, task);
        return Load::Wait;
    };
    if bytes.is_none() && !name.trim().is_empty() {
        warn!("couldn't find the sound {name:?}");
    }
    let handle = bytes.map(|b| sources.add(AudioSource { bytes: b.into() }));
    let answer = found(&handle);
    playing.loaded.insert(key, handle);
    answer
}

fn measure(name: &str) -> Option<Measured> {
    use bevy::audio::{Decodable, Source};
    let bytes = bytes_for(name)?;
    let source = AudioSource { bytes: bytes.into() };
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let d = source.decoder();
        let channels = d.channels().get() as usize;
        let rate = d.sample_rate().get();
        let known = d.total_duration().map(|t| t.as_secs_f64());
        let window = ((rate / LOUDNESS_RATE).max(1) as usize) * channels;
        let mut loudness = Vec::new();
        let (mut sum, mut n, mut total) = (0.0f64, 0usize, 0usize);
        let rms = |sum: f64, n: usize| ((sum / n as f64).sqrt() * 1414.0).min(1000.0) as f32;
        for x in d {
            sum += f64::from(x * x);
            n += 1;
            total += 1;
            if n == window {
                loudness.push(rms(sum, n));
                sum = 0.0;
                n = 0;
            }
        }
        if n > 0 {
            loudness.push(rms(sum, n));
        }
        let length = known.unwrap_or(total as f64 / (channels as f64 * f64::from(rate)));
        Measured { length, loudness: loudness.into() }
    }))
    .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn captions_read_as_words() {
        assert_eq!(words("SwordSlash_2"), "Sword slash 2");
        assert_eq!(words("BGM-Music"), "BGM music");
        assert_eq!(words("explosion"), "explosion");
        assert_eq!(words("Step3"), "Step 3");
    }

    #[test]
    fn captions_fade_and_merge() {
        let mut c = Captions { on: true, lines: Vec::new() };
        c.hear(0.1, vec![("Boom".into(), Some(1.0)), ("Boom".into(), None), ("Bell".into(), None)]);
        assert_eq!(c.lines.len(), 2);
        assert_eq!(c.lines[0].side, None);
        c.hear(2.0, vec![("Bell".into(), None)]);
        c.hear(1.5, Vec::new());
        assert_eq!(c.lines.iter().map(|l| l.text.as_str()).collect::<Vec<_>>(), ["Bell"]);
        c.hear(0.0, (0..9).map(|i| (i.to_string(), None)).collect());
        assert_eq!(c.lines.len(), MOST_CAPTIONS);
        assert_eq!(c.lines[MOST_CAPTIONS - 1].text, "8");
    }

    #[test]
    fn built_in_sounds_are_wav_files() {
        for name in SOUNDS {
            let bytes = bytes_for(&format!("{BUILT_IN}{name}")).expect("built in");
            assert_eq!(&bytes[0..4], b"RIFF", "{name}");
            assert_eq!(&bytes[8..12], b"WAVE");
            let samples = (bytes.len() - 44) / 2;
            assert!(samples > 500, "{name} is {samples} samples");
            // Not silent, and not clipping everywhere.
            let s = synth(name).unwrap();
            let peak = s.iter().fold(0.0f32, |m, v| m.max(v.abs()));
            assert!(peak > 0.1 && peak <= 1.0, "{name} peaks at {peak}");
        }
        assert!(bytes_for("playlibre://nothing").is_none());
        // The hum loops: its ends meet.
        let hum = synth("hum").unwrap();
        assert!((hum[0] - hum[hum.len() - 1]).abs() < 0.1);
    }

    #[test]
    fn every_set_has_every_event() {
        for set in SETS {
            for event in EVENTS {
                let name = format!("{set}/{event}");
                let s = synth(&name).unwrap_or_else(|| panic!("no {name}"));
                let peak = s.iter().fold(0.0f32, |m, v| m.max(v.abs()));
                assert!(
                    s.len() > 500 && peak > 0.05 && peak <= 1.0,
                    "{name}: {} samples, peak {peak}",
                    s.len()
                );
                assert_eq!(&bytes_for(&format!("{BUILT_IN}{name}")).unwrap()[0..4], b"RIFF", "{name}");
            }
        }
    }

    /// Games saved with the older sound names still make sounds.
    #[test]
    fn older_names_still_sound() {
        for old in [
            "lichess/sfx/move",
            "lichess/piano/victory",
            "lichess/nes/check",
            "lichess/futuristic/capture",
            "lidraughts/move",
            "four-in-a-row/slide",
            "four-in-a-row/bonus",
            "aisleriot/click",
            "aisleriot/splat",
        ] {
            let new = renamed(old).unwrap();
            assert_eq!(
                bytes_for(&format!("{BUILT_IN}{old}")),
                bytes_for(&format!("{BUILT_IN}{new}")),
                "{old}"
            );
            assert!(bytes_for(&format!("{BUILT_IN}{old}")).is_some(), "{old}");
        }
        assert_eq!(renamed("lichess/sfx/move").as_deref(), Some("wood/move"));
        assert!(bytes_for("playlibre://lichess/other/move").is_none());
    }

    #[test]
    fn far_sounds_are_quieter() {
        // The docs' defaults: inverse, full within 10, silent past 10,000.
        assert_eq!(falloff(0.0), 1.0);
        assert_eq!(falloff(NEAR), 1.0);
        assert!((falloff(40.0) - 0.25).abs() < 1e-6);
        assert!((falloff(1000.0) - 0.01).abs() < 1e-6);
        assert!(falloff(9_999.0) > 0.0);
        assert_eq!(falloff(HEARING_DISTANCE), 0.0);
        assert_eq!(falloff(f32::NAN), 0.0);

        use playlibre_script::names::sound as names;
        let (inverse, linear, square, tapered) = (
            names::ROLL_OFF_INVERSE,
            names::ROLL_OFF_LINEAR,
            names::ROLL_OFF_LINEAR_SQUARE,
            names::ROLL_OFF_INVERSE_TAPERED,
        );
        for mode in [inverse, linear, square, tapered] {
            assert_eq!(roll_off(5.0, 10.0, 100.0, mode, 1.0), 1.0, "mode {mode}");
            assert_eq!(roll_off(10.0, 10.0, 100.0, mode, 1.0), 1.0, "mode {mode}");
            assert_eq!(roll_off(100.0, 10.0, 100.0, mode, 1.0), 0.0, "mode {mode}");
            assert_eq!(roll_off(500.0, 10.0, 100.0, mode, 1.0), 0.0, "mode {mode}");
            // Never louder further away.
            let mut last = 1.0;
            for d in 0..=110 {
                let v = roll_off(d as f32, 10.0, 100.0, mode, 1.0);
                assert!(v <= last && (0.0..=1.0).contains(&v), "mode {mode} at {d}: {v}");
                last = v;
            }
        }
        assert!((roll_off(20.0, 10.0, 100.0, inverse, 1.0) - 0.5).abs() < 1e-6);
        assert!((roll_off(55.0, 10.0, 100.0, linear, 1.0) - 0.5).abs() < 1e-6);
        assert!((roll_off(55.0, 10.0, 100.0, square, 1.0) - 0.25).abs() < 1e-6);
        // Tapered: inverse close by, the squared line near the far end.
        assert!((roll_off(20.0, 10.0, 100.0, tapered, 1.0) - 0.5).abs() < 1e-6);
        assert!((roll_off(90.0, 10.0, 100.0, tapered, 1.0) - (1.0f32 / 9.0).powi(2)).abs() < 1e-6);
        // RolloffScale: inverse falls twice as fast at 2, not at all at 0;
        // the line modes don't care.
        assert!((roll_off(20.0, 10.0, 100.0, inverse, 2.0) - 1.0 / 3.0).abs() < 1e-6);
        assert_eq!(roll_off(90.0, 10.0, 100.0, inverse, 0.0), 1.0);
        assert!((roll_off(55.0, 10.0, 100.0, linear, 2.0) - 0.5).abs() < 1e-6);
        // A zero near distance: nothing but right on top of it.
        assert_eq!(roll_off(0.0, 0.0, 100.0, inverse, 1.0), 1.0);
        assert_eq!(roll_off(1.0, 0.0, 100.0, inverse, 1.0), 0.0);
        assert!((roll_off(50.0, 0.0, 100.0, linear, 1.0) - 0.5).abs() < 1e-6);
    }

    #[test]
    fn placed_sounds_sit_on_their_side() {
        // A camera at 0,0,10 looking down -z (the renderer's ahead).
        let camera = GlobalTransform::from(Transform::from_xyz(0.0, 0.0, 10.0));
        let right = around_ears(Some(&camera), Vec3::new(50.0, 0.0, 10.0));
        assert!((right - Vec3::new(EAR_GAP / 2.0, 0.0, 0.0)).length() < 1e-5, "{right}");
        let ahead = around_ears(Some(&camera), Vec3::new(0.0, 0.0, -30.0));
        assert!(ahead.x.abs() < 1e-5 && ahead.z < 0.0, "{ahead}");
        // Turned to face +x, the same sound is straight ahead.
        let turned = GlobalTransform::from(
            Transform::from_xyz(0.0, 0.0, 10.0).looking_at(Vec3::new(1.0, 0.0, 10.0), Vec3::Y),
        );
        let now = around_ears(Some(&turned), Vec3::new(50.0, 0.0, 10.0));
        assert!(now.x.abs() < 1e-5, "{now}");
        // Close in, it moves toward the middle; no camera, the middle.
        let close = around_ears(Some(&camera), Vec3::new(0.25, 0.0, 10.0));
        assert!((close.x - 0.25 * EAR_GAP / 2.0).abs() < 1e-5, "{close}");
        assert_eq!(around_ears(None, Vec3::new(5.0, 0.0, 0.0)), Vec3::ZERO);
        // Both ears are always within one unit of it, so the audio library
        // never makes it quieter on top of the roll-off.
        for p in [right, ahead, now, close] {
            for ear in [-EAR_GAP / 2.0, EAR_GAP / 2.0] {
                assert!(p.distance(Vec3::new(ear, 0.0, 0.0)) <= 1.0 + 1e-5);
            }
        }
    }

    fn sound_service(tree: &mut InstanceTree) -> InstanceId {
        if let Some(service) = tree.service(ClassKind::SoundService) {
            return service;
        }
        let service = tree.create(ClassKind::SoundService, "SoundService").unwrap();
        let root = tree.root();
        tree.set_parent(service, Some(root)).unwrap();
        service
    }

    #[test]
    fn moving_sounds_change_pitch() {
        let c = 343.0 * 3.33;
        assert_eq!(doppler_target(c, 1.0, 0.0), 1.0);
        assert!(doppler_target(c, 1.0, -100.0) > 1.0);
        assert!(doppler_target(c, 1.0, 100.0) < 1.0);
        assert_eq!(doppler_target(c, 0.0, 100.0), 1.0);
        assert_eq!(doppler_target(c, 1.0, 5_000.0), 1.0);
    }

    #[test]
    fn sounds_are_measured() {
        let m = measure(&format!("{BUILT_IN}boom")).expect("measured");
        let samples = synth("boom").unwrap();
        assert!((m.length - samples.len() as f64 / f64::from(RATE)).abs() < 0.01, "{}", m.length);
        assert!(m.loudness.iter().any(|&l| l > 50.0));
        assert!(m.loudness.iter().all(|&l| (0.0..=1000.0).contains(&l)));
        assert_eq!(m.loudness_at(1_000.0), 0.0);
    }

    #[test]
    fn ambient_reverb_presets() {
        assert!(crate::sound_effects::ambient("NoReverb").is_empty());
        assert_eq!(crate::sound_effects::ambient("Cave").len(), 1);
        assert_eq!(crate::sound_effects::ambient("UnderWater").len(), 2);
        let mut tree = InstanceTree::new();
        assert_eq!(ambient_reverb(&tree), "");
        let service = sound_service(&mut tree);
        tree.set_extra(service, "AmbientReverb", Some(PropertyValue::String("Enum.ReverbType.Cave".into())))
            .unwrap();
        assert_eq!(ambient_reverb(&tree), "Cave");
    }

    #[test]
    fn listener_follows_set_listener() {
        let mut tree = InstanceTree::new();
        let camera = GlobalTransform::from(Transform::from_xyz(0.0, 0.0, 10.0));
        assert_eq!(listener(&tree, Some(camera)), Some(camera));
        let service = sound_service(&mut tree);
        let part = tree.create(ClassKind::Part, "Ear").unwrap();
        let at = playlibre_instance::Vec3::new(5.0, 1.0, 2.0);
        tree.set(part, Property::Position, PropertyValue::Vec3(at)).unwrap();
        tree.set_extra(service, "playlibre.listener", Some(PropertyValue::String("ObjectPosition".into())))
            .unwrap();
        tree.set_extra(service, "playlibre.listenerObject", Some(PropertyValue::Ref(Some(part)))).unwrap();
        let ears = listener(&tree, Some(camera)).unwrap();
        assert!((ears.translation() - Vec3::new(5.0, 1.0, 2.0)).length() < 1e-5);
        tree.set_extra(service, "playlibre.listener", Some(PropertyValue::String("CFrame".into()))).unwrap();
        tree.set_extra(service, "playlibre.listenerAt", Some(PropertyValue::Vec3(at))).unwrap();
        tree.set_extra(
            service,
            "playlibre.listenerLook",
            Some(PropertyValue::Vec3(playlibre_instance::Vec3::new(1.0, 0.0, 0.0))),
        )
        .unwrap();
        let ears = listener(&tree, Some(camera)).unwrap();
        let ahead = around_ears(Some(&ears), Vec3::new(50.0, 1.0, 2.0));
        assert!(ahead.x.abs() < 1e-4 && ahead.z < 0.0, "{ahead}");
    }
}
