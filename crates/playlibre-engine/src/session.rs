//! A play session: what runs between pressing Play and Stop.

use playlibre_instance::{
    ClassKind, EnumValue, InstanceId, InstanceTree, KeyCode, Property, PropertyValue, Rotation, Vec3,
};
use playlibre_script::{
    MouseRay, MoveRequest, NetRole, OutputLevel, ScriptRuntime, SharedTree, UserInput, VelocityRequest, names,
};

use crate::character::{Character, CharacterInput, Newest};
use crate::physics::Physics;

/// How long a character stays dead before respawning, in seconds, unless
/// the players service's `RespawnTime` says otherwise.
pub const RESPAWN_DELAY: f32 = 5.0;

/// Seconds after joining before a player's first character appears by
/// itself. Like the reference platform, where it waits for the player's game to load: the
/// place's scripts get to run first, and one that turns
/// `CharacterAutoLoads` off in that time spawns the character itself.
pub const FIRST_SPAWN_DELAY: f32 = 0.5;

/// Seconds a character waits for the look its player chose before
/// `CharacterAppearanceLoaded` fires anyway (with the usual look). A joined
/// player's look comes over the network a moment after them, and an
/// account's look once the Hub answers.
pub const APPEARANCE_WAIT: f32 = 4.0;
/// The name of the local player, unless [`set_local_player_name`] gave
/// another (the app uses the player's account name).
pub const LOCAL_PLAYER_NAME: &str = "Player1";

thread_local! {
    static LOCAL_NAME: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

/// Names this computer's player in the sessions this thread starts from now
/// on (play tests and hosted games), such as the account's name. `None`
/// (or a blank name) goes back to [`LOCAL_PLAYER_NAME`].
pub fn set_local_player_name(name: Option<&str>) {
    let name = name.map(str::trim).filter(|n| !n.is_empty()).map(str::to_owned);
    LOCAL_NAME.with(|local| *local.borrow_mut() = name);
}

thread_local! {
    static JOIN_DATA: std::cell::RefCell<Option<playlibre_instance::serde_json::Value>> =
        const { std::cell::RefCell::new(None) };
}

thread_local! {
    static NEXT_DEVICES: std::cell::Cell<Option<playlibre_script::Devices>> = const { std::cell::Cell::new(None) };
}

/// What the player plays with, for the next session this thread starts,
/// so scripts see it from their first line. It is used once.
pub fn set_next_devices(devices: Option<playlibre_script::Devices>) {
    NEXT_DEVICES.with(|n| n.set(devices));
}

thread_local! {
    static NEXT_BREAKPOINTS: std::cell::RefCell<Option<Breakpoints>> = const { std::cell::RefCell::new(None) };
}

pub type Breakpoints = std::collections::HashMap<InstanceId, std::collections::BTreeSet<u32>>;

pub fn set_next_breakpoints(breakpoints: Option<Breakpoints>) {
    NEXT_BREAKPOINTS.with(|n| *n.borrow_mut() = breakpoints);
}

thread_local! {
    static NEXT_IDENTITY: std::cell::RefCell<Option<playlibre_script::GameIdentity>> =
        const { std::cell::RefCell::new(None) };
}

/// Which game, place and server the next session this thread starts is,
/// for `game.PlaceId` and the like in its scripts from the very start. It
/// is used once.
pub fn set_next_game_identity(identity: Option<playlibre_script::GameIdentity>) {
    NEXT_IDENTITY.with(|n| *n.borrow_mut() = identity);
}

/// What the next game this thread joins is told this player arrives with,
/// after a teleport: `{"from": <place id>, "data": <teleport data>}`. It is
/// used once.
pub fn set_next_join_data(join: Option<playlibre_instance::serde_json::Value>) {
    JOIN_DATA.with(|j| *j.borrow_mut() = join);
}

pub(crate) fn take_next_join_data() -> Option<playlibre_instance::serde_json::Value> {
    JOIN_DATA.with(|j| j.borrow_mut().take())
}

/// The `UserId` a proved key starts out with: the same on every server, so
/// saved data (kept by `UserId`) follows them from one server to the next.
/// The Hub knows the `UserId` of an account that has moved to another key.
/// Always above the ones counted out to players without a proved key.
pub fn user_id_for_key(player_id: &str) -> i64 {
    // FNV-1a: stable across builds and computers.
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in player_id.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    // Under 2^53, so a Luau number holds it exactly.
    1_000_000_000 + (hash % (1 << 52)) as i64
}

/// The join data a teleported player brought, as scripts see it.
pub(crate) fn join_data_of(join: &playlibre_instance::serde_json::Value) -> playlibre_script::JoinData {
    playlibre_script::JoinData {
        source_place_id: join.get("from").and_then(|f| f.as_i64()).unwrap_or(0),
        data: join.get("data").filter(|d| !d.is_null()).cloned(),
    }
}

/// Who this computer's player is in a session started now.
pub fn local_player_name() -> String {
    LOCAL_NAME.with(|local| local.borrow().clone()).unwrap_or_else(|| LOCAL_PLAYER_NAME.to_owned())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogLevel {
    Info,
    Warn,
    Error,
}

/// The most `PlayLocalSound` copies kept waiting to be played.
const MOST_LOCAL_SOUNDS: usize = 64;
const MOST_SOUND_RESTARTS: usize = 1024;
pub(crate) const MOST_EMITS: usize = 4096;

pub(crate) fn keep_newest<T>(list: &mut Vec<T>, most: usize) {
    let extra = list.len().saturating_sub(most);
    list.drain(..extra);
}

/// A line for the output panel.
#[derive(Debug, Clone, PartialEq)]
pub struct LogEntry {
    pub level: LogLevel,
    /// Seconds of game time when it happened.
    pub time: f64,
    pub text: String,
}

/// The proximity prompt the player can use right now.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ActivePrompt {
    pub prompt: InstanceId,
    /// The part it is in, which the prompt is drawn beside.
    pub part: InstanceId,
    pub key: KeyCode,
    /// How far through holding the key the player is, 0 to 1.
    pub progress: f32,
}

/// A prompt key being held down.
#[derive(Debug, Clone, Copy)]
pub(crate) struct PromptHold {
    prompt: InstanceId,
    key: KeyCode,
    held: f32,
    triggered: bool,
}

/// An explosion's flash, for drawing.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Blast {
    pub position: Vec3,
    pub radius: f32,
    /// Seconds since it went off.
    pub age: f32,
}

/// How long an explosion's flash lasts, in seconds.
pub const BLAST_TIME: f32 = 0.6;
/// Destroyed instances are freed once every this many of a 60th of a
/// second (see `PlaySession::tidy`).
const TIDY_EVERY: u32 = 300;
/// How many of those steps share the work of finding them (the first ones),
/// and how many that of freeing them (the last ones).
const TIDY_SPREAD: u32 = 100;

/// Seconds after a jump sound before another jump makes one.
const JUMP_QUIET: f32 = 0.35;

const MAX_HELD_PROMPTS: usize = 16;

/// How fast the `n`th jump sound plays: a little higher or lower each time.
fn jump_pitch(n: u32) -> f64 {
    let h = n.wrapping_mul(0x9e37_79b9).rotate_left(13).wrapping_mul(0x85eb_ca6b);
    0.92 + 0.16 * (h >> 8) as f64 / (1u32 << 24) as f64
}

/// The number keys that pick hotbar slots 1 to 9.
const SLOT_KEYS: [KeyCode; 9] = [
    KeyCode::One,
    KeyCode::Two,
    KeyCode::Three,
    KeyCode::Four,
    KeyCode::Five,
    KeyCode::Six,
    KeyCode::Seven,
    KeyCode::Eight,
    KeyCode::Nine,
];

/// What a character moves on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Footing {
    Air,
    #[default]
    Ground,
    Climb,
    Water,
}

impl Footing {
    pub(crate) fn of(tree: &InstanceTree, physics: &Physics, c: Character) -> Self {
        if physics.is_climbing(c.root) {
            Self::Climb
        } else if physics.is_in_water(c.root) {
            Self::Water
        } else if c.stands(tree, physics) {
            Self::Ground
        } else {
            Self::Air
        }
    }

    pub(crate) fn from_number(n: u64) -> Self {
        match n {
            1 => Self::Ground,
            2 => Self::Climb,
            3 => Self::Water,
            _ => Self::Air,
        }
    }
}

/// One player in the game, and what the session keeps track of for them.
#[derive(Debug)]
pub(crate) struct Avatar {
    pub(crate) player: InstanceId,
    /// Their GUI container. A player on another computer has an empty one
    /// here: their GUIs run on their computer.
    pub(crate) gui: Option<InstanceId>,
    /// Their tool container.
    pub(crate) backpack: Option<InstanceId>,
    /// Their tools in hotbar order (slot 1 first).
    pub(crate) hotbar: Vec<InstanceId>,
    pub(crate) character: Option<Character>,
    pub(crate) respawn_in: Option<f32>,
    /// Seconds before their first character appears by itself.
    pub(crate) first_spawn_in: Option<f32>,
    /// Whether the current character's death has been seen.
    pub(crate) death_seen: bool,
    pub(crate) hold: Option<PromptHold>,
    pub(crate) shown: Vec<InstanceId>,
    /// The seat their character sits in.
    pub(crate) seating: crate::seat::Seating,
    /// How far through a stride the character's walk is, in radians.
    pub(crate) stride: f32,
    pub(crate) moves: crate::animate::Moves,
    pub(crate) body: crate::character::Body,
    /// Seconds left of swinging their tool.
    pub(crate) slash: f32,
    /// Whether their character stood on something, and was in water, last step.
    pub(crate) was_grounded: bool,
    pub(crate) was_wet: bool,
    /// Seconds before a jump makes a sound again.
    pub(crate) jump_quiet: f32,
    /// How many jumps have made a sound.
    pub(crate) jumps: u32,
    /// Whether they play on another computer, so their input comes over
    /// the network and their GUIs and local scripts run there.
    pub(crate) remote: bool,
    /// Their latest input, for players on other computers.
    pub(crate) input: CharacterInput,
    /// For a player on another computer, which moves its own character:
    /// where it last said the character is.
    pub(crate) moved_to: Option<Vec3>,
    pub(crate) ride: crate::ride::Ride,
    /// And what it said the character was on.
    pub(crate) footing: Footing,
    /// The force field a spawn location gave their character, and the
    /// seconds before it goes.
    pub(crate) shield: Option<(InstanceId, f32)>,
    /// How many times the host has put that character somewhere itself
    /// (a teleport); moves sent before the latest one are ignored.
    pub(crate) teleports: u64,
    /// How they chose to look; without one they get the usual look.
    pub(crate) look: Option<crate::character::Look>,
    /// While the character waits for that look: seconds before it stops
    /// waiting (see [`APPEARANCE_WAIT`]).
    pub(crate) appearance_wait: Option<f32>,
    /// The seat it was last in, until its computer moves it again.
    pub(crate) left: Option<InstanceId>,
    pub(crate) held_prompts: Vec<InstanceId>,
}

impl Avatar {
    pub(crate) fn new(player: InstanceId, remote: bool) -> Self {
        Self {
            player,
            gui: None,
            backpack: None,
            hotbar: Vec::new(),
            character: None,
            respawn_in: None,
            first_spawn_in: None,
            death_seen: false,
            hold: None,
            shown: Vec::new(),
            seating: Default::default(),
            stride: 0.0,
            moves: Default::default(),
            body: Default::default(),
            slash: 0.0,
            was_grounded: false,
            was_wet: false,
            jump_quiet: 0.0,
            jumps: 0,
            remote,
            input: CharacterInput::default(),
            moved_to: None,
            ride: Default::default(),
            footing: Footing::default(),
            shield: None,
            teleports: 0,
            look: None,
            appearance_wait: None,
            left: None,
            held_prompts: Vec::new(),
        }
    }

    /// Whether their computer moves their character (it's alive and not
    /// sitting): the host then only puts it where it is told.
    pub(crate) fn moves_itself(&self, tree: &InstanceTree) -> bool {
        self.remote && self.seating.seat().is_none() && self.character.is_some_and(|c| !c.is_dead(tree))
    }
}

/// Scripts, physics and the players' characters, all running against one tree.
/// Where the last frames' time went, in seconds summed since the last
/// [`PlaySession::take_frame_times`].
#[derive(Debug, Clone, Copy, Default)]
pub struct FrameTimes {
    pub frames: u32,
    /// Firing Changed, ChildAdded and the other change events.
    pub change_events: f64,
    /// Resuming waiting scripts and the frame signals.
    pub scripts: f64,
    /// Moving parts and characters.
    pub physics: f64,
    /// Everything else in a frame.
    pub other: f64,
    /// A joined game only: taking in what the host sent (reading the
    /// socket, decrypting, unpacking and parsing).
    pub receive: f64,
    /// A joined game only: putting the host's instances into the tree.
    pub apply: f64,
    /// A joined game only: looking through the workspace for explosions.
    pub explosion_scan: f64,
    /// A joined game only: bytes read from the host.
    pub bytes_in: u64,
    /// A joined game only: the host's operations applied.
    pub ops_applied: u64,
    /// A joined game only: the longest one message took to apply.
    pub slowest_apply: f64,
    /// A joined game only: the most messages from the host still waiting
    /// at the end of a frame (growing means falling behind the host).
    pub most_waiting: usize,
}

impl FrameTimes {
    /// The seconds the game step took, summed.
    pub fn step_seconds(&self) -> f64 {
        self.change_events
            + self.scripts
            + self.physics
            + self.other
            + self.receive
            + self.apply
            + self.explosion_scan
    }

    /// Adds `t`'s sums to these.
    pub fn add(&mut self, t: &FrameTimes) {
        self.frames += t.frames;
        self.change_events += t.change_events;
        self.scripts += t.scripts;
        self.physics += t.physics;
        self.other += t.other;
        self.receive += t.receive;
        self.apply += t.apply;
        self.explosion_scan += t.explosion_scan;
        self.bytes_in += t.bytes_in;
        self.ops_applied += t.ops_applied;
        self.slowest_apply = self.slowest_apply.max(t.slowest_apply);
        self.most_waiting = self.most_waiting.max(t.most_waiting);
    }
}

/// How a game lets its player move (see [`PlaySession::movement_modes`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MovementModes {
    /// Clicking the world walks there (`DevComputerMovementMode.ClickToMove`).
    pub click_to_move: bool,
    /// Tapping the world walks there (`DevTouchMovementMode.ClickToMove`).
    pub tap_to_move: bool,
    /// The keys don't walk: scripts move the character (`Scriptable`).
    pub keys_off: bool,
    /// The on-screen stick doesn't walk (`Scriptable`).
    pub touch_off: bool,
}

/// What a step's scripts saw and did.
#[cfg_attr(not(feature = "view"), allow(dead_code))]
#[derive(Clone, Copy, Debug)]
pub(crate) struct Scripted {
    /// The own character's root as scripts left it.
    pub root: (playlibre_instance::Vec3, playlibre_instance::Vec3),
    pub epoch: u64,
    /// What they touched, in the tree's log.
    pub from: usize,
    pub to: usize,
}

