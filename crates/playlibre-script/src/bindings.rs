//! Lua-side types, globals and the thread scheduler. Every script-visible
//! name comes from [`crate::names`].

use crate::clock::Instant;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use playlibre_instance::{
    CFrame, Change, ClassKind, Color3, EasingDirection, EasingStyle, EnumKind, EnumValue, InstanceId,
    Property, PropertyValue, Rotation, TreeError, UDim2, Vec2, Vec3,
};

use crate::types::{LuaCFrame, LuaUDim2, LuaVector2, as_cframe, as_udim2, as_vector2};
use mlua::{
    AnyUserData, Function, IntoLuaMulti, Lua, MetaMethod, MultiValue, ObjectLike, RegistryKey, Table, Thread,
    UserData, UserDataFields, UserDataMethods, Value, Variadic,
};

use crate::names::{self, constructors, globals};
use crate::parallel::{Shared, SharedCell};
use crate::{OutputLevel, OutputLine, ScriptError, SharedTree};

pub(crate) const WAIT_FOR_CHILD_FN: &str = "playlibre.wait_for_child";
const SIGNAL_WAIT_FN: &str = "playlibre.signal_wait";
/// How long a script may run without yielding before it is stopped.
pub(crate) const RUN_LIMIT: Duration = Duration::from_secs(5);

/// The signals a script can connect to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum SignalKind {
    Heartbeat,
    Touched(InstanceId),
    PlayerAdded,
    PlayerRemoving,
    CharacterAdded(InstanceId),
    Died(InstanceId),
    Changed(InstanceId),
    PropertyChanged(InstanceId, Property),
    /// The position or the turn of something with a CFrame changed.
    CFrameChanged(InstanceId),
    ChildAdded(InstanceId),
    ButtonClicked(InstanceId),
    ButtonActivated(InstanceId),
    MouseClick(InstanceId),
    TweenCompleted(u64),
    PromptTriggered(InstanceId),
    PromptTriggerEnded(InstanceId),
    ServerEvent(InstanceId),
    ClientEvent(InstanceId),
    BindableEvent(InstanceId),
    InputBegan,
    InputEnded,
    AttributeChanged(InstanceId),
    /// One attribute, by its interned name (see [`intern`]).
    AttributeNamedChanged(InstanceId, u32),
    /// A tag, by its interned name, was added to or removed from an instance.
    TagAdded(u32),
    TagRemoved(u32),
    ToolEquipped(InstanceId),
    ToolUnequipped(InstanceId),
    ToolActivated(InstanceId),
    ToolDeactivated(InstanceId),
    MouseButton1Down,
    MouseButton1Up,
    /// The mouse's older key events, with the key as a letter.
    MouseKeyDown,
    MouseKeyUp,
    TextBoxFocused(InstanceId),
    MoveToFinished(InstanceId),
    Stepped,
    RenderStepped,
    PreAnimation,
    PreSimulation,
    PostSimulation,
    PreRender,
    TextBoxFocusLost(InstanceId),
    ExplosionHit(InstanceId),
    TouchEnded(InstanceId),
    ChildRemoved(InstanceId),
    DescendantAdded(InstanceId),
    DescendantRemoving(InstanceId),
    Destroying(InstanceId),
    AncestryChanged(InstanceId),
    HealthChanged(InstanceId),
    CharacterRemoving(InstanceId),
    Seated(InstanceId),
    MouseEnter(InstanceId),
    MouseLeave(InstanceId),
    SoundEnded(InstanceId),
    /// An animation track (by its number) stopped.
    AnimationStopped(u64),
}

impl SignalKind {
    /// The instance whose changes this signal follows, if any.
    fn watched(self) -> Option<InstanceId> {
        match self {
            SignalKind::Changed(id)
            | SignalKind::PropertyChanged(id, _)
            | SignalKind::CFrameChanged(id)
            | SignalKind::ChildAdded(id)
            | SignalKind::ChildRemoved(id)
            | SignalKind::DescendantAdded(id)
            | SignalKind::DescendantRemoving(id)
            | SignalKind::Destroying(id)
            | SignalKind::AncestryChanged(id)
            | SignalKind::HealthChanged(id)
            | SignalKind::AttributeChanged(id)
            | SignalKind::AttributeNamedChanged(id, _) => Some(id),
            _ => None,
        }
    }

    /// The instance the signal belongs to, if any.
    fn target(self) -> Option<InstanceId> {
        match self {
            SignalKind::Touched(id)
            | SignalKind::CharacterAdded(id)
            | SignalKind::Died(id)
            | SignalKind::ButtonClicked(id)
            | SignalKind::ButtonActivated(id)
            | SignalKind::MouseClick(id)
            | SignalKind::PromptTriggered(id)
            | SignalKind::PromptTriggerEnded(id)
            | SignalKind::ServerEvent(id)
            | SignalKind::ClientEvent(id)
            | SignalKind::BindableEvent(id)
            | SignalKind::ToolEquipped(id)
            | SignalKind::ToolUnequipped(id)
            | SignalKind::ToolActivated(id)
            | SignalKind::ToolDeactivated(id)
            | SignalKind::TextBoxFocused(id)
            | SignalKind::MoveToFinished(id)
            | SignalKind::TextBoxFocusLost(id)
            | SignalKind::ExplosionHit(id)
            | SignalKind::TouchEnded(id)
            | SignalKind::CharacterRemoving(id)
            | SignalKind::Seated(id)
            | SignalKind::MouseEnter(id)
            | SignalKind::MouseLeave(id)
            | SignalKind::SoundEnded(id) => Some(id),
            _ => self.watched(),
        }
    }
}

struct Connection {
    id: u64,
    signal: SignalKind,
    script: Rc<str>,
    /// The script instance that connected it; destroying that script disconnects it.
    owner: Option<InstanceId>,
    handler: RegistryKey,
    /// Disconnect after the first time it fires.
    once: bool,
    resume: bool,
    /// How many changes the tree had recorded when it connected: it doesn't
    /// hear those.
    since: u64,
}

/// Every connection, kept by signal so firing one doesn't look at the rest.
#[derive(Default)]
pub(crate) struct Connections {
    by_signal: foldhash::HashMap<SignalKind, Vec<Connection>>,
    signal_of: foldhash::HashMap<u64, SignalKind>,
    /// How many connections follow each instance's changes.
    watched: foldhash::HashMap<InstanceId, usize>,
    /// How many connections each script instance made.
    owners: foldhash::HashMap<InstanceId, usize>,
    /// The signal of each connection to an instance's signals.
    targets: foldhash::HashMap<InstanceId, smallvec::SmallVec<[SignalKind; 1]>>,
    /// How many `Touched` and `TouchEnded` connections each part has.
    touch: foldhash::HashMap<InstanceId, usize>,
    tags: usize,
    tools: usize,
    /// How many `AncestryChanged` connections there are.
    ancestry: usize,
    /// The handlers of signals fired lately, until their connections change.
    ready: foldhash::HashMap<SignalKind, Ready>,
    waiting: foldhash::HashMap<SignalKind, usize>,
}

/// How many signals' handlers are kept ready to run.
const MOST_READY: usize = 1024;

impl Connections {
    fn count(&mut self, signal: SignalKind, owner: Option<InstanceId>, by: isize, resume: bool) {
        let bump = |n: &mut usize| *n = n.saturating_add_signed(by);
        if resume {
            let n = self.waiting.entry(signal).or_default();
            bump(n);
            if *n == 0 {
                self.waiting.remove(&signal);
            }
        } else {
            self.ready.remove(&signal);
        }
        if let Some(owner) = owner {
            let n = self.owners.entry(owner).or_default();
            bump(n);
            if *n == 0 {
                self.owners.remove(&owner);
            }
        }
        if let Some(id) = signal.watched() {
            let n = self.watched.entry(id).or_default();
            bump(n);
            if *n == 0 {
                self.watched.remove(&id);
            }
        }
        if let Some(id) = signal.target() {
            let signals = self.targets.entry(id).or_default();
            if by > 0 {
                signals.push(signal);
            } else if let Some(at) = signals.iter().rposition(|s| *s == signal) {
                signals.swap_remove(at);
            }
            if signals.is_empty() {
                self.targets.remove(&id);
            }
        }
        match signal {
            SignalKind::Touched(id) | SignalKind::TouchEnded(id) => {
                let n = self.touch.entry(id).or_default();
                bump(n);
                if *n == 0 {
                    self.touch.remove(&id);
                }
            }
            SignalKind::TagAdded(_) | SignalKind::TagRemoved(_) => bump(&mut self.tags),
            SignalKind::ToolEquipped(_) | SignalKind::ToolUnequipped(_) => bump(&mut self.tools),
            SignalKind::AncestryChanged(_) => bump(&mut self.ancestry),
            _ => {}
        }
    }

    fn push(&mut self, conn: Connection) {
        self.count(conn.signal, conn.owner, 1, conn.resume);
        self.signal_of.insert(conn.id, conn.signal);
        self.by_signal.entry(conn.signal).or_default().push(conn);
    }

    fn contains(&self, id: u64) -> bool {
        self.signal_of.contains_key(&id)
    }

    fn remove(&mut self, id: u64) -> Option<Connection> {
        let signal = self.signal_of.remove(&id)?;
        let list = self.by_signal.get_mut(&signal)?;
        let at = list.iter().position(|c| c.id == id)?;
        let conn = list.remove(at);
        if list.is_empty() {
            self.by_signal.remove(&signal);
        }
        self.count(signal, conn.owner, -1, conn.resume);
        Some(conn)
    }

    fn of(&self, signal: SignalKind) -> &[Connection] {
        self.by_signal.get(&signal).map_or(&[], Vec::as_slice)
    }

    /// Takes out the connections `keep` says no to.
    fn take_where(&mut self, mut gone: impl FnMut(&Connection) -> bool) -> Vec<Connection> {
        let mut out = Vec::new();
        for list in self.by_signal.values_mut() {
            if list.iter().any(&mut gone) {
                let (g, kept): (Vec<_>, Vec<_>) = std::mem::take(list).into_iter().partition(&mut gone);
                *list = kept;
                out.extend(g);
            }
        }
        self.by_signal.retain(|_, l| !l.is_empty());
        for c in &out {
            self.signal_of.remove(&c.id);
            self.count(c.signal, c.owner, -1, c.resume);
        }
        out
    }

    /// Takes out the connections to `target`'s signals.
    fn take_target(&mut self, target: InstanceId, out: &mut Vec<Connection>) {
        for signal in self.targets.get(&target).cloned().unwrap_or_default() {
            for c in self.by_signal.remove(&signal).unwrap_or_default() {
                self.signal_of.remove(&c.id);
                self.count(signal, c.owner, -1, c.resume);
                out.push(c);
            }
        }
    }

    /// Takes out a signal's one-shot connections that hear the change `at`.
    fn take_once(&mut self, signal: SignalKind, at: u64) -> Vec<Connection> {
        self.take(signal, |c| c.once && !c.resume && c.since <= at)
    }

    fn take_waiting(&mut self, signal: SignalKind, at: u64) -> Vec<Connection> {
        if self.waiting.is_empty() || !self.waiting.contains_key(&signal) {
            return Vec::new();
        }
        self.take(signal, |c| c.resume && c.since <= at)
    }

    fn take(&mut self, signal: SignalKind, taken: impl Fn(&Connection) -> bool) -> Vec<Connection> {
        let Some(list) = self.by_signal.get_mut(&signal) else { return Vec::new() };
        if !list.iter().any(&taken) {
            return Vec::new();
        }
        let (once, kept): (Vec<_>, Vec<_>) = std::mem::take(list).into_iter().partition(taken);
        *list = kept;
        if list.is_empty() {
            self.by_signal.remove(&signal);
        }
        for c in &once {
            self.signal_of.remove(&c.id);
            self.count(c.signal, c.owner, -1, c.resume);
        }
        once
    }

    fn len(&self) -> usize {
        self.signal_of.len()
    }

    /// The script instances that made connections.
    fn owners(&self) -> impl Iterator<Item = InstanceId> + '_ {
        self.owners.keys().copied()
    }

    /// Whether anything is connected to `signal`, which follows `id`'s changes.
    fn is_heard(&self, id: InstanceId, signal: fn(InstanceId) -> SignalKind) -> bool {
        self.is_watched(&id) && self.by_signal.contains_key(&signal(id))
    }

    fn is_watched(&self, id: &InstanceId) -> bool {
        self.watched.contains_key(id)
    }
}

/// A thread paused by `task.wait` or scheduled by `task.delay`.
enum Waiter {
    Thread(Thread),
    /// A delay whose thread nobody kept: a spare thread runs it when due.
    Call(Function),
}

struct Waiting {
    thread: Waiter,
    resume_at: f64,
    since: f64,
    /// `None`: resume with the elapsed time (a wait). `Some`: resume with these (a delay).
    args: Option<Vec<Value>>,
    script: Rc<str>,
    owner: Option<InstanceId>,
    /// An Actor's message handler: on the reference platform it runs on another core, so
    /// it is never held back for the frame's sake.
    parallel: bool,
    /// It waited in parallel code, so it goes on in the next parallel phase.
    in_parallel: bool,
}

/// Watches the running script's deadline from another thread, and raises a
/// flag once it has passed so that Luau's interrupt asks whether to stop it.
pub(crate) struct Watchdog {
    start: Instant,
    /// Milliseconds after `start` the running script must stop by; 0: none.
    deadline_ms: std::sync::atomic::AtomicU64,
    overdue: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// Switches Luau's interrupt on. It stays off otherwise: a call at
    /// every loop turn would make loops about twice as slow.
    arm: mlua::InterruptArm,
}

impl Watchdog {
    /// A watchdog with its own thread, which ends when the watchdog is dropped.
    fn start(arm: mlua::InterruptArm) -> std::sync::Arc<Self> {
        let dog = std::sync::Arc::new(Self {
            start: Instant::now(),
            deadline_ms: std::sync::atomic::AtomicU64::new(0),
            overdue: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            arm,
        });
        let weak = std::sync::Arc::downgrade(&dog);
        let _ = std::thread::Builder::new().name("script watchdog".into()).spawn(move || {
            while let Some(dog) = weak.upgrade() {
                let due = dog.deadline_ms.load(std::sync::atomic::Ordering::Relaxed);
                if due != 0 && dog.start.elapsed().as_millis() as u64 > due {
                    dog.overdue.store(true, std::sync::atomic::Ordering::Relaxed);
                    // (Again each time: the interrupt may have switched
                    // itself off just as the flag went up.)
                    dog.arm.arm();
                }
                drop(dog);
                std::thread::sleep(Duration::from_millis(100));
            }
        });
        dog
    }

    fn overdue_flag(&self) -> std::sync::Arc<std::sync::atomic::AtomicBool> {
        self.overdue.clone()
    }

    /// The running script must stop by `due` (or `None`: nothing is running).
    fn set_deadline(&self, due: Option<Instant>) {
        let ms = due.map_or(0, |d| d.saturating_duration_since(self.start).as_millis().max(1) as u64);
        self.deadline_ms.store(ms, std::sync::atomic::Ordering::Relaxed);
        self.overdue.store(false, std::sync::atomic::Ordering::Relaxed);
    }
}

/// How long a script's code has run, and how many times it was resumed.
pub(crate) struct ScriptTime {
    pub(crate) name: Rc<str>,
    pub(crate) seconds: Cell<f64>,
    pub(crate) runs: Cell<u64>,
}

impl ScriptTime {
    fn add(&self, took: Duration) {
        self.seconds.set(self.seconds.get() + took.as_secs_f64());
        self.runs.set(self.runs.get() + 1);
    }
}

/// Each script's running time, by its key.
#[derive(Default)]
pub(crate) struct ScriptTimes {
    by_key: foldhash::HashMap<usize, Rc<ScriptTime>>,
    done: foldhash::HashMap<Rc<str>, (f64, u64)>,
    tidy_at: usize,
}

impl ScriptTimes {
    fn tidy(&mut self) {
        let done = &mut self.done;
        self.by_key.retain(|_, time| {
            let used = Rc::strong_count(time) > 1 || Rc::strong_count(&time.name) > 1;
            if !used {
                let total = done.entry(time.name.clone()).or_default();
                total.0 += time.seconds.get();
                total.1 += time.runs.get();
            }
            used
        });
        self.tidy_at = (self.by_key.len() * 2).max(1024);
    }

    pub(crate) fn each(&self) -> impl Iterator<Item = (&Rc<str>, f64, u64)> {
        let now = self.by_key.values().map(|t| (&t.name, t.seconds.get(), t.runs.get()));
        now.chain(self.done.iter().map(|(name, (seconds, runs))| (name, *seconds, *runs)))
    }
}

/// Where the running time of `script` is added up.
fn time_of(host: &Host, script: &Rc<str>) -> Rc<ScriptTime> {
    let mut times = host.script_time.borrow_mut();
    let key = Rc::as_ptr(script).cast::<u8>() as usize;
    if let Some(time) = times.by_key.get(&key) {
        return time.clone();
    }
    if times.by_key.len() >= times.tidy_at {
        times.tidy();
    }
    let time = Rc::new(ScriptTime { name: script.clone(), seconds: Cell::new(0.0), runs: Cell::new(0) });
    times.by_key.insert(key, time.clone());
    time
}

impl Host {
    /// Whether this VM hears no events, so it misses none while it is away.
    pub(crate) fn hears_nothing(&self) -> bool {
        self.connections.borrow().len() == 0
            && !self.tag_sets_heard.get()
            && self.to_client.borrow().is_empty()
            && self.debug.borrow().is_none()
    }

    /// The VM is back: its clock goes on from `now`, without the
    /// instances destroyed meanwhile.
    pub(crate) fn catch_up(&self, lua: &Lua, now: f64, destroyed: &[Change]) {
        self.clock.set(now);
        self.destroys_seen.set(None);
        forget_destroyed(lua, destroyed);
    }

    /// Whether anything in this VM is connected to `signal`.
    pub(crate) fn is_heard(&self, signal: SignalKind) -> bool {
        self.connections.borrow().by_signal.contains_key(&signal)
    }
}

/// Host state stored in the VM's app data.
pub(crate) struct Host {
    /// How much memory the game's scripts may use (see [`crate::MEMORY_LIMIT`]).
    pub(crate) memory_limit: Cell<usize>,
    /// How much memory must be in use before garbage is collected early
    /// again, and before it is all collected at once (see `keep_in_limit`).
    collect_at: Cell<Option<(usize, usize)>>,
    /// See `clear_leftovers`.
    leftovers: Cell<Leftovers>,
    /// Where each instance's one userdata is.
    pub(crate) objects: Rc<Objects>,
    /// Instances destroyed since the collector last caught up with them.
    destroyed_since: Cell<usize>,
    gc_ahead: Cell<usize>,
    pub(crate) gui_layout: RefCell<crate::gui_layout::Kept>,
    /// Value objects whose Changed already fired when the value was set,
    /// with how many times: their next batch of changes skips that many.
    values_heard: RefCell<foldhash::HashMap<InstanceId, u32>>,
    /// Server messages to this computer's own player, handed over next step.
    pub(crate) to_client: RefCell<Vec<(InstanceId, MultiValue)>>,
    pub(crate) tree: crate::parallel::TreeHandle,
    connections: RefCell<Connections>,
    next_connection: Cell<u64>,
    pub(crate) output: RefCell<Vec<OutputLine>>,
    pub(crate) errors: RefCell<Vec<ScriptError>>,
    current_script: RefCell<Rc<str>>,
    /// The script instance whose code is running, if it came from one.
    current_owner: Cell<Option<InstanceId>>,
    pub(crate) clock: Cell<f64>,
    waiting: RefCell<Vec<Waiting>>,
    soonest: Cell<f64>,
    /// When the running thread must have yielded by. Checked by the VM's interrupt.
    deadline: Rc<Cell<Option<Instant>>>,
    watchdog: std::sync::Arc<Watchdog>,
    tweens: RefCell<Tweens>,
    playback_states: RefCell<foldhash::HashMap<&'static str, Value>>,
    /// Tweens whose script object was collected.
    tween_drops: Rc<RefCell<Vec<u64>>>,
    next_tween: Cell<u64>,
    /// Keys and mouse buttons held down right now.
    pub(crate) inputs_down: Shared<std::collections::HashSet<crate::UserInput>>,
    pub(crate) watched: SharedCell<(Option<InstanceId>, bool)>,
    pub(crate) camera_set: SharedCell<bool>,
    /// Saved data: store name, then key, then value.
    pub(crate) data: Shared<crate::services::DataStores>,
    pub(crate) data_changed: SharedCell<bool>,
    /// Versions, times, user ids and metadata of saved keys, for this run.
    pub(crate) data_info: Shared<crate::services::KeyInfos>,
    /// The game's shared messages and memory stores.
    pub(crate) bus: Shared<crate::bus::BusLink>,
    /// A script reached `CollectionService.TagAdded` or `TagRemoved`.
    pub(crate) tag_sets_heard: Cell<bool>,
    pub(crate) styles: crate::styles::Styles,
    /// Instances to destroy, and when.
    pub(crate) debris: RefCell<Vec<(InstanceId, f64)>>,
    /// Attribute and tag names that signals refer to by number.
    interned: RefCell<foldhash::HashMap<String, u32>>,
    /// Where the player's mouse points, set by the host each frame.
    pub(crate) mouse: SharedCell<Option<crate::MouseRay>>,
    /// Where the mouse last was over the view, in GUI pixels.
    pub(crate) mouse_at: SharedCell<(f32, f32)>,
    /// How far the mouse moved this frame, set by the host.
    pub(crate) mouse_delta: SharedCell<(f32, f32)>,
    /// Velocities, the focused text box and the view size, shared with the engine.
    pub(crate) world: Shared<crate::world::WorldState>,
    /// Which side of a networked game this is, and what it is sending.
    pub(crate) net: Shared<crate::net::NetState>,
    /// Animations loaded on humanoids.
    pub(crate) animations: Shared<crate::animation::Tracks>,
    /// Collision groups scripts registered, and the pairs that pass
    /// through each other (each pair in name order).
    pub(crate) groups: Shared<crate::compat::CollisionGroups>,
    /// Scripts that have been started, so none starts twice.
    pub(crate) running_scripts: Shared<foldhash::HashSet<InstanceId>>,
    /// Scripts enabled while the game runs, started on the next step.
    to_start: Shared<Vec<InstanceId>>,
    /// How long each script has run, and how many times it was resumed.
    pub(crate) script_time: RefCell<ScriptTimes>,
    pub(crate) lenient_keys: RefCell<foldhash::HashSet<InstanceId>>,
    pub(crate) every_step: std::cell::OnceCell<crate::lenient::EveryStep>,
    /// What scripts bound to the render step, in the order it runs.
    render_steps: RefCell<Rc<[Rc<RenderStep>]>>,
    /// What `compat::bound_character_actions` last found, until an action is
    /// bound or unbound.
    pub(crate) character_actions: Cell<Option<(bool, bool)>>,
    /// Whether a script drew on a picture since they were last sent.
    pub(crate) drawn: Cell<bool>,
    /// Worked out sizes with a change event, and what they last were (see
    /// `lenient::sizes_changed`).
    pub(crate) sizes_heard: RefCell<Vec<crate::lenient::Heard>>,
    pub(crate) drawn_keys: crate::drawn::Keys,
    /// Finished threads kept to run the next handler in.
    pub(crate) spare_threads: RefCell<Vec<Thread>>,
    pub(crate) debug: RefCell<Option<crate::debugger::Debugger>>,
    pub(crate) fast: crate::fast::Members,
    pub(crate) setters: RefCell<foldhash::HashMap<String, foldhash::HashMap<String, bool>>>,
    /// Scripts already compiled, by a hash of their name and source (with
    /// both kept to check), so copies of a script start without compiling.
    compiled: RefCell<foldhash::HashMap<u64, (String, String, Function)>>,
    to_compile: RefCell<std::collections::VecDeque<(Function, [u8; 16])>>,
    /// How long each waiting thread ran the last time it was resumed from a
    /// wait (by its pointer), to tell heavy background work from the rest.
    thread_cost: RefCell<foldhash::HashMap<usize, Duration>>,
    /// How long each script's last resume from a wait took, for its threads
    /// not seen yet (a `pcall` or `task.spawn` inside a long loop makes a new
    /// thread for every piece of the work).
    script_cost: RefCell<foldhash::HashMap<Rc<str>, Duration>>,
    /// Heavy background work run beyond its share of recent frames: each
    /// frame pays [`RESUME_BUDGET`] of it off, and heavy work waits while
    /// any is owed.
    heavy_debt: Cell<Duration>,
    /// When the last frame's waiting threads were resumed, to size the share
    /// of the next frame by how long frames really take.
    last_step: Cell<Option<Instant>>,
    last_resume: Cell<(Instant, Duration)>,
    chained: Cell<Option<Instant>>,
    chain_at: Cell<Option<u32>>,
    untimed: Cell<bool>,
    resume_depth: Cell<u32>,
    /// Every waiting thread runs each step, however long it takes.
    pub(crate) steady: Cell<bool>,
    /// The tree's destroy count when destroyed scripts were last looked for.
    destroys_seen: Cell<Option<u64>>,
    /// Where the workspace's parts are, for raycasts and part queries.
    pub(crate) part_index: Shared<playlibre_instance::geometry::PartIndex>,
    /// On one computer, the terrain as the server's scripts see it, once a
    /// LocalScript has changed it.
    pub(crate) server_voxels: RefCell<Option<playlibre_instance::voxels::Voxels>>,
    pub(crate) server_poses: RefCell<foldhash::HashMap<InstanceId, CFrame>>,
    /// On one computer, `Anchored` as the server's scripts see it, for parts
    /// a LocalScript anchored or let go.
    pub(crate) server_anchors: RefCell<foldhash::HashMap<InstanceId, bool>>,
    /// Parallel Luau (see [`crate::lanes`]): what this VM shares with the
    /// others, its own queues, and (in the main VM) the lanes.
    pub(crate) lanes: crate::lanes::HostLanes,
}

/// The part index, caught up with the tree.
pub(crate) fn part_index<'a>(
    host: &'a Host,
    tree: &playlibre_instance::InstanceTree,
) -> crate::parallel::IndexRef<'a> {
    crate::parallel::part_index(&host.part_index, tree)
}

/// The number for `name`, giving it one if it has none yet.
pub(crate) fn intern(lua: &Lua, name: &str) -> u32 {
    let host = host(lua);
    let mut names = host.interned.borrow_mut();
    if let Some(&i) = names.get(name) {
        return i;
    }
    let i = names.len() as u32;
    names.insert(name.to_owned(), i);
    i
}

/// The number for `name`, if anything has asked for one (so something may be listening).
fn interned(lua: &Lua, name: &str) -> Option<u32> {
    host(lua).interned.borrow().get(name).copied()
}

/// Whether `id` is a character: a model with a humanoid in it.
pub(crate) fn is_character(tree: &playlibre_instance::InstanceTree, id: InstanceId) -> bool {
    tree.class(id) == Ok(ClassKind::Model)
        && tree.find_first_child_of_class(id, ClassKind::Humanoid).ok().flatten().is_some()
}

/// The terrain as the server's scripts see it on one computer, once a
/// LocalScript has changed it there.
pub(crate) fn server_voxels(lua: &Lua) -> Option<std::cell::Ref<'_, playlibre_instance::voxels::Voxels>> {
    if host(lua).server_voxels.borrow().is_none()
        || crate::net::role(lua) != crate::net::NetRole::Solo
        || running_side(lua) != Some(Side::Server)
    {
        return None;
    }
    std::cell::Ref::filter_map(host(lua).server_voxels.borrow(), Option::as_ref).ok()
}

pub(crate) fn host(lua: &Lua) -> &Host {
    lua.fixed_app_data::<Host>().expect("playlibre host state is installed")
}

pub(crate) fn tree_err(err: TreeError) -> mlua::Error {
    mlua::Error::runtime(describe_tree_error(err))
}

