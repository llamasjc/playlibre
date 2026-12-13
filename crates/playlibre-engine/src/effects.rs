//! Visual effects drawn by the renderer: particle emitters, fire, smoke and
//! sparkles, and highlights. They only exist on screen; the instance tree
//! holds their settings and nothing about each particle.
//!
//! Each particle is a small entity. Its colour and fade come from one of a
//! handful of materials per emitter, picked by how far through its life it
//! is, so particles never need a material of their own.

use std::collections::{HashMap, HashSet};

use bevy::prelude::*;
use bevy::render::render_resource::Face;
use playlibre_instance::{ClassKind, Color3, InstanceId, InstanceTree, PartShape, Property};

use crate::view::{EngineSet, EngineState, PartMeshes};

/// Most particles one emitter keeps alive at once.
const MAX_PARTICLES: usize = 400;
/// Materials per emitter, from the start of a particle's life to its end.
const STAGES: usize = 4;

pub struct EffectsPlugin;

impl Plugin for EffectsPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Emitters>()
            .init_resource::<StageMaterials>()
            .init_resource::<Highlights>()
            .add_systems(Startup, setup_effect_meshes)
            .add_systems(Update, (update_particles, sync_highlights).after(EngineSet::Sync));
    }
}

#[derive(Resource)]
struct EffectMeshes {
    puff: Handle<Mesh>,
    cube: Handle<Mesh>,
}

fn setup_effect_meshes(mut commands: Commands, mut meshes: ResMut<Assets<Mesh>>) {
    commands.insert_resource(EffectMeshes {
        puff: meshes.add(Sphere::new(0.5).mesh().ico(1).expect("a low ico sphere is valid")),
        cube: meshes.add(Cuboid::new(1.0, 1.0, 1.0)),
    });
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
#[derive(Debug, Clone, Copy)]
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

fn num(tree: &InstanceTree, id: InstanceId, p: Property, default: f32) -> f32 {
    tree.get_number(id, p).map_or(default, |n| n as f32)
}

fn colour(tree: &InstanceTree, id: InstanceId, p: Property) -> Vec3 {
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
    stage: usize,
}

struct Emitter {
    particles: Vec<Particle>,
    spare: Vec<Entity>,
    materials: Vec<Handle<StandardMaterial>>,
    look: Option<Look>,
    carry: f32,
    rng: u64,
    /// Where it emitted from last frame, for particles locked to it.
    last: Option<(Vec3, Quat)>,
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
            carry: 0.0,
            rng: seed | 1,
            last: None,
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
        self.carry = 0.0;
    }
}

#[derive(Resource, Default)]
struct Emitters(HashMap<InstanceId, Emitter>);

#[derive(Resource, Default)]
struct StageMaterials {
    by_look: HashMap<[u32; 10], Vec<Handle<StandardMaterial>>>,
    frame: u32,
}

impl StageMaterials {
    fn get(
        &mut self,
        look: &Look,
        materials: &mut Assets<StandardMaterial>,
    ) -> Vec<Handle<StandardMaterial>> {
        let q = |x: f32| (x * 512.0).round() as i32 as u32;
        let key = [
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
        ];
        self.by_look
            .entry(key)
            .or_insert_with(|| (0..STAGES).map(|i| materials.add(stage_material(look, i))).collect())
            .clone()
    }

