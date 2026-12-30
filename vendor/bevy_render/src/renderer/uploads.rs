use super::wgpu_wrapper;
use alloc::sync::Arc;
use bevy_ecs::resource::Resource;
use core::ops::Deref;
use std::sync::{Mutex, PoisonError};
use wgpu::{
    Buffer, BufferAddress, BufferDescriptor, BufferUsages, CommandBuffer, CommandEncoderDescriptor, Device,
    Queue, SubmissionIndex,
};

const BIGGEST: usize = 256 * 1024;
const ROOM: usize = 1024 * 1024;
const SMALLEST_STAGE: u64 = 64 * 1024;

#[derive(Default)]
struct Writes {
    to: Vec<(Buffer, BufferAddress, BufferAddress, BufferAddress)>,
    bytes: Vec<u8>,
    stage: Option<Buffer>,
}

struct Inner {
    queue: Queue,
    device: Device,
    batch: bool,
    writes: Mutex<Writes>,
}

wgpu_wrapper! {
    #[derive(Clone)]
    struct Shared(Arc<Inner>);
}

#[derive(Resource, Clone)]
pub struct RenderQueue(Shared);

impl RenderQueue {
    pub fn new(queue: Queue, device: Device, batch: bool) -> Self {
        Self(Shared::new(Arc::new(Inner { queue, device, batch, writes: Mutex::default() })))
    }

    pub fn finish_submitting(&self) {}

    pub fn waits(&self) -> bool {
        self.inner().batch
    }

    fn inner(&self) -> &Inner {
        &self.0
    }

    pub fn write_buffer(&self, buffer: &Buffer, offset: BufferAddress, data: &[u8]) {
        if data.is_empty() {
            return;
        }
        let inner = self.inner();
        let len = data.len() as BufferAddress;
        if !inner.batch
            || data.len() > BIGGEST
            || !len.is_multiple_of(4)
            || !offset.is_multiple_of(4)
            || offset + len > buffer.size()
            || !buffer.usage().contains(BufferUsages::COPY_DST)
        {
            self.write_kept();
            inner.queue.write_buffer(buffer, offset, data);
            return;
        }
        let mut writes = inner.writes.lock().unwrap_or_else(PoisonError::into_inner);
        if writes.bytes.len() + data.len() > ROOM {
            write_each(&inner.queue, &mut writes);
        }
        let at = writes.bytes.len() as BufferAddress;
        match writes.to.last_mut() {
            Some((to, start, from, size))
                if to == buffer && *start + *size == offset && *from + *size == at =>
            {
                *size += len;
            }
            _ => writes.to.push((buffer.clone(), offset, at, len)),
        }
        writes.bytes.extend_from_slice(data);
    }

    pub fn submit<I: IntoIterator<Item = CommandBuffer>>(&self, command_buffers: I) -> SubmissionIndex {
        let copies = self.copies();
        self.inner().queue.submit(copies.into_iter().chain(command_buffers))
    }

    fn copies(&self) -> Option<CommandBuffer> {
        let inner = self.inner();
        let mut writes = inner.writes.lock().unwrap_or_else(PoisonError::into_inner);
        if writes.to.is_empty() {
            return None;
        }
        let size = writes.bytes.len() as BufferAddress;
        if writes.stage.as_ref().is_none_or(|stage| stage.size() < size) {
            writes.stage = Some(inner.device.create_buffer(&BufferDescriptor {
                label: Some("uploads"),
                size: size.next_power_of_two().max(SMALLEST_STAGE),
                usage: BufferUsages::COPY_SRC | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }));
        }
        let Writes { to, bytes, stage } = &mut *writes;
        let stage = stage.as_ref()?;
        inner.queue.write_buffer(stage, 0, bytes);
        let mut encoder = inner.device.create_command_encoder(&CommandEncoderDescriptor::default());
        for (buffer, offset, at, len) in to.drain(..) {
            encoder.copy_buffer_to_buffer(stage, at, &buffer, offset, len);
        }
        bytes.clear();
        Some(encoder.finish())
    }

    fn write_kept(&self) {
        let inner = self.inner();
        let mut writes = inner.writes.lock().unwrap_or_else(PoisonError::into_inner);
        if !writes.to.is_empty() {
            write_each(&inner.queue, &mut writes);
        }
    }
}

fn write_each(queue: &Queue, writes: &mut Writes) {
    let Writes { to, bytes, .. } = writes;
    for (buffer, offset, at, len) in to.drain(..) {
        queue.write_buffer(&buffer, offset, &bytes[at as usize..(at + len) as usize]);
    }
    bytes.clear();
}

impl Deref for RenderQueue {
    type Target = Queue;

    fn deref(&self) -> &Queue {
        self.write_kept();
        &self.inner().queue
    }
}
