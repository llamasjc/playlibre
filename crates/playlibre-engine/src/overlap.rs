//! The game steps on another processor core while the main thread finishes the
//! picture of the step before.
//!
//! The other way, a frame is one long row on the main thread: input, the game
//! step, copying what changed, the UI, looking for what is in view, handing
//! over to be drawn. From the UI on nothing needs the game any more. Here a
//! frame stops there, and the next one goes on with it once the game has had
//! its input and is off stepping:
//!
//! ```text
//! main   | input | view, hand over (last step's) | wait | copy, UI |
//! other          | game step                            |
//! ```
//!
//! The order in which input, steps and pictures follow each other stays the
//! same, and there is one step for each picture. It is only done where frames
//! come sooner so, which takes a main thread that holds them back and cores that
//! are free. With VSync the picture would wait for the screen's next turn after
//! its input, so there only while the game can't keep up with the screen.

use bevy::app::MainScheduleOrder;
use bevy::ecs::schedule::{Holding, InternedScheduleLabel, ScheduleLabel, SingleThreadedExecutor};
use bevy::prelude::*;
#[cfg(target_arch = "wasm32")]
use bevy::render::drawn_here::{DrawnHere as Drawing, HandOverLater, hand_over};
#[cfg(not(target_arch = "wasm32"))]
use bevy::render::pipelined_rendering::{HandOverLater, RenderAppChannels as Drawing, hand_over};
use bevy::time::{TimeReceiver, TimeUpdateStrategy};
use bevy::window::PrimaryWindow;
use web_time::Instant;

use crate::between::{Choice, Look, Motion};
use crate::seen::{Beside, Seen};
use crate::view::{CameraRig, EngineState, PlayInput, first_person};

/// Frames that take less than this, in seconds, are drawn so, and until they
/// take more than that.
const QUICK: f32 = 0.004;
const SLOW: f32 = 0.006;
/// So are those of games with steps longer than this, in seconds, until they
/// take less than the second.
const HEAVY_STEP: f32 = 0.005;
const LIGHT_STEP: f32 = 0.003;
/// With VSync, frames that take longer than this miss the screen's turns.
const MISSED: f32 = 0.0175;
/// How much longer frames may take the plain way with VSync to go back to it.
const AS_GOOD: f32 = 0.03;
/// Not while frames are held back for the graphics card for longer than this
/// on average, in seconds. The next one's input would have been read before.
const HELD_BACK: f32 = 0.000_1;
/// The same for heavy games, as a share of the frame.
const HELD_SHARE: f32 = 0.25;
/// How much sooner frames have to come. With other threads in the way there is
/// little gain, and input takes some tenths of a millisecond longer to show.
const WORTH: f32 = 0.1;

/// In a browser every frame waits for the screen, so it is only done where a
/// frame's work and step would take more than this much of the time between
/// two of the screen's, and until they take less than the second.
const FULL: f32 = 0.8;
const ROOM: f32 = 0.6;
/// Not for steps quicker than this, in seconds.
const SHORT: f32 = 0.000_7;

/// Nanoseconds between two pictures of the screen.
static SCREEN: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(16_666_667);

pub fn set_screen(seconds: f64) {
    SCREEN.store((seconds * 1e9) as u32, std::sync::atomic::Ordering::Relaxed);
}

/// Where a frame can stop: at the game step in `Update`, and in `PostUpdate`
/// once the UI is drawn. No system after that, in `Last` neither, can count on
/// [`EngineState`] being there.
const HOLDS: [&str; 2] = ["playlibre_engine::view::step_session", "playlibre_engine::seen::ui_is_drawn"];

/// The systems at the start of a frame that make ready for the next picture.
/// They wait until the last one is handed over. (Each is in [`HandedOver`] too.)
const AFTER_PICTURE: [&str; 3] = [
    "bevy_pbr::prepass::update_previous_view_data",
    "playlibre_engine::moving::keep_previous",
    "playlibre_engine::sprites::start",
];

/// Whether frames are drawn so.
#[derive(Resource, Default, Clone, Copy, PartialEq, Eq)]
pub enum Overlapping {
    /// When it is worth it.
    #[default]
    Auto,
    /// Wherever it is possible, for tests.
    Always,
    Never,
}

