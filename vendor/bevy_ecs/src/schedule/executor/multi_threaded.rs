use alloc::{boxed::Box, vec::Vec};
use bevy_platform::cell::SyncUnsafeCell;
use bevy_platform::sync::Arc;
use bevy_platform::time::Instant;
use bevy_tasks::{ComputeTaskPool, Scope, TaskPool, ThreadExecutor};
use concurrent_queue::ConcurrentQueue;
use core::{any::Any, panic::AssertUnwindSafe};
use fixedbitset::FixedBitSet;
use std::sync::{Mutex, MutexGuard};

#[cfg(feature = "trace")]
use tracing::{info_span, Span};

use crate::{
    error::{BevyError, ErrorContext, ErrorHandler, Result},
    prelude::Resource,
    schedule::{
        is_apply_deferred, ConditionWithAccess, SystemExecutor, SystemSchedule, SystemWithAccess,
    },
    system::{BoxedSystem, RunSystemError, ScheduleSystem},
    world::{unsafe_world_cell::UnsafeWorldCell, World},
};
#[cfg(feature = "hotpatching")]
use crate::{prelude::DetectChanges, HotPatchChanges};

use super::__rust_begin_short_backtrace;

/// Borrowed data used by the [`MultiThreadedExecutor`].
struct Environment<'env, 'sys> {
    executor: &'env MultiThreadedExecutor,
    systems: &'sys [SyncUnsafeCell<SystemWithAccess>],
    conditions: SyncUnsafeCell<Conditions<'sys>>,
    world_cell: UnsafeWorldCell<'env>,
}

struct Conditions<'a> {
    system_conditions: &'a mut [Vec<ConditionWithAccess>],
    set_conditions: &'a mut [Vec<ConditionWithAccess>],
    sets_with_conditions_of_systems: &'a [FixedBitSet],
    systems_in_sets_with_conditions: &'a [FixedBitSet],
}

impl<'env, 'sys> Environment<'env, 'sys> {
    fn new(
        executor: &'env MultiThreadedExecutor,
        schedule: &'sys mut SystemSchedule,
        world: &'env mut World,
    ) -> Self {
        Environment {
            executor,
            systems: SyncUnsafeCell::from_mut(schedule.systems.as_mut_slice()).as_slice_of_cells(),
            conditions: SyncUnsafeCell::new(Conditions {
                system_conditions: &mut schedule.system_conditions,
                set_conditions: &mut schedule.set_conditions,
                sets_with_conditions_of_systems: &schedule.sets_with_conditions_of_systems,
                systems_in_sets_with_conditions: &schedule.systems_in_sets_with_conditions,
            }),
            world_cell: world.as_unsafe_world_cell(),
        }
    }
}

bevy_tasks::cfg::multi_threaded! {
    if {
        /// Whether this is the thread `executor` runs its tasks on.
        fn on_its_thread(executor: &ThreadExecutor) -> bool {
            executor.ticker().is_some()
        }
    } else {
        /// Without threads, as in browsers, every task runs on the calling one.
        fn on_its_thread(_: &ThreadExecutor) -> bool {
            true
        }
    }
}

/// A system that took no longer than this is run by the thread that found it
/// ready, in nanoseconds: waking another thread up for it costs more.
const LIGHT: u32 = 50_000;

/// The thread that other systems may be waiting for doesn't take on more than
/// this at once, unless it is the last thing left to do.
const SHORT: u32 = 100_000;

/// What the thread that hands systems out may run itself, besides the systems
/// any thread may run.
#[derive(Copy, Clone)]
struct Here {
    /// Exclusive systems: this is the thread that runs the schedule.
    scope: bool,
    /// Systems that use non-send data: this is the main thread.
    external: bool,
}

impl Here {
    const WORKER: Self = Here {
        scope: false,
        external: false,
    };

    /// Whether other systems may be waiting for this very thread.
    fn wanted(self) -> bool {
        self.scope || self.external
    }
}

/// Per-system data used by the [`MultiThreadedExecutor`].
// Copied here because it can't be read from the system when it's running.
struct SystemTaskMetadata {
    /// The set of systems whose `component_access_set()` conflicts with this one.
    conflicting_systems: FixedBitSet,
    /// The set of systems whose `component_access_set()` conflicts with this system's conditions.
    /// Note that this is separate from `conflicting_systems` to handle the case where
    /// a system is skipped by an earlier system set condition or system stepping,
    /// and needs access to run its conditions but not for itself.
    condition_conflicting_systems: FixedBitSet,
    /// Indices of the systems that directly depend on the system.
    dependents: Vec<usize>,
    /// Is `true` if the system does not access `!Send` data.
    is_send: bool,
    /// Is `true` if the system is exclusive.
    is_exclusive: bool,
    /// How long the system took lately, in nanoseconds, leaning towards the
    /// longest. `None` before its first run.
    cost: Option<u32>,
}

impl SystemTaskMetadata {
    /// Whether any thread can run the system, and quicker than it could hand
    /// it to another one.
    fn is_light(&self) -> bool {
        self.is_send && !self.is_exclusive && self.cost.is_some_and(|cost| cost <= LIGHT)
    }
}

/// The result of running a system that is sent across a channel.
struct SystemResult {
    system_index: usize,
    /// How long it took, in nanoseconds.
    took: u32,
}

/// Runs the schedule using a thread pool. Non-conflicting systems can run in parallel.
pub struct MultiThreadedExecutor {
    /// The running state, protected by a mutex so that a reference to the executor can be shared across tasks.
    state: Mutex<ExecutorState>,
    /// Queue of system completion events.
    system_completion: ConcurrentQueue<SystemResult>,
    /// Setting when true applies deferred system buffers after all systems have run
    apply_final_deferred: bool,
    /// When set, tells the executor that a thread has panicked.
    panic_payload: Mutex<Option<Box<dyn Any + Send>>>,
    starting_systems: FixedBitSet,
    /// Cached tracing span
    #[cfg(feature = "trace")]
    executor_span: Span,
}

