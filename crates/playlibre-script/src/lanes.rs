//! Actors on several cores (Parallel Luau).
//!
//! The game's scripts run in the main VM, except scripts under an `Actor`:
//! those run in a lane, a VM of their own. There are at most as many lanes
//! as the computer has cores, and as many again for Actors that are copies
//! of one another (several Actors share one, as the reference platform lets
//! them), made as Actors' scripts first start.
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
//! and send Actor messages. A lane that only handles messages runs its long
//! ones while the game goes on (see [`send_away`]). Messages, and the events scripts fire with
//! `BindableEvent:Fire` (or a remote event in a game played alone), reach
//! the other VMs at the next serial point, their values copied.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use mlua::{Lua, MultiValue, Thread, Value};
use playlibre_instance::{Change, ClassKind, InstanceId, InstanceTree};
use serde_json::Value as Json;

use crate::ScriptError;
use crate::bindings::{HEAVY_RESUME, LOADING_BUDGET, MAX_LATE, RESUME_BUDGET, SignalKind, host};
use crate::parallel::{Look, SendBox, Shared};

/// The most lanes (and so worker threads) a game gets.
const MOST_LANES: usize = 16;

/// How many parallel phases one step may run: code that synchronizes and
/// desynchronizes again in the same step runs again, up to this.
const PHASES_PER_STEP: usize = 3;

/// A lane that usually has less work in a phase than this many seconds runs
/// on the main thread: waking a worker for it and waiting takes longer.
const WORTH_A_WORKER: f64 = 100.0e-6;
/// How long a lane may be away, unless one job takes longer.
const AWAY_BUDGET: Duration = Duration::from_millis(8);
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
    /// It handles an Actor message, so nothing expects it done this step.
    pub(crate) message: bool,
}

/// A lane's place in the pool.
enum Slot {
    Here(Lua),
    Away(Away),
}

/// A lane running long message jobs on a worker thread while the game goes on.
struct Away {
    news: Receiver<News>,
    /// Lets its jobs read the game.
    answer: Option<Sender<Look>>,
    /// What came for its Actors meanwhile.
    mail: Vec<Mail>,
    destroyed: Vec<Change>,
    /// The instances its scripts may reach, once it has told.
    holds: Option<foldhash::HashSet<InstanceId>>,
}

enum News {
    Holds(foldhash::HashSet<InstanceId>),
    /// A job wants to read the game.
    Want,
    Done(SendBox<Lua>, std::thread::Result<()>),
}

impl Drop for Away {
    fn drop(&mut self) {
        // Its VM may only go once it is back on this thread.
        self.answer = None;
        while let Ok(news) = self.news.recv() {
            if matches!(news, News::Done(..)) {
                break;
            }
        }
    }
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
    pool: RefCell<Vec<Slot>>,
    spare: RefCell<Vec<Lua>>,
    /// The main VM's: which lane (from 1) each Actor's scripts run in.
    actor_lane: RefCell<foldhash::HashMap<InstanceId, usize>>,
    /// The main VM's: whether each lane is for Actors that are copies of
    /// one another (see [`has_twin`]).
    twins: RefCell<Vec<bool>>,
    /// Work for the next parallel phase.
    pub(crate) parallel: RefCell<Vec<Job>>,
    /// How long a phase's work usually takes, in seconds (endless until
    /// the first one).
    usual: Cell<f64>,
    /// Long jobs left for the next step.
    pub(crate) held: RefCell<Vec<Job>>,
    /// What each script's jobs lately took, at most.
    costs: RefCell<foldhash::HashMap<Rc<str>, Duration>>,
    /// Long message jobs, to run while the game goes on.
    loose: RefCell<Vec<Job>>,
    /// Scripts whose message jobs read the game: the game waits for those.
    readers: RefCell<foldhash::HashSet<Rc<str>>>,
    /// Threads that synchronized during the phase.
    pub(crate) serial: RefCell<Vec<Job>>,
    /// Scripts disabled in one VM, to stop in all of them.
    to_stop: Shared<Vec<InstanceId>>,
    /// Mail for the other VMs. Behind a lock: Actor messages may be sent
    /// from parallel code.
    pub(crate) mail: Arc<Mutex<Vec<Mail>>>,
    /// The main VM's: events left for the next step, and how long this
    /// step's took so far.
    later: RefCell<Vec<Mail>>,
    mail_spent: Cell<Duration>,
    /// `SharedTableRegistry`: tables by name, for every VM.
    pub(crate) registry: Arc<Mutex<HashMap<String, crate::shared_table::SharedTable>>>,
}