/// Phrases tree errors using script-facing names.
fn describe_tree_error(err: TreeError) -> String {
    match err {
        TreeError::Dead(_) => "the instance no longer exists".into(),
        TreeError::ParentLocked(_) => "The Parent property is locked".into(),
        TreeError::WouldCycle { .. } => "Attempt to set parent would result in circular reference".into(),
        TreeError::NotCreatable(class) => format!("{} cannot be created", names::class_name(class)),
        TreeError::NoSuchProperty { class, property } => format!(
            "{} is not a valid member of {}",
            names::property_name(property),
            names::class_name(class)
        ),
        TreeError::BadAttribute(kind) => {
            format!("{} is not a supported attribute type", names::value_kind_name(kind))
        }
        TreeError::TooMany => {
            format!(
                "the game already has {} instances, the most there can be",
                playlibre_instance::MOST_INSTANCES
            )
        }
        TreeError::WrongType { property, expected, got } => format!(
            "Unable to assign property {}. {} expected, got {}",
            names::property_name(property),
            names::value_kind_name(expected),
            names::value_kind_name(got)
        ),
    }
}

// ---------------------------------------------------------------------------
// Scheduler
// ---------------------------------------------------------------------------

/// What the engine's own waits yield first, ahead of the seconds. A thread
/// that yields anything else (a bare `coroutine.yield()`) is left alone
/// until something resumes it, such as `task.spawn(thread)`.
static WAIT_MARK: u8 = 0;

/// What `task.desynchronize()` and `task.synchronize()` yield after the wait mark.
static DESYNC_MARK: u8 = 0;
static SYNC_MARK: u8 = 0;
static MESSAGE_MARK: u8 = 0;

fn mark_value(mark: &'static u8) -> Value {
    Value::LightUserData(mlua::LightUserData(std::ptr::from_ref(mark) as *mut std::ffi::c_void))
}

fn is_mark(value: Option<&Value>, mark: &'static u8) -> bool {
    matches!(value, Some(Value::LightUserData(p)) if std::ptr::eq(p.0 as *const u8, mark))
}

pub(crate) fn wait_mark() -> Value {
    Value::LightUserData(mlua::LightUserData(std::ptr::addr_of!(WAIT_MARK) as *mut std::ffi::c_void))
}

fn is_wait_mark(value: Option<&Value>) -> bool {
    matches!(value, Some(Value::LightUserData(p)) if std::ptr::eq(p.0 as *const u8, std::ptr::addr_of!(WAIT_MARK)))
}

/// Resumes `thread`; if it waits, it is parked until the time it asked for.
/// Errors are recorded against `script`. Returns the error, if any, so the
/// first resume of a script can report it directly.
fn resume(
    lua: &Lua,
    thread: Thread,
    args: impl mlua::IntoLuaMulti,
    script: &Rc<str>,
    owner: Option<InstanceId>,
) -> Option<ScriptError> {
    resume_returning(lua, thread, args, script, owner).err()
}

/// [`resume`], also giving back what the thread returned if it ran to its
/// end (`None` if it is waiting).
struct Chain<'a>(&'a Host, Option<u32>);

impl<'a> Chain<'a> {
    fn start(host: &'a Host) -> Self {
        let outer = host.chain_at.replace(Some(host.resume_depth.get()));
        host.chained.set(None);
        Self(host, outer)
    }
}

impl Drop for Chain<'_> {
    fn drop(&mut self) {
        self.0.chain_at.set(self.1);
        self.0.chained.set(None);
    }
}

fn queue_wait(host: &Host, w: Waiting) {
    host.soonest.set(host.soonest.get().min(w.resume_at));
    host.waiting.borrow_mut().push(w);
}

fn resume_returning(
    lua: &Lua,
    thread: Thread,
    args: impl mlua::IntoLuaMulti,
    script: &Rc<str>,
    owner: Option<InstanceId>,
) -> Result<Option<MultiValue>, ScriptError> {
    let host = host(lua);
    let previous = host.current_script.replace(script.clone());
    let previous_owner = host.current_owner.replace(owner);
    let depth = host.resume_depth.get();
    let chained = host.chain_at.get() == Some(depth);
    let timed = !host.untimed.replace(false) && (TIME_ALL || chained);
    let began = if timed {
        chained.then(|| host.chained.take()).flatten().unwrap_or_else(Instant::now)
    } else {
        host.last_resume.get().0
    };
    host.resume_depth.set(depth + 1);
    let due = host.deadline.get().map_or(began + RUN_LIMIT, |outer| outer.min(began + RUN_LIMIT));
    let previous_deadline = host.deadline.replace(Some(due));
    host.watchdog.set_deadline(Some(due));
    let debugging = host
        .debug
        .borrow_mut()
        .as_mut()
        .map(|d| std::mem::replace(&mut d.resuming, thread.to_pointer() as usize));
    let result = if crate::parallel::active() {
        // Something not safe in parallel stops the thread with an error.
        crate::parallel::catch(|| thread.resume::<MultiValue>(args))
            .unwrap_or_else(|message| Err(mlua::Error::runtime(message)))
    } else {
        thread.resume::<MultiValue>(args)
    };
    if let Some(before) = debugging {
        if let Some(d) = host.debug.borrow_mut().as_mut() {
            d.resuming = before;
        }
        crate::debugger::left(lua, &thread);
    }
    host.resume_depth.set(depth);
    if timed {
        let ended = Instant::now();
        host.last_resume.set((ended, ended - began));
        if chained {
            host.chained.set(Some(ended));
        }
        // A nested resume's time is counted in its caller's too.
        time_of(host, script).add(ended - began);
    }
    host.deadline.set(previous_deadline);
    host.watchdog.set_deadline(previous_deadline);
    *host.current_script.borrow_mut() = previous;
    host.current_owner.set(previous_owner);
    // A thread of a script destroyed before the last look (one it didn't
    // find waiting) may have waited or connected again: look again.
    if owner.is_some()
        && !crate::parallel::active()
        && host.tree.try_borrow().is_ok_and(|tree| !owner_alive(&tree, owner))
    {
        host.destroys_seen.set(None);
    }
    match result {
        Ok(yielded) => {
            if thread.is_resumable() {
                park(lua, thread, &yielded, script, owner);
                return Ok(None);
            }
            Ok(Some(yielded))
        }
        Err(err) => Err(ScriptError { script: script.to_string(), message: err.to_string() }),
    }
}

