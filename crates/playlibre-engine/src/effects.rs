//! Visual effects drawn by the renderer: particle emitters, fire, smoke and
//! sparkles. They only exist on screen; the instance tree
//! holds their settings and nothing about each particle.
//!
//! Each emitter's particles are drawn together (see [`crate::sprites`]);
//! a particle's colour, fade and size follow its curves through its life.

use std::collections::HashMap;

use bevy::prelude::*;
use playlibre_instance::{ClassKind, Color3, InstanceId, InstanceTree, Property};

use crate::sprites::{Batch, Colours, Paint, Painter, Shape, pack_colour, pack_frame};
use crate::view::{EngineSet, EngineState};

/// Most particles one emitter keeps alive at once.
const MAX_PARTICLES: usize = 400;

const PUFF: u32 = 64;
const LEAN_PUFF: u32 = 32;

pub struct EffectsPlugin;

impl Plugin for EffectsPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Emitters>()
            .add_plugins((crate::light_shaders::LightShadersPlugin, crate::shadow_hold::ShadowHoldPlugin))
            .add_systems(Update, update_particles.after(EngineSet::Sync));
        crate::sprites::build(app);
        crate::highlights::build(app);
        crate::near_first::build(app);
    }
}

/// Pictures for effects (particles and beams), loaded once and repeating
/// at their edges, let go of when another game's files arrive.
#[derive(Default)]
pub(crate) struct EffectPictures {
    seen: crate::pictures::Seen,
    loads: crate::pictures::Loads<String>,
}

impl EffectPictures {
    pub(crate) fn refresh(&mut self, images: Option<&mut Assets<Image>>) {
        self.loads.forget(self.seen.check());
        if let Some(images) = images {
            self.loads.poll(images, |_, _, _, _| {});
        }
    }

    pub(crate) fn get(&mut self, name: &str) -> crate::pictures::Got {
        use bevy::image::{ImageAddressMode, ImageSampler, ImageSamplerDescriptor};
        let name = name.trim();
        if name.is_empty() {
            return crate::pictures::Got::Missing;
        }
        let key = name.to_owned();
        let owned = key.clone();
        let sampler = ImageSampler::Descriptor(ImageSamplerDescriptor {
            address_mode_u: ImageAddressMode::Repeat,
            address_mode_v: ImageAddressMode::Repeat,
            anisotropy_clamp: crate::pictures::ANISOTROPY,
            ..ImageSamplerDescriptor::linear()
        });
        self.loads.get(&key, async move {
            let (image, ..) =
                crate::pictures::view_picture(owned, sampler, crate::pictures::MAX_SIDE).await?;
            Some((image, 0))
        })
    }
}

fn to_bevy(v: playlibre_instance::Vec3) -> Vec3 {
    Vec3::new(v.x, v.y, v.z)
}

fn rgb(c: Color3) -> Vec3 {
    Vec3::new(c.r, c.g, c.b)
}

/// How an emitter's particles look from birth to death.
#[derive(Debug, Clone, PartialEq)]
struct Look {
    colour: Vec<(f32, Vec3)>,
    opacity: Vec<(f32, f32)>,
    /// 0 is lit like a part; 1 glows.
    glow: f32,
    unlit: bool,
    additive: bool,
    /// How much brighter than its colour it glows, when unlit.
    brightness: f32,
    cube: bool,
}

/// Where in the parent's box particles start, and which way they leave.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Source {
    Box,
    Sphere,
    /// Round about the way they leave in, its far end `partial` as wide.
    Cylinder,
    /// Flat across the way they leave in, empty out to `partial` of its width.
    Disc,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Emission {
    pub source: Source,
    /// 1 out, -1 in, 0 either.
    pub way: f32,
    pub surface: bool,
    pub partial: f32,
}

impl Emission {
    pub const BOX: Emission = Emission { source: Source::Box, way: 1.0, surface: false, partial: 1.0 };

    /// A start inside a box of half size `half` (its own frame), and the
    /// way out from there; `face` is the way out of a box.
    pub fn start(&self, half: Vec3, face: Vec3, r: &mut impl FnMut() -> f32) -> (Vec3, Vec3) {
        fn signed(r: &mut impl FnMut() -> f32) -> f32 {
            r() * 2.0 - 1.0
        }
        let (at, out) = match self.source {
            Source::Box => {
                let mut at = Vec3::new(signed(r) * half.x, signed(r) * half.y, signed(r) * half.z);
                if self.surface {
                    let side = face * half;
                    at = at - face * at.dot(face) + side;
                }
                (at, face)
            }
            Source::Sphere => {
                let z = signed(r);
                let turn = r() * std::f32::consts::TAU;
                let flat = (1.0 - z * z).max(0.0).sqrt();
                let dir = Vec3::new(flat * turn.cos(), flat * turn.sin(), z);
                let reach = if self.surface { 1.0 } else { r().cbrt() };
                (dir * half * reach, dir)
            }
            Source::Cylinder | Source::Disc => {
                let side = face.any_orthonormal_vector();
                let other = face.cross(side);
                let turn = r() * std::f32::consts::TAU;
                let dir = side * turn.cos() + other * turn.sin();
                let (height, reach) = if self.source == Source::Cylinder {
                    let h = signed(r);
                    let wide = 1.0 + (self.partial - 1.0) * (h + 1.0) / 2.0;
                    (h, if self.surface { wide } else { r().sqrt() * wide })
                } else {
                    let inner = self.partial.clamp(0.0, 1.0);
                    let reach =
                        if self.surface { 1.0 } else { (inner * inner + (1.0 - inner * inner) * r()).sqrt() };
                    (0.0, reach)
                };
                (dir * half * reach + face * half * height, dir)
            }
        };
        let way = if self.way == 0.0 { if r() < 0.5 { 1.0 } else { -1.0 } } else { self.way };
        (at, out * way)
    }
}

