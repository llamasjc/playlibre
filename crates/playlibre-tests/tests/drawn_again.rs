//! A frame that shows the same things as the last one draws its lists again. It
//! has to look as if everything had been looked for anew.

use std::time::Duration;

use bevy::prelude::*;
use bevy::render::render_asset::RenderAssets;
use bevy::render::render_resource::*;
use bevy::render::renderer::{RenderDevice, RenderQueue};
use bevy::render::texture::GpuImage;
use bevy::render::view::screenshot::Screenshot;
use bevy::render::{RenderApp, SameScene};
use bevy::time::TimeUpdateStrategy;
use playlibre_engine::again::DrawInFull;
use playlibre_engine::between::HoldGame;
use playlibre_engine::view::{CameraMode, CameraRig, EngineState};
use playlibre_instance::{ClassKind, Color3, Property, PropertyValue, Vec3 as V3};
use playlibre_tests::view;

const SIZE: UVec2 = UVec2::new(640, 360);

fn picture(app: &App) -> Vec<u8> {
    let render = app.sub_app(RenderApp).world();
    let (device, queue) = (render.resource::<RenderDevice>(), render.resource::<RenderQueue>());
    let target = &app.world().resource::<view::Target>().0;
    let image = render.resource::<RenderAssets<GpuImage>>().get(target).unwrap();
    let row = SIZE.x * 4;
    assert_eq!(row % 256, 0);
    let buffer = device.create_buffer(&BufferDescriptor {
        label: None,
        size: u64::from(row * SIZE.y),
        usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        image.texture.as_image_copy(),
        TexelCopyBufferInfo {
            buffer: &buffer,
            layout: TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: None },
        },
        Extent3d { width: SIZE.x, height: SIZE.y, depth_or_array_layers: 1 },
    );
    queue.submit([encoder.finish()]);
    let slice = buffer.slice(..);
    slice.map_async(MapMode::Read, |r| r.unwrap());
    device.poll(PollType::wait_indefinitely()).unwrap();
    slice.get_mapped_range().unwrap().to_vec()
}

/// How many pixels can be told apart.
fn differ(a: &[u8], b: &[u8]) -> usize {
    let far = |(a, b): (&[u8], &[u8])| a.iter().zip(b).any(|(a, b)| a.abs_diff(*b) > 3);
    a.chunks(4).zip(b.chunks(4)).filter(|pixels| far(*pixels)).count()
}

fn save(name: &str, data: &[u8]) {
    if let Ok(out) = std::env::var("SHOTS") {
        std::fs::write(format!("{out}/{name}.rgba"), data).unwrap();
    }
}

fn factory() -> App {
    let level = std::env::var("LEVEL").ok().and_then(|l| l.parse().ok()).unwrap_or(10);
    let (tree, riders) = view::factory();
    let mut app = view::app_in_order(tree, riders, SIZE, level);
    // (Pictures and shaders are made ready on other threads.)
    for frame in 0..260 {
        app.update();
        std::thread::sleep(Duration::from_millis(if frame < 200 { 30 } else { 0 }));
    }
    app
}

/// Draws a frame without a step. Whether it drew the last lists again.
fn draw(app: &mut App, full: bool) -> bool {
    let render = app.sub_app_mut(RenderApp).world_mut();
    if full {
        render.insert_resource(DrawInFull);
    } else {
        render.remove_resource::<DrawInFull>();
    }
    app.update();
    drew_again(app)
}

fn drew_again(app: &App) -> bool {
    app.sub_app(RenderApp).world().resource::<SameScene>().0
}