/// Puts a thread that yielded `yielded` where it waits to go on.
fn park(lua: &Lua, thread: Thread, yielded: &MultiValue, script: &Rc<str>, owner: Option<InstanceId>) {
    let host = host(lua);
    if crate::debugger::is_mark(yielded.front()) && crate::debugger::hold(lua, thread.clone(), script, owner)
    {
        return;
    }
    // Yielded by the script itself: whoever resumes it next decides.
    if !is_wait_mark(yielded.front()) {
        return;
    }
    // Parallel Luau: on in the next parallel phase, or serially
    // right after this one.
    let message = is_mark(yielded.get(1), &MESSAGE_MARK);
    let queue = if message || is_mark(yielded.get(1), &DESYNC_MARK) {
        Some(&host.lanes.parallel)
    } else if is_mark(yielded.get(1), &SYNC_MARK) {
        Some(&host.lanes.serial)
    } else {
        None
    };
    if let Some(queue) = queue {
        queue.borrow_mut().push(crate::lanes::Job {
            thread,
            args: MultiValue::new(),
            script: script.clone(),
            owner,
            since: host.clock.get(),
            message,
        });
        return;
    }
    let seconds = yielded.get(1).and_then(|v| match v {
        Value::Number(n) => Some(*n),
        Value::Integer(n) => Some(*n as f64),
        _ => None,
    });
    let now = host.clock.get();
    queue_wait(
        host,
        Waiting {
            thread: Waiter::Thread(thread),
            resume_at: now + seconds.unwrap_or(0.0).max(0.0),
            since: now,
            args: None,
            script: script.clone(),
            owner,
            parallel: false,
            in_parallel: crate::parallel::active(),
        },
    );
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Side {
    Server,
    Client,
}

/// Which side the running code belongs to, by the script that started it:
/// a local script's code (and modules it requires) is the client's, a
/// script's is the server's. None for code no script started.
pub(crate) fn running_side(lua: &Lua) -> Option<Side> {
    side_of(host(lua), &host(lua).tree.borrow())
}

fn side_of(host: &Host, tree: &playlibre_instance::InstanceTree) -> Option<Side> {
    match tree.class(host.current_owner.get()?).ok()? {
        ClassKind::LocalScript => Some(Side::Client),
        ClassKind::Script => Some(Side::Server),
        _ => None,
    }
}

/// Whether a joint of a character that the running code is about to turn is
/// turned for this screen alone: the code is a local script's, on a computer
/// that is the server too. None where nothing has to be noted.
pub(crate) fn turns_here(
    host: &Host,
    tree: &playlibre_instance::InstanceTree,
    joint: InstanceId,
) -> Option<bool> {
    if host.net.borrow().role != crate::net::NetRole::Server {
        return None;
    }
    let here = side_of(host, tree) == Some(Side::Client);
    let mut over = tree.parent(joint).ok()?;
    while let Some(id) = over {
        if tree.find_first_child_of_class(id, ClassKind::Humanoid).ok()?.is_some() {
            return Some(here);
        }
        over = tree.parent(id).ok()?;
    }
    None
}

pub(crate) fn resume_held(lua: &Lua, thread: Thread, script: &Rc<str>, owner: Option<InstanceId>) {
    if !owner_alive(&host(lua).tree.borrow(), owner) {
        return;
    }
    if let Some(err) = resume(lua, thread, MultiValue::new(), script, owner) {
        host(lua).errors.borrow_mut().push(err);
    }
}

/// Runs `func` in a new thread like [`spawn`], and gives back what it
/// returned if it finished without waiting. An error is reported and gives
/// `None`, as does a thread that is now waiting.
pub(crate) fn spawn_returning(
    lua: &Lua,
    func: Function,
    args: MultiValue,
    script: &str,
) -> mlua::Result<Option<MultiValue>> {
    let thread = lua.create_thread(func)?;
    match resume_returning(lua, thread, args, &Rc::from(script), None) {
        Ok(values) => Ok(values),
        Err(err) => {
            host(lua).errors.borrow_mut().push(err);
            Ok(None)
        }
    }
}

pub(crate) fn spawn(
    lua: &Lua,
    func: Function,
    args: MultiValue,
    script: &str,
    owner: Option<InstanceId>,
) -> mlua::Result<()> {
    spawn_named(lua, &func, args, &Rc::from(script), owner)
}

fn spawn_named(
    lua: &Lua,
    func: &Function,
    args: impl mlua::IntoLuaMulti,
    script: &Rc<str>,
    owner: Option<InstanceId>,
) -> mlua::Result<()> {
    let thread = spare_thread(lua, func)?;
    match resume_returning(lua, thread.clone(), args, script, owner) {
        Err(err) => host(lua).errors.borrow_mut().push(err),
        Ok(Some(_)) => keep_spare(lua, thread),
        Ok(None) => {}
    }
    Ok(())
}

/// A thread for `func`: threads that ran to the end are reused, as making a
/// new one for every event handler was most of what firing an event cost.
fn spare_thread(lua: &Lua, func: &Function) -> mlua::Result<Thread> {
    let reused = host(lua).spare_threads.borrow_mut().pop();
    match reused {
        Some(thread) if thread.reset_with(func).is_ok() => Ok(thread),
        _ => lua.create_thread(func.clone()),
    }
}

fn keep_spare(lua: &Lua, thread: Thread) {
    let host = host(lua);
    let mut spare = host.spare_threads.borrow_mut();
    if spare.len() < 64 {
        spare.push(thread);
    }
}

#[allow(unsafe_code)]
unsafe extern "C-unwind" {
    fn lua_resultswanted(state: *mut mlua::ffi::lua_State) -> std::ffi::c_int;
}

#[allow(unsafe_code)]
unsafe extern "C-unwind" fn call_by_use(state: *mut mlua::ffi::lua_State) -> std::ffi::c_int {
    use mlua::ffi;
    unsafe {
        let args = ffi::lua_gettop(state);
        let pick = if lua_resultswanted(state) == 0 { 2 } else { 1 };
        ffi::luaL_checkstack(state, 1, std::ptr::null());
        ffi::lua_pushvalue(state, ffi::lua_upvalueindex(pick));
        ffi::lua_insert(state, 1);
        ffi::lua_call(state, args, ffi::LUA_MULTRET);
        ffi::lua_gettop(state)
    }
}

/// Calls `dropped` when the caller drops the result, else `kept`.
#[allow(unsafe_code)]
fn by_use(lua: &Lua, kept: Function, dropped: Function) -> mlua::Result<Function> {
    use mlua::ffi;
    unsafe {
        lua.exec_raw((kept, dropped), |state| {
            ffi::lua_pushcclosurek(state, call_by_use, std::ptr::null(), 2, None);
        })
    }
}

/// Runs `func` with `args` in `seconds`; `quiet` when the caller drops the thread.
fn run_later(
    lua: &Lua,
    seconds: f64,
    func: Function,
    args: Variadic<Value>,
    quiet: bool,
) -> mlua::Result<Option<Thread>> {
    let (waiter, thread) = if quiet {
        (Waiter::Call(func), None)
    } else {
        let thread = lua.create_thread(func)?;
        (Waiter::Thread(thread.clone()), Some(thread))
    };
    let host = host(lua);
    let now = host.clock.get();
    let script = host.current_script.borrow().clone();
    queue_wait(
        host,
        Waiting {
            thread: waiter,
            resume_at: now + seconds.max(0.0),
            since: now,
            args: Some(args.into()),
            script,
            owner: host.current_owner.get(),
            parallel: false,
            in_parallel: crate::parallel::active(),
        },
    );
    Ok(thread)
}

/// Resumes a thread (or starts a handler) the parallel queues held.
pub(crate) fn resume_job(lua: &Lua, job: crate::lanes::Job) {
    if !owner_alive(&host(lua).tree.borrow(), job.owner) {
        return;
    }
    run_job(lua, job);
}

pub(crate) fn run_job(lua: &Lua, job: crate::lanes::Job) {
    crate::parallel::take_read();
    if let Some(err) = resume(lua, job.thread, job.args, &job.script, job.owner) {
        host(lua).errors.borrow_mut().push(err);
    }
}

// ---------------------------------------------------------------------------
// Value types
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
pub(crate) struct LuaVector3(pub Vec3);

#[derive(Debug, Clone, Copy)]
pub(crate) struct LuaColor3(pub(crate) Color3);

pub(crate) fn as_vector3(value: &Value) -> Option<Vec3> {
    match value {
        Value::Vector(v) => Some(Vec3::new(v.x(), v.y(), v.z())),
        _ => None,
    }
}

pub(crate) fn as_number(value: &Value) -> Option<f32> {
    match value {
        Value::Number(n) => Some(*n as f32),
        Value::Integer(n) => Some(*n as f32),
        _ => None,
    }
}

/// Like the reference platform, a Vector3 is Luau's built-in vector: made, read and
/// added up by the VM itself, with no allocation. Its members (Magnitude,
/// Unit, Dot...) come from the vector type's metatable, set up in
/// [`crate::vector`].
impl mlua::IntoLua for LuaVector3 {
    fn into_lua(self, _: &Lua) -> mlua::Result<Value> {
        Ok(vector_value(self.0))
    }
}

impl mlua::FromLua for LuaVector3 {
    fn from_lua(value: Value, _: &Lua) -> mlua::Result<Self> {
        as_vector3(&value)
            .map(LuaVector3)
            .ok_or_else(|| mlua::Error::runtime(format!("expected a Vector3, got a {}", value.type_name())))
    }
}

/// How a Vector3 prints: "1, 2.5, 3".
pub(crate) fn vector_text(v: mlua::Vector) -> String {
    format!("{}, {}, {}", v.x(), v.y(), v.z())
}

/// A Vector3 as a script value.
pub(crate) fn vector_value(v: Vec3) -> Value {
    Value::Vector(mlua::Vector::new(v.x, v.y, v.z))
}

fn as_color3(v: &Value) -> Option<Color3> {
    match v {
        Value::UserData(ud) => ud.borrow::<LuaColor3>().ok().map(|c| c.0),
        _ => None,
    }
}

fn luminance(c: Color3) -> f64 {
    let linear = |v: f32| {
        let v = f64::from(v.clamp(0.0, 1.0));
        if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * linear(c.r) + 0.7152 * linear(c.g) + 0.0722 * linear(c.b)
}

fn contrast(a: Color3, b: Color3) -> f64 {
    let (x, y) = (luminance(a), luminance(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

impl UserData for LuaColor3 {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        use names::color3::*;
        fields.add_field_method_get(R, |_, this| Ok(this.0.r));
        fields.add_field_method_get(G, |_, this| Ok(this.0.g));
        fields.add_field_method_get(B, |_, this| Ok(this.0.b));
        fields.add_meta_field(MetaMethod::Type, TYPE_NAME);
    }

    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_meta_method(MetaMethod::ToString, |_, this, ()| {
            Ok(format!("{}, {}, {}", this.0.r, this.0.g, this.0.b))
        });
        methods.add_method(names::color3::LERP, |_, this, (other, t): (Value, f32)| {
            let Value::UserData(ud) = &other else {
                return Err(mlua::Error::runtime("Lerp expects a Color3"));
            };
            let other =
                ud.borrow::<LuaColor3>().map_err(|_| mlua::Error::runtime("Lerp expects a Color3"))?.0;
            let mix = |a: f32, b: f32| a + (b - a) * t;
            Ok(LuaColor3(Color3::new(mix(this.0.r, other.r), mix(this.0.g, other.g), mix(this.0.b, other.b))))
        });
        methods.add_method(names::color3::TO_HSV, |_, this, ()| Ok(crate::calls::to_hsv(this.0)));
        methods.add_method(names::color3::TO_HEX, |_, this, ()| Ok(crate::calls::to_hex(this.0)));
        methods.add_method("GetLuminance", |_, this, ()| Ok(luminance(this.0)));
        methods.add_method("GetContrastRatio", |_, this, other: Value| {
            let other =
                as_color3(&other).ok_or_else(|| mlua::Error::runtime("GetContrastRatio expects a Color3"))?;
            Ok(contrast(this.0, other))
        });
        methods.add_method("GetContrastingColor", |_, this, others: mlua::Variadic<Value>| {
            let mut list = Vec::new();
            for v in others.iter() {
                list.push(
                    as_color3(v)
                        .ok_or_else(|| mlua::Error::runtime("GetContrastingColor expects Color3s"))?,
                );
            }
            if list.is_empty() {
                list = vec![Color3::new(0.0, 0.0, 0.0), Color3::new(1.0, 1.0, 1.0)];
            }
            let mut best = list[0];
            for c in &list[1..] {
                if contrast(this.0, *c) > contrast(this.0, best) {
                    best = *c;
                }
            }
            Ok(LuaColor3(best))
        });
        methods.add_meta_function(MetaMethod::Eq, |_, (a, b): (Value, Value)| {
            let colour = |v: &Value| match v {
                Value::UserData(ud) => ud.borrow::<LuaColor3>().ok().map(|c| c.0),
                _ => None,
            };
            Ok(matches!((colour(&a), colour(&b)), (Some(a), Some(b)) if a == b))
        });
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct LuaEnumItem(pub(crate) EnumValue);

const ENUM_ITEMS: &str = "playlibre.enum_items";

/// The table keeping each enumeration item's one object.
pub(crate) fn enum_items(lua: &Lua) -> mlua::Result<Table> {
    if let Value::Table(t) = lua.named_registry_value::<Value>(ENUM_ITEMS)? {
        return Ok(t);
    }
    let t = lua.create_table()?;
    lua.set_named_registry_value(ENUM_ITEMS, &t)?;
    Ok(t)
}

/// Its key there. Lua's integers are 32 bits on 32-bit phones and in browsers.
pub(crate) fn enum_key(item: EnumValue) -> mlua::ffi::lua_Integer {
    item.kind() as mlua::ffi::lua_Integer * 65_536 + item.index() as mlua::ffi::lua_Integer
}

pub(crate) fn enum_item(lua: &Lua, item: EnumValue) -> mlua::Result<Value> {
    let cache = enum_items(lua)?;
    let key = enum_key(item);
    if let Value::UserData(ud) = cache.raw_get::<Value>(key)? {
        return Ok(Value::UserData(ud));
    }
    let ud = lua.create_userdata(LuaEnumItem(item))?;
    cache.raw_set(key, &ud)?;
    Ok(Value::UserData(ud))
}

impl UserData for LuaEnumItem {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        use names::enum_item::*;
        fields.add_field_method_get(NAME, |_, this| Ok(names::enum_item_name(this.0)));
        fields.add_field_method_get(VALUE, |_, this| Ok(enum_number(this.0)));
        // The enumeration itself, so `item.EnumType == Enum.Material` holds.
        fields.add_field_method_get(ENUM_TYPE, |lua, this| {
            let name = names::enum_name(this.0.kind());
            let lib: Option<Table> = lua.globals().get(globals::ENUM).ok();
            match lib.and_then(|lib| lib.raw_get::<Value>(name).ok()).filter(|v| !v.is_nil()) {
                Some(enum_table) => Ok(enum_table),
                None => Ok(Value::String(lua.create_string(name)?)),
            }
        });
        fields.add_meta_field(MetaMethod::Type, TYPE_NAME);
    }

    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method(names::enum_item::IS_A, |_, this, name: String| {
            Ok(names::enum_name(this.0.kind()) == name)
        });
        methods.add_meta_method(MetaMethod::ToString, |_, this, ()| {
            Ok(format!(
                "{}.{}.{}",
                globals::ENUM,
                names::enum_name(this.0.kind()),
                names::enum_item_name(this.0)
            ))
        });
        methods.add_meta_function(MetaMethod::Eq, |_, (a, b): (Value, Value)| {
            let item = |v: &Value| match v {
                Value::UserData(ud) => ud.borrow::<LuaEnumItem>().ok().map(|e| e.0),
                _ => None,
            };
            Ok(matches!((item(&a), item(&b)), (Some(a), Some(b)) if a == b))
        });
    }
}

/// An item's number: the reference platform's, or its place in the list
/// for items only playlibre has.
pub(crate) fn enum_number(item: EnumValue) -> i64 {
    crate::reflection::enum_number(names::enum_name(item.kind()), names::enum_item_name(item))
        .map_or(item.index() as i64, i64::from)
}

/// Reads an enum value of `kind` from a script value: an item, its name, or its number.
#[allow(clippy::useless_conversion)]
pub(crate) fn as_enum(kind: EnumKind, value: &Value) -> Option<EnumValue> {
    match value {
        Value::UserData(ud) => match ud.borrow::<LuaEnumItem>() {
            Ok(e) => Some(e.0).filter(|e| e.kind() == kind),
            Err(_) => {
                let item = ud.borrow::<crate::lenient::LooseItem>().ok()?;
                if item.enum_name != names::enum_name(kind) {
                    return None;
                }
                names::enum_item_from_name(kind, &item.name).or_else(|| kind.items().first().copied())
            }
        },
        Value::String(s) => names::enum_item_from_name(kind, &s.to_string_lossy()),
        Value::Integer(n) => kind.items().iter().copied().find(|i| enum_number(*i) == i64::from(*n)),
        Value::Number(n) if n.fract() == 0.0 => {
            kind.items().iter().copied().find(|i| enum_number(*i) as f64 == *n)
        }
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Instances
// ---------------------------------------------------------------------------

/// What scripts have for an instance. There is only one for each (see
/// [`push_instance`]), until Luau frees it.
pub(crate) struct LuaInstance(pub(crate) InstanceId, Rc<Objects>);

impl LuaInstance {
    /// One that isn't kept track of, to look at its metatable.
    pub(crate) fn sample() -> Self {
        Self(InstanceId::from_bits(0), Rc::default())
    }
}

impl Drop for LuaInstance {
    fn drop(&mut self) {
        self.1.gone(self.0);
    }
}

/// Where the userdata of each instance scripts came across is.
///
/// It keeps none of them alive: each takes itself off when Luau frees it.
/// (A Lua table with weak values does the same, but the garbage collector
/// looks through all of such a table in one go, twice, and a big game's
/// table held up a frame for 5 ms each time.)
#[derive(Default)]
pub(crate) struct Objects {
    /// By the instance's place in the tree, with the rest of its number.
    places: RefCell<Vec<(u32, *mut std::ffi::c_void)>>,
    /// The few that found another instance's object in their place, or
    /// whose place is out of the ordinary.
    others: RefCell<foldhash::HashMap<InstanceId, *mut std::ffi::c_void>>,
}

impl Objects {
    fn place(id: InstanceId) -> (usize, u32) {
        let bits = id.to_bits();
        (bits as u32 as usize, (bits >> 32) as u32)
    }

    /// Where the userdata of `id` is. Luau may have found it to be garbage
    /// and not have freed it yet, so it takes `lua_pushfoundudata` to use it.
    #[inline]
    pub(crate) fn get(&self, id: InstanceId) -> Option<*mut std::ffi::c_void> {
        let (at, rest) = Self::place(id);
        match self.places.borrow().get(at) {
            Some(&(r, object)) if r == rest && !object.is_null() => Some(object),
            _ => self.others.borrow().get(&id).copied(),
        }
    }

    /// The instances that have one.
    fn all(&self) -> impl Iterator<Item = InstanceId> {
        let places = self.places.borrow();
        let mut all: Vec<InstanceId> = self.others.borrow().keys().copied().collect();
        all.extend(
            places
                .iter()
                .enumerate()
                .filter(|(_, (_, object))| !object.is_null())
                .map(|(at, (rest, _))| InstanceId::from_bits((u64::from(*rest) << 32) | at as u64)),
        );
        all.into_iter()
    }

    fn put(&self, id: InstanceId, object: *mut std::ffi::c_void) {
        let (at, rest) = Self::place(id);
        let mut places = self.places.borrow_mut();
        if at >= places.len() && at < playlibre_instance::MOST_INSTANCES {
            places.resize(at + 1, (0, std::ptr::null_mut()));
        }
        match places.get_mut(at) {
            Some(place) if place.1.is_null() => *place = (rest, object),
            _ => {
                self.others.borrow_mut().insert(id, object);
            }
        }
    }

    fn gone(&self, id: InstanceId) {
        let (at, rest) = Self::place(id);
        match self.places.borrow_mut().get_mut(at) {
            Some(place) if place.0 == rest && !place.1.is_null() => place.1 = std::ptr::null_mut(),
            _ => {
                self.others.borrow_mut().remove(&id);
            }
        }
    }

    /// Makes the userdata of `id`, which has none, at the top of the stack.
    ///
    /// # Safety
    ///
    /// `metatable` must be where the one of [`LuaInstance`] is on the stack.
    #[allow(unsafe_code)]
    pub(crate) unsafe fn push_new(
        self: &Rc<Self>,
        state: *mut mlua::ffi::lua_State,
        id: InstanceId,
        metatable: std::ffi::c_int,
    ) {
        unsafe {
            mlua::userdata::push_owned_userdata(state, LuaInstance(id, self.clone()), metatable);
            self.put(id, mlua::ffi::lua_touserdata(state, -1));
        }
    }
}

/// Returns the one userdata for `id`, so the same instance is always the
/// same Lua value (it works as a table key and with `rawequal`).
#[allow(unsafe_code)]
pub(crate) fn push_instance(lua: &Lua, id: InstanceId) -> mlua::Result<AnyUserData> {
    let objects = &host(lua).objects;
    if let Some(object) = objects.get(id) {
        // SAFETY: Luau hasn't freed it, or it would have taken itself off.
        return unsafe { lua.found_userdata(object) };
    }
    let ud = lua.create_userdata(LuaInstance(id, objects.clone()))?;
    objects.put(id, ud.to_pointer().cast_mut());
    Ok(ud)
}

/// Those of `ids` that scripts may still reach: a script's object for it
/// is alive, something is connected to its events or watches it, it is a
/// running script, or Debris or a tween will still touch it. The rest
/// can be freed.
pub(crate) fn held(lua: &Lua, ids: &[InstanceId]) -> std::collections::HashSet<InstanceId> {
    crate::fast::drop_outdated_lists(lua);
    if ids.is_empty() {
        return Default::default();
    }
    let host = host(lua);
    let connections = host.connections.borrow();
    let running = host.running_scripts.borrow();
    let soon: std::collections::HashSet<InstanceId> = host
        .debris
        .borrow()
        .iter()
        .map(|(d, _)| *d)
        .chain(host.tweens.borrow().list.iter().map(|t| t.instance))
        .collect();
    ids.iter()
        .copied()
        .filter(|id| {
            host.objects.get(*id).is_some()
                || connections.targets.contains_key(id)
                || connections.watched.contains_key(id)
                || connections.owners.contains_key(id)
                || running.contains(id)
                || soon.contains(id)
        })
        .collect()
}

/// Those of `ids`, instances outside the game, that something other than
/// a script's object for them may still need (see [`held`] for the rest):
/// animations, and what a script put in a service that only stands in.
pub(crate) fn held_outside(lua: &Lua, ids: &[InstanceId]) -> Vec<InstanceId> {
    let host = host(lua);
    let named: foldhash::HashSet<InstanceId> = host.animations.borrow().named().collect();
    let stand_ins = host.fast.stand_in_parents.get().then(|| stand_in_parents(lua).ok()).flatten();
    ids.iter()
        .copied()
        .filter(|id| {
            named.contains(id)
                || stand_ins
                    .as_ref()
                    .is_some_and(|t| t.raw_get::<Value>(id.to_bits().to_string()).is_ok_and(|v| !v.is_nil()))
        })
        .collect()
}

/// Every instance a VM that [`hears_nothing`](Host::hears_nothing) holds,
/// as [`held`] would find them.
pub(crate) fn holding(lua: &Lua) -> foldhash::HashSet<InstanceId> {
    let host = host(lua);
    let mut all: foldhash::HashSet<InstanceId> = host.objects.all().collect();
    all.extend(host.debris.borrow().iter().map(|(d, _)| *d));
    all.extend(host.tweens.borrow().list.iter().map(|t| t.instance));
    all
}

/// A script table holding the objects for `ids`, in order.
#[allow(unsafe_code)]
pub(crate) fn instance_list(lua: &Lua, ids: Vec<InstanceId>) -> mlua::Result<Table> {
    let Some(first) = ids.first() else { return lua.create_table() };
    let first = push_instance(lua, *first)?;
    let objects = host(lua).objects.clone();
    // SAFETY: the first argument is an instance, as `push_list` needs.
    unsafe {
        lua.exec_raw(first, |state| {
            crate::fast::push_list(state, &objects, &ids);
            mlua::ffi::lua_replace(state, 1);
            mlua::ffi::lua_settop(state, 1);
        })
    }
}

pub(crate) fn as_instance(value: &Value) -> Option<InstanceId> {
    match value {
        Value::UserData(ud) => ud.borrow::<LuaInstance>().ok().map(|i| i.0),
        _ => None,
    }
}

pub(crate) fn property_to_lua(lua: &Lua, value: PropertyValue) -> mlua::Result<Value> {
    Ok(match value {
        PropertyValue::Bool(b) => Value::Boolean(b),
        PropertyValue::Number(n) => Value::Number(n),
        PropertyValue::String(s) => Value::String(lua.create_string(&s)?),
        PropertyValue::Vec3(v) => vector_value(v),
        PropertyValue::Color3(c) => Value::UserData(lua.create_userdata(LuaColor3(c))?),
        PropertyValue::Enum(e) => enum_item(lua, e)?,
        PropertyValue::Ref(Some(id)) => Value::UserData(push_instance(lua, id)?),
        PropertyValue::Ref(None) => Value::Nil,
        PropertyValue::Vec2(v) => Value::UserData(lua.create_userdata(LuaVector2(v))?),
        PropertyValue::UDim2(u) => Value::UserData(lua.create_userdata(LuaUDim2(u))?),
        PropertyValue::UDim(u) => Value::UserData(lua.create_userdata(crate::types::LuaUDim(u))?),
    })
}

/// Converts a script value into a value for `property`, if it fits.
pub(crate) fn property_from_lua(property: Property, value: &Value) -> Option<PropertyValue> {
    if let Some(special) = crate::effects::from_lua(property, value) {
        return Some(special);
    }
    if let Some(kind) = property.enum_kind() {
        return as_enum(kind, value).map(PropertyValue::Enum);
    }
    if property.expected_kind() == "ref" {
        return match value {
            Value::Nil => Some(PropertyValue::Ref(None)),
            other => as_instance(other).map(|id| PropertyValue::Ref(Some(id))),
        };
    }
    match (property.expected_kind(), value) {
        ("string", Value::Number(_) | Value::Integer(_)) => {
            return value.to_string().ok().map(PropertyValue::String);
        }
        ("number", Value::String(s)) => {
            return s.to_str().ok()?.trim().parse().ok().map(PropertyValue::Number);
        }
        _ => {}
    }
    Some(match value {
        Value::Boolean(b) => PropertyValue::Bool(*b),
        Value::Number(n) => PropertyValue::Number(*n),
        Value::Integer(n) => PropertyValue::Number(*n as f64),
        Value::String(s) => PropertyValue::String(s.to_string_lossy()),
        Value::Vector(_) => PropertyValue::Vec3(as_vector3(value)?),
        Value::UserData(ud) => {
            if let Some(v) = as_vector2(value) {
                PropertyValue::Vec2(v)
            } else if let Some(u) = as_udim2(value) {
                PropertyValue::UDim2(u)
            } else if let Some(u) = crate::types::as_udim(value) {
                PropertyValue::UDim(u)
            } else if let Ok(c) = ud.borrow::<LuaColor3>() {
                PropertyValue::Color3(c.0)
            } else {
                // A named colour where a colour goes, such as a team's.
                PropertyValue::Color3(crate::compat::brick_colour(value)?)
            }
        }
        _ => return None,
    })
}

/// The reference platform's error for a member an instance doesn't have, naming its class
/// and where it is: `Foo is not a valid member of Part "Workspace.Crate"`.
/// Where a part's pivot is, from its centre (its PivotOffset).
fn pivot_offset(lua: &Lua, id: InstanceId) -> mlua::Result<CFrame> {
    let offset = push_instance(lua, id)?.get::<Value>("PivotOffset").ok();
    Ok(offset.as_ref().and_then(as_cframe).unwrap_or(CFrame::IDENTITY))
}

/// Instances parented to an object playlibre only stands in for (one made
/// in Lua), by instance.
fn stand_in_parents(lua: &Lua) -> mlua::Result<Table> {
    const KEY: &str = "playlibre.stand_in_parents";
    if let Ok(t) = lua.named_registry_value::<Table>(KEY) {
        return Ok(t);
    }
    let t = lua.create_table()?;
    lua.set_named_registry_value(KEY, &t)?;
    Ok(t)
}

pub(crate) fn not_a_member(lua: &Lua, id: InstanceId, key: &str) -> mlua::Error {
    let class = class_of(lua, id).map(|c| crate::lenient::api_class(lua, id, c)).unwrap_or_default();
    let host = host(lua);
    let tree = host.tree.borrow();
    let mut parts = Vec::new();
    let mut current = Some(id);
    while let Some(at) = current {
        if at == tree.root() {
            break;
        }
        parts.push(tree.name(at).unwrap_or("?").to_owned());
        current = tree.parent(at).ok().flatten();
    }
    parts.reverse();
    mlua::Error::runtime(format!("{key} is not a valid member of {class} \"{}\"", parts.join(".")))
}

/// Whether instance `id` is a `name`, a class or family name, as
/// `IsA` answers.
pub(crate) fn is_a(lua: &Lua, id: InstanceId, name: &str) -> mlua::Result<bool> {
    let class = class_of(lua, id)?;
    // The usual case first, without building the class name.
    if host(lua).tree.borrow().plain_class(id).is_some() {
        if let Some(answer) = names::is_a_family(class, name) {
            return Ok(answer);
        }
        return Ok(match names::class_from_name(name) {
            Some(other) => class.is_a(other),
            None => crate::reflection::class_is_a(names::class_name(class), name),
        });
    }
    let api_name = crate::lenient::api_class(lua, id, class);
    if api_name != names::class_name(class) {
        return Ok(name == "Instance" || crate::reflection::class_is_a(&api_name, name));
    }
    if let Some(answer) = names::is_a_family(class, name) {
        return Ok(answer);
    }
    match names::class_from_name(name) {
        Some(other) => Ok(class.is_a(other)),
        // Families playlibre doesn't name, such as PVInstance's relatives.
        None => Ok(crate::reflection::class_is_a(names::class_name(class), name)),
    }
}

/// Whether instance `id`'s class is exactly `name`, as `FindFirstChildOfClass` asks.
pub(crate) fn is_class(lua: &Lua, id: InstanceId, name: &str) -> mlua::Result<bool> {
    let class = class_of(lua, id)?;
    Ok(crate::lenient::api_class(lua, id, class) == name)
}

fn class_arg(name: &str) -> mlua::Result<ClassKind> {
    names::class_from_name(name)
        .ok_or_else(|| mlua::Error::runtime(format!("Unable to create an Instance of type \"{name}\"")))
}

fn own_property(lua: &Lua, id: InstanceId, class: ClassKind, key: &str) -> Option<Property> {
    let property = names::property_from_name(class, key)?;
    if property != Property::Padding {
        return Some(property);
    }
    let tree = host(lua).tree.borrow();
    let made = tree.extras(id).ok().and_then(|e| e.get(names::STAND_IN));
    (!names::differs(property, made)).then_some(property)
}

pub(crate) fn class_of(lua: &Lua, id: InstanceId) -> mlua::Result<ClassKind> {
    host(lua).tree.borrow().class(id).map_err(tree_err)
}

/// Fails with "not a valid member" unless `id` is a `class`.
pub(crate) fn require_class(lua: &Lua, id: InstanceId, class: ClassKind, member: &str) -> mlua::Result<()> {
    if class_of(lua, id)?.is_a(class) { Ok(()) } else { Err(not_a_member(lua, id, member)) }
}

/// The event called `key` on an instance of `class`, if it has one.
fn instance_event(class: ClassKind, id: InstanceId, key: &str) -> Option<SignalKind> {
    use names::events::*;
    Some(match key {
        TOUCHED if class.is_physical() => SignalKind::Touched(id),
        PLAYER_ADDED if class == ClassKind::Players => SignalKind::PlayerAdded,
        PLAYER_REMOVING if class == ClassKind::Players => SignalKind::PlayerRemoving,
        CHARACTER_ADDED if class == ClassKind::Player => SignalKind::CharacterAdded(id),
        DIED if class == ClassKind::Humanoid => SignalKind::Died(id),
        CHANGED => SignalKind::Changed(id),
        CHILD_ADDED => SignalKind::ChildAdded(id),
        MOUSE_BUTTON1_CLICK if class.is_button() => SignalKind::ButtonClicked(id),
        MOUSE_ENTER if class.is_gui_object() => SignalKind::MouseEnter(id),
        MOUSE_LEAVE if class.is_gui_object() => SignalKind::MouseLeave(id),
        ACTIVATED if class.is_button() => SignalKind::ButtonActivated(id),
        ACTIVATED if class == ClassKind::Tool => SignalKind::ToolActivated(id),
        DEACTIVATED if class == ClassKind::Tool => SignalKind::ToolDeactivated(id),
        EQUIPPED if class == ClassKind::Tool => SignalKind::ToolEquipped(id),
        UNEQUIPPED if class == ClassKind::Tool => SignalKind::ToolUnequipped(id),
        ATTRIBUTE_CHANGED => SignalKind::AttributeChanged(id),
        MOUSE_CLICK if class == ClassKind::ClickDetector => SignalKind::MouseClick(id),
        TRIGGERED if class == ClassKind::ProximityPrompt => SignalKind::PromptTriggered(id),
        TRIGGER_ENDED if class == ClassKind::ProximityPrompt => SignalKind::PromptTriggerEnded(id),
        ON_SERVER_EVENT if class == ClassKind::RemoteEvent => SignalKind::ServerEvent(id),
        ON_CLIENT_EVENT if class == ClassKind::RemoteEvent => SignalKind::ClientEvent(id),
        EVENT if class == ClassKind::BindableEvent => SignalKind::BindableEvent(id),
        FOCUSED if class == ClassKind::TextBox => SignalKind::TextBoxFocused(id),
        FOCUS_LOST if class == ClassKind::TextBox => SignalKind::TextBoxFocusLost(id),
        HIT if class == ClassKind::Explosion => SignalKind::ExplosionHit(id),
        names::sound::ENDED if class == ClassKind::Sound => SignalKind::SoundEnded(id),
        MOVE_TO_FINISHED if class == ClassKind::Humanoid => SignalKind::MoveToFinished(id),
        TOUCH_ENDED if class.is_physical() => SignalKind::TouchEnded(id),
        CHILD_REMOVED => SignalKind::ChildRemoved(id),
        DESCENDANT_ADDED => SignalKind::DescendantAdded(id),
        DESCENDANT_REMOVING => SignalKind::DescendantRemoving(id),
        DESTROYING => SignalKind::Destroying(id),
        ANCESTRY_CHANGED => SignalKind::AncestryChanged(id),
        HEALTH_CHANGED if class == ClassKind::Humanoid => SignalKind::HealthChanged(id),
        CHARACTER_REMOVING if class == ClassKind::Player => SignalKind::CharacterRemoving(id),
        SEATED if class == ClassKind::Humanoid => SignalKind::Seated(id),
        _ => return None,
    })
}

/// Whether instances of `class` have a `CFrame` (built from Position and Orientation).
pub(crate) fn has_cframe(class: ClassKind) -> bool {
    class.is_physical() || class == ClassKind::Camera
}

/// A part's position and orientation as one CFrame.
pub(crate) fn part_cframe(lua: &Lua, id: InstanceId) -> mlua::Result<CFrame> {
    let host = host(lua);
    let tree = host.tree.borrow();
    if let Some(cf) = server_pose(host, &tree, id) {
        return Ok(cf);
    }
    let pos = tree.get_vec3(id, Property::Position).ok_or_else(|| tree_err(TreeError::Dead(id)))?;
    let orientation = tree.get_vec3(id, Property::Orientation).unwrap_or_default();
    Ok(CFrame::new(pos, Rotation::from_orientation(orientation)))
}

pub(crate) fn note_move(host: &Host, tree: &playlibre_instance::InstanceTree, id: InstanceId) {
    if let (Some(watched), false) = host.watched.get()
        && watched == id
    {
        host.watched.set((Some(watched), true));
    }
    if host.net.borrow().role == crate::net::NetRole::Client {
        return;
    }
    match side_of(host, tree) {
        Some(Side::Client) if tree.get_bool(id, Property::Anchored) == Some(true) => {
            if let Some(cf) = tree.part_cframe(id) {
                host.server_poses.borrow_mut().entry(id).or_insert(cf);
            }
        }
        Some(Side::Server) if !host.server_poses.borrow().is_empty() => {
            host.server_poses.borrow_mut().remove(&id);
        }
        _ => {}
    }
}

pub(crate) fn server_pose(
    host: &Host,
    tree: &playlibre_instance::InstanceTree,
    id: InstanceId,
) -> Option<CFrame> {
    let mut poses = host.server_poses.try_borrow_mut().ok()?;
    let cf = *poses.get(&id)?;
    if tree.get_bool(id, Property::Anchored) != Some(true) {
        poses.remove(&id);
        return None;
    }
    (side_of(host, tree) == Some(Side::Server)).then_some(cf)
}

/// Whether a script's `Anchored` write reaches the part. A LocalScript's
/// change on a computer that is the server too stays its own: the server's
/// scripts keep reading what they had, and setting that again changes nothing.
pub(crate) fn note_anchor(
    host: &Host,
    tree: &playlibre_instance::InstanceTree,
    id: InstanceId,
    anchored: bool,
) -> bool {
    if host.net.borrow().role == crate::net::NetRole::Client {
        return true;
    }
    let Ok(mut kept) = host.server_anchors.try_borrow_mut() else { return true };
    match side_of(host, tree) {
        Some(Side::Client) => {
            let server = *kept.entry(id).or_insert(tree.get_bool(id, Property::Anchored) == Some(true));
            if server == anchored {
                kept.remove(&id);
            }
            true
        }
        Some(Side::Server) => match kept.get(&id) {
            Some(&server) if server == anchored => false,
            Some(_) => {
                kept.remove(&id);
                true
            }
            None => true,
        },
        None => true,
    }
}

pub(crate) fn server_value(
    host: &Host,
    tree: &playlibre_instance::InstanceTree,
    id: InstanceId,
    property: Property,
) -> Option<PropertyValue> {
    if property == Property::Anchored {
        let kept = host.server_anchors.try_borrow().ok()?;
        let server = *kept.get(&id)?;
        return (side_of(host, tree) == Some(Side::Server)).then_some(PropertyValue::Bool(server));
    }
    if !matches!(property, Property::Position | Property::Orientation)
        || host.server_poses.try_borrow().ok()?.is_empty()
    {
        return None;
    }
    let cf = server_pose(host, tree, id)?;
    match property {
        Property::Position => Some(PropertyValue::Vec3(cf.pos)),
        _ => Some(PropertyValue::Vec3(cf.rot.to_orientation())),
    }
}

pub(crate) fn set_part_cframe(lua: &Lua, id: InstanceId, cf: CFrame) -> mlua::Result<()> {
    let host = host(lua);
    note_move(host, &host.tree.borrow(), id);
    let mut tree = host.tree.borrow_mut();
    if tree.class(id) == Ok(ClassKind::Camera) && tree.parent(id).ok().flatten() == Some(tree.workspace()) {
        host.camera_set.set(true);
    }
    tree.set_pose(id, cf.pos, cf.rot.to_orientation()).map_err(tree_err)
}

/// The part a model pivots around: its root part if it has one, else its first part.
pub(crate) fn model_pivot_part(lua: &Lua, model: InstanceId) -> mlua::Result<Option<InstanceId>> {
    let host = host(lua);
    let tree = host.tree.borrow();
    if let Some(primary) = tree.get_ref(model, Property::PrimaryPart)
        && tree.is_descendant_of(primary, model).unwrap_or(false)
    {
        return Ok(Some(primary));
    }
    let parts = parts_in(&tree, model);
    let root = parts.iter().copied().find(|p| tree.name(*p) == Ok(names::character::ROOT_PART));
    let part = root.or_else(|| parts.first().copied());
    done_with_parts(parts);
    Ok(part)
}

thread_local! {
    static PARTS: std::cell::Cell<Vec<InstanceId>> = const { std::cell::Cell::new(Vec::new()) };
}

/// The parts in `model`, in a list kept between calls: hand it back with [`done_with_parts`].
fn parts_in(tree: &playlibre_instance::InstanceTree, model: InstanceId) -> Vec<InstanceId> {
    let mut parts = PARTS.take();
    tree.descendants_of_class_into(model, ClassKind::Part, &mut parts);
    parts
}

fn done_with_parts(parts: Vec<InstanceId>) {
    PARTS.set(parts);
}

/// A model's own pivot, once set or once its first part went in.
pub(crate) fn stored_pivot(tree: &playlibre_instance::InstanceTree, model: InstanceId) -> Option<CFrame> {
    let Ok(Some(PropertyValue::Vec3(pos))) = tree.get_extra(model, names::PIVOT_POSITION) else {
        return None;
    };
    let turn = match tree.get_extra(model, names::PIVOT_ORIENTATION) {
        Ok(Some(PropertyValue::Vec3(v))) => v,
        _ => Vec3::ZERO,
    };
    Some(CFrame::new(pos, Rotation::from_orientation(turn)))
}

pub(crate) fn store_pivot(tree: &mut playlibre_instance::InstanceTree, model: InstanceId, cf: CFrame) {
    let _ = tree.set_extra(model, names::PIVOT_POSITION, Some(PropertyValue::Vec3(cf.pos)));
    let _ =
        tree.set_extra(model, names::PIVOT_ORIENTATION, Some(PropertyValue::Vec3(cf.rot.to_orientation())));
}

/// Where a model pivots: its primary part, its own pivot, else its root or first part.
pub(crate) fn model_pivot(lua: &Lua, model: InstanceId) -> mlua::Result<Option<CFrame>> {
    let (primary, stored) = {
        let host = host(lua);
        let tree = host.tree.borrow();
        let primary = tree
            .get_ref(model, Property::PrimaryPart)
            .filter(|p| tree.is_descendant_of(*p, model).unwrap_or(false));
        (primary, stored_pivot(&tree, model))
    };
    if let Some(part) = primary {
        return Ok(Some(part_cframe(lua, part)? * pivot_offset(lua, part)?));
    }
    if stored.is_some() {
        return Ok(stored);
    }
    model_pivot_part(lua, model)?.map(|part| part_cframe(lua, part)).transpose()
}

fn set_parent(lua: &Lua, id: InstanceId, parent: Option<InstanceId>) -> mlua::Result<()> {
    let mut tree = host(lua).tree.borrow_mut();
    note_server_camera(host(lua), &mut tree, id, parent);
    tree.set_parent(id, parent).map_err(|err| {
        let name = |i: Option<InstanceId>| i.and_then(|i| tree.name(i).ok()).unwrap_or("NULL");
        match err {
            TreeError::ParentLocked(_) => mlua::Error::runtime(format!(
                "The Parent property of {} is locked, current parent: {}, new parent {}",
                name(Some(id)),
                name(tree.parent(id).ok().flatten()),
                name(parent)
            )),
            TreeError::WouldCycle { .. } if parent == Some(id) => {
                mlua::Error::runtime(format!("Attempt to set {} as its own parent", name(Some(id))))
            }
            TreeError::WouldCycle { .. } => mlua::Error::runtime(format!(
                "Attempt to set parent of {} to {} would result in circular reference",
                name(Some(id)),
                name(parent)
            )),
            err => tree_err(err),
        }
    })
}

pub(crate) fn note_server_camera(
    host: &Host,
    tree: &mut playlibre_instance::InstanceTree,
    id: InstanceId,
    parent: Option<InstanceId>,
) {
    let in_camera = parent.is_some_and(|p| {
        tree.class(p) == Ok(ClassKind::Camera) && tree.parent(p).ok().flatten() == Some(tree.workspace())
    });
    let server = in_camera
        && host.net.borrow().role != crate::net::NetRole::Client
        && side_of(host, tree) == Some(Side::Server);
    let marked = tree.extra_bool(id, playlibre_instance::SERVER_CAMERA) == Some(true);
    if server != marked {
        let _ = tree.set_extra(
            id,
            playlibre_instance::SERVER_CAMERA,
            server.then_some(PropertyValue::Bool(true)),
        );
    }
}

/// A model's pivot starts where the first part put in it is.
fn note_first_part(lua: &Lua, child: InstanceId, parent: Option<InstanceId>) -> mlua::Result<()> {
    let Some(model) = parent else { return Ok(()) };
    let fresh = {
        let host = host(lua);
        let tree = host.tree.borrow();
        tree.class(model) == Ok(ClassKind::Model)
            && tree.class(child).is_ok_and(|c| c.is_physical())
            && tree.parent(child).ok().flatten() != Some(model)
            && stored_pivot(&tree, model).is_none()
            && tree.get_ref(model, Property::PrimaryPart).is_none()
            && !tree
                .descendants(model)
                .unwrap_or_default()
                .iter()
                .any(|d| tree.class(*d).is_ok_and(|c| c.is_physical()))
    };
    if fresh {
        let cf = part_cframe(lua, child)?;
        store_pivot(&mut host(lua).tree.borrow_mut(), model, cf);
    }
    Ok(())
}

impl UserData for LuaInstance {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        fields.add_meta_field(MetaMethod::Type, names::INSTANCE_TYPE_NAME);
    }

    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        use names::instance::*;

        methods.add_method(FIND_FIRST_CHILD, |lua, this, (name, recursive): (String, Option<bool>)| {
            let found = {
                let host = host(lua);
                let tree = host.tree.borrow();
                match tree.find_first_child(this.0, &name).map_err(tree_err)? {
                    Some(id) => Some(id),
                    None if recursive == Some(true) => tree
                        .descendants(this.0)
                        .map_err(tree_err)?
                        .into_iter()
                        .find(|d| tree.name(*d) == Ok(name.as_str())),
                    None => None,
                }
            };
            found.map(|id| push_instance(lua, id)).transpose()
        });
        methods.add_method(FIND_FIRST_CHILD_OF_CLASS, |lua, this, class: String| {
            let children = host(lua).tree.borrow().children(this.0).map_err(tree_err)?.to_vec();
            for child in children {
                if is_class(lua, child, &class)? {
                    return push_instance(lua, child).map(Some);
                }
            }
            Ok(None)
        });
        methods.add_method(GET_CHILDREN, |lua, this, ()| {
            let children = host(lua).tree.borrow().children(this.0).map_err(tree_err)?.to_vec();
            instance_list(lua, children)
        });
        methods.add_method(GET_DESCENDANTS, |lua, this, ()| {
            let all = {
                let host = host(lua);
                let tree = host.tree.borrow();
                // The workspace's list is kept by the tree between changes.
                if this.0 == tree.workspace() {
                    tree.workspace_descendants()
                } else {
                    tree.descendants(this.0).map_err(tree_err)?
                }
            };
            instance_list(lua, all)
        });
        methods.add_method(IS_A, |lua, this, name: String| is_a(lua, this.0, &name));
        methods.add_method(IS_DESCENDANT_OF, |lua, this, other: Value| {
            if other.is_nil() {
                return Ok(true);
            }
            let other = as_instance(&other)
                .ok_or_else(|| mlua::Error::runtime("IsDescendantOf expects an Instance"))?;
            host(lua).tree.borrow().is_descendant_of(this.0, other).map_err(tree_err)
        });
        methods.add_method(GET_FULL_NAME, |lua, this, ()| {
            let host = host(lua);
            let tree = host.tree.borrow();
            let mut parts = Vec::new();
            let mut current = Some(this.0);
            while let Some(id) = current {
                // The root is not part of a full name.
                if id == tree.root() {
                    break;
                }
                parts.push(tree.name(id).map_err(tree_err)?.to_owned());
                current = tree.parent(id).map_err(tree_err)?;
            }
            parts.reverse();
            Ok(parts.join("."))
        });
        methods.add_method(DESTROY, |lua, this, ()| {
            crate::sound::play_on_remove(lua, this.0);
            host(lua).tree.borrow_mut().destroy(this.0).map_err(tree_err)
        });
        methods.add_method(CLONE, |lua, this, ()| {
            let host = host(lua);
            let mut tree = host.tree.borrow_mut();
            if !tree.archivable(this.0) {
                return Ok(None);
            }
            if tree.held() >= playlibre_instance::MOST_INSTANCES {
                return Err(tree_err(TreeError::TooMany));
            }
            let copy = tree.clone_subtree(this.0).map_err(tree_err)?;
            drop(tree);
            push_instance(lua, copy).map(Some)
        });
        methods.add_method(GET_SERVICE, |lua, this, name: String| {
            require_class(lua, this.0, ClassKind::DataModel, GET_SERVICE)?;
            if name == names::services::RUN_SERVICE {
                return Ok(Value::UserData(lua.create_userdata(RunService)?));
            }
            if name == names::services::TWEEN_SERVICE {
                return Ok(Value::UserData(lua.create_userdata(TweenService)?));
            }
            if let Some(service) = crate::services::get_service(lua, &name)? {
                return Ok(service);
            }
            if let Some(service) = crate::encoding::get_service(lua, &name)? {
                return Ok(service);
            }
            if let Some(service) = crate::calls::get_service(lua, &name)? {
                return Ok(service);
            }
            if let Some(service) = crate::pathfinding::get_service(lua, &name)? {
                return Ok(service);
            }
            if let Some(service) = crate::compat::get_service(lua, &name)? {
                return Ok(service);
            }
            if let Some(service) = crate::lenient::service(lua, &name)? {
                return Ok(service);
            }
            let service = names::class_from_name(names::service_alias(&name))
                .and_then(|c| host(lua).tree.borrow().service(c));
            match service {
                Some(id) => Ok(Value::UserData(push_instance(lua, id)?)),
                None => Err(mlua::Error::runtime(format!("'{name}' is not a valid Service name"))),
            }
        });
        methods.add_method(names::methods::GET_PLAYERS, |lua, this, ()| {
            let class = class_of(lua, this.0)?;
            if class != ClassKind::Players && class != ClassKind::Team {
                return Err(not_a_member(lua, this.0, names::methods::GET_PLAYERS));
            }
            let players: Vec<InstanceId> = {
                let host = host(lua);
                let tree = host.tree.borrow();
                let Some(service) = tree.service(ClassKind::Players) else { return Ok(Vec::new()) };
                let children = tree.children(service).map_err(tree_err)?;
                children
                    .iter()
                    .copied()
                    .filter(|c| tree.class(*c) == Ok(ClassKind::Player))
                    // On a team: only the players on it.
                    .filter(|c| {
                        class == ClassKind::Players || tree.get_ref(*c, Property::Team) == Some(this.0)
                    })
                    .collect()
            };
            players.into_iter().map(|id| push_instance(lua, id)).collect::<mlua::Result<Vec<_>>>()
        });
        methods.add_method(names::methods::GET_PLAYER_FROM_CHARACTER, |lua, this, model: Value| {
            require_class(lua, this.0, ClassKind::Players, names::methods::GET_PLAYER_FROM_CHARACTER)?;
            let Some(model) = as_instance(&model) else { return Ok(None) };
            let found = {
                let host = host(lua);
                let tree = host.tree.borrow();
                let children = tree.children(this.0).map_err(tree_err)?;
                children.iter().copied().find(|p| tree.get_ref(*p, Property::Character) == Some(model))
            };
            found.map(|id| push_instance(lua, id)).transpose()
        });
        methods.add_method(names::methods::GET_PROPERTY_CHANGED_SIGNAL, |lua, this, name: String| {
            let class = class_of(lua, this.0)?;
            let turns = class.has_property(Property::Orientation);
            let signal = match name.as_str() {
                "CFrame" if turns => Some(SignalKind::CFrameChanged(this.0)),
                "Rotation" if turns => Some(SignalKind::PropertyChanged(this.0, Property::Orientation)),
                _ => names::property_from_name(class, &name)
                    .map(|property| SignalKind::PropertyChanged(this.0, property)),
            };
            if let Some(signal) = signal {
                return Ok(Value::UserData(lua.create_userdata(Signal(signal))?));
            }
            // Members kept beyond the saved properties (CurrentCamera,
            // ViewportSize, AbsoluteSize, values the class database knows):
            // an event that fires when a script or playlibre changes them.
            let api_name = crate::lenient::api_class(lua, this.0, class);
            let known = crate::reflection::has_property(&api_name, &name)
                || push_instance(lua, this.0)?.get::<Value>(name.as_str()).is_ok();
            if !known {
                return Err(not_a_member(lua, this.0, &name));
            }
            crate::lenient::changed_signal(lua, this.0, &name)
        });
        methods.add_method(names::methods::CLEAR_ALL_CHILDREN, |lua, this, ()| {
            let host = host(lua);
            let children = host.tree.borrow().children(this.0).map_err(tree_err)?.to_vec();
            for child in children {
                crate::sound::play_on_remove(lua, child);
                let _ = host.tree.borrow_mut().destroy(child);
            }
            Ok(())
        });
        methods.add_method(names::methods::FIND_FIRST_ANCESTOR, |lua, this, name: String| {
            let found = {
                let host = host(lua);
                let tree = host.tree.borrow();
                let mut current = tree.parent(this.0).map_err(tree_err)?;
                while let Some(id) = current {
                    if tree.name(id) == Ok(name.as_str()) {
                        break;
                    }
                    current = tree.parent(id).map_err(tree_err)?;
                }
                current
            };
            found.map(|id| push_instance(lua, id)).transpose()
        });
        methods.add_method(names::methods::FIND_FIRST_DESCENDANT, |lua, this, name: String| {
            let found = {
                let host = host(lua);
                let tree = host.tree.borrow();
                tree.descendants(this.0)
                    .map_err(tree_err)?
                    .into_iter()
                    .find(|d| tree.name(*d) == Ok(name.as_str()))
            };
            found.map(|id| push_instance(lua, id)).transpose()
        });
        methods.add_method(names::methods::GET_PIVOT, |lua, this, ()| {
            if class_of(lua, this.0)?.is_physical() {
                return Ok(LuaCFrame(part_cframe(lua, this.0)? * pivot_offset(lua, this.0)?));
            }
            require_class(lua, this.0, ClassKind::Model, names::methods::GET_PIVOT)?;
            Ok(LuaCFrame(model_pivot(lua, this.0)?.unwrap_or(CFrame::IDENTITY)))
        });
        methods.add_method(names::methods::PIVOT_TO, |lua, this, target: Value| {
            let target =
                as_cframe(&target).ok_or_else(|| mlua::Error::runtime("PivotTo expects a CFrame"))?;
            if class_of(lua, this.0)?.is_physical() {
                return set_part_cframe(lua, this.0, target * pivot_offset(lua, this.0)?.inverse());
            }
            require_class(lua, this.0, ClassKind::Model, names::methods::PIVOT_TO)?;
            let pivot = model_pivot(lua, this.0)?;
            store_pivot(&mut host(lua).tree.borrow_mut(), this.0, target);
            let Some(pivot) = pivot else { return Ok(()) };
            // Move every part by the same rigid motion that takes the pivot to the target.
            let delta = target * pivot.inverse();
            let host = host(lua);
            let parts = parts_in(&host.tree.borrow(), this.0);
            let mut tree = host.tree.borrow_mut();
            let moved = parts.iter().try_for_each(|&part| {
                let (pos, turn) = tree.pose(part).ok_or_else(|| tree_err(TreeError::Dead(part)))?;
                let cf = delta * CFrame::new(pos, Rotation::from_orientation(turn));
                note_move(host, &tree, part);
                tree.set_pose(part, cf.pos, cf.rot.to_orientation()).map_err(tree_err)
            });
            done_with_parts(parts);
            moved
        });
        crate::services::add_instance_methods(methods);
        crate::items::add_instance_methods(methods);
        crate::world::add_instance_methods(methods);
        crate::compat::add_instance_methods(methods);
        crate::calls::add_instance_methods(methods);
        crate::effects::add_instance_methods(methods);
        crate::terrain::add_instance_methods(methods);
        methods.add_method(names::methods::TAKE_DAMAGE, |lua, this, amount: f64| {
            require_class(lua, this.0, ClassKind::Humanoid, names::methods::TAKE_DAMAGE)?;
            let host = host(lua);
            let mut tree = host.tree.borrow_mut();
            // A force field on the character takes the hit instead.
            let model = tree.parent(this.0).ok().flatten();
            if model.is_some_and(|m| {
                tree.find_first_child_of_class(m, ClassKind::ForceField).ok().flatten().is_some()
            }) {
                return Ok(());
            }
            let health = tree.get_number(this.0, Property::Health).unwrap_or(0.0);
            let health = (health - amount.max(0.0)).max(0.0);
            tree.set(this.0, Property::Health, PropertyValue::Number(health)).map_err(tree_err)
        });

        methods.add_meta_method(MetaMethod::Index, |lua, this, key: mlua::LuaString| {
            let id = this.0;
            let key = key.to_str()?;
            let key: &str = &key;
            // The most read member of all, answered first.
            if key == "Name" {
                let host = host(lua);
                let tree = host.tree.borrow();
                return Ok(Value::String(lua.create_string(tree.name(id).map_err(tree_err)?)?));
            }
            if key == CLASS_NAME {
                let class = host(lua).tree.borrow().class(id).map_err(tree_err)?;
                let name = crate::lenient::api_class(lua, id, class);
                return Ok(Value::String(lua.create_string(&*name)?));
            }
            if key == PARENT {
                let parent = host(lua).tree.borrow().parent(id).map_err(tree_err)?;
                return match parent {
                    Some(p) => Ok(Value::UserData(push_instance(lua, p)?)),
                    None if !host(lua).fast.stand_in_parents.get() => Ok(Value::Nil),
                    None => stand_in_parents(lua)?.raw_get(id.to_bits().to_string()),
                };
            }
            if key == WAIT_FOR_CHILD {
                return lua.named_registry_value::<Value>(WAIT_FOR_CHILD_FN);
            }
            let class = class_of(lua, id)?;
            if key == names::PART_CFRAME && has_cframe(class) {
                return Ok(Value::UserData(lua.create_userdata(LuaCFrame(part_cframe(lua, id)?))?));
            }
            if let Some(value) = crate::world::index(lua, id, class, key)? {
                return Ok(value);
            }
            if let Some(value) = crate::compat::index(lua, id, class, key)? {
                return Ok(value);
            }
            if let Some(value) = crate::calls::index(lua, id, class, key)? {
                return Ok(value);
            }
            if let Some(value) = crate::sound::index(lua, class, key)? {
                return Ok(value);
            }
            if let Some(value) = crate::animation::index(lua, id, class, key)? {
                return Ok(value);
            }
            if key == names::methods::LOCAL_PLAYER && class == ClassKind::Players {
                return match crate::services::local_player(lua) {
                    Some(p) => Ok(Value::UserData(push_instance(lua, p)?)),
                    None => Ok(Value::Nil),
                };
            }
            if let Some(signal) = instance_event(class, id, key) {
                return Ok(Value::UserData(lua.create_userdata(Signal(signal))?));
            }
            if let Some(property) = own_property(lua, id, class, key) {
                // A game's scripts can't read code, as on the reference
                // platform: a careless RemoteFunction that hands back
                // `thing.Source` would give any player the server's code.
                if property == Property::Source {
                    return Err(mlua::Error::runtime(format!(
                        "{} can't be read by a game's scripts",
                        names::property_name(property)
                    )));
                }
                let value = {
                    let tree = host(lua).tree.borrow();
                    match server_value(host(lua), &tree, id, property) {
                        Some(value) => Ok(value),
                        None => tree.get(id, property),
                    }
                };
                match value {
                    Ok(value) => {
                        if class != ClassKind::Other
                            && property != Property::TeamColor
                            && !crate::effects::is_range(property)
                        {
                            host(lua).fast.note_read(class, key, property);
                        }
                        if let Some(special) = crate::effects::to_lua(lua, property, &value)? {
                            return Ok(special);
                        }
                        // Team colours are named colours.
                        if property == Property::TeamColor
                            && let PropertyValue::Color3(c) = value
                        {
                            return crate::compat::brick_for(lua, c);
                        }
                        return property_to_lua(lua, value);
                    }
                    Err(TreeError::NoSuchProperty { .. }) => {} // fall through to children
                    Err(err) => return Err(tree_err(err)),
                }
            }
            // `instance.ChildName` finds a child by name.
            let child = host(lua).tree.borrow().find_first_child(id, key).map_err(tree_err)?;
            if let Some(child) = child {
                host(lua).fast.note_child(class, key);
                return Ok(Value::UserData(push_instance(lua, child)?));
            }
            match crate::lenient::index(lua, id, class, push_instance(lua, id)?, key)? {
                Some(value) => Ok(value),
                None => Err(not_a_member(lua, id, key)),
            }
        });

        methods.add_meta_method(MetaMethod::NewIndex, |lua, this, (key, value): (mlua::LuaString, Value)| {
            let id = this.0;
            let key = key.to_str()?;
            let key: &str = &key;
            if key == CLASS_NAME {
                return Err(mlua::Error::runtime(
                    "Unable to assign property ClassName. Property is read only",
                ));
            }
            if key == PARENT {
                let parent = match &value {
                    Value::Nil => None,
                    // A service or settings object playlibre only stands in
                    // for: the instance goes out of the tree, but reads
                    // back as being in it.
                    Value::Table(_) => {
                        host(lua).fast.stand_in_parents.set(true);
                        set_parent(lua, id, None)?;
                        return stand_in_parents(lua)?.raw_set(id.to_bits().to_string(), value);
                    }
                    other => Some(
                        as_instance(other)
                            .ok_or_else(|| mlua::Error::runtime("Parent must be an Instance or nil"))?,
                    ),
                };
                if host(lua).fast.stand_in_parents.get() {
                    stand_in_parents(lua)?.raw_set(id.to_bits().to_string(), Value::Nil)?;
                }
                note_first_part(lua, id, parent)?;
                return set_parent(lua, id, parent);
            }
            let class = class_of(lua, id)?;
            if key == names::PART_CFRAME && has_cframe(class) {
                let cf = as_cframe(&value).ok_or_else(|| mlua::Error::runtime("CFrame expects a CFrame"))?;
                return set_part_cframe(lua, id, cf);
            }
            if crate::world::new_index(lua, id, class, key, &value)? {
                return Ok(());
            }
            if crate::compat::new_index(lua, id, class, key, &value)? {
                return Ok(());
            }
            if crate::calls::new_index(lua, id, class, key, &value)? {
                return Ok(());
            }
            let Some(property) = own_property(lua, id, class, key) else {
                let set =
                    |value| crate::lenient::new_index(lua, id, class, push_instance(lua, id)?, key, value);
                let known = match key {
                    "Value" if is_value_object(class) => set_kept_value(lua, id, || set(value))?,
                    _ => set(value)?,
                };
                if known {
                    return Ok(());
                }
                return Err(not_a_member(lua, id, key));
            };
            // A UITableLayout, drawn as a list, is given its padding both ways.
            let value = match crate::types::as_udim2(&value) {
                Some(both)
                    if property == Property::Padding
                        && matches!(host(lua).tree.borrow().get_extra(id, names::STAND_IN),
                            Ok(Some(PropertyValue::String(c))) if c == "UITableLayout") =>
                {
                    let down = playlibre_instance::UDim::new(both.y_scale, both.y_offset);
                    Value::UserData(lua.create_userdata(crate::types::LuaUDim(down))?)
                }
                _ => value,
            };
            let value = property_from_lua(property, &value).ok_or_else(|| {
                mlua::Error::runtime(format!(
                    "Unable to assign property {key}. {} expected, got {}",
                    names::value_kind_name(property.expected_kind()),
                    value.type_name()
                ))
            })?;
            let primary = match (&value, class) {
                (PropertyValue::Ref(Some(part)), ClassKind::Model) if property == Property::PrimaryPart => {
                    Some(*part)
                }
                _ => None,
            };
            let plain = primary.is_none()
                && property != Property::PrimaryPart
                && !(is_value_object(class) && names::property_name(property) == "Value")
                && !(class == ClassKind::Humanoid
                    && matches!(property, Property::Health | Property::MaxHealth))
                && !(property == Property::Disabled && is_script_class(class))
                && !crate::effects::is_gradient_end(class, key)
                && !crate::effects::is_range(property)
                && (property.enum_kind().is_some()
                    || matches!(
                        property.expected_kind(),
                        "number" | "bool" | "Vec3" | "string" | "Color3" | "UDim2" | "Vec2"
                    ));
            set_heard_now(lua, id, class, property, value)?;
            if plain {
                host(lua).fast.note_write(class, key, property);
            }
            if let Some(part) = primary.filter(|p| class_of(lua, *p).is_ok_and(|c| c.is_physical())) {
                let cf = part_cframe(lua, part)?;
                store_pivot(&mut host(lua).tree.borrow_mut(), id, cf);
            }
            crate::world::after_set(lua, id, class, property)?;
            if property == Property::Disabled && is_script_class(class) {
                script_toggled(lua, id);
            }
            Ok(())
        });

        methods.add_meta_function(MetaMethod::Eq, |_, (a, b): (Value, Value)| {
            Ok(matches!((as_instance(&a), as_instance(&b)), (Some(a), Some(b)) if a == b))
        });
        methods.add_meta_method(MetaMethod::ToString, |lua, this, ()| {
            Ok(host(lua).tree.borrow().name(this.0).map_err(tree_err)?.to_owned())
        });
    }
}

// ---------------------------------------------------------------------------
// Services and signals
// ---------------------------------------------------------------------------

struct RunService;

impl UserData for RunService {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        fields.add_meta_field(mlua::MetaMethod::Type, crate::names::INSTANCE_TYPE_NAME);
        fields.add_field_method_get(names::services::HEARTBEAT, |_, _| Ok(Signal(SignalKind::Heartbeat)));
        fields.add_field_method_get(names::services::STEPPED, |_, _| Ok(Signal(SignalKind::Stepped)));
        fields.add_field_method_get(names::services::RENDER_STEPPED, |_, _| {
            Ok(Signal(SignalKind::RenderStepped))
        });
        fields.add_field_method_get(names::services::PRE_ANIMATION, |_, _| {
            Ok(Signal(SignalKind::PreAnimation))
        });
        fields.add_field_method_get(names::services::PRE_SIMULATION, |_, _| {
            Ok(Signal(SignalKind::PreSimulation))
        });
        fields.add_field_method_get(names::services::POST_SIMULATION, |_, _| {
            Ok(Signal(SignalKind::PostSimulation))
        });
        fields.add_field_method_get(names::services::PRE_RENDER, |_, _| Ok(Signal(SignalKind::PreRender)));
    }

    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        use crate::net::NetRole;
        use names::services::*;
        methods.add_method(IS_CLIENT, |lua, _, ()| {
            Ok(crate::net::role(lua) != NetRole::Server && running_side(lua) != Some(Side::Server))
        });
        methods.add_method(IS_SERVER, |lua, _, ()| {
            Ok(crate::net::role(lua) != NetRole::Client && running_side(lua) != Some(Side::Client))
        });
        methods.add_method(IS_STUDIO, |_, _, ()| Ok(false));
        crate::lenient::add_service_members(methods, names::services::RUN_SERVICE);
    }
}

// ---------------------------------------------------------------------------
// Tweens
// ---------------------------------------------------------------------------

/// How a tween plays: from `TweenInfo.new`.
#[derive(Debug, Clone, Copy, PartialEq)]
struct LuaTweenInfo {
    time: f64,
    style: EasingStyle,
    direction: EasingDirection,
    /// Extra plays after the first; negative repeats forever.
    repeat_count: i64,
    reverses: bool,
    delay: f64,
}

impl UserData for LuaTweenInfo {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        use names::tween::*;
        fields.add_field_method_get(TIME, |_, this| Ok(this.time));
        fields.add_field_method_get(EASING_STYLE, |lua, this| {
            enum_item(lua, EnumValue::EasingStyle(this.style))
        });
        fields.add_field_method_get(EASING_DIRECTION, |lua, this| {
            enum_item(lua, EnumValue::EasingDirection(this.direction))
        });
        fields.add_field_method_get(REPEAT_COUNT, |_, this| Ok(this.repeat_count));
        fields.add_field_method_get(REVERSES, |_, this| Ok(this.reverses));
        fields.add_field_method_get(DELAY_TIME, |_, this| Ok(this.delay));
        fields.add_meta_field(MetaMethod::Type, INFO_TYPE_NAME);
    }
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_meta_function(MetaMethod::Eq, |_, (a, b): (Value, Value)| {
            Ok(crate::effects::same::<LuaTweenInfo>(&a, &b))
        });
    }
}