impl HostLanes {
    pub(crate) fn main() -> Self {
        HostLanes {
            index: Cell::new(0),
            pool: RefCell::default(),
            spare: RefCell::default(),
            actor_lane: RefCell::default(),
            twins: RefCell::default(),
            parallel: RefCell::default(),
            held: RefCell::default(),
            costs: RefCell::default(),
            loose: RefCell::default(),
            readers: RefCell::default(),
            usual: Cell::new(f64::INFINITY),
            serial: RefCell::default(),
            to_stop: Shared::new(Vec::new(), "disabling scripts"),
            mail: Arc::default(),
            later: RefCell::default(),
            mail_spent: Cell::new(Duration::ZERO),
            registry: Arc::default(),
        }
    }

    pub(crate) fn for_lane(&self) -> Self {
        HostLanes {
            index: Cell::new(usize::MAX),
            pool: RefCell::default(),
            spare: RefCell::default(),
            actor_lane: RefCell::default(),
            twins: RefCell::default(),
            parallel: RefCell::default(),
            held: RefCell::default(),
            costs: RefCell::default(),
            loose: RefCell::default(),
            readers: RefCell::default(),
            usual: Cell::new(f64::INFINITY),
            serial: RefCell::default(),
            to_stop: self.to_stop.share(),
            mail: self.mail.clone(),
            later: RefCell::default(),
            mail_spent: Cell::new(Duration::ZERO),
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
            && tree.extra_text(a, crate::names::STAND_IN) == Some("Actor")
        {
            return Some(a);
        }
        at = tree.parent(a).ok().flatten();
    }
    None
}

pub(crate) type Vms = smallvec::SmallVec<[Lua; 4]>;

/// The lanes of the game whose main VM is `main`, main VM first.
/// Waits for lanes that are away.
pub(crate) fn all_vms(main: &Lua) -> Vms {
    bring_back(main, |_| true);
    vms_here(main)
}

/// How many VMs there are, with the lanes that are away.
pub(crate) fn count(main: &Lua) -> usize {
    1 + host(main).lanes.pool.borrow().len()
}

/// [`all_vms`] without the lanes that are away.
pub(crate) fn vms_here(main: &Lua) -> Vms {
    let pool = host(main).lanes.pool.borrow();
    let lanes = pool.iter().filter_map(|slot| match slot {
        Slot::Here(lua) => Some(lua.clone()),
        Slot::Away(_) => None,
    });
    std::iter::once(main.clone()).chain(lanes).collect()
}

/// Puts the lanes that are done back in the pool, and waits for those of
/// the others (by their place in it) that `wait` picks.
fn bring_back(main: &Lua, wait: impl Fn(usize) -> bool) {
    let host = host(main);
    let count = host.lanes.pool.borrow().len();
    for i in 0..count {
        let news = {
            let mut pool = host.lanes.pool.borrow_mut();
            let Slot::Away(away) = &mut pool[i] else { continue };
            let next = |away: &Away| if wait(i) { away.news.recv().ok() } else { away.news.try_recv().ok() };
            match next(away) {
                Some(News::Holds(holds)) => {
                    away.holds = Some(holds);
                    next(away)
                }
                news => news,
            }
        };
        let done = match news {
            None => continue,
            Some(News::Want) => let_read(main, i),
            Some(done) => done,
        };
        let News::Done(SendBox(lua), result) = done else { continue };
        let slot = std::mem::replace(&mut host.lanes.pool.borrow_mut()[i], Slot::Here(lua.clone()));
        if let Slot::Away(mut away) = slot {
            // (Dropped below, it would wait for news again.)
            away.news = channel().1;
            let mail = std::mem::take(&mut away.mail);
            host.lanes.mail.lock().unwrap_or_else(|e| e.into_inner()).splice(0..0, mail);
            crate::bindings::host(&lua).catch_up(&lua, host.clock.get(), &away.destroyed);
        }
        if let Err(panic) = result {
            std::panic::resume_unwind(panic);
        }
    }
}

/// Holds the game still while the lane at `i`, which asked to read it, finishes.
#[allow(unsafe_code)]
fn let_read(main: &Lua, i: usize) -> News {
    let host = host(main);
    let readings = readings(main);
    let tree_rc = host.tree.rc().clone();
    let tree = tree_rc.borrow();
    let mut index = host.part_index.raw();
    index.refresh(&tree);
    let pool = host.lanes.pool.borrow();
    let Slot::Away(away) = &pool[i] else { unreachable!("only an away lane asks") };
    if let Some(answer) = &away.answer {
        // SAFETY: the tree and index stay borrowed until its jobs are done.
        let _ = answer.send(unsafe { crate::parallel::look(&tree, &index, readings) });
    }
    away.news.recv().expect("a lane comes back")
}

/// Which of `ids` scripts may still reach, in any VM.
pub(crate) fn held(main: &Lua, ids: &[InstanceId]) -> HashSet<InstanceId> {
    let mut held: HashSet<InstanceId> =
        vms_here(main).iter().flat_map(|lua| crate::bindings::held(lua, ids)).collect();
    for slot in host(main).lanes.pool.borrow_mut().iter_mut() {
        let Slot::Away(away) = slot else { continue };
        if away.holds.is_none()
            && let Ok(News::Holds(holds)) = away.news.recv()
        {
            away.holds = Some(holds);
        }
        held.extend(ids.iter().filter(|id| away.holds.as_ref().is_none_or(|h| h.contains(id))));
    }
    held
}

/// Forgets which lane actors that were freed ran in.
pub(crate) fn forget_actors(main: &Lua, freed: &[InstanceId]) {
    let mut actors = host(main).lanes.actor_lane.borrow_mut();
    if !actors.is_empty() {
        for id in freed {
            actors.remove(id);
        }
    }
}

/// Notes what was destroyed, for the lanes that are away.
pub(crate) fn note_destroyed(main: &Lua, changes: &[Change]) {
    for slot in host(main).lanes.pool.borrow_mut().iter_mut() {
        if let Slot::Away(away) = slot {
            away.destroyed.extend(changes.iter().filter(|c| matches!(c, Change::Destroyed(_))).cloned());
        }
    }
}

/// How many lanes may be away at once, leaving cores for the game and its drawing.
fn most_away() -> usize {
    if cfg!(target_arch = "wasm32") {
        0
    } else if cfg!(target_os = "android") {
        crate::cores::all_count().saturating_sub(2)
    } else {
        crate::cores::fast_count().saturating_sub(2)
    }
}

/// Picks out the message jobs known to be long, which the game doesn't wait
/// for, where the lane can do without its share of each step.
fn pick_loose(lua: &Lua) {
    let host = host(lua);
    let lanes = &host.lanes;
    let mut jobs = lanes.parallel.borrow_mut();
    let mut loose = lanes.loose.borrow_mut();
    if most_away() == 0 || host.steady.get() || !host.hears_nothing() {
        jobs.splice(0..0, loose.drain(..));
        return;
    }
    let (costs, readers) = (lanes.costs.borrow(), lanes.readers.borrow());
    loose.extend(jobs.extract_if(.., |job| {
        job.message
            && costs.get(&job.script).is_some_and(|c| *c > HEAVY_RESUME)
            && !readers.contains(&job.script)
    }));
}

/// Sends the lanes with long message jobs off to run them.
fn send_away(main: &Lua) {
    for lane in &vms_here(main)[1..] {
        pick_loose(lane);
    }
    let mut pool = host(main).lanes.pool.borrow_mut();
    let mut out = pool.iter().filter(|s| matches!(s, Slot::Away(_))).count();
    // Those that have waited longest go first.
    let mut ready: Vec<(f64, usize)> = Vec::new();
    for (i, slot) in pool.iter().enumerate() {
        if let Slot::Here(lua) = slot
            && let Some(first) = host(lua).lanes.loose.borrow().first()
        {
            ready.push((first.since, i));
        }
    }
    ready.sort_by(|a, b| a.0.total_cmp(&b.0));
    for (_, i) in ready {
        let slot = &mut pool[i];
        let Slot::Here(lua) = slot else { continue };
        let lanes = &host(lua).lanes;
        if out >= most_away() {
            break;
        }
        let tree = host(main).tree.borrow();
        lanes.loose.borrow_mut().retain(|job| crate::bindings::owner_alive(&tree, job.owner));
        host(main).output.borrow_mut().append(&mut host(lua).output.borrow_mut());
        out += 1;
        let (tell, news) = channel();
        let (answer, answers) = channel();
        let away = Away { news, answer: Some(answer), mail: Vec::new(), destroyed: Vec::new(), holds: None };
        let Slot::Here(lua) = std::mem::replace(slot, Slot::Away(away)) else { unreachable!() };
        let lane = SendBox(lua);
        crate::parallel::run_loose(
            i,
            Box::new(move || {
                let lane = lane;
                let want = tell.clone();
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let _ = tell.send(News::Holds(crate::bindings::holding(&lane.0)));
                    let want = Box::new(move || {
                        let _ = want.send(News::Want);
                    });
                    crate::parallel::enter_loose(want, answers, || run_loose_jobs(&lane.0));
                }));
                let _ = tell.send(News::Done(lane, result));
            }),
        );
    }
}

