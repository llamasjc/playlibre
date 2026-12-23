//! Works out what the cameras and the sun can see.
//!
//! Bevy's systems for this look at every part several times a frame: to
//! forget what was seen, to look from each view, and to hide what nobody saw.
//! In a big map nearly every part is hidden, being drawn as a piece of a
//! cluster instead. The systems here pass over runs of hidden parts with one
//! quick look, and remember what was seen last frame, so only what came into
//! view or left it is written to. Where the others are is remembered too, as
//! a ball round each and one round each run, so a view needs only a few sums
//! to leave out most of the map. That is little enough for one thread. The
//! answers are the same as Bevy's.

use std::any::TypeId;

use bevy::camera::primitives::{Aabb, CascadesFrusta, Frustum, Sphere};
use bevy::camera::visibility::{
    CascadesVisibleEntities, CubemapVisibleEntities, NoCpuCulling, NoFrustumCulling, RenderLayers,
    VisibilityClass, VisibilityRange, VisibilitySystems, VisibleEntities, VisibleEntityRanges,
    VisibleMeshEntities, check_visibility_cpu_culling, check_visibility_ranges,
};
use bevy::ecs::change_detection::Tick;
use bevy::ecs::schedule::ScheduleCleanupPolicy::RemoveSystemsOnly;
use bevy::ecs::schedule::{MultiThreadedExecutor, ScheduleLabel};
use bevy::ecs::system::SystemChangeTick;
use bevy::light::{
    Cascades, NotShadowCaster, SimulationLightSystems, check_dir_light_mesh_visibility,
    update_directional_light_frusta,
};
use bevy::math::{Affine3A, Vec4};
use bevy::pbr::MovingShadows;
use bevy::prelude::*;

use crate::moving::changed;
use crate::shadow_hold::Casters;

/// Parts looked at together: a run where all are hidden is passed over.
const RUN: usize = 64;

/// What was seen this frame, by any camera or light.
#[derive(Resource, Default)]
struct Seen {
    /// A bit for each entity index.
    bits: Vec<u64>,
    /// The same as a list, each once.
    list: Vec<Entity>,
    /// The list of the frame before.
    before: Vec<Entity>,
    /// Scratch: what was seen and isn't marked as visible yet.
    new: Vec<Entity>,
    balls: Balls,
    /// What was in view of each camera.
    views: bevy::platform::collections::HashMap<Entity, Cast>,
    /// What was in each view of each sun.
    casts: bevy::platform::collections::HashMap<(Entity, Entity), Cast>,
}

impl Seen {
    fn has(&self, entity: Entity) -> bool {
        let at = entity.index_u32() as usize;
        self.bits.get(at / 64).is_some_and(|word| word >> (at % 64) & 1 == 1)
    }

    fn add(&mut self, entity: Entity) {
        let at = entity.index_u32() as usize;
        if self.bits.len() <= at / 64 {
            self.bits.resize(at / 64 + 1, 0);
        }
        let (word, bit) = (&mut self.bits[at / 64], 1 << (at % 64));
        if *word & bit == 0 {
            *word |= bit;
            self.list.push(entity);
        }
    }
}

/// How far a ball has to be on one side of a plane for that to be sure, for
/// rounding. Whatever is closer gets Bevy's own test.
const MARGIN: f32 = 0.05;

/// Balls round everything that isn't hidden, by table and place in it.
///
/// Between frames next to nothing moves, so they are kept as long as the same
/// entities are in a run and none of them changed.
#[derive(Default)]
struct Balls {
    tables: Vec<Table>,
    /// Counts up each time the entities in a run change.
    stamp: u32,
}

#[derive(Default)]
struct Table {
    /// Where its entities are in memory. No two tables share that, and while
    /// a frame's views are looked from it stays the same.
    at: usize,
    /// What the balls were made for. On its own, as all of it is read in each
    /// frame and the balls only when something is near an edge of the view.
    entities: Vec<Entity>,
    runs: Vec<Run>,
    /// The runs that have something in them that isn't hidden.
    used: Vec<u32>,
    /// For each run, [`Balls::stamp`] when its entities last changed.
    stamps: Vec<u32>,
}

struct Run {
    /// [`Table::stamps`] when it was measured.
    stamp: u32,
    /// A bit for each one that isn't hidden. Only those are in the lists
    /// below, one after the other.
    shown: u64,
    x: [f32; RUN],
    y: [f32; RUN],
    z: [f32; RUN],
    /// Endless for what has no box, so it is never surely in or out.
    radius: [f32; RUN],
    /// A ball round all of them.
    center: Vec3,
    reach: f32,
}

impl Default for Run {
    fn default() -> Self {
        Self {
            stamp: 0,
            shown: 0,
            x: [0.0; RUN],
            y: [0.0; RUN],
            z: [0.0; RUN],
            radius: [0.0; RUN],
            center: Vec3::ZERO,
            reach: 0.0,
        }
    }
}

/// What came of testing a run: a bit for each in the order of the run.
#[derive(Clone, Copy)]
struct Found {
    /// Surely in view.
    sure: u64,
    /// Close to an edge.
    unsure: u64,
}

impl Found {
    const NONE: Self = Self { sure: 0, unsure: 0 };
}

impl Balls {
    /// The table that these are all the entities of.
    fn of(&self, entities: &[Entity]) -> Option<&Table> {
        self.tables.iter().find(|table| table.at == entities.as_ptr() as usize)
    }