/// The state of the executor while running.
pub struct ExecutorState {
    /// Metadata for scheduling and running system tasks.
    system_task_metadata: Vec<SystemTaskMetadata>,
    /// The set of systems whose `component_access_set()` conflicts with this system set's conditions.
    set_condition_conflicting_systems: Vec<FixedBitSet>,
    /// Returns `true` if a system with non-`Send` access is running.
    local_thread_running: bool,
    /// Returns `true` if an exclusive system is running.
    exclusive_running: bool,
    /// The number of systems that are running.
    num_running_systems: usize,
    /// The number of dependencies each system has that have not been satisfied. A dependency
    /// is satisfied when the predecessor completes.
    num_dependencies_remaining: Vec<usize>,
    /// System sets whose conditions have been evaluated.
    evaluated_sets: FixedBitSet,
    /// Systems that have no remaining dependencies and are waiting to run.
    ready_systems: FixedBitSet,
    /// copy of `ready_systems`
    ready_systems_copy: FixedBitSet,
    /// Systems that are running.
    running_systems: FixedBitSet,
    /// Systems that got skipped.
    skipped_systems: FixedBitSet,
    /// Systems whose conditions have been evaluated and were run or skipped.
    completed_systems: FixedBitSet,
    /// Systems that have run but have not had their buffers applied.
    unapplied_systems: FixedBitSet,
}

/// References to data required by the executor.
/// This is copied to each system task so that can invoke the executor when they complete.
// These all need to outlive 'scope in order to be sent to new tasks,
// and keeping them all in a struct means we can use lifetime elision.
#[derive(Copy, Clone)]
struct Context<'scope, 'env, 'sys> {
    environment: &'env Environment<'env, 'sys>,
    scope: &'scope Scope<'scope, 'env, ()>,
    error_handler: ErrorHandler,
    /// The thread that runs the schedule.
    scope_thread: Here,
    /// The thread that systems with non-send data have to run on.
    main_thread: Here,
}

impl Default for MultiThreadedExecutor {
    fn default() -> Self {
        Self::new()
    }
}

impl SystemExecutor for MultiThreadedExecutor {
    fn init(&mut self, schedule: &SystemSchedule) {
        let state = self.state.get_mut().unwrap();
        // pre-allocate space
        let sys_count = schedule.system_ids.len();
        let set_count = schedule.set_ids.len();

        self.system_completion = ConcurrentQueue::bounded(sys_count.max(1));
        self.starting_systems = FixedBitSet::with_capacity(sys_count);
        state.evaluated_sets = FixedBitSet::with_capacity(set_count);
        state.ready_systems = FixedBitSet::with_capacity(sys_count);
        state.ready_systems_copy = FixedBitSet::with_capacity(sys_count);
        state.running_systems = FixedBitSet::with_capacity(sys_count);
        state.completed_systems = FixedBitSet::with_capacity(sys_count);
        state.skipped_systems = FixedBitSet::with_capacity(sys_count);
        state.unapplied_systems = FixedBitSet::with_capacity(sys_count);

        state.system_task_metadata = Vec::with_capacity(sys_count);
        for index in 0..sys_count {
            state.system_task_metadata.push(SystemTaskMetadata {
                conflicting_systems: FixedBitSet::with_capacity(sys_count),
                condition_conflicting_systems: FixedBitSet::with_capacity(sys_count),
                dependents: schedule.system_dependents[index].clone(),
                is_send: schedule.systems[index].system.is_send(),
                is_exclusive: schedule.systems[index].access.is_exclusive(),
                cost: None,
            });
            // A system with no dependencies is a starting system.
            if schedule.system_dependencies[index] == 0 {
                self.starting_systems.insert(index);
            }
        }

        {
            #[cfg(feature = "trace")]
            let _span = info_span!("calculate conflicting systems").entered();
            for index1 in 0..sys_count {
                let system1 = &schedule.systems[index1];
                for index2 in 0..index1 {
                    let system2 = &schedule.systems[index2];
                    if !system2.access.is_compatible(&system1.access) {
                        state.system_task_metadata[index1]
                            .conflicting_systems
                            .insert(index2);
                        state.system_task_metadata[index2]
                            .conflicting_systems
                            .insert(index1);
                    }
                }

                for index2 in 0..sys_count {
                    let system2 = &schedule.systems[index2];
                    if schedule.system_conditions[index1]
                        .iter()
                        .any(|condition| !system2.access.is_compatible(&condition.access))
                    {
                        state.system_task_metadata[index1]
                            .condition_conflicting_systems
                            .insert(index2);
                    }
                }
            }

            state.set_condition_conflicting_systems.clear();
            state.set_condition_conflicting_systems.reserve(set_count);
            for set_idx in 0..set_count {
                let mut conflicting_systems = FixedBitSet::with_capacity(sys_count);
                for sys_index in 0..sys_count {
                    let system = &schedule.systems[sys_index];
                    if schedule.set_conditions[set_idx]
                        .iter()
                        .any(|condition| !system.access.is_compatible(&condition.access))
                    {
                        conflicting_systems.insert(sys_index);
                    }
                }
                state
                    .set_condition_conflicting_systems
                    .push(conflicting_systems);
            }
        }

        state.num_dependencies_remaining = Vec::with_capacity(sys_count);
    }