#[derive(Resource)]
pub(crate) struct Overlap {
    /// The last frame's picture is still to be finished.
    unfinished: bool,
    /// Whether nothing speaks against it.
    quick: bool,
    /// The same for a game with long steps.
    heavy: bool,
    on: bool,
    held_back: f32,
    /// What the main thread does in a frame, without the step or waiting for it.
    work: f32,
    waited: f32,
    choice: Choice,
    /// A whole [`bevy::app::Main`] ran, which is also what starts the app up.
    started: bool,
    /// How big the window was when it stopped.
    window: Option<(Entity, UVec2)>,
    /// How its camera looked, if it may still be turned.
    look: Option<(Look, CameraRig)>,
    /// The time of its picture, which the clouds and such are drawn by.
    time: Time,
    clock: Clock,
}

impl Default for Overlap {
    fn default() -> Self {
        Self {
            unfinished: false,
            quick: false,
            heavy: false,
            on: false,
            held_back: 0.0,
            work: 0.0,
            waited: 0.0,
            choice: Choice::new(WORTH),
            started: false,
            window: None,
            look: None,
            time: Time::default(),
            clock: Clock::default(),
        }
    }
}

/// What the frames' time goes by. The renderer sends one for each picture,
/// some frames late, which only works out while there is one picture handed
/// over in every frame.
#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Clock {
    #[default]
    Renderer,
    /// The time each frame starts.
    Own,
    /// Going back to the renderer's.
    Back,
}

/// Runs in the middle of a frame, right after the last one's picture was
/// handed over.
#[derive(ScheduleLabel, Clone, Debug, PartialEq, Eq, Hash)]
struct HandedOver;

/// Runs when the camera was turned after the UI was drawn.
#[derive(ScheduleLabel, Clone, Debug, PartialEq, Eq, Hash)]
pub struct Turned;

pub(crate) fn holds(path: &'static str) -> bool {
    HOLDS.contains(&path)
}

#[cfg(test)]
pub(crate) fn named() -> impl Iterator<Item = &'static str> {
    HOLDS.into_iter().chain(AFTER_PICTURE)
}

/// Whether the system has to wait until the last picture is handed over.
pub(crate) fn waits(path: &str) -> bool {
    AFTER_PICTURE.contains(&path)
}

pub(crate) fn finished(world: &World) -> bool {
    !world.get_resource::<Overlap>().is_some_and(|o| o.unfinished)
}

pub(crate) fn build(app: &mut App) {
    let mut after = Schedule::new(HandedOver);
    after.set_executor(SingleThreadedExecutor::new());
    after.add_systems((
        crate::sprites::start,
        bevy::pbr::update_previous_view_data,
        crate::moving::keep_previous,
    ));
    app.init_resource::<Overlap>()
        .init_resource::<Overlapping>()
        .init_resource::<Holding>()
        .init_resource::<HandOverLater>()
        .add_schedule(after)
        .init_schedule(Turned);
}

/// Runs `work`, the start of a frame, with the time taken as said by
/// [`Clock`].
fn on_the_clock(world: &mut World, on: bool, work: impl FnOnce(&mut World)) {
    let was = world.resource::<Overlap>().clock;
    let set = !matches!(world.get_resource(), None | Some(TimeUpdateStrategy::Automatic));
    if set || was == Clock::Renderer && !on {
        return work(world);
    }
    let Some(sent) = world.remove_resource::<TimeReceiver>() else { return work(world) };
    let now = Instant::now();
    let (clock, time) = if on {
        while sent.0.try_recv().is_ok() {}
        (Clock::Own, now)
    } else {
        let last = world.resource::<Time<Real>>().last_update().unwrap_or(now);
        // The first one is left for the next frame.
        let time = if was == Clock::Own { None } else { sent.0.try_recv().ok() };
        // It is behind by some frames, so time goes slower until it is past.
        let slow = last + now.saturating_duration_since(last) / 4;
        match time {
            Some(time) if time >= slow => (Clock::Renderer, time),
            _ => (Clock::Back, slow),
        }
    };
    world.resource_mut::<Overlap>().clock = clock;
    let before = world.remove_resource::<TimeUpdateStrategy>().unwrap_or_default();
    world.insert_resource(TimeUpdateStrategy::ManualInstant(time));
    work(world);
    world.insert_resource(before);
    world.insert_resource(sent);
}

