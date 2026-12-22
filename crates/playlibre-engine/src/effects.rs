//! Visual effects drawn by the renderer: particle emitters, fire, smoke and
//! sparkles. They only exist on screen; the instance tree
//! holds their settings and nothing about each particle.
//!
//! Each particle is a small entity. Its colour and fade come from one of a
//! handful of materials per emitter, picked by how far through its life it
//! is, so particles never need a material of their own.

use std::collections::{HashMap, HashSet};

use bevy::prelude::*;
use playlibre_instance::{ClassKind, Color3, InstanceId, InstanceTree, Property};

use crate::view::{EngineSet, EngineState};

/// Most particles one emitter keeps alive at once.
const MAX_PARTICLES: usize = 400;
/// Materials per emitter, from the start of a particle's life to its end.
const STAGES: usize = 4;

pub struct EffectsPlugin;

impl Plugin for EffectsPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Emitters>()
            .init_resource::<StageMaterials>()
            .add_plugins((crate::light_shaders::LightShadersPlugin, crate::shadow_hold::ShadowHoldPlugin))
            .add_systems(Startup, setup_effect_meshes)
            .add_systems(Update, update_particles.after(EngineSet::Sync));
        crate::highlights::build(app);
    }
}

#[derive(Resource)]
struct EffectMeshes {
    puff: Handle<Mesh>,
    cube: Handle<Mesh>,
    /// A one-stud square facing +Z, for particles with a picture.
    card: Handle<Mesh>,
}