    fn run(
        &mut self,
        schedule: &mut SystemSchedule,
        world: &mut World,
        _skip_systems: Option<&FixedBitSet>,
        error_handler: ErrorHandler,
    ) {
        let state = self.state.get_mut().unwrap();
        // reset counts
        if schedule.systems.is_empty() {
            return;
        }
        state.num_running_systems = 0;
        state
            .num_dependencies_remaining
            .clone_from(&schedule.system_dependencies);
        state.ready_systems.clone_from(&self.starting_systems);

        // If stepping is enabled, make sure we skip those systems that should
        // not be run.
        #[cfg(feature = "bevy_debug_stepping")]
        if let Some(skipped_systems) = _skip_systems {
            debug_assert_eq!(skipped_systems.len(), state.completed_systems.len());
            // mark skipped systems as completed
            state.completed_systems |= skipped_systems;

            // signal the dependencies for each of the skipped systems, as
            // though they had run
            for system_index in skipped_systems.ones() {
                state.signal_dependents(system_index);
                state.ready_systems.remove(system_index);
            }
        }

        let thread_executor = world
            .get_resource::<MainThreadExecutor>()
            .map(|e| e.0.clone());
        let thread_executor = thread_executor.as_deref();

        let here = Here {
            scope: true,
            external: thread_executor.is_none_or(on_its_thread),
        };

        let environment = &Environment::new(self, schedule, world);

        ComputeTaskPool::get_or_init(TaskPool::default).scope_with_executor(
            false,
            thread_executor,
            |scope| {
                let context = Context {
                    environment,
                    scope,
                    error_handler,
                    scope_thread: here,
                    main_thread: Here {
                        scope: here.external,
                        external: true,
                    },
                };

                // The first tick won't need to process finished systems, but we still need to run the loop in
                // tick_executor() in case a system completes while the first tick still holds the mutex.
                context.tick_executor(here);
            },
        );

        // End the borrows of self and world in environment by copying out the reference to systems.
        let systems = environment.systems;

        let state = self.state.get_mut().unwrap();
        if self.apply_final_deferred {
            // Do one final apply buffers after all systems have completed
            // Commands should be applied while on the scope's thread, not the executor's thread
            let res = apply_deferred(&state.unapplied_systems, systems, world, error_handler);
            if let Err(payload) = res {
                let panic_payload = self.panic_payload.get_mut().unwrap();
                *panic_payload = Some(payload);
            }
            state.unapplied_systems.clear();
        }

        // check to see if there was a panic
        let payload = self.panic_payload.get_mut().unwrap();
        if let Some(payload) = payload.take() {
            std::panic::resume_unwind(payload);
        }

        debug_assert!(state.ready_systems.is_clear());
        debug_assert!(state.running_systems.is_clear());
        state.evaluated_sets.clear();
        state.skipped_systems.clear();
        state.completed_systems.clear();
    }

    fn set_apply_final_deferred(&mut self, value: bool) {
        self.apply_final_deferred = value;
    }
}

impl<'scope, 'env: 'scope, 'sys> Context<'scope, 'env, 'sys> {
    /// Runs a system and tells the executor that it finished.
    ///
    /// # Safety
    /// - The system must be marked as running, and nothing else may run it.
    /// - No system with conflicting world access may be running.
    unsafe fn run_system(&self, system_index: usize) {
        let environment = self.environment;
        // SAFETY: this system is not running, no other reference exists
        let SystemWithAccess { system, access } =
            unsafe { &mut *environment.systems[system_index].get() };
        let is_exclusive = access.is_exclusive();
        let began = Instant::now();
        let res = handle_errors(
            |system| {
                if is_exclusive {
                    // SAFETY: the caller ensures that no other system runs, which means
                    // that nothing else currently has access to the world.
                    let world = unsafe { environment.world_cell.world_mut() };
                    __rust_begin_short_backtrace::run(system, world)
                } else {
                    // SAFETY:
                    // - The caller ensures that we have permission to
                    // access the world data used by the system.
                    // - `is_exclusive` returned false
                    unsafe {
                        __rust_begin_short_backtrace::run_unsafe(system, environment.world_cell)
                    }
                }
            },
            system,
            self.error_handler,
            if is_exclusive {
                "Exclusive system panicked"
            } else {
                "System panicked"
            },
        );
        let took = u32::try_from(began.elapsed().as_nanos()).unwrap_or(u32::MAX);
        self.system_completed(system_index, took, res);
    }

    /// Applies the buffers of `unapplied_systems` as the system `system_index`.
    ///
    /// # Safety
    /// No system may be running.
    unsafe fn run_apply_deferred(&self, system_index: usize, unapplied_systems: &FixedBitSet) {
        // SAFETY: the caller ensures that no system runs, which means that
        // nothing else currently has access to the world.
        let world = unsafe { self.environment.world_cell.world_mut() };
        let res = apply_deferred(
            unapplied_systems,
            self.environment.systems,
            world,
            self.error_handler,
        );
        self.system_completed(system_index, 0, res);
    }

    fn system_completed(
        &self,
        system_index: usize,
        took: u32,
        res: Result<(), Box<dyn Any + Send>>,
    ) {
        // tell the executor that the system finished
        self.environment
            .executor
            .system_completion
            .push(SystemResult { system_index, took })
            .unwrap_or_else(|error| unreachable!("{}", error));
        if let Err(payload) = res {
            // set the payload to propagate the error
            let mut panic_payload = self.environment.executor.panic_payload.lock().unwrap();
            *panic_payload = Some(payload);
        }
    }

    #[expect(
        clippy::mut_from_ref,
        reason = "Field is only accessed here and is guarded by lock with a documented safety comment"
    )]
    fn try_lock<'a>(&'a self) -> Option<(&'a mut Conditions<'sys>, MutexGuard<'a, ExecutorState>)> {
        let guard = self.environment.executor.state.try_lock().ok()?;
        // SAFETY: This is an exclusive access as no other location fetches conditions mutably, and
        // is synchronized by the lock on the executor state.
        let conditions = unsafe { &mut *self.environment.conditions.get() };
        Some((conditions, guard))
    }

    /// Hands out the systems that are ready, and runs on this thread those
    /// that would only be slower on another one, until none are left.
    fn tick_executor(&self, here: Here) {
        // Ensure that the executor handles any events pushed to the system_completion queue by this thread.
        // If this thread acquires the lock, the executor runs after the push() and they are processed.
        // If this thread does not acquire the lock, then the is_empty() check on the other thread runs
        // after the lock is released, which is after try_lock() failed, which is after the push()
        // on this thread, so the is_empty() check will see the new events and loop.
        loop {
            let Some((conditions, mut guard)) = self.try_lock() else {
                return;
            };
            let own = guard.tick(self, conditions, here);
            // Make sure we drop the guard before checking system_completion.is_empty(), or we could lose events.
            // (Nor may it be held while a system runs: the others have to be handed out meanwhile.)
            drop(guard);
            match own {
                // SAFETY: `tick` marked the system as running for this thread, and saw
                // that no system with conflicting world access is running.
                Some(Own::System(system_index)) => unsafe { self.run_system(system_index) },
                // SAFETY: `tick` marked an exclusive system as running, and saw that
                // no other one is.
                Some(Own::ApplyDeferred(system_index, unapplied_systems)) => unsafe {
                    self.run_apply_deferred(system_index, &unapplied_systems);
                },
                None => {
                    if self.environment.executor.system_completion.is_empty() {
                        return;
                    }
                }
            }
        }
    }
}

