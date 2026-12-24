//! Actors on several cores (Parallel Luau).
//!
//! The game's scripts run in the main VM, except scripts under an `Actor`:
//! those run in a lane, a VM of their own. There are at most as many lanes
//! as the computer has cores (several Actors share one, as the reference
//! platform lets them), made as Actors' scripts first start.
//!
//! Each step every VM runs its serial part on the main thread: threads due
//! from waits, events, `Heartbeat`. Then comes the parallel phase: every
//! lane with work (threads that called `task.desynchronize()`, handlers
//! connected with `ConnectParallel` or bound with `BindToMessageParallel`)
//! runs it on a worker thread of its own, all at the same time, while the
//! main thread waits (lanes with very little work run on the main thread). Threads that call `task.synchronize()` there go on
//! serially right after the phase, in the same step.
//!
//! In the phase, code may read the game but not change it, and may not use
//! what the VMs share (see [`crate::parallel`]); it may use SharedTables
//! and send Actor messages. Messages, and the events scripts fire with
//! `BindableEvent:Fire` (or a remote event in a game played alone), reach
//! the other VMs at the next serial point, their values copied.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use mlua::{Lua, MultiValue, Thread, Value};
use playlibre_instance::{ClassKind, InstanceId, InstanceTree, PropertyValue};
use serde_json::Value as Json;

use crate::ScriptError;
use crate::bindings::{HEAVY_RESUME, LOADING_BUDGET, MAX_LATE, RESUME_BUDGET, SignalKind, host};
use crate::parallel::{SendBox, Shared};

/// The most lanes (and so worker threads) a game gets.
const MOST_LANES: usize = 16;

/// How many parallel phases one step may run: code that synchronizes and
/// desynchronizes again in the same step runs again, up to this.
const PHASES_PER_STEP: usize = 3;

/// A lane that usually has less work in a phase than this many seconds runs
/// on the main thread: waking a worker for it and waiting takes longer.
const WORTH_A_WORKER: f64 = 100.0e-6;
/// How much each phase counts in a lane's usual time.
const USUAL: f64 = 0.1;

/// A thread to resume, or a handler to start, in a parallel phase (or
/// right after one, for threads that synchronized).
pub(crate) struct Job {
    pub(crate) thread: Thread,
    pub(crate) args: MultiValue,
    pub(crate) script: Rc<str>,
    pub(crate) owner: Option<InstanceId>,
    /// When it could first run, by the game's clock.
    pub(crate) since: f64,
}

/// What goes from one VM to the others.
pub(crate) enum Mail {
    /// `actor:SendMessage(topic, ...)`.
    Actor { actor: InstanceId, topic: String, args: Json },
    /// An event a script fired, for the other VMs' handlers.
    Signal { signal: MailSignal, from: usize, first: Option<InstanceId>, args: Json },
}

/// The events scripts fire themselves that other VMs may listen to.
#[derive(Debug, Clone, Copy)]
pub(crate) enum MailSignal {
    Bindable(InstanceId),
    Server(InstanceId),
    Client(InstanceId),
}

impl MailSignal {
    fn kind(self) -> SignalKind {
        match self {
            MailSignal::Bindable(id) => SignalKind::BindableEvent(id),
            MailSignal::Server(id) => SignalKind::ServerEvent(id),
            MailSignal::Client(id) => SignalKind::ClientEvent(id),
        }
    }
}

