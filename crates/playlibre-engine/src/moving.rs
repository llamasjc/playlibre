//! Brings everything that follows from a move up to date: where things are
//! in the world, where they were last frame, and the box round each mesh.
//!
//! Bevy has a system for each of these, made for worlds where most things
//! move or hang in deep trees. Each one looks over every entity with help
//! from the other threads, and they wait for each other, so waking those
//! threads up took far longer than the work: in a big map next to nothing
//! moves in a frame, and next to nothing has a parent. The systems here do
//! the same on one thread. They find what moved with one quick look over the
//! ticks, and touch only that.

use bevy::camera::primitives::{Aabb, MeshAabb};
use bevy::camera::visibility::{NoAutoAabb, NoFrustumCulling, VisibilitySystems};
use bevy::ecs::change_detection::Tick;
use bevy::ecs::schedule::ScheduleCleanupPolicy::RemoveSystemsOnly;
use bevy::ecs::system::SystemChangeTick;
use bevy::pbr::PreviousGlobalTransform;
use bevy::prelude::*;
use bevy::transform::TransformSystems;

/// Entities looked at together: a run where none changed is passed over after
/// one quick test.
const RUN: usize = 64;

/// What moved since [`keep_previous`] last ran.
#[derive(Resource, Default)]
pub(crate) struct Moved {
    list: Vec<Entity>,
    noted: usize,
    kept: Vec<Entity>,
}

/// Takes the place of Bevy's own systems. (Their first run, at startup, is
/// left as it is.)
pub(crate) fn build(app: &mut App) {
    use bevy::transform::systems::{mark_dirty_trees, propagate_parent_transforms, sync_simple_transforms};
    // (An error means that it isn't there, and then nothing needs taking out.)
    let _ = app.remove_systems_in_set(PostUpdate, mark_dirty_trees, RemoveSystemsOnly);
    let _ = app.remove_systems_in_set(PostUpdate, propagate_parent_transforms, RemoveSystemsOnly);
    let _ = app.remove_systems_in_set(PostUpdate, sync_simple_transforms, RemoveSystemsOnly);
    let _ = app.remove_systems_in_set(
        PreUpdate,
        bevy::pbr::update_mesh_previous_global_transforms,
        RemoveSystemsOnly,
    );
    let _ =
        app.remove_systems_in_set(PostUpdate, bevy::camera::visibility::calculate_bounds, RemoveSystemsOnly);
    app.init_resource::<Moved>().add_systems(PreUpdate, keep_previous).add_systems(
        PostUpdate,
        (
            place.in_set(TransformSystems::Propagate),
            fit_bounds
                .in_set(VisibilitySystems::CalculateBounds)
                .after(bevy::mesh::mark_3d_meshes_as_changed_if_their_assets_changed),
        ),
    );
}

/// Adds the entities whose tick is newer than the system's last run.
pub(crate) fn changed(entities: &[Entity], ticks: &[Tick], now: &SystemChangeTick, out: &mut Vec<Entity>) {
    let (last, this) = (now.last_run(), now.this_run());
    let at = this.get();
    let age = at.wrapping_sub(last.get());
    for (entities, ticks) in entities.chunks(RUN).zip(ticks.chunks(RUN)) {
        if ticks.iter().fold(false, |any, t| any | (at.wrapping_sub(t.get()) < age)) {
            let new = entities.iter().zip(ticks).filter(|(_, t)| t.is_newer_than(last, this));
            out.extend(new.map(|(entity, _)| *entity));
        }
    }
}