/// What the thread that handed out systems is to run itself.
enum Own {
    System(usize),
    /// The system that applies buffers, and the systems whose buffers it applies.
    ApplyDeferred(usize, FixedBitSet),
}

impl MultiThreadedExecutor {
    /// Creates a new `multi_threaded` executor for use with a [`Schedule`].
    ///
    /// [`Schedule`]: crate::schedule::Schedule
    pub fn new() -> Self {
        Self {
            state: Mutex::new(ExecutorState::new()),
            system_completion: ConcurrentQueue::unbounded(),
            starting_systems: FixedBitSet::new(),
            apply_final_deferred: true,
            panic_payload: Mutex::new(None),
            #[cfg(feature = "trace")]
            executor_span: info_span!("multithreaded executor"),
        }
    }
}

impl ExecutorState {
    fn new() -> Self {
        Self {
            system_task_metadata: Vec::new(),
            set_condition_conflicting_systems: Vec::new(),
            num_running_systems: 0,
            num_dependencies_remaining: Vec::new(),
            local_thread_running: false,
            exclusive_running: false,
            evaluated_sets: FixedBitSet::new(),
            ready_systems: FixedBitSet::new(),
            ready_systems_copy: FixedBitSet::new(),
            running_systems: FixedBitSet::new(),
            skipped_systems: FixedBitSet::new(),
            completed_systems: FixedBitSet::new(),
            unapplied_systems: FixedBitSet::new(),
        }
    }

    fn tick(
        &mut self,
        context: &Context,
        conditions: &mut Conditions,
        here: Here,
    ) -> Option<Own> {
        #[cfg(feature = "trace")]
        let _span = context.environment.executor.executor_span.enter();

        for result in context.environment.executor.system_completion.try_iter() {
            self.finish_system_and_handle_dependents(result);
        }

        // SAFETY:
        // - `finish_system_and_handle_dependents` has updated the currently running systems.
        // - `rebuild_active_access` locks access for all currently running systems.
        unsafe {
            self.spawn_system_tasks(context, conditions, here)
        }
    }

    /// Gives every system that can run now to a thread. Comes back with the
    /// one that this thread is to run, if any. As long as there is one, systems
    /// may be left that could run too: the caller has to call this again after it.
    ///
    /// # Safety
    /// - Caller must ensure that `self.ready_systems` does not contain any systems that
    ///   have been mutably borrowed (such as the systems currently running).
    /// - `world_cell` must have permission to access all world data (not counting
    ///   any world data that is claimed by systems currently running on this executor).
    unsafe fn spawn_system_tasks(
        &mut self,
        context: &Context,
        conditions: &mut Conditions,
        here: Here,
    ) -> Option<Own> {
        if self.exclusive_running {
            return None;
        }
        // Another thread gave this one something to do, and it is waiting for it.
        let awaited = here.wanted() && self.local_thread_running;

        // can't borrow since loop mutably borrows `self`
        let mut ready_systems = core::mem::take(&mut self.ready_systems_copy);
        let mut own = None;

        // Skipping systems may cause their dependents to become ready immediately.
        // If that happens, we need to run again immediately or we may fail to spawn those dependents.
        let mut check_for_new_ready_systems = true;
        while check_for_new_ready_systems && own.is_none() {
            check_for_new_ready_systems = false;

            // First the systems worth another thread, so that they are on their
            // way before this one gets busy.
            ready_systems.clone_from(&self.ready_systems);
            let light = ready_systems
                .ones()
                .map(|system_index| &self.system_task_metadata[system_index])
                .filter(|system_meta| system_meta.is_light())
                .map(|system_meta| system_meta.cost.unwrap_or(0))
                .reduce(u32::saturating_add);
            // A thread that is about to have nothing else to do keeps one of them.
            // (The main thread only sleeps otherwise, until something needs it.)
            let mut kept = None;
            let mut handed_out = self.num_running_systems > 0;
            for system_index in ready_systems.ones() {
                let system_meta = &self.system_task_metadata[system_index];
                if system_meta.is_light() {
                    continue;
                }
                let (is_exclusive, is_send) = (system_meta.is_exclusive, system_meta.is_send);
                // One that needs the whole world doesn't go ahead of the short ones.
                if (is_exclusive && light.is_some()) || !self.can_run(system_index, conditions) {
                    // NOTE: exclusive systems with ambiguities are susceptible to
                    // being significantly displaced here (compared to single-threaded order)
                    // if systems after them in topological order can run
                    // if that becomes an issue, `break;` if exclusive system
                    continue;
                }
                if is_send
                    && !is_exclusive
                    && !awaited
                    && kept.is_none()
                    && light.unwrap_or(0) <= LIGHT
                {
                    kept = Some(system_index);
                    continue;
                }

                // SAFETY: `can_run` returned true.
                if !unsafe { self.start(system_index, context, conditions) } {
                    // signal_dependents may have set more systems to ready.
                    check_for_new_ready_systems = true;
                    continue;
                }

                if is_exclusive {
                    // SAFETY: `can_run` returned true for this system,
                    // which means no systems are currently borrowed.
                    own = unsafe { self.hand_out_exclusive_system(context, system_index, here) };
                    self.ready_systems_copy = ready_systems;
                    return own;
                }

                if !is_send {
                    self.local_thread_running = true;
                    if here.external {
                        own = Some(Own::System(system_index));
                        continue;
                    }
                }
                Self::spawn_system_task(context, system_index, is_send);
                handed_out = true;
            }

            // Then the short ones, one after the other. The main thread leaves
            // them alone while something waits for it.
            if own.is_none() && !awaited {
                ready_systems.clone_from(&self.ready_systems);
                for system_index in ready_systems.ones() {
                    if !self.system_task_metadata[system_index].is_light()
                        || !self.can_run(system_index, conditions)
                    {
                        continue;
                    }
                    // SAFETY: `can_run` returned true.
                    if unsafe { self.start(system_index, context, conditions) } {
                        own = Some(Own::System(system_index));
                        break;
                    }
                    check_for_new_ready_systems = true;
                }
            }

            // With a short one to run first, the kept one is still there after it.
            if own.is_none()
                && let Some(system_index) = kept
                && self.can_run(system_index, conditions)
            {
                let short = self.system_task_metadata[system_index]
                    .cost
                    .is_some_and(|cost| cost <= SHORT);
                // SAFETY: `can_run` returned true.
                if !unsafe { self.start(system_index, context, conditions) } {
                    check_for_new_ready_systems = true;
                } else if here.wanted() && handed_out && !short {
                    Self::spawn_system_task(context, system_index, true);
                } else {
                    own = Some(Own::System(system_index));
                }
            }
        }

        // The main thread is about to be busy with something long, or already
        // has to be elsewhere: what is left is for another thread then.
        let leaves = awaited
            || matches!(own, Some(Own::System(at)) if !self.system_task_metadata[at].is_light());
        if here.wanted() && leaves {
            ready_systems.clone_from(&self.ready_systems);
            if ready_systems.ones().any(|at| {
                let system_meta = &self.system_task_metadata[at];
                system_meta.is_send && !system_meta.is_exclusive && self.can_run(at, conditions)
            }) {
                let context = *context;
                context
                    .scope
                    .spawn(async move { context.tick_executor(Here::WORKER) });
            }
        }

        // give back
        self.ready_systems_copy = ready_systems;
        own
    }

