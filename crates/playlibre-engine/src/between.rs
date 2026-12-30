//! Frames drawn between two game frames. The game (input, scripts, physics,
//! GUI) runs at most [`MOST_STEPS`] times a second, and less often when it
//! is heavy; the frames between move what was moving, and the camera, on.
//!
//! Off (see [`BETWEEN`]): the game runs once in every frame drawn.

use bevy::ecs::message::MessageCursor;
use bevy::ecs::schedule::{ScheduleLabel, SingleThreadedExecutor};
use bevy::input::keyboard::KeyboardInput;
use bevy::input::mouse::{MouseButtonInput, MouseMotion, MouseWheel};
use bevy::input::touch::TouchInput;
use bevy::platform::collections::{HashMap, HashSet};
use bevy::prelude::*;
use bevy::render::MovedOnly;
#[cfg(not(target_arch = "wasm32"))]
use bevy::render::pipelined_rendering::DrawOnMainThread;
use bevy::time::TimeUpdateStrategy;
use bevy::window::{CursorMoved, PresentMode, PrimaryWindow};
use web_time::{Duration, Instant};

use playlibre_instance::InstanceId;

use crate::CharacterInput;
use crate::aside::Away;
use crate::physics::{Blend, TICK};
use crate::view::{CameraRig, EngineState, PartLink, PlayInput, StepTime, Walking, to_bevy};

/// Whether to draw such frames. Scripts written for the reference platform
/// count on Heartbeat, Stepped and RenderStepped once in every frame drawn,
/// with the time that frame took, however many frames there are a second.
const BETWEEN: bool = false;
/// Steps a second for games light enough, as a multiple of the physics rate.
const MOST_STEPS: u32 = 4;
/// The camera moving further than this in one step was a cut.
const JUMP: f32 = 16.0;
/// A part moving further than this in one step, and much further than in
/// the last, was put there rather than moved.
const NEAR: f32 = 2.0;
const MOST_GLIDES: usize = 4000;
/// Steps slower than this run on their own thread, until they are quicker
/// than the second.
const SLOW_STEP: f32 = 0.002;
const QUICK_STEP: f32 = 0.0012;
/// So do games with a step this slow now and then, and how many seconds
/// one is remembered for.
const SPIKE: f32 = 0.008;
const REMEMBER: f32 = 3.0;
/// How much longer than the usual time between game frames glides last.
const SPARE: f32 = 1.2;
/// How much less time a frame has to take the other way to change to it.
const WORTH: f32 = 0.05;
/// Seconds between tries of the other way, at first and after many that
/// changed nothing, and how long one lasts.
const LOOK_AGAIN: (f32, f32) = (0.5, 8.0);
const TRY: f32 = 0.1;
/// Game frames left out of a try, as things settle.
const SETTLE: u32 = 3;
/// The fewest game frames a try goes by.
const LEAST: u32 = 8;
const SLOW_SCREEN: f32 = 0.012;
/// How long to wait for a step when nothing moves before looking for input
/// and drawing again.
const STILL: Duration = Duration::from_millis(4);
/// The least time from one frame to the next while the step shares its core
/// with drawing.
const CROWDED: Duration = Duration::from_millis(4);

#[derive(ScheduleLabel, Clone, Debug, PartialEq, Eq, Hash)]
struct Frame;

#[derive(ScheduleLabel, Clone, Debug, PartialEq, Eq, Hash)]
pub struct Between;

/// A part that goes along with one physics moved.
pub(crate) struct Rider {
    pub id: InstanceId,
    pub entity: Entity,
    pub blend: Blend,
    /// From the middle of the part it goes along with.
    pub offset: Vec3,
    pub rotation: Quat,
    /// Where it is.
    pub placed: Vec3,
    /// Whether it turns with it too.
    pub turns: bool,
}

impl Rider {
    pub fn at(&self, a: f32) -> (Vec3, Quat) {
        let (shown, turn) = self.blend.at(a);
        let turn = if self.turns { turn } else { Quat::IDENTITY };
        (to_bevy(shown) + turn * self.offset, turn * self.rotation)
    }
}

/// Whether drawing frames between makes for more frames than drawing only
/// game frames: found by trying the other way now and then. (The same tells
/// `overlap.rs` whether its frames come sooner.)
pub(crate) struct Choice {
    pub on: bool,
    pub trying: bool,
    /// Seconds since a try began or ended, and game frames.
    since: f32,
    games: u32,
    /// Time and frames in the try.
    took: f32,
    frames: f32,
    /// Mean time of a frame out of tries.
    usual: f32,
    /// Seconds to the next try.
    wait: f32,
    /// How much less time a frame has to take the other way.
    worth: f32,
    /// The same for going back.
    pub back: f32,
}

impl Default for Choice {
    fn default() -> Self {
        Self::new(WORTH)
    }
}

impl Choice {
    pub fn new(worth: f32) -> Self {
        Self {
            worth,
            back: worth,
            on: false,
            trying: false,
            since: 0.0,
            games: 0,
            took: 0.0,
            frames: 0.0,
            usual: 0.0,
            wait: LOOK_AGAIN.0,
        }
    }

    /// A game frame and the frames between after it took `took` seconds.
    pub fn note(&mut self, took: f32, frames: u32) {
        self.since += took;
        self.games += 1;
        if self.trying {
            if self.games > SETTLE {
                self.took += took;
                self.frames += frames as f32;
            }
            if self.since > TRY && self.games >= SETTLE + LEAST {
                self.trying = false;
                let (usual, tried) = (self.usual, self.took / self.frames);
                let worth = if self.on { self.worth } else { self.back };
                if tried < usual * (1.0 - worth) {
                    self.usual = tried;
                    self.wait = LOOK_AGAIN.0;
                } else {
                    self.on = !self.on;
                    self.wait = (self.wait * 2.0).min(LOOK_AGAIN.1);
                }
                (self.since, self.games) = (0.0, 0);
            }
            return;
        }
        if self.games > SETTLE {
            let each = took / frames as f32;
            let share = (took / TRY).min(1.0).max(1.0 / (self.games - SETTLE) as f32);
            self.usual += (each - self.usual) * share;
        }
        if self.since > self.wait && self.games > SETTLE * 2 {
            self.on = !self.on;
            self.trying = true;
            (self.since, self.games, self.took, self.frames) = (0.0, 0, 0.0, 0.0);
        }
    }
}