/// What an emitter does, read from its instance when that changes.
#[derive(Debug, Clone)]
struct Settings {
    rate: f32,
    life: (f32, f32),
    speed: (f32, f32),
    /// Degrees away from straight out, either way about each side.
    spread: Vec2,
    size: Vec<(f32, f32)>,
    accel: Vec3,
    drag: f32,
    /// The wind carries them.
    windy: bool,
    look: Look,
    /// How much of the parent's box they start in, side by side.
    area: Vec3,
    /// The way they leave in, turned with the parent, or straight up.
    face: Option<Vec3>,
    emission: Emission,
    /// How much of the parent's speed they set off with.
    inherit: f32,
    /// Studs nearer the camera they're drawn.
    z_offset: f32,
    /// How fast it runs against real time (TimeScale, 0 to 1).
    pace: f32,
    /// Particles move along with what they came from (LockedToPart).
    locked: bool,
    /// The picture each particle shows (Texture), if any.
    picture: Option<std::sync::Arc<str>>,
    flipbook: Flipbook,
    /// Starting turn and turning speed in degrees (Rotation, RotSpeed).
    rotation: (f32, f32),
    rot_speed: (f32, f32),
    facing: Facing,
}

/// The value `t` (0 to 1) along a curve kept as (time, value) points.
pub fn sample<T: Copy>(points: &[(f32, T)], t: f32, mix: impl Fn(T, T, f32) -> T) -> Option<T> {
    let (first, last) = (points.first()?, points.last()?);
    if t <= first.0 {
        return Some(first.1);
    }
    for pair in points.windows(2) {
        let ((t0, a), (t1, b)) = (pair[0], pair[1]);
        if t <= t1 {
            let f = if t1 > t0 { (t - t0) / (t1 - t0) } else { 1.0 };
            return Some(mix(a, b, f));
        }
    }
    Some(last.1)
}

pub fn sample_number(points: &[(f32, f32)], t: f32) -> f32 {
    sample(points, t, |a, b, f| a + (b - a) * f).unwrap_or(0.0)
}

pub fn sample_colour(points: &[(f32, Vec3)], t: f32) -> Vec3 {
    sample(points, t, Vec3::lerp).unwrap_or(Vec3::ONE)
}

fn kept_curve(tree: &InstanceTree, id: InstanceId, name: &str) -> Option<playlibre_instance::PropertyValue> {
    tree.get_extra(id, &playlibre_instance::sequence_key(name))
        .ok()
        .flatten()
        .or_else(|| tree.get_extra(id, name).ok().flatten())
}

/// A number curve an effect keeps by `name`, or `fallback` all along.
pub fn number_curve(tree: &InstanceTree, id: InstanceId, name: &str, fallback: f32) -> Vec<(f32, f32)> {
    kept_curve(tree, id, name)
        .and_then(|v| playlibre_instance::number_sequence(&v))
        .unwrap_or_else(|| vec![(0.0, fallback), (1.0, fallback)])
}

/// A colour curve an effect keeps by `name`, or `fallback` all along.
pub fn colour_curve(tree: &InstanceTree, id: InstanceId, name: &str, fallback: Vec3) -> Vec<(f32, Vec3)> {
    kept_curve(tree, id, name)
        .and_then(|v| playlibre_instance::color_sequence(&v))
        .map(|points| points.into_iter().map(|(t, c)| (t, rgb(c))).collect())
        .unwrap_or_else(|| vec![(0.0, fallback), (1.0, fallback)])
}

/// How brightly an effect is drawn: its Brightness, as far as it isn't lit.
pub(crate) fn brightness(tree: &InstanceTree, id: InstanceId) -> f32 {
    let influence = kept_number(tree, id, "LightInfluence").unwrap_or(1.0).clamp(0.0, 1.0);
    let bright = kept_number(tree, id, "Brightness").unwrap_or(1.0).max(0.0);
    bright + (1.0 - bright) * influence
}

/// How a particle's picture turns (Orientation, numbered as the public API docs number it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Facing {
    Camera,
    /// Facing the camera, but kept upright.
    CameraWorldUp,
    /// Stretched along the way it moves, turned to the camera about it.
    VelocityParallel,
    /// Flat across the way it moves.
    VelocityPerpendicular,
}

/// How a picture split into a grid of frames plays (FlipbookMode).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlipbookMode {
    Loop,
    OneShot,
    PingPong,
    Random,
}

/// A particle picture cut into a grid of frames that play in turn
/// (FlipbookLayout and the rest). One frame is no flipbook at all.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Flipbook {
    pub columns: u32,
    pub rows: u32,
    pub mode: FlipbookMode,
    /// Frames a second, picked between these for each particle.
    pub rate: (f32, f32),
    /// Each particle starts on a frame of its own.
    pub start_random: bool,
}

impl Flipbook {
    pub const NONE: Flipbook =
        Flipbook { columns: 1, rows: 1, mode: FlipbookMode::Loop, rate: (1.0, 1.0), start_random: false };

    pub fn frames(&self) -> u32 {
        self.columns * self.rows
    }

    /// The frame a particle shows `age` seconds into a life of `life`
    /// seconds, playing `rate` frames a second from frame `start`; `seed`
    /// picks the frames of a Random one.
    pub fn frame(&self, age: f32, life: f32, rate: f32, start: u32, seed: u32) -> u32 {
        let n = self.frames();
        if n <= 1 {
            return 0;
        }
        let steps = (age.max(0.0) * rate.max(0.0)).floor() as u64;
        match self.mode {
            FlipbookMode::Loop => ((u64::from(start) + steps) % u64::from(n)) as u32,
            // Once over the whole life, whatever the rate.
            FlipbookMode::OneShot => {
                ((age / life.max(1e-3)) * n as f32).floor().clamp(0.0, (n - 1) as f32) as u32
            }
            FlipbookMode::PingPong => {
                let round = u64::from(2 * n - 2);
                let k = ((u64::from(start) + steps) % round) as u32;
                if k < n { k } else { 2 * n - 2 - k }
            }
            FlipbookMode::Random => {
                if steps == 0 && self.start_random {
                    return start % n;
                }
                let mut h = (seed as u64) ^ steps.wrapping_mul(0x9E37_79B9_7F4A_7C15);
                h ^= h >> 31;
                h = h.wrapping_mul(0xBF58_476D_1CE4_E5B9);
                h ^= h >> 29;
                (h % u64::from(n)) as u32
            }
        }
    }

