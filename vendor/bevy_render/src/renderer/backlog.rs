//! Keeps frames from piling up on a slow graphics card, where each one
//! waiting makes the game answer that much later.

use bevy_ecs::{resource::Resource, world::World};
use core::{
    sync::atomic::{AtomicU64, Ordering::Relaxed},
    time::Duration,
};
use std::{
    sync::{Arc, Mutex, PoisonError},
    time::Instant,
};
use wgpu::{PollType, Queue};

use super::{RenderDevice, RenderQueue};

/// How long to wait for the card at most.
const MOST: Duration = Duration::from_millis(200);
const NAP: Duration = Duration::from_micros(100);
/// Frames ready within the first share of the time the card takes for one
/// needn't wait in line, until they take longer than the second.
const EARLY: f32 = 0.6;
const LATE: f32 = 0.8;
/// How much of the longest time to get a frame ready is kept each frame.
const KEPT: f32 = 0.97;

/// In the main world, holds the next frame back until the card is nearly
/// done with those before.
#[derive(Resource, Default)]
pub struct HoldBack {
    began: Option<Instant>,
    /// How long the main world took over the frame.
    took: Option<Duration>,
    in_line: bool,
    /// How long the last frame was held back.
    pub waited: Duration,
}

#[derive(Clone, Default)]
pub(super) struct Backlog(Arc<State>);

#[derive(Default)]
struct State {
    submitted: AtomicU64,
    done: AtomicU64,
    times: Mutex<Times>,
}

#[derive(Default)]
struct Times {
    /// How long the main world took over the frame being drawn, and when it
    /// was handed over.
    handed: Option<(Duration, Instant)>,
    done: Option<(u64, Instant)>,
    /// Seconds a frame takes until it is submitted, and between two frames
    /// the card is done with.
    ready: f32,
    card: f32,
}

/// A frame about to be submitted.
pub(super) struct Drawn {
    handed: Option<(Duration, Instant)>,
    number: u64,
    held: Duration,
    ready: Option<Duration>,
}

impl Drawn {
    /// Leaves waiting for the frame before to be submitted out of its time.
    pub fn ready(&mut self) {
        self.ready = self
            .handed
            .map(|(took, at)| took + at.elapsed().saturating_sub(self.held));
    }
}

impl Backlog {
    /// `held` is how long drawing it waited for the frames before.
    pub fn draw(&self, held: Duration) -> Drawn {
        Drawn {
            handed: self.times().handed.take(),
            number: self.0.submitted.fetch_add(1, Relaxed) + 1,
            held,
            ready: None,
        }
    }

    /// Call right after submitting it, which took `finishing` once ready.
    pub fn submitted(&self, mut frame: Drawn, finishing: Duration, queue: &Queue) {
        if frame.ready.is_none() {
            frame.ready();
        }
        if let Some(ready) = frame.ready {
            let mut times = self.times();
            times.ready = (ready + finishing).as_secs_f32().max(times.ready * KEPT);
        }
        let backlog = self.clone();
        queue.on_submitted_work_done(move || backlog.finished(frame.number));
    }

    fn finished(&self, number: u64) {
        let now = Instant::now();
        let mut times = self.times();
        if let Some((last, at)) = times.done.replace((number, now))
            && number > last
        {
            let each = (now - at).as_secs_f32().min(0.5) / (number - last) as f32;
            times.card += (each - times.card) * 0.1;
        }
        self.0.done.fetch_max(number, Relaxed);
    }

    fn times(&self) -> std::sync::MutexGuard<'_, Times> {
        self.0.times.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn done(&self, number: u64) -> bool {
        self.0.done.load(Relaxed) >= number
    }
}

impl HoldBack {
    /// Call when the main world is done with a frame.
    pub(crate) fn main_done(world: &mut World) {
        if let Some(mut hold) = world.get_resource_mut::<Self>() {
            hold.took = hold.began.map(|began| began.elapsed());
        }
    }

    /// Call before handing it over; gives how many frames were submitted.
    pub(crate) fn hand_over(world: &mut World) -> u64 {
        let Some(mut hold) = world.get_resource_mut::<Self>() else {
            return 0;
        };
        let handed = hold.took.take().map(|took| (took, Instant::now()));
        let queue = world.resource::<RenderQueue>();
        queue.take_held();
        let backlog = &queue.backlog;
        backlog.times().handed = handed;
        backlog.0.submitted.load(Relaxed)
    }

    /// Waits until the card is done with the frames before the last one
    /// handed over, `before` of which were submitted by then.
    pub(crate) fn wait(world: &mut World, before: u64) {
        let Some(mut hold) = world.remove_resource::<Self>() else {
            return;
        };
        let backlog = world.resource::<RenderQueue>().backlog.clone();
        {
            let times = backlog.times();
            let share = if hold.in_line { EARLY } else { LATE };
            hold.in_line = times.ready > times.card * share;
        }
        let number = before.saturating_sub(u64::from(hold.in_line));
        hold.waited = Duration::ZERO;
        if !backlog.done(number) {
            let device = world.resource::<RenderDevice>();
            let asked = Instant::now();
            // (Waiting inside a poll would keep others from the device.)
            while device.poll(PollType::Poll).is_ok()
                && !backlog.done(number)
                && asked.elapsed() < MOST
            {
                std::thread::sleep(NAP);
            }
            hold.waited = asked.elapsed();
        }
        hold.began = Some(Instant::now());
        world.insert_resource(hold);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_utils::create_dummy_device;

    fn draw(queue: &RenderQueue, took: Duration) {
        queue.backlog.times().handed = Some((took, Instant::now()));
        let drawn = queue.backlog.draw(queue.take_held());
        queue.submit([]);
        queue.backlog.submitted(drawn, Duration::ZERO, queue);
    }

    #[test]
    fn frames_wait_in_line_only_when_slow_to_get_ready() {
        let (device, queue) = create_dummy_device();
        let mut world = World::new();
        world.insert_resource(device);
        world.insert_resource(queue.clone());
        world.init_resource::<HoldBack>();
        for (took, in_line) in [(1, false), (90, true), (1, false)] {
            for _ in 0..200 {
                draw(&queue, Duration::from_millis(took));
                queue.backlog.times().card = 0.1;
                HoldBack::main_done(&mut world);
                let before = HoldBack::hand_over(&mut world);
                HoldBack::wait(&mut world, before);
            }
            assert_eq!(world.resource::<HoldBack>().in_line, in_line, "{took}");
            assert!(queue.backlog.done(200));
        }
    }

    #[test]
    fn waiting_for_the_frames_before_is_not_work() {
        let mut drawn = Drawn {
            number: 1,
            handed: Some((Duration::from_millis(2), Instant::now())),
            held: Duration::from_secs(1),
            ready: None,
        };
        drawn.ready();
        assert_eq!(drawn.ready, Some(Duration::from_millis(2)));
    }
}