#[test]
#[ignore = "draws with the machine's graphics; run by hand"]
fn between_steps() {
    let mut app = factory();
    let mut again_in = 0;
    for round in 0..6 {
        app.world_mut().remove_resource::<HoldGame>();
        for _ in 0..12 {
            app.update();
        }
        let before = picture(&app);
        app.insert_resource(HoldGame);
        let world = app.world_mut();
        for mut at in world.query_filtered::<&mut Transform, With<CameraRig>>().iter_mut(world) {
            at.rotate_y(0.02 * (round as f32 + 1.0));
            at.translation.y += 0.3;
        }
        let mut parts = world.query_filtered::<&mut Transform, (With<Mesh3d>, Without<CameraRig>)>();
        for (n, mut at) in parts.iter_mut(world).enumerate() {
            if n % 7 == round {
                at.translation.y += 0.5;
            }
        }
        // (Not when the see-through parts have another order from there.)
        again_in += usize::from(draw(&mut app, false));
        let again = picture(&app);
        assert!(!draw(&mut app, true));
        let full = picture(&app);
        draw(&mut app, false);
        for (name, data) in [("before", &before), ("again", &again), ("full", &full)] {
            save(&format!("{round}-{name}"), data);
        }
        let (moved, wrong) = (differ(&before, &full), differ(&again, &full));
        eprintln!("{moved} pixels moved, {wrong} are wrong");
        assert!(moved > 10_000 && wrong < 20);
    }
    eprintln!("{again_in} of 6 frames drew the last lists again");
    assert!(again_in > 2);
}

/// The game goes on in these, and the camera turns.
#[test]
#[ignore = "draws with the machine's graphics; run by hand"]
fn after_steps() {
    let mut app = factory();
    app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_micros(500)));
    let mut before = picture(&app);
    let mut again_in = 0;
    for frame in 0..400 {
        let world = app.world_mut();
        for mut rig in world.query::<&mut CameraRig>().iter_mut(world) {
            rig.yaw += 0.001;
        }
        app.update();
        if !drew_again(&app) {
            continue;
        }
        again_in += 1;
        if again_in % 25 != 1 {
            continue;
        }
        let again = picture(&app);
        app.insert_resource(HoldGame);
        assert!(!draw(&mut app, true));
        let full = picture(&app);
        draw(&mut app, false);
        app.world_mut().remove_resource::<HoldGame>();
        for (name, data) in [("before", &before), ("again", &again), ("full", &full)] {
            save(&format!("step{frame}-{name}"), data);
        }
        let (moved, wrong) = (differ(&before, &full), differ(&again, &full));
        eprintln!("frame {frame}: {moved} pixels moved, {wrong} are wrong");
        // (A shadow map that is kept for some frames may just have been drawn
        // anew, which moves some edges of shadows. It does so in full frames.)
        assert!(wrong < 200);
        before = full;
    }
    eprintln!("{again_in} of 400 frames drew the last lists again");
    assert!(again_in > 100);
}

/// Two panes, of which the other one is in front once the camera has turned.
#[test]
#[ignore = "draws with the machine's graphics; run by hand"]
fn panes_stay_in_order() {
    let mut tree = playlibre_tests::baseplate();
    let workspace = tree.workspace();
    for (x, z, color) in [(-4.0, -14.0, Color3::new(1.0, 0.1, 0.1)), (4.0, -15.0, Color3::new(0.1, 0.1, 1.0))]
    {
        let pane = tree.create(ClassKind::Part, "Part").unwrap();
        for (property, value) in [
            (Property::Position, PropertyValue::Vec3(V3::new(x, 8.0, z))),
            (Property::Size, PropertyValue::Vec3(V3::new(16.0, 6.0, 0.4))),
            (Property::Anchored, PropertyValue::Bool(true)),
            (Property::Color, PropertyValue::Color3(color)),
            (Property::Transparency, PropertyValue::Number(0.4)),
        ] {
            tree.set(pane, property, value).unwrap();
        }
        tree.set_parent(pane, Some(workspace)).unwrap();
    }
    let mut app = view::app_in_order(tree, view::Riders::default(), SIZE, 10);
    let turn = |app: &mut App, yaw: f32| {
        let world = app.world_mut();
        for (mut at, mut rig) in world.query::<(&mut Transform, &mut CameraRig)>().iter_mut(world) {
            (rig.mode, rig.yaw, rig.pitch) = (CameraMode::Fly, yaw, 0.0);
            *at = Transform::from_xyz(0.0, 8.0, 6.0);
        }
    };
    for frame in 0..160 {
        turn(&mut app, -0.3);
        app.update();
        std::thread::sleep(Duration::from_millis(if frame < 100 { 20 } else { 0 }));
    }
    app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_micros(500)));
    let (mut again_in, mut most) = (0, 0);
    for frame in 0..60 {
        turn(&mut app, -0.3 + frame as f32 * 0.01);
        app.update();
        if !drew_again(&app) {
            continue;
        }
        again_in += 1;
        let again = picture(&app);
        app.insert_resource(HoldGame);
        assert!(!draw(&mut app, true));
        let full = picture(&app);
        draw(&mut app, false);
        app.world_mut().remove_resource::<HoldGame>();
        most = most.max(differ(&again, &full));
        if frame % 20 == 0 {
            save(&format!("panes{frame}"), &again);
        }
    }
    eprintln!("{again_in} of 60 frames drew the last lists again, at most {most} pixels are wrong");
    assert!(again_in > 20 && most < 200);
}