pub(crate) type Root = (&'static Transform, &'static mut GlobalTransform, Option<&'static Children>);
pub(crate) type Node =
    (&'static Transform, &'static mut GlobalTransform, &'static ChildOf, Option<&'static Children>);

#[derive(Default)]
pub(crate) struct Work {
    found: Vec<Entity>,
    /// Children to place, with where their parent is.
    below: Vec<(Entity, GlobalTransform)>,
}

/// Works out where everything that moved is in the world.
#[allow(clippy::type_complexity)]
pub(crate) fn place(
    now: SystemChangeTick,
    mut work: Local<Work>,
    mut moved: ResMut<Moved>,
    mut looks: ParamSet<(
        Query<(Entity, Ref<Transform>), (With<GlobalTransform>, Without<ChildOf>)>,
        Query<(Entity, Ref<Transform>, Ref<ChildOf>), With<GlobalTransform>>,
        (Query<Root, Without<ChildOf>>, Query<Node>),
    )>,
    mut orphaned: RemovedComponents<ChildOf>,
) {
    let Work { found, below } = &mut *work;
    found.clear();
    below.clear();
    for (entities, places) in looks.p0().contiguous_iter().into_iter().flatten() {
        changed(entities, places.changed_ticks_slice(), &now, found);
    }
    found.extend(orphaned.read());
    let roots = found.len();
    for (entities, places, parents) in looks.p1().contiguous_iter().into_iter().flatten() {
        changed(entities, places.changed_ticks_slice(), &now, found);
        changed(entities, parents.changed_ticks_slice(), &now, found);
    }

    let (mut tops, mut nodes) = looks.p2();
    for &entity in &found[..roots] {
        let Ok((transform, mut global, children)) = tops.get_mut(entity) else { continue };
        let fresh = GlobalTransform::from(*transform);
        global.set_if_neq(fresh);
        moved.list.push(entity);
        below.extend(children.into_iter().flatten().map(|child| (*child, fresh)));
    }
    moved.list.extend_from_slice(&found[roots..]);
    place_below(below, &mut nodes, &mut moved);
    // (Whichever order these come in, one placed before something above it
    // is placed again from there.)
    for &entity in &found[roots..] {
        let Ok((transform, _, parent, _)) = nodes.get(entity) else { continue };
        let parent = parent.parent();
        let above = tops.get(parent).map(|t| *t.1).or_else(|_| nodes.get(parent).map(|n| *n.1));
        let Ok(above) = above else { continue };
        let fresh = above.mul_transform(*transform);
        let Ok((_, mut global, _, children)) = nodes.get_mut(entity) else { continue };
        global.set_if_neq(fresh);
        below.extend(children.into_iter().flatten().map(|child| (*child, fresh)));
        place_below(below, &mut nodes, &mut moved);
    }
}

/// Places the entities in `below`, and what hangs from the ones that moved.
fn place_below(below: &mut Vec<(Entity, GlobalTransform)>, nodes: &mut Query<Node>, moved: &mut Moved) {
    while let Some((entity, above)) = below.pop() {
        let Ok((transform, mut global, _, children)) = nodes.get_mut(entity) else { continue };
        let fresh = above.mul_transform(*transform);
        if global.set_if_neq(fresh) {
            moved.list.push(entity);
            below.extend(children.into_iter().flatten().map(|child| (*child, fresh)));
        }
    }
}

pub(crate) type Unnoted = (With<Mesh3d>, Without<PreviousGlobalTransform>);

/// Notes where each mesh was last frame, for effects that need to know how
/// far it moved. Only what moved in that frame can be somewhere else than
/// was noted.
pub(crate) fn keep_previous(
    mut commands: Commands,
    mut moved: ResMut<Moved>,
    new: Query<(Entity, &GlobalTransform), Unnoted>,
    mut meshes: Query<(&GlobalTransform, &mut PreviousGlobalTransform), With<Mesh3d>>,
) {
    for (entity, global) in &new {
        commands.entity(entity).try_insert(PreviousGlobalTransform(global.affine()));
    }
    let moved = &mut *moved;
    std::mem::swap(&mut moved.list, &mut moved.kept);
    moved.list.clear();
    moved.noted = 0;
    for &entity in &moved.kept {
        if let Ok((global, mut previous)) = meshes.get_mut(entity) {
            previous.set_if_neq(PreviousGlobalTransform(global.affine()));
        }
    }
}

/// For frames between.
pub(crate) fn note_moved(mut moved: ResMut<Moved>, found: Option<ResMut<bevy::pbr::ChangedMeshes>>) {
    let moved = &mut *moved;
    if let Some(mut found) = found {
        found.only_moved(moved.kept.iter().chain(&moved.list[moved.noted..]).copied());
    }
    moved.noted = moved.list.len();
    moved.kept.clear();
}

type Boxed = (With<Aabb>, Without<NoFrustumCulling>, Without<NoAutoAabb>);
type Shown = (Entity, Ref<'static, Mesh3d>);
type Fitted = (&'static Mesh3d, &'static mut Aabb);
type Unboxed = (Without<Aabb>, Without<NoFrustumCulling>, Without<NoAutoAabb>);

/// Keeps the box round each mesh right: for new meshes, and for the ones
/// whose mesh is another one now or changed.
fn fit_bounds(
    now: SystemChangeTick,
    mut commands: Commands,
    meshes: Res<Assets<Mesh>>,
    new: Query<(Entity, &Mesh3d), Unboxed>,
    mut boxed: ParamSet<(Query<Shown, Boxed>, Query<Fitted, Boxed>)>,
    // (Also the ones still waiting for their mesh to load.)
    mut found: Local<Vec<Entity>>,
) {
    for (entity, mesh) in &new {
        if let Some(aabb) = meshes.get(mesh).and_then(MeshAabb::get_aabb) {
            commands.entity(entity).try_insert(aabb);
        }
    }
    for (entities, shown) in boxed.p0().contiguous_iter().into_iter().flatten() {
        changed(entities, shown.changed_ticks_slice(), &now, &mut found);
    }
    let mut boxed = boxed.p1();
    found.retain(|&entity| {
        let Ok((mesh, mut aabb)) = boxed.get_mut(entity) else { return false };
        let Some(mesh) = meshes.get(mesh) else { return true };
        if let Some(fresh) = mesh.get_aabb() {
            aabb.set_if_neq(fresh);
        }
        false
    });
}

/// What a part drawn with one of the unit shapes starts with, so that the
/// systems above needn't add it: each piece added later moves the entity.
pub(crate) fn first_place(at: &Transform) -> (GlobalTransform, PreviousGlobalTransform, Aabb) {
    let global = GlobalTransform::from(*at);
    (
        global,
        PreviousGlobalTransform(global.affine()),
        Aabb::from_min_max(Vec3::splat(-0.5), Vec3::splat(0.5)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A world with this file's systems, and one with Bevy's.
    fn apps() -> [App; 2] {
        [true, false].map(|ours| {
            let mut app = App::new();
            app.add_plugins(TransformPlugin).init_schedule(PreUpdate).init_resource::<Assets<Mesh>>();
            let count = |app: &App| app.get_schedule(PostUpdate).unwrap().graph().systems.len();
            if ours {
                app.world_mut().schedule_scope(PostUpdate, |world, s| s.initialize(world).unwrap());
                let before = count(&app);
                build(&mut app);
                assert_eq!(count(&app), before - 3 + 2, "Bevy's systems weren't found");
            }
            app
        })
    }

    /// `all` has each thing's entity in both worlds.
    fn check(apps: &mut [App; 2], all: &[[Entity; 2]], step: &str) {
        apps.iter_mut().for_each(|app| {
            app.update();
        });
        for (i, one) in all.iter().enumerate() {
            let [ours, bevys] = [0, 1].map(|w| apps[w].world().get::<GlobalTransform>(one[w]).copied());
            assert!(ours.is_some());
            assert_eq!(ours, bevys, "thing {i} after {step}");
        }
    }

    #[test]
    fn everything_ends_up_where_bevy_puts_it() {
        let mut apps = apps();
        let mut all: Vec<[Entity; 2]> = Vec::new();
        let mut seed = 7u32;
        let mut next = move |below: usize| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as usize % below
        };
        let mut hung = 0;
        for step in 0..400 {
            for _ in 0..next(6) {
                let at = Transform::from_xyz(next(9) as f32, next(9) as f32, 0.5)
                    .with_rotation(Quat::from_rotation_y(next(6) as f32))
                    .with_scale(Vec3::splat(1.0 + next(2) as f32));
                let what = next(8);
                let (a, b) = (all.get(next(all.len() + 1)).copied(), all.get(next(all.len() + 1)).copied());
                let made = [0, 1].map(|w| {
                    let world = apps[w].world_mut();
                    let (a, b) = (a.map(|a| a[w]), b.map(|b| b[w]));
                    // Whether `b` is above `a` (or is it): hanging it there
                    // would make a ring.
                    let mut up = a;
                    let mut ring = false;
                    while let Some(e) = up {
                        ring |= Some(e) == b;
                        up = world.get::<ChildOf>(e).map(ChildOf::parent);
                    }
                    match (what, a, b) {
                        (0..=1, _, _) => return Some(world.spawn(at).id()),
                        (2, Some(a), _) => return Some(world.spawn((at, ChildOf(a))).id()),
                        (3, Some(a), Some(b)) if !ring => {
                            world.entity_mut(b).insert(ChildOf(a));
                            hung += 1;
                        }
                        (4, Some(a), _) => {
                            world.entity_mut(a).remove::<ChildOf>();
                        }
                        (_, Some(a), _) => *world.get_mut::<Transform>(a).unwrap() = at,
                        _ => {}
                    }
                    None
                });
                if let [Some(ours), Some(bevys)] = made {
                    all.push([ours, bevys]);
                }
            }
            check(&mut apps, &all, &format!("step {step}"));
        }
        assert!(all.len() > 200 && hung > 100, "{} {hung}", all.len());
    }

    #[test]
    fn what_hangs_from_something_placed_early_still_follows() {
        let mut apps = apps();
        let made = apps.each_mut().map(|app| {
            let top = app.world_mut().spawn(Transform::IDENTITY).id();
            [top, app.world_mut().spawn((Transform::from_xyz(1.0, 0.0, 0.0), ChildOf(top))).id()]
        });
        let all = [[made[0][0], made[1][0]], [made[0][1], made[1][1]]];
        check(&mut apps, &all, "the start");
        for (app, top) in apps.iter_mut().zip(all[0]) {
            // (As the camera is.)
            let at = Transform::from_xyz(0.0, 5.0, 0.0);
            app.world_mut().entity_mut(top).insert((at, GlobalTransform::from(at)));
        }
        check(&mut apps, &all, "a move");
    }

    #[test]
    fn only_what_moved_is_marked() {
        #[derive(Resource, Default)]
        struct Seen(Vec<Entity>);
        let [mut app, _] = apps();
        app.init_resource::<Seen>().add_systems(
            Last,
            |mut seen: ResMut<Seen>, changed: Query<Entity, Changed<GlobalTransform>>| {
                seen.0 = changed.iter().collect();
            },
        );
        let world = app.world_mut();
        let all: Vec<Entity> = (0..200).map(|_| world.spawn(Transform::IDENTITY).id()).collect();
        let child = world.spawn((Transform::IDENTITY, ChildOf(all[9]))).id();
        app.update();
        app.update();
        assert!(app.world().resource::<Seen>().0.is_empty());
        app.world_mut().get_mut::<Transform>(all[9]).unwrap().translation.x = 2.0;
        app.world_mut().get_mut::<Transform>(all[150]).unwrap().set_changed();
        app.update();
        let mut seen = app.world().resource::<Seen>().0.clone();
        seen.sort();
        let mut wanted = vec![all[9], child];
        wanted.sort();
        assert_eq!(seen, wanted);
    }

    #[test]
    fn places_of_last_frame_and_bounds_keep_up() {
        let mut app = App::new();
        app.init_resource::<Moved>().init_resource::<Assets<Mesh>>();
        app.add_systems(PreUpdate, keep_previous).add_systems(PostUpdate, (place, fit_bounds));
        let mut meshes = app.world_mut().resource_mut::<Assets<Mesh>>();
        let small = meshes.add(Cuboid::new(1.0, 1.0, 1.0));
        let big = meshes.add(Cuboid::new(4.0, 2.0, 2.0));
        let later = meshes.reserve_handle();
        let at = Transform::from_xyz(1.0, 0.0, 0.0);
        let part = app.world_mut().spawn((Mesh3d(small.clone()), at, first_place(&at))).id();
        let bare = app.world_mut().spawn((Mesh3d(small), at)).id();
        let previous = |app: &App, e| app.world().get::<PreviousGlobalTransform>(e).unwrap().0.translation.x;
        let half = |app: &App, e| app.world().get::<Aabb>(e).unwrap().half_extents.x;
        app.update();
        app.update();
        for e in [part, bare] {
            assert_eq!((previous(&app, e), half(&app, e)), (1.0, 0.5));
            app.world_mut().get_mut::<Transform>(e).unwrap().translation.x = 3.0;
            app.world_mut().get_mut::<Mesh3d>(e).unwrap().0 = big.clone();
        }
        app.update();
        for e in [part, bare] {
            assert_eq!((previous(&app, e), half(&app, e)), (1.0, 2.0));
            app.world_mut().get_mut::<Mesh3d>(e).unwrap().0 = later.clone();
        }
        app.update();
        app.update();
        for e in [part, bare] {
            assert_eq!((previous(&app, e), half(&app, e)), (3.0, 2.0));
        }
        let mut meshes = app.world_mut().resource_mut::<Assets<Mesh>>();
        meshes.insert(&later, Cuboid::new(6.0, 1.0, 1.0).into()).unwrap();
        app.update();
        for e in [part, bare] {
            assert_eq!(half(&app, e), 3.0);
        }
    }
}