pub struct PlaySession {
    pub(crate) frame_times: FrameTimes,
    pub(crate) runtime: ScriptRuntime,
    pub(crate) physics: Physics,
    /// Everyone in the game. The one on this computer (if any) is the one
    /// that isn't `remote`.
    pub(crate) avatars: Vec<Avatar>,
    pub(crate) log: Vec<LogEntry>,
    pub(crate) shared_log: Vec<LogEntry>,
    pub(crate) server_log: Vec<LogEntry>,
    /// Whether a finger was ever on the screen.
    fingers: bool,
    pub(crate) sees_server_log: bool,
    /// Explosions that have already gone off.
    pub(crate) exploded: std::collections::HashSet<InstanceId>,
    /// Humanoids whose Died event has fired (it fires once).
    pub(crate) died: std::collections::HashSet<InstanceId>,
    /// Which of the [`TIDY_EVERY`] steps is next, how far through the tree
    /// destroyed instances were looked for, and those found (see
    /// [`tidy`](Self::tidy)).
    tidy_steps: u32,
    warned: u32,
    beat: crate::beat::Beat,
    /// What scripts want of the mouse, as last asked, and at which beat.
    mouse_asked: std::cell::Cell<Option<(u32, playlibre_script::MouseBehavior)>>,
    icon_asked: std::cell::RefCell<Option<(u32, Option<String>)>>,
    tidied_to: usize,
    pub(crate) changes: Vec<playlibre_instance::Change>,
    /// What scripts here set last, when a test keeps track of it (see
    /// `watch_script_writes`).
    pub(crate) script_writes: Option<crate::net::ScriptWrites>,
    doomed: Vec<InstanceId>,
    /// What scripts took out of the game and may have lost (see
    /// [`crate::lost`]).
    pub(crate) lost: crate::lost::Lost,
    graphics_level: Option<Option<u8>>,
    /// Explosions still being drawn: where, how big, and how long ago.
    pub(crate) blasts: Vec<Blast>,
    /// Breakable parts and the pieces of broken ones.
    pub(crate) breaking: crate::breaking::Breaking,
    /// Particle bursts scripts asked for, for the renderer to send out.
    pub(crate) emits: Vec<(InstanceId, u32)>,
    /// Sounds that `Play` or `Stop` sent back to their beginning.
    pub(crate) sound_restarts: Vec<InstanceId>,
    /// Sounds `SoundService:PlayLocalSound` started, not yet playing.
    local_sounds: Vec<playlibre_script::LocalSound>,
    /// The GUI objects under the pointer, outermost first.
    hovered: Vec<InstanceId>,
    /// The GUI object the player is dragging, and where the pointer was
    /// when it was last told.
    gui_drag: Option<(InstanceId, (f32, f32))>,
    /// Where the pointer is, in pixels from the view's corner.
    pointer: (f32, f32),
    /// The part this computer's player is dragging with a DragDetector,
    /// and whether the drag runs here (`RunLocally`, or this is the host).
    dragging: Option<(InstanceId, bool)>,
    /// The workspace camera the view follows or obeys.
    pub(crate) camera: Option<InstanceId>,
    /// Walks that scripts started with `MoveTo`, and humanoids that died.
    pub(crate) npcs: crate::npc::Npcs,
    /// Parts that welds hold together.
    pub(crate) welds: crate::weld::Welds,
    pub(crate) owners: crate::own::Owners,
    /// Parts that hinges let turn.
    pub(crate) hinges: crate::hinge::Hinges,
    /// The network connection, when the game is hosted or joined.
    pub(crate) link: crate::net::Link,
    /// The next `UserId` to give a player who joins.
    pub(crate) next_user_id: u32,
    pub(crate) voice: crate::voice::Voice,
    pub(crate) earned_badges: Vec<String>,
    pub(crate) chat: crate::chat::Chat,
    /// What the host asked the player on this computer (see [`PlaySession::take_host_asks`]).
    pub(crate) host_asks: Vec<playlibre_instance::serde_json::Value>,
    /// What players answered the host (see [`PlaySession::take_player_answers`]).
    pub(crate) player_answers: Vec<(InstanceId, playlibre_instance::serde_json::Value)>,
    /// `game.PlaceId`: where teleports say players came from.
    pub(crate) place_id: i64,
    pub(crate) camera_moved: bool,
    #[cfg(feature = "view")]
    pub(crate) eye: Option<crate::view::Eye>,
    /// The parts joints held last frame.
    pub(crate) held: Vec<InstanceId>,
    /// What scripts saw and moved in the last step.
    pub(crate) scripted: Option<Scripted>,
    /// What the player does by now, while a step runs on its own thread.
    pub(crate) newest: Option<Newest>,
    /// Whether the player's input walks and jumps.
    controls: (bool, bool),
    pub(crate) recorder: Option<Box<crate::replay::Recorder>>,
    pub(crate) feed: Option<Box<crate::replay::Feed>>,
    pub(crate) follow: Option<u64>,
    pub(crate) killcam: Option<Box<PlaySession>>,
    pub(crate) fallen: Option<crate::replay::Fallen>,
}

impl PlaySession {
    /// Spawns a character (when `with_character`) and starts every script.
    ///
    /// Scripts start first, then the player joins (firing the join event),
    /// then their character spawns, so scripts see the same order as in a
    /// real game.
    pub fn start(tree: SharedTree, with_character: bool) -> Result<Self, String> {
        // A new game draws its 3D view until a script says not to.
        playlibre_script::RENDERING_3D.store(true, std::sync::atomic::Ordering::Relaxed);
        Self::start_inner(tree, with_character, None, NetRole::Solo)
    }

    /// Like [`start`](Self::start) with a character, with data stores
    /// holding `saved_data` (JSON from an earlier session's
    /// [`save_data`](Self::save_data)) before any script runs.
    pub fn start_with_data(tree: SharedTree, saved_data: &str) -> Result<Self, String> {
        Self::start_inner(tree, true, Some(saved_data), NetRole::Solo)
    }

    /// A session with no scripts started and no one in it, for `role`.
    pub(crate) fn empty(tree: SharedTree, role: NetRole) -> Result<Self, String> {
        let runtime = ScriptRuntime::new(tree.clone()).map_err(|e| format!("could not start Luau: {e}"))?;
        runtime.set_net_role(role);
        playlibre_script::set_animation_files(Some(crate::pictures::animation_file));
        if let Some(devices) = NEXT_DEVICES.with(|n| n.take()) {
            runtime.set_devices(devices);
        }
        if let Some(breakpoints) = NEXT_BREAKPOINTS.with(|n| n.borrow_mut().take()) {
            runtime.set_breakpoints(breakpoints);
        }
        let mut session = Self {
            frame_times: FrameTimes::default(),
            runtime,
            physics: Physics::default(),
            avatars: Vec::new(),
            log: Vec::new(),
            shared_log: Vec::new(),
            server_log: Vec::new(),
            fingers: false,
            sees_server_log: false,
            exploded: Default::default(),
            died: Default::default(),
            beat: crate::beat::Beat::default(),
            mouse_asked: std::cell::Cell::new(None),
            icon_asked: std::cell::RefCell::new(None),
            tidy_steps: 0,
            warned: crate::memory_low(),
            tidied_to: 0,
            changes: Vec::new(),
            script_writes: None,
            doomed: Vec::new(),
            lost: Default::default(),
            graphics_level: None,
            blasts: Vec::new(),
            breaking: Default::default(),
            emits: Vec::new(),
            sound_restarts: Vec::new(),
            local_sounds: Vec::new(),
            hovered: Vec::new(),
            gui_drag: None,
            pointer: (0.0, 0.0),
            dragging: None,
            camera: None,
            npcs: Default::default(),
            welds: Default::default(),
            owners: Default::default(),
            hinges: Default::default(),
            link: Default::default(),
            next_user_id: 1,
            voice: Default::default(),
            earned_badges: Vec::new(),
            chat: Default::default(),
            host_asks: Vec::new(),
            player_answers: Vec::new(),
            place_id: 0,
            camera_moved: false,
            #[cfg(feature = "view")]
            eye: None,
            held: Vec::new(),
            scripted: None,
            newest: None,
            controls: (true, true),
            recorder: None,
            feed: None,
            follow: None,
            killcam: None,
            fallen: None,
        };
        // Scripts find the camera through the workspace, so it exists from the start.
        session.camera = {
            let mut t = tree.borrow_mut();
            let ws = t.workspace();
            match t.find_first_child_of_class(ws, ClassKind::Camera).ok().flatten() {
                Some(cam) => Some(cam),
                None => {
                    let cam = t
                        .create(ClassKind::Camera, names::extras::CAMERA_NAME)
                        .expect("cameras can be created");
                    t.set_parent(cam, Some(ws)).expect("fresh cameras can be parented");
                    Some(cam)
                }
            }
        };
        Ok(session)
    }

    pub(crate) fn start_inner(
        tree: SharedTree,
        with_character: bool,
        saved_data: Option<&str>,
        role: NetRole,
    ) -> Result<Self, String> {
        let mut session = Self::empty(tree, role)?;
        if let Some(json) = saved_data
            && let Err(err) = session.runtime.load_data(json)
        {
            session.log.push(LogEntry {
                level: LogLevel::Warn,
                time: 0.0,
                text: format!("Saved data could not be read, starting fresh: {err}"),
            });
        }
        if let Some(who) = NEXT_IDENTITY.with(|n| n.borrow_mut().take()) {
            session.set_game_identity(who);
        }
        let errors = session.runtime.run_tree_scripts();
        session.collect(errors);
        if with_character {
            session.add_player(&local_player_name(), false);
        }
        Ok(session)
    }

    /// Adds a player called `name` (made unique): their player object, GUI
    /// container and backpack, a team, the join event, then their character.
    pub(crate) fn add_player(&mut self, name: &str, remote: bool) -> InstanceId {
        let user_id = self.next_user_id();
        self.add_player_as(name, remote, user_id)
    }

    /// The `UserId` the next player without a proved key gets.
    pub(crate) fn next_user_id(&mut self) -> i64 {
        let id = self.next_user_id;
        self.next_user_id += 1;
        i64::from(id)
    }

    /// [`add_player`](Self::add_player) with a `UserId` of their own.
    pub(crate) fn add_player_as(&mut self, name: &str, remote: bool, user_id: i64) -> InstanceId {
        let tree = self.runtime.tree().clone();
        let player = {
            let mut t = tree.borrow_mut();
            let players = t.service(ClassKind::Players).expect("every tree has a players service");
            let taken = |t: &InstanceTree, n: &str| t.find_first_child(players, n).ok().flatten().is_some();
            let mut unique = name.to_owned();
            let mut n = 2;
            while taken(&t, &unique) {
                unique = format!("{name}{n}");
                n += 1;
            }
            let player = t.create(ClassKind::Player, unique).expect("players can be created");
            t.set_parent(player, Some(players)).expect("fresh players can be parented");
            t.set(player, Property::UserId, PropertyValue::Number(user_id as f64)).expect("players have ids");
            player
        };
        if !remote {
            self.runtime.set_default_creator(user_id);
        }
        let mut avatar = Avatar::new(player, remote);
        {
            let mut t = tree.borrow_mut();
            let gui = t.create(ClassKind::PlayerGui, "PlayerGui").expect("player GUIs can be created");
            t.set_parent(gui, Some(player)).expect("fresh GUIs can be parented");
            avatar.gui = Some(gui);
            if !remote {
                add_touch_gui(&mut t, gui);
            }
            let backpack = t.create(ClassKind::Backpack, "Backpack").expect("backpacks can be created");
            t.set_parent(backpack, Some(player)).expect("fresh backpacks can be parented");
            avatar.backpack = Some(backpack);
            let scripts =
                t.create(ClassKind::PlayerScripts, "PlayerScripts").expect("script folders can be created");
            t.set_parent(scripts, Some(player)).expect("fresh folders can be parented");
        }
        self.avatars.push(avatar);
        let index = self.avatars.len() - 1;
        if !remote && self.runtime.net_role() != NetRole::Solo {
            self.runtime.set_local_player(Some(player));
        }
        if !remote {
            self.run_first_scripts();
        }
        self.copy_starter_gui(index, false);
        self.copy_player_scripts(index);
        auto_assign_team(&mut tree.borrow_mut(), player);
        let errors = self.runtime.player_added(player);
        self.collect(errors);
        if let Some(index) = self.avatar_of(player) {
            self.avatars[index].first_spawn_in = Some(FIRST_SPAWN_DELAY);
        }
        player
    }

    /// Takes `player` out of the game: the leave event, then their
    /// character and player object go.
    pub(crate) fn leave(&mut self, player: InstanceId) {
        let Some(index) = self.avatar_of(player) else { return };
        let errors = self.runtime.player_removing(player);
        self.collect(errors);
        let Some(index) = self.avatar_of(player).or(Some(index)).filter(|i| *i < self.avatars.len()) else {
            return;
        };
        let mut avatar = self.avatars.remove(index);
        let mut tree = self.runtime.tree().borrow_mut();
        if let Some(c) = avatar.character {
            // Out of their seat first, or it would stay taken for good.
            avatar.seating.stand(&mut tree, c);
            let _ = tree.destroy(c.model);
        }
        let _ = tree.set_parent(player, None);
    }

    /// Kills the local player's character, as the reference platform's Reset Character does.
    pub fn reset_character(&mut self) {
        if self.runtime.net_role() == NetRole::Client {
            self.send_to_server(crate::net::ClientSays::Reset);
            return;
        }
        if let Some(index) = self.local() {
            self.reset_character_for(index);
        }
    }

    pub(crate) fn reset_character_for(&mut self, index: usize) {
        let Some(c) = self.avatars[index].character else { return };
        let _ =
            self.runtime.tree().borrow_mut().set(c.humanoid, Property::Health, PropertyValue::Number(0.0));
    }

    /// Whether scripts left Reset Character on (`SetCore("ResetButtonCallback", false)` turns it off).
    pub fn can_reset(&self) -> bool {
        self.character().is_some() && self.runtime.reset_allowed()
    }

    /// Which avatar is `player`'s.
    pub(crate) fn avatar_of(&self, player: InstanceId) -> Option<usize> {
        self.avatars.iter().position(|a| a.player == player)
    }

    /// The avatar of the player on this computer.
    pub(crate) fn local(&self) -> Option<usize> {
        self.avatars.iter().position(|a| !a.remote)
    }

    fn spawn_character(&mut self, index: usize) {
        let tree = self.runtime.tree().clone();
        let player = self.avatars[index].player;
        let character = {
            let mut t = tree.borrow_mut();
            let name = t.name(player).unwrap_or(LOCAL_PLAYER_NAME).to_owned();
            let team = t
                .get_ref(player, Property::Team)
                .filter(|_| t.get_bool(player, Property::Neutral) == Some(false))
                .and_then(|team| t.get_color(team, Property::TeamColor));
            let n = t.get_number(player, Property::UserId).unwrap_or(1.0).max(1.0) as usize - 1;
            let look =
                self.avatars[index].look.clone().unwrap_or_else(|| crate::character::Look::for_player(n));
            let character = Character::spawn_wearing(&mut t, &name, team, look);
            let _ = t.set(player, Property::Character, PropertyValue::Ref(Some(character.model)));
            // A spawn location shields whoever appears on it for a while.
            let shield = crate::character::spawn_location_for(&t, team)
                .and_then(|s| t.get_number(s, Property::SpawnShield))
                .unwrap_or(0.0);
            if shield > 0.0
                && let Ok(field) = t.create(ClassKind::ForceField, "ForceField")
            {
                let _ = t.set_parent(field, Some(character.model));
                self.avatars[index].shield = Some((field, shield as f32));
            }
            character
        };
        self.fill_backpack(index);
        self.copy_character_scripts(index, character.model);
        let avatar = &mut self.avatars[index];
        avatar.character = Some(character);
        avatar.moved_to = None;
        avatar.ride = Default::default();
        avatar.death_seen = false;
        avatar.respawn_in = None;
        avatar.first_spawn_in = None;
        let dressed = avatar.look.is_some();
        // Scripts asking `HasAppearanceLoaded` see whether the character
        // wears its player's look yet: one that copies the character for
        // the player's look waits for `CharacterAppearanceLoaded`.
        let _ = tree.borrow_mut().set_extra(
            player,
            names::character::APPEARANCE_LOADED,
            (!dressed).then_some(PropertyValue::Bool(false)),
        );
        avatar.appearance_wait = (!dressed).then_some(APPEARANCE_WAIT);
        let errors = self.runtime.character_added(player, character.model);
        self.collect(errors);
        if dressed {
            self.appearance_loaded(index);
        }
    }