    /// Where frame `frame` sits in the picture: its scale and offset.
    pub fn place(&self, frame: u32) -> (Vec2, Vec2) {
        let (c, r) = (self.columns.max(1), self.rows.max(1));
        let size = Vec2::new(1.0 / c as f32, 1.0 / r as f32);
        let frame = frame % (c * r);
        (size, Vec2::new((frame % c) as f32, (frame / c) as f32) * size)
    }
}

/// A kept range (a NumberRange, kept as its text) or a single number.
fn kept_range(tree: &InstanceTree, id: InstanceId, name: &str) -> Option<(f32, f32)> {
    match tree.get_extra(id, name).ok()?? {
        playlibre_instance::PropertyValue::Number(n) if n.is_finite() => Some((n as f32, n as f32)),
        playlibre_instance::PropertyValue::String(text) => {
            let text = text.strip_prefix(playlibre_instance::RICH_ATTRIBUTE)?;
            let mut words = text.split_whitespace();
            if words.next()? != "NumberRange" {
                return None;
            }
            let lo: f32 = words.next()?.parse().ok()?;
            let hi: f32 = words.next().and_then(|w| w.parse().ok()).unwrap_or(lo);
            (lo.is_finite() && hi.is_finite()).then_some((lo.min(hi), lo.max(hi)))
        }
        _ => None,
    }
}

/// A particle emitter's flipbook, as its kept settings ask.
pub fn flipbook_of(tree: &InstanceTree, id: InstanceId) -> Flipbook {
    let (columns, rows) = match kept_number(tree, id, "FlipbookLayout").map(|n| n as i64) {
        Some(1) => (2, 2),
        Some(2) => (4, 4),
        Some(3) => (8, 8),
        Some(4) => {
            let side = |name| kept_number(tree, id, name).map_or(1, |n| n.round().clamp(1.0, 16.0) as u32);
            (side("FlipbookSizeX"), side("FlipbookSizeY"))
        }
        _ => return Flipbook::NONE,
    };
    Flipbook {
        columns,
        rows,
        mode: match kept_number(tree, id, "FlipbookMode").map(|n| n as i64) {
            Some(1) => FlipbookMode::OneShot,
            Some(2) => FlipbookMode::PingPong,
            Some(3) => FlipbookMode::Random,
            _ => FlipbookMode::Loop,
        },
        rate: kept_range(tree, id, "FlipbookFramerate").unwrap_or((1.0, 1.0)),
        start_random: matches!(
            tree.get_extra(id, "FlipbookStartRandom"),
            Ok(Some(playlibre_instance::PropertyValue::Bool(true)))
        ),
    }
}

fn kept_number(tree: &InstanceTree, id: InstanceId, name: &str) -> Option<f32> {
    match tree.get_extra(id, name) {
        Ok(Some(playlibre_instance::PropertyValue::Number(n))) if n.is_finite() => Some(n as f32),
        _ => None,
    }
}

/// The way out of a part's face (EmissionDirection, numbered as NormalId).
fn face_dir(face: Option<f32>) -> Vec3 {
    match face.map(|f| f as i64) {
        Some(0) => Vec3::X,
        Some(2) => Vec3::Z,
        Some(3) => Vec3::NEG_X,
        Some(4) => Vec3::NEG_Y,
        Some(5) => Vec3::NEG_Z,
        _ => Vec3::Y,
    }
}

fn range(tree: &InstanceTree, id: InstanceId, p: Property) -> (f32, f32) {
    let v = tree.get_vec2(id, p).unwrap_or_default();
    (v.x.min(v.y), v.x.max(v.y))
}

pub(crate) fn num(tree: &InstanceTree, id: InstanceId, p: Property, default: f32) -> f32 {
    tree.get_number(id, p).map_or(default, |n| n as f32)
}

pub(crate) fn colour(tree: &InstanceTree, id: InstanceId, p: Property) -> Vec3 {
    tree.get_color(id, p).map_or(Vec3::ONE, rgb)
}

/// Where an effect inside `parent` comes from: a part's box (its centre,
/// half size and rotation), or an attachment's point.
fn origin_of(tree: &InstanceTree, parent: InstanceId) -> Option<(Vec3, Vec3, Quat)> {
    let class = tree.class(parent).ok()?;
    if class == ClassKind::Attachment {
        let (point, part) = crate::movers::attachment_world(tree, parent)?;
        let rot =
            crate::physics::orientation_quat(tree.get_vec3(part, Property::Orientation).unwrap_or_default());
        return Some((to_bevy(point), Vec3::ZERO, rot));
    }
    if !class.is_physical() {
        return None;
    }
    let pos = to_bevy(tree.get_vec3(parent, Property::Position)?);
    let half = to_bevy(tree.get_vec3(parent, Property::Size)?) / 2.0;
    let rot =
        crate::physics::orientation_quat(tree.get_vec3(parent, Property::Orientation).unwrap_or_default());
    Some((pos, half, rot))
}

fn emission(tree: &InstanceTree, id: InstanceId) -> Emission {
    let n = |name| kept_number(tree, id, name).map(|n| n as i64);
    Emission {
        source: match n("Shape") {
            Some(1) => Source::Sphere,
            Some(2) => Source::Cylinder,
            Some(3) => Source::Disc,
            _ => Source::Box,
        },
        way: match n("ShapeInOut") {
            Some(1) => -1.0,
            Some(2) => 0.0,
            _ => 1.0,
        },
        surface: n("ShapeStyle") == Some(1),
        partial: kept_number(tree, id, "ShapePartial").unwrap_or(1.0).clamp(0.0, 1.0),
    }
}