    fn prune(&mut self) {
        self.frame = self.frame.wrapping_add(1);
        if self.frame.is_multiple_of(300) {
            self.by_look.retain(|_, stages| stages.iter().any(crate::view::in_use));
        }
    }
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
) {
    let Some(meshes) = meshes else { return };
    stages.prune();
    let dt = time.delta_secs().min(0.1);
    let bursts: HashMap<InstanceId, u32> = engine.emits.drain(..).fold(HashMap::new(), |mut m, (id, n)| {
        *m.entry(id).or_default() += n;
        m
    });
    let eye = cameras.iter().next().map(|t| t.translation());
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
            let Some(s) = settings(&tree, id, class, wind) else { continue };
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
            let count = count.min(MAX_PARTICLES.saturating_sub(emitter.particles.len()));
            if emitter.particles.is_empty() && count == 0 {
                continue;
            }
            if emitter.look != Some(s.look) {
                if emitter.look.is_some_and(|l| l.cube != s.look.cube) {
                    for e in emitter.spare.drain(..) {
                        commands.entity(e).despawn();
                    }
                }
                emitter.materials = stages.get(&s.look, &mut materials);
                emitter.look = Some(s.look);
                for p in &mut emitter.particles {
                    p.stage = usize::MAX;
                }
            }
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
                    let mesh = if s.look.cube { meshes.cube.clone() } else { meshes.puff.clone() };
                    commands
                        .spawn((
                            Mesh3d(mesh),
                            MeshMaterial3d(emitter.materials[0].clone()),
                            transform,
                            bevy::light::NotShadowCaster,
                        ))
                        .id()
                });
                emitter.particles.push(Particle { entity, pos, vel, age: 0.0, life, spin, stage: 0 });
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
                let stage = ((t * STAGES as f32) as usize).min(STAGES - 1);
                if let Ok((mut transform, mut material, _)) = drawn.get_mut(p.entity) {
                    *transform = Transform::from_translation(p.pos)
                        .with_rotation(p.spin)
                        .with_scale(Vec3::splat(size.max(0.001)));
                    if stage != p.stage {
                        material.0 = stages[stage].clone();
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

/// How many particles are on screen, for tests.
pub fn particle_count(world: &World) -> usize {
    world.get_resource::<Emitters>().map_or(0, |e| e.0.values().map(|e| e.particles.len()).sum())
}

// ---------------------------------------------------------------------------
// Highlights
// ---------------------------------------------------------------------------

/// Fill colour and transparency, then outline colour and transparency.
type HighlightLook = (Vec3, f32, Vec3, f32);

/// One highlight, drawn as one merged fill (and, for a few parts, one
/// merged outline) over all its parts: a dome of a thousand triangles is
/// two see-through draws instead of two thousand, and its meshes are made
/// again only when its parts change, not every frame.
struct HighlightState {
    fill: Handle<StandardMaterial>,
    outline: Handle<StandardMaterial>,
    look: HighlightLook,
    /// What the meshes were made from (0 before they were).
    print: u64,
    fill_entity: Option<Entity>,
    outline_entity: Option<Entity>,
    /// A highlight of a few parts (a character) is drawn part by part, the
    /// fill and outline of each moved with its part every frame.
    pieces: Vec<(PartShape, Entity, Entity)>,
}

impl HighlightState {
    fn clear(&mut self, commands: &mut Commands) {
        for e in [self.fill_entity.take(), self.outline_entity.take()].into_iter().flatten() {
            commands.entity(e).despawn();
        }
        self.clear_pieces(commands);
        self.print = 0;
    }

    fn clear_pieces(&mut self, commands: &mut Commands) {
        for (_, fill, outline) in self.pieces.drain(..) {
            commands.entity(fill).despawn();
            commands.entity(outline).despawn();
        }
    }
}

#[derive(Resource, Default)]
struct Highlights(HashMap<InstanceId, HighlightState>);

/// A highlighted part: its shape, and where and how big it is.
#[derive(Clone, Copy)]
struct Piece {
    shape: PartShape,
    pos: Vec3,
    rot: Quat,
    size: Vec3,
}

/// The pieces' shapes, each grown by `grow` studs, as one mesh in the
/// world's frame, and its bounds.
fn merged(
    meshes: &Assets<Mesh>,
    part_meshes: &PartMeshes,
    pieces: &[Piece],
    grow: f32,
) -> Option<(Mesh, bevy::camera::primitives::Aabb)> {
    use bevy::mesh::{Indices, PrimitiveTopology, VertexAttributeValues};
    let mut positions: Vec<[f32; 3]> = Vec::new();
    let mut normals: Vec<[f32; 3]> = Vec::new();
    let mut indices: Vec<u32> = Vec::new();
    let (mut lo, mut hi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
    for piece in pieces {
        let Some(mesh) = meshes.get(&part_meshes.get(piece.shape)) else { continue };
        let Some(VertexAttributeValues::Float32x3(points)) = mesh.attribute(Mesh::ATTRIBUTE_POSITION) else {
            continue;
        };
        let affine = Transform::from_translation(piece.pos)
            .with_rotation(piece.rot)
            .with_scale(piece.size + Vec3::splat(grow))
            .compute_affine();
        let turn = Mat3::from(affine.matrix3).inverse().transpose();
        let base = positions.len() as u32;
        for p in points {
            let at = affine.transform_point3(Vec3::from_array(*p));
            lo = lo.min(at);
            hi = hi.max(at);
            positions.push(at.to_array());
        }
        match mesh.attribute(Mesh::ATTRIBUTE_NORMAL) {
            Some(VertexAttributeValues::Float32x3(n)) if n.len() == points.len() => {
                normals
                    .extend(n.iter().map(|n| (turn * Vec3::from_array(*n)).normalize_or_zero().to_array()));
            }
            _ => normals.extend(std::iter::repeat_n([0.0, 1.0, 0.0], points.len())),
        }
        match mesh.indices() {
            Some(list) => indices.extend(list.iter().map(|i| base + i as u32)),
            None => indices.extend(base..base + points.len() as u32),
        }
    }
    if indices.is_empty() {
        return None;
    }
    let mesh = Mesh::new(PrimitiveTopology::TriangleList, bevy::asset::RenderAssetUsages::RENDER_WORLD)
        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, positions)
        .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, normals)
        .with_inserted_indices(Indices::U32(indices));
    Some((mesh, bevy::camera::primitives::Aabb::from_min_max(lo, hi)))
}

/// A fingerprint of the pieces, to tell when the meshes must be made again.
fn print_of(pieces: &[Piece], outlined: bool) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    outlined.hash(&mut h);
    for p in pieces {
        (p.shape as u8).hash(&mut h);
        for v in [p.pos.to_array(), p.size.to_array()] {
            v.map(f32::to_bits).hash(&mut h);
        }
        p.rot.to_array().map(f32::to_bits).hash(&mut h);
    }
    h.finish() | 1
}

