use std::collections::HashMap;

use bevy::camera::visibility::NoCpuCulling;
use bevy::ecs::system::SystemChangeTick;
use bevy::light::cascade::Cascade;
use bevy::light::{CascadeShadowConfig, Cascades, DirectionalLight, NotShadowCaster, SimulationLightSystems};
use bevy::mesh::skinning::SkinnedMesh;
use bevy::pbr::{LightEntity, MovingShadows, ViewLightEntities, ViewShadowBindings};
use bevy::prelude::*;
use bevy::render::extract_resource::{ExtractResource, ExtractResourcePlugin};
use bevy::render::render_resource::TextureId;
use bevy::render::view::{ExtractedView, RetainedViewEntity};
use bevy::render::{Render, RenderApp, RenderSystems};

use crate::between::{Between, Motion};
use crate::moving::changed;
use crate::view::CameraRig;

const LONGEST: f32 = 0.01;
const SPEED: f32 = 32.0;
const HALF_BIAS: f32 = 3.0;
const EDGE: f32 = 8.0;
const DEEPER: f32 = 0.05;
/// Seconds after which what stopped moving goes into the still maps.
const STILL: f32 = 2.0;
const LONGEST_STILL: f32 = 64.0;
/// Seconds that a still map is kept once something in it changed, and at most.
const CHANGED: f32 = 0.05;
const OLD: f32 = 1.0;
const PAD: f32 = 4.0;

pub(crate) struct ShadowHoldPlugin;

impl Plugin for ShadowHoldPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Kept>()
            .init_resource::<Held>()
            .init_resource::<Casters>()
            .init_resource::<Motion>()
            .add_systems(
                PostUpdate,
                (
                    (stir, hold)
                        .chain()
                        .after(bevy::transform::TransformSystems::Propagate)
                        .after(SimulationLightSystems::UpdateDirectionalLightCascades)
                        .before(SimulationLightSystems::UpdateLightFrusta),
                    settle.after(SimulationLightSystems::CheckLightVisibility),
                ),
            )
            .add_systems(
                Between,
                (hold, settle).chain().after(bevy::light::cascade::build_directional_light_cascades),
            );
        if app.get_sub_app(RenderApp).is_none() {
            return;
        }
        app.add_plugins(ExtractResourcePlugin::<Kept>::default());
        let Some(render) = app.get_sub_app_mut(RenderApp) else { return };
        render.add_systems(Render, skip.in_set(RenderSystems::PrepareResources));
    }
}

#[derive(Resource, Clone, Default, ExtractResource)]
#[extract_app(RenderApp)]
pub(crate) struct Kept(Vec<(Entity, Entity, u32)>);

struct Drawn {
    cascade: Cascade,
    age: f32,
    /// Whether it was drawn in this frame.
    fresh: bool,
    /// The age of the map of what moves, if there is anything in it.
    moving: Option<f32>,
}

type Holds = HashMap<(Entity, Entity), Vec<Drawn>>;

#[derive(Resource, Default)]
pub(crate) struct Held {
    maps: Holds,
    /// Seconds since the game frame that the maps have aged by.
    aged: f32,
    step: f32,
}

struct Mover {
    entity: Entity,
    last: f32,
    /// How long it has to keep still, longer each time it moves again.
    rest: f32,
    always: bool,
}

/// What casts shadows into one piece of the view.
pub(crate) struct Casting {
    /// A bit for each entity index in the still map.
    drawn: Vec<u64>,
    count: usize,
    /// The still map is drawn again in this frame.
    renewed: bool,
    /// The still map lacks something, or has something that went away.
    stale: bool,
    /// Where what moves is, along the light's own axes.
    area: Option<(Vec2, Vec2)>,
    axes: (Vec3, Vec3),
}

impl Default for Casting {
    fn default() -> Self {
        Self {
            drawn: Vec::new(),
            count: 0,
            renewed: true,
            stale: false,
            area: None,
            axes: (Vec3::X, Vec3::Y),
        }
    }
}

impl Casting {
    pub fn renewed(&self) -> bool {
        self.renewed
    }

    /// Whether it is in the still map, or can go into it now.
    pub fn holds(&self, entity: Entity) -> bool {
        self.renewed || has(&self.drawn, entity)
    }

    /// Takes in what was found to cast shadows.
    pub fn found(&mut self, still: &[Entity], waiting: bool, area: Option<(Vec2, Vec2)>, axes: (Vec3, Vec3)) {
        if std::mem::take(&mut self.renewed) {
            self.drawn.fill(0);
            still.iter().for_each(|e| add(&mut self.drawn, *e));
            self.count = still.len();
        }
        self.stale = waiting || still.len() != self.count;
        self.area = area;
        self.axes = axes;
    }
}