/// A VM's part in Parallel Luau (in its [`crate::bindings::Host`]).
pub(crate) struct HostLanes {
    /// Which VM this is: 0 for the main one, then the lanes from 1.
    index: Cell<usize>,
    /// The main VM's: the lanes.
    pool: RefCell<Vec<Lua>>,
    /// The main VM's: which lane (from 1) each Actor's scripts run in.
    actor_lane: RefCell<foldhash::HashMap<InstanceId, usize>>,
    /// Work for the next parallel phase.
    pub(crate) parallel: RefCell<Vec<Job>>,
    /// How long a phase's work usually takes, in seconds (endless until
    /// the first one).
    usual: Cell<f64>,
    /// Long jobs left for the next step.
    pub(crate) held: RefCell<Vec<Job>>,
    /// What each script's jobs lately took, at most.
    costs: RefCell<foldhash::HashMap<Rc<str>, Duration>>,
    /// Threads that synchronized during the phase.
    pub(crate) serial: RefCell<Vec<Job>>,
    /// Scripts disabled in one VM, to stop in all of them.
    to_stop: Shared<Vec<InstanceId>>,
    /// Mail for the other VMs. Behind a lock: Actor messages may be sent
    /// from parallel code.
    pub(crate) mail: Arc<Mutex<Vec<Mail>>>,
    /// `SharedTableRegistry`: tables by name, for every VM.
    pub(crate) registry: Arc<Mutex<HashMap<String, crate::shared_table::SharedTable>>>,
}

impl HostLanes {
    pub(crate) fn main() -> Self {
        HostLanes {
            index: Cell::new(0),
            pool: RefCell::default(),
            actor_lane: RefCell::default(),
            parallel: RefCell::default(),
            held: RefCell::default(),
            costs: RefCell::default(),
            usual: Cell::new(f64::INFINITY),
            serial: RefCell::default(),
            to_stop: Shared::new(Vec::new(), "disabling scripts"),
            mail: Arc::default(),
            registry: Arc::default(),
        }
    }

    pub(crate) fn for_lane(&self) -> Self {
        HostLanes {
            index: Cell::new(usize::MAX),
            pool: RefCell::default(),
            actor_lane: RefCell::default(),
            parallel: RefCell::default(),
            held: RefCell::default(),
            costs: RefCell::default(),
            usual: Cell::new(f64::INFINITY),
            serial: RefCell::default(),
            to_stop: self.to_stop.share(),
            mail: self.mail.clone(),
            registry: self.registry.clone(),
        }
    }

    /// Whether this is a lane's VM (an Actor's), not the main one.
    pub(crate) fn is_lane(&self) -> bool {
        self.index.get() != 0
    }
}

/// The Actor `id` runs under (it may be one), if any.
pub(crate) fn actor_of(tree: &InstanceTree, id: InstanceId) -> Option<InstanceId> {
    let mut at = Some(id);
    while let Some(a) = at {
        if tree.class(a) == Ok(ClassKind::Model)
            && matches!(tree.get_extra(a, crate::names::STAND_IN), Ok(Some(PropertyValue::String(c))) if c == "Actor")
        {
            return Some(a);
        }
        at = tree.parent(a).ok().flatten();
    }
    None
}

/// The lanes of the game whose main VM is `main`, main VM first.
pub(crate) fn all_vms(main: &Lua) -> Vec<Lua> {
    std::iter::once(main.clone()).chain(host(main).lanes.pool.borrow().iter().cloned()).collect()
}

/// The lane `actor`'s scripts run in, made if it is the first.
fn lane_for(main: &Lua, actor: InstanceId) -> mlua::Result<Lua> {
    let lanes = &host(main).lanes;
    if let Some(&n) = lanes.actor_lane.borrow().get(&actor) {
        return Ok(lanes.pool.borrow()[n - 1].clone());
    }
    // A web browser's player has no threads: every actor shares one lane.
    let most = if cfg!(target_arch = "wasm32") { 1 } else { crate::cores::fast_count().clamp(1, MOST_LANES) };
    let count = lanes.pool.borrow().len();
    let n = if count < most {
        let lua = crate::new_vm(crate::bindings::Shares::of(host(main)))?;
        let lane = host(&lua);
        lane.lanes.index.set(count + 1);
        lane.clock.set(host(main).clock.get());
        lane.steady.set(host(main).steady.get());
        let limit = host(main).memory_limit.get();
        lane.memory_limit.set(limit);
        let _ = lua.set_memory_limit(limit);
        lanes.pool.borrow_mut().push(lua);
        count + 1
    } else {
        // Spread Actors over the lanes evenly.
        let mut load = vec![0usize; count];
        for &n in lanes.actor_lane.borrow().values() {
            load[n - 1] += 1;
        }
        (0..count).min_by_key(|i| load[*i]).map_or(1, |i| i + 1)
    };
    lanes.actor_lane.borrow_mut().insert(actor, n);
    Ok(lanes.pool.borrow()[n - 1].clone())
}

