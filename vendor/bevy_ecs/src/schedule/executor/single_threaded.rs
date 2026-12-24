#[cfg(feature = "std")]
use core::panic::AssertUnwindSafe;

use alloc::vec::Vec;
use fixedbitset::FixedBitSet;

#[cfg(feature = "trace")]
use alloc::string::ToString as _;
#[cfg(feature = "trace")]
use tracing::info_span;

#[cfg(feature = "std")]
use crate::{error::BevyError, system::BoxedSystem};
use crate::{
    error::{ErrorContext, ErrorHandler},
    schedule::{
        is_apply_deferred, BoxedCondition, ConditionWithAccess, SystemExecutor, SystemSchedule,
    },
    system::{RunSystemError, ScheduleSystem},
    world::World,
};

#[cfg(feature = "hotpatching")]
use crate::{change_detection::DetectChanges, HotPatchChanges};

use super::__rust_begin_short_backtrace;

/// Whether a [`SingleThreadedExecutor`] runs a system.
#[derive(Clone, Copy)]
pub enum Wanted {
    /// Always.
    Yes,
    /// Never. It is still in the schedule, so the order of the others stays
    /// the same.
    No,
    /// Only while this says so.
    While(fn(&World) -> bool),
    /// Not before this says so, and always from then on. It is only asked
    /// again once there are entities of a new kind (a new
    /// [`Archetype`](crate::archetype::Archetype)), so it costs nothing.
    Once(fn(&World) -> bool),
}

/// Lets a schedule stop at certain systems (see [`SingleThreadedExecutor::holding`]).
/// The next run of that schedule goes on from there.
#[derive(crate::resource::Resource, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Holding {
    /// Every run goes to the end.
    #[default]
    Off,
    /// The next run stops before the first such system.
    On,
    /// One stopped there.
    Held,
}

/// A system that may run.
#[derive(Clone, Copy)]
struct Step {
    index: usize,
    when: Option<fn(&World) -> bool>,
    /// Whether it, or a set it is in, has conditions.
    conditions: bool,
    applies: bool,
    /// Whether a run can stop before it.
    holds: bool,
}