struct Glide {
    id: Option<InstanceId>,
    from: Transform,
    to: Transform,
}

impl Glide {
    fn at(&self, a: f32) -> (Vec3, Quat) {
        (self.from.translation.lerp(self.to.translation, a), self.from.rotation.slerp(self.to.rotation, a))
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Look {
    pub camera: Entity,
    /// The drawn part the camera goes along with, and where it was.
    root: Option<(Entity, Vec3)>,
    pub translation: Vec3,
    pub rotation: Quat,
}

/// What moves in the frames between.
#[derive(Resource, Default)]
pub struct Motion {
    pub(crate) riders: Vec<Rider>,
    /// Parts copied from the tree this frame that weren't where they are now,
    /// and where they were drawn.
    pub(crate) moved: Vec<(Entity, Transform)>,
    glides: HashMap<Entity, Glide>,
    /// The own character's root this frame.
    pub(crate) root: Option<crate::along::Root>,
    camera_keeps: crate::along::Keeps,
    /// The camera glides from the root rather than from the middle of the world.
    camera_rides: Option<Blend>,
    camera_glide: Option<(Entity, Glide)>,
    camera_was: Option<(Entity, Glide)>,
    look: Option<Look>,
    /// How far into the next physics tick this frame was.
    pub(crate) behind: f32,
    /// Whether the mouse turns the camera, and what the sticks turn it by a second.
    pub(crate) turning: bool,
    pub(crate) turn_rate: Vec2,
    /// The picture is finished after the next frame's input was read.
    pub(crate) beside: bool,
    /// Between frames are being drawn.
    on: bool,
    /// The game steps on its own thread (see [`crate::aside`]): what physics
    /// moved is drawn on its way over the whole time a step takes.
    pub(crate) aside: bool,
    /// The least time to the next game frame, and how long glides take.
    gap: f32,
    length: f32,
    /// How much of the last frame's glides had passed by this one.
    gone: f32,
    /// Seconds since the game frame.
    since: f32,
}

type Windows = QueryState<&'static Window, With<PrimaryWindow>>;

#[derive(Resource)]
struct Pace {
    /// When the last game frame began, and the last frame of any kind.
    game: Instant,
    frame: Option<Instant>,
    was_between: bool,
    game_cost: f32,
    between_cost: f32,
    /// What a game frame keeps the main thread busy for, not waiting for the
    /// one before to be drawn.
    busy: f32,
    choice: Choice,
    /// How long the last frame waited for the step.
    waited: f32,
    drawn: u32,
    period: f32,
    step_cost: f32,
    /// The slowest step of late, fading.
    step_peak: f32,
    /// How far in real time the game has been stepped.
    stepped_to: Instant,
    away: Option<Away>,
    window: Option<UVec2>,
    windows: Windows,
    motion: MessageCursor<MouseMotion>,
    keys: MessageCursor<KeyboardInput>,
}

/// The step a game frame shows, when it ran on the other thread.
#[derive(Resource, Default)]
pub(crate) struct Stepped {
    pub took: Option<f32>,
    /// How long the next step on the main thread covers, if not the frame's length.
    pub dt: Option<f32>,
}

/// Frames drawn since last asked.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Shown {
    pub frames: u32,
    pub worst: f32,
    pub slow: u32,
}

/// While this is there, every frame is one between, and nothing is moved in it.
/// For tests.
#[derive(Resource)]
pub struct HoldGame;

/// The mean time of a frame between, since the last game frame.
#[derive(Resource, Default)]
pub(crate) struct BetweenTime(pub Option<f32>);

pub(crate) fn build(app: &mut App) {
    let windows = app.world_mut().query_filtered();
    #[cfg(any(not(target_arch = "wasm32"), target_feature = "atomics"))]
    crate::overlap::build(app);
    app.init_resource::<Motion>()
        .init_resource::<BetweenTime>()
        .insert_resource(Pace {
            game: Instant::now(),
            frame: None,
            was_between: false,
            game_cost: 0.0,
            between_cost: 0.0,
            busy: 0.0,
            choice: Choice::default(),
            waited: 0.0,
            drawn: 0,
            period: 0.0,
            step_cost: 0.0,
            step_peak: 0.0,
            stepped_to: Instant::now(),
            away: None,
            window: None,
            windows,
            motion: MessageCursor::default(),
            keys: MessageCursor::default(),
        })
        .init_schedule(Frame)
        .init_schedule(Between)
        .edit_schedule(Frame, |s| {
            s.set_executor(SingleThreadedExecutor::new());
        })
        .edit_schedule(Between, |s| {
            s.set_executor(SingleThreadedExecutor::new());
        })
        .add_systems(Frame, frame)
        .add_systems(
            Between,
            (
                (bevy::pbr::update_previous_view_data, crate::moving::keep_previous)
                    .run_if(any_with_component::<bevy::core_pipeline::prepass::MotionVectorPrepass>),
                crate::moving::place,
                crate::moving::note_moved,
                bevy::light::cascade::build_directional_light_cascades,
            )
                .chain(),
        )
        .add_systems(
            PostUpdate,
            widen
                .after(bevy::camera::visibility::VisibilitySystems::UpdateFrusta)
                .before(bevy::camera::visibility::VisibilitySystems::CheckVisibility),
        );
    app.main_mut().update_schedule = Some(Frame.intern());
}

static SHOWN: std::sync::Mutex<Shown> = std::sync::Mutex::new(Shown { frames: 0, worst: 0.0, slow: 0 });

pub fn take_shown() -> Shown {
    std::mem::take(&mut *SHOWN.lock().unwrap_or_else(|e| e.into_inner()))
}

/// Whether the last frame was one between.
pub fn was_between(world: &World) -> bool {
    world.get_resource::<Pace>().is_some_and(|p| p.was_between)
}

fn gap(extra: f32) -> f32 {
    let steps = (TICK / (2.0 * extra).max(1e-4)) as u32;
    TICK / steps.clamp(1, MOST_STEPS) as f32
}

fn frame(world: &mut World) {
    let mut now = Instant::now();
    world.resource_scope(|world, mut pace: Mut<Pace>| {
        if world.contains_resource::<HoldGame>() {
            return draw_between(world, &mut pace);
        }
        let last = pace.frame.replace(now);
        if let Some(last) = last {
            let took = (now - last).as_secs_f32();
            let own = (took - std::mem::take(&mut pace.waited)).clamp(0.0, 0.1);
            let cost = if pace.was_between { &mut pace.between_cost } else { &mut pace.game_cost };
            *cost += (own - *cost) * 0.1;
            let mut shown = SHOWN.lock().unwrap_or_else(|e| e.into_inner());
            shown.frames += 1;
            shown.worst = shown.worst.max(took);
            shown.slow += u32::from(took > 1.0 / 30.0);
        }
        let mut since = (now - pace.game).as_secs_f32();
        let pace = &mut *pace;
        if let Some(mut away) = pace.away.take() {
            let back = away.take(Some(Duration::ZERO)).or_else(|| {
                if !visible(world, pace) {
                    return away.take(None);
                }
                if crate::aside::crowded()
                    && let Some(rest) = last.and_then(|last| CROWDED.checked_sub(now - last))
                {
                    let back = away.take(Some(rest));
                    pace.waited = now.elapsed().as_secs_f32();
                    since += pace.waited;
                    if back.is_some() {
                        return back;
                    }
                }
                if advance(world, &pace.motion, since) {
                    return None;
                }
                let back = away.take(Some(STILL));
                pace.waited = now.elapsed().as_secs_f32();
                back
            });
            let Some((engine, took)) = back else {
                if let Some(input) = input_now(world, &pace.keys) {
                    away.hear(input);
                }
                pace.away = Some(away);
                return draw_between(world, pace);
            };
            world.insert_non_send(engine);
            world.resource_mut::<Stepped>().took = Some(took);
            if pace.waited > 0.0 {
                now = Instant::now();
                since = (now - pace.game).as_secs_f32();
            }
        }
        if allowed(world, pace)
            && world.resource::<Motion>().on
            && room(world, pace, since)
            && !asked(world, pace)
            && advance(world, &pace.motion, since)
        {
            return draw_between(world, pace);
        }
        game_frame(world, pace, now, since);
    });
}

fn draw_between(world: &mut World, pace: &mut Pace) {
    pace.was_between = true;
    pace.drawn += 1;
    // The render world sends one a frame, for the clock.
    if let Some(time) = world.get_resource::<bevy::time::TimeReceiver>() {
        let _ = time.0.try_recv();
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        world.get_resource_or_init::<DrawOnMainThread>().0 = true;
    }
    let gizmos = world
        .get_resource::<bevy::gizmos::GizmoHandles>()
        .is_some_and(|gizmos| gizmos.handles().values().any(Option::is_some));
    world.get_resource_or_init::<MovedOnly>().0 = !gizmos;
    world.run_schedule(Between);
}

#[cfg(target_arch = "wasm32")]
thread_local! {
    static SHOW_AT: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
}

#[cfg(target_arch = "wasm32")]
pub fn show_at(ago: f64) {
    let now = Instant::now();
    let at = if ago >= 0.0 {
        now.checked_sub(Duration::from_secs_f64(ago))
    } else {
        now.checked_add(Duration::from_secs_f64(-ago))
    };
    SHOW_AT.set(at);
}

#[cfg(target_arch = "wasm32")]
fn on_screen_clock(world: &mut World) -> bool {
    crate::net::set_frame_at(None);
    let Some(at) = SHOW_AT.take() else { return false };
    if !matches!(world.get_resource(), None | Some(TimeUpdateStrategy::Automatic)) {
        return false;
    }
    let last = world.get_resource::<Time<Real>>().and_then(|t| t.last_update());
    let at = last.map_or(at, |last| at.max(last));
    world.insert_resource(TimeUpdateStrategy::ManualInstant(at));
    crate::net::set_frame_at(Some(at));
    true
}

fn game_frame(world: &mut World, pace: &mut Pace, now: Instant, since: f32) {
    pace.was_between = false;
    if let Some(mut moved) = world.get_resource_mut::<MovedOnly>() {
        moved.0 = false;
    }
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(mut here) = world.get_resource_mut::<DrawOnMainThread>() {
        here.0 = false;
    }
    HURRY.store(false, std::sync::atomic::Ordering::Relaxed);
    let drawn = std::mem::take(&mut pace.drawn);
    world.resource_mut::<BetweenTime>().0 = (drawn > 0).then_some(pace.between_cost);
    pace.game = now;
    let since_game = since.min(0.1);
    pace.period += (since_game - pace.period) * if since_game > pace.period { 0.1 } else { 0.03 };
    let allowed_now = allowed(world, pace);
    let was_aside = world.resource::<Motion>().aside;
    let limit = if was_aside { QUICK_STEP } else { SLOW_STEP };
    let slow = pace.step_cost > limit || pace.step_peak > SPIKE;
    let aside = allowed_now && slow && crate::aside::possible();
    {
        if allowed_now && !aside && !was_aside && since < 0.1 {
            pace.choice.note(since, drawn + 1);
        }
        let extra = (pace.busy - pace.between_cost).max(0.0);
        let gap = if aside { TICK } else { gap(extra) };
        let mut motion = world.resource_mut::<Motion>();
        motion.on = allowed_now && (aside || (pace.game_cost < gap * 0.9 && pace.choice.on));
        motion.gone = if motion.length > 0.0 { (since / motion.length).min(1.0) } else { 1.0 };
        motion.aside = aside;
        motion.riders.clear();
        motion.look = None;
        motion.since = 0.0;
        motion.gap = gap;
        // As long as this doesn't change and the next game frame comes
        // sooner, things move at an even speed however frames fall.
        motion.length = gap.max(pace.period * SPARE);
    }
    if !world.resource::<Stepped>().took.is_some() {
        if was_aside {
            world.resource_mut::<Stepped>().dt = Some((now - pace.stepped_to).as_secs_f32());
        }
        pace.stepped_to = now;
    }
    #[cfg(target_arch = "wasm32")]
    let on_screen = on_screen_clock(world);
    #[cfg(all(target_arch = "wasm32", not(target_feature = "atomics")))]
    world.run_schedule(bevy::app::Main);
    #[cfg(any(not(target_arch = "wasm32"), target_feature = "atomics"))]
    {
        let lately = crate::overlap::Lately {
            took: pace.period,
            since,
            step: pace.step_cost,
            may: world.get_non_send::<EngineState>().is_some_and(|e| e.is_playing())
                && if cfg!(target_arch = "wasm32") { shown() } else { in_view(world) },
            synced: synced(world, pace),
        };
        crate::overlap::run(world, lately);
    }
    #[cfg(target_arch = "wasm32")]
    if on_screen {
        world.insert_resource(TimeUpdateStrategy::Automatic);
    }
    let took = world.resource::<StepTime>().0;
    pace.busy += (now.elapsed().as_secs_f32().min(0.1) - pace.busy) * 0.1;
    pace.step_cost += (took.min(0.1) - pace.step_cost) * 0.1;
    pace.step_peak = took.min(0.1).max(pace.step_peak * (-since_game / REMEMBER).exp());
    pace.window = window_size(world, &mut pace.windows);
    if let Some(messages) = world.get_resource::<Messages<MouseMotion>>() {
        pace.motion.clear(messages);
    }
    if let Some(messages) = world.get_resource::<Messages<KeyboardInput>>() {
        pace.keys.clear(messages);
    }
    let ending = world.get_resource::<Messages<AppExit>>().is_some_and(|m| !m.is_empty());
    if aside
        && !ending
        && allowed(world, pace)
        && let Some(input) = world.get_resource::<PlayInput>().map(|i| i.0)
        && let Some(engine) = world.remove_non_send::<EngineState>()
    {
        let now = Instant::now();
        let dt = (now - pace.stepped_to).as_secs_f32().min(0.1);
        pace.stepped_to = now;
        pace.away = Some(crate::aside::start(engine, dt, input));
    }
}

/// Brings the game back if it is being stepped on its own thread.
pub fn settle(world: &mut World) {
    let away = world.get_resource_mut::<Pace>().and_then(|mut p| p.away.take());
    if let Some((engine, took)) = away.and_then(|mut a| a.take(None)) {
        world.insert_non_send(engine);
        world.resource_mut::<Stepped>().took = Some(took);
    }
}

fn window_size(world: &World, windows: &mut Windows) -> Option<UVec2> {
    windows.iter(world).next().map(|w| w.physical_size())
}

/// Whether frames may be drawn between game frames now.
fn allowed(world: &World, pace: &mut Pace) -> bool {
    BETWEEN && world.get_non_send::<EngineState>().is_some_and(|e| e.is_playing()) && visible(world, pace)
}

fn shown() -> bool {
    use std::sync::atomic::Ordering::Relaxed;
    !crate::view::LOADING_SCREEN.load(Relaxed)
        && !crate::view::MENU_SCREEN.load(Relaxed)
        && !crate::view::view_hidden()
}

fn visible(world: &World, pace: &mut Pace) -> bool {
    // Waiting for the screen already spaces the frames out, unless the game
    // can't keep up with it.
    in_view(world)
        && (pace.step_cost > SLOW_SCREEN
            || (pace.step_peak > SLOW_SCREEN && crate::aside::possible())
            || !synced(world, pace))
}

/// Whether the game is what is being drawn, as fast as it can be.
fn in_view(world: &World) -> bool {
    use std::sync::atomic::Ordering::Relaxed;
    matches!(world.get_resource(), None | Some(TimeUpdateStrategy::Automatic))
        && crate::view::FPS_CAP.load(Relaxed) == 0
        && !crate::view::LOADING_SCREEN.load(Relaxed)
        && !crate::view::MENU_SCREEN.load(Relaxed)
        && !crate::view::view_hidden()
        && world
            .get_resource::<bevy::light::cluster::GlobalClusterSettings>()
            .is_none_or(|c| c.gpu_clustering.is_some())
}

/// Whether frames wait for the screen's turn.
fn synced(world: &World, pace: &mut Pace) -> bool {
    !pace.windows.iter(world).all(|w| {
        matches!(w.present_mode, PresentMode::Mailbox | PresentMode::Immediate | PresentMode::AutoNoVsync)
    })
}

fn room(world: &World, pace: &Pace, since: f32) -> bool {
    let motion = world.resource::<Motion>();
    let half = pace.between_cost * 0.5;
    since + half < motion.gap && (motion.riders.is_empty() || motion.behind + since < TICK)
}

static HURRY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Has the next frame be a game frame: the player did something that shows
/// only then.
pub fn hurry() {
    HURRY.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// The character's input with the keys and the camera as they are now, not
/// as they were in the last game frame.
fn input_now(world: &mut World, cursor: &MessageCursor<KeyboardInput>) -> Option<CharacterInput> {
    let walk = world.get_resource::<Walking>()?.0?;
    let turn = world.query_filtered::<&Transform, With<CameraRig>>().iter(world).next()?.rotation;
    let keys = world.get_resource::<ButtonInput<KeyCode>>()?;
    let messages = world.get_resource::<Messages<KeyboardInput>>()?;
    let mut cursor = cursor.clone();
    let news: Vec<_> =
        cursor.read(messages).filter(|m| !m.repeat).map(|m| (m.key_code, m.state.is_pressed())).collect();
    // (A key pressed and let go again since counts for this step.)
    let pressed = |key| {
        let mut heard = news.iter().filter(|n| n.0 == key).map(|n| n.1).peekable();
        if heard.peek().is_none() {
            keys.pressed(key) || keys.just_pressed(key)
        } else {
            heard.any(|down| down)
        }
    };
    Some(walk.input(pressed, turn))
}

/// Whether something happened that the game should hear of at once.
fn asked(world: &World, pace: &mut Pace) -> bool {
    fn any<M: Message>(world: &World) -> bool {
        world.get_resource::<Messages<M>>().is_some_and(|m| m.iter_current_update_messages().next().is_some())
    }
    HURRY.load(std::sync::atomic::Ordering::Relaxed)
        || any::<KeyboardInput>(world)
        || any::<MouseButtonInput>(world)
        || any::<MouseWheel>(world)
        || any::<TouchInput>(world)
        || (crate::view::CURSOR_DRAWN.load(std::sync::atomic::Ordering::Relaxed) && any::<CursorMoved>(world))
        || window_size(world, &mut pace.windows) != pace.window
}

/// Moves everything on to `since` seconds after the last game frame.
/// False when nothing would look different.
fn advance(world: &mut World, cursor: &MessageCursor<MouseMotion>, since: f32) -> bool {
    let turned = world.resource::<Motion>().turning.then(|| {
        world
            .get_resource::<Messages<MouseMotion>>()
            .map_or(Vec2::ZERO, |m| cursor.clone().read(m).map(|m| m.delta).sum::<Vec2>())
    });
    world.resource_scope(|world, mut motion: Mut<Motion>| {
        motion.since = since;
        let a = (motion.behind + since) / TICK;
        let mut changed = false;
        let mut put = |world: &mut World, entity: Entity, (at, turn): (Vec3, Quat)| {
            let Some(mut t) = world.get_mut::<Transform>(entity) else { return };
            if t.translation != at || t.rotation != turn {
                t.translation = at;
                t.rotation = turn;
                changed = true;
            }
        };
        for rider in &motion.riders {
            put(world, rider.entity, rider.at(a));
        }
        let along = (since / motion.length).clamp(0.0, 1.0);
        for (entity, glide) in &motion.glides {
            put(world, *entity, glide.at(along));
        }
        if let Some((camera, glide)) = &motion.camera_glide {
            let (at, turn) = glide.at(along);
            let root = motion.camera_rides.map_or(Vec3::ZERO, |b| to_bevy(b.at(a).0));
            put(world, *camera, (root + at, turn));
        }
        if let Some(look) = &motion.look {
            let gone = look
                .root
                .and_then(|(root, was)| Some(world.get::<Transform>(root)?.translation - was))
                .unwrap_or_default();
            let (x, y) = crate::camera::MOUSE_TURN;
            let turn = turned.unwrap_or_default() * Vec2::new(x, y)
                + motion.turn_rate * since * Vec2::new(1.0, -1.0);
            let Some((shown, rotation)) = world.get::<CameraRig>(look.camera).map(|rig| {
                let mut rig = *rig;
                rig.yaw -= turn.x;
                rig.pitch = (rig.pitch - turn.y).clamp(-crate::camera::MOST_PITCH, crate::camera::MOST_PITCH);
                (rig.shown, rig.rotation())
            }) else {
                return changed;
            };
            let back = |r: Quat| r * Vec3::Z * shown;
            let rotation = if turn == Vec2::ZERO { look.rotation } else { rotation };
            let at = look.translation - back(look.rotation) + back(rotation) + gone;
            put(world, look.camera, (at, rotation));
        }
        if changed && let Some(mut count) = world.get_resource_mut::<bevy::diagnostic::FrameCount>() {
            count.0 = count.0.wrapping_add(1);
        }
        changed
    })
}

/// Starts what scripts moved this frame off from where it was drawn.
pub(crate) fn start_glides(
    mut motion: ResMut<Motion>,
    mut parts: Query<(&mut Transform, Option<&PartLink>), Without<CameraRig>>,
    mut ridden: Local<HashSet<Entity>>,
    mut strides: Local<HashMap<Entity, f32>>,
    mut last_strides: Local<HashMap<Entity, f32>>,
) {
    let motion = &mut *motion;
    let moved = std::mem::take(&mut motion.moved);
    let mut old = std::mem::take(&mut motion.glides);
    ridden.clear();
    std::mem::swap(&mut *strides, &mut *last_strides);
    strides.clear();
    ridden.extend(motion.riders.iter().map(|r| r.entity));
    let on = motion.on && moved.len() <= MOST_GLIDES;
    for (entity, from) in &moved {
        let mut from = *from;
        let mut was = from;
        if let Some(glide) = old.remove(entity) {
            was = glide.to;
            (from.translation, from.rotation) = glide.at(motion.gone);
        }
        if !on || ridden.contains(entity) {
            continue;
        }
        let Ok((mut t, link)) = parts.get_mut(*entity) else { continue };
        let far = was.translation.distance(t.translation);
        strides.insert(*entity, far);
        if far > NEAR && far > last_strides.get(entity).copied().unwrap_or(0.0) * 3.0 {
            continue;
        }
        let to = *t;
        t.translation = from.translation;
        t.rotation = from.rotation;
        motion.glides.insert(*entity, Glide { id: link.map(|l| l.0), from, to });
    }
    for (entity, glide) in old {
        if ridden.contains(&entity) {
            continue;
        }
        let Ok((mut t, _)) = parts.get_mut(entity) else { continue };
        if on && motion.gone < 0.99 {
            let mut from = glide.to;
            (from.translation, from.rotation) = glide.at(motion.gone);
            *t = from;
            motion.glides.insert(entity, Glide { id: glide.id, from, to: glide.to });
        } else {
            t.set_if_neq(glide.to);
        }
    }
    motion.moved = moved;
    motion.moved.clear();
}

impl Motion {
    /// As in a game whose steps take their own thread.
    #[cfg(test)]
    pub(crate) fn pretend(&mut self, length: f32, gone: f32) {
        (self.on, self.aside, self.length, self.gone) = (true, true, length, gone);
    }

    pub(crate) fn note_move(&mut self, entity: Entity, from: Transform) {
        if self.on || !self.glides.is_empty() {
            self.moved.push((entity, from));
        }
    }

    /// Has the parts in `froms` glide from there.
    pub(crate) fn start_from(&mut self, froms: &mut HashMap<Entity, (Vec3, Quat)>) {
        for (entity, from) in &mut self.moved {
            if let Some((at, turn)) = froms.remove(entity) {
                (from.translation, from.rotation) = (at, turn);
            }
        }
        if self.on || !self.glides.is_empty() {
            self.moved.extend(froms.iter().map(|(entity, (at, turn))| {
                (*entity, Transform::from_translation(*at).with_rotation(*turn))
            }));
        }
        froms.clear();
    }

    /// Whether the picture may be turned with the mouse once the UI is drawn.
    pub fn turns_late(&self) -> bool {
        self.beside && self.turning
    }

    /// Where the camera that follows the character was put.
    pub(crate) fn look(&self) -> Option<Look> {
        self.look
    }

    /// Whether frames between are being drawn.
    pub fn is_on(&self) -> bool {
        self.on
    }

    pub(crate) fn since(&self) -> f32 {
        self.since
    }

    /// How far from where they are the parts that move are drawn now.
    pub fn lags(&self) -> impl Iterator<Item = (InstanceId, Vec3)> + '_ {
        let along = (self.since / self.length.max(1e-6)).clamp(0.0, 1.0);
        let a = (self.behind + self.since) / TICK;
        let glides =
            self.glides.values().filter_map(move |g| Some((g.id?, g.at(along).0 - g.to.translation)));
        glides.chain(self.riders.iter().map(move |r| (r.id, r.at(a).0 - r.placed)))
    }

    /// How far from where it is a part scripts moved is drawn.
    pub(crate) fn lag(&self, entity: Entity) -> Vec3 {
        self.glides.get(&entity).map_or(Vec3::ZERO, |g| g.from.translation - g.to.translation)
    }

    /// The camera follows a drawn part.
    pub(crate) fn follow(&mut self, camera: Entity, at: &Transform, root: Option<(Entity, Vec3)>) {
        self.camera_glide = None;
        self.look = Some(Look { camera, root, translation: at.translation, rotation: at.rotation });
    }

    /// A script put the camera at `at`; it was drawn at `from`. `by` is where
    /// the root was when a camera following it was only shaken a little.
    pub(crate) fn scripted_camera(
        &mut self,
        camera: Entity,
        from: Transform,
        at: &mut Transform,
        by: Option<Vec3>,
    ) {
        self.look = None;
        let mut from = from;
        let rode = self.camera_rides.take().is_some();
        let mut offset = None;
        if let Some((_, glide)) = self.camera_was.take() {
            let (place, turn) = glide.at(self.gone);
            from.rotation = turn;
            if rode {
                offset = Some(place);
            } else {
                from.translation = place;
            }
        }
        if let Some(root) = self.root
            && let kept = self.camera_keeps.look(root.seen, (at.translation, at.rotation), true)
            && let Some(by) = by.or(kept.then_some(root.seen.0))
        {
            let to = at.translation - by;
            at.translation = root.now.0 + to;
            if let Some((blend, a)) = root.blend {
                let shown = to_bevy(blend.at(a).0);
                let start = offset.unwrap_or(from.translation - shown);
                let mut goal = *at;
                goal.translation = to;
                at.translation = shown + to;
                if self.on {
                    if start.distance_squared(to) < JUMP * JUMP
                        && from.rotation.angle_between(at.rotation) < 0.8
                    {
                        from.translation = start;
                        at.translation = shown + start;
                        at.rotation = from.rotation;
                    } else {
                        from = goal;
                    }
                    self.camera_rides = Some(blend);
                    self.camera_glide = Some((camera, Glide { id: None, from, to: goal }));
                }
                return;
            }
        }
        let near = from.translation.distance_squared(at.translation) < JUMP * JUMP
            && from.rotation.angle_between(at.rotation) < 0.8;
        if self.on && near && from != *at {
            self.camera_glide = Some((camera, Glide { id: None, from, to: *at }));
            at.translation = from.translation;
            at.rotation = from.rotation;
        }
    }

    /// Before the camera is placed for a game frame.
    pub(crate) fn still_camera(&mut self) {
        self.look = None;
        self.camera_was = self.camera_glide.take();
        if self.camera_was.is_none() {
            self.camera_rides = None;
        }
    }
}

/// Room at the edges of the view for the camera to turn before what's in
/// view is worked out again.
fn widen(
    motion: Res<Motion>,
    mut last: Local<Quat>,
    mut cameras: Query<
        (&GlobalTransform, &Projection, &mut bevy::camera::primitives::Frustum),
        With<CameraRig>,
    >,
) {
    for (at, projection, mut frustum) in &mut cameras {
        let turned = last.angle_between(at.rotation());
        *last = at.rotation();
        let Projection::Perspective(p) = projection else { continue };
        let margin = if motion.on { (turned * 1.5).clamp(0.02, 0.25) } else { 0.0 };
        let half = p.fov * 0.5;
        let side = (half.tan() * p.aspect_ratio).atan();
        let limit = std::f32::consts::FRAC_PI_2 - 0.01;
        let (up, across) = ((half + margin).min(limit), (side + margin).min(limit));
        let wide = Projection::Perspective(PerspectiveProjection {
            fov: up * 2.0,
            aspect_ratio: across.tan() / up.tan(),
            ..p.clone()
        });
        *frustum = wide.compute_frustum(at);
    }
}

#[cfg(test)]
mod tests {
    use playlibre_instance::{ClassKind, InstanceTree, Property, PropertyValue};