/// Where a script starting in the main VM runs: in its Actor's lane, when
/// it is under one.
pub(crate) fn lane_of_script(main: &Lua, id: InstanceId) -> mlua::Result<Option<Lua>> {
    let host = host(main);
    if host.lanes.is_lane() {
        return Ok(None);
    }
    let actor = actor_of(&host.tree.borrow(), id);
    actor.map(|a| lane_for(main, a)).transpose()
}

/// A script was disabled in this VM: it stops in every VM at the next step.
pub(crate) fn stop_everywhere(lua: &Lua, id: InstanceId) {
    host(lua).lanes.to_stop.borrow_mut().push(id);
}

/// Sends mail to the other VMs.
pub(crate) fn post(lua: &Lua, mail: Mail) {
    host(lua).lanes.mail.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(mail);
}

/// A script fired `signal` here: its handlers in the other VMs run at the
/// next serial point, with the values copied (if they can be).
pub(crate) fn post_signal(lua: &Lua, signal: SignalKind, first: Option<InstanceId>, args: &MultiValue) {
    let signal = match signal {
        SignalKind::BindableEvent(id) => MailSignal::Bindable(id),
        SignalKind::ServerEvent(id) => MailSignal::Server(id),
        SignalKind::ClientEvent(id) => MailSignal::Client(id),
        _ => return,
    };
    if host(lua).lanes.pool.borrow().is_empty() && !host(lua).lanes.is_lane() {
        return;
    }
    if let Ok(args) = crate::net::encode_args(lua, args) {
        let from = host(lua).lanes.index.get();
        post(lua, Mail::Signal { signal, from, first, args });
    }
}

fn errors_of(lua: &Lua, extra: impl IntoIterator<Item = ScriptError>) -> Vec<ScriptError> {
    let mut errors: Vec<ScriptError> = extra.into_iter().collect();
    errors.extend(crate::bindings::take_errors(lua));
    errors
}

/// Hands the mail to every VM, those made since the step began too: a new
/// Actor may be sent something in the step its scripts start in.
fn deliver_mail(vms: &[Lua]) -> Vec<ScriptError> {
    let mut errors = Vec::new();
    for _ in 0..8 {
        let mail = std::mem::take(&mut *host(&vms[0]).lanes.mail.lock().unwrap_or_else(|e| e.into_inner()));
        if mail.is_empty() {
            break;
        }
        let vms = all_vms(&vms[0]);
        for m in mail {
            for (i, lua) in vms.iter().enumerate() {
                let result = match &m {
                    Mail::Actor { actor, topic, args } => {
                        crate::lenient::actor_receive(lua, *actor, topic, args)
                    }
                    Mail::Signal { from, .. } if *from == i => Ok(()),
                    Mail::Signal { signal, first, args, .. } => crate::net::decode_args(lua, args)
                        .map(|args| crate::services::fire_args(lua, signal.kind(), *first, args)),
                };
                if let Err(e) = result {
                    errors.push(ScriptError { script: "Actor".into(), message: e.to_string() });
                }
                errors.extend(crate::bindings::take_errors(lua));
            }
        }
    }
    errors
}

/// Stops the scripts disabled since the last step in every VM.
fn stop_disabled(vms: &[Lua]) {
    let stopped = std::mem::take(&mut *host(&vms[0]).lanes.to_stop.borrow_mut());
    for id in stopped {
        for lua in vms {
            crate::bindings::stop_script(lua, id);
        }
    }
}