    /// Brings the balls of the table that is number `n` up to date.
    fn refresh(
        &mut self,
        n: usize,
        now: &SystemChangeTick,
        entities: &[Entity],
        shown: &[InheritedVisibility],
        places: (&[GlobalTransform], &[Tick]),
        boxes: Option<(&[Aabb], &[Tick])>,
    ) {
        if self.tables.len() <= n {
            self.tables.resize_with(n + 1, Table::default);
        }
        let table = &mut self.tables[n];
        table.at = entities.as_ptr() as usize;
        table.used.clear();
        table.entities.resize(entities.len(), Entity::PLACEHOLDER);
        table.stamps.resize(entities.len().div_ceil(RUN), 0);
        for (r, run) in shown.chunks(RUN).enumerate() {
            let shown = bits_of(run, |s| s.get());
            if shown == 0 {
                continue;
            }
            let from = r * RUN;
            let all = from..from + run.len();
            if table.entities[all.clone()] != entities[all.clone()] {
                table.entities[all.clone()].copy_from_slice(&entities[all.clone()]);
                self.stamp += 1;
                table.stamps[r] = self.stamp;
            }
            if table.runs.len() <= r {
                table.runs.resize_with(r + 1, Run::default);
            }
            table.used.push(r as u32);
            let kept = &mut table.runs[r];
            if kept.shown == shown && kept.stamp == table.stamps[r] {
                let moved = newer(&places.1[all.clone()], now)
                    | boxes.map_or(0, |(_, ticks)| newer(&ticks[all.clone()], now));
                if moved & shown != 0 {
                    kept.measure(from, moved, places.0, boxes.map(|b| b.0));
                }
                continue;
            }
            kept.shown = shown;
            kept.stamp = table.stamps[r];
            kept.measure(from, u64::MAX, places.0, boxes.map(|b| b.0));
        }
    }
}

impl Run {
    /// Measures the ones of `which` that are shown again, then the ball
    /// round them all.
    fn measure(&mut self, from: usize, which: u64, places: &[GlobalTransform], boxes: Option<&[Aabb]>) {
        for (i, bit) in bits(self.shown).enumerate().filter(|(_, bit)| which >> bit & 1 == 1) {
            let (center, radius) = match boxes {
                Some(boxes) => ball(&boxes[from + bit], &places[from + bit].affine()),
                None => (places[from + bit].translation(), f32::INFINITY),
            };
            (self.x[i], self.y[i], self.z[i], self.radius[i]) = (center.x, center.y, center.z, radius);
        }
        let (mut low, mut high) = (Vec3::INFINITY, Vec3::NEG_INFINITY);
        for i in 0..self.shown.count_ones() as usize {
            let (center, radius) = (Vec3::new(self.x[i], self.y[i], self.z[i]), self.radius[i]);
            low = low.min(center - radius);
            high = high.max(center + radius);
        }
        self.center = (low + high) * 0.5;
        self.reach = (high - low).length() * 0.5;
        // (Something without a box, or with a place that isn't a number.)
        if !self.reach.is_finite() || !self.center.is_finite() {
            (self.center, self.reach) = (Vec3::ZERO, f32::INFINITY);
        }
    }

    /// Tests them all against the planes of a view.
    fn test(&self, planes: &[Vec4]) -> Found {
        let mut least = f32::INFINITY;
        for plane in planes {
            least = least.min(plane.truncate().dot(self.center) + plane.w);
        }
        if least + self.reach < -MARGIN {
            return Found::NONE;
        }
        let count = self.shown.count_ones() as usize;
        let all = u64::MAX >> (RUN - count);
        if least - self.reach > MARGIN {
            return Found { sure: all, unsure: 0 };
        }
        // Whole steps of eight, so that the compiler can do them at once.
        // (What is left in the lists from before doesn't matter.)
        let end = count.next_multiple_of(8);
        let mut nearest = [f32::INFINITY; RUN];
        let (nearest, x, y, z) = (&mut nearest[..end], &self.x[..end], &self.y[..end], &self.z[..end]);
        for plane in planes {
            for i in 0..end {
                let away = plane.x * x[i] + plane.y * y[i] + plane.z * z[i] + plane.w;
                nearest[i] = if away < nearest[i] { away } else { nearest[i] };
            }
        }
        let mut out = [false; RUN];
        let mut sure = [false; RUN];
        for (i, radius) in self.radius[..end].iter().enumerate() {
            out[i] = nearest[i] + radius < -MARGIN;
            sure[i] = nearest[i] - radius > MARGIN;
        }
        let (out, sure) = (bits_of(&out, |o| *o) & all, bits_of(&sure, |s| *s) & all);
        Found { sure, unsure: all & !out & !sure }
    }
}

/// The smallest ball round the box when it is there.
fn ball(aabb: &Aabb, world: &Affine3A) -> (Vec3, f32) {
    let half = aabb.half_extents;
    let axes = world.matrix3;
    let (x, y, z) = (axes.x_axis * half.x, axes.y_axis * half.y, axes.z_axis * half.z);
    // (The box may lean, and then its corners aren't all as far away.)
    let corner = |c: bevy::math::Vec3A| c.length_squared();
    let far = corner(x + y + z).max(corner(x + y - z)).max(corner(x - y + z)).max(corner(x - y - z));
    (world.transform_point3a(aabb.center).into(), far.sqrt())
}

/// A bit for each that passes the test.
fn bits_of<T>(all: &[T], test: impl Fn(&T) -> bool) -> u64 {
    let mut found = 0;
    for (n, eight) in all.chunks(8).enumerate() {
        let mut bytes = [0u8; 8];
        for (byte, one) in bytes.iter_mut().zip(eight) {
            *byte = u8::from(test(one));
        }
        // Moves the lowest bit of each byte next to each other.
        let packed = u64::from_le_bytes(bytes).wrapping_mul(0x0102_0408_1020_4080) >> 56;
        found |= packed << (n * 8);
    }
    found
}

/// The places of the bits that are set.
fn bits(mut word: u64) -> impl Iterator<Item = usize> {
    std::iter::from_fn(move || {
        let at = word.trailing_zeros() as usize;
        word &= word.wrapping_sub(1);
        (at < 64).then_some(at)
    })
}

/// A bit for each that changed since the system last ran.
fn newer(ticks: &[Tick], now: &SystemChangeTick) -> u64 {
    let at = now.this_run().get();
    let age = at.wrapping_sub(now.last_run().get());
    bits_of(ticks, |t| at.wrapping_sub(t.get()) < age)
}