    use super::*;

    fn moved(world: &mut World, part: Entity, x: f32) -> f32 {
        let from = *world.get::<Transform>(part).unwrap();
        world.get_mut::<Transform>(part).unwrap().translation.x = x;
        world.resource_mut::<Motion>().note_move(part, from);
        world.run_system_cached(start_glides).unwrap();
        world.get::<Transform>(part).unwrap().translation.x
    }

    #[test]
    fn glides_go_at_an_even_speed_and_jumps_do_not_glide() {
        let mut world = World::new();
        world.insert_resource(Motion { on: true, gone: 0.5, length: 1.0, ..Default::default() });
        let part = world.spawn(Transform::default()).id();
        let shown: Vec<f32> = (1..=12).map(|i| moved(&mut world, part, i as f32)).collect();
        for pair in shown[8..].windows(2) {
            assert!((pair[1] - pair[0] - 1.0).abs() < 0.01, "{shown:?}");
        }
        assert_eq!(moved(&mut world, part, 40.0), 40.0);
        world.resource_mut::<Motion>().on = false;
        assert_eq!(moved(&mut world, part, 41.0), 41.0);
    }

    fn played(choice: &mut Choice, seconds: f32, game: f32, between: f32) -> f32 {
        let (mut t, mut on) = (0.0, 0.0);
        while t < seconds {
            let drawn = if choice.on { ((TICK / 4.0 - game) / between) as u32 } else { 0 };
            let took = game + drawn as f32 * between;
            on += if choice.on { took } else { 0.0 };
            t += took;
            choice.note(took, drawn + 1);
        }
        on / t
    }