/// How far the outline sticks out past the part, in studs.
const OUTLINE: f32 = 0.22;

fn highlight_materials(look: HighlightLook) -> (StandardMaterial, StandardMaterial) {
    let (fill, fill_t, line, line_t) = look;
    let alpha = |t: f32| (1.0 - t).clamp(0.0, 1.0);
    let mode = |a: f32| if a < 0.999 { AlphaMode::Blend } else { AlphaMode::Opaque };
    (
        StandardMaterial {
            base_color: Color::srgba(fill.x, fill.y, fill.z, alpha(fill_t)),
            unlit: true,
            // The reference platform draws a highlight after the atmosphere, so haze never fades it.
            fog_enabled: false,
            alpha_mode: mode(alpha(fill_t)),
            ..default()
        },
        StandardMaterial {
            base_color: Color::srgba(line.x, line.y, line.z, alpha(line_t)),
            unlit: true,
            fog_enabled: false,
            alpha_mode: mode(alpha(line_t)),
            // Only the inside faces of a slightly bigger copy: an outline around the part.
            cull_mode: Some(Face::Front),
            ..default()
        },
    )
}

fn sync_highlights(
    engine: NonSend<EngineState>,
    part_meshes: Option<Res<PartMeshes>>,
    mut highlights: ResMut<Highlights>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut commands: Commands,
    time: Res<Time>,
) {
    let Some(part_meshes) = part_meshes else { return };
    // (Nothing to show them on behind a loading screen.)
    if crate::view::view_hidden() {
        return;
    }
    let tree = engine.tree.borrow();
    let mut wanted: HashMap<InstanceId, (HighlightLook, Vec<InstanceId>)> = HashMap::new();
    // A force field shows as a pale shimmer over its character, drawn like a highlight.
    let shimmer = (time.elapsed_secs() * 5.0).sin() * 0.5 + 0.5;
    for id in tree.descendants_of_class(tree.workspace(), ClassKind::ForceField) {
        if tree.get_bool(id, Property::Visible) == Some(false) {
            continue;
        }
        let Some(target) = tree.parent(id).ok().flatten() else { continue };
        let mut parts = tree.descendants_of_class(target, ClassKind::Part);
        parts.retain(|p| tree.get_number(*p, Property::Transparency).unwrap_or(0.0) < 0.99);
        let look = (
            Vec3::new(0.55, 0.8, 1.0),
            0.62 + shimmer * 0.25,
            Vec3::new(0.75, 0.92, 1.0),
            0.1 + shimmer * 0.5,
        );
        wanted.insert(id, (look, parts));
    }
    for id in tree.descendants_of_class(tree.root(), ClassKind::Highlight) {
        if tree.get_bool(id, Property::Enabled) != Some(true) {
            continue;
        }
        let Some(target) = tree.get_ref(id, Property::Adornee).or_else(|| tree.parent(id).ok().flatten())
        else {
            continue;
        };
        if !tree.is_descendant_of(target, tree.workspace()).unwrap_or(false) {
            continue;
        }
        let mut parts =
            if tree.class(target).is_ok_and(|c| c.is_physical()) { vec![target] } else { Vec::new() };
        parts.extend(tree.descendants_of_class(target, ClassKind::Part));
        parts.retain(|p| tree.get_number(*p, Property::Transparency).unwrap_or(0.0) < 0.99);
        let look = (
            colour(&tree, id, Property::FillColor),
            num(&tree, id, Property::FillTransparency, 0.5),
            colour(&tree, id, Property::OutlineColor),
            num(&tree, id, Property::OutlineTransparency, 0.0),
        );
        wanted.insert(id, (look, parts));
    }
    highlights.0.retain(|id, state| {
        if wanted.contains_key(id) {
            return true;
        }
        state.clear(&mut commands);
        false
    });
    for (id, (look, parts)) in wanted {
        let state = highlights.0.entry(id).or_insert_with(|| {
            let (fill, outline) = highlight_materials(look);
            HighlightState {
                fill: materials.add(fill),
                outline: materials.add(outline),
                look,
                print: 0,
                fill_entity: None,
                outline_entity: None,
                pieces: Vec::new(),
            }
        });
        if state.look != look {
            let (fill, outline) = highlight_materials(look);
            if let Some(mut m) = materials.get_mut(&state.fill) {
                *m = fill;
            }
            if let Some(mut m) = materials.get_mut(&state.outline) {
                *m = outline;
            }
            state.look = look;
        }
        // The reference platform outlines a highlighted model once, around its silhouette.
        // Outlining each of many parts instead (a dome of a thousand
        // triangles) piles the outlines up where the parts meet, as dots
        // and seams, so a model of many parts gets the fill only.
        let outlined = parts.len() <= 16;
        let fill_grow = if outlined { 0.04 } else { 0.0 };
        let pieces: Vec<Piece> = parts
            .iter()
            .filter_map(|part| {
                Some(Piece {
                    shape: crate::view::part_shape(&tree, *part),
                    pos: to_bevy(tree.get_vec3(*part, Property::Position)?),
                    rot: crate::physics::orientation_quat(
                        tree.get_vec3(*part, Property::Orientation).unwrap_or_default(),
                    ),
                    size: to_bevy(tree.get_vec3(*part, Property::Size)?),
                })
            })
            .collect();
        if outlined {
            for e in [state.fill_entity.take(), state.outline_entity.take()].into_iter().flatten() {
                commands.entity(e).despawn();
            }
            state.print = 0;
            if state.pieces.len() != pieces.len()
                || state.pieces.iter().zip(&pieces).any(|((shape, _, _), p)| *shape != p.shape)
            {
                state.clear_pieces(&mut commands);
                for p in &pieces {
                    let mut spawn = |material: &Handle<StandardMaterial>| {
                        commands
                            .spawn((
                                Mesh3d(part_meshes.get(p.shape)),
                                MeshMaterial3d(material.clone()),
                                Transform::IDENTITY,
                                bevy::light::NotShadowCaster,
                            ))
                            .id()
                    };
                    let fill = spawn(&state.fill);
                    let outline = spawn(&state.outline);
                    state.pieces.push((p.shape, fill, outline));
                }
            }
            for ((_, fill, outline), p) in state.pieces.iter().zip(&pieces) {
                let at = |grow: f32| {
                    Transform::from_translation(p.pos)
                        .with_rotation(p.rot)
                        .with_scale(p.size + Vec3::splat(grow))
                };
                commands.entity(*fill).insert(at(fill_grow));
                commands.entity(*outline).insert(at(OUTLINE));
            }
            continue;
        }
        state.clear_pieces(&mut commands);
        let print = print_of(&pieces, outlined);
        if print == state.print {
            continue;
        }
        state.print = print;
        let fill = merged(&meshes, &part_meshes, &pieces, fill_grow);
        let outline = outlined.then(|| merged(&meshes, &part_meshes, &pieces, OUTLINE)).flatten();
        let mut show = |entity: &mut Option<Entity>,
                        made: Option<(Mesh, bevy::camera::primitives::Aabb)>,
                        material: &Handle<StandardMaterial>| {
            match (made, *entity) {
                (Some((mesh, aabb)), Some(e)) => {
                    commands.entity(e).insert((Mesh3d(meshes.add(mesh)), aabb));
                }
                (Some((mesh, aabb)), None) => {
                    *entity = Some(
                        commands
                            .spawn((
                                Mesh3d(meshes.add(mesh)),
                                MeshMaterial3d(material.clone()),
                                Transform::IDENTITY,
                                aabb,
                                bevy::light::NotShadowCaster,
                            ))
                            .id(),
                    );
                }
                (None, Some(e)) => {
                    commands.entity(e).despawn();
                    *entity = None;
                }
                (None, None) => {}
            }
        };
        show(&mut state.fill_entity, fill, &state.fill);
        show(&mut state.outline_entity, outline, &state.outline);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_highlight_of_many_parts_is_one_mesh() {
        let mut meshes = Assets::<Mesh>::default();
        let block = meshes.add(Cuboid::new(1.0, 1.0, 1.0));
        let part_meshes = PartMeshes {
            block: block.clone(),
            ball: block.clone(),
            cylinder: block.clone(),
            wedge: block.clone(),
            ball_far: block.clone(),
            cylinder_far: block.clone(),
            quad: block,
        };
        let pieces: Vec<Piece> = (0..1000)
            .map(|i| Piece {
                shape: PartShape::Block,
                pos: Vec3::new(i as f32 * 3.0, 0.0, 0.0),
                rot: Quat::IDENTITY,
                size: Vec3::new(2.0, 4.0, 2.0),
            })
            .collect();
        let (mesh, aabb) = merged(&meshes, &part_meshes, &pieces, 0.0).unwrap();
        assert_eq!(mesh.count_vertices(), 1000 * 24);
        assert_eq!(mesh.indices().unwrap().len(), 1000 * 36);
        let (lo, hi) = (Vec3::from(aabb.min()), Vec3::from(aabb.max()));
        assert!(lo.abs_diff_eq(Vec3::new(-1.0, -2.0, -1.0), 1e-4), "{lo}");
        assert!(hi.abs_diff_eq(Vec3::new(2998.0, 2.0, 1.0), 1e-4), "{hi}");
        // The meshes are made again only when a part changes.
        let print = print_of(&pieces, false);
        assert_eq!(print, print_of(&pieces, false));
        let mut moved = pieces.clone();
        moved[500].pos.y += 0.5;
        assert_ne!(print, print_of(&moved, false));
        assert_ne!(print, print_of(&pieces, true));
    }
}