/// How frames come lately.
pub(crate) struct Lately {
    /// How long they take, and the last one did.
    pub took: f32,
    pub since: f32,
    /// How long the game's steps take.
    pub step: f32,
    /// Whether nothing speaks against it in this frame.
    pub may: bool,
    /// Whether they wait for the screen.
    pub synced: bool,
}

impl Overlap {
    fn choose(&mut self, lately: &Lately) -> bool {
        let &Lately { took, since, step, may, synced } = lately;
        let quick = took < if self.quick { SLOW } else { QUICK };
        self.quick = quick && may && !synced && self.held_back < HELD_BACK;
        let going = self.heavy && (self.choice.on || self.choice.trying);
        self.heavy = may
            && !self.quick
            && step > if going { LIGHT_STEP } else { HEAVY_STEP }
            && (going || (!synced || took > MISSED) && self.held_back < took * HELD_SHARE);
        self.choice.back = if self.heavy && synced { -AS_GOOD } else { WORTH };
        if (self.quick || self.heavy) && since < 0.25 {
            self.choice.note(since, 1);
        }
        (self.quick || self.heavy) && self.choice.on
    }

    fn choose_for_screen(&mut self, may: bool, step: f32) -> bool {
        let screen = SCREEN.load(std::sync::atomic::Ordering::Relaxed) as f32 * 1e-9;
        let full = screen * if self.on { ROOM } else { FULL };
        may && step > SHORT && self.work + step > full
    }
}

/// Runs the whole of [`bevy::app::Main`], or as much of it as should be done
/// now.
pub(crate) fn run(world: &mut World, lately: Lately) {
    let began = Instant::now();
    #[cfg(target_arch = "wasm32")]
    let drawn = world.get_resource::<Drawing>().map_or(0.0, |d| d.took.as_secs_f32());
    #[cfg(not(target_arch = "wasm32"))]
    let drawn = 0.0;
    let late = !world.resource::<Overlap>().unfinished;
    run_frame(world, lately);
    let step = world.get_resource::<crate::view::StepTime>().map_or(0.0, |s| s.0);
    let mut overlap = world.resource_mut::<Overlap>();
    let waited = std::mem::take(&mut overlap.waited);
    let all = began.elapsed().as_secs_f32();
    let work = if late { all - step + drawn } else { all - waited };
    overlap.work += (work.clamp(0.0, 0.1) - overlap.work) * 0.1;
}

fn run_frame(world: &mut World, lately: Lately) {
    let when = *world.resource::<Overlapping>();
    #[cfg(not(target_arch = "wasm32"))]
    let waited =
        world.get_resource::<bevy::render::renderer::HoldBack>().map_or(0.0, |h| h.waited.as_secs_f32());
    #[cfg(target_arch = "wasm32")]
    let waited = 0.0f32;
    let step = world.get_resource::<crate::view::StepTime>().map_or(0.0, |s| s.0);
    let mut overlap = world.resource_mut::<Overlap>();
    overlap.held_back += (waited.min(0.01) - overlap.held_back) * 0.05;
    let screen = overlap.choose_for_screen(lately.may, step);
    let better = overlap.choose(&lately);
    overlap.on = match when {
        Overlapping::Auto if cfg!(target_arch = "wasm32") => screen,
        Overlapping::Auto => better,
        Overlapping::Always => true,
        Overlapping::Never => false,
    };
    let (on, unfinished, quick) = (overlap.on, overlap.unfinished, overlap.quick);
    world.resource_mut::<HandOverLater>().0 = unfinished;
    crate::aside::stay_awake(quick || cfg!(target_arch = "wasm32"));
    let possible = world.contains_resource::<Schedules>()
        && world.resource::<Schedules>().contains(Beside)
        && world.contains_resource::<Drawing>()
        && world.resource::<Overlap>().started
        && !crate::aside::crowded()
        && crate::aside::possible();
    world.resource_mut::<Motion>().beside = on && possible;
    if !(on && possible) {
        playlibre_script::note_places(false);
        if unfinished {
            world.resource_scope(|world, order: Mut<MainScheduleOrder>| finish(world, &order.labels));
        }
        on_the_clock(world, false, |world| world.run_schedule(bevy::app::Main));
        world.resource_mut::<Overlap>().started = true;
        return;
    }
    world.resource_scope(|world, order: Mut<MainScheduleOrder>| {
        let labels = &order.labels;
        let place = |label: InternedScheduleLabel| labels.iter().position(|l| *l == label);
        let (Some(update), Some(post)) = (place(Update.intern()), place(PostUpdate.intern())) else { return };
        on_the_clock(world, true, |world| run_all(world, &labels[..update]));
        if unfinished {
            if run_and_hold(world, Update) {
                step_beside(world, |world| finish(world, labels));
                if exiting(world) {
                    // What looks after the game then couldn't get at it.
                    let _ = world.try_run_schedule(Last);
                }
                let _ = world.try_run_schedule(Update);
            } else {
                finish(world, labels);
            }
        } else {
            let _ = world.try_run_schedule(Update);
        }
        run_all(world, &labels[update + 1..post]);
        let held = run_and_hold(world, PostUpdate);
        if !held {
            run_all(world, &labels[post + 1..]);
            return;
        }
        let window = world
            .query_filtered::<(Entity, &Window), With<PrimaryWindow>>()
            .iter(world)
            .next()
            .map(|(id, w)| (id, w.physical_size()));
        let time = *world.resource::<Time>();
        let look = look_of(world);
        let mut overlap = world.resource_mut::<Overlap>();
        overlap.look = look;
        overlap.time = time;
        overlap.unfinished = true;
        overlap.window = window;
        world.resource_mut::<HandOverLater>().0 = true;
        // The app is gone before there is another frame.
        if exiting(world) {
            let after = labels.iter().position(|l| *l == PostUpdate.intern()).unwrap_or(0);
            run_all(world, &labels[after..]);
            world.resource_mut::<Overlap>().unfinished = false;
        }
    });
}

