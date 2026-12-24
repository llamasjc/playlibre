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
//! are free, and where there are many of them: with VSync the picture would wait
//! for the screen's next turn after its input.

use bevy::app::MainScheduleOrder;
use bevy::ecs::schedule::{Holding, InternedScheduleLabel, ScheduleLabel, SingleThreadedExecutor};
use bevy::prelude::*;
use bevy::render::pipelined_rendering::{HandOverLater, RenderAppChannels, hand_over};
use bevy::render::renderer::HoldBack;
use bevy::time::{TimeReceiver, TimeUpdateStrategy};
use bevy::window::PrimaryWindow;
use web_time::Instant;

use crate::between::Choice;
use crate::seen::Beside;
use crate::view::{EngineState, PlayInput};

/// Frames that take less than this, in seconds, are drawn so, and until they
/// take more than that.
const QUICK: f32 = 0.004;
const SLOW: f32 = 0.006;
/// Not while frames are held back for the graphics card for longer than this
/// on average, in seconds. The next one's input would have been read before.
const HELD_BACK: f32 = 0.000_1;
/// How much sooner frames have to come. With other threads in the way there is
/// little gain, and input takes some tenths of a millisecond longer to show.
const WORTH: f32 = 0.1;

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
    on: bool,
    held_back: f32,
    choice: Choice,
    /// A whole [`bevy::app::Main`] ran, which is also what starts the app up.
    started: bool,
    /// How big the window was when it stopped.
    window: Option<(Entity, UVec2)>,
    /// The time of its picture, which the clouds and such are drawn by.
    time: Time,
    clock: Clock,
}

impl Default for Overlap {
    fn default() -> Self {
        Self {
            unfinished: false,
            quick: false,
            on: false,
            held_back: 0.0,
            choice: Choice::new(WORTH),
            started: false,
            window: None,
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
        .add_schedule(after);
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

/// Runs the whole of [`bevy::app::Main`], or as much of it as should be done
/// now. `took` is how long frames take lately, `since` how long the last one
/// did, and `may` whether nothing speaks against it in this frame.
pub(crate) fn run(world: &mut World, took: f32, since: f32, may: bool) {
    let when = *world.resource::<Overlapping>();
    let waited = world.get_resource::<HoldBack>().map_or(0.0, |h| h.waited.as_secs_f32());
    let mut overlap = world.resource_mut::<Overlap>();
    overlap.held_back += (waited.min(0.01) - overlap.held_back) * 0.05;
    let quick = took < if overlap.quick { SLOW } else { QUICK };
    overlap.quick = quick && may && overlap.held_back < HELD_BACK;
    if overlap.quick && since < 0.1 {
        overlap.choice.note(since, 1);
    }
    overlap.on = match when {
        Overlapping::Auto => overlap.quick && overlap.choice.on,
        Overlapping::Always => true,
        Overlapping::Never => false,
    };
    let (on, unfinished) = (overlap.on, overlap.unfinished);
    world.resource_mut::<HandOverLater>().0 = unfinished;
    let possible = world.contains_resource::<Schedules>()
        && world.resource::<Schedules>().contains(Beside)
        && world.contains_resource::<RenderAppChannels>()
        && world.resource::<Overlap>().started
        && !crate::aside::crowded()
        && crate::aside::possible();
    if !(on && possible) {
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
        let mut overlap = world.resource_mut::<Overlap>();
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
    // The next frame's has begun already.
    let own = world.resource::<Overlap>().time;
    let time = std::mem::replace(world.resource_mut::<Time>().bypass_change_detection(), own);
    run_all(world, &labels[after..]);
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
    let input = world.get_resource::<PlayInput>().map(|i| i.0).unwrap_or_default();
    let Some(engine) = world.remove_non_send::<EngineState>() else { return work(world) };
    let mut away = crate::aside::start(engine, dt, input);
    work(world);
    let back = away.take(None);
    if let Some((engine, took)) = back {
        world.insert_non_send(engine);
        world.resource_mut::<crate::between::Stepped>().took = Some(took);
    }
}
