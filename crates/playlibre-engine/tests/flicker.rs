//! A still view of a still map must not flicker while parts join clusters
//! and clusters break up: every frame is read back and compared with the
//! one before.
//!
//! `cargo test --release -p playlibre-engine --test flicker -- --ignored --nocapture`
//! (`FL_PLAY=1` plays the map instead of showing it in the editor)

use std::sync::{Arc, Mutex};
use std::time::Duration;

use bevy::camera::RenderTarget;
use bevy::prelude::*;
use bevy::render::render_resource::TextureFormat;
use bevy::render::view::screenshot::{Screenshot, ScreenshotCaptured};
use bevy::time::TimeUpdateStrategy;
use bevy::window::ExitCondition;
use playlibre_engine::view::{CameraRig, EnginePlugin, EngineState, GraphicsQuality, RenderPlugin};
use playlibre_instance::{ClassKind, InstanceId, InstanceTree, Property, PropertyValue};

const SIZE: UVec2 = UVec2::new(320, 180);

fn map() -> (InstanceTree, Vec<InstanceId>) {
    let mut tree = InstanceTree::new();
    let ws = tree.workspace();
    let v = |x, y, z| PropertyValue::Vec3(playlibre_instance::Vec3::new(x, y, z));
    let floor = tree.create(ClassKind::Part, "Floor").unwrap();
    tree.set_parent(floor, Some(ws)).unwrap();
    tree.set(floor, Property::Size, v(200.0, 1.0, 200.0)).unwrap();
    tree.set(floor, Property::Position, v(0.0, -0.5, 0.0)).unwrap();
    tree.set(floor, Property::Anchored, PropertyValue::Bool(true)).unwrap();
    let spawn = tree.create(ClassKind::SpawnLocation, "Spawn").unwrap();
    tree.set_parent(spawn, Some(ws)).unwrap();
    tree.set(spawn, Property::Position, v(-70.0, 0.5, -70.0)).unwrap();
    tree.set(spawn, Property::Size, v(6.0, 1.0, 6.0)).unwrap();
    tree.set(spawn, Property::Anchored, PropertyValue::Bool(true)).unwrap();
    // Drifting clouds are meant to move.
    let terrain = tree.terrain_or_make().unwrap();
    let clouds = tree.create(ClassKind::Clouds, "Clouds").unwrap();
    tree.set_parent(clouds, Some(terrain)).unwrap();
    tree.set(clouds, Property::Enabled, PropertyValue::Bool(false)).unwrap();
    let mut nudged = Vec::new();
    for i in 0..400 {
        let id = tree.create(ClassKind::Part, "Brick").unwrap();
        tree.set_parent(id, Some(ws)).unwrap();
        let (x, z) = ((i % 20) as f32 * 3.0 - 30.0, (i / 20) as f32 * 3.0 - 30.0);
        tree.set(id, Property::Position, v(x, 1.0, z)).unwrap();
        tree.set(id, Property::Size, v(2.0, 2.0, 2.0)).unwrap();
        tree.set(id, Property::Anchored, PropertyValue::Bool(true)).unwrap();
        let c = (i * 7 % 12) as f32 / 12.0;
        tree.set(
            id,
            Property::Color,
            PropertyValue::Color3(playlibre_instance::Color3::new(c, 0.5, 1.0 - c)),
        )
        .unwrap();
        if i % 37 == 0 {
            nudged.push(id);
        }
    }
    (tree, nudged)
}

#[derive(Resource)]
struct Nudged(Vec<InstanceId>);

/// The clock runs a whole day in 7 minutes, as some games' do.
#[derive(Resource)]
struct FastDay(bool);

/// Every so often a part is resized by a hair, too little to see, which
/// breaks its cluster up; it joins again once it keeps still.
fn nudge(engine: NonSend<EngineState>, nudged: Res<Nudged>, day: Res<FastDay>, mut frame: Local<u32>) {
    *frame += 1;
    if day.0 {
        let mut tree = engine.tree.borrow_mut();
        let lighting = tree.service(ClassKind::Lighting).unwrap();
        let clock = 10.0 + f64::from(*frame) * 24.0 / (420.0 * 60.0);
        let _ = tree.set(lighting, Property::ClockTime, PropertyValue::Number(clock));
        return;
    }
    if *frame < 200 || !frame.is_multiple_of(50) {
        return;
    }
    let id = nudged.0[(*frame / 50) as usize % nudged.0.len()];
    let size = 2.0 + if (*frame / 50).is_multiple_of(2) { 0.0001 } else { 0.0 };
    let _ = engine.tree.borrow_mut().set(
        id,
        Property::Size,
        PropertyValue::Vec3(playlibre_instance::Vec3::new(size, size, size)),
    );
}