fn has(bits: &[u64], entity: Entity) -> bool {
    let at = entity.index_u32() as usize;
    bits.get(at / 64).is_some_and(|word| word >> (at % 64) & 1 == 1)
}

fn add(bits: &mut Vec<u64>, entity: Entity) {
    let at = entity.index_u32() as usize;
    if bits.len() <= at / 64 {
        bits.resize(at / 64 + 1, 0);
    }
    bits[at / 64] |= 1 << (at % 64);
}

/// Which casters move. Those are drawn into maps of their own, so that the
/// maps of everything else can be kept.
#[derive(Resource, Default)]
pub(crate) struct Casters {
    clock: f32,
    swept: f32,
    /// By entity index, also of what has stopped.
    movers: Vec<Option<Mover>>,
    bits: Vec<u64>,
    /// Something left a still map or has to go into one now.
    urgent: bool,
    /// Counts up each time something starts or stops being one that moves.
    version: u32,
    pub lists: HashMap<(Entity, Entity), Vec<Casting>>,
}

impl Casters {
    pub fn version(&self) -> u32 {
        self.version
    }

    pub fn moves(&self, entity: Entity) -> bool {
        has(&self.bits, entity)
    }

    fn moved(&mut self, entity: Entity, always: bool, away: bool) {
        let at = entity.index_u32() as usize;
        if self.movers.len() <= at {
            self.movers.resize_with(at + 1, || None);
        }
        let moves = self.moves(entity);
        let last = self.clock;
        match &mut self.movers[at] {
            Some(mover) if mover.entity == entity => {
                mover.last = last;
                mover.always |= always;
                if !moves {
                    mover.rest = (mover.rest * 2.0).min(LONGEST_STILL);
                }
            }
            slot => *slot = Some(Mover { entity, last, rest: STILL, always }),
        }
        if !moves {
            add(&mut self.bits, entity);
            self.version = self.version.wrapping_add(1);
            self.urgent |= away && self.lists.values().flatten().any(|l| has(&l.drawn, entity));
        }
    }

    fn sweep(&mut self) {
        if self.clock - self.swept < STILL * 0.5 {
            return;
        }
        self.swept = self.clock;
        for (n, word) in self.bits.iter_mut().enumerate() {
            let mut left = *word;
            while left != 0 {
                let bit = left.trailing_zeros() as usize;
                left &= left - 1;
                let rests = self.movers[n * 64 + bit]
                    .as_ref()
                    .is_none_or(|m| !m.always && self.clock - m.last > m.rest);
                if rests {
                    *word &= !(1 << bit);
                    self.version = self.version.wrapping_add(1);
                    self.urgent = true;
                }
            }
        }
    }
}

type Caster<'w> = (Entity, Ref<'w, GlobalTransform>, Ref<'w, Mesh3d>, Has<SkinnedMesh>);
type Casts = (Without<NotShadowCaster>, Without<DirectionalLight>, Without<NoCpuCulling>);

fn stir(
    time: Res<Time<Real>>,
    now: SystemChangeTick,
    mut casters: ResMut<Casters>,
    things: Query<Caster<'static>, Casts>,
    mut found: Local<Vec<Entity>>,
) {
    casters.clock += time.delta_secs();
    for (entities, places, meshes, skinned) in things.contiguous_iter().into_iter().flatten() {
        if skinned {
            entities.iter().for_each(|e| casters.moved(*e, true, true));
            continue;
        }
        found.clear();
        changed(entities, places.changed_ticks_slice(), &now, &mut found);
        found.drain(..).for_each(|e| casters.moved(e, false, true));
        changed(entities, meshes.changed_ticks_slice(), &now, &mut found);
        found.drain(..).for_each(|e| casters.moved(e, false, false));
    }
    casters.sweep();
}

fn longest(texel: f32) -> f32 {
    (HALF_BIAS * texel / SPEED).min(LONGEST)
}

fn deepened(mut cascade: Cascade) -> Cascade {
    let r = cascade.clip_from_cascade.z_axis.z;
    if !r.is_finite() || r <= 0.0 {
        return cascade;
    }
    let pad = DEEPER / r;
    let share = 1.0 / (1.0 + 2.0 * DEEPER);
    let shift = 1.0 - share - r * share * pad;
    let clip = &mut cascade.clip_from_world;
    for column in [&mut clip.x_axis, &mut clip.y_axis, &mut clip.z_axis, &mut clip.w_axis] {
        column.z *= share;
    }
    clip.w_axis.z += shift;
    cascade.clip_from_cascade.z_axis.z = r * share;
    cascade.world_from_cascade.w_axis += cascade.world_from_cascade.z_axis * pad;
    cascade
}

