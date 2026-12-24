//! Time from input to the first frame drawn with it, with the 3D view drawn
//! off screen.
//!
//! `cargo test --release -p playlibre-tests --test input_lag -- --ignored --nocapture`
//!
//! `IL_TIMES` tries of each, `IL_FACTORY=1` plays the factory, not a
//! baseplate, `IL_PLAIN=1` draws only game frames,
//! `IL_SCRIPTED=1` has a script turn the camera, `PP_SERIAL=1` draws on the
//! main thread.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use bevy::input::ButtonState;
use bevy::input::keyboard::{Key, KeyboardInput};
use bevy::input::mouse::{AccumulatedMouseMotion, MouseMotion};
use bevy::prelude::*;
use bevy::render::camera::ExtractedCamera;
use bevy::render::view::ExtractedView;
use bevy::render::{Render, RenderApp, RenderSystems};
use bevy::time::TimeUpdateStrategy;
use playlibre_engine::view::{CameraRig, EngineState};
use playlibre_instance::{ClassKind, InstanceTree, Property, PropertyValue};
use playlibre_tests::view;

static DRAWN: Mutex<Vec<(Instant, Transform)>> = Mutex::new(Vec::new());

fn note(views: Query<(&ExtractedView, &ExtractedCamera)>) {
    for (view, camera) in &views {
        if camera.order == 0 {
            let mut drawn = DRAWN.lock().unwrap();
            drawn.push((Instant::now(), view.world_from_view.compute_transform()));
        }
    }
}

fn tell_mouse(mut engine: NonSendMut<EngineState>, motion: Res<AccumulatedMouseMotion>) {
    if let Some(session) = engine.session.as_mut() {
        session.set_mouse_delta(motion.delta.x, motion.delta.y);
    }
}

fn env<T: std::str::FromStr>(name: &str, default: T) -> T {
    std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(default)
}

fn camera(app: &mut App) -> Transform {
    let world = app.world_mut();
    *world.query_filtered::<&Transform, With<CameraRig>>().single(world).unwrap()
}

fn run(app: &mut App, seconds: f32) -> u32 {
    let began = Instant::now();
    let mut frames = 0;
    while began.elapsed().as_secs_f32() < seconds {
        app.update();
        frames += 1;
    }
    frames
}

/// Frames and milliseconds until a frame drawn after `at` passes `shows`.
fn until(app: &mut App, at: Instant, shows: impl Fn(&Transform) -> bool) -> Option<(u32, f64)> {
    for frames in 1..=120 {
        app.update();
        let drawn = DRAWN.lock().unwrap();
        if let Some((when, _)) = drawn.iter().find(|(when, t)| *when > at && shows(t)) {
            return Some((frames, (*when - at).as_secs_f64() * 1e3));
        }
    }
    None
}

fn key(app: &mut App, code: KeyCode, down: bool) {
    app.world_mut().write_message(KeyboardInput {
        key_code: code,
        logical_key: Key::Unidentified(bevy::input::keyboard::NativeKey::Unidentified),
        state: if down { ButtonState::Pressed } else { ButtonState::Released },
        text: None,
        repeat: false,
        window: Entity::PLACEHOLDER,
    });
}

fn report(name: &str, period: f64, mut tries: Vec<(u32, f64)>) {
    if tries.is_empty() {
        println!("{name:>6}: never shown");
        return;
    }
    tries.sort_by(|a, b| a.1.total_cmp(&b.1));
    let mid = tries[tries.len() / 2];
    let worst = tries[tries.len() * 9 / 10];
    let frames = tries.iter().map(|t| t.0 as f64).sum::<f64>() / tries.len() as f64;
    println!(
        "{name:>6}: {:.1} ms middle, {:.1} ms 90%, {frames:.2} frames, {:.2} frame times",
        mid.1,
        worst.1,
        mid.1 / period,
    );
}

fn scripted_camera(tree: &mut InstanceTree) {
    let starter = tree.starter_scripts(ClassKind::StarterPlayerScripts).unwrap();
    let script = tree.create(ClassKind::LocalScript, "Look").unwrap();
    tree.set_parent(script, Some(starter)).unwrap();
    let source = r#"
        local cam = workspace.CurrentCamera
        local input = game:GetService("UserInputService")
        cam.CameraType = Enum.CameraType.Scriptable
        input.MouseBehavior = Enum.MouseBehavior.LockCenter
        local yaw = 0
        game:GetService("RunService").RenderStepped:Connect(function()
            yaw -= input:GetMouseDelta().X * 0.005
            cam.CFrame = CFrame.new(0, 10, 0) * CFrame.Angles(0, yaw, 0)
        end)
    "#;
    tree.set(script, Property::Source, PropertyValue::String(source.into())).unwrap();
}

#[test]
#[ignore = "draws with the machine's graphics; run by hand"]
fn input_lag() {
    let (tree, riders) = if std::env::var_os("IL_FACTORY").is_some() {
        view::factory()
    } else {
        (playlibre_tests::baseplate(), view::Riders::default())
    };
    let (mut tree, riders) = (tree, riders);
    if std::env::var_os("IL_SCRIPTED").is_some() {
        scripted_camera(&mut tree);
    }
    let mut app = view::app_with(tree, riders, UVec2::new(64, 36), env("IL_LEVEL", 6), |app| {
        app.add_systems(Update, tell_mouse.before(playlibre_engine::view::EngineSet::Input));
        app.sub_app_mut(RenderApp).add_systems(Render, note.in_set(RenderSystems::Cleanup));
    });
    for _ in 0..120 {
        app.update();
    }
    app.insert_resource(TimeUpdateStrategy::Automatic);
    if std::env::var_os("IL_PLAIN").is_some() {
        playlibre_engine::view::FPS_CAP.store(9999, std::sync::atomic::Ordering::Relaxed);
    }
    let frames = run(&mut app, 2.0);
    let period = 2000.0 / f64::from(frames);
    println!("{period:.1} ms a frame");
    let times = env("IL_TIMES", 20);
    let (mut look, mut walk) = (Vec::new(), Vec::new());
    for n in 0..times {
        app.world_mut().resource_mut::<ButtonInput<MouseButton>>().press(MouseButton::Right);
        run(&mut app, 0.3 + period as f32 * 1e-3 * (n % 4) as f32 * 0.25);
        let was = camera(&mut app).rotation;
        DRAWN.lock().unwrap().clear();
        let at = Instant::now();
        app.world_mut().write_message(MouseMotion { delta: Vec2::new(40.0, 0.0) });
        look.extend(until(&mut app, at, |t| t.rotation.angle_between(was) > 0.05));
        app.world_mut().resource_mut::<ButtonInput<MouseButton>>().release(MouseButton::Right);

        run(&mut app, 1.0 + period as f32 * 1e-3 * (n % 4) as f32 * 0.25);
        let was = camera(&mut app).translation;
        DRAWN.lock().unwrap().clear();
        let at = Instant::now();
        key(&mut app, KeyCode::KeyW, true);
        walk.extend(until(&mut app, at, |t| t.translation.distance(was) > 0.01));
        run(&mut app, 0.2);
        key(&mut app, KeyCode::KeyW, false);
        run(&mut app, 0.2);
        key(&mut app, KeyCode::KeyS, true);
        run(&mut app, 0.4);
        key(&mut app, KeyCode::KeyS, false);
    }
    report("look", period, look);
    report("walk", period, walk);
    playlibre_engine::between::settle(app.world_mut());
    std::thread::sleep(Duration::from_millis(10));
}