    /// Checks a ready system's conditions. Marks it as running if they are met,
    /// and otherwise as skipped.
    ///
    /// # Safety
    /// - `can_run` must have returned `true` for the system just before, which means that
    ///   there are no systems running whose accesses would conflict with any conditions.
    unsafe fn start(
        &mut self,
        system_index: usize,
        context: &Context,
        conditions: &mut Conditions,
    ) -> bool {
        debug_assert!(!self.running_systems.contains(system_index));
        // SAFETY: The system is ready, so it is not running.
        // Therefore, no other reference to this system exists and there is no aliasing.
        let system = &mut unsafe { &mut *context.environment.systems[system_index].get() }.system;

        #[cfg(feature = "hotpatching")]
        #[expect(
            clippy::undocumented_unsafe_blocks,
            reason = "This actually could result in UB if a system tries to mutate
            `HotPatchChanges`. We allow this as the resource only exists with the `hotpatching` feature.
            and `hotpatching` should never be enabled in release."
        )]
        {
            let world = context.environment.world_cell;
            let hotpatch_tick = unsafe { world.get_resource_ref::<HotPatchChanges>() }
                .map(|r| r.last_changed())
                .unwrap_or_default();
            if hotpatch_tick.is_newer_than(system.get_last_run(), world.change_tick()) {
                system.refresh_hotpatch();
            }
        }

        self.ready_systems.remove(system_index);

        // SAFETY: the caller saw to it that
        // there can be no systems running whose accesses would conflict with any conditions.
        if unsafe {
            !self.should_run(
                system_index,
                system,
                conditions,
                context.environment.world_cell,
                context.error_handler,
            )
        } {
            self.skip_system_and_signal_dependents(system_index);
            return false;
        }

        self.running_systems.insert(system_index);
        self.num_running_systems += 1;
        true
    }

    fn can_run(&mut self, system_index: usize, conditions: &mut Conditions) -> bool {
        let system_meta = &self.system_task_metadata[system_index];
        if system_meta.is_exclusive && self.num_running_systems > 0 {
            return false;
        }

        if !system_meta.is_send && self.local_thread_running {
            return false;
        }

        // TODO: an earlier out if world's archetypes did not change
        for set_idx in conditions.sets_with_conditions_of_systems[system_index]
            .difference(&self.evaluated_sets)
        {
            if !self.set_condition_conflicting_systems[set_idx].is_disjoint(&self.running_systems) {
                return false;
            }
        }

        if !system_meta
            .condition_conflicting_systems
            .is_disjoint(&self.running_systems)
        {
            return false;
        }

        if !self.skipped_systems.contains(system_index)
            && !system_meta
                .conflicting_systems
                .is_disjoint(&self.running_systems)
        {
            return false;
        }

        true
    }

    /// # Safety
    /// * `world` must have permission to read any world data required by
    ///   the system's conditions: this includes conditions for the system
    ///   itself, and conditions for any of the system's sets.
    unsafe fn should_run(
        &mut self,
        system_index: usize,
        system: &mut ScheduleSystem,
        conditions: &mut Conditions,
        world: UnsafeWorldCell,
        error_handler: ErrorHandler,
    ) -> bool {
        let mut should_run = !self.skipped_systems.contains(system_index);

        for set_idx in conditions.sets_with_conditions_of_systems[system_index].ones() {
            if self.evaluated_sets.contains(set_idx) {
                continue;
            }

            // Evaluate the system set's conditions.
            // SAFETY:
            // - The caller ensures that `world` has permission to read any data
            //   required by the conditions.
            let set_conditions_met = unsafe {
                evaluate_and_fold_conditions(
                    &mut conditions.set_conditions[set_idx],
                    world,
                    error_handler,
                    system,
                    true,
                )
            };

            if !set_conditions_met {
                self.skipped_systems
                    .union_with(&conditions.systems_in_sets_with_conditions[set_idx]);
            }

            should_run &= set_conditions_met;
            self.evaluated_sets.insert(set_idx);
        }

        // Evaluate the system's conditions.
        // SAFETY:
        // - The caller ensures that `world` has permission to read any data
        //   required by the conditions.
        let system_conditions_met = unsafe {
            evaluate_and_fold_conditions(
                &mut conditions.system_conditions[system_index],
                world,
                error_handler,
                system,
                false,
            )
        };

        if !system_conditions_met {
            self.skipped_systems.insert(system_index);
        }

        should_run &= system_conditions_met;

        should_run
    }

    /// The caller must have marked the system as running, with no other one
    /// running whose world access conflicts with it. It must not be exclusive.
    fn spawn_system_task(context: &Context, system_index: usize, is_send: bool) {
        // Move the full context object into the new future.
        let context = *context;

        if is_send {
            context.scope.spawn(async move {
                // SAFETY: the system was marked as running for this task.
                unsafe { context.run_system(system_index) };
                context.tick_executor(Here::WORKER);
            });
        } else {
            context.scope.spawn_on_external(async move {
                // SAFETY: the system was marked as running for this task.
                unsafe { context.run_system(system_index) };
                context.tick_executor(context.main_thread);
            });
        }
    }

    /// # Safety
    /// Caller must ensure no systems are currently borrowed.
    unsafe fn hand_out_exclusive_system(
        &mut self,
        context: &Context,
        system_index: usize,
        here: Here,
    ) -> Option<Own> {
        self.exclusive_running = true;
        self.local_thread_running = true;

        // SAFETY: this system is not running, no other reference exists
        let system = unsafe { &*(*context.environment.systems[system_index].get()).system };
        let own = if is_apply_deferred(system) {
            // TODO: avoid allocation
            let unapplied_systems = self.unapplied_systems.clone();
            self.unapplied_systems.clear();
            Own::ApplyDeferred(system_index, unapplied_systems)
        } else {
            Own::System(system_index)
        };
        if here.scope {
            return Some(own);
        }

        // Move the full context object into the new future.
        let context = *context;
        context.scope.spawn_on_scope(async move {
            match own {
                // SAFETY: `can_run` returned true for this system, which means
                // that no other systems currently have access to the world.
                Own::System(system_index) => unsafe { context.run_system(system_index) },
                // SAFETY: as above
                Own::ApplyDeferred(system_index, unapplied_systems) => unsafe {
                    context.run_apply_deferred(system_index, &unapplied_systems);
                },
            }
            context.tick_executor(context.scope_thread);
        });
        None
    }

    fn finish_system_and_handle_dependents(&mut self, result: SystemResult) {
        let SystemResult { system_index, took } = result;

        let cost = &mut self.system_task_metadata[system_index].cost;
        *cost = Some(took.max(cost.map_or(0, |cost| cost - cost / 8)));

        if self.system_task_metadata[system_index].is_exclusive {
            self.exclusive_running = false;
        }

        if self.system_task_metadata[system_index].is_exclusive
            || !self.system_task_metadata[system_index].is_send
        {
            self.local_thread_running = false;
        }

        debug_assert!(self.num_running_systems >= 1);
        self.num_running_systems -= 1;
        self.running_systems.remove(system_index);
        self.completed_systems.insert(system_index);
        self.unapplied_systems.insert(system_index);

        self.signal_dependents(system_index);
    }

    fn skip_system_and_signal_dependents(&mut self, system_index: usize) {
        self.completed_systems.insert(system_index);
        self.signal_dependents(system_index);
    }

    /// Called when `system_index` completes, satisfying one dependency for each of its
    /// dependents and marking any that become ready to run.
    fn signal_dependents(&mut self, system_index: usize) {
        for &dep_idx in &self.system_task_metadata[system_index].dependents {
            let remaining = &mut self.num_dependencies_remaining[dep_idx];
            debug_assert!(*remaining >= 1);
            *remaining -= 1;
            if *remaining == 0 && !self.completed_systems.contains(dep_idx) {
                self.ready_systems.insert(dep_idx);
            }
        }
    }
}