fn settings(tree: &InstanceTree, id: InstanceId, class: ClassKind) -> Option<Settings> {
    let pace = kept_number(tree, id, "TimeScale").unwrap_or(1.0).clamp(0.0, 1.0);
    let locked =
        matches!(tree.get_extra(id, "LockedToPart"), Ok(Some(playlibre_instance::PropertyValue::Bool(true))));
    let plain = |colour: Vec<(f32, Vec3)>, opacity, glow: f32, cube| Look {
        colour,
        opacity,
        glow,
        unlit: glow >= 0.5,
        additive: glow >= 0.5,
        brightness: 1.0,
        cube,
    };
    let built_in = |rate, life, speed, spread: f32, size, accel, drag, look, area| Settings {
        rate,
        life,
        speed,
        spread: Vec2::splat(spread),
        size,
        accel,
        drag,
        windy: true,
        look,
        area,
        face: None,
        emission: Emission::BOX,
        inherit: 0.0,
        z_offset: 0.0,
        pace,
        locked: false,
        picture: None,
        flipbook: Flipbook::NONE,
        rotation: (0.0, 360.0),
        rot_speed: (-40.0, 40.0),
        facing: Facing::Camera,
    };
    Some(match class {
        ClassKind::ParticleEmitter => {
            let spread = tree.get_vec2(id, Property::SpreadAngle).unwrap_or_default();
            let size = num(tree, id, Property::EffectSize, 1.0);
            let c = colour(tree, id, Property::Color);
            let see_through = num(tree, id, Property::Transparency, 0.0);
            let glow = num(tree, id, Property::LightEmission, 0.0).clamp(0.0, 1.0);
            let unlit = kept_number(tree, id, "LightInfluence").map_or(glow >= 0.5, |n| n < 0.5);
            Settings {
                rate: num(tree, id, Property::Rate, 20.0),
                life: range(tree, id, Property::Lifetime),
                speed: range(tree, id, Property::Speed),
                spread: Vec2::new(spread.x.abs(), spread.y.abs()),
                size: number_curve(tree, id, "Size", size),
                accel: to_bevy(tree.get_vec3(id, Property::Acceleration).unwrap_or_default()),
                drag: num(tree, id, Property::Drag, 0.0),
                windy: matches!(
                    tree.get_extra(id, "WindAffectsDrag"),
                    Ok(Some(playlibre_instance::PropertyValue::Bool(true)))
                ),
                look: Look {
                    colour: colour_curve(tree, id, "Color", c),
                    opacity: number_curve(tree, id, "Transparency", see_through)
                        .into_iter()
                        .map(|(t, v)| (t, (1.0 - v).clamp(0.0, 1.0)))
                        .collect(),
                    glow,
                    unlit,
                    additive: glow >= 0.5,
                    brightness: if unlit { brightness(tree, id) } else { 1.0 },
                    cube: false,
                },
                area: Vec3::ONE,
                face: Some(face_dir(kept_number(tree, id, "EmissionDirection"))),
                emission: emission(tree, id),
                inherit: kept_number(tree, id, "VelocityInheritance").unwrap_or(0.0),
                z_offset: kept_number(tree, id, "ZOffset").unwrap_or(0.0),
                pace,
                locked,
                picture: match tree.get_extra(id, "Texture") {
                    Ok(Some(playlibre_instance::PropertyValue::String(t))) if !t.trim().is_empty() => {
                        Some(t.trim().into())
                    }
                    _ => None,
                },
                flipbook: flipbook_of(tree, id),
                rotation: kept_range(tree, id, "Rotation").unwrap_or((0.0, 0.0)),
                rot_speed: kept_range(tree, id, "RotSpeed").unwrap_or((0.0, 0.0)),
                facing: match kept_number(tree, id, "Orientation").map(|n| n as i64) {
                    Some(1) => Facing::CameraWorldUp,
                    Some(2) => Facing::VelocityParallel,
                    Some(3) => Facing::VelocityPerpendicular,
                    _ => Facing::Camera,
                },
            }
        }
        ClassKind::Fire => {
            let size = num(tree, id, Property::EffectSize, 5.0).max(0.2);
            let heat = num(tree, id, Property::Heat, 9.0);
            let scale = (size / 5.0).sqrt();
            let (hot, cool) = (colour(tree, id, Property::Color), colour(tree, id, Property::SecondaryColor));
            built_in(
                45.0,
                (0.5 * scale, 0.9 * scale),
                (heat * 0.35, heat * 0.6),
                12.0,
                vec![(0.0, size * 0.5), (0.4, size * 0.4), (1.0, size * 0.1)],
                Vec3::Y * heat * 0.4,
                0.7,
                plain(
                    vec![(0.0, hot), (0.5, hot.lerp(cool, 0.6)), (1.0, cool)],
                    vec![(0.0, 0.0), (0.12, 0.9), (0.6, 0.6), (1.0, 0.0)],
                    1.0,
                    false,
                ),
                Vec3::new(0.4, 0.0, 0.4),
            )
        }
        ClassKind::Smoke => {
            let size = num(tree, id, Property::EffectSize, 1.0).max(0.1);
            let rise = num(tree, id, Property::RiseVelocity, 1.0);
            let opacity = num(tree, id, Property::Opacity, 0.5).clamp(0.0, 1.0);
            let c = colour(tree, id, Property::Color);
            built_in(
                10.0,
                (4.0, 6.0),
                (rise * 0.8 + 0.3, rise * 1.2 + 0.6),
                18.0,
                vec![(0.0, size * 0.8), (1.0, size * 2.5)],
                Vec3::ZERO,
                0.15,
                plain(
                    vec![(0.0, c), (1.0, c)],
                    vec![(0.0, 0.0), (0.15, opacity * 0.8), (1.0, 0.0)],
                    0.0,
                    false,
                ),
                Vec3::new(0.3, 0.0, 0.3),
            )
        }
        ClassKind::Sparkles => {
            let c = colour(tree, id, Property::SparkleColor);
            let mut s = built_in(
                25.0,
                (0.6, 1.2),
                (2.0, 4.0),
                180.0,
                vec![(0.0, 0.3), (1.0, 0.1)],
                Vec3::ZERO,
                1.4,
                plain(vec![(0.0, c), (1.0, Vec3::ONE)], vec![(0.0, 1.0), (0.7, 0.8), (1.0, 0.0)], 1.0, true),
                Vec3::splat(0.8),
            );
            s.windy = false;
            s
        }
        _ => return None,
    })
}

