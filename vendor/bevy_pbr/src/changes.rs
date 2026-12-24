//! PlayLibre: finds which entities changed by looking over the change ticks of
//! [`RUN`] entities of a table at a time. In a big world next to nothing changes
//! in a frame, and a run without changes is passed over after one quick test.

use crate::render::mesh::GpuMeshChangesQuery;
use bevy_asset::{Asset, AssetEvent, AssetId};
use bevy_camera::visibility::{InheritedVisibility, ViewVisibility};
use bevy_ecs::{
    change_detection::ContiguousRef,
    entity::Entity,
    message::MessageReader,
    query::With,
    resource::Resource,
    system::{Query, ResMut},
    world::Ref,
};
use bevy_platform::collections::{HashMap, HashSet};

/// How many entities are looked at together.
pub(crate) const RUN: usize = 64;

/// A bit for each entity in the run from `start` whose component changed since
/// the system last ran.
#[inline]
pub(crate) fn newer<T>(components: &ContiguousRef<T>, start: usize) -> u64 {
    let now = components.this_run_tick().get();
    let age = now.wrapping_sub(components.last_run_tick().get());
    let ticks = components.changed_ticks_slice();
    let run = &ticks[start..ticks.len().min(start + RUN)];
    if !run.iter().fold(false, |any, tick| {
        any | (now.wrapping_sub(tick.get()) < age)
    }) {
        return 0;
    }
    run.iter().enumerate().fold(0, |found, (at, tick)| {
        found | u64::from(now.wrapping_sub(tick.get()) < age) << at
    })
}

/// The same for a component that the entities may lack.
#[inline]
pub(crate) fn newer_if_any<T>(components: &Option<ContiguousRef<T>>, start: usize) -> u64 {
    components
        .as_ref()
        .map_or(0, |components| newer(components, start))
}

/// A bit for each entity in the run from `start` that passes the test.
#[inline]
pub(crate) fn places_of<T>(components: &[T], start: usize, test: impl Fn(&T) -> bool) -> u64 {
    components[start..components.len().min(start + RUN)]
        .iter()
        .enumerate()
        .fold(0, |found, (at, component)| {
            found | u64::from(test(component)) << at
        })
}

/// The places of the bits that are set.
#[inline]
pub(crate) fn bits(mut word: u64) -> impl Iterator<Item = usize> {
    core::iter::from_fn(move || {
        if word == 0 {
            return None;
        }
        let at = word.trailing_zeros() as usize;
        word &= word - 1;
        Some(at)
    })
}

/// Fills `changed` with the assets that `AssetChanged` would find changed.
/// Those that no longer exist go to `gone`.
pub(crate) fn note_changed_assets<A: Asset>(
    events: &mut MessageReader<AssetEvent<A>>,
    changed: &mut HashSet<AssetId<A>>,
    mut gone: impl FnMut(AssetId<A>),
) {
    changed.clear();
    for event in events.read() {
        match event {
            AssetEvent::Added { id }
            | AssetEvent::Modified { id }
            | AssetEvent::LoadedWithDependencies { id } => {
                changed.insert(*id);
            }
            AssetEvent::Removed { id } | AssetEvent::Unused { id } => {
                changed.remove(id);
                gone(*id);
            }
        }
    }
}

/// PlayLibre: who uses each asset. An animated one changes again and again
/// (flowing water does), and going through every entity each time to find the
/// few that use it took long.
pub struct Users<A: Asset> {
    /// Also has entities that used to use it, and some more than once.
    of: HashMap<AssetId<A>, Vec<Entity>>,
}

impl<A: Asset> Default for Users<A> {
    fn default() -> Self {
        Self {
            of: HashMap::default(),
        }
    }
}

impl<A: Asset> Users<A> {
    /// Call this for every entity that got another asset since the last frame.
    /// `still` says whether an entity uses that asset now.
    pub(crate) fn add(
        &mut self,
        entity: Entity,
        asset: AssetId<A>,
        still: impl Fn(Entity, AssetId<A>) -> bool,
    ) {
        let users = self.of.entry(asset).or_default();
        // Just before the list would need more memory, what no longer belongs
        // in it goes. So this looks at each one only now and then.
        if users.len() == users.capacity() {
            clean(users, |entity| still(entity, asset));
            users.reserve(users.len().max(4));
        }
        users.push(entity);
    }