fn apply_deferred(
    unapplied_systems: &FixedBitSet,
    systems: &[SyncUnsafeCell<SystemWithAccess>],
    world: &mut World,
    error_handler: ErrorHandler,
) -> Result<(), Box<dyn Any + Send>> {
    for system_index in unapplied_systems.ones() {
        // SAFETY: none of these systems are running, no other references exist
        let system = &mut unsafe { &mut *systems[system_index].get() }.system;
        handle_errors(
            |system| {
                system.apply_deferred(world);
                Ok(())
            },
            system,
            error_handler,
            "Encountered a panic while applying system buffers",
        )?;
    }
    Ok(())
}

/// # Safety
/// - `world` must have permission to read any world data
///   required by `conditions`.
unsafe fn evaluate_and_fold_conditions(
    conditions: &mut [ConditionWithAccess],
    world: UnsafeWorldCell,
    error_handler: ErrorHandler,
    for_system: &ScheduleSystem,
    on_set: bool,
) -> bool {
    #[expect(
        clippy::unnecessary_fold,
        reason = "Short-circuiting here would prevent conditions from mutating their own state as needed."
    )]
    conditions
        .iter_mut()
        .map(|ConditionWithAccess { condition, .. }| {
            let potential_unwind = std::panic::catch_unwind(AssertUnwindSafe(||
                // SAFETY:
                // - The caller ensures that `world` has permission to read any data
                //   required by the condition.
                unsafe {__rust_begin_short_backtrace::readonly_run_unsafe(&mut **condition, world)}
            ));
            match potential_unwind {
                // Let the error handler handle the panic
                Err(payload) => {
                    __rust_begin_short_backtrace::error_handler(
                        error_handler,
                        BevyError::panic(
                            "Encountered panic",
                            payload,
                        ),
                        ErrorContext::RunCondition {
                            name: condition.name(),
                            last_run: condition.get_last_run(),
                            system: for_system.name(),
                            on_set,
                        },
                    ); false},
                // Condition returned an error, let the error handler handle it
                Ok(Err(RunSystemError::Failed(err))) => {
                    __rust_begin_short_backtrace::error_handler(
                        error_handler,
                        err,
                        ErrorContext::RunCondition {
                            name: condition.name(),
                            last_run: condition.get_last_run(),
                            system: for_system.name(),
                            on_set,
                        },
                    ); false
                },
                Ok(Err(RunSystemError::Skipped(_))) => false,
                Ok(Ok(result)) => result,
            }
        })
        .fold(true, |acc, res| acc && res)
}

/// Handle a potential panic or failed system by invoking the error handler
/// and/or returning a panic payload with which to resume unwinding.
fn handle_errors(
    f: impl FnOnce(&mut BoxedSystem) -> Result<(), RunSystemError>,
    system: &mut BoxedSystem,
    error_handler: ErrorHandler,
    error_message: &str,
) -> Result<(), Box<dyn Any + Send>> {
    let potential_unwind = std::panic::catch_unwind(AssertUnwindSafe(|| f(system)));
    match potential_unwind {
        // Let the error handler handle the panic, passing on any panic it throws
        Err(payload) => std::panic::catch_unwind(AssertUnwindSafe(|| {
            __rust_begin_short_backtrace::error_handler(
                error_handler,
                BevyError::panic(error_message, payload),
                ErrorContext::System {
                    name: system.name(),
                    last_run: system.get_last_run(),
                },
            );
        })),
        // System returned an error, let the error handler handle it, passing on any panic it throws
        Ok(Err(RunSystemError::Failed(err))) => std::panic::catch_unwind(AssertUnwindSafe(|| {
            __rust_begin_short_backtrace::error_handler(
                error_handler,
                err,
                ErrorContext::System {
                    name: system.name(),
                    last_run: system.get_last_run(),
                },
            );
        })),
        // Success (or skipped system)
        _ => Ok(()),
    }
}