struct Particle {
    pos: Vec3,
    vel: Vec3,
    age: f32,
    life: f32,
    spin: Quat,
    /// A picture particle's flipbook: frames a second, first frame, and its own random seed.
    rate: f32,
    first: u32,
    seed: u32,
    /// A picture particle's turn and turning speed, in degrees.
    turn: f32,
    turn_speed: f32,
}

struct Emitter {
    particles: Vec<Particle>,
    batch: Batch,
    /// Its settings, and the instance's revision they were read at.
    settings: Option<(u64, Settings)>,
    colours: Colours<1>,
    carry: f32,
    rng: u64,
    /// Where it emitted from last frame, for particles locked to it.
    last: Option<(Vec3, Quat)>,
    seen: u32,
    owed: f32,
}

impl Emitter {
    fn new(id: InstanceId) -> Self {
        let seed = format!("{id}")
            .bytes()
            .fold(0x9E37_79B9_7F4A_7C15u64, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01B3));
        Self {
            particles: Vec::new(),
            batch: Batch::default(),
            settings: None,
            colours: Colours { packed: [[0; 2]], brightest: 1.0 },
            carry: 0.0,
            rng: seed | 1,
            last: None,
            seen: 0,
            owed: 0.0,
        }
    }
}

/// A number in [0, 1).
fn random(rng: &mut u64) -> f32 {
    *rng ^= *rng << 13;
    *rng ^= *rng >> 7;
    *rng ^= *rng << 17;
    (*rng >> 40) as f32 / (1u64 << 24) as f32
}

fn between(rng: &mut u64, (lo, hi): (f32, f32)) -> f32 {
    lo + (hi - lo) * random(rng)
}

#[derive(Resource, Default)]
struct Emitters {
    all: bevy::platform::collections::HashMap<InstanceId, Emitter>,
    frame: u32,
    /// The emitters of each class, with when to look at each again.
    lists: [(Vec<InstanceId>, Vec<Wait>); EMITTERS.len()],
    /// The class and place of what waits for each instance to change.
    waiting: HashMap<InstanceId, Vec<(u8, u32)>>,
    /// The tree, and how far its logs of changes were read.
    tree: usize,
    epochs: (u64, u64),
    read: (usize, usize),
    reach: f32,
    eye: Vec3,
    /// How far the camera has gone.
    gone: f32,
    /// How many particles emitters near enough kept in the air last frame
    /// would keep there, without a budget.
    wanted: f32,
}

const EMITTERS: [ClassKind; 4] =
    [ClassKind::ParticleEmitter, ClassKind::Fire, ClassKind::Smoke, ClassKind::Sparkles];

/// An emitter that is off or out of reach, with nothing in the air, is left
/// alone until the camera could have come near it, it or what it is on
/// changes, or this many frames (more for some, so they aren't all looked at
/// in one).
const FAR_FRAMES: u32 = 128;

#[derive(Clone, Copy, Default)]
struct Wait {
    frame: u32,
    gone: f32,
}

impl Emitters {
    /// Looks again at what waited for something that changed.
    fn wake(&mut self, tree: &InstanceTree) {
        let at = std::ptr::from_ref(tree) as usize;
        let (touch_epoch, touched) = tree.touched_since(self.read.0);
        let (arrange_epoch, arranged) = tree.arranged_since(self.read.1);
        if (self.tree, self.epochs) != (at, (touch_epoch, arrange_epoch)) {
            self.wake_all();
        } else if !self.waiting.is_empty() {
            for id in touched.iter().chain(arranged) {
                for (class, at) in self.waiting.remove(id).into_iter().flatten() {
                    self.lists[class as usize].1[at as usize] = Wait::default();
                }
            }
        }
        self.tree = at;
        self.epochs = (tree.touched_epoch(), tree.arranged_epoch());
        self.read = (tree.touched_len(), tree.arranged_len());
    }

    fn wake_all(&mut self) {
        self.waiting.clear();
        self.lists.iter_mut().for_each(|(_, waits)| waits.fill(Wait::default()));
    }
}

/// An emitter, what it is on, and the part that is on if it is an attachment.
fn holders(tree: &InstanceTree, id: InstanceId) -> impl Iterator<Item = InstanceId> {
    let on = tree.parent(id).ok().flatten();
    let attached = on.filter(|p| tree.class(*p) == Ok(ClassKind::Attachment));
    [Some(id), on, attached.and_then(|p| tree.parent(p).ok().flatten())].into_iter().flatten()
}

fn linear(c: Vec3) -> LinearRgba {
    LinearRgba::from(Color::srgb(c.x, c.y, c.z))
}

impl Look {
    fn scale(&self) -> f32 {
        if self.unlit { self.brightness } else { 1.0 }
    }

    fn colours(&self) -> Colours<1> {
        let scale = self.scale();
        let brightest = self
            .colour
            .iter()
            .map(|(_, c)| {
                let c = linear(*c);
                c.red.max(c.green).max(c.blue) * scale
            })
            .fold(1.0, f32::max);
        Colours { packed: [pack_colour(self.at(0.0), brightest)], brightest }
    }

    /// Its colour and opacity `t` (0 to 1) through a particle's life.
    fn at(&self, t: f32) -> LinearRgba {
        let c = linear(sample_colour(&self.colour, t)) * self.scale();
        LinearRgba { alpha: sample_number(&self.opacity, t).clamp(0.0, 1.0), ..c }
    }

