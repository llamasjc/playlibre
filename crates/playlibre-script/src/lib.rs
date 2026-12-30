//! Luau scripting for PlayLibre.
//!
//! A [`ScriptRuntime`] owns one sandboxed Luau VM bound to an
//! [`InstanceTree`]. Scripts read and change the tree through the API
//! described in [`names`]; the host drives time forward with
//! [`ScriptRuntime::step`], which fires the per-frame signal.
//!
//! ```
//! use playlibre_script::ScriptRuntime;
//!
//! let runtime = ScriptRuntime::new_with_tree(Default::default()).unwrap();
//! runtime.run("hello", r#"
//!     local part = Instance.new("Part")
//!     part.Parent = workspace
//!     game:GetService("RunService").Heartbeat:Connect(function(dt)
//!         part.Position += Vector3.new(dt, 0, 0)
//!     end)
//! "#).unwrap();
//! runtime.step(0.5);
//! ```

mod anim_files;
mod animation;
mod bindings;
mod bus;
mod calls;
mod cframe_fast;
mod clock;
#[cfg(target_arch = "wasm32")]
pub use clock::page_time;
mod compat;
pub mod cores;
mod debugger;
pub mod drawn;
mod effects;
mod encoding;
mod fast;
pub mod filter;
mod gui_layout;
mod items;
#[cfg(not(target_arch = "wasm32"))]
mod kept;
mod keyframes;
mod known;
mod lanes;
mod lenient;
pub mod names;
mod net;
mod parallel;
mod pathfinding;
pub mod precompile;
mod quick;
mod random_fast;
pub mod reflection;
mod services;
mod shared_table;
pub mod shield;
mod sound;
mod starts;
mod styles;
mod terrain;
pub mod threads;
mod types;
mod values_fast;
mod vector;
pub mod web;
mod world;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use mlua::Lua;
use playlibre_instance::{ClassKind, InstanceId, InstanceTree, KeyCode, Property, PropertyValue, Vec3};

pub use anim_files::{AnimationFile, set_animation_files, set_animation_reader};
pub use animation::sample_clip;
pub use debugger::{Frame, Pause, Step};
#[cfg(not(target_arch = "wasm32"))]
pub use kept::set_script_cache;

/// The key animation addresses that mean the same animation share: the
/// asset number of `rbxassetid://123` or `...?id=123`, else the address.
pub fn animation_key(id: &str) -> String {
    keyframes::id_key(id)
}
pub use compat::assembly_root;
pub use mlua;
pub use playlibre_bus;

/// What scripts sent to the game's other servers: published messages, and
/// memory store calls by ticket (see [`ScriptRuntime::take_bus_requests`]).
pub type BusRequests = (Vec<playlibre_bus::Message>, Vec<(u64, playlibre_bus::Op)>);

/// Whether anything here loads sounds, so `IsLoaded` waits for it.
pub static SOUNDS_LOAD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether the 3D view should be drawn: a script can turn it off
/// (`RunService:Set3dRenderingEnabled(false)`, as loading screens do).
pub static RENDERING_3D: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
pub use net::{
    NetMessage, NetRole, UNRELIABLE_LIMIT, UNRELIABLE_REMOTE_EVENT, decode as decode_net_value,
    encode as encode_net_value, is_unreliable, map_instances, wire_size,
};
pub use sound::LocalSound;
pub use world::{
    BadgeInfo, DragGoal, GameIdentity, JoinData, MoveRequest, PassInfo, ProductInfo, ReceiptInfo, Teleport,
    VelocityRequest,
};

/// Which step of a drag a [`ScriptRuntime::drag`] call is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DragPhase {
    Start,
    Move,
    End,
}

impl DragPhase {
    pub(crate) fn name(self) -> &'static str {
        match self {
            DragPhase::Start => "start",
            DragPhase::Move => "move",
            DragPhase::End => "end",
        }
    }
}

/// What data stores hold: store, then key, then value.
pub type SavedData =
    std::collections::BTreeMap<String, std::collections::BTreeMap<String, serde_json::Value>>;

/// Measures GUI text: the text, its size in points, the width it wraps at
/// and its font (an `Enum.Font` name, or a weight, style and family), giving
/// how wide and tall it is. The app hands in the one its GUI
/// draws with, so `TextService:GetTextSize` matches what players see.
pub type TextMeasure = fn(&str, f32, f32, &str) -> (f32, f32);

static TEXT_MEASURE: std::sync::OnceLock<TextMeasure> = std::sync::OnceLock::new();

/// Sets how [`TextMeasure`] text is measured. Only the first call counts.
pub fn set_text_measure(measure: TextMeasure) {
    let _ = TEXT_MEASURE.set(measure);
}

/// How big `text` is at `size`, wrapped at `width`: with the app's measure
/// if it gave one, or estimated (half a point of width a character, wrapped
/// at spaces, one `size` a line).
pub(crate) fn measure_text(text: &str, size: f32, width: f32, font: &str) -> (f32, f32) {
    if text.is_empty() {
        return (0.0, size);
    }
    if let Some(measure) = TEXT_MEASURE.get() {
        // The app's measure is only for its main thread.
        if parallel::active() {
            parallel::forbid("measuring text");
        }
        return measure(text, size, width, font);
    }
    let char_width = size * 0.5;
    let max_chars = if width.is_finite() && width > 0.0 {
        (width / char_width).floor().max(1.0) as usize
    } else {
        usize::MAX
    };
    let mut lines = 0usize;
    let mut widest = 0usize;
    for line in text.split('\n') {
        let mut current = 0usize;
        lines += 1;
        for word in line.split(' ') {
            let n = word.chars().count();
            let needed = if current == 0 { n } else { current + 1 + n };
            if needed <= max_chars || current == 0 {
                current = needed;
                // A word longer than the line breaks across lines.
                while current > max_chars {
                    widest = widest.max(max_chars);
                    current -= max_chars;
                    lines += 1;
                }
            } else {
                widest = widest.max(current);
                lines += 1;
                current = n.min(max_chars);
            }
        }
        widest = widest.max(current);
    }
    (widest as f32 * char_width, lines as f32 * size)
}

/// The tree, shared between the runtime and the host engine.
///
/// The VM is single-threaded, so this is a plain `Rc<RefCell<_>>`. The
/// host must not hold a borrow while calling into the runtime.
pub type SharedTree = Rc<RefCell<InstanceTree>>;

/// An error raised by a script, with the script's name.
#[derive(Debug, Clone, thiserror::Error)]
#[error("{script}: {message}")]
pub struct ScriptError {
    pub script: String,
    pub message: String,
}

/// How a line of script output was produced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputLevel {
    Print,
    Warn,
}

/// One line printed by a script.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputLine {
    pub level: OutputLevel,
    pub text: String,
}

/// Where on the screen (in whole pixels) scripts were told in the last step
/// that places in the world are, while someone wants to know.
static PLACES: std::sync::Mutex<Option<HashMap<(i32, i32), Vec3>>> = std::sync::Mutex::new(None);
static PLACES_WANTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn places() -> std::sync::MutexGuard<'static, Option<HashMap<(i32, i32), Vec3>>> {
    PLACES.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Whether to note such places from now on. Forgets those so far.
pub fn note_places(on: bool) {
    if PLACES_WANTED.swap(on, std::sync::atomic::Ordering::Relaxed) || on {
        *places() = on.then(HashMap::new);
    }
}

fn note_place(x: f32, y: f32, world: Vec3) {
    if PLACES_WANTED.load(std::sync::atomic::Ordering::Relaxed)
        && let Some(places) = &mut *places()
    {
        places.insert((x as i32, y as i32), world);
        places.insert((x.round() as i32, y.round() as i32), world);
    }
}

/// What in the world a script was told is at this place on the screen.
pub fn placed_at(x: f32, y: f32) -> Option<Vec3> {
    places().as_ref()?.get(&(x as i32, y as i32)).copied()
}

/// A key or mouse button, as the input service reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UserInput {
    Key(KeyCode),
    MouseButton1,
    MouseButton2,
    /// The middle button (pressing the wheel).
    MouseButton3,
    /// A game controller's button.
    Pad(KeyCode),
}

/// The mouse moving or its wheel turning, which the input service reports
/// through `InputChanged` rather than as a press.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum InputChange {
    /// The mouse moved this many pixels (right and down are positive).
    /// It is still counted while the cursor is locked in place.
    Movement { dx: f32, dy: f32 },
    /// The wheel turned this many notches: positive away from the player
    /// (forward, scrolling up), negative towards them.
    Wheel(f32),
    /// A controller's stick (x right, y up) or trigger (z, 0 to 1) moved.
    Pad { key: KeyCode, position: playlibre_instance::Vec3, delta: playlibre_instance::Vec3 },
}

/// What the player plays with, for scripts' input service.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Devices {
    /// They have touched the screen.
    pub touch: bool,
    /// A game controller is plugged in.
    pub gamepad: bool,
    /// The kind of input they used last.
    pub last: playlibre_instance::UserInputType,
    /// There is a keyboard (not on phones and tablets).
    pub keyboard: bool,
    /// There is a mouse (not on phones and tablets).
    pub mouse: bool,
    /// The device can vibrate (phones), for `HapticService`.
    pub vibration: bool,
    pub rumble: bool,
}

