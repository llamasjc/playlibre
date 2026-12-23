//! Which parts in the 3D view changed since last frame, found once.
//!
//! Every system that dresses a part's entity (its mesh, material, picture,
//! colour, cluster) wants to know which parts changed. Asked one by one,
//! each looked over every part in the world every frame, and in a big map
//! where next to nothing changes that was most of the work of drawing it.
//! Instead whatever changes a part notes it here, and the systems go
//! through the short list. Only where parts are is looked over, as several
//! systems move them.

use bevy::ecs::change_detection::Tick;
use bevy::ecs::system::SystemChangeTick;
use bevy::prelude::*;

pub(crate) const LOOK: u16 = 1;
pub(crate) const SHAPE: u16 = 1 << 1;
pub(crate) const FILE: u16 = 1 << 2;
pub(crate) const PICTURE: u16 = 1 << 3;
pub(crate) const SURFACE: u16 = 1 << 4;
pub(crate) const ANCHOR: u16 = 1 << 5;
/// Where it is, how it is turned or how big it is.
pub(crate) const PLACE: u16 = 1 << 6;
/// The mesh and the material it is drawn with.
pub(crate) const MESH: u16 = 1 << 7;
pub(crate) const MATERIAL: u16 = 1 << 8;
/// All of it: the part's entity is new.
pub(crate) const FRESH: u16 = u16::MAX;

/// Parts looked at together: a run where none moved is passed over after
/// one quick test.
const RUN: usize = 64;

/// The parts that changed since last frame, with what changed about each.
/// (A part may be in the list more than once.)
#[derive(Resource, Default)]
pub(crate) struct PartChanges {
    list: Vec<(Entity, u16)>,
    /// Changes noted since the last list, for the next.
    coming: Vec<(Entity, u16)>,
    /// Parts drawn with a model file, or that were until lately.
    pub(crate) modelled: bevy::platform::collections::HashSet<Entity>,
    /// Parts in the view.
    pub(crate) parts: usize,
}

impl PartChanges {
    /// The parts any of `what` changed for.
    pub(crate) fn of(&self, what: u16) -> impl Iterator<Item = Entity> + '_ {
        self.list.iter().filter(move |(_, flags)| flags & what != 0).map(|(entity, _)| *entity)
    }

    /// Notes a change to a part, for the next list.
    pub(crate) fn note(&mut self, part: Entity, what: u16) {
        self.coming.push((part, what));
    }

    /// Adds a part changed by one of the systems going through the list, for
    /// the ones after it.
    pub(crate) fn also(&mut self, part: Entity, what: u16) {
        self.list.push((part, what));
    }
}

/// Makes this frame's list. Runs before every system that reads it.
pub(crate) fn note_changes(
    ticks: SystemChangeTick,
    mut changes: ResMut<PartChanges>,
    parts: Query<(Entity, Ref<Transform>), crate::clusters::Parts>,
) {
    let _timed = crate::view::TimedSync::dressing();
    let changes = &mut *changes;
    changes.list.clear();
    std::mem::swap(&mut changes.list, &mut changes.coming);
    changes.parts = 0;
    let (last, this) = (ticks.last_run(), ticks.this_run());
    let now = this.get();
    let age = now.wrapping_sub(last.get());
    let newer = |any: bool, t: &Tick| any | (now.wrapping_sub(t.get()) < age);
    let Ok(tables) = parts.contiguous_iter() else {
        return;
    };
    for (entities, place) in tables {
        changes.parts += entities.len();
        for (entities, ticks) in entities.chunks(RUN).zip(place.changed_ticks_slice().chunks(RUN)) {
            if ticks.iter().fold(false, newer) {
                changes.list.extend(
                    entities
                        .iter()
                        .zip(ticks)
                        .filter(|(_, t)| t.is_newer_than(last, this))
                        .map(|(entity, _)| (*entity, PLACE)),
                );
            }
        }
    }
}

/// In debug builds, makes sure that every change to a part was noted.
#[cfg(debug_assertions)]
#[allow(clippy::type_complexity)]
pub(crate) fn check_noted(
    changes: Res<PartChanges>,
    parts: Query<
        (
            Entity,
            Ref<crate::view::PartAppearance>,
            Ref<crate::view::PartGeometry>,
            Ref<crate::view::PartMeshFile>,
            Ref<crate::view::PartSurface>,
        ),
        crate::clusters::Parts,
    >,
) {
    for (part, look, shape, file, surface) in &parts {
        let changed = [
            (look.is_changed(), LOOK),
            (shape.is_changed(), SHAPE),
            (file.is_changed(), FILE),
            (surface.is_changed(), SURFACE),
        ];
        for (_, flag) in changed.into_iter().filter(|(changed, _)| *changed) {
            assert!(changes.of(flag).any(|e| e == part), "a change to {part} ({flag:#x}) wasn't noted");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::view::PartLink;

    fn take(app: &mut App) -> Vec<(Entity, u16)> {
        app.update();
        let mut list = app.world().resource::<PartChanges>().list.clone();
        list.sort();
        list
    }

    #[test]
    fn only_what_changed_is_listed_and_only_once() {
        let mut app = App::new();
        app.init_resource::<PartChanges>().add_systems(Update, note_changes);
        let link = PartLink(playlibre_instance::InstanceTree::new().workspace());
        let parts: Vec<Entity> =
            (0..200).map(|_| app.world_mut().spawn((link, Transform::IDENTITY)).id()).collect();
        assert_eq!(take(&mut app).len(), 200);
        assert_eq!(app.world().resource::<PartChanges>().parts, 200);
        assert!(take(&mut app).is_empty(), "nothing changed since");

        let world = app.world_mut();
        world.get_mut::<Transform>(parts[70]).unwrap().translation.x = 1.0;
        // (Now in another table than the rest.)
        world.entity_mut(parts[3]).insert(crate::view::PartAnchored);
        world.get_mut::<Transform>(parts[3]).unwrap().translation.x = 1.0;
        world.resource_mut::<PartChanges>().note(parts[199], LOOK | SHAPE);
        let mut wanted = vec![(parts[70], PLACE), (parts[199], LOOK | SHAPE), (parts[3], PLACE)];
        wanted.sort();
        assert_eq!(take(&mut app), wanted);
        let changes = app.world().resource::<PartChanges>();
        assert_eq!(changes.of(SHAPE | FILE).collect::<Vec<_>>(), [parts[199]]);
        assert!(take(&mut app).is_empty());

        app.world_mut().despawn(parts[0]);
        assert!(take(&mut app).is_empty());
        assert_eq!(app.world().resource::<PartChanges>().parts, 199);
    }
}