    /// The character of avatar `index` wears its look (or stopped waiting
    /// for it): tells the scripts.
    fn appearance_loaded(&mut self, index: usize) {
        let avatar = &mut self.avatars[index];
        avatar.appearance_wait = None;
        let (player, Some(character)) = (avatar.player, avatar.character) else { return };
        let _ = self.runtime.tree().borrow_mut().set_extra(player, names::character::APPEARANCE_LOADED, None);
        let errors = self.runtime.character_appearance_loaded(player, character.model);
        self.collect(errors);
    }

    /// Spawns now the characters of players who joined but whose first
    /// character hasn't appeared yet ([`FIRST_SPAWN_DELAY`]), as if their
    /// game had finished loading.
    pub fn load_characters_now(&mut self) {
        let tree = self.runtime.tree().clone();
        for index in 0..self.avatars.len() {
            if self.avatars[index].first_spawn_in.take().is_some()
                && self.avatars[index].character.is_none()
                && self.auto_loads(&tree)
            {
                self.spawn_character(index);
            }
        }
    }

    /// Makes `player` look like `look`, now and every time they respawn.
    pub fn set_look(&mut self, player: InstanceId, look: crate::character::Look) {
        let Some(index) = self.avatar_of(player) else { return };
        self.avatars[index].look = Some(look.clone());
        if let Some(character) = self.avatars[index].character {
            character.restyle(&mut self.runtime.tree().borrow_mut(), look);
            if self.avatars[index].appearance_wait.is_some() {
                self.appearance_loaded(index);
            }
        }
    }

    /// Makes the player on this computer look like `look`. In a joined
    /// game the host is told, and everyone sees it.
    pub fn set_local_look(&mut self, look: crate::character::Look) {
        if self.is_joined() {
            // The host dresses the character; the change comes back from there.
            self.send_look(look);
        } else if let Some(player) = self.local_player() {
            self.set_look(player, look);
        }
    }

    /// The local player's object, while a character is being played.
    pub fn local_player(&self) -> Option<InstanceId> {
        self.local().map(|i| self.avatars[i].player)
    }

    /// The local player's GUI container, whose screen GUIs are drawn over the view.
    pub fn player_gui(&self) -> Option<InstanceId> {
        self.local().and_then(|i| self.avatars[i].gui)
    }

    /// Everyone in the game, the local player (if any) included.
    pub fn players(&self) -> Vec<InstanceId> {
        self.avatars.iter().map(|a| a.player).collect()
    }

    /// Copies the starter GUIs into the player's GUI and starts their local
    /// scripts. With `respawn`, only GUIs that reset on spawn are replaced.
    /// Players on other computers get theirs there.
    pub(crate) fn copy_starter_gui(&mut self, index: usize, respawn: bool) {
        let tree = self.runtime.tree().clone();
        let avatar = &self.avatars[index];
        let Some(gui) = avatar.gui.filter(|_| !avatar.remote) else { return };
        let copies: Vec<InstanceId> = {
            let mut t = tree.borrow_mut();
            let resets = |t: &InstanceTree, id: InstanceId| match t.class(id) {
                Ok(ClassKind::ScreenGui | ClassKind::BillboardGui | ClassKind::SurfaceGui) => {
                    t.get_bool(id, Property::ResetOnSpawn) != Some(false)
                }
                Ok(ClassKind::LocalScript | ClassKind::Script) => true,
                _ => false,
            };
            if respawn {
                let old: Vec<InstanceId> =
                    t.children(gui).unwrap_or_default().iter().copied().filter(|c| resets(&t, *c)).collect();
                for id in old {
                    let _ = t.destroy(id);
                }
            }
            let Some(starter) = t.service(ClassKind::StarterGui) else { return };
            let templates: Vec<InstanceId> = t
                .children(starter)
                .unwrap_or_default()
                .iter()
                .copied()
                .filter(|c| !respawn || resets(&t, *c))
                .collect();
            templates
                .into_iter()
                .filter_map(|template| {
                    let copy = t.clone_subtree(template).ok()?;
                    t.set_parent(copy, Some(gui)).ok()?;
                    Some(copy)
                })
                .collect()
        };
        for copy in copies {
            let errors = self.runtime.run_local_scripts(copy);
            self.collect(errors);
        }
    }

    pub(crate) fn run_first_scripts(&mut self) {
        let first: Vec<InstanceId> = {
            let t = self.runtime.tree().borrow();
            let Some(storage) = t.service(ClassKind::ReplicatedStorage) else { return };
            t.children(storage)
                .unwrap_or_default()
                .iter()
                .copied()
                .filter(|c| t.extra_bool(*c, playlibre_instance::REPLICATED_FIRST) == Some(true))
                .collect()
        };
        for id in first {
            let errors = self.runtime.run_local_scripts(id);
            self.collect(errors);
        }
    }

    /// Copies what's in `StarterPlayerScripts` into the player's
    /// `PlayerScripts`, once, and starts the local scripts there for the
    /// player on this computer. (Players on other computers start theirs
    /// when the copy reaches them.)
    fn copy_player_scripts(&mut self, index: usize) {
        let tree = self.runtime.tree().clone();
        let player = self.avatars[index].player;
        let copies = {
            let mut t = tree.borrow_mut();
            let Some(into) = t.find_first_child_of_class(player, ClassKind::PlayerScripts).ok().flatten()
            else {
                return;
            };
            let from = t.starter_scripts(ClassKind::StarterPlayerScripts);
            let copies = copy_children(&mut t, from, into);
            add_player_module(&mut t, into);
            copies
        };
        if !self.avatars[index].remote {
            for copy in copies {
                let errors = self.runtime.run_local_scripts(copy);
                self.collect(errors);
            }
        }
    }

    /// Puts a copy of what's in `StarterCharacterScripts` in a character
    /// that just spawned, and starts its scripts (its local scripts only
    /// for the player on this computer).
    fn copy_character_scripts(&mut self, index: usize, model: InstanceId) {
        let tree = self.runtime.tree().clone();
        let copies = {
            let mut t = tree.borrow_mut();
            let from = t.starter_scripts(ClassKind::StarterCharacterScripts);
            let mine = from.and_then(|f| t.find_first_child(f, crate::animate::SCRIPT).ok().flatten());
            if mine.is_some()
                && let Ok(Some(old)) = t.find_first_child(model, crate::animate::SCRIPT)
            {
                let _ = t.destroy(old);
            }
            copy_children(&mut t, from, model)
        };
        let remote = self.avatars[index].remote;
        for copy in copies {
            let mut errors = self.runtime.run_scripts(copy);
            if !remote {
                errors.extend(self.runtime.run_local_scripts(copy));
            }
            self.collect(errors);
        }
    }

    /// Gives the player a fresh copy of every starter tool, replacing what
    /// their backpack held, and starts the tools' scripts (their local
    /// scripts only for the player on this computer).
    fn fill_backpack(&mut self, index: usize) {
        let tree = self.runtime.tree().clone();
        let Some(backpack) = self.avatars[index].backpack else { return };
        let remote = self.avatars[index].remote;
        let copies: Vec<InstanceId> = {
            let mut t = tree.borrow_mut();
            for old in t.children(backpack).unwrap_or_default().to_vec() {
                let _ = t.destroy(old);
            }
            let Some(pack) = t.service(ClassKind::StarterPack) else { return };
            let tools: Vec<InstanceId> = t
                .children(pack)
                .unwrap_or_default()
                .iter()
                .copied()
                .filter(|c| t.class(*c) == Ok(ClassKind::Tool))
                .collect();
            tools
                .into_iter()
                .filter_map(|tool| {
                    let copy = t.clone_subtree(tool).ok()?;
                    t.set_parent(copy, Some(backpack)).ok()?;
                    Some(copy)
                })
                .collect()
        };
        self.avatars[index].hotbar.clear();
        for copy in copies {
            let mut errors = self.runtime.run_scripts(copy);
            if !remote {
                errors.extend(self.runtime.run_local_scripts(copy));
            }
            self.collect(errors);
        }
        self.refresh_hotbar(index);
    }

    /// Keeps a hotbar in step with the tools the player has: ones that
    /// are gone drop out, new ones go at the end.
    pub(crate) fn refresh_hotbar(&mut self, index: usize) {
        let tree = self.runtime.tree().borrow();
        let avatar = &mut self.avatars[index];
        let mut owned: Vec<InstanceId> = Vec::new();
        for container in [avatar.backpack, avatar.character.map(|c| c.model)].into_iter().flatten() {
            if let Ok(children) = tree.children(container) {
                owned.extend(children.iter().copied().filter(|c| tree.class(*c) == Ok(ClassKind::Tool)));
            }
        }
        avatar.hotbar.retain(|t| owned.contains(t));
        for tool in owned {
            if !avatar.hotbar.contains(&tool) {
                avatar.hotbar.push(tool);
            }
        }
    }

    /// The player's tools in hotbar order, each with whether it's held.
    pub fn hotbar(&self) -> Vec<(InstanceId, bool)> {
        let Some(avatar) = self.local().map(|i| &self.avatars[i]) else { return Vec::new() };
        let tree = self.runtime.tree().borrow();
        let model = avatar.character.map(|c| c.model);
        avatar
            .hotbar
            .iter()
            .map(|t| (*t, model.is_some() && tree.parent(*t).ok().flatten() == model))
            .collect()
    }

    /// Holds the tool in hotbar `slot` (from 0), or puts it away if it's
    /// already held. Holding one tool puts any other away.
    pub fn toggle_tool(&mut self, slot: usize) {
        if self.runtime.net_role() == NetRole::Client {
            self.send_to_server(crate::net::ClientSays::Tool(slot));
            return;
        }
        if let Some(index) = self.local() {
            self.toggle_tool_for(index, slot);
        }
    }

    pub(crate) fn toggle_tool_for(&mut self, index: usize, slot: usize) {
        let avatar = &self.avatars[index];
        let (Some(tool), Some(character), Some(backpack)) =
            (avatar.hotbar.get(slot).copied(), avatar.character, avatar.backpack)
        else {
            return;
        };
        let mut tree = self.runtime.tree().borrow_mut();
        if character.is_dead(&tree) {
            return;
        }
        let held = tree.parent(tool).ok().flatten() == Some(character.model);
        let holding: Vec<InstanceId> = tree
            .children(character.model)
            .unwrap_or_default()
            .iter()
            .copied()
            .filter(|c| tree.class(*c) == Ok(ClassKind::Tool))
            .collect();
        for other in holding {
            let _ = tree.set_parent(other, Some(backpack));
        }
        if !held {
            let _ = tree.set_parent(tool, Some(character.model));
        }
    }

    /// Starts the arm swing of whoever holds each tool that was just used.
    fn start_swings(&mut self) {
        let swings = self.runtime.take_tool_swings();
        if swings.is_empty() {
            return;
        }
        let tree = self.runtime.tree().borrow();
        for tool in swings {
            let holder = tree.parent(tool).ok().flatten();
            for avatar in &mut self.avatars {
                if avatar.character.is_some_and(|c| Some(c.model) == holder) && avatar.slash <= 0.0 {
                    avatar.slash = crate::character::SLASH_TIME;
                }
            }
        }
    }

    /// Tells scripts where the mouse points (`None` when it's off the view).
    pub fn set_mouse(&mut self, mouse: Option<MouseRay>) {
        if let Some(mouse) = &mouse {
            self.pointer = (mouse.x, mouse.y);
        }
        self.runtime.set_mouse(mouse);
    }

    /// Turns a character to face where it walks and puts its tool's
    /// handle in its hand.
    pub(crate) fn pose_character(&mut self, index: usize, input: CharacterInput, dt: f32) {
        let avatar = &mut self.avatars[index];
        let Some(character) = avatar.character else { return };
        let mut tree = self.runtime.tree().borrow_mut();
        if character.is_dead(&tree) {
            return;
        }
        // Jumping off the ground and falling into water make sounds.
        let itself = avatar.moves_itself(&tree);
        let on = if itself { avatar.footing } else { Footing::of(&tree, &self.physics, character) };
        let (grounded, wet) = (on == Footing::Ground, on == Footing::Water);
        let rising = self.physics.velocity(character.root).y > 10.0;
        let jumped = avatar.was_grounded && !grounded && rising;
        let mut sounds = Vec::new();
        avatar.jump_quiet = (avatar.jump_quiet - dt).max(0.0);
        if !itself && avatar.was_grounded && !grounded && rising && avatar.jump_quiet <= 0.0 {
            avatar.jump_quiet = JUMP_QUIET;
            avatar.jumps = avatar.jumps.wrapping_add(1);
            sounds.push(("Jumping", Some(jump_pitch(avatar.jumps))));
        }
        if !itself && wet && !avatar.was_wet {
            sounds.push(("Splash", None));
        }
        (avatar.was_grounded, avatar.was_wet) = (grounded, wet);
        for (name, pitch) in sounds {
            if let Ok(Some(sound)) = tree.find_first_child(character.root, name)
                && tree.class(sound) == Ok(ClassKind::Sound)
            {
                if let Some(pitch) = pitch {
                    let _ = tree.set(sound, Property::PlaybackSpeed, PropertyValue::Number(pitch));
                }
                let _ = tree.set(sound, Property::Playing, PropertyValue::Bool(true));
                self.sound_restarts.push(sound);
            }
        }
        let sitting =
            avatar.seating.seat().is_some() || tree.get_ref(character.humanoid, Property::SeatPart).is_some();
        let dir = input.move_dir;
        if let Some(yaw) = input.face.filter(|_| !sitting) {
            let facing = PropertyValue::Vec3(Vec3::new(0.0, yaw, 0.0));
            let _ = tree.set(character.root, Property::Orientation, facing);
        } else if !sitting
            && (dir.x != 0.0 || dir.z != 0.0)
            && crate::character::auto_rotates(&tree, character.humanoid)
        {
            // Turn smoothly, the short way round, rather than snapping.
            let now = crate::character::upright_yaw(
                tree.get_vec3(character.root, Property::Orientation).unwrap_or_default(),
            );
            let yaw = crate::character::turn_toward(now, crate::character::yaw_of(dir), dt);
            let facing = PropertyValue::Vec3(Vec3::new(0.0, yaw, 0.0));
            let _ = tree.set(character.root, Property::Orientation, facing);
        }
        // Arms and legs swing with the walking speed.
        let v = self.physics.velocity(character.root) - self.physics.ground_velocity(character.root);
        let speed = (v.x * v.x + v.z * v.z).sqrt();
        let moved = if sitting { 0.0 } else { speed * dt };
        avatar.stride = crate::character::stride_after(avatar.stride, moved, dt);
        let tool = tree.find_first_child_of_class(character.model, ClassKind::Tool).ok().flatten();
        let swing = crate::character::swing_for(avatar.stride);
        if tool.is_none() {
            avatar.slash = 0.0;
        }
        let slash = if avatar.slash > 0.0 { crate::character::slash_angle(avatar.slash) } else { 0.0 };
        avatar.slash = (avatar.slash - dt).max(0.0);
        avatar.moves.step(crate::animate::Frame {
            grounded,
            jumped,
            climbing: on == Footing::Climb,
            wet,
            sitting,
            speed,
            rise: v.y,
            dt,
        });
        let base = crate::character::walk_pose(swing, sitting);
        let base = avatar.moves.pose(&tree, &self.runtime, character.model, base, tool.is_some());
        let anim = Some(self.runtime.animation_pose_over(character.humanoid, base).unwrap_or(base));
        let pose =
            crate::character::Pose { swing, sitting, holding: tool.is_some(), slash, anim, settle: false };
        character.pose_with(&mut tree, &mut avatar.body, pose);
        let Some(tool) = tool else {
            return;
        };
        let Some(handle) = tree.find_first_child(tool, names::TOOL_HANDLE).ok().flatten() else { return };
        let (Some(pos), orientation) = (
            tree.get_vec3(character.root, Property::Position),
            tree.get_vec3(character.root, Property::Orientation),
        ) else {
            return;
        };
        let orientation = orientation.unwrap_or_default();
        let (offset, tip) = crate::character::hand_offset(slash);
        let at = pos + Rotation::from_orientation(orientation).apply(offset);
        let orientation = Vec3::new(tip.to_degrees(), orientation.y, orientation.z);
        let (at, orientation) = crate::character::gripped(&tree, tool, at, orientation);
        let _ = tree.set(handle, Property::Anchored, PropertyValue::Bool(true));
        let _ = tree.set(handle, Property::CanCollide, PropertyValue::Bool(false));
        let _ = tree.set(handle, Property::Position, PropertyValue::Vec3(at));
        let _ = tree.set(handle, Property::Orientation, PropertyValue::Vec3(orientation));
    }