/// Runs the schedule using a single thread.
///
/// Useful if you're dealing with a single-threaded environment, saving your threads for
/// other things, or just trying minimize overhead.
#[derive(Default)]
pub struct SingleThreadedExecutor {
    /// System sets whose conditions have been evaluated.
    evaluated_sets: FixedBitSet,
    /// Systems that have run or been skipped.
    completed_systems: FixedBitSet,
    /// Systems that have run but have not had their buffers applied.
    unapplied_systems: FixedBitSet,
    /// Setting when true applies deferred system buffers after all systems have run
    apply_final_deferred: bool,
    /// Tells by its [`path`](crate::system::System::path) whether a system runs.
    choose: Option<fn(&'static str) -> Wanted>,
    /// Tells by its path whether a run can stop before a system.
    holds: Option<fn(&'static str) -> bool>,
    /// Where in `wanted` a run stopped, for the next one to go on.
    held: Option<usize>,
    /// The systems that may run, in order.
    wanted: Vec<Step>,
    /// The systems that don't run yet (see [`Wanted::Once`]).
    asleep: Vec<(Step, fn(&World) -> bool)>,
    /// How many archetypes there were when those were last asked about.
    archetypes: usize,
}

impl SystemExecutor for SingleThreadedExecutor {
    fn init(&mut self, schedule: &SystemSchedule) {
        // pre-allocate space
        let sys_count = schedule.system_ids.len();
        let set_count = schedule.set_ids.len();
        self.evaluated_sets = FixedBitSet::with_capacity(set_count);
        self.completed_systems = FixedBitSet::with_capacity(sys_count);
        self.unapplied_systems = FixedBitSet::with_capacity(sys_count);
        self.wanted.clear();
        self.asleep.clear();
        self.archetypes = 0;
        self.held = None;
        for (index, system) in schedule.systems.iter().enumerate() {
            let step = |when| Step {
                index,
                when,
                conditions: !schedule.system_conditions[index].is_empty()
                    || !schedule.sets_with_conditions_of_systems[index].is_clear(),
                applies: is_apply_deferred(&*system.system),
                holds: self.holds.is_some_and(|holds| holds(system.system.path())),
            };
            match self.choose.map_or(Wanted::Yes, |choose| choose(system.system.path())) {
                Wanted::Yes => self.wanted.push(step(None)),
                Wanted::No => {}
                Wanted::While(when) => self.wanted.push(step(Some(when))),
                Wanted::Once(when) => self.asleep.push((step(None), when)),
            }
        }
    }

    fn run(
        &mut self,
        schedule: &mut SystemSchedule,
        world: &mut World,
        _skip_systems: Option<&FixedBitSet>,
        error_handler: ErrorHandler,
    ) {
        // If stepping is enabled, make sure we skip those systems that should
        // not be run.
        #[cfg(feature = "bevy_debug_stepping")]
        if let Some(skipped_systems) = _skip_systems {
            // mark skipped systems as completed
            self.completed_systems |= skipped_systems;
        }

        #[cfg(feature = "hotpatching")]
        let hotpatch_tick = world
            .get_resource_ref::<HotPatchChanges>()
            .map(|r| r.last_changed())
            .unwrap_or_default();

        let held = self.held.take();
        if held.is_none() {
            self.wake(world, 0);
        }
        let mut next = held.unwrap_or(0);
        while let Some(&Step { index: system_index, when, conditions, applies, holds }) =
            self.wanted.get(next)
        {
            if holds
                && held != Some(next)
                && let Some(mut holding) = world.get_resource_mut::<Holding>()
                && *holding == Holding::On
            {
                *holding = Holding::Held;
                self.held = Some(next);
                return;
            }
            next += 1;
            if when.is_some_and(|when| !when(world)) {
                continue;
            }
            if applies && self.unapplied_systems.is_clear() {
                continue;
            }
            let system = &mut schedule.systems[system_index].system;

            #[cfg(feature = "trace")]
            let name = system.name();
            #[cfg(feature = "trace")]
            let should_run_span = info_span!("check_conditions", name = name.to_string()).entered();

            let mut should_run = !self.completed_systems.contains(system_index);
            if conditions {
                for set_idx in schedule.sets_with_conditions_of_systems[system_index].ones() {
                    if self.evaluated_sets.contains(set_idx) {
                        continue;
                    }

                    // evaluate system set's conditions
                    let set_conditions_met = evaluate_and_fold_conditions(
                        &mut schedule.set_conditions[set_idx],
                        world,
                        error_handler,
                        system,
                        true,
                    );

                    if !set_conditions_met {
                        self.completed_systems
                            .union_with(&schedule.systems_in_sets_with_conditions[set_idx]);
                    }

                    should_run &= set_conditions_met;
                    self.evaluated_sets.insert(set_idx);
                }

                // evaluate system's conditions
                let system_conditions_met = evaluate_and_fold_conditions(
                    &mut schedule.system_conditions[system_index],
                    world,
                    error_handler,
                    system,
                    false,
                );

                should_run &= system_conditions_met;

                // system has either been skipped or will run
                self.completed_systems.insert(system_index);
            }

            #[cfg(feature = "trace")]
            should_run_span.exit();

            #[cfg(feature = "hotpatching")]
            if hotpatch_tick.is_newer_than(system.get_last_run(), world.change_tick()) {
                system.refresh_hotpatch();
            }

            if !should_run {
                continue;
            }

            if applies {
                self.apply_deferred(schedule, world, error_handler);
                next += self.wake(world, system_index);
                continue;
            }

            let f = |system: &mut _| {
                if let Err(RunSystemError::Failed(err)) =
                    __rust_begin_short_backtrace::run_without_applying_deferred(system, world)
                {
                    error_handler(
                        err,
                        ErrorContext::System {
                            name: system.name(),
                            last_run: system.get_last_run(),
                        },
                    );
                }
            };

            #[cfg(feature = "std")]
            {
                handle_unwind(f, system, error_handler, "System panicked");
            }

            #[cfg(not(feature = "std"))]
            {
                let mut f = f;
                (f)(system);
            }

            if system.has_deferred() {
                self.unapplied_systems.insert(system_index);
            }
        }

        if self.apply_final_deferred {
            self.apply_deferred(schedule, world, error_handler);
        }
        self.evaluated_sets.clear();
        self.completed_systems.clear();
    }

    fn set_apply_final_deferred(&mut self, apply_final_deferred: bool) {
        self.apply_final_deferred = apply_final_deferred;
    }
}

impl SingleThreadedExecutor {
    /// Creates a new single-threaded executor for use in a [`Schedule`].
    ///
    /// [`Schedule`]: crate::schedule::Schedule
    pub const fn new() -> Self {
        Self {
            evaluated_sets: FixedBitSet::new(),
            completed_systems: FixedBitSet::new(),
            unapplied_systems: FixedBitSet::new(),
            apply_final_deferred: true,
            choose: None,
            holds: None,
            held: None,
            wanted: Vec::new(),
            asleep: Vec::new(),
            archetypes: 0,
        }
    }

    /// Runs only the systems that `choose` wants, asked by their
    /// [`path`](crate::system::System::path).
    pub const fn choosing(choose: fn(&'static str) -> Wanted) -> Self {
        let mut executor = Self::new();
        executor.choose = Some(choose);
        executor
    }

    /// Lets a run stop before the systems that `holds` picks by their path,
    /// when [`Holding`] asks for it. What the systems before it queued is
    /// applied when it would have been without the stop.
    pub const fn holding(mut self, holds: fn(&'static str) -> bool) -> Self {
        self.holds = Some(holds);
        self
    }

    /// Adds the systems of [`Wanted::Once`] whose time has come, in their places. Tells how many
    /// of those are before the system `now`.
    fn wake(&mut self, world: &World, now: usize) -> usize {
        let archetypes = world.archetypes().len();
        if self.asleep.is_empty() || archetypes == self.archetypes {
            return 0;
        }
        self.archetypes = archetypes;
        let Self { asleep, wanted, .. } = self;
        let mut before = 0;
        asleep.retain(|(step, when)| {
            let wake = when(world);
            if wake {
                let place = wanted.partition_point(|other| other.index < step.index);
                wanted.insert(place, *step);
                before += usize::from(step.index < now);
            }
            !wake
        });
        before
    }

    fn apply_deferred(
        &mut self,
        schedule: &mut SystemSchedule,
        world: &mut World,
        error_handler: ErrorHandler,
    ) {
        for system_index in self.unapplied_systems.ones() {
            let system = &mut schedule.systems[system_index].system;
            #[cfg(not(feature = "std"))]
            {
                system.apply_deferred(world);
                let _ = error_handler;
            }

            #[cfg(feature = "std")]
            {
                handle_unwind(
                    |system| system.apply_deferred(world),
                    system,
                    error_handler,
                    "Encountered a panic while applying system buffers",
                );
            }
        }

        self.unapplied_systems.clear();
    }
}

fn evaluate_and_fold_conditions(
    conditions: &mut [ConditionWithAccess],
    world: &mut World,
    error_handler: ErrorHandler,
    for_system: &ScheduleSystem,
    on_set: bool,
) -> bool {
    #[cfg(feature = "hotpatching")]
    let hotpatch_tick = world
        .get_resource_ref::<HotPatchChanges>()
        .map(|r| r.last_changed())
        .unwrap_or_default();

    #[expect(
        clippy::unnecessary_fold,
        reason = "Short-circuiting here would prevent conditions from mutating their own state as needed."
    )]
    conditions
        .iter_mut()
        .map(|ConditionWithAccess { condition, .. }| {
            #[cfg(feature = "hotpatching")]
            if hotpatch_tick.is_newer_than(condition.get_last_run(), world.change_tick()) {
                condition.refresh_hotpatch();
            }
            let f = |condition: &mut BoxedCondition| {
                __rust_begin_short_backtrace::readonly_run(&mut **condition, world).unwrap_or_else(
                    |err| {
                        if let RunSystemError::Failed(err) = err {
                            error_handler(
                                err,
                                ErrorContext::RunCondition {
                                    name: condition.name(),
                                    last_run: condition.get_last_run(),
                                    system: for_system.name(),
                                    on_set,
                                },
                            );
                        };
                        false
                    },
                )
            };
            #[cfg(not(feature = "std"))]
            let result = {
                let mut f = f;
                f(condition)
            };
            #[cfg(feature = "std")]
            let result =
                handle_unwind_in_run_condition(f, condition, for_system, on_set, error_handler);
            result
        })
        .fold(true, |acc, res| acc && res)
}

/// Handle a potential panic by invoking the error handler
#[cfg(feature = "std")]
fn handle_unwind(
    f: impl FnOnce(&mut BoxedSystem),
    system: &mut BoxedSystem,
    error_handler: ErrorHandler,
    error_message: &str,
) {
    let potential_unwind = std::panic::catch_unwind(AssertUnwindSafe(|| f(system)));
    if let Err(payload) = potential_unwind {
        __rust_begin_short_backtrace::error_handler(
            error_handler,
            BevyError::panic(error_message, payload),
            ErrorContext::System {
                name: system.name(),
                last_run: system.get_last_run(),
            },
        );
    }
}

/// Handle a potential panic by invoking the error handler
#[cfg(feature = "std")]
fn handle_unwind_in_run_condition(
    f: impl FnOnce(&mut BoxedCondition) -> bool,
    condition: &mut BoxedCondition,
    for_system: &ScheduleSystem,
    on_set: bool,
    error_handler: ErrorHandler,
) -> bool {
    let potential_unwind = std::panic::catch_unwind(AssertUnwindSafe(|| f(condition)));
    match potential_unwind {
        Ok(r) => r,
        Err(payload) => {
            let err = BevyError::panic("Encountered panic", payload);
            __rust_begin_short_backtrace::error_handler(
                error_handler,
                err,
                ErrorContext::RunCondition {
                    name: condition.name(),
                    last_run: condition.get_last_run(),
                    system: for_system.name(),
                    on_set,
                },
            );
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Holding, SingleThreadedExecutor, Wanted};
    use crate::prelude::*;
    use alloc::vec::Vec;

    #[derive(Component)]
    struct Lamp;

    #[derive(Resource, Default)]
    struct Ran(Vec<&'static str>);

    fn has_lamp(world: &World) -> bool {
        let kinds = world.archetypes().component_index();
        world.components().component_id::<Lamp>().is_some_and(|id| kinds.contains_key(&id))
    }

    fn first(mut ran: ResMut<Ran>) {
        ran.0.push("first");
    }

    fn hang(mut commands: Commands, mut hung: Local<bool>, runs: Res<Runs>) {
        if runs.0 == 2 && !*hung {
            *hung = true;
            commands.spawn(Lamp);
        }
    }

    fn shine(mut ran: ResMut<Ran>) {
        ran.0.push("shine");
    }

    fn last(mut ran: ResMut<Ran>) {
        ran.0.push("last");
    }

    #[derive(Resource)]
    struct Runs(u32);

    #[test]
    fn a_run_stops_and_goes_on() {
        let mut world = World::new();
        world.init_resource::<Ran>();
        fn spawn(mut commands: Commands) {
            commands.spawn(Lamp);
        }
        fn count(lamps: Query<&Lamp>, mut ran: ResMut<Ran>) {
            ran.0.push(["none", "one", "two"][lamps.iter().len()]);
        }
        let holds = |path: &'static str| path.ends_with("::shine");
        let mut schedule = Schedule::default();
        schedule.set_executor(SingleThreadedExecutor::new().holding(holds));
        schedule.add_systems((first, spawn, shine, count).chain());
        let mut run = |world: &mut World, holding: Holding| {
            world.insert_resource(holding);
            schedule.run(world);
            (core::mem::take(&mut world.resource_mut::<Ran>().0), *world.resource::<Holding>())
        };
        assert_eq!(run(&mut world, Holding::Off), (alloc::vec!["first", "shine", "one"], Holding::Off));
        assert_eq!(run(&mut world, Holding::On), (alloc::vec!["first"], Holding::Held));
        // Goes on, whether or not it could stop again.
        assert_eq!(run(&mut world, Holding::On), (alloc::vec!["shine", "two"], Holding::On));
        assert_eq!(run(&mut world, Holding::On).1, Holding::Held);
        assert_eq!(run(&mut world, Holding::Off).0.first(), Some(&"shine"));
    }

    #[test]
    fn a_system_sleeps_until_it_is_wanted_once() {
        let mut world = World::new();
        world.init_resource::<Ran>();
        let mut schedule = Schedule::default();
        // One before the commands are applied, one after.
        let choose = |path: &'static str| match path.rsplit("::").next() {
            Some("first" | "shine") => Wanted::Once(has_lamp),
            Some("unused") => Wanted::No,
            _ => Wanted::Yes,
        };
        fn unused() {
            unreachable!();
        }
        schedule.set_executor(SingleThreadedExecutor::choosing(choose));
        schedule.add_systems((first, hang, shine, last, unused).chain());
        fn run(schedule: &mut Schedule, world: &mut World, runs: u32) -> Vec<&'static str> {
            world.insert_resource(Runs(runs));
            schedule.run(world);
            core::mem::take(&mut world.resource_mut::<Ran>().0)
        }
        assert_eq!(run(&mut schedule, &mut world, 1), ["last"]);
        // Woken by the commands in the middle: what already passed waits for the next run, and
        // nothing runs twice.
        assert_eq!(run(&mut schedule, &mut world, 2), ["shine", "last"]);
        assert_eq!(run(&mut schedule, &mut world, 3), ["first", "shine", "last"]);
        let lamp = world.query_filtered::<Entity, With<Lamp>>().single(&world).unwrap();
        world.despawn(lamp);
        assert_eq!(run(&mut schedule, &mut world, 4), ["first", "shine", "last"]);
    }
}