/// Shadow maps are drawn anew now and then, also while nothing moves.
#[test]
#[ignore = "draws with the machine's graphics; run by hand"]
fn shadows_stay() {
    let mut tree = playlibre_tests::baseplate();
    let workspace = tree.workspace();
    let block = tree.create(ClassKind::Part, "Part").unwrap();
    for (property, value) in [
        (Property::Position, PropertyValue::Vec3(V3::new(0.0, 6.0, -14.0))),
        (Property::Size, PropertyValue::Vec3(V3::new(4.0, 4.0, 4.0))),
        (Property::Anchored, PropertyValue::Bool(true)),
    ] {
        tree.set(block, property, value).unwrap();
    }
    tree.set_parent(block, Some(workspace)).unwrap();
    let mut app = view::app_in_order(tree, view::Riders::default(), SIZE, 10);
    app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(16)));
    let look = |app: &mut App| {
        let world = app.world_mut();
        for (mut at, mut rig) in world.query::<(&mut Transform, &mut CameraRig)>().iter_mut(world) {
            (rig.mode, rig.yaw, rig.pitch) = (CameraMode::Fly, 0.0, -0.4);
            *at = Transform::from_xyz(0.0, 12.0, 6.0);
        }
    };
    for frame in 0..160 {
        look(&mut app);
        let at = V3::new(frame.min(140) as f32 * 0.02, 6.0, -14.0);
        let engine = app.world().non_send::<EngineState>();
        engine.tree.borrow_mut().set(block, Property::Position, PropertyValue::Vec3(at)).unwrap();
        app.update();
        std::thread::sleep(Duration::from_millis(if frame < 100 { 20 } else { 0 }));
    }
    let mut pictures = Vec::new();
    for _ in 0..400 {
        look(&mut app);
        app.update();
        if drew_again(&app) {
            pictures.push(picture(&app));
        }
    }
    app.insert_resource(HoldGame);
    assert!(!draw(&mut app, true));
    let full = picture(&app);
    save("shadows-full", &full);
    save("shadows-again", pictures.last().unwrap());
    // (Only round the block's shadow: the clouds and the character move.)
    let rows = |picture: &[u8]| -> Vec<u8> {
        let row = SIZE.x as usize * 4;
        (155..185).flat_map(|y| picture[y * row + 340 * 4..][..70 * 4].to_vec()).collect()
    };
    let wrong = pictures.iter().map(|again| differ(&rows(again), &rows(&full))).max();
    eprintln!("{} frames drew the last lists again, at most {wrong:?} pixels are wrong", pictures.len());
    assert!(pictures.len() > 200 && wrong < Some(60));
}

/// Also the first one, which brings a kind of entity there was none of.
#[test]
#[ignore = "draws with the machine's graphics; run by hand"]
fn screenshots_are_taken_at_once() {
    let mut app = view::app_in_order(playlibre_tests::baseplate(), view::Riders::default(), SIZE, 10);
    for _ in 0..160 {
        app.update();
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(drew_again(&app));
    let target = app.world().resource::<view::Target>().0.clone();
    app.world_mut().spawn(Screenshot::image(target));
    app.update();
    assert!(!drew_again(&app));
}
