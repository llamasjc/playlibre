//! Audio players wired to the speakers: an `AudioPlayer` is heard when its
//! wires lead to an `AudioDeviceOutput`, through any effects and faders on
//! the way, or into an `AudioEmitter` that an `AudioListener` wired to the
//! output hears.

use std::collections::HashMap;

use bevy::prelude::{GlobalTransform, Transform, Vec3};
use playlibre_instance::{ClassKind, InstanceId, InstanceTree, Property, PropertyValue};
use playlibre_script::reflection::{default_number, enum_item};

use crate::sound_effects::Effect;
use crate::sounds::SoundState;
use crate::video::text;

const DEEPEST: usize = 32;

fn number(tree: &InstanceTree, class: &str, id: InstanceId, key: &str) -> f32 {
    match tree.get_extra(id, key) {
        Ok(Some(PropertyValue::Number(n))) if n.is_finite() => n as f32,
        Ok(Some(PropertyValue::Bool(b))) => f32::from(u8::from(b)),
        _ => default_number(class, key).unwrap_or(0.0) as f32,
    }
}

fn flag(tree: &InstanceTree, class: &str, id: InstanceId, key: &str) -> bool {
    number(tree, class, id, key) != 0.0
}

fn link(tree: &InstanceTree, id: InstanceId, key: &str) -> Option<InstanceId> {
    let set = tree.get_extra(id, &format!("playlibre.{key}")).ok().flatten();
    match set.or_else(|| tree.get_extra(id, key).ok().flatten()) {
        Some(PropertyValue::Ref(Some(t))) if tree.exists(t) && !tree.is_destroyed(t).unwrap_or(true) => {
            Some(t)
        }
        _ => None,
    }
}

/// A curve kept as "distance:volume;..." (see `SetDistanceAttenuation`).
fn curve(tree: &InstanceTree, id: InstanceId, key: &str) -> Vec<(f32, f32)> {
    let mut points: Vec<(f32, f32)> = text(tree, id, key)
        .split(';')
        .filter_map(|p| {
            let (x, y) = p.split_once(':')?;
            Some((x.trim().parse().ok()?, y.trim().parse().ok()?))
        })
        .collect();
    points.sort_by(|a, b| a.0.total_cmp(&b.0));
    points
}

pub fn curve_at(points: &[(f32, f32)], x: f32, default: impl Fn(f32) -> f32) -> f32 {
    let Some(first) = points.first() else { return default(x) };
    if x <= first.0 {
        return first.1;
    }
    for w in points.windows(2) {
        let ((a, va), (b, vb)) = (w[0], w[1]);
        if x <= b {
            return va + (vb - va) * (x - a) / (b - a).max(1e-6);
        }
    }
    points[points.len() - 1].1
}

fn inverse(d: f32) -> f32 {
    crate::sounds::falloff(d)
}

/// How loud an emitter is `d` studs away.
fn distance_volume(tree: &InstanceTree, emitter: InstanceId, d: f32) -> f32 {
    use playlibre_script::names::sound as names;
    let mode = match number(tree, "AudioEmitter", emitter, "DistanceAttenuationMode") as u32 {
        1 => names::ROLL_OFF_INVERSE_TAPERED,
        2 => names::ROLL_OFF_LINEAR,
        3 => names::ROLL_OFF_LINEAR_SQUARE,
        4 => names::ROLL_OFF_INVERSE,
        _ => return curve_at(&curve(tree, emitter, "playlibre.distance"), d, inverse),
    };
    let (near, far) =
        crate::sound_effects::range(tree, emitter, "DistanceAttenuationBounds").unwrap_or((4.0, 10_000.0));
    crate::sounds::roll_off(d, near, far, mode, 1.0)
}