    /// The left mouse button went down (or up) on a GUI button.
    pub fn press_button(&mut self, button: InstanceId, down: bool) {
        let errors = self.runtime.press_button(button, down);
        self.collect(errors);
    }

    /// The right mouse button went down (or up) on a GUI button.
    pub fn press_button2(&mut self, button: InstanceId, down: bool) {
        let errors = self.runtime.press_button2(button, down);
        self.collect(errors);
    }

    /// The player right-clicked a GUI button.
    pub fn click_button2(&mut self, button: InstanceId) {
        let errors = self.runtime.click_button2(button);
        self.collect(errors);
    }

    /// The player clicked a GUI button.
    pub fn click_button(&mut self, button: InstanceId) {
        let errors = self.runtime.click_button(button);
        self.collect(errors);
    }

    /// The pointer is over `object` (the topmost GUI object under it), or
    /// over no GUI. Fires `MouseLeave` on what it left and `MouseEnter` on
    /// what it moved onto, counting the GUI objects `object` is inside.
    pub fn gui_hover(&mut self, object: Option<InstanceId>) {
        let now: Vec<InstanceId> = {
            let shared = self.runtime.tree().clone();
            let tree = shared.borrow();
            let mut chain = Vec::new();
            let mut current = object;
            while let Some(id) = current.filter(|id| tree.class(*id).is_ok_and(|c| c.is_gui_object())) {
                chain.push(id);
                current = tree.parent(id).ok().flatten();
            }
            chain.reverse();
            chain
        };
        self.set_hovered(now);
    }

    /// The pointer is over these screen GUI objects, in the order drawn
    /// (the topmost last). As on the reference platform, every object the
    /// pointer is inside gets `MouseEnter`, not just the topmost and what
    /// holds it: a frame under a drag picture that follows the pointer
    /// still knows it is pointed at, so it can take the drop.
    pub fn gui_hover_all(&mut self, under: Vec<InstanceId>) {
        let now = {
            let shared = self.runtime.tree().clone();
            let tree = shared.borrow();
            let mut seen = std::collections::HashSet::new();
            under
                .into_iter()
                .filter(|id| tree.class(*id).is_ok_and(|c| c.is_gui_object()) && seen.insert(*id))
                .collect()
        };
        self.set_hovered(now);
    }

    fn set_hovered(&mut self, now: Vec<InstanceId>) {
        let before = std::mem::replace(&mut self.hovered, now.clone());
        for id in before.iter().rev().filter(|id| !now.contains(id)) {
            let errors = self.runtime.mouse_over(*id, false);
            self.collect(errors);
        }
        for id in now.iter().filter(|id| !before.contains(id)) {
            let errors = self.runtime.mouse_over(*id, true);
            self.collect(errors);
        }
    }

    /// A mouse button went down (or up) over the GUI: fires `InputBegan` (or
    /// `InputEnded`) on the hovered objects, topmost first, until one that
    /// takes input (a button, a text box, an Active object or one that can
    /// be dragged). The left button also drags those that can be.
    pub fn gui_input(&mut self, input: UserInput, began: bool) {
        let left = input == UserInput::MouseButton1;
        if left {
            self.gui_drag_end();
        }
        let chain = self.hovered.clone();
        for id in chain.into_iter().rev() {
            let drags = playlibre_script::gui_draggable(&self.runtime.tree().borrow(), id);
            let sinks = drags || {
                let tree = self.runtime.tree().borrow();
                tree.class(id).is_ok_and(|c| c.is_button() || c == ClassKind::TextBox)
                    || tree.extra_bool(id, "Active") == Some(true)
            };
            let errors = self.runtime.gui_input(id, input, began);
            self.collect(errors);
            if drags && left && began {
                self.gui_drag = Some((id, self.pointer));
                self.gui_drag_step(playlibre_script::DragPhase::Start);
            }
            if sinks {
                break;
            }
        }
    }

    /// The player let go of the GUI object they were dragging, if any.
    pub fn gui_drag_end(&mut self) {
        self.gui_drag_move();
        self.gui_drag_step(playlibre_script::DragPhase::End);
        self.gui_drag = None;
    }

    /// Whether the player is dragging a GUI object.
    pub fn is_gui_dragging(&self) -> bool {
        self.gui_drag.is_some()
    }

    /// Brings what the player drags to where the pointer is now.
    fn gui_drag_move(&mut self) {
        let pointer = self.pointer;
        if let Some((_, at)) = &mut self.gui_drag
            && *at != pointer
        {
            *at = pointer;
            self.gui_drag_step(playlibre_script::DragPhase::Move);
        }
    }

    fn gui_drag_step(&mut self, phase: playlibre_script::DragPhase) {
        if let Some((object, at)) = self.gui_drag {
            let errors = self.runtime.gui_drag(object, phase, at);
            self.collect(errors);
        }
    }

    /// Tells scripts of what pressing or clicking something changed, so that
    /// what they change in turn shows with it.
    pub fn settle_input(&mut self) {
        self.settle_changes();
    }

    /// The mouse moved or its wheel turned. The GUI objects under the
    /// mouse hear it first (`InputChanged`, `MouseMoved`, `MouseWheelForward`
    /// and `MouseWheelBackward`), then the input service, with `processed`
    /// set when the game's UI is under the mouse.
    pub fn input_changed(&mut self, change: playlibre_script::InputChange, processed: bool) {
        for id in self.hovered.clone().into_iter().rev() {
            let errors = self.runtime.gui_input_changed(id, change);
            self.collect(errors);
        }
        let errors = self.runtime.input_changed(change, processed);
        self.collect(errors);
    }

    /// How far the mouse moved this frame, for scripts' `GetMouseDelta`.
    pub fn set_mouse_delta(&mut self, dx: f32, dy: f32) {
        self.runtime.set_mouse_delta(dx, dy);
    }

    /// The player clicked a part. Fires its click detector if it has one and
    /// the character is close enough. Returns whether the part was clickable.
    pub fn click_part(&mut self, part: InstanceId) -> bool {
        // (The player's own scripts hear it here, the server's there.)
        let clickable = click_detector(&self.runtime.tree().borrow(), part).is_some();
        if clickable && self.runtime.net_role() == NetRole::Client {
            self.send_to_server(crate::net::ClientSays::Click(part));
        }
        if let Some(index) = self.local() {
            self.click_part_for(index, part);
        }
        clickable
    }

    /// The part a press along the cursor ray from `origin` along `dir`
    /// lands on: the nearest one, seen or not, that isn't the player's own
    /// character and that rays can hit (`CanQuery`).
    pub fn pointed_at(&self, origin: Vec3, dir: Vec3) -> Option<InstanceId> {
        let own = self.character().map(|c| c.model);
        let tree = self.runtime.tree().borrow();
        self.physics.look_again(&tree);
        let hit = self.physics.raycast(&tree, origin, dir * 5000.0, |part| {
            tree.get_bool(part, Property::CanQuery) != Some(false)
                && own.is_none_or(|own| !tree.is_descendant_of(part, own).unwrap_or(false))
        });
        hit.map(|hit| hit.part)
    }

    /// Whether pressing on `part` would drag it (it, or the model it is
    /// in, has an enabled DragDetector).
    pub fn draggable(&self, part: InstanceId) -> bool {
        drag_detector(&self.runtime.tree().borrow(), part).is_some()
    }

    /// The player pressed on `part` along the cursor ray from `origin`
    /// along `dir`; `key` says the mode-switch key (Ctrl) is down. Starts
    /// a drag and returns true if the part has a DragDetector, so the app
    /// keeps the press to itself (no camera turn) until [`drag_end`].
    ///
    /// [`drag_end`]: Self::drag_end
    pub fn drag_start(&mut self, part: InstanceId, origin: Vec3, dir: Vec3, key: bool) -> bool {
        self.drag_end();
        let here = {
            let tree = self.runtime.tree().borrow();
            let Some(detector) = drag_detector(&tree, part) else { return false };
            let local = tree.extra_bool(detector, "RunLocally") == Some(true);
            local || self.runtime.net_role() != NetRole::Client
        };
        self.dragging = Some((part, here));
        self.drag_step(playlibre_script::DragPhase::Start, part, origin, dir, key);
        true
    }

    /// The cursor moved while dragging.
    pub fn drag_move(&mut self, origin: Vec3, dir: Vec3, key: bool) {
        if let Some((part, _)) = self.dragging {
            self.drag_step(playlibre_script::DragPhase::Move, part, origin, dir, key);
        }
    }

    /// The player let go.
    pub fn drag_end(&mut self) {
        if let Some((part, _)) = self.dragging {
            self.drag_step(playlibre_script::DragPhase::End, part, Vec3::ZERO, Vec3::ZERO, false);
            self.dragging = None;
        }
    }

    /// Whether this computer's player is dragging something.
    pub fn is_dragging(&self) -> bool {
        self.dragging.is_some()
    }

    fn drag_step(
        &mut self,
        phase: playlibre_script::DragPhase,
        part: InstanceId,
        origin: Vec3,
        dir: Vec3,
        key: bool,
    ) {
        let Some((_, here)) = self.dragging else { return };
        if !here {
            self.send_to_server(crate::net::ClientSays::Drag { phase, part, origin, dir, key });
            return;
        }
        let index = self.local();
        self.drag_for(index, phase, part, origin, dir, key);
    }

    /// Runs one step of a drag for avatar `index` (or for nobody, in an
    /// editor's test without a character).
    pub(crate) fn drag_for(
        &mut self,
        index: Option<usize>,
        phase: playlibre_script::DragPhase,
        part: InstanceId,
        origin: Vec3,
        dir: Vec3,
        key: bool,
    ) {
        let player = index.and_then(|i| self.avatars.get(i)).map(|a| a.player);
        let finite = |v: Vec3| v.x.is_finite() && v.y.is_finite() && v.z.is_finite();
        let dir =
            if finite(dir) && dir.length() > 1e-6 { dir / dir.length() } else { Vec3::new(0.0, -1.0, 0.0) };
        let origin = if finite(origin) { origin } else { Vec3::ZERO };
        let (detector, hit) = {
            let tree = self.runtime.tree().borrow();
            let Some(detector) = drag_detector(&tree, part) else { return };
            let hit = playlibre_instance::geometry::raycast(&tree, origin, dir * 5000.0, |id| id == part)
                .map(|h| h.position)
                .or_else(|| tree.get_vec3(part, Property::Position))
                .unwrap_or_default();
            (detector, hit)
        };
        let errors = self.runtime.drag(detector, player, phase, part, hit, origin, dir, key);
        self.collect(errors);
    }

    pub(crate) fn click_part_for(&mut self, index: usize, part: InstanceId) -> bool {
        let avatar = &self.avatars[index];
        let player = avatar.player;
        let (detector, in_reach) = {
            let tree = self.runtime.tree().borrow();
            let Some(detector) = click_detector(&tree, part) else {
                return false;
            };
            let reach = tree.get_number(detector, Property::MaxActivationDistance).unwrap_or(32.0) as f32;
            let from = avatar
                .character
                .filter(|c| !c.is_dead(&tree))
                .and_then(|c| tree.get_vec3(c.root, Property::Position));
            let to = tree.get_vec3(part, Property::Position);
            let size = tree.get_vec3(part, Property::Size).map_or(0.0, |s| s.length() / 2.0);
            let in_reach = match (from, to) {
                (Some(a), Some(b)) => (a - b).length() - size <= reach,
                _ => false,
            };
            (detector, in_reach)
        };
        if in_reach {
            let errors = self.runtime.click_detector(detector, player);
            self.collect(errors);
        }
        true
    }

    /// What data stores hold now, as JSON.
    pub fn data_changed(&self) -> bool {
        self.runtime.data_changed()
    }

    pub fn save_data(&self) -> String {
        self.runtime.save_data()
    }

    /// What data stores hold now (see [`playlibre_script::ScriptRuntime::data_snapshot`]).
    pub fn data_snapshot(&self) -> playlibre_script::SavedData {
        self.runtime.data_snapshot()
    }

    /// Puts in a value another server of the game saved (`None` removes the key).
    pub fn set_saved_value(
        &self,
        store: &str,
        key: &str,
        value: Option<playlibre_instance::serde_json::Value>,
    ) {
        self.runtime.set_saved_value(store, key, value)
    }

    /// Shares `MessagingService` and `MemoryStoreService` with the game's
    /// other servers from now on (see [`playlibre_script::ScriptRuntime::link_bus`]).
    pub fn link_bus(&self) {
        self.runtime.link_bus()
    }

    /// Messages scripts published and memory store calls waiting for an answer.
    pub fn take_bus_requests(&self) -> playlibre_script::BusRequests {
        self.runtime.take_bus_requests()
    }

    /// The answer to memory store call `ticket`.
    pub fn answer_bus(&self, ticket: u64, answer: playlibre_script::playlibre_bus::Answer) {
        self.runtime.answer_bus(ticket, answer)
    }

    /// Lets scripts' web requests out (see [`playlibre_script::ScriptRuntime::link_web`]).
    pub fn link_web(&self) {
        self.runtime.link_web()
    }

    /// Web requests scripts made, by ticket.
    pub fn take_web_requests(&self) -> Vec<(u64, playlibre_script::web::WebRequest)> {
        self.runtime.take_web_requests()
    }

    /// The answer to web request `ticket`.
    pub fn answer_web(&self, ticket: u64, answer: playlibre_script::web::WebAnswer) {
        self.runtime.answer_web(ticket, answer)
    }

    /// Messages the game's other servers published.
    pub fn deliver_bus_messages(&mut self, messages: &[playlibre_script::playlibre_bus::Message]) {
        let errors = self.runtime.deliver_bus_messages(messages);
        self.collect(errors);
    }

    /// The topics scripts subscribe to.
    pub fn bus_topics(&self) -> Vec<String> {
        self.runtime.bus_topics()
    }

    /// Ends the session: every player leaves (firing the leave event, where
    /// games usually save), so call this before throwing the session away.
    pub fn stop(&mut self) {
        if self.runtime.net_role() == NetRole::Client {
            crate::pictures::use_host_files(false);
            self.link = Default::default();
            return;
        }
        for avatar in std::mem::take(&mut self.avatars) {
            let errors = self.runtime.player_removing(avatar.player);
            self.collect(errors);
        }
        let errors = self.runtime.close();
        self.collect(errors);
        self.link = Default::default();
    }

    /// A key or mouse button went down. `processed` means the game's UI used
    /// it already (for example, a click on a button), so prompts ignore it.
    pub fn input_began(&mut self, input: UserInput, processed: bool) {
        let errors = self.runtime.input_began(input, processed);
        self.collect(errors);
        if self.runtime.net_role() == NetRole::Client && input == UserInput::MouseButton1 && !processed {
            self.send_to_server(crate::net::ClientSays::Activate(true));
        }
        if let (UserInput::Key(key), false) = (input, processed)
            && let Some(slot) = SLOT_KEYS.iter().position(|k| *k == key)
        {
            self.toggle_tool(slot);
        }
        if let (UserInput::Key(key), false, Some(index)) = (input, processed, self.local())
            && let Some(active) = self.prompts_for(index).into_iter().find(|p| p.key == key)
        {
            self.avatars[index].hold =
                Some(PromptHold { prompt: active.prompt, key, held: 0.0, triggered: false });
            self.advance_hold(index, 0.0);
        }
    }

    /// A key or mouse button came back up.
    pub fn input_ended(&mut self, input: UserInput, processed: bool) {
        let errors = self.runtime.input_ended(input, processed);
        self.collect(errors);
        if self.runtime.net_role() == NetRole::Client && input == UserInput::MouseButton1 {
            self.send_to_server(crate::net::ClientSays::Activate(false));
        }
        if let (UserInput::Key(key), Some(index)) = (input, self.local())
            && let Some(hold) = self.avatars[index].hold
            && hold.key == key
        {
            self.release_hold(index);
        }
    }