    #[test]
    fn frames_between_are_drawn_where_they_make_for_more_frames() {
        let mut choice = Choice::default();
        assert!(played(&mut choice, 30.0, 0.001, 0.0005) > 0.95);
        played(&mut choice, 10.0, 0.0005, 0.0007);
        assert!(played(&mut choice, 30.0, 0.0005, 0.0007) < 0.05);
        assert!(played(&mut choice, 30.0, 0.0005, 0.00049) < 0.05);
    }

    #[test]
    fn heavy_games_step_at_the_physics_rate_and_light_ones_faster() {
        assert_eq!(gap(0.02), TICK);
        assert_eq!(gap(0.0001), TICK / MOST_STEPS as f32);
    }

    #[test]
    fn a_step_on_the_other_thread_is_the_same_step() {
        let run = |aside: bool| {
            let mut tree = InstanceTree::new();
            let ws = tree.workspace();
            let script = tree.create(ClassKind::Script, "Count").unwrap();
            let source = "local n = 0 game:GetService('RunService').Heartbeat:Connect(function() n += 1 workspace:SetAttribute('N', n) end)";
            tree.set(script, Property::Source, PropertyValue::String(source.into())).unwrap();
            tree.set_parent(script, Some(ws)).unwrap();
            let mut engine = EngineState::new(tree);
            engine.session = Some(crate::PlaySession::start(engine.tree.clone(), true).unwrap());
            for _ in 0..30 {
                if aside {
                    engine = crate::aside::start(engine, TICK, Default::default()).take(None).unwrap().0;
                } else {
                    crate::view::step_engine(&mut engine, TICK, Default::default());
                }
            }
            engine.tree.borrow().get_attribute(ws, "N").unwrap()
        };
        assert_eq!(run(true), Some(PropertyValue::Number(30.0)));
        assert_eq!(run(true), run(false));
    }