    fn paint(&self, picture: Option<Handle<Image>>) -> Paint {
        let carded = picture.is_some();
        let first = sample_colour(&self.colour, 0.0);
        let lit_glow = !self.unlit && !self.additive;
        Paint {
            picture,
            emissive: if lit_glow {
                LinearRgba::rgb(first.x, first.y, first.z) * (self.glow * 2.0)
            } else {
                LinearRgba::BLACK
            },
            unlit: self.unlit,
            opaque: !carded && !self.additive && self.opacity.iter().all(|(_, a)| *a >= 0.999),
            two_sided: carded,
            additive: self.additive,
            shadowed: true,
        }
    }
}

/// A soft round spot, drawn where a particle has no picture of its own.
pub fn puff_image(size: u32) -> Image {
    use bevy::asset::RenderAssetUsages;
    use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};
    let mut data = Vec::with_capacity((size * size * 4) as usize);
    for py in 0..size {
        for px in 0..size {
            let x = (px as f32 + 0.5) / size as f32 * 2.0 - 1.0;
            let y = (py as f32 + 0.5) / size as f32 * 2.0 - 1.0;
            let d = (x * x + y * y).sqrt();
            let a = (1.0 - d).clamp(0.0, 1.0);
            let a = a * a * (3.0 - 2.0 * a);
            data.extend([255, 255, 255, (a * 255.0).round() as u8]);
        }
    }
    Image::new(
        Extent3d { width: size, height: size, depth_or_array_layers: 1 },
        TextureDimension::D2,
        data,
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::RENDER_WORLD,
    )
}

/// A direction within `spread` degrees of `out` about each of its sides.
fn spread_out(out: Vec3, spread: Vec2, rng: &mut u64) -> Vec3 {
    let out = out.normalize_or(Vec3::Y);
    let side = out.any_orthonormal_vector();
    let other = out.cross(side);
    let x = (random(rng) * 2.0 - 1.0) * spread.x.clamp(0.0, 180.0);
    let y = (random(rng) * 2.0 - 1.0) * spread.y.clamp(0.0, 180.0);
    Quat::from_axis_angle(other, y.to_radians()) * (Quat::from_axis_angle(side, x.to_radians()) * out)
}