fn covers(kept: &Cascade, new: &Cascade, corners: &[Vec3]) -> bool {
    let (a, b) = (&kept.world_from_cascade, &new.world_from_cascade);
    if kept.texel_size != new.texel_size || a.x_axis != b.x_axis || a.z_axis != b.z_axis {
        return false;
    }
    let edge = 1.0 - EDGE * kept.texel_size * kept.clip_from_cascade.x_axis.x;
    corners.iter().all(|c| {
        let p = kept.clip_from_world.transform_point3(*c);
        p.x.abs() <= edge && p.y.abs() <= edge && (0.0..=1.0).contains(&p.z)
    })
}

type Sun = (
    Entity,
    &'static DirectionalLight,
    &'static CascadeShadowConfig,
    &'static mut Cascades,
    Has<MovingShadows>,
);

pub(crate) fn hold(
    time: Res<Time<Real>>,
    cameras: Query<(Entity, &GlobalTransform, &Projection, &Camera), With<CameraRig>>,
    mut lights: Query<Sun>,
    mut held: ResMut<Held>,
    mut casters: ResMut<Casters>,
    mut kept: ResMut<Kept>,
    motion: Res<Motion>,
) {
    kept.0.clear();
    let mut before = std::mem::take(&mut held.maps);
    let aged = std::mem::replace(&mut held.aged, motion.since());
    let step = if motion.since() > 0.0 { motion.since() - aged } else { (time.delta_secs() - aged).max(0.0) };
    held.step = step;
    let urgent = std::mem::take(&mut casters.urgent);
    for (light, sun, config, mut cascades, split) in &mut lights {
        if !sun.shadow_maps_enabled {
            continue;
        }
        for (view, place, projection, camera) in &cameras {
            if !camera.is_active {
                continue;
            }
            let Some(wanted) = cascades.cascades.get_mut(&view) else { continue };
            let mut old = before.remove(&(light, view)).unwrap_or_default();
            for d in &mut old {
                d.age += step;
            }
            let lists = casters.lists.get_mut(&(light, view));
            let stale = |i: usize| lists.as_ref().and_then(|l| l.get(i)).is_some_and(|l| l.stale);
            let limit = |i: usize| {
                let short = longest(wanted[i].texel_size);
                if !split {
                    short
                } else if stale(i) {
                    CHANGED.max(short)
                } else {
                    OLD
                }
            };
            let same = old.len() == wanted.len();
            let world = place.to_matrix();
            let overlap = 1.0 - config.overlap_proportion;
            let fits: Vec<bool> = wanted
                .iter()
                .enumerate()
                .map(|(i, new)| {
                    let near = if i == 0 { config.minimum_distance } else { overlap * config.bounds[i - 1] };
                    let corners = projection
                        .get_frustum_corners(-near, -config.bounds[i])
                        .map(|c| world.transform_point3(c.into()));
                    same && !(split && urgent)
                        && old[i].age < 1.5 * limit(i)
                        && covers(&old[i].cascade, new, &corners)
                })
                .collect();
            let next = if fits.iter().all(|f| *f) {
                (0..wanted.len())
                    .map(|i| (i, old[i].age / limit(i).max(1e-6)))
                    .filter(|(_, late)| *late >= 1.0)
                    .max_by(|a, b| a.1.total_cmp(&b.1))
                    .map(|(i, _)| i)
            } else {
                None
            };
            let mut now = Vec::with_capacity(wanted.len());
            let mut old = old.into_iter();
            for (i, cascade) in wanted.iter_mut().enumerate() {
                let was = old.next();
                match was {
                    Some(was) if fits[i] && next != Some(i) => {
                        *cascade = was.cascade.clone();
                        kept.0.push((light, view, i as u32));
                        now.push(Drawn { fresh: false, ..was });
                    }
                    _ => {
                        *cascade = deepened(cascade.clone());
                        now.push(Drawn { cascade: cascade.clone(), age: 0.0, fresh: true, moving: None });
                    }
                }
            }
            // (The frames between draw what the last game frame found.)
            if motion.since() == 0.0 {
                for (list, map) in lists.into_iter().flatten().zip(&now) {
                    list.renewed |= map.fresh;
                }
            }
            held.maps.insert((light, view), now);
        }
    }
    let maps = &held.maps;
    casters.lists.retain(|key, _| maps.contains_key(key));
}