fn exiting(world: &World) -> bool {
    world.get_resource::<Messages<AppExit>>().is_some_and(|m| !m.is_empty())
}

fn run_all(world: &mut World, labels: &[InternedScheduleLabel]) {
    for &label in labels {
        let _ = world.try_run_schedule(label);
    }
}

/// Runs the schedule up to where it can stop. False if it went to its end.
fn run_and_hold(world: &mut World, label: impl ScheduleLabel) -> bool {
    *world.resource_mut::<Holding>() = Holding::On;
    let _ = world.try_run_schedule(label);
    std::mem::take(&mut *world.resource_mut::<Holding>()) == Holding::Held
}

/// Does what is left of the last frame and hands its picture over.
fn finish(world: &mut World, labels: &[InternedScheduleLabel]) {
    let after = labels.iter().position(|l| *l == PostUpdate.intern()).unwrap_or(0);
    let turned = turn(world);
    // The next frame's has begun already.
    let own = world.resource::<Overlap>().time;
    let time = std::mem::replace(world.resource_mut::<Time>().bypass_change_detection(), own);
    run_all(world, &labels[after..]);
    if turned {
        world.run_schedule(Turned);
    }
    let window = world.resource_mut::<Overlap>().window.take();
    // The cameras were set up for the size the window had then.
    let now = window.and_then(|(id, was)| set_size(world, id, was).map(|now| (id, now)));
    hand_over(world);
    if let Some((id, now)) = now {
        set_size(world, id, now);
    }
    *world.resource_mut::<Time>().bypass_change_detection() = time;
    world.resource_mut::<Overlap>().unfinished = false;
    world.resource_mut::<HandOverLater>().0 = false;
    world.run_schedule(HandedOver);
}

fn look_of(world: &World) -> Option<(Look, CameraRig)> {
    let motion = world.resource::<Motion>();
    let look = motion.look().filter(|_| motion.turns_late())?;
    let rig = *world.get::<CameraRig>(look.camera)?;
    // (What scripts hold in front of the eye would stay behind.)
    (!first_person(&rig)).then_some((look, rig))
}

