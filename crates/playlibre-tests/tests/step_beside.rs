//! The game can step while the main thread finishes the picture of the step
//! before. Each picture has to get the very same things as in the other order.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bevy::input::mouse::MouseMotion;
use bevy::math::Affine3A;
use bevy::pbr::PreviousGlobalTransform;
use bevy::prelude::*;
use bevy::render::render_asset::RenderAssets;
use bevy::render::render_resource::*;
use bevy::render::renderer::{RenderDevice, RenderQueue};
use bevy::render::texture::GpuImage;
use bevy::render::{Extract, ExtractSchedule, Render, RenderApp, RenderSystems};
use playlibre_engine::again::DrawInFull;
use playlibre_engine::overlap::Overlapping;
use playlibre_engine::view::{CameraRig, EngineSet, EngineState};
use playlibre_instance::{ClassKind, InstanceTree, Property, PropertyValue, Vec3 as V3};
use playlibre_tests::view;

const FRAMES: usize = 90;

/// What one picture is drawn from.
#[derive(Clone, Debug, PartialEq)]
struct Picture {
    step: f64,
    /// What moving shaders, such as the clouds', go by.
    time: Duration,
    camera: Affine3A,
    camera_before: Mat4,
    /// Where the parts are, and where they were in the picture before.
    parts: Vec<(Affine3A, Option<Affine3A>)>,
}

#[derive(Resource, Clone, Default)]
struct Pictures(Arc<Mutex<Vec<Picture>>>);

/// Which step the game's script counted last.
#[derive(Resource, Default)]
struct Said(f64);

type Moving = (&'static GlobalTransform, Option<&'static PreviousGlobalTransform>);
type Eye = (&'static GlobalTransform, &'static bevy::core_pipeline::prepass::PreviousViewData);

fn note(
    pictures: Res<Pictures>,
    said: Extract<Res<Said>>,
    time: Extract<Res<Time>>,
    eyes: Extract<Query<Eye, With<CameraRig>>>,
    parts: Extract<Query<Moving, With<Mesh3d>>>,
) {
    let Some((camera, before)) = eyes.iter().next() else { return };
    let mut parts: Vec<_> = parts.iter().map(|(at, was)| (at.affine(), was.map(|was| was.0))).collect();
    parts.sort_by(|a, b| a.0.translation.x.total_cmp(&b.0.translation.x));
    pictures.0.lock().unwrap().push(Picture {
        step: said.0,
        time: time.elapsed(),
        camera: camera.affine(),
        camera_before: before.view_from_world,
        parts,
    });
}

fn hear(engine: NonSend<EngineState>, mut said: ResMut<Said>) {
    let tree = engine.tree.borrow();
    let workspace = tree.workspace();
    if let Ok(Some(PropertyValue::Number(n))) = tree.get_attribute(workspace, "Step") {
        said.0 = n;
    }
}

/// Turns the camera a little in every frame, as a mouse would.
fn turn(mut rigs: Query<&mut CameraRig>) {
    for mut rig in &mut rigs {
        rig.yaw += 0.01;
    }
}

/// Some parts that a script moves, each at its own speed.
fn place() -> InstanceTree {
    let mut tree = playlibre_tests::baseplate();
    let workspace = tree.workspace();
    for n in 0..5 {
        let part = tree.create(ClassKind::Part, format!("Part{n}")).unwrap();
        tree.set(part, Property::Anchored, PropertyValue::Bool(true)).unwrap();
        tree.set(part, Property::Position, PropertyValue::Vec3(V3::new(n as f32 * 20.0, 10.0, 0.0))).unwrap();
        tree.set_parent(part, Some(workspace)).unwrap();
    }
    let script = tree.create(ClassKind::Script, "Mover").unwrap();
    let code = r#"
        local n = 0
        game:GetService("RunService").Heartbeat:Connect(function(dt)
            n += 1
            workspace:SetAttribute("Step", n)
            for i = 0, 3 do
                local part = workspace["Part" .. i]
                part.CFrame += Vector3.new(0, dt * (i + 1), 0)
            end
        end)
    "#;
    tree.set(script, Property::Source, PropertyValue::String(code.into())).unwrap();
    tree.set_parent(script, tree.service(ClassKind::ServerScriptService)).unwrap();
    tree
}

/// The pictures of a run in which `order` says how each frame goes.
fn run(order: impl Fn(usize) -> Overlapping) -> Option<Vec<Picture>> {
    let pictures = Pictures::default();
    let mut app = view::app_beside(place(), UVec2::new(64, 64), 1, &|app| {
        app.init_resource::<Said>()
            .add_systems(PreUpdate, turn)
            .add_systems(Update, hear.after(EngineSet::Sync))
            .sub_app_mut(RenderApp)
            .insert_resource(pictures.clone())
            .add_systems(ExtractSchedule, note);
    })?;
    for frame in 0..FRAMES {
        app.insert_resource(order(frame));
        app.update();
    }
    let all = std::mem::take(&mut *pictures.0.lock().unwrap());
    Some(all)
}

