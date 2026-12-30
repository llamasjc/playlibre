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

use std::sync::Arc;

use bevy::prelude::*;
use bevy::tasks::{AsyncComputeTaskPool, Task, TaskPool, block_on, poll_once};
use playlibre_instance::{ClassKind, InstanceId, InstanceTree, Property, PropertyValue};

use crate::mixer::{Clip, Group, How, Region, Told, Voice as Mixed};
#[cfg(test)]
use crate::pictures::BUILT_IN;
use crate::sound_effects::Effect;
use crate::speakers::Speakers;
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
    let number = |key: &str| tree.extra_finite(id, key).map(|n| n as f32);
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
        .and_then(|service| tree.extra_finite(service, ROLLOFF_SCALE).map(|n| n as f32))
        .unwrap_or(1.0)
}

/// SoundService's property for how fast inverse roll-off falls.
const ROLLOFF_SCALE: &str = "RolloffScale";

use playlibre_script::names::sound::{self as names, TIME_POSITION};
const SEEK: &str = "playlibre.seek";

fn service_number(tree: &InstanceTree, key: &str) -> Option<f32> {
    let service = tree.service(ClassKind::SoundService)?;
    tree.extra_finite(service, key).map(|n| n as f32)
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

/// The sound groups a sound is in: its `SoundGroup`, the group that sits in,
/// and so on. A sound that only sits inside a group, without naming it,
/// isn't in it.
pub fn groups_of(tree: &InstanceTree, sound: InstanceId) -> Vec<InstanceId> {
    let mut found = Vec::new();
    let mut next = match tree.get_extra(sound, SOUND_GROUP) {
        Ok(Some(PropertyValue::Ref(group))) => group,
        _ => None,
    };
    while let Some(group) = next.filter(|g| found.len() < 8 && is_sound_group(tree, *g)) {
        found.push(group);
        next = tree.parent(group).ok().flatten();
    }
    found
}

fn own_group_volume(tree: &InstanceTree, group: InstanceId) -> f32 {
    tree.extra_finite(group, "Volume").map_or(GROUP_VOLUME, |n| n.clamp(0.0, 10.0) as f32)
}

/// What the sound groups a sound is in do to its volume.
pub fn group_volume(tree: &InstanceTree, sound: InstanceId) -> f32 {
    groups_of(tree, sound).into_iter().map(|g| own_group_volume(tree, g)).product()
}

/// A sound's property naming the sound group it is in.
const SOUND_GROUP: &str = "SoundGroup";
/// A sound group's `Volume` when nothing set it.
const GROUP_VOLUME: f32 = 0.5;

fn is_sound_group(tree: &InstanceTree, id: InstanceId) -> bool {
    tree.class(id) == Ok(ClassKind::Folder)
        && tree.extra_text(id, playlibre_script::names::STAND_IN) == Some(SOUND_GROUP)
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

/// The spot of a sound that fills its part (`VolumetricAudio`) nearest to
/// `listener`.
fn nearest_spot(tree: &InstanceTree, id: InstanceId, listener: Vec3) -> Option<Vec3> {
    let part = tree.parent(id).ok().flatten().filter(|p| tree.class(*p) == Ok(ClassKind::Part))?;
    let at = to_bevy(tree.get_vec3(part, Property::Position)?);
    let half = to_bevy(tree.get_vec3(part, Property::Size)?) / 2.0;
    let turned = playlibre_instance::Rotation::from_orientation(
        tree.get_vec3(part, Property::Orientation).unwrap_or_default(),
    );
    let axis = |x, y, z| to_bevy(turned.apply(playlibre_instance::Vec3::new(x, y, z)));
    let axes = Mat3::from_cols(axis(1.0, 0.0, 0.0), axis(0.0, 1.0, 0.0), axis(0.0, 0.0, 1.0));
    let inside = axes.transpose() * (listener - at);
    Some(at + axes * inside.clamp(-half, half))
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

/// Plays `Sound`s during a game.
pub struct SoundPlugin;

impl Plugin for SoundPlugin {
    fn build(&self, app: &mut App) {
        playlibre_script::SOUNDS_LOAD.store(true, std::sync::atomic::Ordering::Relaxed);
        app.init_non_send::<Playing>()
            .init_resource::<Captions>()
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

static VOLUME: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0x3f80_0000);

pub fn volume() -> f32 {
    f32::from_bits(VOLUME.load(std::sync::atomic::Ordering::Relaxed))
}

pub fn set_volume(volume: f32) {
    let volume = if volume.is_finite() { volume.clamp(0.0, 1.0) } else { 1.0 };
    VOLUME.store(volume.to_bits(), std::sync::atomic::Ordering::Relaxed);
}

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
    name: String,
    told: Arc<Told>,
    how: How,
    effects: Vec<(u64, Effect)>,
    loops: u32,
    heard_at: Option<f32>,
    doppler: f32,
}

/// Where a sound at `at` (in the renderer's space) is heard, from -1 on the
/// left to 1 on the right. Within a stud of the camera it's put closer to
/// the middle, so it doesn't jump from ear to ear.
fn side(ears: Option<&GlobalTransform>, at: Vec3) -> f32 {
    let Some(ears) = ears else { return 0.0 };
    let local = ears.affine().inverse().transform_point3(at);
    if local.is_finite() { local.x / local.length().max(1.0) } else { 0.0 }
}

#[derive(Default)]
struct Playing {
    speakers: Option<Speakers>,
    voices: HashMap<InstanceId, Voice>,
    /// Voices being made away from the frame.
    opening: HashMap<InstanceId, (String, Task<Option<Mixed>>)>,
    waiting: Vec<(playlibre_script::LocalSound, f32)>,
    /// `PlayLocalSound` copies playing.
    copies: Vec<(u64, Arc<Told>)>,
    copied: u64,
    groups: Vec<InstanceId>,
    sent_groups: Vec<Group>,
    ambient: String,
    hushed: bool,
    files: Files,
    /// The file each sound's `TimeLength` was last set from.
    known: HashMap<InstanceId, String>,
    looked: f32,
}

/// Loaded sound files, by name.
#[derive(Default)]
struct Files {
    loaded: HashMap<String, Option<Arc<Clip>>>,
    loading: HashMap<String, Task<Option<Clip>>>,
    unpacked: usize,
    seen: crate::pictures::Seen,
    warned: u32,
}

/// The most bytes of unpacked sound kept, and files loaded at a time before
/// they are played.
const MOST_UNPACKED: usize = if cfg!(any(target_arch = "wasm32", target_os = "android", target_os = "ios")) {
    16 << 20
} else {
    64 << 20
};
const AHEAD: usize = if cfg!(target_arch = "wasm32") { 1 } else { 2 };

fn spawn<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Task<T> {
    AsyncComputeTaskPool::get_or_init(TaskPool::default).spawn(async move { work() })
}

impl Files {
    fn keep_up(&mut self) {
        match self.seen.check() {
            crate::pictures::Forget::All => {
                self.loaded.clear();
                self.loading.clear();
                self.unpacked = 0;
            }
            crate::pictures::Forget::Missing => {
                self.loaded.retain(|_, s| s.is_some());
                // (These may have looked before the file came.)
                self.loading.clear();
            }
            crate::pictures::Forget::Nothing => {}
        }
        let warned = crate::memory_low();
        if self.warned != warned {
            self.warned = warned;
            self.loaded.retain(|_, clip| clip.as_ref().is_none_or(|c| Arc::strong_count(c) > 1));
            self.unpacked = unpacked_in(&self.loaded);
        }
        let Files { loaded, loading, unpacked, .. } = self;
        loading.retain(|name, task| {
            if !task.is_finished() {
                return true;
            }
            let mut clip = block_on(poll_once(task)).flatten();
            match &mut clip {
                Some(clip) => {
                    let size = unpacked_size(clip);
                    if *unpacked + size > MOST_UNPACKED {
                        *unpacked -= make_room(loaded, *unpacked + size - MOST_UNPACKED);
                    }
                    if *unpacked + size > MOST_UNPACKED {
                        clip.samples = None;
                    } else {
                        *unpacked += size;
                    }
                }
                None => warn!("couldn't find the sound {name:?}"),
            }
            loaded.insert(name.clone(), clip.map(Arc::new));
            false
        });
    }

    /// The file `name`; asks for it when it isn't here yet.
    fn get(&mut self, name: &str) -> Option<Option<Arc<Clip>>> {
        if let Some(found) = self.loaded.get(name) {
            return Some(found.clone());
        }
        if !self.loading.contains_key(name) {
            let own = name.to_owned();
            #[cfg(target_arch = "wasm32")]
            let task = AsyncComputeTaskPool::get_or_init(TaskPool::default)
                .spawn(async move { Clip::load_away(bytes_for(&own)?).await });
            #[cfg(not(target_arch = "wasm32"))]
            let task = spawn(move || Clip::load(bytes_for(&own)?));
            self.loading.insert(name.to_owned(), task);
        }
        None
    }
}

fn unpacked_size(clip: &Clip) -> usize {
    clip.samples.as_ref().map_or(0, |s| s.len() * 2)
}

fn unpacked_in(loaded: &HashMap<String, Option<Arc<Clip>>>) -> usize {
    loaded.values().flatten().map(|c| unpacked_size(c)).sum()
}

fn make_room(loaded: &mut HashMap<String, Option<Arc<Clip>>>, wanted: usize) -> usize {
    let mut freed = 0;
    for clip in loaded.values_mut().flatten() {
        if freed >= wanted {
            break;
        }
        if let Some(clip) = Arc::get_mut(clip) {
            freed += unpacked_size(clip);
            clip.samples = None;
        }
    }
    freed
}

/// How one sound should be playing right now.
pub struct SoundState {
    pub name: String,
    pub playing: bool,
    pub looped: bool,
    /// Volume after distance and sound groups.
    pub volume: f32,
    /// Volume before its sound groups.
    pub own: f32,
    pub group: Option<InstanceId>,
    pub speed: f32,
    /// Where it comes from (in the renderer's space), for a sound in a part
    /// or attachment; `None` plays the same in both ears.
    pub position: Option<Vec3>,
    /// What hears it, when that isn't what hears every sound.
    pub ears: Option<GlobalTransform>,
    /// Its own effects, by the instance that makes each.
    pub effects: Vec<(u64, Effect)>,
    pub region: Region,
    pub from: f32,
}

/// The sounds that can be heard: those in the workspace, under players or
/// in the sound service (heard the same everywhere), and those in storage
/// that scripts play.
pub fn audible_sounds(tree: &InstanceTree, listener: Option<Vec3>) -> Vec<(InstanceId, SoundState)> {
    sounds_heard(tree, listener, |_| true)
}

/// The playing sounds, and the stopped ones `keep` asks for.
pub fn sounds_heard(
    tree: &InstanceTree,
    listener: Option<Vec3>,
    keep: impl Fn(InstanceId) -> bool,
) -> Vec<(InstanceId, SoundState)> {
    sounds_from(tree, listener, listener, keep)
}

fn sounds_from(
    tree: &InstanceTree,
    listener: Option<Vec3>,
    camera: Option<Vec3>,
    keep: impl Fn(InstanceId) -> bool,
) -> Vec<(InstanceId, SoundState)> {
    let mut roots = vec![tree.workspace()];
    roots.extend(tree.service(ClassKind::Players));
    roots.extend(tree.service(ClassKind::SoundService));
    let heard = roots.len();
    let stores = [ClassKind::ReplicatedStorage, ClassKind::Lighting];
    roots.extend(stores.into_iter().filter_map(|class| tree.service(class)));
    let scale = rolloff_scale(tree);
    let filling = service_number(tree, "VolumetricAudio") == Some(2.0);
    let mut out = Vec::new();
    for (i, root) in roots.into_iter().enumerate() {
        for id in tree.descendants_of_class(root, ClassKind::Sound) {
            let playing = tree.get_bool(id, Property::Playing) == Some(true);
            if !playing && !keep(id) {
                continue;
            }
            if i >= heard && !matches!(tree.get_extra(id, names::PLAYED), Ok(Some(_))) {
                continue;
            }
            let name = tree.get_string(id, Property::SoundId).unwrap_or_default();
            let mut own = tree.get_number(id, Property::Volume).unwrap_or(0.5).clamp(0.0, 10.0) as f32;
            let mut position = sound_position(tree, id).map(to_bevy);
            if let (Some(_), Some(listener)) = (position, listener) {
                if filling {
                    position = nearest_spot(tree, id, listener).or(position);
                }
                own *= position.map_or(1.0, |at| sound_falloff(tree, id, at.distance(listener), scale));
            }
            let from = tree.extra_finite(id, TIME_POSITION).filter(|n| *n > 0.0).map_or(0.0, |n| n as f32);
            let groups = groups_of(tree, id);
            let regions = tree.extra_bool(id, "PlaybackRegionsEnabled") == Some(true);
            let range = |key| crate::sound_effects::range(tree, id, key).filter(|_| regions);
            out.push((
                id,
                SoundState {
                    name,
                    playing,
                    looped: tree.get_bool(id, Property::Looped) == Some(true),
                    volume: own * groups.iter().map(|g| own_group_volume(tree, *g)).product::<f32>(),
                    own,
                    group: groups.first().copied(),
                    speed: tree.get_number(id, Property::PlaybackSpeed).unwrap_or(1.0).clamp(0.0, 20.0)
                        as f32,
                    position,
                    ears: None,
                    effects: crate::sound_effects::effects_in(tree, id),
                    region: Region { play: range("PlaybackRegion"), repeat: range("LoopRegion") },
                    from,
                },
            ));
        }
    }
    crate::audio::audible_players(tree, camera, &crate::session::local_player_name(), &mut out);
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

/// The names of `PlayLocalSound` copies, apart from every instance's.
const COPY: u64 = 1 << 63;

/// Seconds between looks for sounds whose files aren't loaded.
const LOOK_EVERY: f32 = 0.1;

fn play_sounds(
    mut engine: NonSendMut<EngineState>,
    mut playing: NonSendMut<Playing>,
    camera: Query<&GlobalTransform, (With<Camera3d>, Without<crate::rehearse::Understudy>)>,
    (mut captions, time): (ResMut<Captions>, Res<Time>),
) {
    let playing = &mut *playing;
    let engine = &mut *engine;
    let Some(session) = engine.session.as_mut().map(|s| s.shown_mut()) else {
        captions.lines.clear();
        // Stopped: everything goes quiet.
        if let Some(speakers) = &playing.speakers {
            for (id, _) in playing.voices.drain() {
                speakers.control.stop(id.to_bits());
            }
            for (id, _) in playing.copies.drain(..) {
                speakers.control.stop(id);
            }
            speakers.control.tidy();
        }
        playing.opening.clear();
        playing.waiting.clear();
        playing.known.clear();
        playing.groups.clear();
        return;
    };
    let dt = time.delta_secs();
    playing.files.keep_up();
    playing.looked += dt;
    if playing.looked >= LOOK_EVERY {
        playing.looked = 0.0;
        look_for_files(playing, engine.tree.clone(), session);
    }
    let restarts = session.take_sound_restarts();
    // In the background: everything pauses, and carries on where it was after.
    let quiet = silent();
    if playing.hushed != quiet {
        playing.hushed = quiet;
        if let Some(speakers) = &playing.speakers {
            speakers.control.hush(quiet);
        }
    }
    if quiet {
        // Nobody hears what PlayLocalSound starts now.
        session.take_local_sounds();
        playing.waiting.clear();
        return;
    }
    let camera = camera.iter().next().copied();
    let (ears, speed_of_sound, doppler_scale, sounds) = {
        let tree = engine.tree.borrow();
        let ears = listener(&tree, camera);
        let sounds =
            sounds_from(&tree, ears.map(|t| t.translation()), camera.map(|t| t.translation()), |id| {
                playing.voices.contains_key(&id)
            });
        (ears, sound_speed(&tree), service_number(&tree, "DopplerScale").unwrap_or(1.0), sounds)
    };
    let ears = ears.as_ref();
    let listener = ears.map(|t| t.translation());
    let mut locals = std::mem::take(&mut playing.waiting);
    locals.extend(session.take_local_sounds().into_iter().map(|copy| (copy, 0.0)));
    if sounds.is_empty() && locals.is_empty() && playing.speakers.is_none() {
        return;
    }
    let speakers = playing.speakers.get_or_insert_with(Speakers::open);
    speakers.pass(f64::from(dt));
    let control = &speakers.control;
    control.tidy();
    {
        let tree = engine.tree.borrow();
        let copied = locals.iter().flat_map(|(copy, _)| groups_of(&tree, copy.sound));
        let wanted = sounds.iter().filter_map(|(id, s)| s.group.map(|_| groups_of(&tree, *id))).flatten();
        for group in wanted.chain(copied) {
            if !playing.groups.contains(&group) {
                playing.groups.push(group);
            }
        }
        playing.groups.retain(|g| tree.exists(*g) && is_sound_group(&tree, *g));
        let up = |g: InstanceId| tree.parent(g).ok().flatten().filter(|p| playing.groups.contains(p));
        let depth = |g: InstanceId| std::iter::successors(up(g), |g| up(*g)).take(8).count();
        let mut order: Vec<InstanceId> = playing.groups.clone();
        order.sort_by_cached_key(|g| depth(*g));
        let groups: Vec<Group> = order
            .into_iter()
            .map(|g| Group {
                id: g.to_bits(),
                into: up(g).map_or(0, InstanceId::to_bits),
                volume: own_group_volume(&tree, g),
                effects: crate::sound_effects::effects_in(&tree, g),
            })
            .collect();
        if groups != playing.sent_groups {
            control.groups(&groups);
            playing.sent_groups = groups;
        }
        let ambient = ambient_reverb(&tree);
        if ambient != playing.ambient {
            control.ambient(crate::sound_effects::ambient(&ambient).as_ref());
            playing.ambient = ambient;
        }
    }

    // Copies PlayLocalSound started: each plays once and then goes.
    for (copy, waited) in locals {
        let clip = match playing.files.get(&copy.sound_id) {
            Some(Some(clip)) => clip,
            Some(None) => continue,
            None => {
                if waited < LONGEST_WAIT {
                    playing.waiting.push((copy, waited + dt));
                }
                continue;
            }
        };
        let tree = engine.tree.borrow();
        let id = copy.sound;
        let (mut position, mut volume, mut group, mut effects) = (None, copy.volume, 0, Vec::new());
        if tree.class(id) == Ok(ClassKind::Sound) {
            position = sound_position(&tree, id).map(to_bevy);
            if let (Some(at), Some(listener)) = (position, listener) {
                volume *= sound_falloff(&tree, id, at.distance(listener), rolloff_scale(&tree));
            }
            group = groups_of(&tree, id).first().map_or(0, |g| g.to_bits());
            effects = crate::sound_effects::effects_in(&tree, id);
        }
        let how = How {
            playing: true,
            looped: false,
            volume,
            speed: copy.speed,
            side: position.map(|at| side(ears, at)),
            region: Region::default(),
            group,
            ambient: false,
            rings: false,
        };
        if let Some(voice) = Mixed::new(clip, copy.from, how, &effects, control.rate()) {
            playing.copied += 1;
            let id = COPY | playing.copied;
            playing.copies.push((id, control.start(id, voice)));
        }
    }
    playing.copies.retain(|(id, told)| {
        if told.ended() {
            control.leave(*id);
        }
        !told.ended()
    });

    let live: std::collections::HashSet<InstanceId> = sounds.iter().map(|(id, _)| *id).collect();
    playing.voices.retain(|id, _| {
        let keep = live.contains(id);
        if !keep {
            control.stop(id.to_bits());
        }
        keep
    });
    playing.opening.retain(|id, _| live.contains(id));

    let mut ended = Vec::new();
    let mut looped = Vec::new();
    let mut heard = Vec::new();
    let mut times = Vec::new();
    for (id, mut sound) in sounds {
        let key = id.to_bits();
        let video = sound.name.starts_with(crate::video::SOUND);
        let plain = engine.tree.borrow().class(id) == Ok(ClassKind::Sound);
        let hears = sound.ears.as_ref().or(ears);
        let place = sound.position.map(|at| side(hears, at));
        let captioned = captions.on && sound.playing && sound.volume > 0.05 && !video;
        let mut how = How {
            playing: sound.playing,
            looped: sound.looped,
            volume: sound.own,
            speed: sound.speed,
            side: place,
            region: sound.region,
            group: sound.group.map_or(0, InstanceId::to_bits),
            ambient: plain,
            rings: !plain,
        };
        let sought = plain && {
            let mut tree = engine.tree.borrow_mut();
            let sought = matches!(tree.get_extra(id, SEEK), Ok(Some(_)));
            if sought {
                let _ = tree.set_extra(id, SEEK, None);
            }
            sought
        };
        let other = playing.voices.get(&id).is_some_and(|v| v.name != sound.name);
        if other && plain && !sought && !restarts.contains(&id) {
            sound.from = 0.0;
        }
        let again = sought || other || restarts.contains(&id);
        if again {
            playing.opening.remove(&id);
        }
        if (again || !playing.voices.contains_key(&id)) && (sound.playing || playing.voices.contains_key(&id))
        {
            if sound.name.trim().is_empty() {
                if playing.voices.remove(&id).is_some() {
                    control.stop(key);
                }
                continue;
            }
            let made = match playing.opening.get_mut(&id) {
                Some((name, task)) if *name == sound.name => {
                    if !task.is_finished() {
                        continue;
                    }
                    let made = block_on(poll_once(task)).flatten();
                    playing.opening.remove(&id);
                    made
                }
                _ => match playing.files.get(&sound.name) {
                    Some(Some(clip)) => {
                        let (from, rate) = (f64::from(sound.from), control.rate());
                        if clip.samples.is_none() && from > 0.5 {
                            let effects = sound.effects.clone();
                            let task = spawn(move || Mixed::new(clip, from, how, &effects, rate));
                            playing.opening.insert(id, (sound.name.clone(), task));
                            None
                        } else {
                            Mixed::new(clip, from, how, &sound.effects, rate)
                        }
                    }
                    _ => None,
                },
            };
            let Some(voice) = made else {
                // Not here yet: what played before stops, and it starts once it is.
                if playing.voices.remove(&id).is_some() {
                    control.stop(key);
                }
                continue;
            };
            let voice = Voice {
                name: sound.name.clone(),
                told: control.start(key, voice),
                how,
                effects: sound.effects.clone(),
                loops: 0,
                heard_at: None,
                doppler: 1.0,
            };
            playing.voices.insert(id, voice);
            if captioned && !sound.looped {
                heard.push((id, place));
            }
        }
        let Some(voice) = playing.voices.get_mut(&id) else { continue };
        if captioned && sound.looped {
            heard.push((id, place));
        }
        if plain && let (Some(at), Some(listener)) = (sound.position, listener) {
            let distance = at.distance(listener);
            if let Some(before) = voice.heard_at
                && dt > 0.0
            {
                let target = doppler_target(speed_of_sound, doppler_scale, (distance - before) / dt);
                voice.doppler += (target - voice.doppler) * (dt * 8.0).min(1.0);
            }
            voice.heard_at = Some(distance);
            how.speed *= voice.doppler;
        }
        if voice.effects != sound.effects {
            control.effects(key, &sound.effects);
            voice.effects = sound.effects;
        }
        if voice.how != how {
            control.set(key, how);
            voice.how = how;
        }
        let loops = voice.told.loops();
        while voice.loops < loops {
            voice.loops += 1;
            if plain {
                looped.push((id, voice.name.clone(), voice.loops));
            }
        }
        if voice.told.ended() {
            if sound.playing && !video {
                ended.push(id);
            }
            if plain {
                times.push((id, 0.0, 0.0));
            }
            control.leave(key);
            playing.voices.remove(&id);
        } else if plain {
            times.push((id, voice.told.position(), voice.told.loudness()));
        }
    }
    if !times.is_empty() {
        let mut tree = engine.tree.borrow_mut();
        for (id, at, loud) in times {
            let _ = tree.set_extra_quietly(id, TIME_POSITION, PropertyValue::Number(at));
            let _ = tree.set_extra_quietly(id, "PlaybackLoudness", PropertyValue::Number(f64::from(loud)));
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
        captions.hear(dt, heard);
    }
}

/// Loads the files of the game's sounds before they are played, and says
/// how long each is.
fn look_for_files(
    playing: &mut Playing,
    tree: playlibre_script::SharedTree,
    session: &mut crate::session::PlaySession,
) {
    let mut loaded = Vec::new();
    {
        let mut tree = tree.borrow_mut();
        let players = |tree: &InstanceTree, id| {
            tree.get_str(id, Property::OtherClass).is_some_and(|c| c == "AudioPlayer")
        };
        let mut all = tree.kept_list("sounds", ClassKind::Sound, |_, _| true);
        all.extend(tree.kept_list("audio players", ClassKind::Other, players));
        let here: std::collections::HashSet<InstanceId> = all.iter().copied().collect();
        playing.known.retain(|id, _| here.contains(id));
        for id in all {
            let plain = tree.class(id) == Ok(ClassKind::Sound);
            let name = if plain {
                tree.get_str(id, Property::SoundId).unwrap_or_default().to_owned()
            } else {
                match tree.get_extra(id, "Asset") {
                    Ok(Some(PropertyValue::String(s))) => s,
                    _ => continue,
                }
            };
            if name.trim().is_empty() || playing.known.get(&id) == Some(&name) {
                continue;
            }
            if playing.files.loading.len() >= AHEAD && !playing.files.loaded.contains_key(&name) {
                continue;
            }
            let Some(found) = playing.files.get(&name) else { continue };
            let length = found.map_or(0.0, |clip| clip.length);
            let _ = tree.set_extra(id, "TimeLength", Some(PropertyValue::Number(length)));
            if plain {
                let _ = tree.set_extra(id, names::LOADED, Some(PropertyValue::String(name.clone())));
                loaded.push(id);
            }
            playing.known.insert(id, name);
        }
    }
    for id in loaded {
        session.sound_loaded(id);
    }
}

/// How long a `PlayLocalSound` copy waits for its file.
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
        assert!((side(Some(&camera), Vec3::new(50.0, 0.0, 10.0)) - 1.0).abs() < 1e-5);
        assert!((side(Some(&camera), Vec3::new(-50.0, 0.0, 10.0)) + 1.0).abs() < 1e-5);
        assert!(side(Some(&camera), Vec3::new(0.0, 0.0, -30.0)).abs() < 1e-5);
        // Turned to face +x, the same sound is straight ahead.
        let turned = GlobalTransform::from(
            Transform::from_xyz(0.0, 0.0, 10.0).looking_at(Vec3::new(1.0, 0.0, 10.0), Vec3::Y),
        );
        assert!(side(Some(&turned), Vec3::new(50.0, 0.0, 10.0)).abs() < 1e-5);
        // Close in, it moves toward the middle; no camera, the middle.
        assert!((side(Some(&camera), Vec3::new(0.25, 0.0, 10.0)) - 0.25).abs() < 1e-5);
        assert_eq!(side(None, Vec3::new(5.0, 0.0, 0.0)), 0.0);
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
    fn ambient_reverb_presets() {
        assert!(crate::sound_effects::ambient("NoReverb").is_none());
        assert!(crate::sound_effects::ambient("Cave").is_some());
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
        assert!(side(Some(&ears), Vec3::new(50.0, 1.0, 2.0)).abs() < 1e-4);
    }

    /// A game with a script, played for nobody to hear.
    struct Stage {
        app: App,
        log: Vec<String>,
    }

    impl Stage {
        fn new(source: &str) -> Stage {
            playlibre_script::SOUNDS_LOAD.store(true, std::sync::atomic::Ordering::Relaxed);
            let mut tree = InstanceTree::new();
            let script = tree.create(ClassKind::Script, "Test").unwrap();
            tree.set(script, Property::Source, PropertyValue::String(source.into())).unwrap();
            tree.set_parent(script, Some(tree.workspace())).unwrap();
            let mut engine = EngineState::new(tree);
            engine.session = crate::session::PlaySession::start(engine.tree.clone(), false).ok();
            assert!(engine.session.is_some());
            let mut app = App::new();
            app.init_resource::<Time>().init_resource::<Captions>().insert_non_send(engine);
            app.insert_non_send(Playing { speakers: Some(Speakers::deaf()), ..default() });
            app.add_systems(Update, play_sounds);
            Stage { app, log: Vec::new() }
        }

        fn run(&mut self, seconds: f32) -> &[String] {
            for _ in 0..(seconds * 60.0) as u32 {
                self.app
                    .world_mut()
                    .resource_mut::<Time>()
                    .advance_by(std::time::Duration::from_micros(16_667));
                let mut engine = self.app.world_mut().non_send_mut::<EngineState>();
                let session = engine.session.as_mut().unwrap();
                session.step(1.0 / 60.0, crate::character::CharacterInput::default());
                self.log.extend(session.take_log().into_iter().map(|l| l.text));
                self.app.update();
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            &self.log
        }
    }

    #[test]
    fn a_sound_loads_plays_and_ends() {
        let mut stage = Stage::new(
            r#"
            local sound = Instance.new("Sound")
            sound.SoundId = "playlibre://chime"
            sound.Loaded:Connect(function() print("loaded", sound.IsLoaded, sound.TimeLength > 0.1) end)
            sound.Ended:Connect(function() print("ended", sound.Playing, sound.TimePosition) end)
            print("before", sound.IsLoaded)
            sound.Parent = workspace
            if not sound.IsLoaded then sound.Loaded:Wait() end
            sound:Play()
            task.wait(sound.TimeLength / 2)
            print("half", math.abs(sound.TimePosition - sound.TimeLength / 2) < 0.1)
            sound.PlaybackSpeed = 0
            task.wait(0.1)
            local held = sound.TimePosition
            task.wait(0.2)
            print("held", sound.TimePosition == held, sound.Playing)
            sound.PlaybackSpeed = 4
            "#,
        );
        let log = stage.run(6.0);
        assert_eq!(log, ["before false", "loaded true true", "half true", "held true true", "ended false 0"]);
    }

    #[test]
    fn changing_a_playing_sound_does_not_start_it_again() {
        let mut stage = Stage::new(
            r#"
            local sound = Instance.new("Sound")
            sound.SoundId = "playlibre://chime"
            sound.Looped = true
            sound.PlaybackSpeed = 0.25
            sound.Parent = workspace
            local group = Instance.new("SoundGroup", game:GetService("SoundService"))
            sound.Loaded:Wait()
            sound:Play()
            task.wait(0.3)
            local last, back = sound.TimePosition, 0
            local reverb = Instance.new("ReverbSoundEffect", sound)
            for i = 1, 30 do
                reverb.DecayTime = 0.5 + i / 10
                sound.PlaybackSpeed = 0.25 + i / 1000
                if i == 10 then sound.SoundGroup = group end
                if i == 15 then game:GetService("SoundService").AmbientReverb = Enum.ReverbType.Cave end
                task.wait()
                if sound.TimePosition < last then back += 1 end
                last = sound.TimePosition
            end
            print("back", back, last > 0.1)
            "#,
        );
        assert_eq!(stage.run(2.5), ["back 0 true"]);
    }

    #[test]
    fn play_starts_from_the_time_position_set() {
        let mut stage = Stage::new(
            r#"
            local sound = Instance.new("Sound")
            sound.SoundId = "playlibre://chime"
            sound.PlaybackSpeed = 0.1
            sound.Parent = game:GetService("ReplicatedStorage")
            sound.Loaded:Wait()
            sound.TimePosition = 0.2
            sound:Play()
            task.wait(0.2)
            print("on", sound.TimePosition > 0.2 and sound.TimePosition < 0.3)
            sound:Stop()
            task.wait(0.1)
            print("stopped", sound.TimePosition)
            sound:Play()
            task.wait(0.2)
            print("again", sound.TimePosition > 0 and sound.TimePosition < 0.1)
            "#,
        );
        assert_eq!(stage.run(2.0), ["on true", "stopped 0", "again true"]);
    }

    #[test]
    fn a_missing_file_does_not_hold_scripts_up() {
        let mut stage = Stage::new(
            r#"
            local sound = Instance.new("Sound")
            sound.SoundId = "playlibre://no such sound"
            sound.Parent = workspace
            sound.Loaded:Wait()
            sound:Play()
            print("went on", sound.TimeLength)
            "#,
        );
        assert_eq!(stage.run(1.0), ["went on 0"]);
    }
}
