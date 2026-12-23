//! Finishes, submits and shows frames on a thread of their own.

use super::render_context::{PendingCommandBuffer, finish_sequential};
use crate::render_resource::SurfaceTexture;
use bevy_ecs::resource::Resource;
use core::{
    ops::Deref,
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
    time::Duration,
};
use std::{
    sync::{
        Arc, Condvar, Mutex, PoisonError,
        mpsc::{Sender, channel},
    },
    time::Instant,
};
use wgpu::Queue;

/// Says that frames are to be finished and submitted on another thread.
#[derive(Resource, Default)]
pub struct SubmitAside;

/// This queue is used to enqueue tasks for the GPU to execute asynchronously.
///
/// Using it waits for the frame that is being submitted: what is written
/// before a submit is seen by that frame.
#[derive(Resource, Clone)]
pub struct RenderQueue {
    queue: Queue,
    going: Going,
}

impl RenderQueue {
    pub fn new(queue: Queue) -> Self {
        Self { queue, going: Going::default() }
    }

    /// Waits until the last frame is submitted and shown.
    #[inline]
    pub fn finish_submitting(&self) {
        self.going.wait();
    }

    /// Submits `commands` and then shows `pictures`, on the other thread.
    pub(super) fn submit_aside(&self, commands: Vec<PendingCommandBuffer>, pictures: Vec<SurfaceTexture>) {
        self.going.wait();
        let state = &self.going.0;
        let mut thread = state.thread.lock().unwrap_or_else(PoisonError::into_inner);
        let thread = thread.get_or_insert_with(start);
        state.busy.store(true, Ordering::Relaxed);
        let job = Job { commands, pictures, queue: self.queue.clone(), done: Done(self.going.clone()) };
        thread.send(job).expect("the submitting thread stopped");
    }
}

impl Deref for RenderQueue {
    type Target = Queue;

    #[inline]
    fn deref(&self) -> &Queue {
        self.going.wait();
        &self.queue
    }
}

#[derive(Default)]
struct State {
    thread: Mutex<Option<Sender<Job>>>,
    busy: AtomicBool,
    lock: Mutex<()>,
    over: Condvar,
    /// How long showing the last frame took, not counted as waiting yet.
    shown_in: AtomicU64,
}

/// Whether a frame is being submitted.
#[derive(Clone, Default)]
struct Going(Arc<State>);

/// Waking up again takes about as long as this many looks.
const LOOKS: u32 = 1000;

impl Going {
    #[inline]
    fn wait(&self) {
        if self.0.busy.load(Ordering::Acquire) {
            self.wait_for_it();
        }
    }

    #[cold]
    fn wait_for_it(&self) {
        let began = Instant::now();
        let state = &*self.0;
        let mut looks = 0;
        while state.busy.load(Ordering::Acquire) && looks < LOOKS {
            core::hint::spin_loop();
            looks += 1;
        }
        if state.busy.load(Ordering::Acquire) {
            let mut lock = state.lock.lock().unwrap_or_else(PoisonError::into_inner);
            while state.busy.load(Ordering::Acquire) {
                lock = state.over.wait(lock).unwrap_or_else(PoisonError::into_inner);
            }
        }
        let shown_in = Duration::from_nanos(state.shown_in.swap(0, Ordering::Relaxed));
        super::add_screen_wait(shown_in.min(began.elapsed()));
    }
}

struct Job {
    commands: Vec<PendingCommandBuffer>,
    pictures: Vec<SurfaceTexture>,
    queue: Queue,
    done: Done,
}

/// Lets the others go on when dropped, also when something panicked.
struct Done(Going);

impl Drop for Done {
    fn drop(&mut self) {
        let state = &*self.0.0;
        let _lock = state.lock.lock().unwrap_or_else(PoisonError::into_inner);
        state.busy.store(false, Ordering::Release);
        state.over.notify_all();
    }
}

fn start() -> Sender<Job> {
    let (sender, jobs) = channel::<Job>();
    std::thread::Builder::new()
        .name("Submit thread".into())
        .spawn(move || {
            while let Ok(job) = jobs.recv() {
                let Job { commands, pictures, queue, done } = job;
                queue.submit(finish_sequential(commands));
                let asked = Instant::now();
                for picture in pictures {
                    queue.present(picture.into_inner());
                }
                let took = asked.elapsed().as_nanos() as u64;
                done.0.0.shown_in.store(took, Ordering::Relaxed);
            }
        })
        .expect("Failed to create the submitting thread");
    sender
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_utils::create_dummy_device;

    #[test]
    fn using_the_queue_waits_for_the_frame() {
        let (device, queue) = create_dummy_device();
        let shown = Arc::new(AtomicU64::new(0));
        for frame in 1..=200 {
            let encoder = device.create_command_encoder(&Default::default());
            let seen = shown.clone();
            encoder.on_submitted_work_done(move || {
                seen.fetch_add(1, Ordering::Relaxed);
            });
            queue.submit_aside(vec![PendingCommandBuffer::Buffer(encoder.finish())], Vec::new());
            let _: &Queue = &queue;
            // This only waits for what was submitted already.
            device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            assert_eq!(shown.load(Ordering::Relaxed), frame);
        }
    }

    #[test]
    fn a_panic_does_not_leave_the_others_waiting() {
        let (_, queue) = create_dummy_device();
        let going = queue.going.clone();
        going.0.busy.store(true, Ordering::Relaxed);
        let _ = std::panic::catch_unwind(core::panic::AssertUnwindSafe(|| {
            let _done = Done(going);
            panic!("on purpose");
        }));
        queue.finish_submitting();
    }
}