impl Default for Devices {
    fn default() -> Self {
        let phone = cfg!(any(target_os = "android", target_os = "ios"));
        Devices {
            touch: phone,
            gamepad: false,
            last: if phone {
                playlibre_instance::UserInputType::Touch
            } else {
                playlibre_instance::UserInputType::default()
            },
            keyboard: !phone,
            mouse: !phone,
            vibration: false,
            rumble: false,
        }
    }
}

/// A button on the touch screen that a script asked for with
/// `ContextActionService:BindAction(name, handler, true, ...)`.
#[derive(Debug, Clone, PartialEq)]
pub struct TouchButton {
    /// The action's name, to press it with [`Runtime::press_touch_button`].
    pub name: String,
    /// What `SetTitle` put on it.
    pub title: Option<String>,
    /// What `SetImage` put on it.
    pub image: Option<String>,
    /// Where `SetPosition` put it: X scale, X offset, Y scale, Y offset.
    pub position: Option<[f32; 4]>,
}

/// Where a finger on the screen is in its touch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TouchPhase {
    Began,
    Moved,
    Ended,
}

/// Where the player's mouse points: a ray into the world from the camera,
/// and the pointer's position on screen in pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MouseRay {
    pub origin: playlibre_instance::Vec3,
    /// A unit direction.
    pub direction: playlibre_instance::Vec3,
    pub x: f32,
    pub y: f32,
}

impl MouseRay {
    /// Where the pointer is among GUI objects, as input objects tell it:
    /// measured from below the top bar.
    pub(crate) fn gui_point(&self, z: f32) -> playlibre_instance::Vec3 {
        playlibre_instance::Vec3::new(self.x, self.y - GUI_INSET, z)
    }
}

/// Whether the player can drag a GUI object: it is `Draggable`, or has a
/// UIDragDetector that is on.
pub fn gui_draggable(tree: &InstanceTree, object: InstanceId) -> bool {
    use playlibre_instance::{ClassKind, Property, PropertyValue};
    let is = |id, name: &str, value| matches!(tree.extras(id).ok().and_then(|e| e.get(name)), Some(&PropertyValue::Bool(b)) if b == value);
    is(object, "Draggable", true)
        || tree.children(object).unwrap_or_default().iter().any(|&c| {
            tree.class(c) == Ok(ClassKind::Other)
                && tree.get_str(c, Property::OtherClass) == Some("UIDragDetector")
                && !is(c, "Enabled", false)
        })
}

/// The space the reference platform's top bar takes at the top of the screen, in pixels:
/// what `GuiService:GetGuiInset()` reports, and where screen GUIs that
/// don't ignore the inset start.
pub const GUI_INSET: f32 = 58.0;