/// Runs a lane's long message jobs, away from the game: as many as fit in
/// a step's share, but always one.
fn run_loose_jobs(lua: &Lua) {
    let began = web_time::Instant::now();
    let lanes = &host(lua).lanes;
    let jobs = std::mem::take(&mut *lanes.loose.borrow_mut());
    let mut ran = false;
    for job in jobs {
        let expected = lanes.costs.borrow().get(&job.script).copied().unwrap_or_default();
        if ran && began.elapsed() + expected > AWAY_BUDGET {
            lanes.loose.borrow_mut().push(job);
            continue;
        }
        ran = true;
        run_timed(lua, job, crate::bindings::run_job);
    }
}

/// Runs a job and notes how long it took and whether it read the game.
fn run_timed(lua: &Lua, job: Job, run: impl Fn(&Lua, Job)) -> Duration {
    let lanes = &host(lua).lanes;
    let (script, message) = (job.script.clone(), job.message);
    let started = web_time::Instant::now();
    run(lua, job);
    let took = started.elapsed();
    if crate::parallel::take_read() && message {
        lanes.readers.borrow_mut().insert(script.clone());
    }
    let mut costs = lanes.costs.borrow_mut();
    match costs.get_mut(&script) {
        Some(cost) => *cost = took.max(cost.mul_f32(0.9)),
        None => {
            costs.insert(script, took);
        }
    }
    took
}