/// time, style, direction, repeat count, reverses, delay.
type TweenInfoArgs = (Option<f64>, Option<Value>, Option<Value>, Option<i64>, Option<bool>, Option<f64>);

fn install_tween_info(lua: &Lua) -> mlua::Result<()> {
    let lib = lua.create_table()?;
    lib.set(
        constructors::NEW,
        lua.create_function(|_, (time, style, direction, repeat_count, reverses, delay): TweenInfoArgs| {
            let style = match style.as_ref().map(|v| as_enum(EnumKind::EasingStyle, v)) {
                None => EasingStyle::Quad,
                Some(Some(EnumValue::EasingStyle(s))) => s,
                Some(_) => return Err(mlua::Error::runtime("TweenInfo.new expects an EasingStyle")),
            };
            let direction = match direction.as_ref().map(|v| as_enum(EnumKind::EasingDirection, v)) {
                None => EasingDirection::Out,
                Some(Some(EnumValue::EasingDirection(d))) => d,
                Some(_) => return Err(mlua::Error::runtime("TweenInfo.new expects an EasingDirection")),
            };
            Ok(LuaTweenInfo {
                time: time.unwrap_or(1.0).max(0.0),
                style,
                direction,
                repeat_count: repeat_count.unwrap_or(0),
                reverses: reverses.unwrap_or(false),
                delay: delay.unwrap_or(0.0).max(0.0),
            })
        })?,
    )?;
    lua.globals().set(globals::TWEEN_INFO, lib)
}

/// A value a tween can move between.
#[derive(Debug, Clone, Copy)]
enum TweenValue {
    Number(f64),
    Vec3(Vec3),
    Color(Color3),
    Vec2(Vec2),
    UDim2(UDim2),
    UDim(playlibre_instance::UDim),
    CFrame(CFrame),
    /// Jumps to the goal when the tween reaches its end.
    Bool(bool),
}

impl TweenValue {
    fn from_property(value: &PropertyValue) -> Option<TweenValue> {
        Some(match value {
            PropertyValue::Number(n) => TweenValue::Number(*n),
            PropertyValue::Vec3(v) => TweenValue::Vec3(*v),
            PropertyValue::Color3(c) => TweenValue::Color(*c),
            PropertyValue::Vec2(v) => TweenValue::Vec2(*v),
            PropertyValue::UDim2(u) => TweenValue::UDim2(*u),
            PropertyValue::UDim(u) => TweenValue::UDim(*u),
            PropertyValue::Bool(b) => TweenValue::Bool(*b),
            _ => return None,
        })
    }

    fn lerp(self, to: TweenValue, t: f32) -> TweenValue {
        match (self, to) {
            (TweenValue::Number(a), TweenValue::Number(b)) => TweenValue::Number(a + (b - a) * t as f64),
            (TweenValue::Vec3(a), TweenValue::Vec3(b)) => TweenValue::Vec3(a.lerp(b, t)),
            (TweenValue::Color(a), TweenValue::Color(b)) => TweenValue::Color(a.lerp(b, t)),
            (TweenValue::Vec2(a), TweenValue::Vec2(b)) => {
                TweenValue::Vec2(Vec2::new(a.x + (b.x - a.x) * t, a.y + (b.y - a.y) * t))
            }
            (TweenValue::UDim2(a), TweenValue::UDim2(b)) => TweenValue::UDim2(a.lerp(b, t)),
            (TweenValue::UDim(a), TweenValue::UDim(b)) => TweenValue::UDim(a.lerp(b, t)),
            (TweenValue::CFrame(a), TweenValue::CFrame(b)) => TweenValue::CFrame(a.lerp(b, t)),
            (TweenValue::Bool(a), TweenValue::Bool(b)) => TweenValue::Bool(if t >= 1.0 { b } else { a }),
            (_, to) => to,
        }
    }
}

/// What a tween goal changes: a property, or a part's CFrame.
#[derive(Debug, Clone, Copy, PartialEq)]
enum TweenTarget {
    Property(Property),
    PartCFrame,
    /// A member playlibre keeps by name (such as a frame's Rotation), read
    /// and set the way a script would.
    Named(&'static str),
}

/// A member name kept for as long as the game runs, so tween targets stay
/// small. The same name is kept once.
fn member_name(name: &str) -> &'static str {
    thread_local! {
        static NAMES: RefCell<std::collections::HashSet<&'static str>> = RefCell::default();
    }
    NAMES.with(|names| {
        let mut names = names.borrow_mut();
        if let Some(n) = names.get(name) {
            return *n;
        }
        let leaked: &'static str = Box::leak(name.to_owned().into_boxed_str());
        names.insert(leaked);
        leaked
    })
}

impl TweenValue {
    fn from_lua(value: &Value) -> Option<TweenValue> {
        Some(match value {
            Value::Integer(n) => TweenValue::Number(*n as f64),
            Value::Number(n) => TweenValue::Number(*n),
            Value::Boolean(b) => TweenValue::Bool(*b),
            Value::Vector(_) => TweenValue::Vec3(as_vector3(value)?),
            Value::UserData(ud) => {
                if let Ok(c) = ud.borrow::<LuaColor3>() {
                    TweenValue::Color(c.0)
                } else if let Ok(c) = ud.borrow::<LuaCFrame>() {
                    TweenValue::CFrame(c.0)
                } else if let Some(v) = as_vector2(value) {
                    TweenValue::Vec2(v)
                } else if let Some(u) = as_udim2(value) {
                    TweenValue::UDim2(u)
                } else {
                    TweenValue::UDim(crate::types::as_udim(value)?)
                }
            }
            _ => return None,
        })
    }

