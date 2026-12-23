//! Works out what the cameras and the sun can see.
//!
//! Bevy's systems for this look at every part several times a frame: to
//! forget what was seen, to look from each view, and to hide what nobody saw.
//! In a big map nearly every part is hidden, being drawn as a piece of a
//! cluster instead. The systems here pass over runs of hidden parts with one
//! quick look, and remember what was seen last frame, so only what came into
//! view or left it is written to. That is little enough for one thread. The
//! answers are the same as Bevy's.

use std::any::TypeId;

use bevy::camera::primitives::{Aabb, CascadesFrusta, Frustum, Sphere};
use bevy::camera::visibility::{
    CascadesVisibleEntities, CubemapVisibleEntities, NoCpuCulling, NoFrustumCulling, RenderLayers,
    VisibilityClass, VisibilityRange, VisibilitySystems, VisibleEntities, VisibleEntityRanges,
    VisibleMeshEntities, check_visibility_cpu_culling, check_visibility_ranges,
};
use bevy::ecs::schedule::ScheduleCleanupPolicy::RemoveSystemsOnly;
use bevy::ecs::system::SystemChangeTick;
use bevy::light::{NotShadowCaster, SimulationLightSystems, check_dir_light_mesh_visibility};
use bevy::prelude::*;

use crate::moving::changed;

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
        (
            inherit.in_set(VisibilityPropagate),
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
            hide_the_rest.in_set(MarkNewlyHiddenEntitiesInvisible),
        ),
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

/// Finds the things in view of each camera.
#[allow(clippy::type_complexity)]
fn look_from_cameras(
    mut seen: ResMut<Seen>,
    mut views: Query<View>,
    mut things: ParamSet<(
        Query<Thing, Without<NoCpuCulling>>,
        Query<&mut ViewVisibility, Without<NoCpuCulling>>,
        Query<(), With<Mesh3d>>,
    )>,
    ranges: Option<Res<VisibleEntityRanges>>,
) {
    let seen = &mut *seen;
    std::mem::swap(&mut seen.list, &mut seen.before);
    seen.list.clear();
    seen.bits.fill(0);
    seen.new.clear();
    let everywhere = RenderLayers::default();
    let mesh = TypeId::of::<Mesh3d>();
    for (view, mut visible, frustum, mask, camera, all) in &mut views {
        if !camera.is_active {
            continue;
        }
        let mask = mask.unwrap_or(&everywhere);
        visible.clear_all();
        // (Nearly everything is a mesh, so that list is kept at hand.)
        let mut meshes = std::mem::take(visible.get_mut(mesh));
        for (entities, shown, states, classes, layers, boxes, spheres, places, uncut, ranged) in
            things.p0().contiguous_iter().into_iter().flatten()
        {
            for at in shown_ones(shown) {
                let entity = entities[at];
                if !mask.intersects(layers.map_or(&everywhere, |l| &l[at]))
                    || (ranged
                        && ranges.as_ref().is_some_and(|r| !r.entity_is_in_range_of_view(entity, view)))
                {
                    continue;
                }
                if !uncut && !all {
                    if let Some(boxes) = boxes {
                        let (aabb, place) = (&boxes[at], &places[at]);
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
                        && !frustum.intersects_sphere(&spheres[at], false)
                    {
                        continue;
                    }
                }
                seen.add(entity);
                if !states[at].get() {
                    seen.new.push(entity);
                }
                for class in classes.iter().flat_map(|c| c[at].iter()) {
                    if *class == mesh {
                        meshes.push(entity);
                    } else {
                        visible.push(entity, *class);
                    }
                }
            }
        }
        *visible.get_mut(mesh) = meshes;
        for list in visible.entities.values_mut() {
            list.sort_unstable();
        }
    }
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
    (seen.before, seen.new) = (before, gone);
}

/// The places in `shown` of what isn't hidden.
fn shown_ones(shown: &[InheritedVisibility]) -> impl Iterator<Item = usize> {
    shown
        .chunks(RUN)
        .enumerate()
        .filter(|(_, run)| run.iter().fold(false, |any, s| any | s.get()))
        .flat_map(|(n, run)| run.iter().enumerate().filter(|(_, s)| s.get()).map(move |(at, _)| n * RUN + at))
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

/// Finds what casts a shadow into each piece of the view.
#[allow(clippy::type_complexity)]
fn look_from_the_sun(
    mut seen: ResMut<Seen>,
    mut suns: Query<Sun, Without<SpotLight>>,
    mut things: ParamSet<(Query<Caster, Casting>, Query<&mut ViewVisibility, Without<NoCpuCulling>>)>,
    ranges: Option<Res<VisibleEntityRanges>>,
) {
    let seen = &mut *seen;
    let everywhere = RenderLayers::default();
    for (light, frusta, mut visible, mask, sun) in &mut suns {
        visible.entities.retain(|view, _| frusta.frusta.contains_key(view));
        if !light.shadow_maps_enabled || !seen.has(sun) {
            visible.entities.clear();
            continue;
        }
        let mask = mask.unwrap_or(&everywhere);
        for (view, cascades) in &frusta.frusta {
            let lists = visible.entities.entry(*view).or_default();
            lists.resize(cascades.len(), VisibleMeshEntities::default());
            lists.iter_mut().for_each(|list| list.entities.clear());
            for (entities, shown, states, layers, boxes, places, ranged, uncut) in
                things.p0().contiguous_iter().into_iter().flatten()
            {
                for at in shown_ones(shown) {
                    let entity = entities[at];
                    if !mask.intersects(layers.map_or(&everywhere, |l| &l[at]))
                        || (ranged
                            && ranges.as_ref().is_some_and(|r| !r.entity_is_in_range_of_view(entity, *view)))
                    {
                        continue;
                    }
                    let fitted = boxes.zip(places).filter(|_| !uncut).map(|(b, p)| (&b[at], p[at].affine()));
                    let mut any = fitted.is_none();
                    for (frustum, list) in cascades.iter().zip(lists.iter_mut()) {
                        // (Something before the near side still casts a shadow.)
                        if fitted
                            .as_ref()
                            .is_none_or(|(aabb, world)| frustum.intersects_obb(aabb, world, false, true))
                        {
                            any = true;
                            list.entities.push(entity);
                        }
                    }
                    if any {
                        seen.add(entity);
                        if !states[at].get() {
                            seen.new.push(entity);
                        }
                    }
                }
            }
            for list in lists {
                list.shrink();
                list.entities.sort_unstable();
            }
        }
    }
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
        let views = [0, 1].map(|n| {
            same(apps.each_mut().map(|app| {
                let camera = Camera { is_active: n == 0, ..default() };
                app.world_mut()
                    .spawn((camera, Transform::default(), VisibleEntities::default(), Frustum::default()))
                    .id()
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
            // The cameras turn, the second comes and goes, and so does the sun.
            let turned = Transform::from_rotation(Quat::from_rotation_y(step as f32 * 0.05));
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
            for &e in all.iter().chain(&views).chain([&sun]) {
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
            let changed = [ours, bevys].map(|w| w.resource::<News>().0.clone());
            assert_eq!(changed[0], changed[1], "news at step {step}");
            news += changed[0].len();
        }
        assert!(all.len() > 100 && seen > 5000 && news > 200, "{} {seen} {news}", all.len());
    }
}