/// How much memory one game's scripts may use together on a computer. A
/// script that tries to use more gets a "not enough memory" error instead
/// of taking the whole computer (or server) down with it.
pub const MEMORY_LIMIT: usize = 2048 * 1024 * 1024;
pub const PLUGIN_MEMORY_LIMIT: usize = 256 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MouseLock {
    #[default]
    Free,
    Center,
    Here,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MouseBehavior {
    pub lock: MouseLock,
    pub shown: bool,
}

impl Default for MouseBehavior {
    fn default() -> Self {
        Self { lock: MouseLock::Free, shown: true }
    }
}

/// Marks a `ModuleScript` the engine made (`PlayerModule`, `ControlModule`,
/// `CameraModule`): requiring it gives the engine's own module of that name.
pub const BUILT_IN_MODULE: &str = "BuiltInModule";

/// The same on a phone or tablet, which has far less to spare.
pub const MOBILE_MEMORY_LIMIT: usize = 768 * 1024 * 1024;

/// The same for a computer that joined someone else's game: it runs only
/// its own player's local scripts, and the game is someone else's code.
pub const JOINED_MEMORY_LIMIT: usize = 512 * 1024 * 1024;

/// [`MEMORY_LIMIT`], or [`MOBILE_MEMORY_LIMIT`] on a phone or tablet.
pub fn device_memory_limit() -> usize {
    if cfg!(any(target_os = "android", target_os = "ios")) { MOBILE_MEMORY_LIMIT } else { MEMORY_LIMIT }
}

const LUAU_FLAGS: [&str; 6] = [
    "LuauSplitTableLookups",
    "LuauPcallOptimize",
    "LuauOptimizeStringSplit",
    "LuauCallLuauTm",
    "LuauCodegenPropagateFallbackTags",
    "LuauCodegenX64IntSpillRestore",
];

fn luau_flags() {
    static SET: std::sync::Once = std::sync::Once::new();
    SET.call_once(|| {
        for flag in LUAU_FLAGS {
            let _ = Lua::set_fflag(flag, true);
        }
    });
}

pub(crate) fn compiler() -> mlua::chunk::Compiler {
    luau_flags();
    mlua::chunk::Compiler::new()
        .set_optimization_level(2)
        .set_debug_level(1)
        // `Vector3` is Luau's own vector: made in place instead of by a
        // call, and known as one where a script writes its type.
        .set_vector_ctor("Vector3.new")
        .set_vector_type("Vector3")
        .set_type_info_level(1)
        .set_mutable_globals(["game", "Game", "workspace", "Workspace", "script", "shared", "plugin", "_G"])
}

/// Makes a VM: the main one with new game-wide state, or an Actor lane's
/// with the main VM's.
pub(crate) fn new_vm(shares: bindings::Shares) -> mlua::Result<Lua> {
    luau_flags();
    let lua = Lua::new();
    // First of all: a string asked for before then would stay without.
    known::install(&lua)?;
    // As the reference platform runs live games: optimised, with inlining, and turned
    // into machine code where the computer allows it.
    // Like the reference platform: these globals are instances whose members change, so
    // reads through them (`workspace.CurrentCamera`) are never cached.
    lua.set_compiler(compiler());
    #[cfg(not(any(target_arch = "arm", target_arch = "wasm32")))]
    lua.enable_jit(!cfg!(target_os = "ios"));
    bindings::install(&lua, shares)?;
    shared_table::install(&lua)?;
    // Freeze the standard library and our globals; each script gets its
    // own global environment on top.
    lua.sandbox(true)?;
    lenient::after_sandbox(&lua)?;
    lua.set_memory_limit(device_memory_limit())?;
    bindings::set_gc_pace(&lua);
    Ok(lua)
}

/// A sandboxed Luau VM bound to an instance tree (and, for scripts under
/// Actors, more VMs that run in parallel: see [`lanes`]).
pub struct ScriptRuntime {
    lua: Lua,
    tree: SharedTree,
    precompiled: RefCell<Option<precompile::Precompiled>>,
    /// Engine snippets asked every frame, compiled once (see [`Self::snippet`]).
    snippets: RefCell<std::collections::HashMap<&'static str, mlua::Function>>,
    /// The devices every VM knows of, and how many VMs that was.
    devices: Cell<Option<(Devices, usize)>>,
}

impl ScriptRuntime {
    /// Creates a runtime bound to `tree`.
    pub fn new(tree: SharedTree) -> mlua::Result<Self> {
        let lua = new_vm(bindings::Shares::new(tree.clone()))?;
        Ok(Self {
            lua,
            tree,
            precompiled: RefCell::new(None),
            snippets: RefCell::default(),
            devices: Cell::new(None),
        })
    }

    /// `source` compiled as a function of the main VM, once: the UI and the
    /// frame step ask some of these several times a frame, and compiling
    /// them each time was most of what they cost.
    fn snippet(&self, name: &'static str, source: &'static str) -> mlua::Result<mlua::Function> {
        if let Some(f) = self.snippets.borrow().get(name) {
            return Ok(f.clone());
        }
        let f = self.lua.load(source).set_name(name).into_function()?;
        self.snippets.borrow_mut().insert(name, f.clone());
        Ok(f)
    }

    /// Runs an engine snippet (one that fires a service's event) in every
    /// VM, so handlers in Actors' scripts hear it too.
    fn run_everywhere(&self, name: &str, source: &str) -> Vec<ScriptError> {
        self.each(|lua| match bindings::run_chunk(lua, name, source, None) {
            Ok(()) => Vec::new(),
            Err(e) => vec![e],
        })
    }

    /// The main VM and every Actor lane's (see [`lanes`]).
    fn vms(&self) -> lanes::Vms {
        lanes::all_vms(&self.lua)
    }

    /// Runs `f` in every VM, with the errors each raised.
    fn each(&self, f: impl Fn(&Lua) -> Vec<ScriptError>) -> Vec<ScriptError> {
        Self::each_of(self.vms(), f)
    }

    /// [`each`](Self::each) for the events a VM away with a long job (which
    /// has nothing connected) can miss.
    fn each_here(&self, f: impl Fn(&Lua) -> Vec<ScriptError>) -> Vec<ScriptError> {
        Self::each_of(lanes::vms_here(&self.lua), f)
    }

    fn each_of(vms: lanes::Vms, f: impl Fn(&Lua) -> Vec<ScriptError>) -> Vec<ScriptError> {
        vms.iter()
            .flat_map(|lua| {
                let mut errors = f(lua);
                errors.extend(bindings::take_errors(lua));
                errors
            })
            .collect()
    }

    /// Creates a runtime that owns a fresh tree.
    pub fn new_with_tree(tree: InstanceTree) -> mlua::Result<Self> {
        Self::new(Rc::new(RefCell::new(tree)))
    }

    /// The tree this runtime is bound to.
    pub fn tree(&self) -> &SharedTree {
        &self.tree
    }

    /// Those of `ids` that scripts may still reach (an object for one is
    /// alive in a script, or something is connected to its events), so
    /// they must not be freed yet.
    pub fn held(&self, ids: &[InstanceId]) -> std::collections::HashSet<InstanceId> {
        lanes::held(&self.lua, ids)
    }

    /// Like [`held`](Self::held), for instances outside the game that were
    /// never destroyed, which animations may still need too.
    pub fn held_outside(&self, ids: &[InstanceId]) -> std::collections::HashSet<InstanceId> {
        let mut held = self.held(ids);
        held.extend(self.vms().iter().flat_map(|lua| bindings::held_outside(lua, ids)));
        held
    }

    /// Lets go of what is kept about instances freed from the tree.
    pub fn freed(&self, ids: &[InstanceId]) {
        lanes::forget_actors(&self.lua, ids);
    }

    /// Runs source code as a new script. Signal handlers it connects stay
    /// alive, and if it calls `task.wait` it continues during later steps.
    /// Errors raised before its first wait are returned here; later ones
    /// come back from [`step`](Self::step).
    pub fn run(&self, script_name: &str, source: &str) -> Result<(), ScriptError> {
        bindings::run_chunk(&self.lua, script_name, source, None)
    }

    pub fn run_plugin(
        &self,
        name: &str,
        source: &str,
        selection: &[InstanceId],
    ) -> Result<Vec<InstanceId>, ScriptError> {
        let _ = self.lua.set_memory_limit(PLUGIN_MEMORY_LIMIT);
        let picked = Rc::new(RefCell::new(selection.to_vec()));
        bindings::run_plugin(&self.lua, name, source, picked.clone())?;
        Ok(picked.take())
    }

    pub fn set_breakpoints(
        &self,
        breakpoints: std::collections::HashMap<InstanceId, std::collections::BTreeSet<u32>>,
    ) {
        let _ = debugger::set_breakpoints(&self.lua, breakpoints);
    }

    pub fn debug_pause(&self) -> Option<Pause> {
        debugger::paused(&self.lua)
    }

    pub fn debug_resume(&self, how: Step) -> Vec<ScriptError> {
        debugger::resume(&self.lua, how)
    }

    pub fn debug_eval(&self, expression: &str) -> String {
        debugger::evaluate(&self.lua, expression)
    }

    /// Starts every enabled `Script` instance in the tree, in tree order,
    /// with `script` bound to the instance. Returns their startup errors.
    pub fn run_tree_scripts(&self) -> Vec<ScriptError> {
        self.precompile();
        self.register_saved_animations();
        bindings::run_tree_scripts(&self.lua)
    }

    fn precompile(&self) {
        let sources = {
            let tree = self.tree.borrow();
            let Ok(all) = tree.descendants(tree.root()) else { return };
            let mut scripts: Vec<(u8, std::sync::Arc<str>)> = all
                .into_iter()
                .filter_map(|id| {
                    let order = match tree.class(id).ok()? {
                        ClassKind::Script => 0,
                        ClassKind::ModuleScript => 1,
                        ClassKind::LocalScript => 2,
                        _ => return None,
                    };
                    match tree.get(id, Property::Source) {
                        Ok(PropertyValue::String(source)) => Some((order, source.as_str().into())),
                        _ => None,
                    }
                })
                .collect();
            scripts.sort_by_key(|s| s.0);
            scripts.into_iter().map(|s| s.1).collect()
        };
        *self.precompiled.borrow_mut() = Some(precompile::precompile(sources));
    }

    /// Registers each keyframe sequence a file reader brought in for an
    /// asset address (marked with [`playlibre_instance::ANIMATION_ASSET`]).
    fn register_saved_animations(&self) {
        let marked: Vec<(String, InstanceId)> = {
            let tree = self.tree().borrow();
            let Ok(all) = tree.descendants(tree.root()) else { return };
            all.into_iter()
                .filter_map(|id| match tree.get_extra(id, playlibre_instance::ANIMATION_ASSET) {
                    Ok(Some(playlibre_instance::PropertyValue::String(address))) => Some((address, id)),
                    _ => None,
                })
                .collect()
        };
        for (address, id) in marked {
            let _ = self.register_animation(&address, id);
        }
    }

    /// Advances time by `dt` seconds: resumes threads whose wait is over,
    /// then fires the per-frame signal. Returns every script error raised
    /// since the last call; one failing script never stops the others.
    pub fn step(&self, dt: f64) -> Vec<ScriptError> {
        lanes::step(&self.lua, dt)
    }

    /// [`Runtime::step`] up to RenderStepped; [`Runtime::finish_step`] does the rest.
    pub fn advance(&self, dt: f64) -> Vec<ScriptError> {
        lanes::advance(&self.lua, dt)
    }

    pub fn finish_step(&self, dt: f64) -> Vec<ScriptError> {
        lanes::finish(&self.lua, dt)
    }

    /// How the animations playing on `humanoid` turn its character's limbs
    /// now, and whether they move its legs. `None` while none are playing.
    pub fn animation_pose(
        &self,
        humanoid: InstanceId,
    ) -> Option<(playlibre_instance::animation::Pose, bool)> {
        animation::pose_for(&self.lua, humanoid)
    }

    /// The animations playing on `humanoid` over `base`. `None` while none are playing.
    pub fn animation_pose_over(
        &self,
        humanoid: InstanceId,
        base: playlibre_instance::animation::Pose,
    ) -> Option<playlibre_instance::animation::Pose> {
        animation::pose_over(&self.lua, humanoid, base)
    }

    /// The animation `id` names (built in or registered) `time` seconds in,
    /// over `base` where it moves, and its length. `None` for one playlibre
    /// can't play.
    pub fn sample_animation(
        &self,
        id: &str,
        time: f32,
        base: playlibre_instance::animation::Pose,
    ) -> Option<(playlibre_instance::animation::Pose, f32)> {
        animation::sample(&self.lua, id, time, base)
    }

    /// Makes animations whose `AnimationId` is `id` (such as
    /// `rbxassetid://123`; other spellings of the same asset match too)
    /// play the keyframe sequence `sequence`, as it is now. This is how an
    /// animation kept in a local file is supplied for an asset id.
    pub fn register_animation(&self, id: &str, sequence: InstanceId) -> mlua::Result<()> {
        animation::register(&self.lua, id, sequence)
    }

    /// Fires `part`'s touch event with `other` as the argument.
    pub fn fire_touched(&self, part: InstanceId, other: InstanceId) -> Vec<ScriptError> {
        self.each_here(|lua| bindings::fire_touched(lua, part, other))
    }

    /// Fires `part.TouchEnded(other)`.
    pub fn fire_touch_ended(&self, part: InstanceId, other: InstanceId) -> Vec<ScriptError> {
        self.each_here(|lua| bindings::fire_touch_ended(lua, part, other))
    }

    /// Takes the parts `Part:Break()` was called on since the last call.
    pub fn take_break_requests(&self) -> Vec<InstanceId> {
        world::take_break_requests(&self.lua)
    }

    /// Takes the `Seat:Sit(humanoid)` calls since the last call, as (seat, humanoid).
    pub fn take_sit_requests(&self) -> Vec<(InstanceId, InstanceId)> {
        world::take_sit_requests(&self.lua)
    }

    /// Particle emitters scripts asked to `Emit`, with how many particles.
    pub fn take_emit_requests(&self) -> Vec<(InstanceId, u32)> {
        std::mem::take(&mut bindings::host(&self.lua).world.borrow_mut().emits)
    }

    /// Takes the tools used since the last call (each `Activated` that fired).
    pub fn take_tool_swings(&self) -> Vec<InstanceId> {
        std::mem::take(&mut bindings::host(&self.lua).world.borrow_mut().swings)
    }

    /// Takes the sounds that `Play` or `Stop` sent back to their beginning
    /// since the last call.
    pub fn take_sound_restarts(&self) -> Vec<InstanceId> {
        sound::take_sound_restarts(&self.lua)
    }

    /// Takes the sounds `SoundService:PlayLocalSound` started since the last call.
    pub fn take_local_sounds(&self) -> Vec<LocalSound> {
        sound::take_local_sounds(&self.lua)
    }

    /// A sound played to its end: sets `Playing` to false and fires `Ended`.
    pub fn sound_ended(&self, sound: InstanceId) -> Vec<ScriptError> {
        self.each(|lua| sound::sound_ended(lua, sound))
    }

    /// A sound's file is here (or can't be found): fires `Loaded`.
    pub fn sound_loaded(&self, sound: InstanceId) -> Vec<ScriptError> {
        self.each(|lua| sound::sound_loaded(lua, sound))
    }

    pub fn sound_looped(&self, sound: InstanceId, sound_id: &str, loops: u32) -> Vec<ScriptError> {
        self.each(|lua| sound::sound_looped(lua, sound, sound_id, loops))
    }

    pub fn video_event(&self, frame: InstanceId, event: &str, video: &str) -> Vec<ScriptError> {
        self.each(|lua| lenient::video_event(lua, frame, event, video))
    }

    /// Fires `humanoid.Seated(seat ~= nil, seat)`.
    pub fn seated(&self, humanoid: InstanceId, seat: Option<InstanceId>) -> Vec<ScriptError> {
        self.each(|lua| world::seated(lua, humanoid, seat))
    }

    /// Takes the `AddPersistentPlayer` (true) and `RemovePersistentPlayer`
    /// (false) calls: model, player.
    pub fn take_persistent_players(&self) -> Vec<(InstanceId, InstanceId, bool)> {
        world::take_persistent_players(&self.lua)
    }

    /// Takes the places `RequestStreamAroundAsync` asked to stream to
    /// players: player, where, and for how many seconds.
    pub fn take_stream_requests(&self) -> Vec<(InstanceId, Vec3, f32)> {
        world::take_stream_requests(&self.lua)
    }

    /// Takes the badges `AwardBadge` gave: user id, badge id.
    pub fn take_badge_awards(&self) -> Vec<(i64, String)> {
        std::mem::take(&mut bindings::host(&self.lua).world.borrow_mut().badges.awards)
    }

    pub fn set_badge_info(&self, info: Vec<BadgeInfo>) {
        bindings::host(&self.lua).world.borrow_mut().badges.info = info;
    }

    pub fn add_owned_badges(&self, user_id: i64, ids: impl IntoIterator<Item = String>) {
        let host = bindings::host(&self.lua);
        let mut world = host.world.borrow_mut();
        world.badges.owned.extend(ids.into_iter().map(|id| (user_id, id)));
    }

    /// The game's passes, from the Hub. From now on `UserOwnsGamePassAsync`
    /// waits for each player's passes (see [`add_owned_passes`](Self::add_owned_passes))
    /// and purchase prompts go to the host (see [`take_pass_prompts`](Self::take_pass_prompts)).
    pub fn set_pass_info(&self, info: Vec<PassInfo>) {
        let host = bindings::host(&self.lua);
        let mut world = host.world.borrow_mut();
        world.passes.on = true;
        world.passes.info = info;
    }

    /// The passes a player owns, once the host has looked them up.
    pub fn add_owned_passes(&self, user_id: i64, ids: impl IntoIterator<Item = i64>) {
        let host = bindings::host(&self.lua);
        let mut world = host.world.borrow_mut();
        world.passes.known.insert(user_id);
        world.passes.owned.extend(ids.into_iter().map(|id| (user_id, id)));
    }

    /// Takes the `PromptGamePassPurchase` calls waiting: user id, pass id.
    pub fn take_pass_prompts(&self) -> Vec<(i64, i64)> {
        std::mem::take(&mut bindings::host(&self.lua).world.borrow_mut().passes.prompts)
    }

    /// A purchase prompt closed: fires `PromptGamePassPurchaseFinished` for
    /// the player, after noting the pass as theirs when they bought it.
    pub fn pass_prompt_finished(&self, user_id: i64, pass_id: i64, bought: bool) -> Vec<ScriptError> {
        if bought {
            let host = bindings::host(&self.lua);
            host.world.borrow_mut().passes.owned.insert((user_id, pass_id));
        }
        let source = format!(
            "local userId, passId, bought = {user_id}, {pass_id}, {bought}
             local market = game:GetService(\"MarketplaceService\")
             for _, player in game:GetService(\"Players\"):GetPlayers() do
                 if player.UserId == userId then
                     market.PromptGamePassPurchaseFinished:Fire(player, passId, bought)
                     return
                 end
             end"
        );
        self.run_everywhere("MarketplaceService", &source)
    }

    /// Lets scripts ask the Hub about people, models and what players own
    /// (see [`take_lookups`](Self::take_lookups)).
    pub fn set_lookups_on(&self, on: bool) {
        bindings::host(&self.lua).world.borrow_mut().lookups.on = on;
    }

    /// Takes what scripts asked the Hub: `user:<user id>`, `name:<name>`,
    /// `thumb:<user id>:<head|body>`, `asset:<id>` or `owns:<user id>:<item>`.
    pub fn take_lookups(&self) -> Vec<String> {
        std::mem::take(&mut bindings::host(&self.lua).world.borrow_mut().lookups.asked)
    }

    /// The Hub's answer to a lookup; `None` when there is nothing.
    pub fn answer_lookup(&self, key: &str, answer: Option<serde_json::Value>) {
        let host = bindings::host(&self.lua);
        host.world.borrow_mut().lookups.answers.insert(key.to_owned(), answer);
    }

    /// Takes the `PromptPurchase` calls waiting: user id, item id.
    pub fn take_item_prompts(&self) -> Vec<(i64, String)> {
        std::mem::take(&mut bindings::host(&self.lua).world.borrow_mut().lookups.item_prompts)
    }

    /// A `PromptPurchase` prompt closed: fires `PromptPurchaseFinished`.
    pub fn item_prompt_finished(&self, user_id: i64, item: &str, bought: bool) -> Vec<ScriptError> {
        if bought {
            let host = bindings::host(&self.lua);
            let key = format!("owns:{user_id}:{item}");
            host.world.borrow_mut().lookups.answers.insert(key, Some(serde_json::Value::Bool(true)));
        }
        let item = serde_json::Value::String(item.to_owned());
        let source = format!(
            "local userId, item, bought = {user_id}, {item}, {bought}
             local market = game:GetService(\"MarketplaceService\")
             for _, player in game:GetService(\"Players\"):GetPlayers() do
                 if player.UserId == userId then
                     market.PromptPurchaseFinished:Fire(player, tonumber(item) or item, bought)
                     return
                 end
             end"
        );
        self.run_everywhere("MarketplaceService", &source)
    }

    /// Whether the app can send game invites now: the player is signed in
    /// and their friends have a way to join. `SocialService:PromptGameInvite`
    /// goes to the app only while this is on.
    pub fn set_invites_allowed(&self, can: bool) {
        bindings::host(&self.lua).world.borrow_mut().invites.can = can;
    }

    /// Takes the `PromptGameInvite` calls waiting: user ids. Answer each with
    /// [`invite_prompt_closed`](Self::invite_prompt_closed).
    pub fn take_invite_prompts(&self) -> Vec<i64> {
        std::mem::take(&mut bindings::host(&self.lua).world.borrow_mut().invites.prompts)
    }

    /// An invite prompt closed: fires `GameInvitePromptClosed` with the
    /// player and the user ids of the friends they invited.
    pub fn invite_prompt_closed(&self, user_id: i64, invited: &[i64]) -> Vec<ScriptError> {
        let ids = invited.iter().map(i64::to_string).collect::<Vec<_>>().join(", ");
        let source = format!(
            "local userId, invited = {user_id}, {{{ids}}}
             local social = game:GetService(\"SocialService\")
             for _, player in game:GetService(\"Players\"):GetPlayers() do
                 if player.UserId == userId then
                     social.GameInvitePromptClosed:Fire(player, invited)
                     return
                 end
             end"
        );
        self.run_everywhere("SocialService", &source)
    }

    /// Which game, place and server this is (`game.PlaceId` and the like).
    pub fn set_game_identity(&self, identity: GameIdentity) {
        bindings::host(&self.lua).world.borrow_mut().teleports.identity = identity;
    }

    /// Makes `user_id` the game's author unless one is already known.
    pub fn set_default_creator(&self, user_id: i64) {
        let host = bindings::host(&self.lua);
        let mut world = host.world.borrow_mut();
        if world.teleports.identity.creator_id == 0 {
            world.teleports.identity.creator_id = user_id;
        }
    }

    /// What a player arrived with, for `Player:GetJoinData()`.
    pub fn set_join_data(&self, user_id: i64, join: JoinData) {
        bindings::host(&self.lua).world.borrow_mut().teleports.joins.insert(user_id, join);
    }

    /// On a player's computer: what they arrived with, for
    /// `TeleportService:GetLocalPlayerTeleportData()`.
    pub fn set_local_join_data(&self, join: JoinData) {
        bindings::host(&self.lua).world.borrow_mut().teleports.local = join;
    }

    pub fn watch_moves(&self, part: Option<InstanceId>) {
        let host = bindings::host(&self.lua);
        if host.watched.get().0 != part {
            host.watched.set((part, false));
        }
    }

    /// Adds the parts with a `Touched` or `TouchEnded` connection to `out`.
    pub fn touch_listeners(&self, out: &mut Vec<InstanceId>) {
        for lua in lanes::vms_here(&self.lua).iter() {
            bindings::touch_listeners(lua, out);
        }
    }

    pub fn take_watched_moved(&self) -> bool {
        let host = bindings::host(&self.lua);
        let (part, moved) = host.watched.get();
        host.watched.set((part, false));
        moved
    }

    /// Takes the teleports scripts asked for.
    pub fn take_teleports(&self) -> Vec<Teleport> {
        std::mem::take(&mut bindings::host(&self.lua).world.borrow_mut().teleports.queued)
    }

    /// Takes the codes `ReserveServer` made.
    pub fn take_reserved(&self) -> Vec<String> {
        std::mem::take(&mut bindings::host(&self.lua).world.borrow_mut().teleports.reserved)
    }

    /// The game's developer products, from the Hub. From now on purchase
    /// prompts for them go to the host (see [`take_product_prompts`](Self::take_product_prompts)).
    pub fn set_product_info(&self, info: Vec<ProductInfo>) {
        let host = bindings::host(&self.lua);
        let mut world = host.world.borrow_mut();
        world.products.on = true;
        world.products.info = info;
    }

    /// Takes the `PromptProductPurchase` calls waiting: user id, product id.
    pub fn take_product_prompts(&self) -> Vec<(i64, i64)> {
        std::mem::take(&mut bindings::host(&self.lua).world.borrow_mut().products.prompts)
    }

    /// A product's purchase prompt closed: fires `PromptProductPurchaseFinished`.
    pub fn product_prompt_finished(&self, user_id: i64, product_id: i64, bought: bool) -> Vec<ScriptError> {
        let source = format!(
            "game:GetService(\"MarketplaceService\").PromptProductPurchaseFinished:Fire({user_id}, {product_id}, {bought})"
        );
        self.run_everywhere("MarketplaceService", &source)
    }

    /// Hands a purchase to `MarketplaceService.ProcessReceipt`, unless it is
    /// already looking at it. Its answer comes back from
    /// [`take_receipt_results`](Self::take_receipt_results); without a
    /// callback the receipt isn't granted.
    pub fn process_receipt(&self, receipt: &ReceiptInfo) -> Vec<ScriptError> {
        if !bindings::host(&self.lua).world.borrow_mut().products.busy.insert(receipt.id) {
            return Vec::new();
        }
        let start = || -> mlua::Result<()> {
            let done = self.lua.create_function(|lua, (id, granted): (i64, bool)| {
                let host = bindings::host(lua);
                let mut world = host.world.borrow_mut();
                if world.products.busy.remove(&id) {
                    world.products.done.push((id, granted));
                }
                Ok(())
            })?;
            let func = self
                .lua
                .load(
                    "local done, bound, id, userId, productId, spent = ...
                     local market = game:GetService(\"MarketplaceService\")
                     local callback = bound(Enum.ReceiptType.DeveloperProduct, productId)
                         or rawget(market, \"ProcessReceipt\")
                     if type(callback) ~= \"function\" then
                         done(id, false)
                         return
                     end
                     local ok, decision = pcall(callback, {
                         PlayerId = userId,
                         PlaceIdWherePurchased = game.PlaceId,
                         PurchaseId = tostring(id),
                         ReceiptType = Enum.ReceiptType.DeveloperProduct,
                         ProductId = productId,
                         CurrencyType = Enum.CurrencyType.Robux,
                         CurrencySpent = spent,
                     })
                     done(id, ok and (decision == Enum.ProductPurchaseDecision.PurchaseGranted
                         or decision == Enum.ReceiptDecision.Processed))
                     if not ok then
                         error(decision, 0)
                     end",
                )
                .set_name("=MarketplaceService")
                .into_function()?;
            let bound = lenient::layer(&self.lua)?.get::<mlua::Function>("receipt_handler")?;
            let args = (done, bound, receipt.id, receipt.user_id, receipt.product_id, receipt.price);
            let args = mlua::IntoLuaMulti::into_lua_multi(args, &self.lua)?;
            bindings::spawn(&self.lua, func, args, "MarketplaceService", None)
        };
        if let Err(e) = start() {
            bindings::host(&self.lua).world.borrow_mut().products.busy.remove(&receipt.id);
            return vec![ScriptError { script: "MarketplaceService".into(), message: e.to_string() }];
        }
        bindings::take_errors(&self.lua)
    }

    /// Takes what `ProcessReceipt` answered: receipt id, whether it granted it.
    pub fn take_receipt_results(&self) -> Vec<(i64, bool)> {
        std::mem::take(&mut bindings::host(&self.lua).world.borrow_mut().products.done)
    }

    /// Takes the players `Kick` removed, with why.
    pub fn take_kicks(&self) -> Vec<(InstanceId, String)> {
        world::take_kicks(&self.lua)
    }

    /// Takes the players whose characters `LoadCharacter` asked to respawn.
    pub fn take_camera_set(&self) -> bool {
        bindings::host(&self.lua).camera_set.replace(false)
    }

    pub fn take_load_requests(&self) -> Vec<InstanceId> {
        world::take_load_requests(&self.lua)
    }

    /// Fires `player.CharacterRemoving(character)`.
    pub fn character_removing(&self, player: InstanceId, character: InstanceId) -> Vec<ScriptError> {
        self.each(|lua| world::character_removing(lua, player, character))
    }

    /// Starts every enabled `LocalScript` under `ancestor` (such as a
    /// player's GUI after it is copied in).
    pub fn run_local_scripts(&self, ancestor: InstanceId) -> Vec<ScriptError> {
        bindings::run_scripts_under(&self.lua, ancestor, playlibre_instance::ClassKind::LocalScript)
    }

    /// Fires change events (`Changed`, `GetPropertyChangedSignal`,
    /// `ChildAdded`) for changes the host has drained from the tree.
    pub fn fire_changes(&self, changes: &[playlibre_instance::Change]) -> Vec<ScriptError> {
        lanes::note_destroyed(&self.lua, changes);
        self.each_here(|lua| bindings::fire_changes(lua, changes))
    }

    /// Fires a text button's click events, as if the player clicked it.
    /// Fires a GUI object's `MouseEnter` (or `MouseLeave` when `entered` is false).
    pub fn mouse_over(&self, object: InstanceId, entered: bool) -> Vec<ScriptError> {
        self.each(|lua| bindings::mouse_over(lua, object, entered))
    }

    /// Fires a GUI button's `MouseButton1Down` (or `MouseButton1Up`).
    pub fn press_button(&self, button: InstanceId, down: bool) -> Vec<ScriptError> {
        self.each(|lua| bindings::press_button(lua, button, down))
    }

    /// Fires a GUI button's `MouseButton2Down` (or `MouseButton2Up`).
    pub fn press_button2(&self, button: InstanceId, down: bool) -> Vec<ScriptError> {
        bindings::press_button2(&self.lua, button, down)
    }

    /// Fires a GUI button's `MouseButton2Click`.
    pub fn click_button2(&self, button: InstanceId) -> Vec<ScriptError> {
        bindings::click_button2(&self.lua, button)
    }

    /// Fires a GUI object's `InputChanged` for the mouse moving or its wheel
    /// turning, and `MouseMoved` or `MouseWheelForward`/`MouseWheelBackward`.
    pub fn gui_input_changed(&self, object: InstanceId, change: InputChange) -> Vec<ScriptError> {
        bindings::gui_input_changed(&self.lua, object, change)
    }

    /// Fires a GUI object's `InputBegan` (or `InputEnded`) for a mouse button.
    pub fn gui_input(&self, object: InstanceId, input: UserInput, began: bool) -> Vec<ScriptError> {
        self.each(|lua| bindings::gui_input(lua, object, input, began))
    }

    pub fn click_button(&self, button: InstanceId) -> Vec<ScriptError> {
        self.each(|lua| bindings::click_button(lua, button))
    }

    /// Fires a click detector's click event with the player who clicked.
    pub fn click_detector(&self, detector: InstanceId, player: InstanceId) -> Vec<ScriptError> {
        self.each(|lua| bindings::fire_with_instance(lua, bindings::SignalKind::MouseClick(detector), player))
    }

    /// Fires the players service's join event for `player`.
    pub fn player_added(&self, player: InstanceId) -> Vec<ScriptError> {
        self.each(|lua| bindings::fire_with_instance(lua, bindings::SignalKind::PlayerAdded, player))
    }

    /// `player` said `text` in the chat box: fires their `Chatted` event
    /// and any TextChatCommand whose alias the line starts with, so admin
    /// scripts and slash commands hear what players type.
    pub fn player_chatted(&self, player: InstanceId, text: &str) -> Vec<ScriptError> {
        if let Err(err) = lenient::player_chatted(&self.lua, player, text) {
            bindings::host(&self.lua)
                .errors
                .borrow_mut()
                .push(ScriptError { script: "Chat".to_owned(), message: err.to_string() });
        }
        bindings::take_errors(&self.lua)
    }

    /// Fires the players service's leave event for `player`.
    /// Shuts the game down: runs what scripts gave `game:BindToClose`
    /// until it finishes (call after every player has left).
    pub fn close(&self) -> Vec<ScriptError> {
        self.each(bindings::close)
    }

    pub fn player_removing(&self, player: InstanceId) -> Vec<ScriptError> {
        self.each(|lua| {
            let _ = lenient::drag_player_left(lua, player);
            bindings::fire_with_instance(lua, bindings::SignalKind::PlayerRemoving, player)
        })
    }

    /// Fires `player`'s character event with its new `model`.
    pub fn character_added(&self, player: InstanceId, model: InstanceId) -> Vec<ScriptError> {
        if let Err(err) = lenient::watch_character(&self.lua, model) {
            bindings::host(&self.lua)
                .errors
                .borrow_mut()
                .push(ScriptError { script: "Outfits".to_owned(), message: err.to_string() });
        }
        self.each(|lua| {
            bindings::fire_with_instance(lua, bindings::SignalKind::CharacterAdded(player), model)
        })
    }

    /// Fires `player`'s event for their character `model` now wearing the
    /// look they chose.
    pub fn character_appearance_loaded(&self, player: InstanceId, model: InstanceId) -> Vec<ScriptError> {
        bindings::appearance_loaded(&self.lua, player, model)
    }

    /// Fires `humanoid`'s death event.
    pub fn humanoid_died(&self, humanoid: InstanceId) -> Vec<ScriptError> {
        self.each(|lua| bindings::fire_plain(lua, bindings::SignalKind::Died(humanoid)))
    }

    /// A key or mouse button went down. `processed` is true when the
    /// game's own UI used it (for example, a click on a GUI button).
    pub fn input_began(&self, input: UserInput, processed: bool) -> Vec<ScriptError> {
        self.each(|lua| services::input(lua, input, true, processed))
    }

    /// A key or mouse button came back up.
    pub fn input_ended(&self, input: UserInput, processed: bool) -> Vec<ScriptError> {
        self.each(|lua| services::input(lua, input, false, processed))
    }

    /// The mouse moved or its wheel turned: fires the input service's
    /// `InputChanged`, actions bound to it, and the mouse's `Move` or
    /// `WheelForward`/`WheelBackward`. `processed` is true when the game's
    /// own UI is under the mouse.
    pub fn input_changed(&self, change: InputChange, processed: bool) -> Vec<ScriptError> {
        services::input_changed(&self.lua, change, processed)
    }

    /// How far the mouse moved this frame, for `GetMouseDelta`. The host
    /// sets it every frame, to zero when the mouse stayed still.
    pub fn set_mouse_delta(&self, dx: f32, dy: f32) {
        bindings::host(&self.lua).mouse_delta.set((dx, dy));
    }

    /// Fires a proximity prompt's `Triggered` event with the player who used it.
    pub fn prompt_triggered(&self, prompt: InstanceId, player: InstanceId) -> Vec<ScriptError> {
        self.each(|lua| services::prompt(lua, prompt, player, false))
    }

    /// Updates what input action labels show, for the player's last input device.
    pub fn refresh_action_labels(&self) -> Vec<ScriptError> {
        lenient::refresh_action_labels(&self.lua)
    }

    pub fn prompt_shown(&self, prompt: InstanceId, shown: bool) -> Vec<ScriptError> {
        self.each(|lua| lenient::prompt_shown(lua, prompt, shown))
    }

    /// Fires a proximity prompt's `TriggerEnded` event when the player lets go.
    pub fn prompt_trigger_ended(&self, prompt: InstanceId, player: InstanceId) -> Vec<ScriptError> {
        self.each(|lua| services::prompt(lua, prompt, player, true))
    }

    /// Replaces the saved data that data stores read from, with JSON from [`save_data`](Self::save_data).
    pub fn load_data(&self, json: &str) -> Result<(), String> {
        services::load_data(&self.lua, json)
    }

    /// Whether data stores changed since the last [`save_data`](Self::save_data).
    pub fn data_changed(&self) -> bool {
        bindings::host(&self.lua).data_changed.get()
    }

    /// Everything data stores hold, as JSON to keep between play sessions.
    pub fn save_data(&self) -> String {
        services::save_data(&self.lua)
    }

    /// Everything data stores hold: store, then key, then value. A server
    /// that keeps its data elsewhere compares two of these to see what
    /// scripts changed.
    pub fn data_snapshot(&self) -> SavedData {
        bindings::host(&self.lua).data.borrow().clone()
    }

    /// Puts a value saved elsewhere (another server of the same game) into
    /// a data store, or removes the key with `None`, without counting it as
    /// a change scripts made.
    pub fn set_saved_value(&self, store: &str, key: &str, value: Option<serde_json::Value>) {
        services::set_saved_value(&self.lua, store, key, value)
    }

    /// Tells scripts where the mouse points (for `Player:GetMouse()`), or
    /// that it is off the view with `None`.
    pub fn set_mouse(&self, mouse: Option<MouseRay>) {
        items::set_mouse(&self.lua, mouse)
    }

    /// Starts every enabled `Script` under `ancestor` (such as a tool copied into a backpack).
    pub fn run_scripts(&self, ancestor: InstanceId) -> Vec<ScriptError> {
        bindings::run_scripts_under(&self.lua, ancestor, playlibre_instance::ClassKind::Script)
    }

    /// Tells scripts what the player plays with (touch, a controller).
    pub fn set_devices(&self, devices: Devices) -> Vec<ScriptError> {
        let now = Some((devices, lanes::count(&self.lua)));
        if self.devices.replace(now) == now {
            return Vec::new();
        }
        self.each(|lua| {
            world::set_devices(lua, devices);
            Vec::new()
        })
    }

    /// A finger touched, moved on or left the screen at `x`, `y` (pixels
    /// from the view's top left corner) at `time` seconds. `processed` is
    /// true when the game's UI or the on-screen controls took it. Scripts
    /// hear of it through the input service's touch events and gestures.
    pub fn touch(
        &self,
        id: u64,
        phase: TouchPhase,
        x: f32,
        y: f32,
        processed: bool,
        time: f64,
    ) -> Vec<ScriptError> {
        let phase = match phase {
            TouchPhase::Began => "began",
            TouchPhase::Moved => "moved",
            TouchPhase::Ended => "ended",
        };
        self.each(|lua| {
            let result = lenient::touch_event(lua, id, phase, x, y, processed, time);
            services::report(lua, result);
            Vec::new()
        })
    }

    /// Lets time pass for fingers held still (a long press), at `time` seconds.
    pub fn touch_tick(&self, time: f64) -> Vec<ScriptError> {
        let result = lenient::touch_tick(&self.lua, time);
        services::report(&self.lua, result);
        bindings::take_errors(&self.lua)
    }

    /// The touch buttons scripts bound actions to, in the order bound.
    pub fn touch_buttons(&self) -> Vec<TouchButton> {
        compat::touch_buttons(&self.lua).unwrap_or_default()
    }

    /// A touch button went down (`pressed`) or up: runs its action.
    pub fn press_touch_button(&self, name: &str, pressed: bool) -> Vec<ScriptError> {
        if let Err(err) = compat::press_touch_button(&self.lua, name, pressed) {
            bindings::host(&self.lua).errors.borrow_mut().push(ScriptError {
                script: names::compat::CONTEXT_ACTION_SERVICE.to_owned(),
                message: err.to_string(),
            });
        }
        bindings::take_errors(&self.lua)
    }

    /// The strength (0 to 1) a script last set the phone's vibration motor
    /// to with `HapticService:SetMotor`, if it changed since last asked.
    pub fn take_vibration(&self) -> Option<f32> {
        bindings::host(&self.lua).world.borrow_mut().vibration.take()
    }

    pub fn take_rumble(&self) -> Option<[f32; 2]> {
        bindings::host(&self.lua).world.borrow_mut().rumble.take()
    }

    /// What the player's own controls may do this step: walk, and jump.
    /// Scripts take them over with `ControlModule:Disable()` or by binding
    /// actions to the character's moves. `move_dir` is where the controls
    /// point (for `ControlModule:GetMoveVector()`).
    pub fn player_controls(&self, move_dir: playlibre_instance::Vec3) -> (bool, bool) {
        let off = {
            let host = bindings::host(&self.lua);
            let mut world = host.world.borrow_mut();
            world.move_input = move_dir;
            world.controls_off
        };
        let (moves, jumps) = compat::bound_character_actions(&self.lua).unwrap_or((false, false));
        (!off && !moves, !off && !jumps)
    }

    /// Whether the game wants the on-screen stick and jump button (scripts
    /// can hide them as on the reference platform).
    pub fn touch_controls_shown(&self) -> bool {
        lenient::touch_controls_shown(&self.lua)
    }

    /// The picture the mouse pointer should be drawn as, when a script
    /// asked for one: UserInputService.MouseIcon, else the player's
    /// Mouse.Icon, else the CursorIcon of the click detector the mouse is
    /// over. `None` keeps the system pointer.
    pub fn mouse_icon(&self) -> Option<String> {
        let detectors = {
            let tree = self.tree().borrow();
            let detectors =
                tree.descendants_of_class(tree.workspace(), playlibre_instance::ClassKind::ClickDetector);
            detectors.iter().any(|&d| {
                matches!(
                    tree.get_extra(d, "CursorIcon"),
                    Ok(Some(playlibre_instance::PropertyValue::String(s))) if !s.is_empty()
                )
            })
        };
        lenient::mouse_icon(&self.lua, detectors).filter(|s| !s.is_empty())
    }

    /// The GUI object a controller has selected (the GUI service's
    /// SelectedObject), if any.
    pub fn gui_selected(&self) -> Option<InstanceId> {
        lenient::gui_selected(&self.lua)
    }

    /// Moves the controller's GUI selection: `"Up"`, `"Down"`, `"Left"` or
    /// `"Right"` to the nearest selectable object that way (or the one its
    /// NextSelection property names), `"Toggle"` to start (selecting the
    /// first selectable object) or stop, and `"Clear"` to stop.
    pub fn gui_navigate(&self, how: &str) -> Vec<ScriptError> {
        let result = lenient::gui_navigate(&self.lua, how);
        services::report(&self.lua, result);
        bindings::take_errors(&self.lua)
    }

    pub fn mouse_behavior(&self) -> MouseBehavior {
        let (name, shown) = lenient::mouse_behavior(&self.lua);
        let lock = match name.as_str() {
            "LockCenter" => MouseLock::Center,
            "LockCurrentPosition" => MouseLock::Here,
            _ => MouseLock::Free,
        };
        MouseBehavior { lock, shown }
    }

    /// Tells scripts where each screen GUI object was drawn (its corner
    /// and size, in pixels from the view's corner).
    pub fn set_gui_rects(&self, rects: Vec<(playlibre_instance::InstanceId, [f32; 4])>) {
        world::set_gui_rects(&self.lua, rects)
    }

    /// Tells scripts how big the 3D view is, in pixels (for the camera).
    /// Whether scripts left one of the reference platform's own on-screen parts on
    /// (`StarterGui:SetCoreGuiEnabled`), such as "PlayerList".
    pub fn core_gui_enabled(&self, kind: &str) -> bool {
        lenient::core_gui_enabled(&self.lua, kind)
    }

    /// The local player's camera: whether it is held in first person
    /// (`CameraMode.LockFirstPerson`), and how close and far it may zoom.
    pub fn camera_settings(&self) -> (bool, f32, f32) {
        lenient::camera_settings(&self.lua)
    }

    pub fn reset_allowed(&self) -> bool {
        self.snippet("=reset", "return game:GetService('StarterGui'):GetCore('ResetButtonCallback') ~= false")
            .and_then(|f| f.call::<bool>(()))
            .unwrap_or(true)
    }

    pub fn set_viewport(&self, width: f32, height: f32) {
        world::set_viewport(&self.lua, playlibre_instance::Vec2::new(width, height))
    }

    /// The graphics level the player picked, 1 to 10, or `None` for automatic.
    pub fn set_graphics_level(&self, level: Option<u8>) {
        let _ = self
            .snippet(
                "=quality",
                r#"
                local level = ...
                local gs = UserSettings():GetService("UserGameSettings")
                local item = level and Enum.SavedQualitySetting["QualityLevel" .. level]
                    or Enum.SavedQualitySetting.Automatic
                if gs.GraphicsQualityLevel ~= (level or 0) then
                    gs.GraphicsQualityLevel = level or 0
                end
                if gs.SavedQualityLevel ~= item then
                    gs.SavedQualityLevel = item
                end
                "#,
            )
            .and_then(|f| f.call::<()>(level));
    }

    /// Tells scripts how fast each moving part is going, after a physics step.
    pub fn set_velocities(
        &self,
        velocities: std::collections::HashMap<InstanceId, playlibre_instance::Vec3>,
    ) {
        world::set_velocities(&self.lua, velocities)
    }

    /// Tells scripts which part each welded part moves with.
    pub fn set_roots(&self, roots: std::sync::Arc<std::collections::HashMap<InstanceId, InstanceId>>) {
        world::set_roots(&self.lua, roots)
    }

    /// Tells scripts how fast the ground carries each character.
    pub fn set_grounds(&self, grounds: std::collections::HashMap<InstanceId, playlibre_instance::Vec3>) {
        world::set_grounds(&self.lua, grounds)
    }

    /// Tells scripts how fast each part spins (`AssemblyAngularVelocity`).
    pub fn set_angular_velocities(
        &self,
        spins: std::collections::HashMap<InstanceId, playlibre_instance::Vec3>,
    ) {
        world::set_angular_velocities(&self.lua, spins)
    }

    /// Takes the velocity changes scripts asked for since the last call, in order.
    /// Pairs of collision groups that scripts said pass through each other.
    pub fn collision_rules(&self) -> Vec<(String, String)> {
        compat::collision_rules(&self.lua)
    }

    pub fn set_network_owners(&self, owners: std::collections::HashMap<InstanceId, InstanceId>) {
        world::set_network_owners(&self.lua, owners)
    }

    pub fn take_owner_requests(&self) -> Vec<(InstanceId, Option<Option<InstanceId>>)> {
        world::take_owner_requests(&self.lua)
    }

    /// Where the parts players drag with Physical DragDetectors should go.
    pub fn drag_goals(&self) -> Vec<DragGoal> {
        bindings::host(&self.lua).world.borrow().drag_goals.values().copied().collect()
    }

    /// A player pressed on (`DragPhase::Start`), dragged over (`Move`) or
    /// let go of (`End`) `part`, which belongs to `detector`: fires the
    /// detector's events and moves what it drags. The cursor ray starts at
    /// `origin` and points along `dir` (a unit vector); `hit` is where it
    /// met the part on pressing. `key` says the mode-switch key is down.
    #[allow(clippy::too_many_arguments)]
    pub fn drag(
        &self,
        detector: InstanceId,
        player: Option<InstanceId>,
        phase: DragPhase,
        part: InstanceId,
        hit: playlibre_instance::Vec3,
        origin: playlibre_instance::Vec3,
        dir: playlibre_instance::Vec3,
        key: bool,
    ) -> Vec<ScriptError> {
        let mut errors = Vec::new();
        for (i, lua) in self.vms().iter().enumerate() {
            let at = [hit, origin, dir];
            if let Err(err) = lenient::drag_event(lua, detector, player, phase, part, at, key, i == 0) {
                errors.push(ScriptError { script: "DragDetector".to_owned(), message: err.to_string() });
            }
            errors.extend(bindings::take_errors(lua));
        }
        errors
    }

    /// The player pressed on, dragged or let go of a GUI object that
    /// [`gui_draggable`] says can be dragged, with the pointer at `at`
    /// (pixels from the screen's corner).
    pub fn gui_drag(&self, object: InstanceId, phase: DragPhase, at: (f32, f32)) -> Vec<ScriptError> {
        let mut errors = Vec::new();
        for (i, lua) in self.vms().iter().enumerate() {
            if let Err(err) = lenient::gui_drag(lua, object, phase, at, i == 0) {
                errors.push(ScriptError { script: "UIDragDetector".to_owned(), message: err.to_string() });
            }
            errors.extend(bindings::take_errors(lua));
        }
        errors
    }

    pub fn take_velocity_requests(&self) -> Vec<(InstanceId, VelocityRequest)> {
        world::take_velocity_requests(&self.lua)
    }

    /// Fires an explosion's `Hit` event for one part it reached.
    pub fn explosion_hit(&self, explosion: InstanceId, part: InstanceId, distance: f32) -> Vec<ScriptError> {
        self.each(|lua| world::explosion_hit(lua, explosion, part, distance))
    }

    /// Takes the walks scripts asked humanoids for since the last call.
    pub fn take_move_requests(&self) -> Vec<(InstanceId, MoveRequest)> {
        world::take_move_requests(&self.lua)
    }

    /// Tells scripts which way the humanoid of the player here is told to go
    /// (`MoveDirection`).
    pub fn set_heading(&self, heading: Option<(InstanceId, playlibre_instance::Vec3)>) {
        bindings::host(&self.lua).world.borrow_mut().heading = heading;
    }

    /// Fires a humanoid's `MoveToFinished` with whether it got there.
    pub fn move_finished(&self, humanoid: InstanceId, reached: bool) -> Vec<ScriptError> {
        self.each(|lua| world::move_finished(lua, humanoid, reached))
    }

    /// The text box the player is typing into, if any.
    pub fn focused_text_box(&self) -> Option<InstanceId> {
        world::focused_text_box(&self.lua)
    }

    /// The player clicked into a text box (`Some`), or left the focused one
    /// (`None`, with whether they pressed Enter).
    pub fn focus_text_box(&self, text_box: Option<InstanceId>, enter: bool) -> Vec<ScriptError> {
        self.each(|lua| world::text_box_focus(lua, text_box, enter))
    }

    /// Seconds of game time so far (the sum of every `step`).
    pub fn clock(&self) -> f64 {
        bindings::clock(&self.lua)
    }

    /// Number of threads paused in a wait or delay.
    pub fn waiting_count(&self) -> usize {
        self.vms().iter().map(bindings::waiting_count).sum()
    }

    /// Each script's total running time in seconds and how many times it
    /// ran, slowest first, for a Script Performance view. A script that ran
    /// in more than one VM (one that moved itself into an Actor) is listed
    /// once, with all its time.
    pub fn script_times(&self) -> Vec<(String, f64, u64)> {
        let mut merged: foldhash::HashMap<Rc<str>, (f64, u64)> = Default::default();
        for lua in self.vms() {
            for (name, seconds, runs) in bindings::host(&lua).script_time.borrow().each() {
                let entry = merged.entry(name.clone()).or_default();
                entry.0 += seconds;
                entry.1 += runs;
            }
        }
        let mut out: Vec<(String, f64, u64)> =
            merged.into_iter().map(|(name, (seconds, runs))| (name.to_string(), seconds, runs)).collect();
        out.sort_by(|a, b| b.1.total_cmp(&a.1));
        out
    }

    /// Takes everything scripts have printed since the last call.
    pub fn take_output(&self) -> Vec<OutputLine> {
        lanes::vms_here(&self.lua).iter().flat_map(bindings::take_output).collect()
    }

    /// The number of live signal connections.
    pub fn connection_count(&self) -> usize {
        self.vms().iter().map(bindings::connection_count).sum()
    }

    /// Makes one VM for Actors' scripts ahead of their start, while there
    /// are fewer than the game's `actors` would use. False when none is
    /// wanted.
    pub fn make_lane_ahead(&self, actors: usize) -> bool {
        lanes::make_spare(&self.lua, actors).unwrap_or(false)
    }

    /// Says which side of a networked game this runtime is. Remote events
    /// fired toward the other side become [`NetMessage`]s.
    pub fn set_net_role(&self, role: NetRole) {
        bindings::host(&self.lua).net.borrow_mut().role = role;
        if role == NetRole::Client {
            self.set_memory_limit(JOINED_MEMORY_LIMIT.min(device_memory_limit()));
        }
    }

    /// Changes how much memory the game's scripts may use together.
    pub fn set_memory_limit(&self, bytes: usize) {
        for lua in self.vms() {
            bindings::host(&lua).memory_limit.set(bytes);
            let _ = lua.set_memory_limit(bytes);
        }
    }

    /// How much memory the game's scripts use together right now, in bytes
    /// (for soak tests that check a game doesn't leak).
    pub fn used_memory(&self) -> usize {
        self.vms().iter().map(Lua::used_memory).sum()
    }

    /// Collects all of the scripts' garbage now, rather than bit by bit
    /// over the next frames. Objects for destroyed instances that no
    /// script holds go too, so those instances can be freed.
    pub fn collect_garbage(&self) {
        // A second pass takes what the first one's finalizers let go.
        for lua in self.vms() {
            let _ = lua.gc_collect();
            let _ = lua.gc_collect();
        }
    }

    /// Runs every waiting thread each step, however long it takes, so a
    /// game plays out the same on a slow computer (for tests).
    pub fn set_steady(&self, on: bool) {
        for lua in self.vms() {
            bindings::host(&lua).steady.set(on);
        }
    }

    /// Notes the server's clock reading (seconds since 1970) carried by a
    /// message that just came from it, so `workspace:GetServerTimeNow()` on
    /// this client follows the server's clock rather than this computer's.
    /// `asked` is what [`Self::local_clock`] read when the question the
    /// message answers was sent, if it answers one: only those tell how
    /// long messages take, and so how late a reading is.
    pub fn hear_server_clock(&self, server: f64, asked: Option<f64>) {
        bindings::host(&self.lua).net.borrow_mut().hear_clock(server, asked);
    }

    /// This computer's own clock, in seconds since 1970.
    pub fn local_clock() -> f64 {
        net::local_time()
    }

    /// Forgets the server clock readings heard (joining another server).
    pub fn forget_server_clock(&self) {
        bindings::host(&self.lua).net.borrow_mut().forget_clock();
    }

    /// What `workspace:GetServerTimeNow()` reads now.
    pub fn server_time_now(&self) -> f64 {
        bindings::host(&self.lua).net.borrow().server_time()
    }

    pub fn net_role(&self) -> NetRole {
        net::role(&self.lua)
    }

    /// Names the player on this computer (`Players.LocalPlayer`). Without
    /// one, a game on one computer uses the first player, and a server has none.
    pub fn set_local_player(&self, player: Option<InstanceId>) {
        bindings::host(&self.lua).net.borrow_mut().local_player = player;
    }

    /// Takes what scripts sent toward the other side since the last call.
    pub fn take_net_messages(&self) -> Vec<NetMessage> {
        std::mem::take(&mut bindings::host(&self.lua).net.borrow_mut().outbox)
    }

    /// On the server: `player`'s computer fired `remote` with `args` (as
    /// [`encode_net_value`] makes them, in this runtime's ids).
    pub fn deliver_server_event(
        &self,
        remote: InstanceId,
        player: InstanceId,
        args: &playlibre_instance::serde_json::Value,
    ) -> Vec<ScriptError> {
        self.each(|lua| net::server_event(lua, remote, player, args))
    }

    /// On a player's computer: the server fired `remote` at it.
    pub fn deliver_client_event(
        &self,
        remote: InstanceId,
        args: &playlibre_instance::serde_json::Value,
    ) -> Vec<ScriptError> {
        self.each(|lua| net::client_event(lua, remote, args))
    }

    /// On the server: `player` called `remote:InvokeServer`. The answer
    /// comes out later as a [`NetMessage::InvokeResult`].
    pub fn deliver_invoke(
        &self,
        call: u64,
        remote: InstanceId,
        player: InstanceId,
        args: &playlibre_instance::serde_json::Value,
    ) -> Vec<ScriptError> {
        net::serve_invoke(&self.lua, call, remote, player, args)
    }

    /// From now on this server shares messages and memory stores with the
    /// game's other servers through the host: it takes what scripts send
    /// with [`take_bus_requests`](Self::take_bus_requests), answers with
    /// [`answer_bus`](Self::answer_bus) and hands in other servers'
    /// messages with [`deliver_bus_messages`](Self::deliver_bus_messages).
    /// Until then the game keeps its own.
    pub fn link_bus(&self) {
        bindings::host(&self.lua).bus.borrow_mut().link();
    }

    /// The messages scripts published and the memory store calls waiting
    /// for an answer (by ticket), since the last call.
    pub fn take_bus_requests(&self) -> BusRequests {
        bindings::host(&self.lua).bus.borrow_mut().take()
    }

    /// The answer to memory store call `ticket`.
    pub fn answer_bus(&self, ticket: u64, answer: playlibre_bus::Answer) {
        bindings::host(&self.lua).bus.borrow_mut().answer(ticket, answer);
    }

    /// Messages the game's other servers published.
    pub fn deliver_bus_messages(&self, messages: &[playlibre_bus::Message]) -> Vec<ScriptError> {
        self.each(|lua| {
            let mut errors = Vec::new();
            for m in messages {
                if let Err(e) = bus::deliver(lua, m) {
                    errors.push(ScriptError { script: "MessagingService".into(), message: e.to_string() });
                }
            }
            errors
        })
    }

    /// From now on the host fetches scripts' web requests: it takes them
    /// with [`take_web_requests`](Self::take_web_requests) and answers
    /// with [`answer_web`](Self::answer_web). Until then `HttpService`
    /// requests fail, as they do where nothing can fetch them.
    pub fn link_web(&self) {
        bindings::host(&self.lua).world.borrow_mut().web.link();
    }

    /// Web requests scripts made since the last call, by ticket. They have
    /// passed [`web::check_request`]; the host must still refuse addresses
    /// on private networks.
    pub fn take_web_requests(&self) -> Vec<(u64, web::WebRequest)> {
        bindings::host(&self.lua).world.borrow_mut().web.take()
    }

    /// The answer to web request `ticket`.
    pub fn answer_web(&self, ticket: u64, answer: web::WebAnswer) {
        bindings::host(&self.lua).world.borrow_mut().web.answer(ticket, answer);
    }

    /// The topics scripts subscribe to (`MessagingService:SubscribeAsync`).
    pub fn bus_topics(&self) -> Vec<String> {
        bus::subscribed(&self.lua)
    }

    /// On a player's computer: the server answered call `call`.
    pub fn deliver_invoke_result(&self, call: u64, ok: bool, values: playlibre_instance::serde_json::Value) {
        net::invoke_result(&self.lua, call, ok, values)
    }

    /// Fires `tool`'s `Activated` (or `Deactivated`), as when a player on
    /// another computer clicks while holding it.
    pub fn activate_tool(&self, tool: InstanceId, down: bool) -> Vec<ScriptError> {
        self.each(|lua| {
            if !items::manual_only(lua, tool) {
                items::activate(lua, tool, down);
            }
            Vec::new()
        })
    }
}