    fn to_lua(self, lua: &Lua) -> mlua::Result<Value> {
        Ok(match self {
            TweenValue::Number(n) => Value::Number(n),
            TweenValue::Vec3(v) => vector_value(v),
            TweenValue::Color(c) => Value::UserData(lua.create_userdata(LuaColor3(c))?),
            TweenValue::CFrame(c) => Value::UserData(lua.create_userdata(LuaCFrame(c))?),
            TweenValue::Vec2(v) => Value::UserData(lua.create_userdata(LuaVector2(v))?),
            TweenValue::UDim2(u) => Value::UserData(lua.create_userdata(LuaUDim2(u))?),
            TweenValue::UDim(u) => Value::UserData(lua.create_userdata(crate::types::LuaUDim(u))?),
            TweenValue::Bool(b) => Value::Boolean(b),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum TweenPhase {
    Idle,
    Playing,
    Paused,
    Done,
    /// Stopped with Cancel.
    Cancelled,
}

/// `Enum.PlaybackState[name]`, from the enumerations the lenient layer adds.
fn playback_state(lua: &Lua, name: &'static str) -> mlua::Result<Value> {
    if let Some(state) = host(lua).playback_states.borrow().get(name) {
        return Ok(state.clone());
    }
    let lookup: Function = lua
        .load("local name = ... return Enum.PlaybackState[name]")
        .set_name("=playback_state")
        .into_function()?;
    let state: Value = lookup.call(name)?;
    host(lua).playback_states.borrow_mut().insert(name, state.clone());
    Ok(state)
}

#[derive(Default)]
struct Tweens {
    list: Vec<TweenState>,
    on: foldhash::HashMap<InstanceId, Vec<u64>>,
}

impl Tweens {
    fn add(&mut self, tween: TweenState) {
        self.on.entry(tween.instance).or_default().push(tween.id);
        self.list.push(tween);
    }

    fn get_mut(&mut self, id: u64) -> Option<&mut TweenState> {
        let at = self.list.binary_search_by_key(&id, |t| t.id).ok()?;
        self.list.get_mut(at)
    }
}

struct TweenState {
    id: u64,
    instance: InstanceId,
    info: LuaTweenInfo,
    /// Target, value at the start (filled in when played), goal value.
    goals: Vec<(TweenTarget, Option<TweenValue>, TweenValue)>,
    /// Every goal it was made with: a newer tween can take some of `goals`
    /// over, and playing again from the start gets them back.
    all_goals: Vec<(TweenTarget, TweenValue)>,
    elapsed: f64,
    phase: TweenPhase,
    /// No script holds it any more: it goes once it isn't playing.
    orphan: bool,
}

struct TweenService;

impl UserData for TweenService {
    fn add_fields<F: mlua::UserDataFields<Self>>(fields: &mut F) {
        fields.add_meta_field(mlua::MetaMethod::Type, crate::names::INSTANCE_TYPE_NAME);
    }

    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        crate::lenient::add_service_members(methods, "TweenService");
        methods.add_method(names::methods::CREATE, |lua, _, (target, info, goals): (Value, Value, Table)| {
            create_tween(lua, target, info, goals)
        });
        methods.add_method(
            names::compat::GET_VALUE,
            |_, _, (alpha, style, direction): (f32, Value, Value)| {
                crate::compat::tween_value(alpha, &style, &direction)
            },
        );
    }
}

fn read_tween_value(lua: &Lua, id: InstanceId, target: TweenTarget) -> mlua::Result<Option<TweenValue>> {
    Ok(match target {
        TweenTarget::PartCFrame => Some(TweenValue::CFrame(part_cframe(lua, id)?)),
        TweenTarget::Property(p) => {
            host(lua).tree.borrow().get(id, p).ok().as_ref().and_then(TweenValue::from_property)
        }
        TweenTarget::Named(name) => {
            let obj = push_instance(lua, id)?;
            TweenValue::from_lua(&obj.get::<Value>(name)?)
        }
    })
}

fn write_tween_value(lua: &Lua, id: InstanceId, target: TweenTarget, value: TweenValue) {
    let _ = match (target, value) {
        (TweenTarget::PartCFrame, TweenValue::CFrame(cf)) => set_part_cframe(lua, id, cf),
        (TweenTarget::Named(name), v) => {
            v.to_lua(lua).and_then(|v| push_instance(lua, id).and_then(|obj| obj.set(name, v)))
        }
        (TweenTarget::Property(p), v) => {
            let value = match v {
                TweenValue::Number(n) => PropertyValue::Number(n),
                TweenValue::Vec3(v) => PropertyValue::Vec3(v),
                TweenValue::Color(c) => PropertyValue::Color3(c),
                TweenValue::Vec2(v) => PropertyValue::Vec2(v),
                TweenValue::UDim2(u) => PropertyValue::UDim2(u),
                TweenValue::UDim(u) => PropertyValue::UDim(u),
                TweenValue::Bool(b) => PropertyValue::Bool(b),
                TweenValue::CFrame(_) => return,
            };
            match class_of(lua, id) {
                Ok(class) => set_heard_now(lua, id, class, p, value),
                Err(err) => Err(err),
            }
        }
        _ => Ok(()),
    };
}

/// [`write_tween_value`] for what no script hears of: false to leave it to that.
fn write_tween_quick(
    host: &Host,
    tree: &mut playlibre_instance::InstanceTree,
    id: InstanceId,
    target: TweenTarget,
    value: TweenValue,
) -> bool {
    let Ok(class) = tree.class(id) else { return false };
    let (property, value) = match (target, value) {
        (TweenTarget::PartCFrame, TweenValue::CFrame(cf)) => {
            if class == ClassKind::Camera {
                return false;
            }
            note_move(host, tree, id);
            let _ = tree.set_pose(id, cf.pos, cf.rot.to_orientation());
            return true;
        }
        (TweenTarget::Property(Property::Anchored), _) => return false,
        (TweenTarget::Property(p), _) if is_value_object(class) && names::property_name(p) == "Value" => {
            return false;
        }
        (TweenTarget::Property(p), TweenValue::Number(n)) => (p, PropertyValue::Number(n)),
        (TweenTarget::Property(p), TweenValue::Vec3(v)) => (p, PropertyValue::Vec3(v)),
        (TweenTarget::Property(p), TweenValue::Color(c)) => (p, PropertyValue::Color3(c)),
        (TweenTarget::Property(p), TweenValue::Vec2(v)) => (p, PropertyValue::Vec2(v)),
        (TweenTarget::Property(p), TweenValue::UDim2(u)) => (p, PropertyValue::UDim2(u)),
        (TweenTarget::Property(p), TweenValue::UDim(u)) => (p, PropertyValue::UDim(u)),
        (TweenTarget::Property(p), TweenValue::Bool(b)) => (p, PropertyValue::Bool(b)),
        _ => return false,
    };
    if matches!(property, Property::Position | Property::Orientation) {
        note_move(host, tree, id);
    }
    let _ = tree.set(id, property, value);
    true
}

/// [`set_heard_now`] for a value object's Value that nothing listens to.
pub(crate) fn set_value_unheard(
    host: &Host,
    tree: &mut playlibre_instance::InstanceTree,
    id: InstanceId,
    property: Property,
    value: PropertyValue,
) -> bool {
    if host.connections.borrow().is_watched(&id) {
        return false;
    }
    let before = tree.get(id, property).ok();
    if tree.set(id, property, value).is_err() {
        return false;
    }
    if tree.get(id, property).ok() != before {
        *host.values_heard.borrow_mut().entry(id).or_default() += 1;
    }
    true
}

pub(crate) fn set_value_heard(lua: &Lua, id: InstanceId, property: Property, value: PropertyValue) -> bool {
    let now = {
        let host = host(lua);
        let Ok(mut tree) = host.tree.try_borrow_mut() else { return false };
        let before = tree.get(id, property).ok();
        if tree.set(id, property, value).is_err() {
            return false;
        }
        let now = tree.get(id, property).ok();
        if now == before {
            return true;
        }
        *host.values_heard.borrow_mut().entry(id).or_default() += 1;
        now
    };
    fire(lua, SignalKind::Changed(id), || {
        Ok(std::iter::once(match &now {
            Some(PropertyValue::Number(n)) => Value::Number(*n),
            Some(PropertyValue::Bool(b)) => Value::Boolean(*b),
            Some(PropertyValue::String(s)) => Value::String(lua.create_string(s)?),
            _ => push_instance(lua, id)?.get::<Value>("Value")?,
        })
        .collect())
    });
    true
}

/// Whether `class` is a value object (IntValue, NumberValue and the rest).
fn is_value_object(class: ClassKind) -> bool {
    names::is_a_family(class, "ValueBase") == Some(true)
}

/// Sets `property` and, when it is a value object's Value and it changed,
/// fires the object's Changed with the new value right away, as the
/// reference platform does: the handlers have run before the setter's next
/// line (or a tween's Completed).
fn set_heard_now(
    lua: &Lua,
    id: InstanceId,
    class: ClassKind,
    property: Property,
    value: PropertyValue,
) -> mlua::Result<()> {
    let heard_now = is_value_object(class) && names::property_name(property) == "Value";
    let before = heard_now.then(|| host(lua).tree.borrow().get(id, property).ok()).flatten();
    if matches!(property, Property::Position | Property::Orientation) {
        note_move(host(lua), &host(lua).tree.borrow(), id);
    }
    if let (Property::Anchored, PropertyValue::Bool(anchored)) = (property, &value)
        && !note_anchor(host(lua), &host(lua).tree.borrow(), id, *anchored)
    {
        return Ok(());
    }
    host(lua).tree.borrow_mut().set(id, property, value).map_err(tree_err)?;
    if !heard_now || host(lua).tree.borrow().get(id, property).ok() == before {
        return Ok(());
    }
    *host(lua).values_heard.borrow_mut().entry(id).or_default() += 1;
    fire(lua, SignalKind::Changed(id), || {
        let object = push_instance(lua, id)?;
        Ok(std::iter::once(object.get::<Value>("Value")?).collect())
    });
    Ok(())
}

/// The same for a value object whose Value is kept by name (a CFrameValue's):
/// `set` sets it, and says whether it could.
fn set_kept_value(lua: &Lua, id: InstanceId, set: impl FnOnce() -> mlua::Result<bool>) -> mlua::Result<bool> {
    let kept = || host(lua).tree.borrow().get_extra(id, "Value").ok().flatten();
    let shown = || push_instance(lua, id)?.get::<Value>("Value");
    let heard = host(lua).connections.borrow().is_watched(&id);
    let was = kept();
    let before = if heard { Some(shown()?) } else { None };
    if !set()? {
        return Ok(false);
    }
    if kept() != was {
        // (The tree's note of it is heard already.)
        *host(lua).values_heard.borrow_mut().entry(id).or_default() += 1;
    }
    if let Some(before) = before {
        let now = shown()?;
        if !now.equals(&before)? {
            fire(lua, SignalKind::Changed(id), || Ok(std::iter::once(now.clone()).collect()));
        }
    }
    Ok(true)
}

fn create_tween(lua: &Lua, target: Value, info: Value, goals: Table) -> mlua::Result<LuaTween> {
    let id = as_instance(&target).ok_or_else(|| mlua::Error::runtime("Create expects an Instance"))?;
    let info = match &info {
        Value::UserData(ud) => {
            *ud.borrow::<LuaTweenInfo>().map_err(|_| mlua::Error::runtime("Create expects a TweenInfo"))?
        }
        _ => return Err(mlua::Error::runtime("Create expects a TweenInfo")),
    };
    let class = class_of(lua, id)?;
    let mut list = Vec::new();
    for pair in goals.pairs::<String, Value>() {
        let (key, value) = pair?;
        if key == names::PART_CFRAME && has_cframe(class) {
            let cf = as_cframe(&value).ok_or_else(|| mlua::Error::runtime("CFrame goals must be CFrames"))?;
            list.push((TweenTarget::PartCFrame, None, TweenValue::CFrame(cf)));
            continue;
        }
        let Some(property) = names::property_from_name(class, &key) else {
            // Anything else a script can read and set as a number, vector or colour.
            let current: Value = push_instance(lua, id)?.get(key.as_str())?;
            let goal = TweenValue::from_lua(&value)
                .filter(|_| TweenValue::from_lua(&current).is_some())
                .ok_or_else(|| mlua::Error::runtime(format!("{key} can't be tweened to that value")))?;
            list.push((TweenTarget::Named(member_name(&key)), None, goal));
            continue;
        };
        let goal = property_from_lua(property, &value)
            .as_ref()
            .and_then(TweenValue::from_property)
            .ok_or_else(|| mlua::Error::runtime(format!("{key} can't be tweened to that value")))?;
        list.push((TweenTarget::Property(property), None, goal));
    }
    let host = host(lua);
    let tween = host.next_tween.get();
    host.next_tween.set(tween + 1);
    host.tweens.borrow_mut().add(TweenState {
        id: tween,
        instance: id,
        info,
        all_goals: list.iter().map(|g| (g.0, g.2)).collect(),
        goals: list,
        elapsed: 0.0,
        phase: TweenPhase::Idle,
        orphan: false,
    });
    Ok(LuaTween(tween, host.tween_drops.clone()))
}

struct LuaTween(u64, Rc<RefCell<Vec<u64>>>);

impl Drop for LuaTween {
    fn drop(&mut self) {
        if let Ok(mut drops) = self.1.try_borrow_mut() {
            drops.push(self.0);
        }
    }
}

/// Lets go of tweens no script can reach: unheld ones that stopped, and
/// ones whose instance was destroyed.
fn forget_tweens(lua: &Lua) {
    let gone: Vec<Connection> = {
        let host = host(lua);
        let drops = std::mem::take(&mut *host.tween_drops.borrow_mut());
        let mut tweens = host.tweens.borrow_mut();
        for id in drops {
            if let Some(t) = tweens.get_mut(id) {
                t.orphan = true;
            }
        }
        let tree = host.tree.borrow();
        let mut removed = std::collections::HashSet::new();
        let Tweens { list, on } = &mut *tweens;
        list.retain(|t| {
            let keep =
                !(t.orphan && t.phase != TweenPhase::Playing) && tree.is_destroyed(t.instance) == Ok(false);
            if !keep {
                removed.insert(t.id);
                if let Some(ids) = on.get_mut(&t.instance) {
                    ids.retain(|id| *id != t.id);
                    if ids.is_empty() {
                        on.remove(&t.instance);
                    }
                }
            }
            keep
        });
        if removed.is_empty() {
            return;
        }
        host.connections
            .borrow_mut()
            .take_where(|c| matches!(c.signal, SignalKind::TweenCompleted(id) if removed.contains(&id)))
    };
    for conn in gone {
        let _ = lua.remove_registry_value(conn.handler);
    }
}

impl LuaTween {
    fn with<R>(&self, lua: &Lua, f: impl FnOnce(&mut TweenState) -> R) -> Option<R> {
        let host = host(lua);
        let mut tweens = host.tweens.borrow_mut();
        tweens.get_mut(self.0).map(f)
    }
}

impl UserData for LuaTween {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        fields.add_field_method_get(names::events::COMPLETED, |_, this| {
            Ok(Signal(SignalKind::TweenCompleted(this.0)))
        });
        // Where it is: Begin, Delayed, Playing, Paused, Completed or Cancelled.
        fields.add_field_method_get("PlaybackState", |lua, this| {
            let state = this
                .with(lua, |t| match t.phase {
                    TweenPhase::Idle => "Begin",
                    TweenPhase::Playing if t.elapsed < t.info.delay => "Delayed",
                    TweenPhase::Playing => "Playing",
                    TweenPhase::Paused => "Paused",
                    TweenPhase::Done => "Completed",
                    TweenPhase::Cancelled => "Cancelled",
                })
                .unwrap_or("Completed");
            playback_state(lua, state)
        });
        fields.add_field_method_get("Instance", |lua, this| {
            this.with(lua, |t| t.instance).map(|id| push_instance(lua, id)).transpose()
        });
        fields.add_field_method_get("TweenInfo", |lua, this| Ok(this.with(lua, |t| t.info)));
        fields.add_field_method_get("ClassName", |_, _| Ok(names::tween::TYPE_NAME));
        fields.add_field_method_get("Name", |_, _| Ok(names::tween::TYPE_NAME));
        fields.add_meta_field(MetaMethod::Type, "Instance");
    }

    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method(names::tween::PLAY, |lua, this, ()| {
            let Some((instance, phase, targets)) = this.with(lua, |t| {
                if t.phase != TweenPhase::Paused && t.phase != TweenPhase::Playing {
                    t.goals = t.all_goals.iter().map(|(target, goal)| (*target, None, *goal)).collect();
                }
                (t.instance, t.phase, t.goals.iter().map(|g| g.0).collect::<Vec<_>>())
            }) else {
                return Ok(());
            };
            if phase == TweenPhase::Playing {
                return Ok(());
            }
            if phase != TweenPhase::Paused {
                // Starting fresh: remember where everything starts.
                let mut starts = Vec::new();
                for target in &targets {
                    starts.push(read_tween_value(lua, instance, *target)?);
                }
                this.with(lua, |t| {
                    for (goal, start) in t.goals.iter_mut().zip(starts) {
                        goal.1 = start;
                    }
                    t.elapsed = 0.0;
                });
            }
            // A newer tween takes over any property an older one is still
            // moving. One left with nothing to move is cancelled, as documented.
            let overridden: Vec<u64> = {
                let host = host(lua);
                let mut tweens = host.tweens.borrow_mut();
                let mut overridden = Vec::new();
                let others = tweens.on.get(&instance).cloned().unwrap_or_default();
                for id in others.into_iter().filter(|id| *id != this.0) {
                    let Some(other) = tweens.get_mut(id) else { continue };
                    if matches!(other.phase, TweenPhase::Playing | TweenPhase::Paused) {
                        let before = other.goals.len();
                        other.goals.retain(|g| !targets.contains(&g.0));
                        if other.goals.is_empty() && before > 0 {
                            other.phase = TweenPhase::Cancelled;
                            other.elapsed = 0.0;
                            overridden.push(other.id);
                        }
                    }
                }
                overridden
            };
            this.with(lua, |t| t.phase = TweenPhase::Playing);
            if !overridden.is_empty() {
                let state = playback_state(lua, "Cancelled")?;
                for id in overridden {
                    fire(lua, SignalKind::TweenCompleted(id), || Ok(MultiValue::from_iter([state.clone()])));
                }
            }
            Ok(())
        });
        methods.add_method("IsA", |_, _, class: String| {
            Ok(matches!(class.as_str(), "Tween" | "TweenBase" | "Instance"))
        });
        crate::lenient::add_object_members(methods, names::tween::TYPE_NAME, |t: &LuaTween| {
            format!("tween:{}", t.0)
        });
        methods.add_method(names::tween::PAUSE, |lua, this, ()| {
            this.with(lua, |t| {
                if t.phase == TweenPhase::Playing {
                    t.phase = TweenPhase::Paused;
                }
            });
            Ok(())
        });
        methods.add_method(names::tween::CANCEL, |lua, this, ()| {
            let was = this.with(lua, |t| {
                let was = t.phase;
                t.phase = TweenPhase::Cancelled;
                t.elapsed = 0.0;
                was
            });
            // As on the reference platform, Completed fires with Cancelled for a tween that was going.
            if matches!(was, Some(TweenPhase::Playing | TweenPhase::Paused)) {
                let state = playback_state(lua, "Cancelled")?;
                fire(lua, SignalKind::TweenCompleted(this.0), || Ok(MultiValue::from_iter([state.clone()])));
            }
            Ok(())
        });
    }
}

/// Moves every playing tween forward by `dt` and fires the ones that finished.
fn step_tweens(lua: &Lua, dt: f64) {
    let mut finished = Vec::new();
    let mut writes = {
        let host = host(lua);
        let mut tweens = host.tweens.borrow_mut();
        let mut writes: Vec<(InstanceId, TweenTarget, TweenValue)> = Vec::with_capacity(tweens.list.len());
        for t in tweens.list.iter_mut().filter(|t| t.phase == TweenPhase::Playing) {
            t.elapsed += dt;
            let info = t.info;
            let active = t.elapsed - info.delay;
            if active < 0.0 {
                continue;
            }
            let cycle = info.time * if info.reverses { 2.0 } else { 1.0 };
            let plays = if info.repeat_count < 0 { f64::INFINITY } else { (info.repeat_count + 1) as f64 };
            let done = cycle <= 0.0 || active >= cycle * plays;
            let alpha = if done {
                if info.reverses { 0.0 } else { 1.0 }
            } else {
                let within = active % cycle;
                let forward = within.min(info.time) / info.time.max(1e-9);
                if info.reverses && within > info.time {
                    1.0 - (within - info.time) / info.time.max(1e-9)
                } else {
                    forward
                }
            };
            let eased = info.style.ease(info.direction, alpha as f32);
            for (target, start, goal) in &t.goals {
                let Some(start) = start else { continue };
                writes.push((t.instance, *target, start.lerp(*goal, eased)));
            }
            if done {
                t.phase = TweenPhase::Done;
                finished.push(t.id);
            }
        }
        writes
    };
    if let Ok(mut tree) = host(lua).tree.try_borrow_mut() {
        writes.retain(|(id, target, value)| !write_tween_quick(host(lua), &mut tree, *id, *target, *value));
    }
    for (id, target, value) in writes {
        let plain = match value {
            TweenValue::Number(n) => Some(PropertyValue::Number(n)),
            TweenValue::Vec3(v) => Some(PropertyValue::Vec3(v)),
            TweenValue::Bool(b) => Some(PropertyValue::Bool(b)),
            _ => None,
        };
        if let (TweenTarget::Named(name), Some(plain)) = (target, plain)
            && crate::fast::write_plain(host(lua), id, name.as_bytes(), plain)
        {
            continue;
        }
        write_tween_value(lua, id, target, value);
    }
    for tween in finished {
        fire(lua, SignalKind::TweenCompleted(tween), || {
            Ok(MultiValue::from_iter([playback_state(lua, "Completed")?]))
        });
    }
    if !host(lua).tween_drops.borrow().is_empty() {
        forget_tweens(lua);
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Signal(pub(crate) SignalKind);

impl UserData for Signal {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        fields.add_meta_field(MetaMethod::Type, "RBXScriptSignal");
    }

    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        for name in [names::signal::CONNECT, names::signal::CONNECT_PARALLEL, names::signal::OLD_CONNECT] {
            let parallel = name == names::signal::CONNECT_PARALLEL;
            methods.add_method(name, move |lua, this, handler: Function| {
                // Each call desynchronizes first (see `task.desynchronize`).
                let handler = if parallel { crate::lenient::in_parallel(lua, handler)? } else { handler };
                let handler = lua.create_registry_value(handler)?;
                let host = host(lua);
                let id = host.next_connection.get();
                host.next_connection.set(id + 1);
                let script = host.current_script.borrow().clone();
                host.connections.borrow_mut().push(Connection {
                    id,
                    signal: this.0,
                    script,
                    owner: host.current_owner.get(),
                    handler,
                    once: false,
                    resume: false,
                    since: host.tree.borrow().changes_made(),
                });
                Ok(ConnectionHandle(id))
            });
        }
        methods.add_method(names::signal::ONCE, |lua, this, handler: Function| {
            let handler = lua.create_registry_value(handler)?;
            let host = host(lua);
            let id = host.next_connection.get();
            host.next_connection.set(id + 1);
            let script = host.current_script.borrow().clone();
            host.connections.borrow_mut().push(Connection {
                id,
                signal: this.0,
                script,
                owner: host.current_owner.get(),
                handler,
                once: true,
                resume: false,
                since: host.tree.borrow().changes_made(),
            });
            Ok(ConnectionHandle(id))
        });
        // `Wait` has to yield, so it is written in Luau (see the prelude).
        methods.add_meta_method(MetaMethod::Index, |lua, _, key: String| {
            if key == names::signal::WAIT || key == names::signal::OLD_WAIT {
                return lua.named_registry_value::<Value>(SIGNAL_WAIT_FN);
            }
            Err(mlua::Error::runtime(format!("{key} is not a valid member of a signal")))
        });
    }
}

#[allow(unsafe_code)]
fn install_signal_methods(lua: &Lua, wait: Function) -> mlua::Result<()> {
    use mlua::ffi;
    let probe = lua.create_userdata(Signal(SignalKind::Heartbeat))?;
    unsafe {
        lua.exec_raw::<()>((probe, wait), |state| {
            ffi::lua_getmetatable(state, 1);
            if ffi::lua_rawgetfield(state, 3, c"__mlua_methods".as_ptr()) != ffi::LUA_TTABLE {
                return;
            }
            ffi::lua_createtable(state, 0, 16);
            ffi::lua_pushnil(state);
            while ffi::lua_next(state, 4) != 0 {
                ffi::lua_pushvalue(state, -2);
                ffi::lua_insert(state, -2);
                ffi::lua_rawset(state, 5);
            }
            for name in [c"Wait", c"wait"] {
                ffi::lua_pushvalue(state, 2);
                ffi::lua_rawsetfield(state, 5, name.as_ptr());
            }
            ffi::lua_setreadonly(state, 5, 1);
            let readonly = ffi::lua_getreadonly(state, 3);
            ffi::lua_setreadonly(state, 3, 0);
            ffi::lua_pushvalue(state, 5);
            ffi::lua_setfield(state, 3, c"__namecall".as_ptr());
            ffi::lua_setreadonly(state, 3, readonly);
        })
    }
}

fn add_waiter(lua: &Lua, (signal, thread): (mlua::UserDataRef<Signal>, Thread)) -> mlua::Result<()> {
    let handler = lua.create_registry_value(thread)?;
    let host = host(lua);
    let id = host.next_connection.get();
    host.next_connection.set(id + 1);
    let script = host.current_script.borrow().clone();
    host.connections.borrow_mut().push(Connection {
        id,
        signal: signal.0,
        script,
        owner: host.current_owner.get(),
        handler,
        once: true,
        resume: true,
        since: host.tree.borrow().changes_made(),
    });
    Ok(())
}

struct ConnectionHandle(u64);

impl UserData for ConnectionHandle {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        fields.add_meta_field(MetaMethod::Type, "RBXScriptConnection");
        for name in [names::signal::CONNECTED, names::signal::OLD_CONNECTED] {
            fields
                .add_field_method_get(name, |lua, this| Ok(host(lua).connections.borrow().contains(this.0)));
        }
    }

    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        for name in [names::signal::DISCONNECT, names::signal::OLD_DISCONNECT] {
            methods.add_method(name, |lua, this, ()| {
                let removed = host(lua).connections.borrow_mut().remove(this.0);
                if let Some(conn) = removed {
                    lua.remove_registry_value(conn.handler)?;
                }
                Ok(())
            });
        }
    }
}

/// A handler to run.
#[derive(Clone)]
struct Handler {
    script: Rc<str>,
    /// The instance the script belongs to.
    owner: Option<InstanceId>,
    func: Function,
    /// Where its script's running time is added up.
    time: Rc<ScriptTime>,
    since: u64,
}

/// A function bound to the render step.
struct RenderStep {
    name: Box<[u8]>,
    priority: f64,
    bound: Cell<bool>,
    handler: Handler,
}

/// Binds `func` to the render step, in place of what has that name.
pub(crate) fn bind_render_step(lua: &Lua, name: &[u8], priority: f64, func: Function) {
    unbind_render_step(lua, name);
    let host = host(lua);
    let script = host.current_script.borrow().clone();
    let handler =
        Handler { time: time_of(host, &script), script, owner: host.current_owner.get(), func, since: 0 };
    let step = Rc::new(RenderStep { name: name.into(), priority, bound: Cell::new(true), handler });
    let mut steps = host.render_steps.borrow_mut();
    let mut list = steps.to_vec();
    let at = list.partition_point(|s| s.priority <= priority);
    list.insert(at, step);
    *steps = list.into();
}

pub(crate) fn unbind_render_step(lua: &Lua, name: &[u8]) {
    let mut steps = host(lua).render_steps.borrow_mut();
    if let Some(step) = steps.iter().find(|s| *s.name == *name) {
        step.bound.set(false);
        *steps = steps.iter().filter(|s| s.bound.get()).cloned().collect();
    }
}

/// Runs what is bound to the render step: lowest priority first, then in
/// the order it was bound.
fn run_render_steps(lua: &Lua, dt: f64) {
    let host = host(lua);
    let steps = host.render_steps.borrow().clone();
    if steps.is_empty() {
        return;
    }
    let args = std::iter::once(Value::Number(dt)).collect();
    for step in steps.iter().filter(|s| s.bound.get()) {
        run_handlers(lua, host, std::slice::from_ref(&step.handler), &args);
    }
}

/// A signal's handlers, as of the tree's `destroys`th destroyed instance.
struct Ready {
    destroys: u64,
    handlers: Rc<[Handler]>,
    once: bool,
}

/// The handlers of `signal` whose scripts are alive, and whether some of its
/// connections are one-shot.
fn handlers_of(host: &Host, lua: &Lua, signal: SignalKind) -> Option<(Rc<[Handler]>, bool)> {
    let tree = host.tree.borrow();
    let destroys = tree.destroy_count();
    {
        let connections = host.connections.borrow();
        if let Some(r) = connections.ready.get(&signal).filter(|r| r.destroys == destroys) {
            return Some((r.handlers.clone(), r.once));
        }
        if connections.of(signal).is_empty() {
            return None;
        }
    }
    let mut connections = host.connections.borrow_mut();
    // Something was destroyed since, but none of the scripts listening.
    if let Some(r) = connections.ready.get_mut(&signal)
        && r.handlers.iter().all(|h| owner_alive(&tree, h.owner))
    {
        r.destroys = destroys;
        return Some((r.handlers.clone(), r.once));
    }
    let list = connections.of(signal);
    let once = list.iter().any(|c| c.once && !c.resume);
    let mut handlers = Vec::with_capacity(list.len());
    for c in list.iter().filter(|c| !c.resume && owner_alive(&tree, c.owner)) {
        match lua.registry_value::<Function>(&c.handler) {
            Ok(func) => handlers.push(Handler {
                script: c.script.clone(),
                owner: c.owner,
                func,
                time: time_of(host, &c.script),
                since: c.since,
            }),
            Err(err) => host
                .errors
                .borrow_mut()
                .push(ScriptError { script: c.script.to_string(), message: err.to_string() }),
        }
    }
    let handlers: Rc<[Handler]> = handlers.into();
    if connections.ready.len() >= MOST_READY {
        connections.ready.clear();
    }
    connections.ready.insert(signal, Ready { destroys, handlers: handlers.clone(), once });
    Some((handlers, once))
}