/// Runs a lane's parallel work, in a phase, and notes how long it took. The
/// game waits for it, so of several long jobs only what fits in the step's
/// share runs, but always one; the rest go first in the next step.
fn run_jobs(lua: &Lua) {
    let began = web_time::Instant::now();
    let host = host(lua);
    let loading = !crate::RENDERING_3D.load(std::sync::atomic::Ordering::Relaxed);
    let share = if loading { LOADING_BUDGET } else { RESUME_BUDGET };
    let mut ran_long = false;
    for _ in 0..8 {
        let jobs = std::mem::take(&mut *host.lanes.parallel.borrow_mut());
        if jobs.is_empty() {
            break;
        }
        for job in jobs {
            let expected = host.lanes.costs.borrow().get(&job.script).copied().unwrap_or_default();
            if ran_long
                && expected > HEAVY_RESUME
                && !host.steady.get()
                && host.clock.get() - job.since < MAX_LATE
                && began.elapsed() + expected > share
            {
                host.lanes.held.borrow_mut().push(job);
                continue;
            }
            let script = job.script.clone();
            let started = web_time::Instant::now();
            crate::bindings::resume_job(lua, job);
            let took = started.elapsed();
            ran_long |= took > HEAVY_RESUME;
            let mut costs = host.lanes.costs.borrow_mut();
            match costs.get_mut(&script) {
                Some(cost) => *cost = took.max(cost.mul_f32(0.9)),
                None => {
                    costs.insert(script, took);
                }
            }
        }
    }
    let took = began.elapsed().as_secs_f64();
    let usual = &host.lanes.usual;
    let before = usual.get();
    usual.set(if before.is_finite() { before + (took - before) * USUAL } else { took });
}

/// Which lanes run on the same thread in a phase, given how long each
/// usually takes; the main thread runs the last group. Every lane worth a
/// worker gets a thread of its own, and the main thread takes the shortest
/// of those and all the small ones.
fn share_out<T>(work: Vec<(f64, T)>) -> Vec<Vec<T>> {
    let (mut big, small): (Vec<_>, Vec<_>) =
        work.into_iter().partition(|(usual, _)| *usual >= WORTH_A_WORKER);
    big.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut groups: Vec<Vec<T>> = big.into_iter().map(|(_, lane)| vec![lane]).collect();
    if groups.is_empty() && !small.is_empty() {
        groups.push(Vec::new());
    }
    if let Some(mine) = groups.last_mut() {
        mine.extend(small.into_iter().map(|(_, lane)| lane));
    }
    groups
}

/// One parallel phase: every lane with work runs it, at the same time as
/// the others where that is quicker.
#[allow(unsafe_code)]
fn run_phase(main: &Lua) {
    let host = host(main);
    let lanes: Vec<Lua> = std::mem::take(&mut *host.lanes.pool.borrow_mut());
    let busy: Vec<bool> =
        lanes.iter().map(|l| !crate::bindings::host(l).lanes.parallel.borrow().is_empty()).collect();
    let mut idle = Vec::new();
    let mut work = Vec::new();
    for (i, (lua, busy)) in lanes.into_iter().zip(busy).enumerate() {
        if busy {
            let usual = crate::bindings::host(&lua).lanes.usual.get();
            work.push((usual, SendBox((i, lua))));
        } else {
            idle.push((i, lua));
        }
    }
    let readings = crate::parallel::Readings {
        viewport: host.world.borrow().viewport,
        server_ahead: host.net.borrow().server_ahead(),
        local_player: crate::services::local_player(main),
    };
    let tree_rc = host.tree.rc().clone();
    let tree = tree_rc.borrow();
    let mut index = host.part_index.raw();
    index.refresh(&tree);
    let (tree, index): (&InstanceTree, &playlibre_instance::geometry::PartIndex) = (&tree, &index);
    let jobs: Vec<_> = share_out(work)
        .into_iter()
        .map(|lanes| {
            move || {
                for lane in &lanes {
                    // SAFETY: the main thread keeps `tree` and `index` borrowed,
                    // unchanged, until every lane is done.
                    unsafe { crate::parallel::enter(tree, index, readings, || run_jobs(&lane.0.1)) };
                }
                lanes
            }
        })
        .collect();
    let mut done: Vec<(usize, Lua)> =
        crate::parallel::run_all(jobs).into_iter().flatten().map(|l| l.0).collect();
    done.extend(idle);
    done.sort_by_key(|(i, _)| *i);
    *host.lanes.pool.borrow_mut() = done.into_iter().map(|(_, l)| l).collect();
}