#[test]
fn both_orders_draw_the_same_pictures() {
    let Some(plain) = run(|_| Overlapping::Never) else { return };
    let beside = run(|_| Overlapping::Always).unwrap();
    // Now one and now the other.
    let mixed = run(|frame| if frame % 7 < 4 { Overlapping::Always } else { Overlapping::Never }).unwrap();
    assert!(plain.len() >= FRAMES - 1 && plain.last().unwrap().step > 50.0);
    for (name, other) in [("beside", beside), ("mixed", mixed)] {
        assert!(other.len() >= plain.len() - 1, "{name} drew {} of {}", other.len(), plain.len());
        for (n, (a, b)) in plain.iter().zip(&other).enumerate() {
            assert_eq!(a, b, "picture {n}, {name}");
        }
    }
}

/// The step shown by the first picture that the mouse, moved once, had turned.
fn turned_at(order: Overlapping) -> Option<f64> {
    let pictures = Pictures::default();
    let mut app = view::app_beside(place(), UVec2::new(64, 64), 1, &|app| {
        app.init_resource::<Said>()
            .add_systems(Update, hear.after(EngineSet::Sync))
            .sub_app_mut(RenderApp)
            .insert_resource(pictures.clone())
            .add_systems(ExtractSchedule, note);
    })?;
    for frame in 0..FRAMES {
        app.insert_resource(order);
        app.world_mut().resource_mut::<ButtonInput<MouseButton>>().press(MouseButton::Right);
        if frame == 60 {
            app.world_mut().write_message(MouseMotion { delta: Vec2::new(8.0, 0.0) });
        }
        app.update();
    }
    let all = std::mem::take(&mut *pictures.0.lock().unwrap());
    let way = |p: &Picture| Quat::from_mat3a(&p.camera.matrix3);
    let first = all.windows(2).skip(40).find(|p| way(&p[0]).angle_between(way(&p[1])) > 0.02)?;
    Some(first[1].step)
}

#[test]
fn the_mouse_turns_the_picture_being_finished() {
    let Some(plain) = turned_at(Overlapping::Never) else { return };
    assert_eq!(turned_at(Overlapping::Always), Some(plain - 1.0));
}

const SIZE: UVec2 = UVec2::new(640, 360);

type Taken = Vec<(usize, Vec<u8>)>;

/// Some of the finished pictures, by their number.
#[derive(Resource, Clone, Default)]
struct Shots {
    target: Arc<Mutex<Option<Handle<Image>>>>,
    count: Arc<AtomicUsize>,
    taken: Arc<Mutex<Taken>>,
}

fn shoot(
    shots: Res<Shots>,
    images: Res<RenderAssets<GpuImage>>,
    device: Res<RenderDevice>,
    queue: Res<RenderQueue>,
) {
    let number = shots.count.fetch_add(1, Ordering::Relaxed);
    let target = shots.target.lock().unwrap().clone();
    let Some(image) = target.and_then(|target| images.get(&target)) else { return };
    if number >= 300 && number.is_multiple_of(20) {
        shots.taken.lock().unwrap().push((number, picture(image, &device, &queue)));
    }
}

fn shots(order: Overlapping) -> Option<Taken> {
    let shots = Shots::default();
    let (tree, _) = view::factory();
    let mut app = view::app_beside(tree, SIZE, 6, &|app| {
        app.add_systems(PreUpdate, turn)
            .sub_app_mut(RenderApp)
            .insert_resource(shots.clone())
            // (Else `shoot` is left out where the last lists are drawn again.)
            .insert_resource(DrawInFull)
            .add_systems(Render, shoot.in_set(RenderSystems::Cleanup));
    })?;
    for frame in 0..410 {
        app.insert_resource(order);
        app.update();
        *shots.target.lock().unwrap() = app.world().get_resource::<view::Target>().map(|t| t.0.clone());
        // (Pictures and shaders are made ready on other threads.)
        std::thread::sleep(Duration::from_millis(if frame < 200 { 30 } else { 0 }));
    }
    drop(app);
    let taken = std::mem::take(&mut *shots.taken.lock().unwrap());
    Some(taken)
}

#[test]
#[ignore = "draws with the machine's graphics; run by hand"]
fn both_orders_look_the_same() {
    let Some(plain) = shots(Overlapping::Never) else { return };
    let beside = shots(Overlapping::Always).unwrap();
    // (Any two runs have a few pixels that are not the same.)
    let again = shots(Overlapping::Never).unwrap();
    assert!(plain.len() >= 5 && beside.len() == plain.len() && again.len() == plain.len());
    let differ = |a: &[u8], b: &[u8]| {
        let far = |(a, b): (&[u8], &[u8])| a.iter().zip(b).any(|(a, b)| a.abs_diff(*b) > 3);
        a.chunks(4).zip(b.chunks(4)).filter(|pixels| far(*pixels)).count()
    };
    for (((number, a), (other, b)), (_, c)) in plain.iter().zip(&beside).zip(&again) {
        assert_eq!(number, other);
        let (wrong, noise, moved) = (differ(a, b), differ(a, c), differ(a, &plain[0].1));
        eprintln!(
            "picture {number}: {wrong} pixels differ, {noise} in the same order, {moved} since the first"
        );
        if let Ok(out) = std::env::var("SHOTS") {
            std::fs::write(format!("{out}/{number}-plain.rgba"), a).unwrap();
            std::fs::write(format!("{out}/{number}-beside.rgba"), b).unwrap();
            std::fs::write(format!("{out}/{number}-again.rgba"), c).unwrap();
        }
        assert!(wrong < 200);
    }
}

fn picture(image: &GpuImage, device: &RenderDevice, queue: &RenderQueue) -> Vec<u8> {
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