/// Takes the place of Bevy's own systems.
pub(crate) fn build(app: &mut App) {
    use VisibilitySystems::*;
    // (An error means that it isn't there, and then nothing needs taking out.)
    let _ = app.remove_systems_in_set(PostUpdate, VisibilityPropagate, RemoveSystemsOnly);
    let _ = app.remove_systems_in_set(PostUpdate, check_visibility_cpu_culling, RemoveSystemsOnly);
    let _ = app.remove_systems_in_set(PostUpdate, check_dir_light_mesh_visibility, RemoveSystemsOnly);
    let _ = app.remove_systems_in_set(PostUpdate, MarkNewlyHiddenEntitiesInvisible, RemoveSystemsOnly);
    app.init_resource::<Seen>().add_systems(
        PostUpdate,
        (inherit.in_set(VisibilityPropagate), hide_the_rest.in_set(MarkNewlyHiddenEntitiesInvisible)),
    );
    if app.get_schedule(Beside).is_some() {
        look_beside(app);
        return;
    }
    app.add_systems(
        PostUpdate,
        (
            look_from_cameras
                .in_set(CheckVisibility)
                .after(check_visibility_ranges)
                .before(crate::occlusion::cull),
            look_from_the_sun
                .in_set(SimulationLightSystems::CheckLightVisibility)
                .after(CalculateBounds)
                .after(bevy::transform::TransformSystems::Propagate)
                .after(SimulationLightSystems::UpdateLightFrusta)
                .after(CheckVisibility)
                .before(MarkNewlyHiddenEntitiesInvisible),
        ),
    );
}

/// Finding what is in view, on another thread, beside whatever else is in
/// here for the main thread: the screen's UI.
///
/// [`PostUpdate`] runs on one thread, as handing its many small systems to
/// others costs more than they take. Looking and the UI are its two long
/// jobs and need nothing from each other, so these alone go side by side.
/// Once it has been added, looking moves into it from `PostUpdate`, and it
/// runs from there when it is time to look.
#[derive(ScheduleLabel, Clone, Debug, PartialEq, Eq, Hash)]
pub struct Beside;

/// Adds [`Beside`]. False on devices without a processor core to spare.
pub fn add_beside(app: &mut App) -> bool {
    if !crate::aside::spare_core() {
        return false;
    }
    let mut beside = Schedule::new(Beside);
    beside.set_executor(MultiThreadedExecutor::new());
    app.add_schedule(beside);
    true
}

fn look_beside(app: &mut App) {
    let _ = app.remove_systems_in_set(PostUpdate, crate::occlusion::cull, RemoveSystemsOnly);
    app.add_systems(
        Beside,
        (
            look_from_cameras,
            crate::occlusion::cull,
            // (Also in PostUpdate, but only after this.)
            update_directional_light_frusta,
            look_from_the_sun,
        )
            .chain(),
    )
    .add_systems(
        PostUpdate,
        (|world: &mut World| world.run_schedule(Beside))
            .in_set(VisibilitySystems::CheckVisibility)
            .after(check_visibility_ranges)
            .after(SimulationLightSystems::UpdateDirectionalLightCascades)
            .after(crate::shadow_hold::hold),
    );
}

type Kept = (With<InheritedVisibility>, With<Visibility>);

/// Passes on to children whether what they hang from is shown.
fn inherit(
    now: SystemChangeTick,
    shown: Query<(Entity, Ref<Visibility>), With<InheritedVisibility>>,
    hung: Query<(Entity, Ref<ChildOf>), Kept>,
    links: Query<(Option<&ChildOf>, Option<&Children>), Kept>,
    mut states: Query<(&Visibility, &mut InheritedVisibility)>,
    mut orphaned: RemovedComponents<ChildOf>,
    mut found: Local<Vec<Entity>>,
) {
    found.clear();
    for (entities, shown) in shown.contiguous_iter().into_iter().flatten() {
        changed(entities, shown.changed_ticks_slice(), &now, &mut found);
    }
    for (entities, parents) in hung.contiguous_iter().into_iter().flatten() {
        changed(entities, parents.changed_ticks_slice(), &now, &mut found);
    }
    found.extend(orphaned.read());
    // (Whichever order these come in, one below another that changes is
    // brought up to date again from there.)
    while let Some(entity) = found.pop() {
        let Ok((parent, children)) = links.get(entity) else { continue };
        let above = parent.and_then(|p| states.get(p.parent()).ok()).is_none_or(|(_, above)| above.get());
        let Ok((visibility, mut inherited)) = states.get_mut(entity) else { continue };
        let fresh = match visibility {
            Visibility::Visible => true,
            Visibility::Hidden => false,
            Visibility::Inherited => above,
        };
        if inherited.get() != fresh {
            *inherited = if fresh { InheritedVisibility::VISIBLE } else { InheritedVisibility::HIDDEN };
            found.extend(children.into_iter().flatten());
        }
    }
}

type View = (
    Entity,
    &'static mut VisibleEntities,
    &'static Frustum,
    Option<&'static RenderLayers>,
    &'static Camera,
    Has<NoCpuCulling>,
);

type Thing = (
    Entity,
    &'static InheritedVisibility,
    &'static ViewVisibility,
    Option<&'static VisibilityClass>,
    Option<&'static RenderLayers>,
    Option<&'static Aabb>,
    Option<&'static Sphere>,
    &'static GlobalTransform,
    Has<NoFrustumCulling>,
    Has<VisibilityRange>,
);