/// Whether another Actor beside this one holds a copy of its script.
fn has_twin(tree: &InstanceTree, actor: InstanceId) -> bool {
    let source = |a: InstanceId| {
        let script =
            tree.children(a).ok()?.iter().copied().find(|c| tree.class(*c) == Ok(ClassKind::Script))?;
        tree.get_string(script, playlibre_instance::Property::Source)
    };
    let Some(own) = source(actor) else { return false };
    let Ok(Some(parent)) = tree.parent(actor) else { return false };
    tree.children(parent).is_ok_and(|all| {
        all.iter().any(|&a| a != actor && actor_of(tree, a) == Some(a) && source(a).as_ref() == Some(&own))
    })
}

/// The `n`th lane (from 1), waiting for it if it is away.
fn lane_at(main: &Lua, n: usize) -> Lua {
    bring_back(main, |i| i == n - 1);
    match &host(main).lanes.pool.borrow()[n - 1] {
        Slot::Here(lua) => lua.clone(),
        Slot::Away(_) => unreachable!("waited for"),
    }
}

/// The lane `actor`'s scripts run in, made if it is the first.
fn lane_for(main: &Lua, actor: InstanceId) -> mlua::Result<Lua> {
    let lanes = &host(main).lanes;
    let known = lanes.actor_lane.borrow().get(&actor).copied();
    if let Some(n) = known {
        return Ok(lane_at(main, n));
    }
    // A web browser's player has no threads: every actor shares one lane.
    let most = if cfg!(target_arch = "wasm32") { 1 } else { crate::cores::fast_count().clamp(1, MOST_LANES) };
    // Workers that share one kind of job go in lanes of their own, so that
    // long jobs don't hold up other Actors.
    let twin = most > 1 && has_twin(&host(main).tree.borrow(), actor);
    let count = lanes.pool.borrow().len();
    let mut same: Vec<usize> =
        lanes.twins.borrow().iter().enumerate().filter(|t| *t.1 == twin).map(|t| t.0 + 1).collect();
    let n = if same.len() < most {
        lanes.twins.borrow_mut().push(twin);
        let spare = lanes.spare.borrow_mut().pop();
        let lua = match spare {
            Some(lua) => lua,
            None => crate::new_vm(crate::bindings::Shares::of(host(main)))?,
        };
        let lane = host(&lua);
        lane.lanes.index.set(count + 1);
        lane.clock.set(host(main).clock.get());
        lane.steady.set(host(main).steady.get());
        let limit = host(main).memory_limit.get();
        lane.memory_limit.set(limit);
        let _ = lua.set_memory_limit(limit);
        lanes.pool.borrow_mut().push(Slot::Here(lua));
        count + 1
    } else {
        // Spread Actors over the lanes evenly.
        let actors = lanes.actor_lane.borrow();
        same.sort_by_key(|n| actors.values().filter(|on| *on == n).count());
        same[0]
    };
    lanes.actor_lane.borrow_mut().insert(actor, n);
    Ok(lane_at(main, n))
}