#[allow(clippy::too_many_arguments)]
fn update_particles(
    mut engine: NonSendMut<EngineState>,
    time: Res<Time>,
    mut emitters: ResMut<Emitters>,
    mut painter: Painter,
    cameras: Query<(&GlobalTransform, Option<&Projection>), With<crate::view::CameraRig>>,
    quality: Option<Res<crate::view::GraphicsQuality>>,
    fog: Option<Res<crate::view::FogEnd>>,
    mut images: Option<ResMut<Assets<Image>>>,
    mut pictures: Local<EffectPictures>,
    mut puff: Local<Option<(u32, Handle<Image>)>>,
    mut order: Local<Vec<u64>>,
) {
    pictures.refresh(images.as_deref_mut());
    let side = if quality.as_ref().is_some_and(|q| q.lean()) { LEAN_PUFF } else { PUFF };
    if puff.as_ref().is_none_or(|(s, _)| *s != side)
        && let Some(images) = images.as_deref_mut()
    {
        *puff = Some((side, images.add(puff_image(side))));
    }
    let raw_dt = time.delta_secs().min(0.1);
    let bursts: HashMap<InstanceId, u32> = engine.emits.drain(..).fold(HashMap::new(), |mut m, (id, n)| {
        *m.entry(id).or_default() += n;
        m
    });
    let (camera, projection) = cameras.iter().next().unzip();
    let eye = camera.map(|t| t.translation());
    let eye_turn = camera.map_or(Quat::IDENTITY, |t| t.rotation());
    let ahead = eye_turn * Vec3::NEG_Z;
    let reach =
        quality.as_ref().map_or(500.0, |q| q.particle_reach()).min(fog.map_or(f32::INFINITY, |f| f.0));
    let thin = eye.filter(|_| quality.as_ref().is_some_and(|q| q.lean())).map(|e| {
        crate::thin::Eye::new(
            playlibre_instance::Vec3::new(e.x, e.y, e.z),
            playlibre_instance::Vec3::new(ahead.x, ahead.y, ahead.z),
        )
    });
    let phone = quality.as_ref().is_some_and(|q| q.lean());
    let each = quality.as_ref().map_or(MAX_PARTICLES, |q| q.particles_each());
    let crowd = match quality.as_ref().and_then(|q| q.particle_budget()) {
        Some(budget) if emitters.wanted > budget as f32 => budget as f32 / emitters.wanted,
        _ => 1.0,
    };
    let full = quality.as_ref().map_or(1.0, |q| q.particles());
    let share = full * crowd;
    let lens = match projection.flatten() {
        Some(Projection::Perspective(p)) => 2.0 * (p.fov / 2.0).tan(),
        _ => 1.4,
    };
    let tree = engine.tree.borrow();
    let wind = to_bevy(crate::wind::global_wind(&tree));
    let emitters = &mut *emitters;
    emitters.frame = emitters.frame.wrapping_add(1);
    let now = emitters.frame;
    if let Some(eye) = eye {
        emitters.gone += eye.distance(emitters.eye);
        emitters.eye = eye;
    }
    let gone = emitters.gone;
    let mut wanted = 0.0;
    let mut rearranged = false;
    for (class, (ids, waits)) in EMITTERS.into_iter().zip(&mut emitters.lists) {
        let found = tree.descendants_of_class(tree.workspace(), class);
        if *ids != found {
            *ids = found;
            waits.clear();
            waits.resize(ids.len(), Wait::default());
            rearranged = true;
        }
    }
    if rearranged || emitters.reach != reach {
        emitters.reach = reach;
        emitters.wake_all();
    }
    emitters.wake(&tree);
    for (k, (class, (ids, waits))) in EMITTERS.into_iter().zip(&mut emitters.lists).enumerate() {
        for (at, (&id, wait)) in ids.iter().zip(waits).enumerate() {
            if gone < wait.gone && now < wait.frame && (bursts.is_empty() || !bursts.contains_key(&id)) {
                continue;
            }
            let mut rest = |gone: f32| {
                *wait = Wait { frame: now + FAR_FRAMES + at as u32 % FAR_FRAMES, gone };
                let place = (k as u8, at as u32);
                for on in holders(&tree, id) {
                    let waiting = emitters.waiting.entry(on).or_default();
                    if !waiting.contains(&place) {
                        waiting.push(place);
                    }
                }
            };
            let emitter = emitters.all.entry(id).or_insert_with(|| Emitter::new(id));
            emitter.seen = now;
            let enabled = tree.get_bool(id, Property::Enabled) == Some(true);
            let burst = bursts.get(&id).copied().unwrap_or(0);
            if !enabled && burst == 0 && emitter.particles.is_empty() {
                emitter.carry = 0.0;
                emitter.last = None;
                rest(f32::INFINITY);
                continue;
            }
            let revision = tree.revision(id).unwrap_or(0);
            let Emitter { particles, batch, settings: kept, colours, carry, rng, last, owed, .. } = emitter;
            if kept.as_ref().is_none_or(|(at, _)| *at != revision) {
                *kept = settings(&tree, id, class).map(|s| (revision, s));
                if let Some((_, s)) = kept {
                    *colours = s.look.colours();
                }
            }
            let origin = tree.parent(id).ok().flatten().and_then(|p| origin_of(&tree, p));
            let (Some((_, s)), Some((centre, half, rot))) = (&*kept, origin) else {
                particles.clear();
                batch.clear(&mut painter.commands);
                continue;
            };
            let middle = playlibre_instance::Vec3::new(centre.x, centre.y, centre.z);
            let size = (half * s.area).length() + (s.speed.1.abs() * s.life.1).min(200.0);
            let seen = thin.is_none_or(|e| e.sees(middle, size));
            *owed += raw_dt;
            let stepped =
                thin.is_none_or(|e| crate::thin::due(u64::from(now), id.to_bits(), e.every(middle, size)));
            let dt = if stepped { std::mem::take(owed) * s.pace } else { 0.0 };
            let was = last.replace((centre, rot));
            let carried = match was {
                Some((was, turned)) if s.locked => Some((was, rot * turned.inverse(), centre)),
                _ => None,
            };
            let parent_speed = match was {
                Some((was, _)) if raw_dt > 0.0 => (centre - was) / raw_dt,
                _ => Vec3::ZERO,
            };
            let away = eye.map_or(0.0, |e| e.distance(centre));
            let far = away - reach;
            let near = eye.is_none() || far < 0.0;
            let mut count = if near { burst as usize } else { 0 };
            if enabled && near {
                let thin = if phone { thinned(away, reach) } else { 1.0 };
                wanted += s.rate.max(0.0) * full * thin * (s.life.0 + s.life.1) / 2.0;
                *carry += s.rate.max(0.0) * share * thin * dt;
                let whole = carry.floor();
                *carry -= whole;
                count += whole as usize;
            }
            let mut count = count.min(each.saturating_sub(particles.len()));
            let own = match s.picture.as_deref().filter(|_| images.is_some()).map(|p| pictures.get(p)) {
                Some(crate::pictures::Got::Ready(p)) => Some(p),
                Some(crate::pictures::Got::Loading) => {
                    count = 0;
                    None
                }
                _ => None,
            };
            if particles.is_empty() && count == 0 {
                if !near {
                    *last = None;
                    rest(gone + far);
                }
                continue;
            }
            let book = if own.is_some() { s.flipbook } else { Flipbook::NONE };
            let picture = own.or_else(|| puff.as_ref().map(|(_, p)| p.clone()).filter(|_| !s.look.cube));
            // A picture draws each particle as a card showing it.
            let carded = picture.is_some();
            let frames = book.frames().max(1);
            if count > 0 {
                let face = s.face.unwrap_or(Vec3::Y);
                let half = half * s.area;
                let inherited = parent_speed * s.inherit;
                for _ in 0..count {
                    let (local, out) = s.emission.start(half, face, &mut || random(rng));
                    let out = if s.face.is_some() { rot * out } else { Vec3::Y };
                    let dir = spread_out(out, s.spread, rng);
                    let vel = dir * between(rng, s.speed) + inherited;
                    let life = between(rng, s.life).max(0.05);
                    let spin = Quat::from_euler(
                        EulerRot::YXZ,
                        random(rng) * 6.3,
                        random(rng) * 6.3,
                        random(rng) * 6.3,
                    );
                    let rate = between(rng, book.rate);
                    let first = if book.start_random { (random(rng) * frames as f32) as u32 } else { 0 };
                    particles.push(Particle {
                        pos: centre + rot * local,
                        vel,
                        age: 0.0,
                        life,
                        spin,
                        rate,
                        first: first.min(frames - 1),
                        seed: (random(rng) * u32::MAX as f32) as u32,
                        turn: between(rng, s.rotation),
                        turn_speed: between(rng, s.rot_speed),
                    });
                }
            }
            if !seen {
                if stepped {
                    particles.retain(|p| p.age + dt < p.life);
                    for p in particles.iter_mut() {
                        p.age += dt;
                        p.pos += p.vel * dt;
                    }
                }
                batch.hide(&mut painter.commands);
                continue;
            }
            let push = s.accel * dt;
            let keep = 0.5f32.powf(s.drag * dt).min(4.0);
            let wind = if s.windy { wind } else { Vec3::ZERO };
            particles.retain_mut(|p| {
                if let Some((was, turn, now)) = carried {
                    p.pos = now + turn * (p.pos - was);
                    p.vel = turn * p.vel;
                }
                p.age += dt;
                if p.age >= p.life {
                    return false;
                }
                p.vel += push;
                p.vel = wind + (p.vel - wind) * keep;
                p.pos += p.vel * dt;
                p.turn += p.turn_speed * dt;
                true
            });
            let mut paint = s.look.paint(picture);
            paint.shadowed = paint.opaque || !phone;
            // See-through ones are drawn from the farthest to the nearest,
            // unless they all fit in a small spot on a phone's screen.
            order.clear();
            if !paint.opaque && !paint.additive && !(phone && size * 2.0 < away * lens * SMALL) {
                order.extend(particles.iter().enumerate().map(|(i, p)| sort_key(p.pos.dot(ahead), i)));
                order.sort_unstable();
            } else {
                order.extend(0..particles.len() as u64);
            }
            let fade = eye.filter(|_| phone && !paint.opaque);
            let shape = match (carded, s.look.cube) {
                (true, _) => Shape::Card,
                (_, true) => Shape::Cube,
                _ => Shape::Puff,
            };
            let brightest = colours.brightest;
            painter.draw(batch, shape, &paint, colours, |pieces| {
                for key in order.iter() {
                    let p = &particles[*key as u32 as usize];
                    let t = p.age / p.life;
                    let size = sample_number(&s.size, t);
                    let mut look = s.look.at(t);
                    if let Some(e) = fade {
                        look.alpha *= near_fade(size / (e.distance(p.pos) * lens));
                    }
                    if !paint.opaque && look.alpha * brightest < UNSEEN {
                        continue;
                    }
                    let colour = pack_colour(look, brightest);
                    let (turn, frame) = if carded {
                        let frame = book.frame(p.age, p.life, p.rate, p.first, p.seed);
                        (
                            card_turn(s.facing, eye_turn, p.vel, p.turn),
                            pack_frame(book.columns, book.rows, frame),
                        )
                    } else {
                        (p.spin, 0)
                    };
                    let at = match eye {
                        Some(e) if s.z_offset != 0.0 => p.pos + (e - p.pos).normalize_or_zero() * s.z_offset,
                        _ => p.pos,
                    };
                    pieces.piece(at, size.max(0.001), turn, colour, frame);
                }
            });
        }
    }
    emitters.wanted = wanted;
    if !rearranged {
        return;
    }
    // Emitters that are gone take their particles with them.
    emitters.all.retain(|_, emitter| {
        if emitter.seen == now {
            return true;
        }
        emitter.batch.clear(&mut painter.commands);
        false
    });
}