    /// Uses a prompt straight away, as when the player clicks it.
    pub fn trigger_prompt(&mut self, prompt: InstanceId) {
        let Some(index) = self.local() else { return };
        if !self.in_reach(index, prompt) {
            return;
        }
        self.prompt_fired(index, prompt, false);
        self.prompt_fired(index, prompt, true);
    }

    /// A player used (or, when `ended`, let go of) a prompt. On a player's
    /// computer its own scripts hear it and the server is told.
    fn prompt_fired(&mut self, index: usize, prompt: InstanceId, ended: bool) {
        if self.runtime.net_role() == NetRole::Client {
            self.send_to_server(crate::net::ClientSays::Prompt { prompt, ended });
        }
        let player = self.avatars[index].player;
        let errors = if ended {
            self.runtime.prompt_trigger_ended(prompt, player)
        } else {
            self.runtime.prompt_triggered(prompt, player)
        };
        self.collect(errors);
    }

    /// The server's check that `player` (on another computer) may use `prompt`.
    pub(crate) fn remote_prompt(&mut self, index: usize, prompt: InstanceId, ended: bool) {
        let held = &mut self.avatars[index].held_prompts;
        if ended {
            let Some(at) = held.iter().position(|p| *p == prompt) else { return };
            held.swap_remove(at);
        } else if self.in_reach(index, prompt) {
            let held = &mut self.avatars[index].held_prompts;
            if !held.contains(&prompt) {
                if held.len() >= MAX_HELD_PROMPTS {
                    held.remove(0);
                }
                held.push(prompt);
            }
        } else {
            return;
        }
        self.prompt_fired(index, prompt, ended);
    }

    /// The nearest enabled prompt in reach of the character, if any.
    pub fn active_prompt(&self) -> Option<ActivePrompt> {
        self.prompts_for(self.local()?).into_iter().next()
    }

    /// The prompts shown to the player: the nearest in reach for each key,
    /// nearest first.
    pub fn active_prompts(&self) -> Vec<ActivePrompt> {
        self.local().map(|i| self.prompts_for(i)).unwrap_or_default()
    }

    fn in_reach(&self, index: usize, prompt: InstanceId) -> bool {
        self.prompts_for(index).iter().any(|a| a.prompt == prompt)
    }

    fn prompts_for(&self, index: usize) -> Vec<ActivePrompt> {
        let avatar = &self.avatars[index];
        let Some(character) = avatar.character else { return Vec::new() };
        let tree = self.runtime.tree().borrow();
        if character.is_dead(&tree) {
            return Vec::new();
        }
        let Some(from) = tree.get_vec3(character.root, Property::Position) else { return Vec::new() };
        let mut best: Vec<(f32, ActivePrompt)> = Vec::new();
        for prompt in tree.descendants_of_class(tree.workspace(), ClassKind::ProximityPrompt) {
            if tree.get_bool(prompt, Property::Enabled) == Some(false) {
                continue;
            }
            let Some(part) = tree.parent(prompt).ok().flatten() else { continue };
            let Some(at) = tree.get_vec3(part, Property::Position) else { continue };
            let distance = (at - from).length();
            let reach = tree.get_number(prompt, Property::MaxActivationDistance).unwrap_or(10.0) as f32;
            if distance > reach {
                continue;
            }
            let key = match tree.get_enum(prompt, Property::KeyboardKeyCode) {
                Some(EnumValue::KeyCode(k)) => k,
                _ => KeyCode::E,
            };
            if best.iter().any(|(d, a)| a.key == key && *d <= distance) {
                continue;
            }
            let duration = tree.get_number(prompt, Property::HoldDuration).unwrap_or(0.0) as f32;
            let progress = match avatar.hold {
                Some(h) if h.prompt == prompt && duration > 0.0 => (h.held / duration).min(1.0),
                Some(h) if h.prompt == prompt => 1.0,
                _ => 0.0,
            };
            best.retain(|(_, a)| a.key != key);
            best.push((distance, ActivePrompt { prompt, part, key, progress }));
        }
        best.sort_by(|a, b| a.0.total_cmp(&b.0));
        best.into_iter().map(|(_, a)| a).collect()
    }

    fn show_prompts(&mut self) {
        let Some(index) = self.local() else { return };
        let now: Vec<InstanceId> = self.prompts_for(index).into_iter().map(|p| p.prompt).collect();
        let before = std::mem::replace(&mut self.avatars[index].shown, now.clone());
        let mut errors = Vec::new();
        for gone in before.iter().filter(|p| !now.contains(p)) {
            errors.extend(self.runtime.prompt_shown(*gone, false));
        }
        for new in now.iter().filter(|p| !before.contains(p)) {
            errors.extend(self.runtime.prompt_shown(*new, true));
        }
        self.collect(errors);
    }

    /// Moves a held prompt on by `dt`, triggering it once the hold is long enough.
    pub(crate) fn advance_hold(&mut self, index: usize, dt: f32) {
        let Some(mut hold) = self.avatars[index].hold else { return };
        if !self.in_reach(index, hold.prompt) {
            // Walked away or the prompt was turned off.
            self.release_hold(index);
            return;
        }
        hold.held += dt;
        let duration =
            self.runtime.tree().borrow().get_number(hold.prompt, Property::HoldDuration).unwrap_or(0.0)
                as f32;
        if !hold.triggered && hold.held >= duration {
            hold.triggered = true;
            self.avatars[index].hold = Some(hold);
            self.prompt_fired(index, hold.prompt, false);
        } else {
            self.avatars[index].hold = Some(hold);
        }
    }

    fn release_hold(&mut self, index: usize) {
        if let Some(hold) = self.avatars[index].hold.take()
            && hold.triggered
        {
            self.prompt_fired(index, hold.prompt, true);
        }
    }

    pub fn runtime(&self) -> &ScriptRuntime {
        &self.runtime
    }

    /// The physics state: velocities, and where moving parts are drawn between ticks.
    pub fn physics(&self) -> &Physics {
        &self.physics
    }

    /// The physics state (velocities and the like), to give parts a push.
    pub fn physics_mut(&mut self) -> &mut Physics {
        &mut self.physics
    }

    /// The local player's character.
    pub fn character(&self) -> Option<Character> {
        self.local().and_then(|i| self.avatars[i].character)
    }

    /// Whether the local player's character can jump: not when its
    /// `JumpPower` is 0 (a kart game that keeps players in their seats,
    /// say), so the on-screen jump button can go.
    pub fn can_jump(&self) -> bool {
        let Some(character) = self.character() else { return true };
        let tree = self.runtime.tree().borrow();
        tree.get_number(character.humanoid, Property::JumpPower).is_none_or(|p| p > 0.0)
    }

    pub(crate) fn touched_now(&self) -> usize {
        self.runtime.tree().borrow().touched_len()
    }

    /// Notes what scripts did since `from`, before the step's physics.
    pub(crate) fn note_scripted(&mut self, from: usize) {
        let root = self.character().map(|c| c.root);
        let tree = self.runtime.tree().borrow();
        let scripted = root.and_then(|root| {
            Some(Scripted {
                root: tree.pose(root)?,
                epoch: tree.touched_epoch(),
                from,
                to: tree.touched_len(),
            })
        });
        drop(tree);
        self.scripted = scripted;
    }

    #[cfg(not(feature = "view"))]
    pub(crate) fn look(&mut self, _dt: f32) {}

    #[cfg(feature = "view")]
    pub(crate) fn shown_elsewhere(&self) -> bool {
        !std::ptr::eq(self.shown(), self)
    }

    pub fn camera_moved(&self) -> bool {
        self.camera_moved
    }

    /// The workspace camera: the view writes where it is each frame, or
    /// follows it when scripts have taken it over.
    pub fn camera(&self) -> Option<InstanceId> {
        let tree = self.runtime.tree().borrow();
        let ws = tree.workspace();
        self.camera
            .filter(|c| tree.parent(*c).ok().flatten() == Some(ws))
            .or_else(|| tree.find_first_child_of_class(ws, ClassKind::Camera).ok().flatten())
    }

    /// Particle bursts (`ParticleEmitter:Emit`) since the last call.
    pub fn take_emits(&mut self) -> Vec<(InstanceId, u32)> {
        std::mem::take(&mut self.emits)
    }

    /// Sounds that `Play` or `Stop` sent back to their beginning since the last call.
    pub fn take_sound_restarts(&mut self) -> Vec<InstanceId> {
        std::mem::take(&mut self.sound_restarts)
    }

    pub fn restart_sound(&mut self, sound: InstanceId) {
        self.sound_restarts.push(sound);
    }

    pub fn video_event(&mut self, frame: InstanceId, event: &str, video: &str) {
        let errors = self.runtime.video_event(frame, event, video);
        self.collect(errors);
    }

    /// Sounds `SoundService:PlayLocalSound` started since the last call.
    pub fn take_local_sounds(&mut self) -> Vec<playlibre_script::LocalSound> {
        std::mem::take(&mut self.local_sounds)
    }

    /// A sound played to its end: it stops and fires `Ended`.
    pub fn sound_ended(&mut self, sound: InstanceId) {
        let errors = self.runtime.sound_ended(sound);
        self.collect(errors);
    }

    /// A sound's file is here (or can't be found).
    pub fn sound_loaded(&mut self, sound: InstanceId) {
        let errors = self.runtime.sound_loaded(sound);
        self.collect(errors);
    }

    pub fn sound_looped(&mut self, sound: InstanceId, sound_id: &str, loops: u32) {
        let errors = self.runtime.sound_looped(sound, sound_id, loops);
        self.collect(errors);
    }

    /// Explosions being drawn right now.
    pub fn blasts(&self) -> &[Blast] {
        &self.blasts
    }

    /// Tells scripts what the player plays with (touch, a controller).
    pub fn set_devices(&mut self, devices: playlibre_script::Devices) {
        let errors = self.runtime.set_devices(devices);
        self.collect(errors);
    }

    /// Passes a finger on the screen to scripts (see [`playlibre_script::Runtime::touch`]).
    pub fn touch(&mut self, touch: crate::devices::ScreenTouch, time: f64) {
        self.fingers = true;
        let errors = self.runtime.touch(touch.id, touch.phase, touch.x, touch.y, touch.processed, time);
        self.collect(errors);
    }

    /// Updates what input action labels show.
    pub fn refresh_action_labels(&mut self) {
        let errors = self.runtime.refresh_action_labels();
        self.collect(errors);
    }

    /// Lets scripts' long presses see time pass.
    pub fn touch_tick(&mut self, time: f64) {
        if !self.fingers {
            return;
        }
        let errors = self.runtime.touch_tick(time);
        self.collect(errors);
    }

    /// The touch buttons the game's actions asked for.
    pub fn touch_buttons(&self) -> Vec<playlibre_script::TouchButton> {
        self.runtime.touch_buttons()
    }

    /// A touch button went down or up.
    pub fn press_touch_button(&mut self, name: &str, pressed: bool) {
        let errors = self.runtime.press_touch_button(name, pressed);
        self.collect(errors);
    }

    /// Badges a game gave the player on this computer.
    pub fn take_earned_badges(&mut self) -> Vec<String> {
        std::mem::take(&mut self.earned_badges)
    }

    /// The game's passes, from the Hub (see [`playlibre_script::ScriptRuntime::set_pass_info`]).
    pub fn set_passes(&mut self, info: Vec<playlibre_script::PassInfo>) {
        self.runtime.set_pass_info(info);
    }

    /// The passes `player` owns, once looked up on the Hub.
    pub fn add_owned_passes(&mut self, player: InstanceId, ids: Vec<i64>) {
        if let Some(user) = self.user_id_of(player) {
            self.runtime.add_owned_passes(user, ids);
        }
    }

    /// A player's `UserId`.
    pub fn user_id_of(&self, player: InstanceId) -> Option<i64> {
        self.runtime.tree().borrow().get_number(player, Property::UserId).map(|n| n as i64)
    }

    /// The player with that `UserId`.
    pub fn player_with_user_id(&self, user: i64) -> Option<InstanceId> {
        self.avatars.iter().map(|a| a.player).find(|p| self.user_id_of(*p) == Some(user))
    }

    /// A purchase prompt for `player` closed (see
    /// [`playlibre_script::ScriptRuntime::pass_prompt_finished`]).
    pub fn pass_prompt_finished(&mut self, player: InstanceId, pass: i64, bought: bool) {
        if let Some(user) = self.user_id_of(player) {
            let errors = self.runtime.pass_prompt_finished(user, pass, bought);
            self.collect(errors);
        }
    }

    /// The game's developer products, from the Hub.
    pub fn set_products(&mut self, info: Vec<playlibre_script::ProductInfo>) {
        self.runtime.set_product_info(info);
    }

    /// Takes the `PromptProductPurchase` calls scripts made: player, product id.
    pub fn take_product_prompts(&mut self) -> Vec<(InstanceId, i64)> {
        self.runtime
            .take_product_prompts()
            .into_iter()
            .filter_map(|(user, product)| Some((self.player_with_user_id(user)?, product)))
            .collect()
    }

    /// A product's purchase prompt for `player` closed.
    pub fn product_prompt_finished(&mut self, player: InstanceId, product: i64, bought: bool) {
        if let Some(user) = self.user_id_of(player) {
            let errors = self.runtime.product_prompt_finished(user, product, bought);
            self.collect(errors);
        }
    }

    /// Whether game invites can be sent from this computer now (see
    /// [`playlibre_script::ScriptRuntime::set_invites_allowed`]).
    pub fn set_invites_allowed(&mut self, can: bool) {
        self.runtime.set_invites_allowed(can);
    }

    /// Whether a script asked to show the game invite prompt to the player
    /// on this computer. Asks for anyone else close at once with nobody
    /// invited: only a player's own app can send their invites.
    pub fn take_invite_prompt(&mut self) -> bool {
        let me = self.local_player().and_then(|p| self.user_id_of(p));
        let mut asked = false;
        for user in self.runtime.take_invite_prompts() {
            if Some(user) == me {
                asked = true;
            } else {
                let errors = self.runtime.invite_prompt_closed(user, &[]);
                self.collect(errors);
            }
        }
        asked
    }

    /// The invite prompt closed: tells scripts whom the player invited, by
    /// user id.
    pub fn invite_prompt_closed(&mut self, invited: &[i64]) {
        if let Some(user) = self.local_player().and_then(|p| self.user_id_of(p)) {
            let errors = self.runtime.invite_prompt_closed(user, invited);
            self.collect(errors);
        }
    }

    /// Hands `player`'s purchase to `ProcessReceipt` (see
    /// [`playlibre_script::ScriptRuntime::process_receipt`]).
    pub fn process_receipt(&mut self, player: InstanceId, receipt: i64, product: i64, price: u32) {
        if let Some(user_id) = self.user_id_of(player) {
            let errors = self.runtime.process_receipt(&playlibre_script::ReceiptInfo {
                id: receipt,
                user_id,
                product_id: product,
                price,
            });
            self.collect(errors);
        }
    }

    /// Takes what `ProcessReceipt` answered: receipt id, whether it granted it.
    pub fn take_receipt_results(&mut self) -> Vec<(i64, bool)> {
        self.runtime.take_receipt_results()
    }

    /// Takes the codes scripts reserved servers with, for the host to
    /// reserve on the Hub.
    pub fn take_reserved(&mut self) -> Vec<String> {
        self.runtime.take_reserved()
    }

    /// Takes what the host asked the player on this computer to do, such as
    /// `{"kind": "pass", ...}` (buy a game pass) or `{"kind": "teleport", ...}`.
    pub fn take_host_asks(&mut self) -> Vec<playlibre_instance::serde_json::Value> {
        std::mem::take(&mut self.host_asks)
    }