/// Turns the camera of the picture being finished with what the mouse did
/// since, as far as there is room in what was found to be in view. What the
/// next frame goes on from stays as it is.
fn turn(world: &mut World) -> bool {
    let Some((look, was)) = world.resource_mut::<Overlap>().look.take() else { return false };
    let Some(now) = world.get::<CameraRig>(look.camera).copied() else { return false };
    let by = Vec2::new(crate::view::nearest_turn(was.yaw, now.yaw), now.pitch - was.pitch);
    if by == Vec2::ZERO || now.following != was.following {
        return false;
    }
    let Some(projection) = world.get::<Projection>(look.camera).cloned() else { return false };
    let back = |turn: Quat| turn * Vec3::Z * was.shown;
    let focus = look.translation - back(look.rotation);
    for share in [1.0, 0.75, 0.5, 0.25] {
        let turned = CameraRig { yaw: was.yaw + by.x * share, pitch: was.pitch + by.y * share, ..was };
        let rotation = turned.rotation();
        let place = GlobalTransform::from(
            Transform::from_translation(focus + back(rotation)).with_rotation(rotation),
        );
        let frustum = projection.compute_frustum(&place);
        let room = world.get_resource::<Seen>().and_then(|seen| seen.view(look.camera)?.room());
        if !room.is_some_and(|room| room.holds(&frustum, &place.affine())) {
            continue;
        }
        let Ok(mut camera) = world.get_entity_mut(look.camera) else { return false };
        camera.insert((place, frustum));
        return true;
    }
    false
}

/// Gives the window this size without anyone noticing. Returns the one it had,
/// if that was another.
fn set_size(world: &mut World, window: Entity, size: UVec2) -> Option<UVec2> {
    let mut window = world.get_mut::<Window>(window)?;
    let window = window.bypass_change_detection();
    let was = window.physical_size();
    if was == size {
        return None;
    }
    window.resolution.set_physical_resolution(size.x, size.y);
    Some(was)
}

/// Steps the game on its own thread while `work` is done here.
fn step_beside(world: &mut World, work: impl FnOnce(&mut World)) {
    let dt = world.resource::<Time>().delta_secs().min(0.1);
    playlibre_script::note_places(world.resource::<Motion>().turns_late());
    let input = world.get_resource::<PlayInput>().map(|i| i.0).unwrap_or_default();
    let Some(engine) = world.remove_non_send::<EngineState>() else { return work(world) };
    let mut away = crate::aside::start(engine, dt, input);
    work(world);
    let began = Instant::now();
    let back = away.take(None);
    world.resource_mut::<Overlap>().waited = began.elapsed().as_secs_f32();
    if let Some((engine, took)) = back {
        world.insert_non_send(engine);
        world.resource_mut::<crate::between::Stepped>().took = Some(took);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlaps_only_where_a_frame_would_miss_the_screen() {
        let mut overlap = Overlap { work: 0.006, ..Default::default() };
        assert!(!overlap.choose_for_screen(true, 0.004));
        assert!(overlap.choose_for_screen(true, 0.009));
        overlap.on = true;
        assert!(overlap.choose_for_screen(true, 0.005));
        assert!(!overlap.choose_for_screen(true, 0.003));
        assert!(!overlap.choose_for_screen(false, 0.009));
    }

    /// The share of frames overlapped where they take `plain` or `beside`.
    fn played(overlap: &mut Overlap, plain: f32, beside: f32, step: f32, synced: bool) -> f32 {
        let (mut took, mut on) = (plain, 0);
        for _ in 0..4000 {
            let since = if overlap.on { beside } else { plain };
            took += (since - took) * 0.1;
            overlap.on = overlap.choose(&Lately { took, since, step, may: true, synced });
            on += usize::from(overlap.on);
        }
        on as f32 / 4000.0
    }

    #[test]
    fn heavy_games_step_beside_the_picture_until_they_keep_up() {
        let mut overlap = Overlap::default();
        assert!(played(&mut overlap, 0.025, 0.017, 0.014, true) > 0.9);
        assert!(played(&mut overlap, 0.0167, 0.0167, 0.006, true) < 0.1);
        assert!(played(&mut overlap, 0.025, 0.0245, 0.006, true) < 0.2);
        let mut overlap = Overlap::default();
        assert!(played(&mut overlap, 0.012, 0.008, 0.007, false) > 0.9);
        assert_eq!(played(&mut overlap, 0.009, 0.007, 0.002, false), 0.0);
    }

    #[test]
    fn frames_that_wait_for_the_card_are_drawn_the_plain_way() {
        let mut overlap = Overlap { held_back: 0.01, ..Default::default() };
        assert_eq!(played(&mut overlap, 0.025, 0.017, 0.006, true), 0.0);
    }
}
