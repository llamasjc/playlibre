//! Finishes, submits and shows frames on a thread of their own.

use super::backlog::{Backlog, Drawn};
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
use wgpu::{Buffer, BufferAddress, Queue};

/// Says that frames are to be finished and submitted on another thread.
#[derive(Resource, Default)]
pub struct SubmitAside;

/// This queue is used to enqueue tasks for the GPU to execute asynchronously.
///
/// Using it waits for the frame that is being submitted: what is written
/// before a submit is seen by that frame. [`RenderQueue::write_buffer`]
/// doesn't wait: it keeps the data until that frame is submitted.
#[derive(Resource, Clone)]
pub struct RenderQueue {
    queue: Queue,
    going: Going,
    later: Arc<Later>,
    pub(super) backlog: Backlog,
}

#[derive(Default)]
struct Later {
    any: AtomicBool,
    writes: Mutex<Writes>,
}

#[derive(Default)]
struct Writes {
    to: Vec<(Buffer, BufferAddress, usize, usize)>,
    bytes: Vec<u8>,
}

impl RenderQueue {
    pub fn new(queue: Queue) -> Self {
        Self { queue, going: Going::default(), later: Arc::default(), backlog: Backlog::default() }
    }

    /// Waits until the last frame is submitted and shown.
    #[inline]
    pub fn finish_submitting(&self) {
        self.going.wait();
        self.write_kept();
    }

    /// Adds time spent waiting for the frames before.
    pub(crate) fn add_held(&self, waited: Duration) {
        self.going
            .0
            .held
            .fetch_add(waited.as_nanos() as u64, Ordering::Relaxed);
    }

    pub(super) fn take_held(&self) -> Duration {
        Duration::from_nanos(self.going.0.held.swap(0, Ordering::Relaxed))
    }

    /// Whether using the queue now would wait for the frame being submitted.
    #[inline]
    pub fn waits(&self) -> bool {
        self.going.0.busy.load(Ordering::Acquire)
    }

    /// Writes `data` to `buffer` at `offset`, as [`Queue::write_buffer`], but
    /// keeps it until the frame being submitted is done instead of waiting.
    pub fn write_buffer(&self, buffer: &Buffer, offset: BufferAddress, data: &[u8]) {
        if !self.waits() && !self.later.any.load(Ordering::Acquire) {
            self.queue.write_buffer(buffer, offset, data);
            return;
        }
        let mut writes = self.later.writes.lock().unwrap_or_else(PoisonError::into_inner);
        if self.waits() {
            let at = writes.bytes.len();
            writes.bytes.extend_from_slice(data);
            writes.to.push((buffer.clone(), offset, at, data.len()));
            self.later.any.store(true, Ordering::Release);
            return;
        }
        self.write(&mut writes);
        drop(writes);
        self.queue.write_buffer(buffer, offset, data);
    }

    #[inline]
    fn write_kept(&self) {
        if self.later.any.load(Ordering::Acquire) {
            let mut writes = self.later.writes.lock().unwrap_or_else(PoisonError::into_inner);
            self.write(&mut writes);
        }
    }

    fn write(&self, writes: &mut Writes) {
        let Writes { to, bytes } = writes;
        for (buffer, offset, at, len) in to.drain(..) {
            self.queue.write_buffer(&buffer, offset, &bytes[at..at + len]);
        }
        bytes.clear();
        self.later.any.store(false, Ordering::Release);
    }

    /// Submits `commands` and then shows `pictures`, on the other thread.
    pub(super) fn submit_aside(
        &self,
        commands: Vec<PendingCommandBuffer>,
        pictures: Vec<SurfaceTexture>,
        mut drawn: Drawn,
    ) {
        drawn.ready();
        self.going.wait();
        self.write_kept();
        let state = &self.going.0;
        let mut thread = state.thread.lock().unwrap_or_else(PoisonError::into_inner);
        let thread = thread.get_or_insert_with(start);
        state.busy.store(true, Ordering::Relaxed);
        let job = Job {
            commands,
            pictures,
            queue: self.queue.clone(),
            backlog: self.backlog.clone(),
            drawn,
            done: Done(self.going.clone()),
        };
        thread.send(job).expect("the submitting thread stopped");
    }
}

impl Deref for RenderQueue {
    type Target = Queue;

    #[inline]
    fn deref(&self) -> &Queue {
        self.going.wait();
        self.write_kept();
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
    held: AtomicU64,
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
        let waited = began.elapsed();
        state
            .held
            .fetch_add(waited.as_nanos() as u64, Ordering::Relaxed);
        super::add_screen_wait(shown_in.min(waited));
    }
}

struct Job {
    commands: Vec<PendingCommandBuffer>,
    pictures: Vec<SurfaceTexture>,
    queue: Queue,
    backlog: Backlog,
    drawn: Drawn,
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
                let Job { commands, pictures, queue, backlog, drawn, done } = job;
                let began = Instant::now();
                let commands = finish_sequential(commands);
                let finishing = began.elapsed();
                queue.submit(commands);
                backlog.submitted(drawn, finishing, &queue);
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
            let drawn = queue.backlog.draw(Duration::ZERO);
            queue.submit_aside(vec![PendingCommandBuffer::Buffer(encoder.finish())], Vec::new(), drawn);
            let _: &Queue = &queue;
            // This only waits for what was submitted already.
            device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            assert_eq!(shown.load(Ordering::Relaxed), frame);
        }
    }

    #[test]
    fn writes_while_submitting_are_kept_for_the_next_frame() {
        let (device, queue) = create_dummy_device();
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 16,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::UNIFORM,
            mapped_at_creation: false,
        });
        queue.going.0.busy.store(true, Ordering::Relaxed);
        queue.write_buffer(&buffer, 0, &[1; 8]);
        queue.write_buffer(&buffer, 8, &[2; 8]);
        assert_eq!(queue.later.writes.lock().unwrap().to.len(), 2);
        drop(Done(queue.going.clone()));
        queue.write_buffer(&buffer, 0, &[3; 4]);
        let writes = queue.later.writes.lock().unwrap();
        assert!(writes.to.is_empty() && writes.bytes.is_empty());
        assert!(!queue.later.any.load(Ordering::Relaxed));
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
