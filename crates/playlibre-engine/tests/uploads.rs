//! What is written to buffers on the graphics card arrives whole and in order.
#![cfg(feature = "view")]

use bevy::prelude::*;
use bevy::render::RenderApp;
use bevy::render::render_resource::{Buffer, BufferDescriptor, BufferUsages, MapMode, PollType};
use bevy::render::renderer::{RenderDevice, RenderQueue};
use bevy::window::ExitCondition;

const SIZE: usize = 300_000;

fn renderer() -> (RenderDevice, RenderQueue) {
    let mut app = App::new();
    app.add_plugins(
        DefaultPlugins
            .build()
            .disable::<bevy::winit::WinitPlugin>()
            .disable::<bevy::audio::AudioPlugin>()
            .disable::<bevy::log::LogPlugin>()
            .set(WindowPlugin { primary_window: None, exit_condition: ExitCondition::DontExit, ..default() }),
    );
    app.finish();
    let world = app.sub_app(RenderApp).world();
    (world.resource::<RenderDevice>().clone(), world.resource::<RenderQueue>().clone())
}

fn read(device: &RenderDevice, queue: &RenderQueue, buffer: &Buffer) -> Vec<u8> {
    let copy = device.create_buffer(&BufferDescriptor {
        label: None,
        size: SIZE as u64,
        usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&default());
    encoder.copy_buffer_to_buffer(buffer, 0, &copy, 0, SIZE as u64);
    queue.submit([encoder.finish()]);
    copy.slice(..).map_async(MapMode::Read, |done| done.unwrap());
    device.poll(PollType::wait_indefinitely()).unwrap();
    copy.slice(..).get_mapped_range().unwrap().to_vec()
}

#[test]
fn writes_arrive_whole_and_in_order() {
    let (device, queue) = renderer();
    let buffer = device.create_buffer(&BufferDescriptor {
        label: None,
        size: SIZE as u64,
        usage: BufferUsages::COPY_DST | BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    let mut wanted = vec![0; SIZE];
    let mut seed = 1u32;
    let mut random = |below: usize| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 8) as usize % below
    };
    for frame in 0..60 {
        for _ in 0..random(80) {
            let most = [16, 600, 20_000, 100_000][random(4)];
            let len = (random(most) + 1).next_multiple_of(4);
            let at = random((SIZE - len) / 4) * 4;
            let data: Vec<u8> = (0..len).map(|_| random(256) as u8).collect();
            queue.write_buffer(&buffer, at as u64, &data);
            wanted[at..at + len].copy_from_slice(&data);
        }
        if frame % 3 == 0 {
            assert!(read(&device, &queue, &buffer) == wanted, "frame {frame}");
        } else {
            queue.submit([]);
        }
    }
}