    /// Answers something the host asked (see [`take_host_asks`](Self::take_host_asks)).
    pub fn answer_host(&mut self, answer: playlibre_instance::serde_json::Value) {
        if self.runtime.net_role() == NetRole::Client {
            self.send_answer(answer);
        } else if let Some(me) = self.local_player() {
            self.player_answers.push((me, answer));
        }
    }

    /// Asks `player` something (see [`take_host_asks`](Self::take_host_asks)):
    /// on this computer, or sent to theirs.
    pub fn ask_player(&mut self, player: InstanceId, ask: playlibre_instance::serde_json::Value) {
        if self.avatar_of(player).is_some_and(|i| !self.avatars[i].remote) {
            self.host_asks.push(ask);
        } else {
            self.send_ask(player, ask);
        }
    }

    /// Takes what players answered the host.
    pub fn take_player_answers(&mut self) -> Vec<(InstanceId, playlibre_instance::serde_json::Value)> {
        std::mem::take(&mut self.player_answers)
    }

    /// Puts back asks taken but meant for someone else.
    pub fn put_back_asks(&mut self, asks: Vec<playlibre_instance::serde_json::Value>) {
        self.host_asks.splice(0..0, asks);
    }

    /// Puts back answers taken but meant for someone else.
    pub fn put_back_answers(&mut self, answers: Vec<(InstanceId, playlibre_instance::serde_json::Value)>) {
        self.player_answers.splice(0..0, answers);
    }

    /// Lets scripts ask the Hub (see [`playlibre_script::ScriptRuntime::take_lookups`]).
    pub fn set_lookups_on(&mut self, on: bool) {
        self.runtime.set_lookups_on(on);
    }

    pub fn take_lookups(&mut self) -> Vec<String> {
        self.runtime.take_lookups()
    }

    pub fn answer_lookup(&mut self, key: &str, answer: Option<playlibre_instance::serde_json::Value>) {
        self.runtime.answer_lookup(key, answer);
    }

    /// Takes the `PromptPurchase` calls scripts made: user id, item id.
    pub fn take_item_prompts(&mut self) -> Vec<(i64, String)> {
        self.runtime.take_item_prompts()
    }

    pub fn item_prompt_finished(&mut self, user: i64, item: &str, bought: bool) {
        let errors = self.runtime.item_prompt_finished(user, item, bought);
        self.collect(errors);
    }

    /// Takes the `PromptGamePassPurchase` calls scripts made: player, pass id.
    pub fn take_pass_prompts(&mut self) -> Vec<(InstanceId, i64)> {
        self.runtime
            .take_pass_prompts()
            .into_iter()
            .filter_map(|(user, pass)| Some((self.player_with_user_id(user)?, pass)))
            .collect()
    }

    /// The game's badges, and which of them the player on this computer has.
    pub fn set_badges(&mut self, info: Vec<playlibre_script::BadgeInfo>, owned: Vec<String>) {
        self.runtime.set_badge_info(info);
        let user = self
            .local()
            .and_then(|i| self.runtime.tree().borrow().get_number(self.avatars[i].player, Property::UserId));
        if let Some(user) = user {
            self.runtime.add_owned_badges(user as i64, owned);
        }
    }

    /// A new strength (0 to 1) for the phone's vibration motor, if a script set one.
    pub fn take_vibration(&self) -> Option<f32> {
        self.runtime.take_vibration()
    }

    pub fn take_rumble(&self) -> Option<[f32; 2]> {
        self.runtime.take_rumble()
    }

    /// (Asked in Luau, which takes a while: 60 times a second is enough.)
    pub fn mouse_behavior(&self) -> playlibre_script::MouseBehavior {
        let now = self.beat.count();
        if let Some((_, last)) = self.mouse_asked.get().filter(|(at, _)| *at == now) {
            return last;
        }
        let asked = self.runtime.mouse_behavior();
        self.mouse_asked.set(Some((now, asked)));
        asked
    }

    /// The picture the mouse pointer is drawn as, if a script asked for one
    /// (see [`playlibre_script::ScriptRuntime::mouse_icon`]).
    /// Asked 60 times a second.
    pub fn mouse_icon(&self) -> Option<String> {
        let now = self.beat.count();
        let mut asked = self.icon_asked.borrow_mut();
        if asked.as_ref().is_none_or(|(at, _)| *at != now) {
            *asked = Some((now, self.runtime.mouse_icon()));
        }
        asked.as_ref().and_then(|(_, icon)| icon.clone())
    }

    /// The GUI object a controller has selected (the GUI service's
    /// SelectedObject), if any.
    pub fn gui_selected(&self) -> Option<InstanceId> {
        self.runtime.gui_selected()
    }

    /// Moves the controller's GUI selection (see
    /// [`playlibre_script::ScriptRuntime::gui_navigate`]).
    pub fn gui_navigate(&mut self, how: &str) {
        let errors = self.runtime.gui_navigate(how);
        self.collect(errors);
    }

    /// A controller's A button (or Enter) on the selected GUI object: a
    /// button is clicked, a text box takes the keyboard.
    pub fn gui_press_selected(&mut self) {
        let Some(id) = self.gui_selected() else { return };
        let class = self.runtime.tree().borrow().class(id);
        match class {
            Ok(c) if c.is_button() => self.click_button(id),
            Ok(ClassKind::TextBox) => self.focus_text_box(Some(id), false),
            _ => {}
        }
    }

    /// Whether the game wants the on-screen stick and jump button.
    pub fn touch_controls_shown(&self) -> bool {
        self.runtime.touch_controls_shown()
    }

    /// How the game lets the player move (`DevComputerMovementMode` and
    /// `DevTouchMovementMode`: the player's, else the starter player's).
    pub fn movement_modes(&self) -> MovementModes {
        let tree = self.runtime.tree().borrow();
        let number = |id: Option<InstanceId>, key: &str| match id.map(|id| tree.get_extra(id, key)) {
            Some(Ok(Some(PropertyValue::Number(n)))) if n > 0.0 => Some(n),
            _ => None,
        };
        let player = self.local_player();
        let starter = tree.service(ClassKind::StarterPlayer);
        let pick = |key| number(player, key).or_else(|| number(starter, key)).unwrap_or(0.0);
        let computer = pick("DevComputerMovementMode");
        let touch = pick("DevTouchMovementMode");
        MovementModes {
            click_to_move: computer == 2.0,
            tap_to_move: touch == 4.0,
            keys_off: computer == 3.0,
            touch_off: touch == 5.0,
        }
    }

    /// Walks the player's own character to `at` (click-to-move), as
    /// `Humanoid:MoveTo` would; steering stops it.
    pub fn walk_to(&mut self, at: Vec3) {
        let Some(c) = self.local().and_then(|i| self.avatars[i].character) else { return };
        {
            use playlibre_script::names::character::{WALK_OFFSET, WALK_TO_PART};
            let mut tree = self.runtime.tree().borrow_mut();
            let _ = tree.set_extra(c.humanoid, WALK_TO_PART, None);
            let _ = tree.set_extra(c.humanoid, WALK_OFFSET, None);
        }
        self.npcs.request(c.humanoid, Some(at));
    }

    /// Tells scripts where each screen GUI object was drawn: its top left
    /// corner and size, in pixels from the view's corner.
    pub fn set_gui_rects(&mut self, rects: Vec<(InstanceId, [f32; 4])>) {
        self.runtime.set_gui_rects(rects);
    }

    /// Tells scripts the graphics level the player picked (`None`: automatic).
    pub fn set_graphics_level(&mut self, level: Option<u8>) {
        if self.graphics_level != Some(level) {
            self.graphics_level = Some(level);
            self.runtime.set_graphics_level(level);
        }
    }

    /// Tells scripts how big the view is, in pixels.
    pub fn set_viewport(&mut self, width: f32, height: f32) {
        self.runtime.set_viewport(width, height);
    }

    /// The text box the player is typing into, if any.
    pub fn focused_text_box(&self) -> Option<InstanceId> {
        self.runtime.focused_text_box()
    }

    /// The player clicked into a text box (`Some`) or left the focused one
    /// (`None`, saying whether they pressed Enter).
    pub fn focus_text_box(&mut self, text_box: Option<InstanceId>, enter: bool) {
        let errors = self.runtime.focus_text_box(text_box, enter);
        self.collect(errors);
    }

    /// The part the camera should follow.
    pub fn focus(&self) -> Option<InstanceId> {
        if let Some(follow) = self.follow {
            return self.followed(follow);
        }
        self.character().map(|c| c.root)
    }

    /// Adds an engine note to the Output (like "Respawned").
    pub fn note(&mut self, text: impl Into<String>) {
        self.info(text);
    }

    pub(crate) fn info(&mut self, text: impl Into<String>) {
        self.push_log(LogEntry { level: LogLevel::Info, time: self.runtime.clock(), text: text.into() });
    }

    pub(crate) fn warn(&mut self, text: impl Into<String>) {
        self.push_log(LogEntry { level: LogLevel::Warn, time: self.runtime.clock(), text: text.into() });
    }

    fn push_log(&mut self, entry: LogEntry) {
        if self.runtime.net_role() == NetRole::Server && self.shared_log.len() < crate::net::LOG_BACKLOG {
            self.shared_log.push(entry.clone());
        }
        self.log.push(entry);
    }

    pub(crate) fn collect(&mut self, errors: Vec<playlibre_script::ScriptError>) {
        let time = self.runtime.clock();
        for line in self.runtime.take_output() {
            let level = match line.level {
                OutputLevel::Print => LogLevel::Info,
                OutputLevel::Warn => LogLevel::Warn,
            };
            self.push_log(LogEntry { level, time, text: line.text });
        }
        for err in errors {
            self.push_log(LogEntry { level: LogLevel::Error, time, text: tidy_trace(&err.to_string()) });
        }
    }

    /// Takes the log lines produced since the last call.
    pub fn take_log(&mut self) -> Vec<LogEntry> {
        std::mem::take(&mut self.log)
    }

    pub fn sees_server_log(&self) -> bool {
        self.sees_server_log
    }

    pub fn take_server_log(&mut self) -> Vec<LogEntry> {
        std::mem::take(&mut self.server_log)
    }

    /// Runs one frame: scripts, then character movement and physics, then
    /// touch events, then deaths and respawns. `input` drives the local
    /// player's character.
    ///
    /// A hosted game also hears from the players who joined and sends them
    /// what changed; a joined one only sends input and shows what the
    /// server sends (see [`crate::net`]).
    pub fn step(&mut self, dt: f32, input: CharacterInput) {
        if self.runtime.debug_pause().is_some() {
            return;
        }
        let low = crate::memory_low();
        if self.warned != low {
            self.warned = low;
            self.runtime.collect_garbage();
        }
        if let Some(feed) = &mut self.feed {
            feed.pump(dt);
        }
        let input = if self.killcam.is_some() {
            self.newest = None;
            CharacterInput::default()
        } else {
            input
        };
        self.gui_drag_move();
        self.step_game(dt, input);
        self.newest = None;
        self.after_step(dt);
    }

    /// The player's input as it is now, if it changed since the step began.
    pub(crate) fn newest_input(&self, input: CharacterInput) -> CharacterInput {
        self.newest.as_ref().map_or(input, |newest| self.controlled(newest.get()))
    }

    /// Whether the player's own controls say each step where to walk.
    pub(crate) fn controls_steer(&self) -> bool {
        let modes = self.movement_modes();
        self.controls.0 && !modes.keys_off && !modes.touch_off
    }

    fn controlled(&self, mut input: CharacterInput) -> CharacterInput {
        let (walk, jump) = self.controls;
        if !walk {
            input.move_dir = Vec3::ZERO;
            input.throttle = 0.0;
            input.steer = 0.0;
        }
        input.jump &= jump;
        input
    }

    fn step_game(&mut self, dt: f32, input: CharacterInput) {
        self.beat.frame(f64::from(dt));
        if self.beat.due() {
            self.tidy();
        }
        // (Scripts see which way the player walks, flat.)
        let flat = Vec3::new(input.move_dir.x, 0.0, input.move_dir.z);
        self.controls = self.runtime.player_controls(flat);
        let input = self.controlled(input);
        self.runtime.set_heading(self.character().map(|c| {
            let told = input.move_dir;
            let way = if told.x != 0.0 || told.z != 0.0 {
                told
            } else {
                let pos = self.runtime.tree().borrow().get_vec3(c.root, Property::Position);
                self.npcs.input_for(c.humanoid, pos.unwrap_or_default()).move_dir
            };
            (c.humanoid, Vec3::new(way.x, 0.0, way.z))
        }));
        match self.runtime.net_role() {
            NetRole::Client => {
                self.client_step(dt, input);
                return self.send_teleports();
            }
            NetRole::Server => self.serve_incoming(),
            NetRole::Solo => {}
        }
        self.simulate(dt, input);
        self.send_teleports();
        if self.runtime.net_role() == NetRole::Server {
            self.serve_outgoing(dt);
        }
    }

    pub fn set_breakpoints(&mut self, breakpoints: Breakpoints) {
        self.runtime.set_breakpoints(breakpoints);
    }

    pub fn debug_pause(&self) -> Option<playlibre_script::Pause> {
        self.runtime.debug_pause()
    }

    pub fn debug_resume(&mut self, how: playlibre_script::Step) {
        let errors = self.runtime.debug_resume(how);
        self.collect(errors);
    }

    pub fn debug_eval(&self, expression: &str) -> String {
        self.runtime.debug_eval(expression)
    }

    /// Which game, place and server this is, for `game.PlaceId` and the like.
    pub fn set_game_identity(&mut self, identity: playlibre_script::GameIdentity) {
        self.place_id = identity.place_id;
        self.runtime.set_game_identity(identity);
    }

    /// Sends the teleports scripts asked for to the players' computers, as
    /// `{"kind": "teleport", "place_id", "access_code", "data", "from"}`
    /// (see [`take_host_asks`](Self::take_host_asks)): the app there asks
    /// the Hub for that place's server and joins it.
    fn send_teleports(&mut self) {
        for go in self.runtime.take_teleports() {
            let ask = playlibre_instance::serde_json::json!({
                "kind": "teleport",
                "place_id": go.place_id,
                "access_code": go.access_code,
                "data": go.data,
                "from": self.place_id,
            });
            if self.runtime.net_role() == NetRole::Client {
                // A LocalScript sending this computer's player.
                self.host_asks.push(ask);
            } else if let Some(player) = self.player_with_user_id(go.user_id) {
                self.ask_player(player, ask);
            }
        }
    }

    /// Collects the scripts' garbage and frees, right away, every
    /// destroyed instance that nothing holds any more (for soak tests:
    /// otherwise how many are left waiting depends on where the collector
    /// is in its cycle, which can be thousands).
    pub fn free_unused_now(&mut self) {
        self.runtime.collect_garbage();
        self.doomed.clear();
        self.destroy_lost_now();
        let doomed = self.runtime.tree().borrow().destroyed();
        self.free(doomed);
    }

    /// Frees what the game destroyed, every [`TIDY_EVERY`] steps: a game
    /// that keeps making and destroying things (bullets, effects, players'
    /// characters) otherwise kept every one of them for as long as it ran,
    /// on the host and on every joined computer. An instance goes only
    /// some steps after it was found destroyed (so everything that runs
    /// each frame, like the renderer, has seen it go) and once no script
    /// can still reach it.
    ///
    /// A big game has tens of thousands of instances to look through, which
    /// in one go made a frame late every few seconds, so each step does a
    /// small share.
    fn tidy(&mut self) {
        let step = self.tidy_steps;
        self.tidy_steps = (step + 1) % TIDY_EVERY;
        if step < TIDY_SPREAD {
            let tree = self.runtime.tree().borrow();
            let from = if step == 0 { 0 } else { self.tidied_to };
            self.tidied_to = from + tree.len_slots().div_ceil(TIDY_SPREAD as usize);
            self.doomed.extend(tree.destroyed_in(from..self.tidied_to));
            self.lost.look(&tree, from..self.tidied_to);
        } else if step >= TIDY_EVERY - TIDY_SPREAD {
            if !self.doomed.is_empty() {
                let share = self.doomed.len().div_ceil((TIDY_EVERY - step) as usize);
                let share = self.doomed.split_off(self.doomed.len() - share);
                self.free(share);
            }
            self.destroy_lost(TIDY_EVERY - step);
        } else {
            self.sift_lost(step - TIDY_SPREAD, TIDY_EVERY - 2 * TIDY_SPREAD);
        }
    }