/// The corners in a map of what moves, packed as the shader wants them.
fn area(cascade: &Cascade, casting: &Casting) -> Option<UVec2> {
    let (mut low, mut high) = casting.area?;
    let turn = &cascade.world_from_cascade;
    let (x, y) = casting.axes;
    if !(high - low).is_finite() || turn.x_axis.truncate() != x || turn.y_axis.truncate() != y {
        return Some(UVec2::new(0, u32::MAX));
    }
    let pad = PAD + EDGE * cascade.texel_size;
    low -= pad;
    high += pad;
    let at = |p: Vec2| {
        let clip = cascade.clip_from_world.transform_point3(x * p.x + y * p.y);
        (clip.xy() * Vec2::new(0.5, -0.5) + 0.5).clamp(Vec2::ZERO, Vec2::ONE)
    };
    let (a, b) = (at(low), at(high));
    let (low, high) = (a.min(b), a.max(b));
    if low.x >= high.x || low.y >= high.y {
        return None;
    }
    let pack = |v: Vec2| v.x as u32 | (v.y as u32) << 16;
    Some(UVec2::new(pack((low * 65535.0).floor()), pack((high * 65535.0).ceil())))
}

fn settle(
    mut held: ResMut<Held>,
    mut kept: ResMut<Kept>,
    casters: Res<Casters>,
    mut lights: Query<&mut MovingShadows>,
) {
    let step = held.step;
    for mut moving in &mut lights {
        moving.areas.clear();
    }
    for ((light, view), maps) in &mut held.maps {
        let Ok(mut moving) = lights.get_mut(*light) else { continue };
        let lists = casters.lists.get(&(*light, *view));
        let areas: Vec<Option<UVec2>> =
            maps.iter().enumerate().map(|(i, map)| area(&map.cascade, lists?.get(i)?)).collect();
        let late = |map: &Drawn| map.moving.map_or(9.0, |age| (age + step) / longest(map.cascade.texel_size));
        let next = maps
            .iter()
            .enumerate()
            .filter(|(i, _)| areas[*i].is_some())
            .map(|(i, map)| (i, late(map)))
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .filter(|(_, late)| *late >= 1.0)
            .map(|(i, _)| i);
        for (i, map) in maps.iter_mut().enumerate() {
            let skip = areas[i].is_none() || !map.fresh && next != Some(i) && late(map) < 1.5;
            if skip {
                kept.0.push((*light, *view, (areas.len() + i) as u32));
            }
            map.moving = match (areas[i], skip) {
                (None, _) => None,
                (_, true) => map.moving.map(|age| age + step),
                _ => Some(0.0),
            };
        }
        moving.areas.insert(*view, areas.into_iter().map(Option::unwrap_or_default).collect());
    }
}