    #[test]
    fn a_running_step_hears_keys_pressed_since() {
        let walked = |hear: bool| {
            let mut tree = InstanceTree::new();
            let ws = tree.workspace();
            let floor = tree.create(ClassKind::Part, "Floor").unwrap();
            let v = |x, y, z| PropertyValue::Vec3(playlibre_instance::Vec3::new(x, y, z));
            tree.set(floor, Property::Size, v(100.0, 1.0, 100.0)).unwrap();
            tree.set(floor, Property::Anchored, PropertyValue::Bool(true)).unwrap();
            tree.set_parent(floor, Some(ws)).unwrap();
            let script = tree.create(ClassKind::Script, "Busy").unwrap();
            let source = "game:GetService('RunService').Heartbeat:Connect(function() local t = os.clock() while os.clock() - t < 0.05 do end end)";
            tree.set(script, Property::Source, PropertyValue::String(source.into())).unwrap();
            tree.set_parent(script, Some(ws)).unwrap();
            let mut engine = EngineState::new(tree);
            let mut session = crate::PlaySession::start(engine.tree.clone(), true).unwrap();
            session.load_characters_now();
            engine.session = Some(session);
            crate::view::step_engine(&mut engine, TICK, Default::default());
            let root = engine.session.as_ref().unwrap().character().unwrap().root;
            let mut away = crate::aside::start(engine, TICK, Default::default());
            if hear {
                away.hear(CharacterInput {
                    move_dir: playlibre_instance::Vec3::new(1.0, 0.0, 0.0),
                    ..Default::default()
                });
            }
            let engine = away.take(None).unwrap().0;
            engine.session.as_ref().unwrap().physics().velocity(root).x
        };
        assert_eq!(walked(false), 0.0);
        assert!(walked(true) > 1.0);
    }