/// Runs a signal's handlers one after another with the same arguments, each
/// as [`spawn_named`] would, but keeping what one handler needs ready for
/// the next: games have dozens of handlers on the workspace's events, most
/// of which only look at the instance and return.
fn run_handlers(lua: &Lua, host: &Host, handlers: &[Handler], args: &MultiValue) {
    if crate::parallel::active() || host.debug.borrow().is_some() {
        for Handler { script, owner, func: handler, .. } in handlers {
            if let Err(err) = spawn_named(lua, handler, args, script, *owner) {
                host.errors
                    .borrow_mut()
                    .push(ScriptError { script: script.to_string(), message: err.to_string() });
            }
        }
        return;
    }
    let destroys = || host.tree.try_borrow().map(|tree| tree.destroy_count()).ok();
    let previous = host.current_script.borrow().clone();
    let previous_owner = host.current_owner.get();
    let previous_deadline = host.deadline.get();
    let destroyed = destroys();
    let mut spare: Option<Thread> = None;
    // Each handler's time runs from the end of the one before. Unused in browsers.
    let mut clock = cfg!(not(target_arch = "wasm32")).then(Instant::now);
    let mut renew = clock;
    for Handler { script, owner, func: handler, time, .. } in handlers {
        let next = spare.take().or_else(|| {
            let mut pool = host.spare_threads.borrow_mut();
            std::iter::from_fn(|| pool.pop()).find(Thread::is_finished)
        });
        let ran = match next.map_or_else(|| lua.create_thread(handler.clone()), Ok) {
            Ok(thread) => {
                *host.current_script.borrow_mut() = script.clone();
                host.current_owner.set(*owner);
                // Quick handlers share a deadline: each still gets the whole
                // limit, less at most 20 ms.
                if let Some(now) = clock.filter(|_| clock >= renew) {
                    let due = now + RUN_LIMIT;
                    let due = previous_deadline.map_or(due, |outer| outer.min(due));
                    host.deadline.set(Some(due));
                    host.watchdog.set_deadline(Some(due));
                    renew = Some(now + Duration::from_millis(20));
                }
                thread.run(handler, args.iter()).map(|yielded| (thread, yielded))
            }
            Err(err) => Err(err),
        };
        if let Some(began) = &mut clock {
            let ended = Instant::now();
            time.add(ended - *began);
            *began = ended;
        }
        match ran {
            Ok((thread, None)) => spare = Some(thread),
            Ok((thread, Some(yielded))) => park(lua, thread, &yielded, script, *owner),
            Err(err) => host
                .errors
                .borrow_mut()
                .push(ScriptError { script: script.to_string(), message: err.to_string() }),
        }
    }
    host.deadline.set(previous_deadline);
    host.watchdog.set_deadline(previous_deadline);
    *host.current_script.borrow_mut() = previous;
    host.current_owner.set(previous_owner);
    // A handler of a script destroyed on the way may have waited or connected
    // again: look for destroyed scripts again.
    if destroyed.is_some() && destroys() != destroyed {
        host.destroys_seen.set(None);
    }
    if let Some(thread) = spare {
        let mut pool = host.spare_threads.borrow_mut();
        if pool.len() < 64 {
            pool.push(thread);
        }
    }
}

pub(crate) fn fire(lua: &Lua, signal: SignalKind, args: impl Fn() -> mlua::Result<MultiValue>) {
    fire_change(lua, u64::MAX, signal, args);
}

/// Fires `signal` for the tree's `at`th change, to what was connected by then.
fn fire_change(lua: &Lua, at: u64, signal: SignalKind, args: impl Fn() -> mlua::Result<MultiValue>) {
    // Snapshot handlers first: a handler may connect or disconnect others.
    let host = host(lua);
    let waiting = host.connections.borrow_mut().take_waiting(signal, at);
    if !waiting.is_empty() {
        return fire_and_resume(lua, at, signal, args, waiting);
    }
    let Some((mut handlers, once)) = handlers_of(host, lua, signal) else { return };
    if handlers.iter().any(|h| h.since > at) {
        handlers = handlers.iter().filter(|h| h.since <= at).cloned().collect();
    }
    // One-shot connections are gone once they have fired.
    if once {
        let spent = host.connections.borrow_mut().take_once(signal, at);
        for conn in spent {
            let _ = lua.remove_registry_value(conn.handler);
        }
    }
    if handlers.is_empty() {
        return;
    }
    // The same arguments for every handler (the reference platform passes the same values).
    let args = match args() {
        Ok(a) => a,
        Err(err) => {
            host.errors.borrow_mut().push(ScriptError { script: String::new(), message: err.to_string() });
            return;
        }
    };
    run_handlers(lua, host, &handlers, &args);
}

#[cold]
fn fire_and_resume(
    lua: &Lua,
    at: u64,
    signal: SignalKind,
    args: impl Fn() -> mlua::Result<MultiValue>,
    waiting: Vec<Connection>,
) {
    let host = host(lua);
    let handlers = handlers_of(host, lua, signal).map(|(handlers, once)| {
        if once {
            for conn in host.connections.borrow_mut().take_once(signal, at) {
                let _ = lua.remove_registry_value(conn.handler);
            }
        }
        handlers.iter().filter(|h| h.since <= at).cloned().collect::<Vec<_>>()
    });
    let args = match args() {
        Ok(a) => a,
        Err(err) => {
            host.errors.borrow_mut().push(ScriptError { script: String::new(), message: err.to_string() });
            for conn in waiting {
                let _ = lua.remove_registry_value(conn.handler);
            }
            return;
        }
    };
    if let Some(handlers) = handlers.filter(|h| !h.is_empty()) {
        run_handlers(lua, host, &handlers, &args);
    }
    for conn in waiting {
        let thread = lua.registry_value::<Thread>(&conn.handler);
        let _ = lua.remove_registry_value(conn.handler);
        let Ok(thread) = thread else { continue };
        if !thread.is_resumable() || !owner_alive(&host.tree.borrow(), conn.owner) {
            continue;
        }
        if let Some(err) = resume(lua, thread, args.clone(), &conn.script, conn.owner) {
            host.errors.borrow_mut().push(err);
        }
    }
}

// ---------------------------------------------------------------------------
// Installation and host entry points
// ---------------------------------------------------------------------------

fn join_args(args: Variadic<Value>) -> mlua::Result<String> {
    let parts: mlua::Result<Vec<String>> = args
        .iter()
        .map(|v| match v {
            Value::Vector(v) => Ok(vector_text(*v)),
            v => v.to_string(),
        })
        .collect();
    Ok(parts?.join(" "))
}

/// Luau-side helpers that must be able to yield, so they can't be Rust functions.
fn prelude() -> String {
    use names::{instance, task};
    format!(
        r#"
        local yield = coroutine.yield
        local lib, load_module, side, mark, desync_mark, sync_mark, message_mark, can_desync, in_parallel, add_waiter = ...
        lib["{wait}"] = function(seconds) return yield(mark, seconds or 0) end
        -- Parallel Luau: under an Actor, the rest of the thread runs in the
        -- next parallel phase (desynchronize), or serially right after it
        -- (synchronize). Elsewhere there is nothing to switch.
        lib.desynchronize = function() if can_desync() then yield(mark, desync_mark) end end
        lib.__desynchronize_message = function() if can_desync() then yield(mark, message_mark) end end
        lib.synchronize = function() if in_parallel() then yield(mark, sync_mark) end end
        local wait = lib["{wait}"]
        local wait_for_child = function(self, name, timeout)
            local waited = 0
            while true do
                local child = self:{find}(name)
                if child then return child end
                if timeout and waited >= timeout then return nil end
                waited += wait()
            end
        end
        -- Each module runs once per side (the server's scripts and the
        -- player's local scripts each get their own copy, as on the reference platform, where
        -- they run on different computers) and once per Actor; later requires get the same
        -- value back.
        local by_side = {{}}
        local require = function(module)
            local key = side()
            local mine = by_side[key]
            if not mine then
                mine = {{ results = {{}}, loading = {{}} }}
                by_side[key] = mine
            end
            local results, loading = mine.results, mine.loading
            local done = results[module]
            if done then return done.value end
            local loader = loading[module]
            if loader then
                -- Only a module that (through others) requires itself is a
                -- loop. Another script asking while it's still loading (it
                -- waited) waits for it, as the reference platform does.
                if loader == coroutine.running() then
                    error("require loop: " .. tostring(module) .. " requires itself", 2)
                end
                while loading[module] do wait() end
                done = results[module]
                if done then return done.value end
                error("Requested module experienced an error while loading: " .. tostring(module), 2)
            end
            local run = load_module(module)
            loading[module] = coroutine.running()
            local out = table.pack(pcall(run))
            loading[module] = nil
            if not out[1] then error(out[2], 0) end
            if out.n ~= 2 then
                error(tostring(module) .. " must return exactly one value", 2)
            end
            results[module] = {{ value = out[2] }}
            return out[2]
        end
        local running = coroutine.running
        local signal_wait = function(self)
            add_waiter(self, running())
            return yield()
        end
        return wait, wait_for_child, require, signal_wait
        "#,
        wait = task::WAIT,
        find = instance::FIND_FIRST_CHILD,
    )
}

/// What a VM shares with the main VM: everything game-wide. A lane's VM
/// gets the main VM's (see [`Shares::of`]); the main VM gets new ones.
pub(crate) struct Shares {
    tree: crate::parallel::TreeHandle,
    running_scripts: Shared<foldhash::HashSet<InstanceId>>,
    to_start: Shared<Vec<InstanceId>>,
    part_index: Shared<playlibre_instance::geometry::PartIndex>,
    inputs_down: Shared<std::collections::HashSet<crate::UserInput>>,
    watched: SharedCell<(Option<InstanceId>, bool)>,
    camera_set: SharedCell<bool>,
    data: Shared<crate::services::DataStores>,
    data_changed: SharedCell<bool>,
    data_info: Shared<crate::services::KeyInfos>,
    bus: Shared<crate::bus::BusLink>,
    mouse: SharedCell<Option<crate::MouseRay>>,
    mouse_at: SharedCell<(f32, f32)>,
    mouse_delta: SharedCell<(f32, f32)>,
    world: Shared<crate::world::WorldState>,
    net: Shared<crate::net::NetState>,
    animations: Shared<crate::animation::Tracks>,
    groups: Shared<crate::compat::CollisionGroups>,
    lanes: crate::lanes::HostLanes,
}

impl Shares {
    /// Game-wide state of a new game, for its main VM.
    pub(crate) fn new(tree: SharedTree) -> Self {
        Shares {
            tree: crate::parallel::TreeHandle::new(tree),
            running_scripts: Shared::new(Default::default(), "starting scripts"),
            to_start: Shared::new(Default::default(), "starting scripts"),
            part_index: Shared::new(playlibre_instance::geometry::PartIndex::new(), "the part index"),
            inputs_down: Shared::new(Default::default(), "UserInputService"),
            watched: SharedCell::new((None, false), "the camera"),
            camera_set: SharedCell::new(false, "the camera"),
            data: Shared::new(Default::default(), "DataStoreService"),
            data_changed: SharedCell::new(false, "DataStoreService"),
            data_info: Shared::new(Default::default(), "DataStoreService"),
            bus: Shared::new(Default::default(), "MessagingService"),
            mouse: SharedCell::new(None, "the mouse"),
            mouse_at: SharedCell::new((0.0, 0.0), "the mouse"),
            mouse_delta: SharedCell::new((0.0, 0.0), "the mouse"),
            world: Shared::new(Default::default(), "that member"),
            net: Shared::new(Default::default(), "remote events"),
            animations: Shared::new(Default::default(), "animations"),
            groups: Shared::new(Default::default(), "collision groups"),
            lanes: crate::lanes::HostLanes::main(),
        }
    }

    /// The main VM's game-wide state, for a lane's VM.
    pub(crate) fn of(host: &Host) -> Self {
        Shares {
            tree: host.tree.share(),
            running_scripts: host.running_scripts.share(),
            to_start: host.to_start.share(),
            part_index: host.part_index.share(),
            inputs_down: host.inputs_down.share(),
            watched: host.watched.share(),
            camera_set: host.camera_set.share(),
            data: host.data.share(),
            data_changed: host.data_changed.share(),
            data_info: host.data_info.share(),
            bus: host.bus.share(),
            mouse: host.mouse.share(),
            mouse_at: host.mouse_at.share(),
            mouse_delta: host.mouse_delta.share(),
            world: host.world.share(),
            net: host.net.share(),
            animations: host.animations.share(),
            groups: host.groups.share(),
            lanes: host.lanes.for_lane(),
        }
    }
}

pub(crate) fn install(lua: &Lua, shares: Shares) -> mlua::Result<()> {
    let (root, workspace) = {
        let tree = shares.tree.borrow();
        (tree.root(), tree.workspace())
    };
    let deadline: Rc<Cell<Option<Instant>>> = Rc::new(Cell::new(None));
    let check = deadline.clone();
    // Luau would ask at every loop turn, which costs about as much as a
    // simple loop itself, so the interrupt stays switched off until a
    // watchdog thread sees a script run past its deadline.
    let watchdog = Watchdog::start(lua.interrupt_arm());
    lua.set_interrupt_flag(Some(watchdog.overdue_flag()));
    let watched = watchdog.clone();
    lua.set_interrupt(move |_| {
        // The deadline stays: a script that catches this with pcall is
        // stopped again at its next turn.
        if check.get().is_some_and(|d| Instant::now() > d) {
            return Err(mlua::Error::runtime(format!(
                "script ran for more than {} seconds without waiting; add task.wait() inside long loops",
                RUN_LIMIT.as_secs()
            )));
        }
        watched.set_deadline(check.get());
        Ok(mlua::VmState::Continue)
    });
    lua.set_fixed_app_data(Host {
        watchdog,
        deadline,
        tree: shares.tree,
        connections: RefCell::new(Connections::default()),
        next_connection: Cell::new(1),
        output: RefCell::new(Vec::new()),
        errors: RefCell::new(Vec::new()),
        current_script: RefCell::new(Rc::from("")),
        current_owner: Cell::new(None),
        clock: Cell::new(0.0),
        waiting: RefCell::new(Vec::new()),
        running_scripts: shares.running_scripts,
        to_start: shares.to_start,
        script_time: RefCell::new(Default::default()),
        lenient_keys: RefCell::new(Default::default()),
        every_step: std::cell::OnceCell::new(),
        render_steps: RefCell::new(Rc::new([])),
        character_actions: Cell::new(None),
        drawn: Cell::new(false),
        sizes_heard: RefCell::new(Vec::new()),
        drawn_keys: Default::default(),
        spare_threads: RefCell::new(Vec::new()),
        debug: RefCell::new(None),
        fast: Default::default(),
        setters: Default::default(),
        compiled: RefCell::new(Default::default()),
        to_compile: RefCell::new(std::collections::VecDeque::new()),
        thread_cost: RefCell::new(Default::default()),
        script_cost: RefCell::new(Default::default()),
        heavy_debt: Cell::new(Duration::ZERO),
        last_step: Cell::new(None),
        last_resume: Cell::new((Instant::now(), Duration::ZERO)),
        chained: Cell::new(None),
        chain_at: Cell::new(None),
        untimed: Cell::new(false),
        resume_depth: Cell::new(0),
        soonest: Cell::new(f64::INFINITY),
        steady: Cell::new(false),
        destroys_seen: Cell::new(None),
        part_index: shares.part_index,
        server_voxels: RefCell::new(None),
        server_poses: RefCell::default(),
        server_anchors: RefCell::default(),
        tweens: RefCell::default(),
        playback_states: RefCell::default(),
        memory_limit: Cell::new(crate::device_memory_limit()),
        collect_at: Cell::new(None),
        leftovers: Cell::default(),
        destroyed_since: Cell::new(0),
        gc_ahead: Cell::new(GC_AHEAD_LEAST),
        tween_drops: Rc::new(RefCell::new(Vec::new())),
        next_tween: Cell::new(1),
        inputs_down: shares.inputs_down,
        watched: shares.watched,
        camera_set: shares.camera_set,
        data: shares.data,
        animations: shares.animations,
        data_changed: shares.data_changed,
        data_info: shares.data_info,
        bus: shares.bus,
        tag_sets_heard: Cell::new(false),
        styles: Default::default(),
        debris: RefCell::new(Vec::new()),
        interned: RefCell::default(),
        mouse: shares.mouse,
        mouse_at: shares.mouse_at,
        mouse_delta: shares.mouse_delta,
        world: shares.world,
        net: shares.net,
        groups: shares.groups,
        objects: Rc::default(),
        gui_layout: Default::default(),
        values_heard: RefCell::new(Default::default()),
        to_client: RefCell::new(Vec::new()),
        lanes: shares.lanes,
    })
    .map_err(|_| mlua::Error::runtime("the host state is already installed"))?;

    let g = lua.globals();
    g.set(globals::GAME, push_instance(lua, root)?)?;
    g.set(globals::WORKSPACE, push_instance(lua, workspace)?)?;

    let instance_lib = lua.create_table()?;
    instance_lib.set(
        constructors::NEW,
        lua.create_function(|lua, (class, parent): (String, Option<Value>)| {
            let other = names::stand_in(&class).is_none()
                && names::class_from_name(&class).is_none()
                && crate::reflection::is_creatable(&class);
            let (kind, shape) = match names::stand_in(&class) {
                Some(stand_in) => stand_in,
                None if other => (ClassKind::Other, None),
                None => (class_arg(&class)?, None),
            };
            let api_name = class;
            let class = kind;
            if !class.is_user_creatable() {
                return Err(tree_err(TreeError::NotCreatable(class)));
            }
            let parent = parent.as_ref().and_then(as_instance);
            let id = {
                let host = host(lua);
                let mut tree = host
                    .tree
                    .try_borrow_mut()
                    .map_err(|_| mlua::Error::runtime("Instance.new can't be called here"))?;
                let name = if let Some(name) = crate::starts::name(&api_name) {
                    name
                } else if other || shape.is_none() && names::stand_in(&api_name).is_some() {
                    api_name.as_str()
                } else {
                    names::class_name(class)
                };
                if tree.held() >= playlibre_instance::MOST_INSTANCES {
                    return Err(tree_err(TreeError::TooMany));
                }
                let id = tree.create(class, name).map_err(tree_err)?;
                if other {
                    let _ = tree.set(id, Property::OtherClass, PropertyValue::String(api_name.clone()));
                } else if names::stand_in(&api_name).is_some() {
                    let _ =
                        tree.set_extra(id, names::STAND_IN, Some(PropertyValue::String(api_name.clone())));
                }
                if let Some(shape) = shape {
                    let _ = tree.set(id, Property::Shape, PropertyValue::Enum(EnumValue::Shape(shape)));
                }
                crate::starts::apply(&mut tree, id, class);
                for (key, value) in names::starts(class, &api_name) {
                    let _ = match key {
                        Ok(property) => tree.set(id, *property, value.clone()),
                        Err(name) => tree.set_extra(id, name, Some(value.clone())),
                    };
                }
                if parent.is_some() {
                    note_server_camera(host, &mut tree, id, parent);
                    tree.set_parent(id, parent).map_err(tree_err)?;
                }
                id
            };
            push_instance(lua, id)
        })?,
    )?;
    g.set(globals::INSTANCE, instance_lib)?;

    crate::vector::install(lua)?;
    let vector3_lib = lua.create_table()?;
    let new: mlua::Function = lua
        .load("local create = vector.create\nreturn function(x, y, z) return create(x or 0, y or 0, z or 0) end")
        .set_name("=Vector3.new")
        .eval()?;
    vector3_lib.set(constructors::NEW, new)?;
    vector3_lib.set(constructors::ZERO, LuaVector3(Vec3::ZERO))?;
    vector3_lib.set(constructors::ONE, LuaVector3(Vec3::ONE))?;
    g.set(globals::VECTOR3, vector3_lib)?;

    let color3_lib = lua.create_table()?;
    color3_lib.set(
        constructors::NEW,
        lua.create_function(|_, (r, g, b): (Option<f32>, Option<f32>, Option<f32>)| {
            Ok(LuaColor3(Color3::new(r.unwrap_or(0.0), g.unwrap_or(0.0), b.unwrap_or(0.0))))
        })?,
    )?;
    color3_lib.set(
        constructors::FROM_RGB,
        lua.create_function(|_, (r, g, b): (Option<f32>, Option<f32>, Option<f32>)| {
            Ok(LuaColor3(Color3::new(
                r.unwrap_or(0.0) / 255.0,
                g.unwrap_or(0.0) / 255.0,
                b.unwrap_or(0.0) / 255.0,
            )))
        })?,
    )?;
    g.set(globals::COLOR3, color3_lib)?;

    let task_lib = lua.create_table()?;
    task_lib.set(
        names::task::SPAWN,
        lua.create_function(|lua, (func, args): (Value, Variadic<Value>)| {
            let script = host(lua).current_script.borrow().clone();
            let owner = host(lua).current_owner.get();
            // A function runs in a new thread; a thread carries on where it stopped.
            let thread = match func {
                Value::Function(f) => lua.create_thread(f)?,
                Value::Thread(t) => t,
                other => {
                    return Err(mlua::Error::runtime(format!(
                        "task.spawn expects a function or a thread, got a {}",
                        other.type_name()
                    )));
                }
            };
            if let Some(err) =
                resume(lua, thread.clone(), args.into_iter().collect::<MultiValue>(), &script, owner)
            {
                host(lua).errors.borrow_mut().push(err);
            }
            Ok(thread)
        })?,
    )?;
    let delay = |quiet| {
        lua.create_function(move |lua, (seconds, func, args): (f64, Function, Variadic<Value>)| {
            run_later(lua, seconds, func, args, quiet)
        })
    };
    task_lib.set(names::task::DELAY, by_use(lua, delay(false)?, delay(true)?)?)?;
    // Deferred: runs at the next step, like a zero-second delay.
    let defer = |quiet| {
        lua.create_function(move |lua, (func, args): (Function, Variadic<Value>)| {
            run_later(lua, 0.0, func, args, quiet)
        })
    };
    task_lib.set(names::task::DEFER, by_use(lua, defer(false)?, defer(true)?)?)?;
    // Actor messages and the SharedTable registry go through Rust: they
    // reach every VM (see crate::lanes).
    task_lib.set(
        "__actor_send",
        lua.create_function(|lua, (actor, topic, args): (Value, String, Variadic<Value>)| {
            crate::lanes::send_message(lua, actor, topic, args.into_iter().collect())
        })?,
    )?;
    task_lib.set(
        "__shared_get",
        lua.create_function(|lua, name: String| crate::shared_table::registry_get(lua, name))?,
    )?;
    task_lib.set(
        "__shared_set",
        lua.create_function(
            |lua, (name, st): (String, Option<mlua::UserDataRef<crate::shared_table::SharedTable>>)| {
                crate::shared_table::registry_set(lua, name, st)
            },
        )?,
    )?;
    // What an Actor's SendMessage starts (see `Waiting::parallel`).
    task_lib.set(
        "__who",
        lua.create_function(|lua, ()| {
            let host = host(lua);
            let owner = host.current_owner.get().map(|id| push_instance(lua, id)).transpose()?;
            Ok((host.current_script.borrow().to_string(), owner))
        })?,
    )?;
    task_lib.set(
        "__parallel_defer",
        lua.create_function(
            |lua, (func, name, owner, args): (Function, Option<String>, Value, Variadic<Value>)| {
                let thread = lua.create_thread(func)?;
                let host = host(lua);
                let now = host.clock.get();
                let (script, owner) = match name {
                    Some(name) => (Rc::from(name), as_instance(&owner)),
                    None => (host.current_script.borrow().clone(), host.current_owner.get()),
                };
                queue_wait(
                    host,
                    Waiting {
                        thread: Waiter::Thread(thread.clone()),
                        resume_at: now,
                        since: now,
                        args: Some(args.into_iter().collect()),
                        script,
                        owner,
                        parallel: true,
                        in_parallel: crate::parallel::active(),
                    },
                );
                Ok(thread)
            },
        )?,
    )?;
    task_lib.set(
        names::task::CANCEL,
        lua.create_function(|lua, thread: Thread| {
            let host = host(lua);
            host.waiting.borrow_mut().retain(|w| !matches!(&w.thread, Waiter::Thread(t) if *t == thread));
            let gone = {
                let mut connections = host.connections.borrow_mut();
                if connections.waiting.is_empty() {
                    return Ok(());
                }
                connections.take_where(|c| {
                    c.resume && lua.registry_value::<Thread>(&c.handler).is_ok_and(|t| t == thread)
                })
            };
            for conn in gone {
                lua.remove_registry_value(conn.handler)?;
            }
            Ok(())
        })?,
    )?;
    let load_module = lua.create_function(|lua, module: Value| {
        let id = as_instance(&module)
            .ok_or_else(|| mlua::Error::runtime("Attempted to call require with invalid argument(s)."))?;
        let (class, name, source, built_in) = {
            let host = host(lua);
            let tree = host.tree.borrow();
            let class = tree.class(id).map_err(tree_err)?;
            let built_in = tree.extra_text(id, crate::BUILT_IN_MODULE).map(str::to_owned);
            (
                class,
                tree.name(id).map_err(tree_err)?.to_owned(),
                tree.get_string(id, Property::Source),
                built_in,
            )
        };
        if let Some(kind) = built_in.filter(|_| class == ClassKind::ModuleScript) {
            return crate::lenient::player_module(lua, kind);
        }
        if class != ClassKind::ModuleScript {
            return Err(mlua::Error::runtime("Attempted to call require with invalid argument(s)."));
        }
        let env = script_env(lua, Some(id))?;
        load_script(lua, &name, &source.unwrap_or_default(), env, true, Some(id))
    })?;
    let (wait, wait_for_child, require, signal_wait): (Function, Function, Function, Function) =
        lua.load(prelude()).set_name("=playlibre").call((
            task_lib.clone(),
            load_module,
            lua.create_function(|lua, ()| {
                let side = match running_side(lua) {
                    Some(Side::Client) => "client",
                    _ => "server",
                };
                let host = host(lua);
                let actor = if host.lanes.is_lane() {
                    host.current_owner.get().and_then(|id| crate::lanes::actor_of(&host.tree.borrow(), id))
                } else {
                    None
                };
                Ok(match actor {
                    Some(actor) => format!("{side}{}", actor.to_bits()),
                    None => side.to_owned(),
                })
            })?,
            wait_mark(),
            mark_value(&DESYNC_MARK),
            mark_value(&SYNC_MARK),
            mark_value(&MESSAGE_MARK),
            lua.create_function(|lua, ()| {
                Ok(!cfg!(target_arch = "wasm32") && host(lua).lanes.is_lane() && !crate::parallel::active())
            })?,
            lua.create_function(|_, ()| Ok(crate::parallel::active()))?,
            lua.create_function(add_waiter)?,
        ))?;
    lua.set_named_registry_value(SIGNAL_WAIT_FN, &signal_wait)?;
    install_signal_methods(lua, signal_wait)?;
    crate::types::install(lua)?;
    install_tween_info(lua)?;
    crate::services::install(lua)?;
    crate::world::install(lua)?;
    crate::compat::install(lua)?;
    crate::encoding::install(lua)?;
    lua.set_named_registry_value(WAIT_FOR_CHILD_FN, wait_for_child)?;
    g.set(globals::REQUIRE, require)?;

    let enum_lib = lua.create_table()?;
    for &kind in EnumKind::ALL {
        let items = lua.create_table()?;
        for &item in kind.items() {
            items.set(names::enum_item_name(item), enum_item(lua, item)?)?;
        }
        crate::compat::add_enum_items(lua, &items, kind)?;
        enum_lib.set(names::enum_name(kind), items)?;
    }
    g.set(globals::ENUM, enum_lib.clone())?;
    g.set(globals::TASK, task_lib)?;
    let time = lua.create_function(|lua, ()| Ok(host(lua).clock.get()))?;
    let old_wait: Function = lua
        .load("local wait, time = ... return function(seconds) return wait(seconds), time() end")
        .set_name("=wait")
        .call((wait, time.clone()))?;
    g.set(globals::WAIT, old_wait)?;
    g.set(globals::TIME, time)?;
    crate::calls::install(lua)?;
    crate::sound::install(lua)?;
    crate::animation::install(lua)?;
    crate::effects::install(lua)?;

    g.set(
        globals::PRINT,
        lua.create_function(|lua, args: Variadic<Value>| {
            let text = join_args(args)?;
            host(lua).output.borrow_mut().push(OutputLine { level: OutputLevel::Print, text });
            Ok(())
        })?,
    )?;
    g.set(
        globals::WARN,
        lua.create_function(|lua, args: Variadic<Value>| {
            let text = join_args(args)?;
            host(lua).output.borrow_mut().push(OutputLine { level: OutputLevel::Warn, text });
            Ok(())
        })?,
    )?;
    crate::lenient::install(lua, &enum_lib)?;
    // Every enumeration's items are fixed once the layer has added its own.
    for pair in enum_lib.pairs::<Value, Value>() {
        if let (_, Value::Table(items)) = pair? {
            items.set_readonly(true);
        }
    }
    enum_lib.set_readonly(true);
    crate::values_fast::install(lua)?;
    crate::fast::install(lua)?;
    crate::fast::install_cframe(lua)
}