/// Where an emitter or listener is, and which way it faces.
fn place(tree: &InstanceTree, id: InstanceId, camera: Option<Vec3>) -> Option<(Vec3, Option<Vec3>)> {
    let at = link(tree, id, "PositionInstance").or_else(|| tree.parent(id).ok().flatten())?;
    match tree.class(at).ok()? {
        ClassKind::Camera => camera.map(|c| (c, None)),
        ClassKind::Attachment => crate::movers::attachment_world(tree, at).map(|(p, _)| (to_bevy(p), None)),
        c if c.is_physical() => {
            let pos = tree.get_vec3(at, Property::Position)?;
            let rot = tree.turn(at);
            let look = rot.apply(playlibre_instance::Vec3::new(0.0, 0.0, -1.0));
            Some((to_bevy(pos), Some(to_bevy(look))))
        }
        ClassKind::Model => {
            let part = tree.get_ref(at, Property::PrimaryPart)?;
            tree.get_vec3(part, Property::Position).map(|p| (to_bevy(p), None))
        }
        _ => None,
    }
}

/// Where a listener that isn't at the camera hears from.
fn ears(tree: &InstanceTree, id: InstanceId, camera: Option<Vec3>) -> Option<GlobalTransform> {
    let (at, look) = place(tree, id, camera)?;
    Some(GlobalTransform::from(Transform::from_translation(at).looking_to(look?, Vec3::Y)))
}

fn to_bevy(v: playlibre_instance::Vec3) -> Vec3 {
    Vec3::new(v.x, v.y, v.z)
}

fn angle(facing: Option<Vec3>, from: Vec3, to: Vec3) -> Option<f32> {
    let d = (to - from).try_normalize()?;
    Some(facing?.normalize_or_zero().dot(d).clamp(-1.0, 1.0).acos().to_degrees())
}

/// How much of what goes into `emitter` `listener` hears, from 0 to 1.
pub fn audibility(
    tree: &InstanceTree,
    emitter: InstanceId,
    listener: InstanceId,
    camera: Option<Vec3>,
) -> f32 {
    if text(tree, emitter, "AudioInteractionGroup") != text(tree, listener, "AudioInteractionGroup") {
        return 0.0;
    }
    let (Some((e, e_look)), Some((l, l_look))) =
        (place(tree, emitter, camera), place(tree, listener, camera))
    else {
        return 0.0;
    };
    let d = e.distance(l);
    let mut v = distance_volume(tree, emitter, d)
        * curve_at(&curve(tree, listener, "playlibre.distance"), d, |_| 1.0);
    if let Some(a) = angle(e_look, e, l) {
        v *= curve_at(&curve(tree, emitter, "playlibre.angle"), a, |_| 1.0);
    }
    if let Some(a) = angle(l_look, l, e) {
        v *= curve_at(&curve(tree, listener, "playlibre.angle"), a, |_| 1.0);
    }
    v.clamp(0.0, 1.0)
}