/// Makes a lane for an Actor whose scripts haven't started yet, so they
/// don't wait for one, while there are fewer than `actors` would use.
pub(crate) fn make_spare(main: &Lua, actors: usize) -> mlua::Result<bool> {
    let host = host(main);
    if host.lanes.is_lane() {
        return Ok(false);
    }
    let most = if cfg!(target_arch = "wasm32") { 1 } else { crate::cores::fast_count().clamp(1, MOST_LANES) };
    let have = host.lanes.pool.borrow().len() + host.lanes.spare.borrow().len();
    if have >= actors.min(most) {
        return Ok(false);
    }
    let lua = crate::new_vm(crate::bindings::Shares::of(host))?;
    host.lanes.spare.borrow_mut().push(lua);
    Ok(true)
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
    if !host(lua).lanes.is_lane() && !vms_here(lua)[1..].iter().any(|lane| host(lane).is_heard(signal.kind()))
    {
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
///
/// Events go on only while the step's share lasts: when workers finish
/// many jobs at once, their handlers are spread over the next frames.
fn deliver_mail(vms: &[Lua]) -> Vec<ScriptError> {
    let mut errors = Vec::new();
    let main = host(&vms[0]);
    let share = if main.steady.get() {
        Duration::MAX
    } else if crate::RENDERING_3D.load(std::sync::atomic::Ordering::Relaxed) {
        RESUME_BUDGET
    } else {
        LOADING_BUDGET
    };
    for _ in 0..8 {
        let mail = std::mem::take(&mut *main.lanes.mail.lock().unwrap_or_else(|e| e.into_inner()));
        if mail.is_empty() {
            break;
        }
        let vms = vms_here(&vms[0]);
        for m in mail {
            let Some(m) = keep_for_away(&vms[0], m) else { continue };
            let spent = main.lanes.mail_spent.get();
            if matches!(m, Mail::Signal { .. }) && (spent >= share || !main.lanes.later.borrow().is_empty()) {
                main.lanes.later.borrow_mut().push(m);
                continue;
            }
            let began = web_time::Instant::now();
            for lua in &vms {
                let i = host(lua).lanes.index.get();
                let result = match &m {
                    Mail::Actor { actor, topic, args } => {
                        crate::lenient::actor_receive(lua, *actor, topic, args)
                    }
                    Mail::Signal { from, signal, .. } if *from == i || !host(lua).is_heard(signal.kind()) => {
                        Ok(())
                    }
                    Mail::Signal { signal, first, args, .. } => crate::net::decode_args(lua, args)
                        .map(|args| crate::services::fire_args(lua, signal.kind(), *first, args)),
                };
                if let Err(e) = result {
                    errors.push(ScriptError { script: "Actor".into(), message: e.to_string() });
                }
                errors.extend(crate::bindings::take_errors(lua));
            }
            if matches!(m, Mail::Signal { .. }) {
                main.lanes.mail_spent.set(spent + began.elapsed());
            }
        }
    }
    errors
}

/// Puts the events left last step first in line again.
fn bring_back_mail(main: &Lua) {
    let lanes = &host(main).lanes;
    lanes.mail_spent.set(Duration::ZERO);
    let mut later = std::mem::take(&mut *lanes.later.borrow_mut());
    if later.is_empty() {
        return;
    }
    let mut mail = lanes.mail.lock().unwrap_or_else(|e| e.into_inner());
    later.append(&mut mail);
    *mail = later;
}

/// Keeps a message for an Actor whose lane is away until that is back.
fn keep_for_away(main: &Lua, mail: Mail) -> Option<Mail> {
    let lanes = &host(main).lanes;
    if let Mail::Actor { actor, .. } = &mail
        && let Some(&n) = lanes.actor_lane.borrow().get(actor)
        && let Slot::Away(away) = &mut lanes.pool.borrow_mut()[n - 1]
    {
        away.mail.push(mail);
        return None;
    }
    Some(mail)
}

/// Stops the scripts disabled since the last step in every VM.
fn stop_disabled(main: &Lua) {
    let stopped = std::mem::take(&mut *host(main).lanes.to_stop.borrow_mut());
    if stopped.is_empty() {
        return;
    }
    let vms = all_vms(main);
    for id in stopped {
        for lua in &vms {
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
            let took = run_timed(lua, job, crate::bindings::resume_job);
            ran_long |= took > HEAVY_RESUME;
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

/// What parallel code reads instead of what the VMs share.
fn readings(main: &Lua) -> crate::parallel::Readings {
    let host = host(main);
    crate::parallel::Readings {
        viewport: host.world.borrow().viewport,
        server_ahead: host.net.borrow().server_ahead(),
        local_player: crate::services::local_player(main),
    }
}

/// One parallel phase: every lane with work runs it, at the same time as
/// the others where that is quicker.
#[allow(unsafe_code)]
fn run_phase(main: &Lua) {
    let host = host(main);
    let mut work = Vec::new();
    for lua in vms_here(main).into_iter().skip(1) {
        let lanes = &crate::bindings::host(&lua).lanes;
        if !lanes.parallel.borrow().is_empty() {
            let usual = lanes.usual.get();
            work.push((usual, SendBox(lua)));
        }
    }
    let readings = readings(main);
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
                    unsafe { crate::parallel::enter(tree, index, readings, || run_jobs(&lane.0)) };
                }
                lanes
            }
        })
        .collect();
    crate::parallel::run_all(jobs);
}

/// One step of every VM: each serial part, then the parallel phases.
pub(crate) fn step(main: &Lua, dt: f64) -> Vec<ScriptError> {
    let mut errors = advance(main, dt);
    errors.extend(finish(main, dt));
    errors
}

/// The serial part of a step, up to RenderStepped.
pub(crate) fn advance(main: &Lua, dt: f64) -> Vec<ScriptError> {
    stop_disabled(main);
    bring_back_mail(main);
    bring_back(main, |_| false);
    let vms = vms_here(main);
    for vm in &vms {
        crate::services::deliver_to_client(vm);
    }
    // Messages sent since the last step are handled in this one.
    let mut errors = go_on_serially(&vms);
    errors.extend(deliver_mail(&vms));
    errors.extend(crate::bindings::step(main, dt));
    errors.extend(deliver_mail(&vms));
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
    drop(vms);
    send_away(main);
    errors
}

/// The rest of a step: RenderStepped, then the parallel phases.
pub(crate) fn finish(main: &Lua, dt: f64) -> Vec<ScriptError> {
    bring_back(main, |_| false);
    let vms = vms_here(main);
    let mut errors = go_on_serially(&vms);
    for vm in &vms {
        errors.extend(crate::bindings::render_step(vm, dt));
    }
    errors.extend(deliver_mail(&vms));
    for _ in 0..PHASES_PER_STEP {
        vms[1..].iter().for_each(pick_loose);
        if !vms[1..].iter().any(|l| !host(l).lanes.parallel.borrow().is_empty()) {
            break;
        }
        run_phase(main);
        errors.extend(go_on_serially(&vms));
        errors.extend(deliver_mail(&vms));
    }
    drop(vms);
    send_away(main);
    errors
}

/// Threads that synchronized go on now.
fn go_on_serially(vms: &[Lua]) -> Vec<ScriptError> {
    let mut errors = Vec::new();
    for lane in &vms[1..] {
        let synced = std::mem::take(&mut *host(lane).lanes.serial.borrow_mut());
        for job in synced {
            crate::bindings::resume_job(lane, job);
        }
        errors = errors_of(lane, errors);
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