/// One step of every VM: each serial part, then the parallel phases.
pub(crate) fn step(main: &Lua, dt: f64) -> Vec<ScriptError> {
    let mut errors = advance(main, dt);
    errors.extend(finish(main, dt));
    errors
}

/// The serial part of a step, up to RenderStepped.
pub(crate) fn advance(main: &Lua, dt: f64) -> Vec<ScriptError> {
    let vms = all_vms(main);
    stop_disabled(&vms);
    for vm in &vms {
        crate::services::deliver_to_client(vm);
    }
    // Messages sent since the last step are handled in this one.
    let mut errors = deliver_mail(&vms);
    errors.extend(crate::bindings::step(main, dt));
    for lane in &vms[1..] {
        let lanes = &host(lane).lanes;
        let mut held = std::mem::take(&mut *lanes.held.borrow_mut());
        let mut parallel = lanes.parallel.borrow_mut();
        held.append(&mut parallel);
        *parallel = held;
        drop(parallel);
        errors.extend(crate::bindings::step(lane, dt));
    }
    errors.extend(deliver_mail(&vms));
    errors
}

/// The rest of a step: RenderStepped, then the parallel phases.
pub(crate) fn finish(main: &Lua, dt: f64) -> Vec<ScriptError> {
    let vms = all_vms(main);
    let mut errors = Vec::new();
    for vm in &vms {
        errors.extend(crate::bindings::render_step(vm, dt));
    }
    errors.extend(deliver_mail(&vms));
    if vms.len() == 1 {
        return errors;
    }
    for _ in 0..PHASES_PER_STEP {
        if !vms[1..].iter().any(|l| !host(l).lanes.parallel.borrow().is_empty()) {
            break;
        }
        run_phase(main);
        for lane in &vms[1..] {
            // Threads that synchronized go on now, serially.
            let synced = std::mem::take(&mut *host(lane).lanes.serial.borrow_mut());
            for job in synced {
                crate::bindings::resume_job(lane, job);
            }
            errors = errors_of(lane, errors);
        }
        errors.extend(deliver_mail(&vms));
    }
    errors
}

/// `task.__actor_send(actor, topic, ...)`, behind `Actor:SendMessage`.
pub(crate) fn send_message(lua: &Lua, actor: Value, topic: String, args: MultiValue) -> mlua::Result<()> {
    let actor = crate::bindings::as_instance(&actor)
        .ok_or_else(|| mlua::Error::runtime("SendMessage must be called on an Actor"))?;
    let args = crate::net::encode_args(lua, &args)
        .map_err(|e| mlua::Error::runtime(format!("SendMessage can't send that: {e}")))?;
    post(lua, Mail::Actor { actor, topic, args });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_lanes_run_on_the_main_thread_and_big_ones_on_their_own() {
        let ms = |usual: f64, lane: usize| (usual / 1000.0, lane);
        // Only small ones: all on the main thread, in one group.
        assert_eq!(share_out(vec![ms(0.01, 0), ms(0.05, 1), ms(0.09, 2)]), [vec![0, 1, 2]]);
        // Big ones each get a thread; the last group is the main thread's.
        let mixed = vec![ms(0.01, 0), ms(3.0, 1), ms(0.4, 2), ms(0.02, 3), (f64::INFINITY, 4)];
        assert_eq!(share_out(mixed), [vec![4], vec![1], vec![2, 0, 3]]);
        assert!(share_out(Vec::<(f64, usize)>::new()).is_empty());
    }
}