    #[test]
    fn a_blend_carries_its_riders() {
        let v = |x| playlibre_instance::Vec3::new(x, 0.0, 0.0);
        let rider = Rider {
            id: InstanceTree::new().workspace(),
            entity: Entity::PLACEHOLDER,
            blend: Blend { before: (v(0.0), Quat::IDENTITY), after: (v(2.0), Quat::IDENTITY) },
            offset: Vec3::Y,
            rotation: Quat::IDENTITY,
            placed: Vec3::new(2.0, 1.0, 0.0),
            turns: true,
        };
        assert_eq!(rider.at(0.5).0, Vec3::new(1.0, 1.0, 0.0));
    }

    fn view(tree: InstanceTree, size: UVec2, level: u8) -> (App, Handle<Image>) {
        use bevy::camera::RenderTarget;
        use bevy::render::{pipelined_rendering::PipelinedRenderingPlugin, render_resource::TextureFormat};
        let mut engine = EngineState::new(tree);
        let mut session = crate::PlaySession::start(engine.tree.clone(), true).unwrap();
        session.load_characters_now();
        engine.session = Some(session);
        let mut app = App::new();
        app.add_plugins(
            DefaultPlugins
                .build()
                .disable::<bevy::winit::WinitPlugin>()
                .disable::<bevy::audio::AudioPlugin>()
                .disable::<bevy::log::LogPlugin>()
                .disable::<PipelinedRenderingPlugin>()
                .set(WindowPlugin {
                    primary_window: None,
                    exit_condition: bevy::window::ExitCondition::DontExit,
                    ..default()
                }),
        )
        .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f32(TICK)))
        .insert_resource(crate::view::GraphicsQuality::new(false, level))
        .insert_non_send(engine)
        .add_plugins((crate::view::EnginePlugin, crate::view::RenderPlugin));
        app.finish();
        app.cleanup();
        app.main_mut().update_schedule = Some(Main.intern());
        app.update();
        let image = Image::new_target_texture(size.x, size.y, TextureFormat::Rgba8UnormSrgb, None);
        let image = app.world_mut().resource_mut::<Assets<Image>>().add(image);
        let camera = app.world_mut().query_filtered::<Entity, With<CameraRig>>().single(app.world()).unwrap();
        app.world_mut().entity_mut(camera).insert(RenderTarget::Image(image.clone().into()));
        (app, image)
    }

    fn whole(app: &mut App) {
        let mut motion = app.world_mut().resource_mut::<Motion>();
        motion.on = true;
        motion.aside = true;
        motion.gone = if motion.length > 0.0 { 1.0 / SPARE } else { 1.0 };
        motion.riders.clear();
        motion.look = None;
        motion.since = 0.0;
        motion.gap = TICK;
        motion.length = TICK * SPARE;
        app.main_mut().update_schedule = Some(Main.intern());
        app.sub_app_mut(bevy::render::RenderApp).insert_resource(MovedOnly(false));
        app.update();
    }

    fn pictures(tree: &InstanceTree, size: UVec2, level: u8, moved_only: bool) -> Vec<Vec<u8>> {
        use bevy::render::view::screenshot::{Screenshot, ScreenshotCaptured};
        use std::sync::{Arc, Mutex};
        let shots = Arc::new(Mutex::new(std::collections::BTreeMap::new()));
        let (mut app, target) = view(tree.clone(), size, level);
        for _ in 0..300 {
            whole(&mut app);
            std::thread::sleep(Duration::from_millis(5));
        }
        let mut n = 0;
        let mut shoot = |app: &mut App| {
            let (keep, at) = (shots.clone(), n);
            n += 1;
            app.world_mut().spawn(Screenshot::image(target.clone())).observe(
                move |shot: On<ScreenshotCaptured>| {
                    keep.lock().unwrap().insert(at, shot.image.data.clone().unwrap());
                },
            );
        };
        for _ in 0..12 {
            shoot(&mut app);
            whole(&mut app);
            for i in 1..=4 {
                let since = TICK * i as f32 / 5.0;
                app.world_mut().resource_mut::<Motion>().turn_rate = Vec2::new(4.0, 1.0);
                assert!(advance(app.world_mut(), &MessageCursor::default(), since));
                app.main_mut().update_schedule = Some(Between.intern());
                app.sub_app_mut(bevy::render::RenderApp).insert_resource(MovedOnly(moved_only));
                shoot(&mut app);
                let _ = app.world().resource::<bevy::time::TimeReceiver>().0.try_recv();
                app.update();
            }
        }
        for _ in 0..20 {
            whole(&mut app);
            std::thread::sleep(Duration::from_millis(5));
        }
        let shots = std::mem::take(&mut *shots.lock().unwrap());
        assert_eq!(shots.len(), n);
        shots.into_values().collect()
    }

    #[test]
    #[ignore = "draws with the machine's graphics; run by hand"]
    fn frames_between_look_like_whole_ones() {
        let rt = playlibre_script::ScriptRuntime::new_with_tree(InstanceTree::new()).unwrap();
        rt.run(
            "scene",
            r#"
            local function part(name, pos, size, color)
                local p = Instance.new("Part")
                p.Name = name
                p.Anchored = true
                p.Position = pos
                p.Size = size
                p.Color = color
                p.Parent = workspace
                return p
            end
            part("Floor", Vector3.new(0, -0.5, 0), Vector3.new(200, 1, 200), Color3.new(0.4, 0.5, 0.4))
            for i = 0, 199 do
                part("Brick", Vector3.new(i % 20 * 4 - 40, 1, math.floor(i / 20) * 4 - 40), Vector3.new(2, 2, 2), Color3.new(i % 7 / 7, 0.5, 0.3))
            end
            local s = Instance.new("Script")
            s.Source = [[
                local moving = {}
                for i = 1, 30 do
                    local p = Instance.new("Part")
                    p.Anchored = true
                    p.Size = Vector3.new(2, 2, 2)
                    p.Shape = i % 3 == 0 and Enum.PartType.Ball or Enum.PartType.Block
                    p.Color = Color3.new(1, i / 30, 0)
                    p.Transparency = i % 4 == 0 and 0.5 or 0
                    p.Parent = workspace
                    if i % 10 == 1 then
                        local l = Instance.new("PointLight")
                        l.Range = 20
                        l.Brightness = 4
                        l.Shadows = true
                        l.Parent = p
                    end
                    moving[i] = p
                end
                local h = Instance.new("Highlight")
                h.Parent = moving[2]
                local loose = Instance.new("Part")
                loose.Position = Vector3.new(6, 60, -6)
                loose.Parent = workspace
                local n = 0
                local extra = {}
                game:GetService("RunService").Heartbeat:Connect(function()
                    n += 1
                    for i, p in moving do
                        p.CFrame = CFrame.new(math.sin(n / 30 + i) * 15, 3 + i % 5, math.cos(n / 25 + i) * 15) * CFrame.Angles(0, n / 20, 0)
                    end
                    if n % 3 == 0 then
                        local p = Instance.new("Part")
                        p.Anchored = true
                        p.Position = Vector3.new(n % 11 - 5, 8, n % 7)
                        p.Color = Color3.new(0, 0, 1)
                        p.Parent = workspace
                        table.insert(extra, p)
                        if #extra > 4 then table.remove(extra, 1):Destroy() end
                    end
                end)
            ]]
            s.Parent = game:GetService("ServerScriptService")
            "#,
        )
        .unwrap();
        let tree = rt.tree().borrow().clone();
        let size = UVec2::new(480, 270);
        for level in [1, 4, 8, 10] {
            let [moved, again] = [true, false].map(|only| pictures(&tree, size, level, only));
            let far = |a: &[u8], b: &[u8]| {
                let pairs = a.chunks(4).zip(b.chunks(4));
                pairs.filter(|(a, b)| a.iter().zip(*b).any(|(a, b)| a.abs_diff(*b) > 8)).count()
            };
            let off: Vec<usize> = moved.iter().zip(&again).map(|(a, b)| far(a, b)).collect();
            let steps: Vec<usize> = again.windows(2).map(|w| far(&w[0], &w[1])).collect();
            assert!(steps.iter().all(|n| *n > 500));
            assert!(off.iter().all(|n| *n < 100), "level {level}: {off:?}");
        }
    }
}