fn effect(tree: &InstanceTree, class: &str, id: InstanceId) -> Option<Effect> {
    let n = |key: &str| number(tree, class, id, key);
    Some(match class {
        "AudioReverb" => Effect::Reverb {
            decay: n("DecayTime").clamp(0.1, 20.0),
            ratio: n("DecayRatio").clamp(0.1, 1.0),
            wait: n("EarlyDelayTime").clamp(0.0, 0.3) + n("LateDelayTime").clamp(0.0, 0.1),
            cut: n("HighCutFrequency").clamp(20.0, 20_000.0),
            density: n("Density").clamp(0.0, 1.0),
            diffusion: n("Diffusion").clamp(0.0, 1.0),
            dry: n("DryLevel").clamp(-80.0, 20.0),
            wet: n("WetLevel").clamp(-80.0, 20.0),
        },
        "AudioEqualizer" => {
            let kept = |key| crate::sound_effects::range(tree, id, key);
            let (from, to) =
                kept("playlibre.mid_range").or_else(|| kept("MidRange")).unwrap_or((400.0, 4000.0));
            let from = from.clamp(20.0, 20_000.0);
            Effect::Equalizer {
                low: n("LowGain").clamp(-80.0, 10.0),
                mid: n("MidGain").clamp(-80.0, 10.0),
                high: n("HighGain").clamp(-80.0, 10.0),
                from,
                to: to.clamp(from, 20_000.0),
            }
        }
        "AudioEcho" => Effect::Echo {
            delay: n("DelayTime").clamp(0.001, 5.0),
            feedback: n("Feedback").clamp(0.0, 1.0),
            dry: n("DryLevel").clamp(-80.0, 10.0),
            wet: n("WetLevel").clamp(-80.0, 10.0),
        },
        "AudioDistortion" => Effect::Distortion { level: n("Level").clamp(0.0, 1.0) },
        "AudioTremolo" => Effect::Tremolo {
            depth: n("Depth").clamp(0.0, 1.0),
            duty: n("Duty").clamp(0.0, 1.0),
            frequency: n("Frequency").clamp(0.0, 20.0),
        },
        "AudioPitchShifter" => Effect::PitchShift { octave: n("Pitch").clamp(0.5, 2.0) },
        "AudioChorus" => Effect::Chorus {
            depth: n("Depth").clamp(0.0, 1.0),
            mix: n("Mix").clamp(0.0, 1.0),
            rate: n("Rate").clamp(0.0, 20.0),
        },
        "AudioFlanger" => Effect::Flange {
            depth: n("Depth").clamp(0.0, 1.0),
            mix: n("Mix").clamp(0.0, 1.0),
            rate: n("Rate").clamp(0.0, 20.0),
        },
        "AudioCompressor" => Effect::Compressor {
            threshold: n("Threshold").clamp(-60.0, 0.0),
            ratio: n("Ratio").clamp(1.0, 50.0),
            attack: n("Attack").clamp(0.0001, 1.0),
            release: n("Release").clamp(0.0001, 5.0),
            makeup: n("MakeupGain").clamp(-30.0, 30.0),
            side: None,
        },
        "AudioLimiter" => Effect::Compressor {
            threshold: n("MaxLevel").clamp(-60.0, 0.0),
            ratio: 50.0,
            attack: 0.001,
            release: n("Release").clamp(0.0001, 5.0),
            makeup: 0.0,
            side: None,
        },
        "AudioFilter" => {
            let kind = enum_item(class, "FilterType", n("FilterType") as u32).unwrap_or("Peak");
            Effect::Filter {
                kind: kind.to_owned(),
                frequency: n("Frequency").clamp(20.0, 20_000.0),
                gain: n("Gain").clamp(-30.0, 30.0),
                q: n("Q").clamp(0.1, 10.0),
            }
        }
        _ => return None,
    })
}

#[derive(Clone)]
struct Path {
    gain: f32,
    effects: Vec<(u64, Effect)>,
    at: Option<Vec3>,
    /// What hears it, when that isn't the camera.
    ears: Option<GlobalTransform>,
}

struct Graph<'a> {
    tree: &'a InstanceTree,
    classes: HashMap<InstanceId, String>,
    wires: HashMap<InstanceId, Vec<InstanceId>>,
    listeners: Vec<InstanceId>,
    camera: Option<Vec3>,
    me: String,
}

