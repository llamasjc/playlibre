//! PlayLibre: finds which entities changed by looking over the change ticks of
//! [`RUN`] entities of a table at a time. In a big world next to nothing changes
//! in a frame, and a run without changes is passed over after one quick test.

use bevy_asset::{Asset, AssetEvent, AssetId};
use bevy_ecs::{change_detection::ContiguousRef, message::MessageReader};
use bevy_platform::collections::HashSet;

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
pub(crate) fn note_changed_assets<A: Asset>(
    events: &mut MessageReader<AssetEvent<A>>,
    changed: &mut HashSet<AssetId<A>>,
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
            }
        }
    }
}