    /// Forgets an asset that is gone, unless it is still used: another can be
    /// put in its place.
    pub(crate) fn forget(
        &mut self,
        asset: AssetId<A>,
        still: impl Fn(Entity, AssetId<A>) -> bool,
    ) {
        if self.of(asset, still).is_empty() {
            self.of.remove(&asset);
        }
    }

    /// Everything that uses `asset`, each once.
    pub(crate) fn of(
        &mut self,
        asset: AssetId<A>,
        still: impl Fn(Entity, AssetId<A>) -> bool,
    ) -> &[Entity] {
        let Some(users) = self.of.get_mut(&asset) else {
            return &[];
        };
        clean(users, |entity| still(entity, asset));
        users
    }
}

fn clean(users: &mut Vec<Entity>, still: impl Fn(Entity) -> bool) {
    users.sort_unstable();
    users.dedup();
    users.retain(|entity| still(*entity));
}

/// PlayLibre: the meshes that the render world has to be told about. They are
/// looked for beside other work in [`PostUpdate`](bevy_app::PostUpdate), as
/// nothing else can go on while the render world is being filled.
#[derive(Resource, Default)]
pub struct ChangedMeshes {
    /// Something about them changed, other than whether they are in view.
    /// Those that are hidden by themselves are left out: they are extracted
    /// when they come into view.
    pub(crate) changed: Vec<Entity>,
    /// Only where they are changed. None of these are in `changed`.
    pub(crate) moved: Vec<Entity>,
    /// How many times `changed` was filled.
    changed_frame: u32,
    /// For some of them it was more than their place, size or tag.
    remade: bool,
    /// They came into view or left it.
    pub(crate) seen: Vec<Entity>,
    seen_frame: u32,
    /// How many times `seen` was looked for.
    looks: u32,
}

/// The frame of the [`ChangedMeshes`] that a system read last.
#[derive(Default)]
pub struct LastRead(Option<u32>);

impl ChangedMeshes {
    pub fn kinds(&self) -> (&[Entity], bool) { (&self.seen, self.remade) }
    /// Whether nothing came into view or left it, and no mesh was swapped or
    /// is drawn in another way. (Some may have moved or got another colour.)
    pub fn same_shapes(&self) -> bool {
        self.seen.is_empty() && !self.remade
    }

    /// For a frame that only moved things.
    pub fn only_moved(&mut self, moved: impl IntoIterator<Item = Entity>) {
        self.changed.clear();
        self.moved.clear();
        self.moved.extend(moved);
        self.remade = false;
        self.changed_frame = self.changed_frame.wrapping_add(1);
        self.seen.clear();
        self.seen_frame = self.seen_frame.wrapping_add(1);
    }

    /// Like [`Self::follows`], for who is not asked in frames that only moved
    /// things.
    pub(crate) fn follows_look(&self, last: &mut LastRead) -> bool {
        let before = last.0.replace(self.looks);
        self.changed_frame == self.seen_frame
            && before.is_some_and(|before| self.looks.wrapping_sub(before) <= 1)
    }

    /// Whether the lists have everything that changed since `last`, which
    /// notes this frame. If not (it was the first frame, or one was left out),
    /// the caller has to look at every mesh.
    pub(crate) fn follows(&self, last: &mut LastRead) -> bool {
        let before = last.0.replace(self.seen_frame);
        self.changed_frame == self.seen_frame
            && before.is_some_and(|before| before.wrapping_add(1) == self.seen_frame)
    }
}

/// Fills [`ChangedMeshes::changed`] and [`ChangedMeshes::moved`].
#[expect(clippy::type_complexity, reason = "It looks at many components.")]
pub(crate) fn find_changed_meshes(
    meshes: Query<(GpuMeshChangesQuery, Option<&InheritedVisibility>), With<ViewVisibility>>,
    mut found: ResMut<ChangedMeshes>,
) {
    let found = &mut *found;
    found.changed.clear();
    found.remade = false;
    found.moved.clear();
    found.changed_frame = found.changed_frame.wrapping_add(1);
    for (
        (
            entities,
            transform,
            mesh,
            (previous_transform, lightmap, aabb, tag, visibility_range, skin, render_layers),
            (
                no_frustum_culling,
                not_shadow_receiver,
                transmitted_receiver,
                not_shadow_caster,
                no_automatic_batching,
                no_cpu_culling,
            ),
        ),
        inherited,
    ) in meshes.contiguous_iter().into_iter().flatten()
    {
        for start in (0..entities.len()).step_by(RUN) {
            let shown = inherited.map_or(u64::MAX, |inherited| {
                places_of(inherited, start, |inherited| inherited.get())
            });
            if shown == 0 {
                continue;
            }
            let moved =
                shown & (newer(&transform, start) | newer_if_any(&previous_transform, start));
            let changed = shown
                & (newer_if_any(&aabb, start) | newer_if_any(&tag, start));
            let remade = shown
                & (newer(&mesh, start)
                    | newer_if_any(&lightmap, start)
                    | newer_if_any(&visibility_range, start)
                    | newer_if_any(&skin, start)
                    | newer_if_any(&render_layers, start)
                    | newer_if_any(&no_frustum_culling, start)
                    | newer_if_any(&not_shadow_receiver, start)
                    | newer_if_any(&transmitted_receiver, start)
                    | newer_if_any(&not_shadow_caster, start)
                    | newer_if_any(&no_automatic_batching, start)
                    | newer_if_any(&no_cpu_culling, start));
            found.remade |= remade != 0;
            let changed = changed | remade;
            found
                .changed
                .extend(bits(changed).map(|at| entities[start + at]));
            found
                .moved
                .extend(bits(moved & !changed).map(|at| entities[start + at]));
        }
    }
}