/// New-typed [`ThreadExecutor`] [`Resource`] that is used to run systems on the main thread
#[derive(Resource, Clone)]
pub struct MainThreadExecutor(pub Arc<ThreadExecutor<'static>>);

impl Default for MainThreadExecutor {
    fn default() -> Self {
        Self::new()
    }
}

impl MainThreadExecutor {
    /// Creates a new executor that can be used to run systems on the main thread.
    pub fn new() -> Self {
        MainThreadExecutor(TaskPool::get_thread_executor())
    }
}

#[cfg(test)]
mod tests {
    use alloc::string::String;
    use core::{
        panic::AssertUnwindSafe,
        sync::atomic::{AtomicBool, Ordering::Relaxed},
    };
    use std::panic::catch_unwind;

    use crate::{
        change_detection::Tick,
        error::{BevyError, ErrorContext, FallbackErrorHandler},
        prelude::Resource,
        schedule::{IntoScheduleConfigs, MultiThreadedExecutor, Schedule},
        system::{
            Commands, NonSendMut, SystemAccess, SystemMeta, SystemParam, SystemParamValidationError,
        },
        world::{unsafe_world_cell::UnsafeWorldCell, World},
    };

    #[derive(Resource)]
    struct R;

    struct ExclusiveMarker;

    // SAFETY: No world data is accessed.
    unsafe impl SystemParam for ExclusiveMarker {
        type State = ();
        type Item<'world, 'state> = ExclusiveMarker;

        fn init_state(_world: &mut World) -> Self::State {}

        fn init_access(
            _state: &Self::State,
            system_meta: &mut SystemMeta,
            system_access: &mut SystemAccess,
            _world: &mut World,
        ) {
            system_access.require_exclusive_access::<Self>(system_meta);
        }

        unsafe fn get_param<'world, 'state>(
            _state: &'state mut Self::State,
            _system_meta: &SystemMeta,
            _world: UnsafeWorldCell<'world>,
            _change_tick: Tick,
        ) -> Result<Self::Item<'world, 'state>, SystemParamValidationError> {
            Ok(ExclusiveMarker)
        }
    }

    #[test]
    fn skipped_systems_notify_dependents() {
        let mut world = World::new();
        let mut schedule = Schedule::default();
        schedule.set_executor(MultiThreadedExecutor::new());
        schedule.add_systems(
            (
                (|| {}).run_if(|| false),
                // This system depends on a system that is always skipped.
                |mut commands: Commands| {
                    commands.insert_resource(R);
                },
            )
                .chain(),
        );
        schedule.run(&mut world);
        assert!(world.get_resource::<R>().is_some());
    }

    /// Regression test for case where exclusive system left local thread state as not
    /// cleared and prevented subsequent non-send system runs
    #[test]
    fn exclusive_system_reporting_send_releases_the_local_thread() {
        #[derive(Default)]
        struct NonSendMarker(bool);

        let mut world = World::new();
        world.insert_non_send(NonSendMarker::default());

        let mut schedule = Schedule::default();
        schedule.set_executor(MultiThreadedExecutor::new());
        schedule.add_systems(
            (
                |_: ExclusiveMarker| {},
                |mut marker: NonSendMut<NonSendMarker>| {
                    marker.0 = true;
                },
            )
                .chain(),
        );

        schedule.run(&mut world);
        assert!(world.non_send::<NonSendMarker>().0);
    }

    /// Regression test for a weird bug flagged by MIRI in
    /// `spawn_exclusive_system_task`, related to a `&mut World` being captured
    /// inside an `async` block and somehow remaining alive even after its last use.
    #[test]
    fn check_spawn_exclusive_system_task_miri() {
        let mut world = World::new();
        let mut schedule = Schedule::default();
        schedule.set_executor(MultiThreadedExecutor::new());
        schedule.add_systems(((|_: Commands| {}), |_: Commands| {}).chain());
        schedule.run(&mut world);
    }

    #[test]
    fn panic_to_error() {
        let mut world = World::new();

        let mut schedule_error = Schedule::default();
        schedule_error.set_executor(MultiThreadedExecutor::new());
        schedule_error.add_systems(|| Err(BevyError::ignore("")));

        let mut schedule_panic = Schedule::default();
        schedule_panic.set_executor(MultiThreadedExecutor::new());
        schedule_panic.add_systems(|| {
            panic!("System's panic payload");
        });

        static HANDLER_CALLED: AtomicBool = AtomicBool::new(false);
        fn handle(_: BevyError, ctx: ErrorContext) {
            assert!(matches!(ctx, ErrorContext::System { .. }));
            HANDLER_CALLED.store(true, Relaxed);
        }
        world.insert_resource(FallbackErrorHandler(handle));

        // System error
        schedule_error.run(&mut world);
        assert!(HANDLER_CALLED.load(Relaxed));

        // System panic
        HANDLER_CALLED.store(false, Relaxed);
        schedule_panic.run(&mut world);
        assert!(HANDLER_CALLED.load(Relaxed));

        const PANIC_PAYLOAD: &str = "UwU";
        fn panic(_: BevyError, ctx: ErrorContext) {
            assert!(matches!(ctx, ErrorContext::System { .. }));
            panic!("{}", PANIC_PAYLOAD);
        }
        world.insert_resource(FallbackErrorHandler(panic));

        // System error, handler panic
        let result = catch_unwind(AssertUnwindSafe(|| schedule_error.run(&mut world)));
        let payload = result.unwrap_err();
        assert_eq!(
            payload
                .downcast_ref::<String>()
                .map(String::as_str)
                .unwrap_or_else(|| payload.downcast_ref::<&str>().unwrap()),
            PANIC_PAYLOAD
        );

        // System panic, handler panic
        let result = catch_unwind(AssertUnwindSafe(|| schedule_panic.run(&mut world)));
        let payload = result.unwrap_err();
        assert_eq!(
            payload
                .downcast_ref::<String>()
                .map(String::as_str)
                .unwrap_or_else(|| payload.downcast_ref::<&str>().unwrap()),
            PANIC_PAYLOAD
        );

        static SYSTEM_RAN: AtomicBool = AtomicBool::new(false);
        let system = || {
            SYSTEM_RAN.store(true, Relaxed);
        };
        let mut schedule_condition_error = Schedule::default();
        schedule_condition_error.set_executor(MultiThreadedExecutor::new());
        schedule_condition_error.add_systems(system.run_if(|| Err(BevyError::ignore(""))));

        let mut schedule_condition_panic = Schedule::default();
        schedule_condition_panic.set_executor(MultiThreadedExecutor::new());
        schedule_condition_panic.add_systems(system.run_if(|| {
            panic!("Condition's panic payload");
        }));

        world.insert_resource(FallbackErrorHandler(handle));

        // Condition error
        schedule_error.run(&mut world);
        assert!(HANDLER_CALLED.load(Relaxed));
        assert!(!SYSTEM_RAN.load(Relaxed));

        // Condition panic
        HANDLER_CALLED.store(false, Relaxed);
        schedule_panic.run(&mut world);
        assert!(HANDLER_CALLED.load(Relaxed));
        assert!(!SYSTEM_RAN.load(Relaxed));

        world.insert_resource(FallbackErrorHandler(panic));

        // Condition error, handler panic
        let result = catch_unwind(AssertUnwindSafe(|| schedule_error.run(&mut world)));
        let payload = result.unwrap_err();
        assert_eq!(
            payload
                .downcast_ref::<String>()
                .map(String::as_str)
                .unwrap_or_else(|| payload.downcast_ref::<&str>().unwrap()),
            PANIC_PAYLOAD
        );
        assert!(!SYSTEM_RAN.load(Relaxed));

        // Condition panic, handler panic
        let result = catch_unwind(AssertUnwindSafe(|| schedule_panic.run(&mut world)));
        let payload = result.unwrap_err();
        assert_eq!(
            payload
                .downcast_ref::<String>()
                .map(String::as_str)
                .unwrap_or_else(|| payload.downcast_ref::<&str>().unwrap()),
            PANIC_PAYLOAD
        );
        assert!(!SYSTEM_RAN.load(Relaxed));
    }

    /// Random schedules keep their order and never run two systems that
    /// conflict at once, whether the systems are short, long, exclusive, tied
    /// to the main thread or skipped.
    #[test]
    fn random_schedules_keep_their_rules() {
        use crate::prelude::{NonSendMut, ResMut, SystemSet};
        use alloc::{sync::Arc, vec::Vec};
        use core::sync::atomic::AtomicUsize;
        use std::{sync::Mutex, thread, time::Duration};

        #[derive(Resource, Default)]
        struct A(usize);
        #[derive(Resource, Default)]
        struct B(usize);
        #[derive(Default)]
        struct Pinned(usize);
        #[derive(SystemSet, Clone, Debug, PartialEq, Eq, Hash)]
        struct At(usize);

        let mut seed = 7u32;
        let mut random = move |below: u32| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 16) % below
        };
        let main = thread::current().id();
        for _ in 0..60 {
            let mut world = World::new();
            world.init_resource::<A>();
            world.init_resource::<B>();
            world.insert_non_send(Pinned::default());
            let mut schedule = Schedule::default();
            schedule.set_executor(MultiThreadedExecutor::new());
            let ran = Arc::new(Mutex::new(Vec::new()));
            let writing = Arc::new([const { AtomicUsize::new(0) }; 3]);
            let count = 5 + random(40) as usize;
            let mut before = Vec::new();
            let mut writes = [0; 3];
            let mut runs = 0;
            for at in 0..count {
                let micros = [0, 0, 0, 5, 40, 200][random(6) as usize];
                let (ran, writing) = (ran.clone(), writing.clone());
                let work = move |of: Option<usize>| {
                    if let Some(of) = of {
                        assert_eq!(writing[of].fetch_add(1, Relaxed), 0);
                    }
                    if micros > 0 {
                        thread::sleep(Duration::from_micros(micros));
                    }
                    if let Some(of) = of {
                        writing[of].fetch_sub(1, Relaxed);
                    }
                    ran.lock().unwrap().push(at);
                };
                let kind = random(7);
                let skipped = random(6) == 0;
                let of = (kind < 3).then_some(kind as usize);
                runs += usize::from(!skipped);
                if let Some(of) = of {
                    writes[of] += usize::from(!skipped);
                }
                let system = match kind {
                    0 => (move |mut a: ResMut<A>| {
                        work(of);
                        a.0 += 1;
                    })
                    .into_configs(),
                    1 => (move |mut b: ResMut<B>, mut commands: Commands| {
                        work(of);
                        b.0 += 1;
                        commands.queue(|_: &mut World| {});
                    })
                    .into_configs(),
                    2 => (move |mut pinned: NonSendMut<Pinned>| {
                        assert_eq!(thread::current().id(), main);
                        work(of);
                        pinned.0 += 1;
                    })
                    .into_configs(),
                    3 => (move |_: &mut World| {
                        assert_eq!(thread::current().id(), main);
                        work(None);
                    })
                    .into_configs(),
                    _ => (move || work(None)).into_configs(),
                };
                let mut system = system.in_set(At(at)).run_if(move || !skipped);
                for _ in 0..random(3) {
                    if at > 0 {
                        let earlier = random(at as u32) as usize;
                        before.push((earlier, at));
                        system = system.after(At(earlier));
                    }
                }
                schedule.add_systems(system);
            }
            // (More than once, as how long a system took last time matters.)
            for round in 1..=4 {
                ran.lock().unwrap().clear();
                schedule.run(&mut world);
                let ran = ran.lock().unwrap();
                assert_eq!(ran.len(), runs);
                let place = |system| ran.iter().position(|at| *at == system);
                for (first, then) in &before {
                    if let (Some(first), Some(then)) = (place(*first), place(*then)) {
                        assert!(first < then);
                    }
                }
                assert_eq!(world.resource::<A>().0, writes[0] * round);
                assert_eq!(world.resource::<B>().0, writes[1] * round);
                assert_eq!(world.non_send::<Pinned>().0, writes[2] * round);
            }
        }
    }
}