impl Graph<'_> {
    fn walk(&self, node: InstanceId, path: Path, depth: usize, best: &mut Option<Path>) {
        if depth > DEEPEST {
            return;
        }
        let tree = self.tree;
        let Some(class) = self.classes.get(&node) else { return };
        let mut path = path;
        match class.as_str() {
            "AudioDeviceOutput" => {
                let heard =
                    link(tree, node, "Player").is_none_or(|p| tree.name(p).is_ok_and(|n| n == self.me));
                if heard && best.as_ref().is_none_or(|b| b.gain < path.gain) {
                    *best = Some(path);
                }
                return;
            }
            "AudioEmitter" => {
                let at = place(tree, node, self.camera).map(|(p, _)| p);
                for &l in &self.listeners {
                    let g = audibility(tree, node, l, self.camera);
                    if g > 0.0 {
                        let next = Path {
                            gain: path.gain * g,
                            effects: path.effects.clone(),
                            at: at.or(path.at),
                            ears: ears(tree, l, self.camera),
                        };
                        self.walk(l, next, depth + 1, best);
                    }
                }
                return;
            }
            "AudioAnalyzer" | "AudioRecorder" | "AudioSpeechToText" => return,
            "AudioFader" => {
                if !flag(tree, class, node, "Bypass") {
                    path.gain *= number(tree, class, node, "Volume").clamp(0.0, 10.0);
                }
            }
            _ if depth > 0 && !flag(tree, class, node, "Bypass") => {
                path.effects.extend(effect(tree, class, node).map(|e| (node.to_bits(), e)))
            }
            _ => {}
        }
        for &next in self.wires.get(&node).into_iter().flatten() {
            self.walk(next, path.clone(), depth + 1, best);
        }
    }
}

/// Each audio player that can be heard, as a sound to play.
pub fn audible_players(
    tree: &InstanceTree,
    camera: Option<Vec3>,
    me: &str,
    out: &mut Vec<(InstanceId, SoundState)>,
) {
    let mut classes = HashMap::new();
    let mut players = Vec::new();
    let mut listeners = Vec::new();
    let mut wire_ids = Vec::new();
    let audio = tree.kept_list("audio", ClassKind::Other, |tree, id| {
        tree.get_str(id, Property::OtherClass).is_some_and(|c| c.starts_with("Audio") || c == "Wire")
    });
    for id in audio {
        let Some(PropertyValue::String(class)) = tree.peek(id, Property::OtherClass) else { continue };
        match class.as_str() {
            "AudioPlayer" => players.push(id),
            "AudioListener" => listeners.push(id),
            "Wire" => wire_ids.push(id),
            _ => {}
        }
        classes.insert(id, class.clone());
    }
    if players.is_empty() {
        return;
    }
    let mut wires: HashMap<InstanceId, Vec<InstanceId>> = HashMap::new();
    for w in wire_ids {
        if let (Some(from), Some(to)) = (link(tree, w, "SourceInstance"), link(tree, w, "TargetInstance")) {
            wires.entry(from).or_default().push(to);
        }
    }
    let graph = Graph { tree, classes, wires, listeners, camera, me: me.to_owned() };
    for id in players {
        let class = "AudioPlayer";
        let playing = match tree.get_extra(id, "playlibre.playing") {
            Ok(Some(PropertyValue::Bool(b))) => b,
            _ => flag(tree, class, id, "AutoPlay"),
        };
        let mut best = None;
        graph.walk(id, Path { gain: 1.0, effects: Vec::new(), at: None, ears: None }, 0, &mut best);
        let Some(path) = best else { continue };
        let volume = number(tree, class, id, "Volume").clamp(0.0, 10.0) * path.gain;
        let from = tree.extra_finite(id, "playlibre.from").filter(|n| *n > 0.0).map_or(0.0, |n| n as f32);
        out.push((
            id,
            SoundState {
                name: text(tree, id, "Asset"),
                playing,
                looped: flag(tree, class, id, "Looping"),
                volume,
                own: volume,
                group: None,
                speed: number(tree, class, id, "PlaybackSpeed").clamp(0.0, 20.0),
                position: path.at,
                ears: path.ears,
                effects: path.effects,
                region: crate::mixer::Region {
                    play: crate::sound_effects::range(tree, id, "PlaybackRegion"),
                    repeat: crate::sound_effects::range(tree, id, "LoopRegion"),
                },
                from,
            },
        ));
    }
}

/// Whether `id` is an audio player (rather than a sound).
pub fn is_player(tree: &InstanceTree, id: InstanceId) -> bool {
    tree.get_str(id, Property::OtherClass) == Some("AudioPlayer")
}