    /// Frees those of `doomed` (destroyed instances) that no script can reach.
    fn free(&mut self, mut doomed: Vec<InstanceId>) {
        let held = self.runtime.held(&doomed);
        doomed.retain(|id| !held.contains(id));
        self.runtime.tree().borrow_mut().purge(&doomed);
        self.runtime.freed(&doomed);
        for id in &doomed {
            self.exploded.remove(id);
            self.died.remove(id);
            self.npcs.forget(*id);
        }
        self.tidy_link(&doomed);
    }

    /// Fires the Changed events of what scripts changed this frame, and of
    /// what those handlers change in turn, before the frame is drawn (as
    /// the reference platform does): a screen that a handler turns straight back on never
    /// shows off for a frame.
    pub(crate) fn settle_changes(&mut self) {
        let mut changes = std::mem::take(&mut self.changes);
        for _ in 0..4 {
            self.note_writes(true);
            self.take_changes(&mut changes);
            if changes.is_empty() {
                break;
            }
            let errors = self.runtime.fire_changes(&changes);
            self.collect(errors);
            self.notice_deaths(&changes);
        }
        self.changes = changes;
    }

    /// Fires Died for humanoids whose health a change took to 0, whatever
    /// they belong to (as the reference platform does): players' characters and walking
    /// characters are noticed as they move too, but a humanoid with no
    /// body to move only through this.
    fn notice_deaths(&mut self, changes: &[playlibre_instance::Change]) {
        let fallen: Vec<InstanceId> = {
            let tree = self.runtime.tree().borrow();
            changes
                .iter()
                .filter_map(|c| match c {
                    playlibre_instance::Change::PropertyChanged { id, property: Property::Health } => {
                        Some(*id)
                    }
                    _ => None,
                })
                .filter(|id| tree.class(*id) == Ok(ClassKind::Humanoid))
                .filter(|id| tree.get_number(*id, Property::Health).is_some_and(|h| h <= 0.0))
                .collect()
        };
        for humanoid in fallen {
            self.fire_died(humanoid);
        }
        // A humanoid whose neck broke dies (its Died follows the health).
        let broken: Vec<InstanceId> = {
            let tree = self.runtime.tree().borrow();
            changes
                .iter()
                .filter_map(|c| match c {
                    playlibre_instance::Change::Reparented { id, old_parent: Some(old), .. } => {
                        crate::character::neck_broken_by(&tree, *id, *old)
                    }
                    _ => None,
                })
                .collect()
        };
        let mut tree = self.runtime.tree().borrow_mut();
        for humanoid in broken {
            let _ = tree.set(humanoid, Property::Health, PropertyValue::Number(0.0));
        }
    }

    /// Fires `humanoid`'s Died event, the first time only.
    pub(crate) fn fire_died(&mut self, humanoid: InstanceId) {
        if self.died.insert(humanoid) {
            let errors = self.runtime.humanoid_died(humanoid);
            self.collect(errors);
        }
    }

    fn simulate(&mut self, dt: f32, input: CharacterInput) {
        let began = web_time::Instant::now();
        let before_scripts = self.touched_now();
        // Everything that changed since last frame, for Changed events.
        let mut changes = std::mem::take(&mut self.changes);
        self.runtime.tree().borrow_mut().take_changes(&mut changes);
        let errors = self.runtime.fire_changes(&changes);
        self.collect(errors);
        self.notice_deaths(&changes);
        self.changes = changes;
        let mut changed = began.elapsed().as_secs_f64();
        let errors = self.runtime.advance(dt as f64);
        self.collect(errors);
        let at = web_time::Instant::now();
        self.settle_changes();
        changed += at.elapsed().as_secs_f64();
        self.look(dt);
        let errors = self.runtime.finish_step(dt as f64);
        self.collect(errors);
        let at = web_time::Instant::now();
        self.settle_changes();
        changed += at.elapsed().as_secs_f64();
        self.camera_moved = self.runtime.take_camera_set();
        self.note_scripted(before_scripts);
        let scripted = began.elapsed().as_secs_f64();
        let physics_time;
        for index in 0..self.avatars.len() {
            self.advance_hold(index, dt);
        }
        self.show_prompts();

        let tree = self.runtime.tree().clone();
        self.explode(&tree);
        {
            let mut t = tree.borrow_mut();
            for part in self.runtime.take_break_requests() {
                self.breaking.shatter(&mut t, &mut self.physics, part, None);
            }
            self.breaking.clear_pieces(&mut t, dt);
            self.breaking.look(&t, dt);
        }
        self.blasts.retain_mut(|b| {
            b.age += dt;
            b.age < BLAST_TIME
        });
        for (player, why) in self.runtime.take_kicks() {
            self.kick(player, &why);
        }
        for (user, badge) in self.runtime.take_badge_awards() {
            self.give_badge(user, badge);
        }
        for player in self.runtime.take_load_requests() {
            if let Some(index) = self.avatar_of(player) {
                self.respawn(index);
            }
        }
        let mut walks_ended = Vec::new();
        let mut asked = std::collections::HashSet::new();
        for (humanoid, request) in self.runtime.take_move_requests() {
            if matches!(request, MoveRequest::Along(_)) {
                asked.insert(humanoid);
            } else {
                asked.remove(&humanoid);
            }
            walks_ended.extend(self.npcs.ask(humanoid, request).map(|h| (h, false)));
        }
        let steers = self.controls_steer();
        self.npcs.follow_parts(&tree.borrow());
        let local = self.local();
        let input = self.newest_input(input);
        let mut inputs: Vec<CharacterInput> = self
            .avatars
            .iter()
            .enumerate()
            .map(|(i, a)| if Some(i) == local { input } else { a.input })
            .collect();
        let mut seat_changes = Vec::new();
        let (result, died) = {
            let mut tree = tree.borrow_mut();
            for (i, (avatar, input)) in self.avatars.iter().zip(inputs.iter_mut()).enumerate() {
                if let Some(c) = avatar.character.filter(|c| !c.is_dead(&tree)) {
                    let pos = tree.get_vec3(c.root, Property::Position);
                    let by = (asked.contains(&c.humanoid), steers || Some(i) != local);
                    walks_ended.extend(self.npcs.steer(c.humanoid, pos, input, by).map(|h| (h, false)));
                    if tree.get_bool(c.humanoid, Property::Jump) == Some(true) {
                        input.jump = true;
                        let _ = tree.set(c.humanoid, Property::Jump, PropertyValue::Bool(false));
                    }
                }
            }
            self.emits.extend(self.runtime.take_emit_requests());
            keep_newest(&mut self.emits, MOST_EMITS);
            self.sound_restarts.extend(self.runtime.take_sound_restarts());
            keep_newest(&mut self.sound_restarts, MOST_SOUND_RESTARTS);
            self.local_sounds.extend(self.runtime.take_local_sounds());
            keep_newest(&mut self.local_sounds, MOST_LOCAL_SOUNDS);
            for (seat, humanoid) in self.runtime.take_sit_requests() {
                for avatar in &mut self.avatars {
                    if let Some(c) = avatar.character.filter(|c| c.humanoid == humanoid && !c.is_dead(&tree))
                    {
                        if avatar.seating.seat().is_some_and(|s| s != seat) {
                            seat_changes.extend(avatar.seating.stand(&mut tree, c));
                        }
                        seat_changes.extend(avatar.seating.sit(&mut tree, c, seat));
                    }
                }
            }
            for (avatar, input) in self.avatars.iter_mut().zip(inputs.iter_mut()) {
                let was_seated = avatar.seating.seat().is_some();
                let (seated_input, change) =
                    avatar.seating.before_physics(&mut tree, avatar.character, *input, dt);
                seat_changes.extend(change);
                if was_seated {
                    // Sitting: the keys went to the seat. Jumping off leaps up.
                    if let Some(c) = avatar.character.filter(|_| input.jump && seated_input.jump) {
                        let power = tree.get_number(c.humanoid, Property::JumpPower).unwrap_or(50.0) as f32;
                        self.physics.set_velocity(c.root, Vec3::new(0.0, power, 0.0));
                    }
                    *input = CharacterInput::default();
                }
            }
            self.physics.set_collision_rules(self.runtime.collision_rules());
            let mut asked = Vec::new();
            for (part, request) in self.runtime.take_velocity_requests() {
                let id = self.moved_by(&tree, part);
                if tree.get_bool(id, Property::Anchored) != Some(false) {
                    match request {
                        VelocityRequest::Set(v) => self.physics.set_belt(&mut tree, id, names::BELT, v),
                        VelocityRequest::Spin(v) => self.physics.set_belt(&mut tree, id, names::BELT_SPIN, v),
                        VelocityRequest::Add(_) => {}
                    }
                    continue;
                }
                asked.push((part, id));
                self.owners.push(id, request);
                let v = match request {
                    VelocityRequest::Set(v) => v,
                    VelocityRequest::Add(dv) => self.physics.velocity(id) + dv,
                    VelocityRequest::Spin(spin) => {
                        self.physics.set_angular_velocity(id, spin);
                        continue;
                    }
                };
                self.physics.set_velocity(id, v);
            }
            let mut riders = Vec::new();
            for (avatar, input) in self.avatars.iter().zip(inputs.iter()) {
                if avatar.moves_itself(&tree) {
                    if let Some(c) = avatar.character {
                        self.physics.hold(c.root);
                        riders.extend(avatar.ride.part().map(|part| (c.root, self.moved_by(&tree, part))));
                    }
                } else if let Some(c) = avatar.character.filter(|c| !c.is_dead(&tree)) {
                    c.drive(&tree, &mut self.physics, *input, dt);
                    c.share_moving(&mut tree, &self.physics);
                }
            }
            let player_models: Vec<InstanceId> =
                self.avatars.iter().filter_map(|a| a.character.map(|c| c.model)).collect();
            let poses = self.npcs.before_physics(&mut tree, &mut self.physics, &player_models, dt);
            crate::seat::drive_vehicles(&mut tree, &mut self.physics, dt, &|seat| {
                let root = self.welds.root_for(seat);
                self.owners.owned.get(&root).is_none_or(|o| !o.heard).then_some(root)
            });
            let (_, on_heads, groups) = self.welds.pose_joints(&mut tree, dt, &|_| true);
            self.physics.set_on_heads(on_heads);
            let pushed: Vec<_> = asked
                .into_iter()
                .map(|(part, id)| (part, id, self.physics.velocity(id), self.physics.angular_velocity(id)))
                .collect();
            self.welds.before_physics_with(&tree, &mut self.physics, &groups);
            // Welded since the last step: the push goes to what it moves with now.
            for (part, id, v, spin) in pushed {
                let root = self.moved_by(&tree, part);
                if root != id {
                    self.physics.set_velocity(root, v);
                    self.physics.set_angular_velocity(root, spin);
                }
            }
            let goals = self.runtime.drag_goals();
            let due = self.physics.due(dt);
            let ticks = due > 0.0;
            if ticks {
                let ties = crate::movers::apply(&tree, &self.welds, &mut self.physics, &goals, due);
                self.hinges.before_physics(&tree, &mut self.physics, due, ties, &self.welds, &|_| true);
            }
            for avatar in &self.avatars {
                avatar.seating.hold(&mut self.physics, &self.welds, avatar.character);
            }
            for (part, owned) in &self.owners.owned {
                if owned.heard {
                    self.physics.hold(*part);
                    self.physics.set_velocity(*part, owned.velocity);
                    self.physics.set_angular_velocity(*part, owned.spin);
                }
            }
            let mut heard = Vec::new();
            self.runtime.touch_listeners(&mut heard);
            heard.extend(self.avatars.iter().filter_map(|a| a.character.map(|c| c.root)));
            heard.extend(self.breaking.breakable().iter().copied());
            self.physics.hear_touches(heard);
            let before = if self.breaking.breakable().is_empty() {
                Default::default()
            } else {
                self.physics.velocities().iter().map(|(k, v)| (*k, *v)).collect()
            };
            let own = self.avatars.iter().find(|a| !a.remote).and_then(|a| a.character);
            self.physics.set_own(own.filter(|c| !c.is_dead(&tree)).map(|c| c.root));
            self.physics.set_riders(riders);
            let physics_began = web_time::Instant::now();
            let result = self.physics.step(&mut tree, dt);
            physics_time = physics_began.elapsed().as_secs_f64();
            for avatar in &self.avatars {
                if let Some(c) = avatar.character.filter(|_| avatar.moves_itself(&tree)) {
                    self.physics.feel_ground(&tree, c.model, c.root);
                    c.share_moving(&mut tree, &self.physics);
                }
            }
            for part in self.breaking.hit(&tree, &result.touches, &before) {
                self.breaking.shatter(&mut tree, &mut self.physics, part, None);
            }
            for avatar in &mut self.avatars {
                if let Some(c) = avatar.character.filter(|c| !c.is_dead(&tree)) {
                    c.follow(&mut tree, &mut avatar.body);
                }
            }
            let runtime = &self.runtime;
            let anim = |humanoid, base| runtime.animation_pose_over(humanoid, base);
            let (ended, died) = self.npcs.after_physics(&mut tree, &poses, dt, &anim);
            self.welds.after_physics(&mut tree);
            if ticks {
                self.hinges.after_physics(&mut tree);
            }
            for avatar in &mut self.avatars {
                if !avatar.moves_itself(&tree) {
                    avatar.ride = Default::default();
                    continue;
                }
                let went = avatar.ride.went(&tree);
                let Some(c) = avatar.character.filter(|_| went != Vec3::ZERO) else { continue };
                let Some(pos) = tree.get_vec3(c.root, Property::Position) else { continue };
                // (One a script moved stays where it was put.)
                if avatar.moved_to.is_none_or(|at| (at - pos).length() <= 0.05) {
                    let _ = tree.set(c.root, Property::Position, PropertyValue::Vec3(pos + went));
                    avatar.moved_to = tree.get_vec3(c.root, Property::Position);
                    c.follow(&mut tree, &mut avatar.body);
                }
            }
            crate::sensors::update(&mut tree, &self.physics);
            for avatar in &mut self.avatars {
                avatar.seating.after_physics(&mut tree, avatar.character, &mut avatar.body);
                // Touching a free seat sits the character down.
                if let Some(c) = avatar.character.filter(|c| !c.is_dead(&tree))
                    && avatar.seating.can_sit()
                    && let Some(seat) = crate::seat::touched_seat(&tree, c.root, &result.touches)
                {
                    seat_changes.extend(avatar.seating.sit(&mut tree, c, seat));
                    avatar.seating.after_physics(&mut tree, avatar.character, &mut avatar.body);
                }
                if let (Some(c), Some(seat)) = (avatar.character, avatar.seating.seat()) {
                    self.physics.ride(&tree, c.root, seat);
                }
            }
            walks_ended.extend(ended);
            for avatar in &self.avatars {
                if let Some(c) = avatar.character {
                    walks_ended
                        .extend(self.npcs.finish_walks(&tree, dt, |h| (h == c.humanoid).then_some(c.root)));
                }
            }
            (result, died)
        };
        for change in seat_changes {
            let errors = self.runtime.seated(change.humanoid, change.seat);
            self.collect(errors);
        }
        for (humanoid, reached) in walks_ended {
            let errors = self.runtime.move_finished(humanoid, reached);
            self.collect(errors);
        }
        for humanoid in died {
            {
                let mut t = tree.borrow_mut();
                if let Some(model) = t.parent(humanoid).ok().flatten() {
                    crate::character::fall_apart(&mut t, &mut self.physics, model);
                }
            }
            self.fire_died(humanoid);
        }
        self.share_roots();
        self.runtime.set_velocities(self.physics.velocities().iter().map(|(k, v)| (*k, *v)).collect());
        self.runtime.set_angular_velocities(
            self.physics.angular_velocities().iter().map(|(k, v)| (*k, *v)).collect(),
        );
        self.start_swings();
        for (index, input) in inputs.into_iter().enumerate() {
            self.pose_character(index, input, dt);
            self.refresh_hotbar(index);
        }

        let touchable = |a: InstanceId, b: InstanceId| {
            let t = tree.borrow();
            [a, b].iter().all(|p| t.get_bool(*p, Property::CanTouch) != Some(false))
        };
        for (a, b) in result.touches {
            if !touchable(a, b) {
                continue;
            }
            let mut errors = self.runtime.fire_touched(a, b);
            errors.extend(self.runtime.fire_touched(b, a));
            self.collect(errors);
        }
        for (a, b) in result.untouches {
            let alive = {
                let t = tree.borrow();
                [a, b].iter().all(|p| t.exists(*p) && !t.is_destroyed(*p).unwrap_or(true))
            };
            if alive {
                let mut errors = self.runtime.fire_touch_ended(a, b);
                errors.extend(self.runtime.fire_touch_ended(b, a));
                self.collect(errors);
            }
        }
        for id in result.fell {
            let mut t = tree.borrow_mut();
            let mut model = t.parent(id).ok().flatten();
            let _ = t.destroy(id);
            // The last part of a model takes the model with it.
            while let Some(m) = model.filter(|m| t.class(*m) == Ok(ClassKind::Model)) {
                let mut parts = false;
                let _ = t.visit_descendants(m, |d| parts |= t.class(d).is_ok_and(|c| c.is_physical()));
                if parts {
                    break;
                }
                model = t.parent(m).ok().flatten();
                let _ = t.destroy(m);
            }
        }

        for index in 0..self.avatars.len() {
            self.handle_death(index, dt);
        }
        let t = &mut self.frame_times;
        t.frames += 1;
        t.change_events += changed;
        t.scripts += scripted - changed;
        t.physics += physics_time;
        t.other += began.elapsed().as_secs_f64() - scripted - physics_time;
    }