/// Each script gets its own global environment that falls back to the
/// shared, read-only globals, so scripts can't leak globals into each other.
fn script_env(lua: &Lua, script_instance: Option<InstanceId>) -> mlua::Result<Table> {
    let env = lua.create_table()?;
    let meta = lua.create_table()?;
    meta.set("__index", lua.globals())?;
    env.set_metatable(Some(meta))?;
    if let Some(id) = script_instance {
        env.raw_set(globals::SCRIPT, push_instance(lua, id)?)?;
    }
    // Marked safe, as the reference platform does for each script: Luau then looks built-in
    // globals (math.floor, Vector3.new, ...) up once when the script loads
    // instead of on every use, and the JIT can inline them. Without it every
    // global read went through the fallback metatable, several times slower.
    // (getfenv/setfenv in a script turn this back off by themselves.)
    env.set_safeenv(true);
    Ok(env)
}

/// Compiles `source` (named `name` in errors) into a function that runs in
/// `env`. A script compiled before is copied instead: games often hold
/// hundreds of copies of one script (coins, enemies, doors), and compiling
/// each one, and turning it into machine code, was most of their start.
/// The copy shares the compiled code but has its own environment, so it
/// runs exactly as a freshly compiled one would.
fn load_script(
    lua: &Lua,
    name: &str,
    source: &str,
    env: Table,
    module: bool,
    id: Option<InstanceId>,
) -> mlua::Result<Function> {
    if id.is_some()
        && let Some(hooked) = crate::debugger::source_for(lua, source)
    {
        crate::debugger::install_entry(lua, &env)?;
        if let Ok(func) =
            lua.load(&*hooked).set_name(format!("={name}")).set_environment(env.clone()).into_function()
        {
            return Ok(func);
        }
    }
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    (name, source).hash(&mut hasher);
    let key = hasher.finish();
    let cached = host(lua)
        .compiled
        .borrow()
        .get(&key)
        .filter(|(n, s, _)| n == name && s == source)
        .map(|(.., f)| f.clone());
    if let Some(template) = cached {
        let func = template.deep_clone()?;
        func.set_environment(env)?;
        return Ok(func);
    }
    #[cfg(not(target_arch = "wasm32"))]
    let code = crate::precompile::bytecode(source).or_else(|| crate::kept::bytecode(source).map(Into::into));
    #[cfg(target_arch = "wasm32")]
    let code = crate::precompile::bytecode(source);
    let code = code.or_else(|| crate::compiler().compile(source).ok().map(Into::into));
    #[cfg(not(any(target_arch = "arm", target_arch = "wasm32")))]
    let id = code.as_deref().map(mlua::luau::module_id);
    #[cfg(any(target_arch = "arm", target_arch = "wasm32"))]
    let id: Option<[u8; 16]> = None;
    #[cfg(not(any(target_arch = "arm", target_arch = "wasm32")))]
    let ready = id.as_ref().is_some_and(mlua::luau::native_ready);
    #[cfg(any(target_arch = "arm", target_arch = "wasm32"))]
    let ready = false;
    let later = JIT && module && !ready && !wants_native(source);
    #[cfg(not(any(target_arch = "arm", target_arch = "wasm32")))]
    if later {
        lua.enable_jit(false);
    }
    let chunk = match &code {
        Some(code) => lua.load(&code[..]).set_mode(mlua::chunk::ChunkMode::Binary),
        None => lua.load(source),
    };
    let func = chunk.set_name(format!("={name}")).set_environment(env).into_function();
    #[cfg(not(any(target_arch = "arm", target_arch = "wasm32")))]
    if later {
        lua.enable_jit(true);
    }
    let func = func?;
    // The kept copy never runs, so its environment doesn't matter.
    let template = func.deep_clone()?;
    let host = host(lua);
    if later && let Some(id) = id {
        host.to_compile.borrow_mut().push_back((template.clone(), id));
    }
    let mut compiled = host.compiled.borrow_mut();
    if compiled.len() >= 4096 {
        compiled.clear();
    }
    compiled.insert(key, (name.to_owned(), source.to_owned(), template));
    Ok(func)
}

const JIT: bool = cfg!(not(any(target_arch = "arm", target_arch = "wasm32", target_os = "ios")));

fn compile_some(lua: &Lua) {
    #[cfg(not(any(target_arch = "arm", target_arch = "wasm32")))]
    {
        let began = Instant::now();
        while began.elapsed() < Duration::from_millis(1) {
            let Some((f, id)) = host(lua).to_compile.borrow_mut().pop_front() else { break };
            f.compile_native_as(&id);
        }
    }
    #[cfg(any(target_arch = "arm", target_arch = "wasm32"))]
    let _ = lua;
}

fn wants_native(source: &str) -> bool {
    source.contains("@native")
        || source
            .lines()
            .map(str::trim)
            .take_while(|l| l.is_empty() || l.starts_with("--"))
            .any(|l| l.strip_prefix("--!").is_some_and(|d| d.trim_end() == "native"))
}

/// Runs a chunk as a new thread in its own environment. Errors raised before
/// the script first yields are returned; later ones surface from `step`.
pub(crate) fn run_chunk(
    lua: &Lua,
    script_name: &str,
    source: &str,
    script_instance: Option<InstanceId>,
) -> Result<(), ScriptError> {
    let fail = |err: mlua::Error| ScriptError { script: script_name.to_owned(), message: err.to_string() };
    // A script under an Actor runs in that Actor's lane.
    if let Some(id) = script_instance
        && let Some(lane) = crate::lanes::lane_of_script(lua, id).map_err(fail)?
    {
        return run_chunk(&lane, script_name, source, script_instance);
    }
    let env = script_env(lua, script_instance).map_err(fail)?;
    let func = load_script(lua, script_name, source, env, false, script_instance).map_err(fail)?;
    let thread = lua.create_thread(func).map_err(fail)?;
    if let Some(id) = script_instance {
        host(lua).running_scripts.borrow_mut().insert(id);
    }
    match resume(lua, thread, MultiValue::new(), &Rc::from(script_name), script_instance) {
        Some(err) => Err(err),
        None => Ok(()),
    }
}

pub(crate) fn run_plugin(
    lua: &Lua,
    name: &str,
    source: &str,
    selection: Rc<RefCell<Vec<InstanceId>>>,
) -> Result<(), ScriptError> {
    let fail = |err: mlua::Error| ScriptError { script: name.to_owned(), message: err.to_string() };
    let env = script_env(lua, None).map_err(fail)?;
    let plugin = lua.create_table().map_err(fail)?;
    let get = selection.clone();
    let get_selection = lua
        .create_function(move |lua, _: Value| {
            let list = lua.create_table()?;
            for (i, id) in get.borrow().iter().enumerate() {
                list.raw_set(i + 1, push_instance(lua, *id)?)?;
            }
            Ok(list)
        })
        .map_err(fail)?;
    let set_selection = lua
        .create_function(move |_, (_, list): (Value, Table)| {
            *selection.borrow_mut() = list
                .sequence_values::<Value>()
                .filter_map(Result::ok)
                .filter_map(|v| as_instance(&v))
                .collect();
            Ok(())
        })
        .map_err(fail)?;
    plugin.raw_set("GetSelection", get_selection).map_err(fail)?;
    plugin.raw_set("SetSelection", set_selection).map_err(fail)?;
    plugin.set_readonly(true);
    env.raw_set("plugin", plugin).map_err(fail)?;
    let func =
        lua.load(source).set_name(format!("={name}")).set_environment(env).into_function().map_err(fail)?;
    let thread = lua.create_thread(func).map_err(fail)?;
    match resume(lua, thread, MultiValue::new(), &Rc::from(name), None) {
        Some(err) => Err(err),
        None => Ok(()),
    }
}

/// Runs every enabled `Script` in the workspace and the server script
/// service, in tree order. Scripts elsewhere (in storage, or in GUIs
/// waiting to be copied to players) don't run.
pub(crate) fn run_tree_scripts(lua: &Lua) -> Vec<ScriptError> {
    let roots: Vec<InstanceId> = {
        let host = host(lua);
        let tree = host.tree.borrow();
        [ClassKind::Workspace, ClassKind::ServerScriptService]
            .iter()
            .filter_map(|c| tree.service(*c))
            .collect()
    };
    let mut errors: Vec<ScriptError> =
        roots.into_iter().flat_map(|root| run_scripts_under(lua, root, ClassKind::Script)).collect();
    // Talking to characters through their Dialogs.
    if let Err(err) = run_chunk(lua, "Dialogs", include_str!("dialogs.luau"), None) {
        errors.push(err);
    }
    errors
}

/// Runs every enabled script of `class` under `ancestor` (and `ancestor`
/// itself, if it is one), in tree order.
pub(crate) fn run_scripts_under(lua: &Lua, ancestor: InstanceId, class: ClassKind) -> Vec<ScriptError> {
    let scripts: Vec<(InstanceId, String, String)> = {
        let host = host(lua);
        let tree = host.tree.borrow();
        let itself = (tree.class(ancestor) == Ok(class)).then_some(ancestor);
        itself
            .into_iter()
            .chain(tree.descendants_of_class(ancestor, class))
            .filter(|id| tree.get_bool(*id, Property::Disabled) != Some(true))
            .filter(|id| !host.running_scripts.borrow().contains(id))
            .filter_map(|id| {
                let source = match tree.get(id, Property::Source).ok()? {
                    PropertyValue::String(s) => s,
                    _ => return None,
                };
                Some((id, tree.name(id).ok()?.to_owned(), source))
            })
            .collect()
    };
    scripts
        .into_iter()
        .filter_map(|(id, name, source)| run_chunk(lua, &name, &source, Some(id)).err())
        .collect()
}

/// A script (not a module), which `Enabled` starts and stops.
pub(crate) fn is_script_class(class: ClassKind) -> bool {
    matches!(class, ClassKind::Script | ClassKind::LocalScript)
}

/// Starts or stops a script whose `Enabled` (or `Disabled`) a script set,
/// as the reference platform does: an enabled script where scripts of its kind run starts
/// on the next step, and a disabled one stops where it is.
pub(crate) fn script_toggled(lua: &Lua, id: InstanceId) {
    let host = host(lua);
    let disabled = host.tree.borrow().get_bool(id, Property::Disabled) == Some(true);
    if disabled {
        if host.running_scripts.borrow_mut().remove(&id) {
            stop_script(lua, id);
            crate::lanes::stop_everywhere(lua, id);
        }
        host.to_start.borrow_mut().retain(|s| *s != id);
    } else if !host.running_scripts.borrow().contains(&id) {
        let mut queue = host.to_start.borrow_mut();
        if !queue.contains(&id) {
            queue.push(id);
        }
    }
}

/// Disconnects a script's connections and drops its waiting threads.
pub(crate) fn stop_script(lua: &Lua, id: InstanceId) {
    let gone: Vec<Connection> = {
        let host = host(lua);
        let gone = host.connections.borrow_mut().take_where(|c| c.owner == Some(id));
        host.waiting.borrow_mut().retain(|w| w.owner != Some(id));
        host.lanes.held.borrow_mut().retain(|j| j.owner != Some(id));
        gone
    };
    for conn in gone {
        let _ = lua.remove_registry_value(conn.handler);
    }
}

/// The player whose local scripts run on this computer. A joined computer
/// waits until the host has said which player it is: before that the
/// first player in the list is someone else (the host's own player), whose
/// scripts must never start here.
fn script_owner(lua: &Lua) -> Option<InstanceId> {
    let role = crate::net::role(lua);
    if role == crate::net::NetRole::Client {
        return host(lua).net.borrow().local_player;
    }
    crate::services::local_player(lua)
}

/// Whether a script sits where scripts of its kind run on this computer
/// (see [`script_homes`]).
fn runs_here(
    tree: &playlibre_instance::InstanceTree,
    id: InstanceId,
    role: crate::net::NetRole,
    me: Option<InstanceId>,
) -> bool {
    tree.class(id).is_ok_and(|class| script_homes(tree, id, role, me).contains(&class))
}

/// Queues the scripts that were put where they run (a cloned script
/// parented into the workspace or a player's scripts), so they start on
/// the next step, as they would on the reference platform.
fn queue_moved_scripts(lua: &Lua, changes: &[Change]) {
    // The main VM starts every script (those under Actors in their lanes).
    if host(lua).lanes.is_lane() {
        return;
    }
    let moved: Vec<InstanceId> = changes
        .iter()
        .filter_map(|c| match c {
            Change::Reparented { id, new_parent: Some(_), .. } => Some(*id),
            _ => None,
        })
        .collect();
    if moved.is_empty() {
        return;
    }
    let role = crate::net::role(lua);
    let me = script_owner(lua);
    let host = host(lua);
    let tree = host.tree.borrow();
    let running = host.running_scripts.borrow();
    let mut queue = host.to_start.borrow_mut();
    for root in moved {
        for class in script_homes(&tree, root, role, me) {
            let itself = (tree.class(root) == Ok(class)).then_some(root);
            for id in itself.into_iter().chain(tree.descendants_of_class(root, class)) {
                if !running.contains(&id)
                    && !queue.contains(&id)
                    && tree.get_bool(id, Property::Disabled) != Some(true)
                {
                    queue.push(id);
                }
            }
        }
    }
}

/// Which kinds of script run at `id` on this computer: `Script`s in the
/// workspace or the server script service (not on a joined computer),
/// `LocalScript`s in this computer's player's scripts, GUI, backpack or
/// character.
fn script_homes(
    tree: &playlibre_instance::InstanceTree,
    id: InstanceId,
    role: crate::net::NetRole,
    me: Option<InstanceId>,
) -> smallvec::SmallVec<[ClassKind; 2]> {
    let mut homes = smallvec::SmallVec::new();
    let mut at = tree.parent(id).ok().flatten();
    while let Some(a) = at {
        let Ok(class) = tree.class(a) else { break };
        match class {
            ClassKind::Workspace | ClassKind::ServerScriptService => {
                if role != crate::net::NetRole::Client {
                    homes.push(ClassKind::Script);
                }
                break;
            }
            ClassKind::PlayerScripts | ClassKind::PlayerGui | ClassKind::Backpack => {
                if me.is_some() && tree.parent(a).ok().flatten() == me {
                    homes.push(ClassKind::LocalScript);
                }
                break;
            }
            ClassKind::Model if me.is_some_and(|p| tree.get_ref(p, Property::Character) == Some(a)) => {
                homes.push(ClassKind::LocalScript);
            }
            _ => {}
        }
        at = tree.parent(a).ok().flatten();
    }
    homes
}

/// Starts the scripts enabled since the last step.
fn start_enabled_scripts(lua: &Lua) -> Vec<ScriptError> {
    if host(lua).lanes.is_lane() {
        return Vec::new();
    }
    let queued = std::mem::take(&mut *host(lua).to_start.borrow_mut());
    if queued.is_empty() {
        return Vec::new();
    }
    let role = crate::net::role(lua);
    let me = script_owner(lua);
    let mut errors = Vec::new();
    for id in queued {
        let source = {
            let host = host(lua);
            let tree = host.tree.borrow();
            let alive = tree.exists(id) && !tree.is_destroyed(id).unwrap_or(true);
            if !alive
                || tree.get_bool(id, Property::Disabled) == Some(true)
                || host.running_scripts.borrow().contains(&id)
                || !runs_here(&tree, id, role, me)
            {
                continue;
            }
            match (tree.get(id, Property::Source), tree.name(id)) {
                (Ok(PropertyValue::String(s)), Ok(name)) => (s, name.to_owned()),
                _ => continue,
            }
        };
        if let Err(err) = run_chunk(lua, &source.1, &source.0, Some(id)) {
            errors.push(err);
        }
    }
    errors
}

/// Whether the script that owns a thread or connection still exists.
pub(crate) fn owner_alive(tree: &playlibre_instance::InstanceTree, owner: Option<InstanceId>) -> bool {
    owner.is_none_or(|id| tree.exists(id) && !tree.is_destroyed(id).unwrap_or(true))
}

/// Disconnects everything connected by scripts that have been destroyed
/// (like the old copy of a GUI after a respawn), and drops their waiting threads.
fn stop_destroyed_scripts(lua: &Lua) {
    let gone: Vec<Connection> = {
        let host = host(lua);
        let tree = host.tree.borrow();
        // Nothing destroyed since the last look: no script can have gone.
        if host.destroys_seen.replace(Some(tree.destroy_count())) == Some(tree.destroy_count()) {
            return;
        }
        crate::fast::drop_outdated_lists(lua);
        // Each script looked at once, not each of its (maybe thousands of)
        // connections and waiting threads.
        let mut connections = host.connections.borrow_mut();
        let dead: foldhash::HashSet<InstanceId> =
            connections.owners().filter(|o| !owner_alive(&tree, Some(*o))).collect();
        let gone = if dead.is_empty() {
            Vec::new()
        } else {
            connections.take_where(|c| c.owner.is_some_and(|o| dead.contains(&o)))
        };
        let mut alive = foldhash::HashMap::default();
        host.waiting.borrow_mut().retain(|w| {
            w.owner.is_none_or(|o| *alive.entry(o).or_insert_with(|| owner_alive(&tree, Some(o))))
        });
        gone
    };
    for conn in gone {
        let _ = lua.remove_registry_value(conn.handler);
    }
}

/// Advances the clock, resumes due threads, then fires the frame signal.
/// How long threads resumed from waits may run in one step before the rest
/// are left for the next one.
pub(crate) const RESUME_BUDGET: Duration = Duration::from_millis(4);

/// Heavy work held back this long (seconds) past when it was due runs
/// anyway: game logic waiting on it (a drop onto a belt, the ground near
/// the player) mustn't lag behind by seconds.
pub(crate) const MAX_LATE: f64 = 0.1;

/// A resume this long marks its thread as heavy background work.
pub(crate) const HEAVY_RESUME: Duration = Duration::from_micros(400);

const TIME_ALL: bool = cfg!(not(target_arch = "wasm32"));

const QUICK_RESUME: Duration = Duration::from_micros(50);
const GROUP: usize = 16;

/// The share of a frame waiting threads get while the 3D view is turned off
/// (`Set3dRenderingEnabled(false)`, a loading screen): nobody plays yet, so
/// a long frame costs nothing, and the loading itself (often heavy
/// background work, like building the world) finishes sooner.
pub(crate) const LOADING_BUDGET: Duration = Duration::from_millis(30);

/// The part of a frame's length waiting threads may use while playing, and
/// while a loading screen is up.
const PLAYING_SHARE: f32 = 0.2;
const LOADING_SHARE: f32 = 0.6;

/// How long a frame may spend collecting early (see [`keep_in_limit`]): the
/// least, and how much more just before it would all be collected at once.
const EARLY_COLLECT: Duration = Duration::from_millis(1);
const EARLY_COLLECT_MORE: Duration = Duration::from_millis(3);

/// The collector lets garbage pile up to about twice what is in use before
/// it catches up, which may be more than the limit. So past half the limit
/// it is run early, a little each frame. Only when garbage outruns that is
/// it all collected at once: in a big game that stalls a frame for a tenth
/// of a second or more.
fn keep_in_limit(lua: &Lua) {
    let host = host(lua);
    let (used, limit) = (lua.used_memory(), host.memory_limit.get());
    let first = (limit / 2, limit / 4 * 3);
    if used <= first.0 {
        host.collect_at.set(None);
        return;
    }
    // (A lower limit may have been set since.)
    let (early, all) = host.collect_at.get().filter(|(_, all)| *all < limit).unwrap_or(first);
    if used <= early {
        return;
    }
    if used > all {
        let _ = lua.gc_collect();
        crate::types::drop_spares();
    } else {
        let started = Instant::now();
        let near = (used - early) as f32 / (all - early) as f32;
        let budget = EARLY_COLLECT + EARLY_COLLECT_MORE.mul_f32(near);
        while matches!(lua.gc_step(), Ok(false)) {
            if started.elapsed() > budget {
                return;
            }
        }
    }
    // What is left is mostly in use, so collecting again right away would
    // find little: wait until some of the room left has filled up.
    let left = lua.used_memory();
    let room = limit.saturating_sub(left);
    host.collect_at.set(Some((left + room / 4, (left + room / 8 * 5).max(first.1))));
}

/// Where [`clear_leftovers`] is.
#[derive(Clone, Copy, Default)]
struct Leftovers {
    /// The least in use since it last finished.
    least: usize,
    /// When it may start again, by the game's clock.
    next: f64,
    /// What was in use when it started, while it runs.
    from: Option<usize>,
    /// Whether to look again even if memory hasn't grown: things let go
    /// during the last look, or just after it, are still there.
    again: bool,
}

/// Scripts that use less than this are left alone.
const LEFTOVERS_LEAST: usize = 64 * 1024 * 1024;

/// How long a frame may spend clearing up leftovers.
const LEFTOVERS_BUDGET: Duration = Duration::from_micros(250);

/// How long to wait after clearing up, in seconds: before a second look,
/// and after that.
const LEFTOVERS_SOON: f64 = 10.0;
const LEFTOVERS_LATER: f64 = 60.0;

/// Building a world leaves a lot of garbage, and the collector would only
/// come round to it once scripts have made as much again, which can take
/// many minutes of play. So once memory has grown by a quarter it is
/// collected here, a little each frame.
fn clear_leftovers(lua: &Lua) {
    let host = host(lua);
    let used = lua.used_memory();
    let mut state = host.leftovers.get();
    state.least = state.least.min(used);
    let from = match state.from {
        Some(from) => from,
        None if used < LEFTOVERS_LEAST
            || (!state.again && used < state.least / 4 * 5)
            || host.clock.get() < state.next =>
        {
            host.leftovers.set(state);
            return;
        }
        None => used,
    };
    state.from = Some(from);
    let started = Instant::now();
    while started.elapsed() < LEFTOVERS_BUDGET {
        if !matches!(lua.gc_step(), Ok(false)) {
            let left = lua.used_memory();
            // Until a second look finds little.
            let again = !state.again || left < from / 4 * 3;
            let wait = if again { LEFTOVERS_SOON } else { LEFTOVERS_LATER };
            state = Leftovers { least: left, next: host.clock.get() + wait, from: None, again };
            break;
        }
    }
    host.leftovers.set(state);
}

const DESTROYED_STEP: usize = 256;

/// Counts each destroyed instance as a kilobyte of script garbage.
#[allow(unsafe_code)]
fn collect_destroyed(lua: &Lua) {
    let host = host(lua);
    let owed = host.destroyed_since.get();
    if owed == 0 {
        return;
    }
    let now = owed.min(DESTROYED_STEP);
    host.destroyed_since.set(owed - now);
    unsafe {
        let _ = lua.exec_raw::<()>((), |state| {
            mlua::ffi::lua_gc(state, mlua::ffi::LUA_GCSTEP, now as std::ffi::c_int);
        });
    }
}

#[allow(unsafe_code)]
unsafe extern "C-unwind" {
    fn lua_gccredit(state: *mut mlua::ffi::lua_State, assisted: *mut usize) -> isize;
}

#[allow(unsafe_code)]
fn gc_credit(lua: &Lua) -> (isize, usize) {
    let mut out = (0, 0);
    unsafe {
        let _ = lua.exec_raw::<()>((), |state| {
            out.0 = lua_gccredit(state, &mut out.1);
        });
    }
    out
}

const GC_PACE_LEAST: Duration = Duration::from_micros(500);
const GC_PACE_SHARE: f32 = 0.08;
const GC_PACE_LOADING_SHARE: f32 = 0.25;
const GC_AHEAD_LEAST: usize = 64 * 1024;
const GC_AHEAD_MOST: usize = 8 * 1024 * 1024;
const GC_PACE_STEP: std::ffi::c_int = 16;
const GC_STEP_MUL: std::ffi::c_int = 100;

#[allow(unsafe_code)]
pub(crate) fn set_gc_pace(lua: &Lua) {
    unsafe {
        let _ = lua.exec_raw::<()>((), |state| {
            mlua::ffi::lua_gc(state, mlua::ffi::LUA_GCSETSTEPMUL, GC_STEP_MUL);
        });
    }
}

#[allow(unsafe_code)]
fn pace_collector(lua: &Lua, frame: Duration, loading: bool) {
    let host = host(lua);
    let (mut credit, assisted) = gc_credit(lua);
    let ahead = host.gc_ahead.get();
    let ahead = if assisted > 0 { ahead / 2 * 3 + assisted } else { ahead - ahead / 64 };
    let ahead = ahead.clamp(GC_AHEAD_LEAST, (lua.used_memory() / 8).clamp(GC_AHEAD_LEAST, GC_AHEAD_MOST));
    host.gc_ahead.set(ahead);
    let share = if loading { GC_PACE_LOADING_SHARE } else { GC_PACE_SHARE };
    let budget = GC_PACE_LEAST.max(frame.mul_f32(share));
    let started = Instant::now();
    while credit < ahead as isize && started.elapsed() < budget {
        unsafe {
            let _ = lua.exec_raw::<()>((), |state| {
                mlua::ffi::lua_gc(state, mlua::ffi::LUA_GCSTEP, GC_PACE_STEP);
            });
        }
        credit = gc_credit(lua).0;
    }
}

#[derive(Default)]
struct Group {
    keys: Vec<usize>,
    expected: Duration,
    ran: usize,
}

impl Group {
    fn close(&mut self, lua: &Lua, clock: Instant) -> Instant {
        if self.ran == 0 {
            return clock;
        }
        let host = host(lua);
        let now = Instant::now();
        let began = host.chained.get().unwrap_or(now);
        if now.saturating_duration_since(began) > self.expected + HEAVY_RESUME {
            let mut costs = host.thread_cost.borrow_mut();
            for key in &self.keys {
                costs.remove(key);
            }
        }
        self.keys.clear();
        self.expected = Duration::ZERO;
        self.ran = 0;
        host.chained.set(Some(now));
        now
    }
}