/// Fills [`ChangedMeshes::seen`].
pub(crate) fn find_newly_seen_meshes(
    meshes: Query<(Entity, Ref<ViewVisibility>)>,
    mut found: ResMut<ChangedMeshes>,
) {
    let found = &mut *found;
    found.seen.clear();
    found.seen_frame = found.seen_frame.wrapping_add(1);
    found.looks = found.looks.wrapping_add(1);
    for (entities, visibilities) in meshes.contiguous_iter().into_iter().flatten() {
        for start in (0..entities.len()).step_by(RUN) {
            let changed = newer(&visibilities, start);
            found
                .seen
                .extend(bits(changed).map(|at| entities[start + at]));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy_asset::uuid::Uuid;
    use bevy_reflect::TypePath;

    #[derive(Asset, TypePath)]
    struct Paint;

    /// Whoever uses a changed asset is found, whatever came before.
    #[test]
    fn users_are_the_same_as_by_looking_at_all() {
        let mut seed = 7u32;
        let mut next = move |below: u32| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) % below
        };
        let id = |n: u32| AssetId::<Paint>::Uuid {
            uuid: Uuid::from_u128(u128::from(n)),
        };
        let mut entities: Vec<Entity> = Vec::new();
        let mut uses: Vec<AssetId<Paint>> = Vec::new();
        let mut users = Users::<Paint>::default();
        let (mut made, mut total) = (0, 0);
        for frame in 0..2000 {
            let mut news: Vec<Entity> = Vec::new();
            for _ in 0..next(4) {
                match next(8) {
                    0 | 1 if !entities.is_empty() => {
                        let at = next(entities.len() as u32) as usize;
                        entities.swap_remove(at);
                        uses.swap_remove(at);
                    }
                    2..5 if !entities.is_empty() => {
                        let at = next(entities.len() as u32) as usize;
                        uses[at] = id(next(30));
                        news.push(entities[at]);
                    }
                    _ => {
                        made += 1;
                        entities.push(Entity::from_raw_u32(made).unwrap());
                        uses.push(id(next(30)));
                        news.push(entities[entities.len() - 1]);
                    }
                }
            }
            // One that changes nearly always, others now and then, many at once.
            let mut changed: HashSet<AssetId<Paint>> = HashSet::default();
            if next(4) > 0 {
                changed.insert(id(3));
            }
            if next(10) == 0 {
                changed.insert(id(next(30)));
            }
            if frame % 500 == 499 {
                changed.extend((0..25).map(id));
            }
            let still = |entity, id| {
                let at = entities.iter().position(|e| *e == entity);
                at.is_some_and(|at| uses[at] == id)
            };
            for entity in news {
                if let Some(at) = entities.iter().position(|e| *e == entity) {
                    users.add(entity, uses[at], still);
                }
            }
            if next(3) == 0 {
                users.forget(id(next(30)), still);
            }
            let mut found: Vec<Entity> = Vec::new();
            for id in &changed {
                found.extend(users.of(*id, still));
            }
            found.sort_unstable();
            let mut all: Vec<Entity> = (0..entities.len())
                .filter(|at| changed.contains(&uses[*at]))
                .map(|at| entities[at])
                .collect();
            all.sort_unstable();
            assert_eq!(found, all, "frame {frame}");
            total += all.len();
        }
        assert!(total > 10_000, "{total}");
    }
}