    /// The part physics moves for `part`: its assembly's root, or its body's.
    pub(crate) fn moved_by(&self, tree: &InstanceTree, part: InstanceId) -> InstanceId {
        let root = self.welds.root_for(part);
        crate::character::body_root(tree, root).unwrap_or(root)
    }

    /// Tells scripts which part each welded part moves with.
    pub(crate) fn share_roots(&mut self) {
        if let Some(roots) = self.welds.changed_roots() {
            self.runtime.set_roots(roots);
        }
        self.runtime.set_grounds(self.physics.ground_velocities().iter().map(|(k, v)| (*k, *v)).collect());
    }

    /// Where frame time went since the last call, and resets the sums.
    pub fn take_frame_times(&mut self) -> FrameTimes {
        std::mem::take(&mut self.frame_times)
    }

    /// Sets off every explosion that has arrived in the workspace: each
    /// part in reach is hit, characters in reach die, and loose parts are
    /// thrown away from the middle.
    fn explode(&mut self, tree: &SharedTree) {
        let fresh: Vec<InstanceId> = {
            let t = tree.borrow();
            t.descendants_of_class(t.workspace(), ClassKind::Explosion)
                .into_iter()
                .filter(|e| !self.exploded.contains(e))
                .collect()
        };
        for explosion in fresh {
            self.exploded.insert(explosion);
            let (at, radius, pressure, hits) = {
                let t = tree.borrow();
                let at = t.get_vec3(explosion, Property::Position).unwrap_or_default();
                let radius = t.get_number(explosion, Property::BlastRadius).unwrap_or(4.0) as f32;
                let pressure = t.get_number(explosion, Property::BlastPressure).unwrap_or(0.0) as f32;
                let mut hits = Vec::new();
                for part in t.descendants_of_class(t.workspace(), ClassKind::Part) {
                    let (Some(pos), Some(size)) =
                        (t.get_vec3(part, Property::Position), t.get_vec3(part, Property::Size))
                    else {
                        continue;
                    };
                    // The distance to the nearest point of the part's box.
                    let half = size / 2.0;
                    let d = pos - at;
                    let out = |d: f32, h: f32| (d.abs() - h).max(0.0);
                    let gap = Vec3::new(out(d.x, half.x), out(d.y, half.y), out(d.z, half.z)).length();
                    if gap <= radius {
                        hits.push((part, gap, pos));
                    }
                }
                (at, radius, pressure, hits)
            };
            self.blasts.push(Blast { position: at, radius, age: 0.0 });
            for &(part, distance, pos) in &hits {
                let errors = self.runtime.explosion_hit(explosion, part, distance);
                self.collect(errors);
                let mut t = tree.borrow_mut();
                if t.is_destroyed(part).unwrap_or(true) {
                    continue;
                }
                // Anything in a character's model takes the character with it.
                let model = t.parent(part).ok().flatten();
                let shielded = model.is_some_and(|m| {
                    t.find_first_child_of_class(m, ClassKind::ForceField).ok().flatten().is_some()
                });
                if let Some(humanoid) = model
                    .filter(|_| !shielded)
                    .and_then(|m| t.find_first_child_of_class(m, ClassKind::Humanoid).ok().flatten())
                {
                    let _ = t.set(humanoid, Property::Health, PropertyValue::Number(0.0));
                }
                let thrown = if pressure > 0.0 && t.get_bool(part, Property::Breakable) == Some(true) {
                    self.breaking.shatter(&mut t, &mut self.physics, part, Some(at))
                } else {
                    vec![part]
                };
                for part in thrown {
                    if t.get_bool(part, Property::Anchored) != Some(false) || pressure <= 0.0 {
                        continue;
                    }
                    let pos = t.get_vec3(part, Property::Position).unwrap_or(pos);
                    let mass = playlibre_instance::physical::mass(&t, part).max(0.5);
                    let away = (pos - at).normalize_or_zero() + Vec3::new(0.0, 0.6, 0.0);
                    let speed = (pressure / 5_000.0).min(250.0) / mass.sqrt()
                        * (1.0 - distance / radius.max(0.01) * 0.5);
                    let more = away.normalize_or_zero() * speed;
                    self.owners.push(part, VelocityRequest::Add(more));
                    let v = self.physics.velocity(part) + more;
                    self.physics.set_velocity(part, v);
                }
            }
        }
    }

    fn handle_death(&mut self, index: usize, dt: f32) {
        let tree = self.runtime.tree().clone();
        if let Some(left) = self.avatars[index].first_spawn_in.as_mut() {
            *left -= dt;
            if *left <= 0.0 {
                self.avatars[index].first_spawn_in = None;
                if self.avatars[index].character.is_none() && self.auto_loads(&tree) {
                    self.spawn_character(index);
                }
            }
        }
        if let Some(left) = self.avatars[index].appearance_wait.as_mut() {
            *left -= dt;
            if *left <= 0.0 {
                self.appearance_loaded(index);
            }
        }
        let avatar = &mut self.avatars[index];
        // The spawn shield wears off.
        if let Some((field, left)) = avatar.shield.as_mut() {
            *left -= dt;
            if *left <= 0.0 {
                let _ = tree.borrow_mut().destroy(*field);
                avatar.shield = None;
            }
        }
        let Some(character) = avatar.character else { return };
        if let Some(remaining) = avatar.respawn_in.as_mut() {
            *remaining -= dt;
            if *remaining <= 0.0 {
                self.respawn(index);
                if !self.avatars[index].remote {
                    self.info("Respawned");
                }
            }
        } else if !avatar.death_seen && character.is_dead(&tree.borrow()) {
            avatar.death_seen = true;
            if !avatar.remote {
                self.info("Your character died");
            }
            crate::character::fall_apart(&mut tree.borrow_mut(), &mut self.physics, character.model);
            self.fire_died(character.humanoid);
            // Without auto-loading, a script brings the character back with LoadCharacter.
            if self.auto_loads(&tree) {
                let delay = {
                    let t = tree.borrow();
                    t.service(ClassKind::Players)
                        .and_then(|p| t.get_number(p, Property::RespawnTime))
                        .map_or(RESPAWN_DELAY, |d| d as f32)
                };
                self.avatars[index].respawn_in = Some(delay);
            }
        }
    }

    /// Whether characters spawn by themselves (the players service's `CharacterAutoLoads`).
    fn auto_loads(&self, tree: &SharedTree) -> bool {
        let t = tree.borrow();
        t.service(ClassKind::Players).and_then(|p| t.get_bool(p, Property::CharacterAutoLoads)) != Some(false)
    }

    /// Removes a player's character, if any, and spawns a fresh one.
    fn respawn(&mut self, index: usize) {
        let tree = self.runtime.tree().clone();
        self.avatars[index].respawn_in = None;
        if let Some(c) = self.avatars[index].character {
            let change = self.avatars[index].seating.stand(&mut tree.borrow_mut(), c);
            if let Some(change) = change {
                let errors = self.runtime.seated(change.humanoid, change.seat);
                self.collect(errors);
            }
        }
        let player = self.avatars[index].player;
        if let Some(character) = self.avatars[index].character.take() {
            let errors = self.runtime.character_removing(player, character.model);
            self.collect(errors);
            let _ = tree.borrow_mut().destroy(character.model);
            self.copy_starter_gui(index, true);
        }
        self.spawn_character(index);
    }
}

/// Copies every child of `from` (if there is one) into `into`, returning the copies.
/// The engine's `PlayerModule` (with its `ControlModule` and `CameraModule`)
/// in a player's scripts, unless the game brought its own.
fn add_player_module(t: &mut InstanceTree, scripts: InstanceId) {
    if t.find_first_child(scripts, "PlayerModule").ok().flatten().is_some() {
        return;
    }
    let mark = |t: &mut InstanceTree, name: &str, parent: InstanceId| -> Option<InstanceId> {
        let id = t.create(ClassKind::ModuleScript, name).ok()?;
        t.set_extra(id, playlibre_script::BUILT_IN_MODULE, Some(PropertyValue::String(name.into()))).ok()?;
        t.set_parent(id, Some(parent)).ok()?;
        Some(id)
    };
    if let Some(module) = mark(t, "PlayerModule", scripts) {
        mark(t, "ControlModule", module);
        mark(t, "CameraModule", module);
    }
}

fn copy_children(tree: &mut InstanceTree, from: Option<InstanceId>, into: InstanceId) -> Vec<InstanceId> {
    let Some(from) = from else { return Vec::new() };
    let children = tree.children(from).map(<[InstanceId]>::to_vec).unwrap_or_default();
    children
        .into_iter()
        .filter_map(|child| {
            let copy = tree.clone_subtree(child).ok()?;
            tree.set_parent(copy, Some(into)).ok()?;
            Some(copy)
        })
        .collect()
}

/// Puts a player who just joined on the auto-assignable team with the
/// fewest players, if the game has teams.
fn auto_assign_team(tree: &mut InstanceTree, player: InstanceId) {
    let Some(teams) = tree.service(ClassKind::Teams) else { return };
    let players: Vec<InstanceId> = tree
        .service(ClassKind::Players)
        .and_then(|p| tree.children(p).ok())
        .map(|c| c.to_vec())
        .unwrap_or_default();
    let candidates: Vec<InstanceId> = tree
        .children(teams)
        .unwrap_or_default()
        .iter()
        .copied()
        .filter(|t| {
            tree.class(*t) == Ok(ClassKind::Team) && tree.get_bool(*t, Property::AutoAssignable) == Some(true)
        })
        .collect();
    let count =
        |team: InstanceId| players.iter().filter(|p| tree.get_ref(**p, Property::Team) == Some(team)).count();
    // The first of the smallest teams, so the result doesn't depend on chance.
    let Some(team) = candidates.iter().copied().min_by_key(|t| count(*t)) else { return };
    let _ = tree.set(player, Property::Team, PropertyValue::Ref(Some(team)));
    let _ = tree.set(player, Property::Neutral, PropertyValue::Bool(false));
}

/// Convenience for tests and tools: a session over a fresh copy of `tree`,
/// with the character there from the start (see
/// [`PlaySession::load_characters_now`]) and scripts that never put off work
/// because the computer is busy, so it plays the same each time.
pub fn start_on(tree: InstanceTree, with_character: bool) -> Result<PlaySession, String> {
    let mut session = PlaySession::start(std::rc::Rc::new(std::cell::RefCell::new(tree)), with_character)?;
    session.load_characters_now();
    session.runtime().set_steady(true);
    Ok(session)
}

/// An error's text without the stack frames that are PlayLibre's own
/// machinery rather than the game's scripts.
fn click_detector(tree: &InstanceTree, part: InstanceId) -> Option<InstanceId> {
    let mut at = Some(part);
    while let Some(id) = at {
        if (id == part || tree.class(id).is_ok_and(|c| c != ClassKind::Workspace && c.is_a(ClassKind::Model)))
            && let Some(detector) =
                tree.find_first_child_of_class(id, ClassKind::ClickDetector).ok().flatten()
        {
            return Some(detector);
        }
        at = tree.parent(id).ok().flatten();
    }
    None
}

/// The enabled DragDetector that dragging `part` uses: one inside the part,
/// or inside a model it is in.
fn drag_detector(tree: &InstanceTree, part: InstanceId) -> Option<InstanceId> {
    if !tree.class(part).ok()?.is_physical() {
        return None;
    }
    let mut at = Some(part);
    while let Some(id) = at {
        if id == part || tree.class(id).is_ok_and(|c| c != ClassKind::Workspace && c.is_a(ClassKind::Model)) {
            let found = tree.children(id).ok()?.iter().copied().find(|c| {
                playlibre_instance::surface::is_kept_class(tree, *c, "DragDetector")
                    && tree.extra_bool(*c, "Enabled") != Some(false)
            });
            if found.is_some() {
                return found;
            }
        }
        at = tree.parent(id).ok().flatten();
    }
    None
}

fn tidy_trace(text: &str) -> String {
    text.lines()
        .filter(|l| {
            let l = l.trim();
            l != "[C]: in ?" && !l.starts_with("__mlua")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The reference platform's TouchGui on phones and tablets, where games
/// find the jump button and thumbstick to place their own buttons by.
pub(crate) fn add_touch_gui(t: &mut InstanceTree, gui: InstanceId) {
    if !cfg!(any(target_os = "android", target_os = "ios")) {
        return;
    }
    use playlibre_instance::UDim2;
    let make = |t: &mut InstanceTree, class, name: &str, parent, size: UDim2, at: UDim2| {
        let id = t.create(class, name).ok()?;
        let _ = t.set(id, Property::Size, PropertyValue::UDim2(size));
        let _ = t.set(id, Property::Position, PropertyValue::UDim2(at));
        let _ = t.set(id, Property::BackgroundTransparency, PropertyValue::Number(1.0));
        t.set_parent(id, Some(parent)).ok()?;
        Some(id)
    };
    let Ok(screen) = t.create(ClassKind::ScreenGui, "TouchGui") else { return };
    let _ = t.set(screen, Property::ResetOnSpawn, PropertyValue::Bool(false));
    if t.set_parent(screen, Some(gui)).is_err() {
        return;
    }
    let whole = UDim2::new(1.0, 0.0, 1.0, 0.0);
    let Some(frame) = make(t, ClassKind::Frame, "TouchControlFrame", screen, whole, UDim2::default()) else {
        return;
    };
    let stick = (UDim2::new(0.4, 0.0, 0.6667, 0.0), UDim2::new(0.0, 0.0, 0.3333, 0.0));
    make(t, ClassKind::Frame, "DynamicThumbstickFrame", frame, stick.0, stick.1);
    if let Some(jump) = make(
        t,
        ClassKind::ImageLabel,
        "JumpButton",
        frame,
        UDim2::new(0.0, 70.0, 0.0, 70.0),
        UDim2::new(1.0, -95.0, 1.0, -90.0),
    ) {
        let _ = t.set(jump, Property::ImageTransparency, PropertyValue::Number(1.0));
    }
}