fn skip(
    kept: Res<Kept>,
    mut views: Query<(&mut ViewLightEntities, &ViewShadowBindings)>,
    lights: Query<&ExtractedView, With<LightEntity>>,
    mut drawn: Local<HashMap<RetainedViewEntity, TextureId>>,
) {
    let mut before = std::mem::take(&mut *drawn);
    for (mut cascades, maps) in &mut views {
        let map = maps.directional_light_depth_texture.id();
        cascades.lights.retain(|light| {
            let Ok(view) = lights.get(*light) else { return true };
            let id = view.retained_view_entity;
            let same = before.remove(&id) == Some(map);
            drawn.insert(id, map);
            let keep = id
                .auxiliary_entity
                .is_some_and(|camera| kept.0.contains(&(id.main_entity.id(), camera.id(), id.subview_index)));
            !(same && keep)
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cascade(center: Vec3, texel: f32) -> Cascade {
        let turn = Mat4::from_quat(Quat::from_rotation_x(-1.0));
        let world_from_cascade = Mat4::from_translation(center) * turn;
        let size = texel * 2048.0;
        let clip_from_cascade = Mat4::from_cols(
            Vec4::new(2.0 / size, 0.0, 0.0, 0.0),
            Vec4::new(0.0, 2.0 / size, 0.0, 0.0),
            Vec4::new(0.0, 0.0, 0.01, 0.0),
            Vec4::new(0.0, 0.0, 1.0, 1.0),
        );
        Cascade {
            world_from_cascade,
            clip_from_cascade,
            clip_from_world: clip_from_cascade * world_from_cascade.inverse(),
            texel_size: texel,
        }
    }

    #[test]
    fn a_deeper_map_has_the_same_edges_and_more_room() {
        let plain = cascade(Vec3::new(4.0, 30.0, -7.0), 0.1);
        let deep = deepened(plain.clone());
        let whole = deep.clip_from_cascade * deep.world_from_cascade.inverse();
        assert!(whole.abs_diff_eq(deep.clip_from_world, 1e-4));
        for z in [0.0, -50.0, -100.0] {
            let p = plain.world_from_cascade.transform_point3(Vec3::new(20.0, -9.0, z));
            let (a, b) =
                (plain.clip_from_world.transform_point3(p), deep.clip_from_world.transform_point3(p));
            assert!((a.xy() - b.xy()).length() < 1e-5);
            assert!(b.z > 0.04 && b.z < 0.96, "{b}");
        }
    }

    #[test]
    fn a_map_is_kept_only_while_the_view_stays_inside_it() {
        let kept = deepened(cascade(Vec3::ZERO, 0.1));
        let at = |x: f32, z: f32| kept.world_from_cascade.transform_point3(Vec3::new(x, 0.0, z));
        assert!(covers(&kept, &cascade(Vec3::X, 0.1), &[at(0.0, -5.0), at(101.0, -90.0)]));
        assert!(!covers(&kept, &cascade(Vec3::X, 0.1), &[at(102.2, -5.0)]));
        assert!(!covers(&kept, &cascade(Vec3::X, 0.1), &[at(0.0, -120.0)]));
        assert!(!covers(&kept, &cascade(Vec3::X, 0.2), &[at(0.0, -5.0)]));
    }

    fn things() -> [Entity; 3] {
        let mut world = World::new();
        [(); 3].map(|()| world.spawn_empty().id())
    }

    #[test]
    fn what_stops_moving_goes_back_to_the_still_map() {
        let [a, b, _] = things();
        let mut casters = Casters::default();
        casters.moved(a, false, true);
        casters.moved(b, true, true);
        assert!(casters.moves(a) && casters.moves(b) && !casters.urgent);
        casters.clock = STILL + 0.1;
        casters.sweep();
        assert!(!casters.moves(a) && casters.moves(b) && casters.urgent);
        casters.urgent = false;
        let mut list = Casting::default();
        list.found(&[a], false, None, (Vec3::X, Vec3::Y));
        casters.lists.insert((b, b), vec![list]);
        casters.moved(a, false, true);
        assert!(casters.moves(a) && casters.urgent);
        casters.clock += STILL * 1.5;
        casters.sweep();
        assert!(casters.moves(a), "it has to rest for longer now");
    }

    #[test]
    fn new_things_wait_beside_the_still_map() {
        let [a, b, c] = things();
        let axes = (Vec3::X, Vec3::Y);
        let mut list = Casting::default();
        assert!(list.holds(a));
        list.found(&[a, b], false, None, axes);
        assert!(list.holds(a) && list.holds(b) && !list.holds(c) && !list.stale);
        list.found(&[a, b], true, None, axes);
        assert!(list.stale);
        list.found(&[a], false, None, axes);
        assert!(list.stale);
        list.renewed = true;
        assert!(list.holds(c));
        list.found(&[a, c], false, None, axes);
        assert!(!list.holds(b) && !list.stale);
    }

    #[test]
    fn the_area_has_everything_that_moves() {
        let map = cascade(Vec3::ZERO, 0.1);
        let axes = (map.world_from_cascade.x_axis.truncate(), map.world_from_cascade.y_axis.truncate());
        let find = |area, axes| super::area(&map, &Casting { area, axes, ..default() });
        assert_eq!(find(None, axes), None);
        assert_eq!(find(Some((Vec2::splat(500.0), Vec2::splat(510.0))), axes), None);
        let some = find(Some((Vec2::new(10.0, -40.0), Vec2::new(12.0, -30.0))), axes).unwrap();
        let un = |v: u32| Vec2::new((v & 0xffff) as f32, (v >> 16) as f32) / 65535.0;
        let at = |x: f32, y: f32| Vec2::new(0.5 + x / 204.8, 0.5 - y / 204.8);
        assert!(un(some.x).cmplt(at(10.0, -30.0)).all() && un(some.y).cmpgt(at(12.0, -40.0)).all());
        assert!((un(some.y) - un(some.x)).max_element() < 0.12);
        let whole = Some(UVec2::new(0, u32::MAX));
        assert_eq!(find(Some((Vec2::ZERO, Vec2::ONE)), (Vec3::X, Vec3::Y)), whole);
        assert_eq!(find(Some((Vec2::NEG_INFINITY, Vec2::INFINITY)), axes), whole);
    }

    #[test]
    fn slow_frames_always_draw_shadows_again() {
        for texel in [0.02, 0.1, 0.5, 2.0] {
            assert!(1.5 * longest(texel) < 1.0 / 60.0);
        }
    }
}