pub(crate) fn step(lua: &Lua, dt: f64) -> Vec<ScriptError> {
    keep_in_limit(lua);
    clear_leftovers(lua);
    collect_destroyed(lua);
    {
        let host = host(lua);
        let tree = host.tree.borrow();
        drop(part_index(host, &tree));
    }
    let now = {
        let host = host(lua);
        host.clock.set(host.clock.get() + dt);
        host.clock.get()
    };
    // Take only threads due now; ones that wait again are parked for a later frame.
    let mut due: Vec<Waiting> = {
        let host = host(lua);
        // Taken out in place: the (often thousands of) threads still
        // asleep stay where they are instead of all moving to a new list
        // every frame.
        if now < host.soonest.get() {
            Vec::new()
        } else {
            let mut soonest = f64::INFINITY;
            let due = host
                .waiting
                .borrow_mut()
                .extract_if(.., |w| {
                    let due = w.resume_at <= now;
                    if !due {
                        soonest = soonest.min(w.resume_at);
                    }
                    due
                })
                .collect();
            host.soonest.set(soonest);
            due
        }
    };
    due.sort_by(|a, b| a.resume_at.total_cmp(&b.resume_at));
    compile_some(lua);
    stop_destroyed_scripts(lua);
    let started = start_enabled_scripts(lua);
    host(lua).errors.borrow_mut().extend(started);
    // Waiting threads get a share of each frame, so that long background work
    // can't stall it (on the reference platform such work runs on the server, another
    // computer, and never holds up the player's frames). Each frame runs at
    // least one piece of heavy work, then only as much more as fits in the
    // share; the rest waits one more frame (first in line then). Quick
    // threads always run.
    let budget_start = Instant::now();
    if host(lua).thread_cost.borrow().len() > 20_000 {
        host(lua).thread_cost.borrow_mut().clear();
    }
    // What a script's last heavy piece cost fades each step, so that a
    // script whose new threads keep being held back (and so never show
    // they are quick) isn't marked heavy for good.
    for cost in host(lua).script_cost.borrow_mut().values_mut() {
        *cost = cost.mul_f32(0.97);
    }
    let mut ran_heavy = false;
    let loading = !crate::RENDERING_3D.load(std::sync::atomic::Ordering::Relaxed);
    // The share is a part of the frame's real length, not a fixed time: on a
    // slower computer frames are longer and fewer, and a fixed few ms a frame
    // starved background work (building the world took minutes there, while
    // on the reference platform it runs on the server at full speed).
    let frame = host(lua)
        .last_step
        .replace(Some(budget_start))
        .map_or(Duration::ZERO, |last| budget_start.duration_since(last).min(Duration::from_millis(100)));
    let frame_len = frame;
    let share = if loading {
        LOADING_BUDGET.max(frame.mul_f32(LOADING_SHARE))
    } else {
        RESUME_BUDGET.max(frame.mul_f32(PLAYING_SHARE))
    };
    // Like the reference platform's scheduler under load: heavy background work gets a
    // share of each frame on average. One long piece (a 12 ms scan, say)
    // still runs whole, but then the next ones wait the frames it
    // borrowed, instead of a long piece running every single frame.
    let mut debt = host(lua).heavy_debt.get().saturating_sub(share);
    let mut clock = budget_start;
    let chain = Chain::start(host(lua));
    host(lua).chained.set(Some(budget_start));
    let mut group = Group::default();
    for w in due {
        let key = match &w.thread {
            Waiter::Thread(t) => t.to_pointer(),
            Waiter::Call(f) => f.to_pointer(),
        } as usize;
        let (expected, known) = {
            let host = host(lua);
            let known = host.thread_cost.borrow().get(&key).copied();
            let expected =
                known.or_else(|| host.script_cost.borrow().get(&w.script).copied()).unwrap_or_default();
            (expected, known.is_some())
        };
        let heavy = expected > HEAVY_RESUME;
        let over = ran_heavy && clock.duration_since(budget_start) + expected > share;
        let late = now - w.resume_at > MAX_LATE;
        if heavy
            && !w.parallel
            && !w.in_parallel
            && !late
            && !host(lua).steady.get()
            && (over || !debt.is_zero())
        {
            queue_wait(host(lua), w);
            continue;
        }
        ran_heavy |= heavy;
        // A destroyed script's threads stop where they are.
        if !owner_alive(&host(lua).tree.borrow(), w.owner) {
            continue;
        }
        // A thread that waited in parallel code goes on in the parallel phase.
        if w.in_parallel {
            let args: MultiValue = match w.args {
                Some(args) => args.into_iter().collect(),
                None => std::iter::once(Value::Number(now - w.since)).collect(),
            };
            let made = match w.thread {
                Waiter::Thread(t) => Ok(t),
                Waiter::Call(f) => lua.create_thread(f),
            };
            let thread = match made {
                Ok(t) => t,
                Err(err) => {
                    host(lua)
                        .errors
                        .borrow_mut()
                        .push(ScriptError { script: w.script.to_string(), message: err.to_string() });
                    continue;
                }
            };
            host(lua).lanes.parallel.borrow_mut().push(crate::lanes::Job {
                thread,
                args,
                script: w.script,
                owner: w.owner,
                since: now,
                message: false,
            });
            continue;
        }
        let (made, spare) = match w.thread {
            Waiter::Thread(t) => (Ok(t), false),
            Waiter::Call(f) => (spare_thread(lua, &f), true),
        };
        let thread = match made {
            Ok(t) => t,
            Err(err) => {
                host(lua)
                    .errors
                    .borrow_mut()
                    .push(ScriptError { script: w.script.to_string(), message: err.to_string() });
                continue;
            }
        };
        let args: MultiValue = match w.args {
            Some(args) => args.into_iter().collect(),
            None => std::iter::once(Value::Number(now - w.since)).collect(),
        };
        let untimed = !TIME_ALL && known && expected < QUICK_RESUME;
        if !untimed || group.ran == GROUP {
            clock = group.close(lua, clock);
        }
        host(lua).untimed.set(untimed);
        let failed = resume(lua, thread.clone(), args, &w.script, w.owner);
        host(lua).untimed.set(false);
        if untimed {
            group.ran += 1;
            if thread.is_resumable() {
                group.keys.push(key);
                group.expected += expected;
            } else {
                host(lua).thread_cost.borrow_mut().remove(&key);
            }
            clock += expected;
            match failed {
                Some(err) => host(lua).errors.borrow_mut().push(err),
                None if spare && thread.is_finished() => keep_spare(lua, thread),
                None => {}
            }
            continue;
        }
        let took;
        (clock, took) = host(lua).last_resume.get();
        if thread.is_resumable() {
            host(lua).thread_cost.borrow_mut().insert(thread.to_pointer() as usize, took);
        } else {
            host(lua).thread_cost.borrow_mut().remove(&key);
        }
        match failed {
            Some(err) => host(lua).errors.borrow_mut().push(err),
            None if spare && thread.is_finished() => keep_spare(lua, thread),
            None => {}
        }
        ran_heavy |= took > HEAVY_RESUME;
        if heavy || took > HEAVY_RESUME {
            debt += took.saturating_sub(share);
        }
        {
            let host = host(lua);
            let mut costs = host.script_cost.borrow_mut();
            // A script's heavy pieces keep it marked heavy for a while,
            // even when quick waits of the same script run in between.
            match costs.get_mut(&w.script) {
                Some(c) => *c = took.max(c.mul_f32(0.9)),
                None => {
                    costs.insert(w.script.clone(), took);
                }
            }
        }
    }
    group.close(lua, clock);
    drop(chain);
    host(lua).heavy_debt.set(debt.min(Duration::from_millis(250)));
    step_tweens(lua, dt);
    let frame = || Ok(std::iter::once(Value::Number(dt)).collect());
    fire(lua, SignalKind::PreAnimation, frame);
    crate::animation::step(lua);
    crate::services::step_debris(lua, now);
    fire(lua, SignalKind::Stepped, || Ok([Value::Number(now), Value::Number(dt)].into_iter().collect()));
    fire(lua, SignalKind::PreSimulation, frame);
    fire(lua, SignalKind::PostSimulation, frame);
    fire(lua, SignalKind::Heartbeat, frame);
    pace_collector(lua, frame_len, loading);
    take_errors(lua)
}

/// Fires RenderStepped, after the Changed events of the rest of the step,
/// so what a handler marks there is put right before the frame is drawn.
pub(crate) fn render_step(lua: &Lua, dt: f64) -> Vec<ScriptError> {
    let frame = || Ok(std::iter::once(Value::Number(dt)).collect());
    run_render_steps(lua, dt);
    fire(lua, SignalKind::PreRender, frame);
    fire(lua, SignalKind::RenderStepped, frame);
    crate::styles::step(lua, host(lua).clock.get());
    // Last, so pictures drawn in this frame's Heartbeat or RenderStepped
    // show this frame, together with the moves and turns of the labels
    // around them made in the same handlers. (Sent before those events,
    // a minimap showed last frame's map under this frame's markers and
    // scroll, and jumped back and forth: it flickered.)
    let _ = crate::lenient::flush_drawn(lua);
    take_errors(lua)
}

/// Fires an instance event with one instance argument.
pub(crate) fn fire_with_instance(lua: &Lua, signal: SignalKind, arg: InstanceId) -> Vec<ScriptError> {
    fire(lua, signal, || Ok(std::iter::once(Value::UserData(push_instance(lua, arg)?)).collect()));
    take_errors(lua)
}

/// Fires an instance event with no arguments.
pub(crate) fn fire_plain(lua: &Lua, signal: SignalKind) -> Vec<ScriptError> {
    fire(lua, signal, || Ok(MultiValue::new()));
    take_errors(lua)
}

/// Fires change events for everything in `changes` that a script is listening to.
pub(crate) fn fire_changes(lua: &Lua, changes: &[Change]) -> Vec<ScriptError> {
    crate::styles::note(lua, changes);
    queue_moved_scripts(lua, changes);
    let errors = fire_heard_changes(lua, changes);
    forget_destroyed(lua, changes);
    errors
}

/// Disconnects every connection to the signals `gone` picks.
pub(crate) fn disconnect_where(lua: &Lua, gone: impl Fn(SignalKind) -> bool) {
    let gone = host(lua).connections.borrow_mut().take_where(|c| gone(c.signal));
    for conn in gone {
        let _ = lua.remove_registry_value(conn.handler);
    }
}

/// Like the reference platform, a destroyed instance's events are disconnected (after its
/// `Destroying` fired), and what scripts kept on it is let go.
fn forget_destroyed(lua: &Lua, changes: &[Change]) {
    let mut dead: Vec<InstanceId> = Vec::new();
    for change in changes {
        if let Change::Destroyed(id) = change {
            dead.push(*id);
        }
    }
    if dead.is_empty() {
        return;
    }
    host(lua).destroyed_since.set(host(lua).destroyed_since.get() + dead.len());
    {
        let mut poses = host(lua).server_poses.borrow_mut();
        if !poses.is_empty() {
            for id in &dead {
                poses.remove(id);
            }
        }
        let mut anchors = host(lua).server_anchors.borrow_mut();
        if !anchors.is_empty() {
            for id in &dead {
                anchors.remove(id);
            }
        }
    }
    let gone: Vec<Connection> = {
        let mut connections = host(lua).connections.borrow_mut();
        let mut gone = Vec::new();
        for id in &dead {
            connections.take_target(*id, &mut gone);
        }
        gone
    };
    for conn in gone {
        let _ = lua.remove_registry_value(conn.handler);
    }
    forget_tweens(lua);
    crate::lenient::forget(lua, &dead);
    crate::fast::forget_signals(lua, &dead);
}

fn fire_heard_changes(lua: &Lua, changes: &[Change]) -> Vec<ScriptError> {
    // What was set since the last batch is in this one.
    let mut heard = std::mem::take(&mut *host(lua).values_heard.borrow_mut());
    let (any_watched, tags_heard, tools_heard) = {
        let host = host(lua);
        let conns = host.connections.borrow();
        (!conns.watched.is_empty(), conns.tags > 0, conns.tools > 0)
    };
    let sets_heard = host(lua).tag_sets_heard.get();
    if !any_watched
        && !tags_heard
        && !tools_heard
        && !sets_heard
        && !changes.iter().any(|c| matches!(c, Change::ValueChanged(_)))
    {
        return Vec::new();
    }
    // CollectionService.TagAdded fires when the first instance in the game
    // gets a tag, and TagRemoved when the last one loses it.
    let tag_set = |tag: &str, added: bool| {
        if !sets_heard {
            return;
        }
        let count = host(lua).tree.borrow().tagged_shared(tag).len();
        if (added && count == 1) || (!added && count == 0) {
            let event = if added { "TagAdded" } else { "TagRemoved" };
            let args = lua.create_string(tag).map(|t| MultiValue::from_iter([Value::String(t)]));
            if let Err(err) =
                args.and_then(|a| crate::lenient::fire_service_event(lua, "CollectionService", event, a))
            {
                host(lua)
                    .errors
                    .borrow_mut()
                    .push(ScriptError { script: event.to_owned(), message: err.to_string() });
            }
        }
    };
    let host = host(lua);
    let watched = |id: &InstanceId| host.connections.borrow().is_watched(id);
    let heard_at =
        |id: InstanceId, signal: fn(InstanceId) -> SignalKind| host.connections.borrow().is_heard(id, signal);
    let first = host.tree.borrow().changes_taken().saturating_sub(changes.len() as u64);
    let at = Cell::new(first);
    let with_instance = |signal: SignalKind, id: InstanceId| {
        fire_change(lua, at.get(), signal, || {
            Ok(std::iter::once(Value::UserData(push_instance(lua, id)?)).collect())
        });
    };
    // Changes are heard after the fact, against the tree as it is now: a
    // folder parented and then filled in the same frame already holds its
    // parts when its move is heard. Parts that are moved themselves later in
    // the batch are announced by their own move, not the folder's.
    // (And each instance is announced to an ancestor once a batch: a clone's
    // parts are put in it before it's parented, so both moves would.)
    let mut announced: foldhash::HashSet<(bool, InstanceId, InstanceId)> = foldhash::HashSet::default();
    let mut moves_left: foldhash::HashMap<InstanceId, usize> = foldhash::HashMap::default();
    for change in changes {
        if let Change::Reparented { id, .. } = change {
            *moves_left.entry(*id).or_default() += 1;
        }
    }
    for (i, change) in changes.iter().enumerate() {
        at.set(first + i as u64);
        match change {
            Change::PropertyChanged { id, property } if watched(id) => {
                let name = names::property_name(*property);
                // A value object's Changed hears only its Value, and passes
                // the new value; everything else passes the property's name.
                let class = host.tree.borrow().class(*id).ok();
                if class.is_some_and(is_value_object) {
                    let fired =
                        name == "Value" && heard.get_mut(id).filter(|n| **n > 0).map(|n| *n -= 1).is_some();
                    if name == "Value" && !fired {
                        fire_change(lua, at.get(), SignalKind::Changed(*id), || {
                            let object = push_instance(lua, *id)?;
                            Ok(std::iter::once(object.get::<Value>(name)?).collect())
                        });
                    }
                } else {
                    fire_change(lua, at.get(), SignalKind::Changed(*id), || {
                        Ok(std::iter::once(Value::String(lua.create_string(name)?)).collect())
                    });
                }
                fire_change(lua, at.get(), SignalKind::PropertyChanged(*id, *property), || {
                    Ok(MultiValue::new())
                });
                // A new CFrame is a new position and a new turn, one after
                // the other: one event for both.
                let turned_too = *property == Property::Orientation
                    && i.checked_sub(1).is_some_and(|before| {
                        changes[before] == Change::PropertyChanged { id: *id, property: Property::Position }
                    });
                let moved = matches!(property, Property::Position | Property::Orientation);
                if moved && !turned_too && class.is_some_and(|c| c.has_property(Property::Orientation)) {
                    fire_change(lua, at.get(), SignalKind::Changed(*id), || {
                        Ok(std::iter::once(Value::String(lua.create_string("CFrame")?)).collect())
                    });
                    fire_change(lua, at.get(), SignalKind::CFrameChanged(*id), || Ok(MultiValue::new()));
                }
                if *property == Property::Health {
                    let health = host.tree.borrow().get_number(*id, Property::Health);
                    if let Some(health) = health {
                        fire_change(lua, at.get(), SignalKind::HealthChanged(*id), || {
                            Ok(std::iter::once(Value::Number(health)).collect())
                        });
                    }
                }
            }
            Change::Reparented { id, old_parent, new_parent } => {
                if let Some(n) = moves_left.get_mut(id) {
                    *n = n.saturating_sub(1);
                }
                if let Some(parent) = old_parent
                    && heard_at(*parent, SignalKind::ChildRemoved)
                {
                    with_instance(SignalKind::ChildRemoved(*parent), *id);
                }
                if let Some(parent) = new_parent
                    && heard_at(*parent, SignalKind::ChildAdded)
                {
                    with_instance(SignalKind::ChildAdded(*parent), *id);
                }
                // Everything moved (the instance and what's inside it) left the
                // old parent's ancestors and arrived in the new parent's.
                let (moved, left, arrived) = {
                    let tree = host.tree.borrow();
                    let connections = host.connections.borrow();
                    let up = |from: &Option<InstanceId>, signal: fn(InstanceId) -> SignalKind| {
                        let mut chain = Vec::new();
                        let mut at = *from;
                        while let Some(a) = at {
                            if connections.is_heard(a, signal) {
                                chain.push(a);
                            }
                            at = tree.parent(a).ok().flatten();
                        }
                        chain
                    };
                    let left = up(old_parent, SignalKind::DescendantRemoving);
                    let mut arrived = up(new_parent, SignalKind::DescendantAdded);
                    // Put into something that is itself moved later in the
                    // batch (a clone's parts): that move announces it, after
                    // the clone itself.
                    let mut at = new_parent.filter(|_| !arrived.is_empty());
                    while let Some(a) = at {
                        if moves_left.get(&a).is_some_and(|n| *n > 0) {
                            arrived.clear();
                            break;
                        }
                        at = tree.parent(a).ok().flatten();
                    }
                    let mut moved = vec![*id];
                    // Nobody to tell about what is inside: no need to look.
                    if !left.is_empty() || !arrived.is_empty() || connections.ancestry > 0 {
                        let _ = tree.descendants_into(*id, &mut moved);
                    }
                    (moved, left, arrived)
                };
                // The instance and everything inside it that listens hears
                // that its ancestry changed.
                let listening: Vec<InstanceId> = {
                    let connections = host.connections.borrow();
                    if connections.ancestry == 0 {
                        Vec::new()
                    } else {
                        moved
                            .iter()
                            .copied()
                            .filter(|i| connections.is_heard(*i, SignalKind::AncestryChanged))
                            .collect()
                    }
                };
                for item in listening {
                    fire_change(lua, at.get(), SignalKind::AncestryChanged(item), || {
                        let parent = match new_parent {
                            Some(p) => Value::UserData(push_instance(lua, *p)?),
                            None => Value::Nil,
                        };
                        Ok([Value::UserData(push_instance(lua, *id)?), parent].into_iter().collect())
                    });
                }
                let moved: Vec<InstanceId> = moved
                    .into_iter()
                    .filter(|item| item == id || moves_left.get(item).is_none_or(|n| *n == 0))
                    .collect();
                for &ancestor in &left {
                    for &item in &moved {
                        if announced.insert((false, ancestor, item)) {
                            with_instance(SignalKind::DescendantRemoving(ancestor), item);
                        }
                    }
                }
                for &ancestor in &arrived {
                    for &item in &moved {
                        if announced.insert((true, ancestor, item)) {
                            with_instance(SignalKind::DescendantAdded(ancestor), item);
                        }
                    }
                }
                if tools_heard {
                    let (is_tool, from, to) = {
                        let tree = host.tree.borrow();
                        let held = |p: &Option<InstanceId>| p.is_some_and(|p| is_character(&tree, p));
                        (tree.class(*id) == Ok(ClassKind::Tool), held(old_parent), held(new_parent))
                    };
                    if is_tool && from && !to {
                        fire_change(lua, at.get(), SignalKind::ToolUnequipped(*id), || Ok(MultiValue::new()));
                    }
                    if is_tool && to && !from {
                        fire_change(lua, at.get(), SignalKind::ToolEquipped(*id), || {
                            Ok(std::iter::once(Value::UserData(lua.create_userdata(crate::items::Mouse)?))
                                .collect())
                        });
                    }
                }
            }
            Change::ValueChanged(id) => {
                // Set by a script here, it was heard right then. Otherwise
                // the server or another Actor's script set it.
                if heard.get_mut(id).filter(|n| **n > 0).map(|n| *n -= 1).is_some() {
                    continue;
                }
                if watched(id) {
                    fire(lua, SignalKind::Changed(*id), || {
                        let object = push_instance(lua, *id)?;
                        Ok(std::iter::once(object.get::<Value>("Value")?).collect())
                    });
                }
                if crate::lenient::has_kept(lua, *id) {
                    let _ = crate::lenient::fire_changed(lua, *id, "Value");
                }
            }
            Change::AttributeChanged { id, name } if watched(id) => {
                fire_change(lua, at.get(), SignalKind::AttributeChanged(*id), || {
                    Ok(std::iter::once(Value::String(lua.create_string(name)?)).collect())
                });
                if let Some(n) = interned(lua, name) {
                    fire_change(lua, at.get(), SignalKind::AttributeNamedChanged(*id, n), || {
                        Ok(MultiValue::new())
                    });
                }
            }
            Change::TagHere { id, tag, here } if tags_heard || sets_heard => {
                tag_set(tag, *here);
                if let Some(n) = interned(lua, tag).filter(|_| tags_heard) {
                    with_instance(
                        if *here { SignalKind::TagAdded(n) } else { SignalKind::TagRemoved(n) },
                        *id,
                    );
                }
            }
            Change::Destroyed(id) if watched(id) => {
                fire_change(lua, at.get(), SignalKind::Destroying(*id), || Ok(MultiValue::new()));
            }
            _ => {}
        }
    }
    take_errors(lua)
}

/// Fires `MouseEnter` (or, when `entered` is false, `MouseLeave`) on a GUI object.
pub(crate) fn mouse_over(lua: &Lua, object: InstanceId, entered: bool) -> Vec<ScriptError> {
    let signal = if entered { SignalKind::MouseEnter(object) } else { SignalKind::MouseLeave(object) };
    crate::styles::gui_state(lua, object, if entered { "Hover" } else { "Idle" });
    let (x, y) = host(lua).mouse_at.get();
    fire(lua, signal, || (x, y).into_lua_multi(lua));
    take_errors(lua)
}

/// The left mouse button went down (or up) on a GUI button.
pub(crate) fn press_button(lua: &Lua, button: InstanceId, down: bool) -> Vec<ScriptError> {
    let key = if down { "MouseButton1Down" } else { "MouseButton1Up" };
    crate::styles::gui_state(lua, button, if down { "Press" } else { "Hover" });
    let _ = crate::lenient::fire_mouse(lua, button, key);
    take_errors(lua)
}

/// The right mouse button went down (or up) on a GUI button.
pub(crate) fn press_button2(lua: &Lua, button: InstanceId, down: bool) -> Vec<ScriptError> {
    let key = if down { "MouseButton2Down" } else { "MouseButton2Up" };
    let _ = crate::lenient::fire_mouse(lua, button, key);
    take_errors(lua)
}

/// The right mouse button went down and up on the same GUI button.
pub(crate) fn click_button2(lua: &Lua, button: InstanceId) -> Vec<ScriptError> {
    let _ = crate::lenient::fire_event(lua, button, "MouseButton2Click", MultiValue::new());
    let _ = crate::lenient::fire_event(lua, button, "SecondaryActivated", MultiValue::new());
    take_errors(lua)
}

/// Fires a GUI object's `InputChanged` for the mouse moving or its wheel
/// turning, then `MouseMoved` or `MouseWheelForward`/`MouseWheelBackward`
/// with where the mouse is.
pub(crate) fn gui_input_changed(
    lua: &Lua,
    object: InstanceId,
    change: crate::InputChange,
) -> Vec<ScriptError> {
    let args = lua
        .create_userdata(crate::services::ChangedInput(change))
        .map(|o| std::iter::once(Value::UserData(o)).collect());
    if let Err(err) = args.and_then(|a| crate::lenient::fire_event(lua, object, "InputChanged", a)) {
        host(lua)
            .errors
            .borrow_mut()
            .push(ScriptError { script: "InputChanged".to_owned(), message: err.to_string() });
    }
    let key = match change {
        crate::InputChange::Movement { .. } => "MouseMoved",
        crate::InputChange::Wheel(notches) if notches > 0.0 => "MouseWheelForward",
        crate::InputChange::Wheel(notches) if notches < 0.0 => "MouseWheelBackward",
        crate::InputChange::Wheel(_) | crate::InputChange::Pad { .. } => return take_errors(lua),
    };
    let _ = crate::lenient::fire_mouse(lua, object, key);
    take_errors(lua)
}

/// Fires a GUI object's `InputBegan` (or `InputEnded`) for a mouse button.
pub(crate) fn gui_input(
    lua: &Lua,
    object: InstanceId,
    input: crate::UserInput,
    began: bool,
) -> Vec<ScriptError> {
    let key = if began { "InputBegan" } else { "InputEnded" };
    let args = lua
        .create_userdata(crate::services::InputObject(input, began))
        .map(|o| std::iter::once(Value::UserData(o)).collect());
    if let Err(err) = args.and_then(|a| crate::lenient::fire_event(lua, object, key, a)) {
        host(lua).errors.borrow_mut().push(ScriptError { script: key.to_owned(), message: err.to_string() });
    }
    take_errors(lua)
}

/// Fires `player.CharacterAppearanceLoaded(model)`.
pub(crate) fn appearance_loaded(lua: &Lua, player: InstanceId, model: InstanceId) -> Vec<ScriptError> {
    let key = names::character::APPEARANCE_LOADED_EVENT;
    let args = push_instance(lua, model).map(|m| std::iter::once(Value::UserData(m)).collect());
    if let Err(err) = args.and_then(|a| crate::lenient::fire_event(lua, player, key, a)) {
        host(lua).errors.borrow_mut().push(ScriptError { script: key.to_owned(), message: err.to_string() });
    }
    take_errors(lua)
}

/// Fires a text button's click events.
pub(crate) fn click_button(lua: &Lua, button: InstanceId) -> Vec<ScriptError> {
    fire(lua, SignalKind::ButtonClicked(button), || Ok(MultiValue::new()));
    fire(lua, SignalKind::ButtonActivated(button), || {
        (crate::services::InputObject(crate::UserInput::MouseButton1, false), 0).into_lua_multi(lua)
    });
    take_errors(lua)
}

/// Fires `part.TouchEnded(other)`.
pub(crate) fn fire_touch_ended(lua: &Lua, part: InstanceId, other: InstanceId) -> Vec<ScriptError> {
    fire(lua, SignalKind::TouchEnded(part), || {
        Ok(std::iter::once(Value::UserData(push_instance(lua, other)?)).collect())
    });
    take_errors(lua)
}

/// Fires `part.Touched(other)`.
/// Adds the parts with a `Touched` or `TouchEnded` connection to `out`.
pub(crate) fn touch_listeners(lua: &Lua, out: &mut Vec<InstanceId>) {
    out.extend(host(lua).connections.borrow().touch.keys().copied());
}

pub(crate) fn fire_touched(lua: &Lua, part: InstanceId, other: InstanceId) -> Vec<ScriptError> {
    fire(lua, SignalKind::Touched(part), || {
        Ok(std::iter::once(Value::UserData(push_instance(lua, other)?)).collect())
    });
    take_errors(lua)
}

/// Where the functions given to `game:BindToClose` are kept.
pub(crate) const CLOSE_KEY: &str = "playlibre.bind_to_close";
const CLOSING: &str = "BindToClose";

/// Shuts the game down as the reference platform does: every function given to
/// `game:BindToClose` runs, and the game keeps going (up to 30 seconds of
/// game time, as on the reference platform) until they have all finished.
pub(crate) fn close(lua: &Lua) -> Vec<ScriptError> {
    let game = host(lua).tree.borrow().root();
    let _ = crate::lenient::fire_event(lua, game, "Close", MultiValue::new());
    let funcs: Vec<Function> = match lua.named_registry_value::<Value>(CLOSE_KEY) {
        Ok(Value::Table(t)) => t.sequence_values::<Function>().filter_map(Result::ok).collect(),
        _ => Vec::new(),
    };
    for f in funcs {
        if let Err(err) = spawn(lua, f, MultiValue::new(), CLOSING, None) {
            host(lua)
                .errors
                .borrow_mut()
                .push(ScriptError { script: CLOSING.into(), message: err.to_string() });
        }
    }
    let mut errors = take_errors(lua);
    // Saves started by leaving players, or that wait a moment first, get
    // to finish: run on until saved data has stayed the same a while.
    let mut data = host(lua).data.borrow().clone();
    let mut still = 0;
    for _ in 0..300 {
        let closing = host(lua).waiting.borrow().iter().any(|w| &*w.script == CLOSING);
        if !closing && (still >= 20 || host(lua).waiting.borrow().is_empty()) {
            break;
        }
        errors.extend(step(lua, 0.1));
        let now = host(lua).data.borrow().clone();
        if now == data {
            still += 1;
        } else {
            data = now;
            still = 0;
        }
    }
    errors
}

pub(crate) fn take_errors(lua: &Lua) -> Vec<ScriptError> {
    std::mem::take(&mut *host(lua).errors.borrow_mut())
}

pub(crate) fn take_output(lua: &Lua) -> Vec<OutputLine> {
    std::mem::take(&mut *host(lua).output.borrow_mut())
}

pub(crate) fn connection_count(lua: &Lua) -> usize {
    host(lua).connections.borrow().len()
}

pub(crate) fn waiting_count(lua: &Lua) -> usize {
    host(lua).waiting.borrow().len()
}

pub(crate) fn clock(lua: &Lua) -> f64 {
    host(lua).clock.get()
}