#[derive(Resource)]
struct Target(Handle<Image>);

fn aim(
    mut commands: Commands,
    mut images: ResMut<Assets<Image>>,
    mut cameras: Query<(Entity, &mut Transform), With<CameraRig>>,
    mut done: Local<bool>,
) {
    for (entity, mut transform) in &mut cameras {
        *transform = Transform::from_xyz(-40.0, 25.0, -40.0).looking_at(Vec3::ZERO, Vec3::Y);
        if !*done {
            let image =
                images.add(Image::new_target_texture(SIZE.x, SIZE.y, TextureFormat::Rgba8UnormSrgb, None));
            commands.entity(entity).insert(RenderTarget::Image(image.clone().into()));
            commands.insert_resource(Target(image));
            *done = true;
        }
    }
}

/// The frames that changed from the one before, and how many pixels did.
fn changes(fast_day: bool) -> (usize, Vec<(usize, usize)>) {
    let (tree, nudged) = map();
    let mut app = App::new();
    app.add_plugins(
        DefaultPlugins
            .build()
            .disable::<bevy::winit::WinitPlugin>()
            .disable::<bevy::audio::AudioPlugin>()
            .set(WindowPlugin { primary_window: None, exit_condition: ExitCondition::DontExit, ..default() }),
    )
    .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f64(1.0 / 60.0)))
    .insert_non_send({
        let mut engine = EngineState::new(tree);
        if std::env::var_os("FL_PLAY").is_some() {
            let mut session = playlibre_engine::PlaySession::start(engine.tree.clone(), true).unwrap();
            session.load_characters_now();
            engine.session = Some(session);
        }
        engine
    })
    .insert_resource(GraphicsQuality::new(false, 6))
    .insert_resource(Nudged(nudged))
    .insert_resource(FastDay(fast_day))
    .add_plugins((EnginePlugin, RenderPlugin))
    .add_systems(Update, nudge)
    .add_systems(PostUpdate, aim.before(bevy::transform::TransformSystems::Propagate));
    app.finish();
    app.cleanup();

    let shots: Arc<Mutex<Vec<Vec<u8>>>> = Arc::default();
    let frames = 700;
    for i in 0..frames {
        app.update();
        if i >= 150 {
            let target = app.world().resource::<Target>().0.clone();
            let shots = shots.clone();
            app.world_mut().spawn(Screenshot::image(target)).observe(move |shot: On<ScreenshotCaptured>| {
                if let Some(data) = &shot.image.data {
                    shots.lock().unwrap().push(data.clone());
                }
            });
        }
    }
    for _ in 0..10 {
        app.update();
    }
    let shots = shots.lock().unwrap();
    assert!(shots.len() > 400, "only {} frames read back", shots.len());
    let mut flickers = Vec::new();
    for (i, pair) in shots.windows(2).enumerate() {
        let changed = pair[0]
            .chunks(4)
            .zip(pair[1].chunks(4))
            .filter(|(a, b)| a.iter().zip(b.iter()).any(|(x, y)| x.abs_diff(*y) > 2))
            .count();
        if changed > 0 {
            flickers.push((i, changed));
        }
    }
    println!("{} of {} frames changed: {flickers:?}", flickers.len(), shots.len() - 1);
    (shots.len() - 1, flickers)
}

#[test]
#[ignore = "draws with the machine's graphics; run by hand"]
fn a_still_view_does_not_flicker() {
    let (_, flickers) = changes(false);
    assert!(flickers.iter().all(|(_, pixels)| *pixels < 20), "{flickers:?}");
}

#[test]
#[ignore = "draws with the machine's graphics; run by hand"]
fn shadows_keep_still_while_the_sun_moves() {
    let (frames, flickers) = changes(true);
    assert!(flickers.len() * 20 < frames, "the view changed in {} of {frames} frames", flickers.len());
}