fn setup_effect_meshes(mut commands: Commands, mut meshes: ResMut<Assets<Mesh>>) {
    commands.insert_resource(EffectMeshes {
        puff: meshes.add(Sphere::new(0.5).mesh().ico(1).expect("a low ico sphere is valid")),
        cube: meshes.add(Cuboid::new(1.0, 1.0, 1.0)),
        card: meshes.add(Rectangle::new(1.0, 1.0)),
    });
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
        self.loads.get(&key, move || {
            let sampler = ImageSampler::Descriptor(ImageSamplerDescriptor {
                address_mode_u: ImageAddressMode::Repeat,
                address_mode_v: ImageAddressMode::Repeat,
                ..ImageSamplerDescriptor::linear()
            });
            let bytes = crate::pictures::bytes_for(&owned)?;
            Some((crate::pictures::decode_for_view(&bytes, sampler)?, 0))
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
#[derive(Debug, Clone, Copy, PartialEq)]
struct Look {
    start: Vec3,
    end: Vec3,
    alpha: (f32, f32),
    /// 0 is lit like a part; 1 glows.
    glow: f32,
    cube: bool,
}

/// What an emitter does, read from its instance each frame.
#[derive(Debug, Clone)]
struct Settings {
    rate: f32,
    life: (f32, f32),
    speed: (f32, f32),
    /// Degrees away from straight out.
    spread: f32,
    size: (f32, f32),
    accel: Vec3,
    drag: f32,
    wind: Vec3,
    look: Look,
    /// Where particles start: a box (centre, half size, rotation).
    origin: (Vec3, Vec3, Quat),
    /// The direction particles leave in.
    up: Vec3,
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

/// Where an effect inside `parent` comes from: a part's box, or an attachment's point.
fn origin_of(tree: &InstanceTree, parent: InstanceId) -> Option<((Vec3, Vec3, Quat), Vec3)> {
    let class = tree.class(parent).ok()?;
    if class == ClassKind::Attachment {
        let (point, part) = crate::movers::attachment_world(tree, parent)?;
        let rot =
            crate::physics::orientation_quat(tree.get_vec3(part, Property::Orientation).unwrap_or_default());
        return Some(((to_bevy(point), Vec3::ZERO, rot), rot * Vec3::Y));
    }
    if !class.is_physical() {
        return None;
    }
    let pos = to_bevy(tree.get_vec3(parent, Property::Position)?);
    let half = to_bevy(tree.get_vec3(parent, Property::Size)?) / 2.0;
    let rot =
        crate::physics::orientation_quat(tree.get_vec3(parent, Property::Orientation).unwrap_or_default());
    Some(((pos, half, rot), rot * Vec3::Y))
}

/// The revisions of an emitter and of everything that says where it is, and
/// the wind.
type SettingsKey = ([u64; 4], [u32; 3]);

/// What [`settings`] come out the same for. (A revision is never used twice,
/// so another parent shows too.)
fn settings_key(tree: &InstanceTree, id: InstanceId, wind: Vec3) -> SettingsKey {
    let mut revisions = [0; 4];
    let mut next = Some(id);
    for revision in &mut revisions {
        let Some(id) = next else { break };
        *revision = tree.revision(id).unwrap_or(0);
        // An emitter is on a part, or on an attachment on one.
        let above = *revision != 0 && tree.class(id).is_ok_and(|c| !c.is_physical());
        next = above.then(|| tree.parent(id).ok().flatten()).flatten();
    }
    (revisions, wind.to_array().map(f32::to_bits))
}

fn settings(tree: &InstanceTree, id: InstanceId, class: ClassKind, wind: Vec3) -> Option<Settings> {
    let parent = tree.parent(id).ok()??;
    let ((centre, half, rot), up) = origin_of(tree, parent)?;
    let pace = kept_number(tree, id, "TimeScale").unwrap_or(1.0).clamp(0.0, 1.0);
    let locked =
        matches!(tree.get_extra(id, "LockedToPart"), Ok(Some(playlibre_instance::PropertyValue::Bool(true))));
    let up = if class == ClassKind::ParticleEmitter
        && tree.get_extra(id, "EmissionDirection").ok().flatten().is_some()
    {
        rot * face_dir(kept_number(tree, id, "EmissionDirection"))
    } else {
        up
    };
    Some(match class {
        ClassKind::ParticleEmitter => {
            let spread = tree.get_vec2(id, Property::SpreadAngle).unwrap_or_default();
            let size = num(tree, id, Property::EffectSize, 1.0);
            let c = colour(tree, id, Property::Color);
            let alpha = 1.0 - num(tree, id, Property::Transparency, 0.0);
            Settings {
                rate: num(tree, id, Property::Rate, 20.0),
                life: range(tree, id, Property::Lifetime),
                speed: range(tree, id, Property::Speed),
                spread: spread.x.abs().max(spread.y.abs()),
                size: (size, size),
                accel: to_bevy(tree.get_vec3(id, Property::Acceleration).unwrap_or_default()),
                drag: num(tree, id, Property::Drag, 0.0),
                wind: match tree.get_extra(id, "WindAffectsDrag") {
                    Ok(Some(playlibre_instance::PropertyValue::Bool(true))) => wind,
                    _ => Vec3::ZERO,
                },
                look: Look {
                    start: c,
                    end: c,
                    alpha: (alpha, alpha),
                    glow: num(tree, id, Property::LightEmission, 0.0),
                    cube: false,
                },
                origin: (centre, half, rot),
                up,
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
            Settings {
                rate: 45.0,
                life: (0.5 * scale, 0.9 * scale),
                speed: (heat * 0.35, heat * 0.6),
                spread: 12.0,
                size: (size * 0.45, size * 0.1),
                accel: Vec3::Y * heat * 0.4,
                drag: 0.5,
                wind,
                look: Look {
                    start: colour(tree, id, Property::Color),
                    end: colour(tree, id, Property::SecondaryColor),
                    alpha: (0.9, 0.35),
                    glow: 1.0,
                    cube: false,
                },
                origin: (centre, Vec3::new(half.x, 0.0, half.z) * 0.4, rot),
                up: Vec3::Y,
                pace,
                locked: false,
                picture: None,
                flipbook: Flipbook::NONE,
                rotation: (0.0, 0.0),
                rot_speed: (0.0, 0.0),
                facing: Facing::Camera,
            }
        }
        ClassKind::Smoke => {
            let size = num(tree, id, Property::EffectSize, 1.0).max(0.1);
            let rise = num(tree, id, Property::RiseVelocity, 1.0);
            let opacity = num(tree, id, Property::Opacity, 0.5);
            let c = colour(tree, id, Property::Color);
            Settings {
                rate: 10.0,
                life: (4.0, 6.0),
                speed: (rise * 0.8 + 0.3, rise * 1.2 + 0.6),
                spread: 18.0,
                size: (size * 0.8, size * 2.5),
                accel: Vec3::ZERO,
                drag: 0.1,
                wind,
                look: Look { start: c, end: c, alpha: (opacity * 0.8, 0.0), glow: 0.0, cube: false },
                origin: (centre, Vec3::new(half.x, 0.0, half.z) * 0.3, rot),
                up: Vec3::Y,
                pace,
                locked: false,
                picture: None,
                flipbook: Flipbook::NONE,
                rotation: (0.0, 0.0),
                rot_speed: (0.0, 0.0),
                facing: Facing::Camera,
            }
        }
        ClassKind::Sparkles => {
            let c = colour(tree, id, Property::SparkleColor);
            Settings {
                rate: 25.0,
                life: (0.6, 1.2),
                speed: (2.0, 4.0),
                spread: 180.0,
                size: (0.3, 0.1),
                accel: Vec3::ZERO,
                drag: 1.0,
                wind: Vec3::ZERO,
                look: Look { start: c, end: Vec3::ONE, alpha: (1.0, 0.3), glow: 1.0, cube: true },
                origin: (centre, half * 0.8, rot),
                up: Vec3::Y,
                pace,
                locked: false,
                picture: None,
                flipbook: Flipbook::NONE,
                rotation: (0.0, 0.0),
                rot_speed: (0.0, 0.0),
                facing: Facing::Camera,
            }
        }
        _ => return None,
    })
}

struct Particle {
    entity: Entity,
    pos: Vec3,
    vel: Vec3,
    age: f32,
    life: f32,
    spin: Quat,
    /// Which of the emitter's materials it shows (frame and stage).
    stage: usize,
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
    spare: Vec<Entity>,
    materials: Vec<Handle<StandardMaterial>>,
    look: Option<Look>,
    /// The picture its particles show and how it's cut into frames.
    card: Option<(AssetId<Image>, Flipbook)>,
    carry: f32,
    rng: u64,
    /// Where it emitted from last frame, for particles locked to it.
    last: Option<(Vec3, Quat)>,
    /// What it does, and what that was read from (see [`settings_key`]).
    settings: Option<(SettingsKey, Settings)>,
}

impl Emitter {
    fn new(id: InstanceId) -> Self {
        let seed = format!("{id}")
            .bytes()
            .fold(0x9E37_79B9_7F4A_7C15u64, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01B3));
        Self {
            particles: Vec::new(),
            spare: Vec::new(),
            materials: Vec::new(),
            look: None,
            card: None,
            carry: 0.0,
            rng: seed | 1,
            last: None,
            settings: None,
        }
    }

    /// A number in [0, 1).
    fn random(&mut self) -> f32 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        (self.rng >> 40) as f32 / (1u64 << 24) as f32
    }

    fn between(&mut self, (lo, hi): (f32, f32)) -> f32 {
        lo + (hi - lo) * self.random()
    }

    fn clear(&mut self, commands: &mut Commands) {
        for e in self.particles.drain(..).map(|p| p.entity).chain(self.spare.drain(..)) {
            commands.entity(e).despawn();
        }
        self.materials.clear();
        self.look = None;
        self.card = None;
        self.carry = 0.0;
    }
}

#[derive(Resource, Default)]
struct Emitters(HashMap<InstanceId, Emitter>);

/// A picture particle's materials: its look, picture and frame grid.
type CardKey = ([u32; 10], AssetId<Image>, u32, u32);

#[derive(Resource, Default)]
struct StageMaterials {
    by_look: HashMap<[u32; 10], Vec<Handle<StandardMaterial>>>,
    cards: HashMap<CardKey, Vec<Handle<StandardMaterial>>>,
    frame: u32,
}

impl StageMaterials {
    fn get(
        &mut self,
        look: &Look,
        materials: &mut Assets<StandardMaterial>,
    ) -> Vec<Handle<StandardMaterial>> {
        let key = look_key(look);
        self.by_look
            .entry(key)
            .or_insert_with(|| (0..STAGES).map(|i| materials.add(stage_material(look, i))).collect())
            .clone()
    }

    /// Materials for particles showing `picture` cut into `book`'s frames:
    /// every stage of frame 0, then of frame 1, and so on.
    fn cards(
        &mut self,
        look: &Look,
        picture: &Handle<Image>,
        book: &Flipbook,
        materials: &mut Assets<StandardMaterial>,
    ) -> Vec<Handle<StandardMaterial>> {
        let key = (look_key(look), picture.id(), book.columns, book.rows);
        self.cards
            .entry(key)
            .or_insert_with(|| {
                (0..book.frames())
                    .flat_map(|frame| (0..STAGES).map(move |stage| (frame, stage)))
                    .map(|(frame, stage)| {
                        let (scale, offset) = book.place(frame);
                        materials.add(StandardMaterial {
                            base_color_texture: Some(picture.clone()),
                            alpha_mode: AlphaMode::Blend,
                            cull_mode: None,
                            double_sided: true,
                            uv_transform: bevy::math::Affine2::from_scale_angle_translation(
                                scale, 0.0, offset,
                            ),
                            ..stage_material(look, stage)
                        })
                    })
                    .collect()
            })
            .clone()
    }

    fn prune(&mut self) {
        self.frame = self.frame.wrapping_add(1);
        if self.frame.is_multiple_of(300) {
            self.by_look.retain(|_, stages| stages.iter().any(crate::view::in_use));
            self.cards.retain(|_, stages| stages.iter().any(crate::view::in_use));
        }
    }
}

fn look_key(look: &Look) -> [u32; 10] {
    let q = |x: f32| (x * 512.0).round() as i32 as u32;
    [
        q(look.start.x),
        q(look.start.y),
        q(look.start.z),
        q(look.end.x),
        q(look.end.y),
        q(look.end.z),
        q(look.alpha.0),
        q(look.alpha.1),
        q(look.glow),
        look.cube as u32,
    ]
}

fn stage_material(look: &Look, stage: usize) -> StandardMaterial {
    let t = stage as f32 / (STAGES - 1) as f32;
    let c = look.start.lerp(look.end, t);
    let alpha = (look.alpha.0 + (look.alpha.1 - look.alpha.0) * t).clamp(0.0, 1.0);
    StandardMaterial {
        base_color: Color::srgba(c.x, c.y, c.z, alpha),
        emissive: LinearRgba::rgb(c.x, c.y, c.z) * (look.glow * 2.0),
        unlit: look.glow >= 0.5,
        alpha_mode: if alpha < 0.999 { AlphaMode::Blend } else { AlphaMode::Opaque },
        perceptual_roughness: 0.9,
        ..default()
    }
}

type ParticleParts<'a> = (&'a mut Transform, &'a mut MeshMaterial3d<StandardMaterial>, &'a mut Visibility);

#[allow(clippy::too_many_arguments)]
fn update_particles(
    mut engine: NonSendMut<EngineState>,
    time: Res<Time>,
    meshes: Option<Res<EffectMeshes>>,
    mut emitters: ResMut<Emitters>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut stages: ResMut<StageMaterials>,
    mut commands: Commands,
    mut drawn: Query<ParticleParts>,
    cameras: Query<&GlobalTransform, With<crate::view::CameraRig>>,
    quality: Option<Res<crate::view::GraphicsQuality>>,
    mut images: Option<ResMut<Assets<Image>>>,
    mut pictures: Local<EffectPictures>,
) {
    let Some(meshes) = meshes else { return };
    stages.prune();
    pictures.refresh(images.as_deref_mut());
    let dt = time.delta_secs().min(0.1);
    let bursts: HashMap<InstanceId, u32> = engine.emits.drain(..).fold(HashMap::new(), |mut m, (id, n)| {
        *m.entry(id).or_default() += n;
        m
    });
    let eye = cameras.iter().next().map(|t| t.translation());
    let eye_turn = cameras.iter().next().map_or(Quat::IDENTITY, |t| t.rotation());
    let reach = quality.as_ref().map_or(500.0, |q| q.particle_reach());
    let share = quality.as_ref().map_or(1.0, |q| q.particles());
    let tree = engine.tree.borrow();
    let wind = to_bevy(crate::wind::global_wind(&tree));
    let mut seen = HashSet::new();
    for class in [ClassKind::ParticleEmitter, ClassKind::Fire, ClassKind::Smoke, ClassKind::Sparkles] {
        for id in tree.descendants_of_class(tree.workspace(), class) {
            seen.insert(id);
            let enabled = tree.get_bool(id, Property::Enabled) == Some(true);
            let burst = bursts.get(&id).copied().unwrap_or(0);
            let emitter = emitters.0.entry(id).or_insert_with(|| Emitter::new(id));
            if !enabled && burst == 0 && emitter.particles.is_empty() {
                if !emitter.materials.is_empty() || !emitter.spare.is_empty() {
                    emitter.clear(&mut commands);
                }
                continue;
            }
            // (Reading what it does takes far longer than most emitters'
            // particles do, and it hardly ever changes.)
            let key = settings_key(&tree, id, wind);
            let kept = emitter.settings.take().filter(|(of, _)| *of == key).map(|(_, s)| s);
            let Some(s) = kept.or_else(|| settings(&tree, id, class, wind)) else { continue };
            let s = &emitter.settings.insert((key, s)).1.clone();
            let dt = dt * s.pace;
            let (centre, _, rot) = s.origin;
            let carried = match emitter.last.replace((centre, rot)) {
                Some((was, turned)) if s.locked => Some((was, rot * turned.inverse(), centre)),
                _ => None,
            };
            let near = eye.is_none_or(|e| e.distance_squared(s.origin.0) < reach * reach);
            let mut count = if near { burst as usize } else { 0 };
            if enabled && near {
                emitter.carry += s.rate.max(0.0) * share * dt;
                let whole = emitter.carry.floor();
                emitter.carry -= whole;
                count += whole as usize;
            }
            let mut count = count.min(MAX_PARTICLES.saturating_sub(emitter.particles.len()));
            let (picture, loading) = match (s.picture.as_deref(), images.is_some()) {
                (Some(p), true) => match pictures.get(p) {
                    crate::pictures::Got::Ready(p) => (Some(p), false),
                    crate::pictures::Got::Missing => (None, false),
                    crate::pictures::Got::Loading => (None, true),
                },
                _ => (None, false),
            };
            if loading {
                count = 0;
            }
            if emitter.particles.is_empty() && count == 0 {
                continue;
            }
            // A picture that loads draws each particle as a card showing it.
            let card = picture.as_ref().map(|p| (p.id(), s.flipbook));
            if !loading && (emitter.look != Some(s.look) || emitter.card != card) {
                let mesh_of = |look: Look, card: bool| (look.cube, card);
                if emitter
                    .look
                    .is_some_and(|l| mesh_of(l, emitter.card.is_some()) != mesh_of(s.look, card.is_some()))
                {
                    for e in emitter.spare.drain(..) {
                        commands.entity(e).despawn();
                    }
                }
                emitter.materials = match &picture {
                    Some(p) => stages.cards(&s.look, p, &s.flipbook, &mut materials),
                    None => stages.get(&s.look, &mut materials),
                };
                emitter.look = Some(s.look);
                emitter.card = card;
                for p in &mut emitter.particles {
                    p.stage = usize::MAX;
                }
            }
            let carded = emitter.card.is_some();
            let frames = if carded { s.flipbook.frames().max(1) } else { 1 };
            for _ in 0..count {
                let (centre, half, rot) = s.origin;
                let local = Vec3::new(
                    (emitter.random() * 2.0 - 1.0) * half.x,
                    (emitter.random() * 2.0 - 1.0) * half.y,
                    (emitter.random() * 2.0 - 1.0) * half.z,
                );
                let pos = centre + rot * local;
                // A direction within `spread` degrees of straight out.
                let tilt = (emitter.random() * s.spread.clamp(0.0, 180.0)).to_radians();
                let turn = emitter.random() * std::f32::consts::TAU;
                let side = s.up.any_orthonormal_vector();
                let dir = Quat::from_axis_angle(s.up, turn) * (Quat::from_axis_angle(side, tilt) * s.up);
                let vel = dir * emitter.between(s.speed);
                let life = emitter.between(s.life).max(0.05);
                let spin = Quat::from_euler(
                    EulerRot::YXZ,
                    emitter.random() * 6.3,
                    emitter.random() * 6.3,
                    emitter.random() * 6.3,
                );
                let transform = Transform::from_translation(pos).with_scale(Vec3::splat(s.size.0));
                let reused = emitter.spare.pop().filter(|e| {
                    let Ok((mut t, mut m, mut v)) = drawn.get_mut(*e) else { return false };
                    *t = transform;
                    m.0 = emitter.materials[0].clone();
                    *v = Visibility::Inherited;
                    true
                });
                let entity = reused.unwrap_or_else(|| {
                    let mesh = if carded {
                        meshes.card.clone()
                    } else if s.look.cube {
                        meshes.cube.clone()
                    } else {
                        meshes.puff.clone()
                    };
                    commands
                        .spawn((
                            Mesh3d(mesh),
                            MeshMaterial3d(emitter.materials[0].clone()),
                            transform,
                            bevy::light::NotShadowCaster,
                        ))
                        .id()
                });
                let rate = emitter.between(s.flipbook.rate);
                let first =
                    if s.flipbook.start_random { (emitter.random() * frames as f32) as u32 } else { 0 };
                let seed = (emitter.random() * u32::MAX as f32) as u32;
                let turn = emitter.between(s.rotation);
                let turn_speed = emitter.between(s.rot_speed);
                emitter.particles.push(Particle {
                    entity,
                    pos,
                    vel,
                    age: 0.0,
                    life,
                    spin,
                    stage: usize::MAX,
                    rate,
                    first: first.min(frames - 1),
                    seed,
                    turn,
                    turn_speed,
                });
            }
            // Move, age and draw what's alive.
            let Emitter { particles, spare, materials: stages, .. } = emitter;
            particles.retain_mut(|p| {
                if let Some((was, turn, now)) = carried {
                    p.pos = now + turn * (p.pos - was);
                    p.vel = turn * p.vel;
                }
                p.age += dt;
                if p.age >= p.life {
                    if let Ok((_, _, mut v)) = drawn.get_mut(p.entity) {
                        *v = Visibility::Hidden;
                    }
                    spare.push(p.entity);
                    return false;
                }
                p.vel += s.accel * dt;
                p.vel += (s.wind - p.vel) * (s.drag * dt).min(1.0);
                p.pos += p.vel * dt;
                let t = p.age / p.life;
                // Grow or shrink through life, and shrink away at the very end.
                let mut size = s.size.0 + (s.size.1 - s.size.0) * t;
                if t > 0.85 {
                    size *= 1.0 - (t - 0.85) / 0.15;
                }
                let mut stage = ((t * STAGES as f32) as usize).min(STAGES - 1);
                let turning = if carded {
                    let frame = s.flipbook.frame(p.age, p.life, p.rate, p.first, p.seed).min(frames - 1);
                    stage += frame as usize * STAGES;
                    p.turn += p.turn_speed * dt;
                    card_turn(s.facing, eye_turn, p.vel, p.turn)
                } else {
                    p.spin
                };
                if let Ok((mut transform, mut material, _)) = drawn.get_mut(p.entity) {
                    *transform = Transform::from_translation(p.pos)
                        .with_rotation(turning)
                        .with_scale(Vec3::splat(size.max(0.001)));
                    if stage != p.stage
                        && let Some(m) = stages.get(stage)
                    {
                        material.0 = m.clone();
                    }
                }
                p.stage = stage;
                true
            });
        }
    }
    // Emitters that are gone take their particles with them.
    emitters.0.retain(|id, emitter| {
        if seen.contains(id) {
            return true;
        }
        emitter.clear(&mut commands);
        false
    });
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
    world.get_resource::<Emitters>().map_or(0, |e| e.0.values().map(|e| e.particles.len()).sum())
}

/// Whether a highlight shows through walls: its DepthMode, AlwaysOnTop (0,
/// the default) or Occluded (1), as the public API docs number them.
pub fn highlight_on_top(tree: &InstanceTree, id: InstanceId) -> bool {
    kept_number(tree, id, "DepthMode").is_none_or(|mode| mode as i64 != 1)
}