const UNSEEN: f32 = 0.5 / 255.0;

/// Emitters smaller than this share of a phone's screen draw their
/// see-through particles in any order.
const SMALL: f32 = 0.05;

/// A sort key putting the farthest first.
fn sort_key(ahead: f32, i: usize) -> u64 {
    let bits = ahead.to_bits();
    let ordered = if bits >> 31 == 1 { !bits } else { bits | 1 << 31 };
    u64::from(!ordered) << 32 | i as u64
}

/// How much of a phone's particles an emitter `away` studs off sends out:
/// all up close, half at the edge of `reach`.
pub fn thinned(away: f32, reach: f32) -> f32 {
    const CLOSE: f32 = 60.0;
    1.0 - 0.5 * ((away - CLOSE) / (reach - CLOSE).max(1.0)).clamp(0.0, 1.0)
}

/// How much of a particle shows on a phone when it is `cover` of the
/// screen high: those filling the screen fade out, so they don't draw
/// every pixel over and over.
pub fn near_fade(cover: f32) -> f32 {
    ((0.8 - cover) / 0.4).clamp(0.0, 1.0)
}

/// Which way a picture particle's card faces: towards the camera (turned
/// as the camera is), upright, or along or across the way it moves; then
/// turned `degrees` about the way it faces.
pub fn card_turn(facing: Facing, camera: Quat, velocity: Vec3, degrees: f32) -> Quat {
    let spin = Quat::from_rotation_z(-degrees.to_radians());
    let toward_camera = camera * Vec3::Z;
    let base = match facing {
        Facing::Camera => camera,
        Facing::CameraWorldUp => {
            let back = Vec3::new(toward_camera.x, 0.0, toward_camera.z).normalize_or(Vec3::Z);
            Quat::from_mat3(&Mat3::from_cols(Vec3::Y.cross(back), Vec3::Y, back))
        }
        Facing::VelocityParallel => {
            let Some(up) = velocity.try_normalize() else { return camera * spin };
            let side = up.cross(toward_camera).try_normalize().unwrap_or(up.any_orthonormal_vector());
            Quat::from_mat3(&Mat3::from_cols(side, up, side.cross(up)))
        }
        Facing::VelocityPerpendicular => {
            let Some(back) = velocity.try_normalize() else { return camera * spin };
            Quat::from_rotation_arc(Vec3::Z, back)
        }
    };
    base * spin
}

/// How many particles are on screen, for tests.
pub fn particle_count(world: &World) -> usize {
    world.get_resource::<Emitters>().map_or(0, |e| e.all.values().map(|e| e.particles.len()).sum())
}

/// Whether a highlight shows through walls: its DepthMode, AlwaysOnTop (0,
/// the default) or Occluded (1), as the public API docs number them.
pub fn highlight_on_top(tree: &InstanceTree, id: InstanceId) -> bool {
    kept_number(tree, id, "DepthMode").is_none_or(|mode| mode as i64 != 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn farthest_sort_first() {
        let mut keys: Vec<u64> =
            [-3.0, 10.0, 0.0, -0.5, 2.5].iter().enumerate().map(|(i, d)| sort_key(*d, i)).collect();
        keys.sort_unstable();
        assert_eq!(keys.iter().map(|k| *k as u32).collect::<Vec<_>>(), [1, 4, 2, 3, 0]);
    }

    #[test]
    fn far_emitters_send_out_fewer() {
        assert_eq!(thinned(20.0, 300.0), 1.0);
        assert_eq!(thinned(300.0, 300.0), 0.5);
        assert_eq!(thinned(900.0, 300.0), 0.5);
        assert!(thinned(180.0, 300.0) < 1.0);
    }

    #[test]
    fn screen_filling_particles_fade() {
        assert_eq!(near_fade(0.1), 1.0);
        assert!((near_fade(0.6) - 0.5).abs() < 1e-5);
        assert_eq!(near_fade(1.5), 0.0);
    }
}