type Placed =
    (Entity, &'static InheritedVisibility, Ref<'static, GlobalTransform>, Option<Ref<'static, Aabb>>);

/// Finds the things in view of each camera.
#[allow(clippy::type_complexity)]
fn look_from_cameras(
    now: SystemChangeTick,
    mut seen: ResMut<Seen>,
    mut views: Query<View>,
    mut things: ParamSet<(
        Query<Thing, Without<NoCpuCulling>>,
        Query<&mut ViewVisibility, Without<NoCpuCulling>>,
        Query<(), With<Mesh3d>>,
        Query<Placed, (With<ViewVisibility>, Without<NoCpuCulling>)>,
    )>,
    ranges: Option<Res<VisibleEntityRanges>>,
    mut scratch: Local<Scratch>,
) {
    let seen = &mut *seen;
    let mut balls = std::mem::take(&mut seen.balls);
    let mut tables = 0;
    for (entities, shown, places, boxes) in things.p3().contiguous_iter().into_iter().flatten() {
        let boxes = boxes.as_ref().map(|b| (&**b, b.changed_ticks_slice()));
        balls.refresh(tables, &now, entities, shown, (&places, places.changed_ticks_slice()), boxes);
        tables += 1;
    }
    balls.tables.truncate(tables);
    std::mem::swap(&mut seen.list, &mut seen.before);
    seen.list.clear();
    seen.bits.fill(0);
    seen.new.clear();
    let everywhere = RenderLayers::default();
    let mesh = TypeId::of::<Mesh3d>();
    let scratch = &mut *scratch;
    scratch.size(1);
    let mut casts = std::mem::take(&mut seen.views);
    for (view, mut visible, frustum, mask, camera, all) in &mut views {
        if !camera.is_active {
            continue;
        }
        let mask = mask.unwrap_or(&everywhere);
        // (The camera the interface is drawn over sees no layer at all.)
        if *mask == RenderLayers::none() {
            visible.clear_all();
            continue;
        }
        let plain = mask.intersects(&everywhere);
        // (Nearly everything is a mesh, so that list is kept at hand.)
        let mut meshes = std::mem::take(visible.get_mut(mesh));
        visible.clear_all();
        let cast = casts.entry(view).or_default();
        cast.check(&mut [&mut meshes]);
        // (The far side isn't looked at, and neither does Bevy.)
        let planes: [Vec4; 5] = std::array::from_fn(|n| frustum.half_spaces[n].normal_d());
        let mut n = 0;
        for (entities, shown, states, classes, layers, boxes, spheres, places, uncut, ranged) in
            things.p0().contiguous_iter().into_iter().flatten()
        {
            let found = balls.of(entities);
            let table = found.filter(|_| !uncut && !all);
            let runs = cast.runs(n, entities, 1, &mut scratch.gone);
            n += 1;
            for (r, marks) in runs.iter_mut().enumerate() {
                let from = r * RUN;
                let run = &entities[from..(from + RUN).min(entities.len())];
                let on = bits_of(&shown[from..from + run.len()], |s| s.get());
                if on == 0 && marks.empty() {
                    continue;
                }
                let stamp = found.map(|t| t.stamps[r]);
                let same = marks.same(run, stamp);
                let plain_meshes = if same { marks.plain } else { 0 };
                let (sure, unsure) = match table.filter(|_| on != 0).and_then(|t| t.runs.get(r)) {
                    Some(balls) => {
                        let found = balls.test(&planes);
                        (spread(found.sure, on), spread(found.unsure, on))
                    }
                    None if uncut || all => (on, 0),
                    None => (0, on),
                };
                let mut shown_meshes = 0;
                for at in bits(sure | unsure) {
                    let entity = run[at];
                    if (layers.is_some() || ranged || !plain)
                        && (!mask.intersects(layers.map_or(&everywhere, |l| &l[from + at]))
                            || (ranged
                                && ranges
                                    .as_ref()
                                    .is_some_and(|r| !r.entity_is_in_range_of_view(entity, view))))
                    {
                        continue;
                    }
                    if unsure >> at & 1 == 1 {
                        if let Some(boxes) = boxes {
                            let (aabb, place) = (&boxes[from + at], &places[from + at]);
                            let world = place.affine();
                            let sphere = Sphere {
                                center: world.transform_point3a(aabb.center),
                                radius: place.radius_vec3a(aabb.half_extents),
                            };
                            if !frustum.intersects_sphere(&sphere, false)
                                || !frustum.intersects_obb(aabb, &world, true, false)
                            {
                                continue;
                            }
                        } else if let Some(spheres) = spheres
                            && !frustum.intersects_sphere(&spheres[from + at], false)
                        {
                            continue;
                        }
                    }
                    seen.add(entity);
                    if !states[from + at].get() {
                        seen.new.push(entity);
                    }
                    if plain_meshes >> at & 1 == 1 {
                        shown_meshes |= 1 << at;
                        continue;
                    }
                    for class in classes.iter().flat_map(|c| c[from + at].iter()) {
                        if *class == mesh {
                            shown_meshes |= 1 << at;
                        } else {
                            visible.push(entity, *class);
                        }
                    }
                }
                marks.mark((run, same, stamp), &[shown_meshes], &mut scratch.gone, &mut scratch.new);
                if !same {
                    marks.plain =
                        classes.map_or(0, |c| bits_of(&c[from..from + run.len()], |c| c.0[..] == [mesh]));
                }
            }
        }
        cast.finish(n, &mut [&mut meshes], (&mut scratch.gone, &mut scratch.new, &mut scratch.merged));
        for list in visible.entities.values_mut() {
            list.sort_unstable();
        }
        *visible.get_mut(mesh) = meshes;
    }
    casts.retain(|_, cast| std::mem::take(&mut cast.looked));
    seen.views = casts;
    let mut states = things.p1();
    for entity in seen.new.drain(..) {
        if let Ok(mut state) = states.get_mut(entity)
            && !state.get()
        {
            *state = ViewVisibility::VISIBLE;
        }
    }
    // Lights cast shadows of meshes only, so everything else that no camera
    // sees is hidden now. The lights themselves are looked at next.
    let mut before = std::mem::take(&mut seen.before);
    let meshes = things.p2();
    let mut gone = std::mem::take(&mut seen.new);
    before.retain(|&entity| {
        let settled = !seen.has(entity) && !meshes.contains(entity);
        if settled {
            gone.push(entity);
        }
        !settled
    });
    hide(&mut things.p1(), gone.drain(..));
    (seen.before, seen.new, seen.balls) = (before, gone, balls);
}

fn hide(states: &mut Query<&mut ViewVisibility, Without<NoCpuCulling>>, gone: impl Iterator<Item = Entity>) {
    for entity in gone {
        if let Ok(mut state) = states.get_mut(entity)
            && *state != ViewVisibility::HIDDEN
        {
            *state = ViewVisibility::HIDDEN;
        }
    }
}

type Sun = (
    &'static DirectionalLight,
    &'static CascadesFrusta,
    &'static mut CascadesVisibleEntities,
    Option<&'static RenderLayers>,
    Entity,
    Option<&'static Cascades>,
    Has<MovingShadows>,
);

type Caster = (
    Entity,
    &'static InheritedVisibility,
    &'static ViewVisibility,
    Option<&'static RenderLayers>,
    Option<&'static Aabb>,
    Option<&'static GlobalTransform>,
    Has<VisibilityRange>,
    Has<NoFrustumCulling>,
);

type Casting = (Without<NotShadowCaster>, Without<DirectionalLight>, Without<NoCpuCulling>, With<Mesh3d>);

/// What was in each piece of a view of the sun last frame, so that only what
/// came in or went out is put in or taken out of its lists.
#[derive(Default)]
struct Cast {
    /// Where each table of casters was in memory.
    tables: Vec<usize>,
    /// For each table, its runs.
    runs: Vec<Vec<Marks>>,
    /// How long the lists were left.
    lengths: Vec<usize>,
    looked: bool,
}

/// What was in a run, and a bit for each place in it that was in each
/// piece's list.
#[derive(Clone)]
struct Marks {
    len: usize,
    entities: [Entity; RUN],
    pieces: Vec<u64>,
    /// The places of what is drawn only as a mesh, for a camera.
    plain: u64,
    /// The stamp of the run then.
    stamp: u32,
}

impl Cast {
    /// Starts again when the lists aren't as they were left.
    fn check(&mut self, lists: &mut [&mut Vec<Entity>]) {
        if self.lengths.len() != lists.len()
            || lists.iter().zip(&self.lengths).any(|(list, len)| list.len() != *len)
        {
            lists.iter_mut().for_each(|list| list.clear());
            *self = Self { lengths: vec![0; lists.len()], ..default() };
        }
        self.looked = true;
    }

    /// The runs of the table that is number `n` this frame.
    fn runs(
        &mut self,
        n: usize,
        entities: &[Entity],
        pieces: usize,
        gone: &mut [Vec<Entity>],
    ) -> &mut [Marks] {
        let at = entities.as_ptr() as usize;
        if self.tables.len() <= n {
            self.tables.push(at);
            self.runs.push(Vec::new());
        }
        if self.tables[n] != at {
            self.tables[n] = at;
            self.runs[n].drain(..).for_each(|marks| marks.forget(gone));
        }
        let runs = &mut self.runs[n];
        let used = entities.len().div_ceil(RUN);
        if runs.len() > used {
            runs.drain(used..).for_each(|marks| marks.forget(gone));
        }
        runs.resize_with(used, || Marks::new(pieces));
        runs
    }

    /// Forgets the tables after the first `n`, and brings the lists up to date.
    fn finish(
        &mut self,
        n: usize,
        lists: &mut [&mut Vec<Entity>],
        (gone, new, merged): (&mut [Vec<Entity>], &mut [Vec<Entity>], &mut Vec<Entity>),
    ) {
        for runs in self.runs.drain(n.min(self.runs.len())..) {
            runs.iter().for_each(|marks| marks.forget(gone));
        }
        self.tables.truncate(n);
        for (((list, gone), new), len) in lists.iter_mut().zip(gone).zip(new).zip(&mut self.lengths) {
            update(list, gone, new, merged);
            *len = list.len();
        }
    }
}

impl Marks {
    fn new(pieces: usize) -> Self {
        Self { len: 0, entities: [Entity::PLACEHOLDER; RUN], pieces: vec![0; pieces], plain: 0, stamp: 0 }
    }

    fn forget(&self, gone: &mut [Vec<Entity>]) {
        for (piece, gone) in self.pieces.iter().zip(gone) {
            gone.extend(bits(*piece).map(|at| self.entities[at]));
        }
    }

    /// Whether the same entities are in the run as last frame, from the
    /// stamp of the run where there is one.
    fn same(&self, entities: &[Entity], stamp: Option<u32>) -> bool {
        match stamp {
            Some(stamp) => self.stamp == stamp,
            None => self.len == entities.len() && self.entities[..entities.len()] == *entities,
        }
    }

    fn empty(&self) -> bool {
        self.pieces.iter().all(|piece| *piece == 0)
    }

    /// Puts down what is in each piece now, and what came in and went out.
    /// Gives the places that came in.
    fn mark(
        &mut self,
        (entities, same, stamp): (&[Entity], bool, Option<u32>),
        now: &[u64],
        gone: &mut [Vec<Entity>],
        new: &mut [Vec<Entity>],
    ) -> u64 {
        let mut fresh = 0;
        for (((piece, now), gone), new) in self.pieces.iter_mut().zip(now).zip(gone).zip(new) {
            let (out, came) = if same { (*piece & !now, now & !*piece) } else { (*piece, *now) };
            gone.extend(bits(out).map(|at| self.entities[at]));
            new.extend(bits(came).map(|at| entities[at]));
            *piece = *now;
            fresh |= came;
        }
        if !same {
            self.len = entities.len();
            self.entities[..entities.len()].copy_from_slice(entities);
            self.stamp = stamp.unwrap_or(0);
        }
        fresh
    }
}

/// Takes `gone` out of the sorted `list` and puts `new` in.
fn update(list: &mut Vec<Entity>, gone: &mut Vec<Entity>, new: &mut Vec<Entity>, scratch: &mut Vec<Entity>) {
    if gone.is_empty() && new.is_empty() {
        return;
    }
    gone.sort_unstable();
    new.sort_unstable();
    scratch.clear();
    scratch.reserve(list.len() + new.len());
    let (mut g, mut n) = (0, 0);
    for &entity in list.iter() {
        while n < new.len() && new[n] < entity {
            scratch.push(new[n]);
            n += 1;
        }
        while g < gone.len() && gone[g] < entity {
            g += 1;
        }
        if g < gone.len() && gone[g] == entity {
            g += 1;
            continue;
        }
        scratch.push(entity);
    }
    scratch.extend_from_slice(&new[n..]);
    std::mem::swap(list, scratch);
    gone.clear();
    new.clear();
}

/// Scratch for looking from the cameras and the sun.
#[derive(Default)]
struct Scratch {
    planes: Vec<[Vec4; 5]>,
    sure: Vec<u64>,
    unsure: Vec<u64>,
    gone: Vec<Vec<Entity>>,
    new: Vec<Vec<Entity>>,
    merged: Vec<Entity>,
}

impl Scratch {
    fn size(&mut self, pieces: usize) {
        for list in [&mut self.gone, &mut self.new] {
            list.resize_with(pieces, Vec::new);
            list.truncate(pieces);
        }
    }
}

/// The places of the bits of `compact`, counted among the bits of `shown`.
fn spread(compact: u64, shown: u64) -> u64 {
    if compact == 0 {
        return 0;
    }
    if compact == u64::MAX >> (RUN as u32 - shown.count_ones().max(1)) {
        return shown;
    }
    let mut placed = 0;
    for (i, at) in bits(shown).enumerate() {
        placed |= (compact >> i & 1) << at;
    }
    placed
}

/// Finds what casts a shadow into each piece of the view.
#[allow(clippy::type_complexity)]
fn look_from_the_sun(
    mut seen: ResMut<Seen>,
    mut suns: Query<Sun, Without<SpotLight>>,
    mut things: ParamSet<(Query<Caster, Casting>, Query<&mut ViewVisibility, Without<NoCpuCulling>>)>,
    ranges: Option<Res<VisibleEntityRanges>>,
    mut scratch: Local<Scratch>,
    mut casters: Option<ResMut<Casters>>,
) {
    let seen = &mut *seen;
    let scratch = &mut *scratch;
    let mut casts = std::mem::take(&mut seen.casts);
    let everywhere = RenderLayers::default();
    for (light, frusta, mut visible, mask, sun, turns, split) in &mut suns {
        visible.entities.retain(|view, _| frusta.frusta.contains_key(view));
        if !light.shadow_maps_enabled || !seen.has(sun) {
            visible.entities.clear();
            continue;
        }
        let mask = mask.unwrap_or(&everywhere);
        let plain = mask.intersects(&everywhere);
        for (view, cascades) in &frusta.frusta {
            let count = cascades.len();
            let lists = visible.entities.entry(*view).or_default();
            // What moves is in lists of its own, after the others.
            let mut casters = casters.as_deref_mut().filter(|_| split);
            let pieces = if casters.is_some() { count * 2 } else { count };
            let mut held = Vec::new();
            if let Some(casters) = &mut casters {
                held = casters.lists.remove(&(sun, *view)).unwrap_or_default();
                held.resize_with(count, Default::default);
            }
            let mut waiting = vec![false; count];
            let mut areas = vec![(Vec2::INFINITY, Vec2::NEG_INFINITY); count];
            let axes = |n: usize| {
                let turn = turns.and_then(|t| t.cascades.get(view)?.get(n));
                turn.map_or((Vec3::X, Vec3::Y), |t| {
                    (t.world_from_cascade.x_axis.truncate(), t.world_from_cascade.y_axis.truncate())
                })
            };
            let axes: Vec<(Vec3, Vec3)> = (0..count).map(axes).collect();
            if lists.len() != pieces {
                lists.clear();
                lists.resize(pieces, VisibleMeshEntities::default());
            }
            let mut lists: Vec<&mut Vec<Entity>> = lists.iter_mut().map(|list| &mut list.entities).collect();
            let cast = casts.entry((sun, *view)).or_default();
            cast.check(&mut lists);
            // (The near side isn't looked at, as what is before it still casts
            // a shadow.)
            scratch.planes.clear();
            scratch.planes.extend(
                cascades.iter().map(|frustum| [0, 1, 2, 3, 5].map(|n| frustum.half_spaces[n].normal_d())),
            );
            scratch.size(pieces);
            let mut n = 0;
            for (entities, shown, states, layers, boxes, places, ranged, uncut) in
                things.p0().contiguous_iter().into_iter().flatten()
            {
                let balls = seen.balls.of(entities);
                let table = balls.filter(|_| !uncut);
                let runs = cast.runs(n, entities, pieces, &mut scratch.gone);
                n += 1;
                for (r, marks) in runs.iter_mut().enumerate() {
                    let from = r * RUN;
                    let run = &entities[from..(from + RUN).min(entities.len())];
                    let on = bits_of(&shown[from..from + run.len()], |s| s.get());
                    if on == 0 && marks.empty() {
                        continue;
                    }
                    let stamp = balls.map(|t| t.stamps[r]);
                    let same = marks.same(run, stamp);
                    // Surely in and maybe in each piece, from the balls where
                    // they are enough to tell.
                    scratch.sure.clear();
                    scratch.unsure.clear();
                    match table.filter(|_| on != 0).and_then(|t| t.runs.get(r)) {
                        Some(balls) => {
                            for planes in &scratch.planes {
                                let found = balls.test(planes);
                                scratch.sure.push(spread(found.sure, on));
                                scratch.unsure.push(spread(found.unsure, on));
                            }
                        }
                        None if uncut => {
                            scratch.sure.resize(count, on);
                            scratch.unsure.resize(count, 0);
                        }
                        None => {
                            scratch.sure.resize(count, 0);
                            scratch.unsure.resize(count, on);
                        }
                    }
                    if layers.is_some() || ranged || !plain {
                        let any = scratch.sure.iter().chain(&scratch.unsure).fold(0, |all, b| all | b);
                        for at in bits(any) {
                            if !mask.intersects(layers.map_or(&everywhere, |l| &l[from + at]))
                                || (ranged
                                    && ranges
                                        .as_ref()
                                        .is_some_and(|r| !r.entity_is_in_range_of_view(run[at], *view)))
                            {
                                let keep = !(1u64 << at);
                                scratch.sure.iter_mut().chain(&mut scratch.unsure).for_each(|b| *b &= keep);
                            }
                        }
                    }
                    if let Some((boxes, places)) = boxes.zip(places).filter(|_| !uncut) {
                        for at in bits(scratch.unsure.iter().fold(0, |all, b| all | b)) {
                            let (aabb, world) = (&boxes[from + at], places[from + at].affine());
                            for (frustum, unsure) in cascades.iter().zip(&mut scratch.unsure) {
                                if *unsure >> at & 1 == 1
                                    && !frustum.intersects_obb(aabb, &world, false, true)
                                {
                                    *unsure &= !(1u64 << at);
                                }
                            }
                        }
                    }
                    for (sure, unsure) in scratch.sure.iter_mut().zip(&scratch.unsure) {
                        *sure |= unsure;
                    }
                    if let Some(casters) = &casters {
                        let any = scratch.sure.iter().fold(0, |all, b| all | b);
                        let moving =
                            bits(any).filter(|at| casters.moves(run[*at])).fold(0, |all, at| all | 1 << at);
                        for i in 0..count {
                            let on = scratch.sure[i];
                            let late = bits(on & !moving)
                                .filter(|at| !held[i].holds(run[*at]))
                                .fold(0, |all, at| all | 1 << at);
                            waiting[i] |= late != 0;
                            let apart = on & moving | late;
                            scratch.sure[i] = on & !apart;
                            scratch.sure.push(apart);
                            let (low, high) = &mut areas[i];
                            for at in bits(apart) {
                                let fitted = boxes.zip(places).filter(|_| !uncut);
                                let (center, radius) = fitted
                                    .map_or((Vec3::ZERO, f32::INFINITY), |(b, p)| {
                                        ball(&b[from + at], &p[from + at].affine())
                                    });
                                let at = Vec2::new(axes[i].0.dot(center), axes[i].1.dot(center));
                                (*low, *high) = (low.min(at - radius), high.max(at + radius));
                            }
                        }
                    }
                    let fresh =
                        marks.mark((run, same, stamp), &scratch.sure, &mut scratch.gone, &mut scratch.new);
                    for at in bits(fresh) {
                        if !states[from + at].get() {
                            seen.new.push(run[at]);
                        }
                    }
                }
            }
            cast.finish(n, &mut lists, (&mut scratch.gone, &mut scratch.new, &mut scratch.merged));
            if let Some(casters) = casters {
                for (n, held) in held.iter_mut().enumerate() {
                    let (low, high) = areas[n];
                    held.found(lists[n], waiting[n], (low.x <= high.x).then_some((low, high)), axes[n]);
                }
                casters.lists.insert((sun, *view), held);
            }
            for list in lists {
                list.iter().for_each(|entity| seen.add(*entity));
            }
            for list in visible.entities.get_mut(view).into_iter().flatten() {
                list.shrink();
            }
        }
    }
    casts.retain(|_, cast| std::mem::take(&mut cast.looked));
    seen.casts = casts;
    let mut states = things.p1();
    for entity in seen.new.drain(..) {
        if let Ok(mut state) = states.get_mut(entity)
            && !state.get()
        {
            *state = ViewVisibility::VISIBLE;
        }
    }
}

/// Hides what was seen last frame and isn't any more.
fn hide_the_rest(
    mut seen: ResMut<Seen>,
    lamps: Query<&CubemapVisibleEntities>,
    spots: Query<&VisibleMeshEntities>,
    mut states: Query<&mut ViewVisibility, Without<NoCpuCulling>>,
) {
    let seen = &mut *seen;
    // (Bevy looks from the other lights with shadows, and marks what it finds.)
    for list in lamps.iter().flat_map(CubemapVisibleEntities::iter).chain(&spots) {
        list.entities.iter().for_each(|entity| seen.add(*entity));
    }
    let before = std::mem::take(&mut seen.before);
    hide(&mut states, before.iter().copied().filter(|entity| !seen.has(*entity)));
    seen.before = before;
}

#[cfg(test)]
mod tests {
    use bevy::camera::CameraProjection;
    use bevy::camera::visibility::VisibilityPlugin;
    use bevy::light::check_point_light_mesh_visibility;

    use super::*;

    #[derive(Resource, Default)]
    struct News(Vec<Entity>);

    /// A world with this file's systems, and one with Bevy's.
    fn apps() -> [App; 2] {
        [true, false].map(|ours| {
            let mut app = App::new();
            app.add_plugins((TransformPlugin, VisibilityPlugin))
                .init_resource::<Assets<Mesh>>()
                .init_resource::<Assets<bevy::mesh::skinning::SkinnedMeshInverseBindposes>>()
                .init_resource::<VisibleEntityRanges>()
                .init_resource::<News>()
                .add_systems(
                    PostUpdate,
                    (
                        check_visibility_ranges
                            .in_set(VisibilitySystems::CheckVisibility)
                            .before(check_visibility_cpu_culling),
                        (check_dir_light_mesh_visibility, check_point_light_mesh_visibility)
                            .in_set(SimulationLightSystems::CheckLightVisibility)
                            .after(VisibilitySystems::CheckVisibility)
                            .before(VisibilitySystems::MarkNewlyHiddenEntitiesInvisible),
                    ),
                )
                .add_systems(Last, |mut seen: ResMut<News>, new: Query<Entity, Changed<ViewVisibility>>| {
                    seen.0 = new.iter().collect();
                    seen.0.sort_unstable();
                });
            if ours {
                app.world_mut().schedule_scope(PostUpdate, |world, s| s.initialize(world).unwrap());
                let count = |app: &App| app.get_schedule(PostUpdate).unwrap().graph().systems.len();
                let before = count(&app);
                build(&mut app);
                // (Two of them are for looking, two for hiding, one hands on.)
                assert_eq!(count(&app), before - 5 + 4, "Bevy's systems weren't found");
            }
            app
        })
    }

    fn frustum(at: &GlobalTransform, far: f32) -> Frustum {
        PerspectiveProjection { far, ..default() }.compute_frustum(at)
    }

    fn sorted_shadows(world: &World, sun: Entity) -> Vec<(Entity, Vec<Vec<Entity>>)> {
        let shadows = world.get::<CascadesVisibleEntities>(sun).unwrap();
        let mut all: Vec<_> = shadows
            .entities
            .iter()
            .map(|(view, lists)| (*view, lists.iter().map(|l| l.entities.clone()).collect()))
            .collect();
        all.sort();
        all
    }

    #[test]
    fn the_same_is_seen_as_by_bevy() {
        let mut apps = apps();
        // (Resources are entities too, and there is one more in ours.)
        let first = apps.each_mut().map(|app| {
            app.update();
            app.world_mut().spawn_empty().id().index_u32()
        });
        for (app, first_here) in apps.iter_mut().zip(first) {
            for _ in first_here..*first.iter().max().unwrap() {
                app.world_mut().spawn_empty();
            }
        }
        let mut seed = 11u32;
        let mut next = move |below: usize| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as usize % below
        };
        let mut all: Vec<Entity> = Vec::new();
        let same = |made: [Entity; 2]| {
            assert_eq!(made[0], made[1]);
            made[0]
        };
        // (The third camera is like the interface's, which sees no layer.)
        let views = [0, 1, 2].map(|n| {
            same(apps.each_mut().map(|app| {
                let camera = Camera { is_active: n == 0, ..default() };
                let layers = if n == 2 { RenderLayers::none() } else { RenderLayers::default() };
                let looks = (VisibleEntities::default(), Frustum::default());
                app.world_mut().spawn((camera, Transform::default(), layers, looks)).id()
            }))
        });
        let sun = same(apps.each_mut().map(|app| {
            let light = DirectionalLight { shadow_maps_enabled: true, ..default() };
            app.world_mut().spawn((light, RenderLayers::from_layers(&[0, 2]))).id()
        }));
        let (mut seen, mut news) = (0, 0);
        for step in 0..300 {
            for _ in 0..next(12) {
                let at = Transform::from_xyz(
                    next(80) as f32 - 40.0,
                    next(20) as f32 - 10.0,
                    -(next(90) as f32) + 20.0,
                )
                .with_rotation(Quat::from_rotation_y(next(6) as f32))
                .with_scale(Vec3::splat(1.0 + next(4) as f32));
                let aabb = Aabb::from_min_max(Vec3::splat(-0.5), Vec3::splat(0.5));
                let (what, how) = (next(14), next(12));
                let picked = all.get(next(all.len() + 1)).copied();
                let above = all.get(next(all.len() + 1)).copied();
                let made = [0, 1].map(|w| {
                    let world = apps[w].world_mut();
                    let look = [Visibility::Inherited, Visibility::Hidden, Visibility::Visible][how % 3];
                    match (what, picked) {
                        (0..=5, _) => {
                            let mut e = world.spawn((at, look, Mesh3d::default()));
                            match how {
                                0 => e.insert(NoFrustumCulling),
                                1 => e.insert(NotShadowCaster),
                                2 => e.insert(RenderLayers::layer(2)),
                                3 => e.insert(VisibilityRange::abrupt(5.0, 30.0)),
                                4 => e.remove::<Mesh3d>(),
                                _ => &mut e,
                            };
                            if how != 5 {
                                e.insert(aabb);
                            }
                            return Some(e.id());
                        }
                        (6..=8, Some(e)) => {
                            world.entity_mut(e).insert(look);
                        }
                        (9, Some(e)) => *world.get_mut::<Transform>(e).unwrap() = at,
                        (10, Some(e)) => {
                            let mut up = above;
                            while let Some(one) = up.filter(|one| *one != e) {
                                up = world.get::<ChildOf>(one).map(ChildOf::parent);
                            }
                            if let (Some(above), None) = (above, up) {
                                world.entity_mut(e).insert(ChildOf(above));
                            }
                        }
                        (11, Some(e)) => {
                            world.entity_mut(e).remove::<ChildOf>();
                        }
                        (12, Some(e)) if world.get::<Children>(e).is_none() => {
                            world.entity_mut(e).despawn();
                        }
                        _ => {}
                    }
                    None
                });
                if let [Some(ours), Some(bevys)] = made {
                    all.push(same([ours, bevys]));
                }
                all.retain(|e| apps[0].world().get_entity(*e).is_ok());
            }
            // The cameras turn now and then, the second comes and goes, and so does the sun.
            let turned = Transform::from_rotation(Quat::from_rotation_y((step / 3) as f32 * 0.05));
            for app in &mut apps {
                let world = app.world_mut();
                let mut cascades = CascadesFrusta::default();
                for (n, view) in views.into_iter().enumerate() {
                    let at = GlobalTransform::from(turned.with_translation(Vec3::X * n as f32 * 9.0));
                    world.entity_mut(view).insert((frustum(&at, 60.0), Transform::from(at)));
                    world.get_mut::<Camera>(view).unwrap().is_active = n == 0 || step / 20 % 2 == 1;
                    if n == 0 || step / 30 % 2 == 1 {
                        let parts = 2 + step / 50 % 2;
                        let near = (0..parts).map(|c| frustum(&at, 15.0 * (c + 1) as f32)).collect();
                        cascades.frusta.insert(view, near);
                    }
                }
                let look = if step % 70 > 60 { Visibility::Hidden } else { Visibility::Visible };
                world.entity_mut(sun).insert((cascades, look));
                app.update();
            }
            let [ours, bevys] = [0, 1].map(|w| apps[w].world());
            // (By Bevy the third camera sees itself, which nothing asks about.)
            for &e in all.iter().chain(&views[..2]).chain([&sun]) {
                let state = |w: &World| {
                    (w.get::<InheritedVisibility>(e).copied(), w.get::<ViewVisibility>(e).map(|v| v.get()))
                };
                assert_eq!(state(ours), state(bevys), "{e} at step {step}");
                seen += usize::from(state(ours).1 == Some(true));
            }
            for view in views {
                let lists = |w: &World| {
                    let mut lists = w.get::<VisibleEntities>(view).unwrap().entities.clone();
                    lists.retain(|_, list| !list.is_empty());
                    lists
                };
                assert_eq!(lists(ours), lists(bevys), "camera at step {step}");
            }
            assert_eq!(sorted_shadows(ours, sun), sorted_shadows(bevys, sun), "sun at step {step}");
            let changed = [ours, bevys].map(|w| {
                let mut news = w.resource::<News>().0.clone();
                news.retain(|e| *e != views[2]);
                news
            });
            assert_eq!(changed[0], changed[1], "news at step {step}");
            news += changed[0].len();
        }
        assert!(all.len() > 100 && seen > 5000 && news > 200, "{} {seen} {news}", all.len());
    }
}
