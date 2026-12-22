//! Frames a second in real time, with the 3D view drawn off screen.
//!
//! `cargo test --release -p playlibre-tests --test frame_loop -- --ignored --nocapture`
//!
//! `FL_PLACE=<folder or place file>` plays that place instead of the built-in
//! factory, `FL_WARM` steps that many seconds of play first, `FL_SECONDS`,
//! `FL_LOOK=1` turns the camera with the mouse all the while,
//! `FL_PLAIN=1` draws only game frames, `FL_LEVEL` and `FL_SIZE=960x540` set the rest.

use std::time::{Duration, Instant};

use bevy::prelude::*;
use bevy::time::TimeUpdateStrategy;
use playlibre_engine::view::{EngineState, StepTime};
use playlibre_tests::view;

fn env<T: std::str::FromStr>(name: &str, default: T) -> T {
    std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(default)
}

#[test]
#[ignore = "draws with the machine's graphics; run by hand"]
fn frames_a_second() {
    let (tree, riders) = match std::env::var_os("FL_PLACE") {
        Some(path) => {
            let path = std::path::PathBuf::from(path);
            let tree = if path.is_dir() {
                playlibre_tests::load_folder(&path).unwrap()
            } else {
                playlibre_rbx::open(&path).unwrap().0
            };
            (tree, view::Riders::default())
        }
        None => view::factory(),
    };
    let size = std::env::var("FL_SIZE")
        .ok()
        .and_then(|s| s.split_once('x').and_then(|(w, h)| Some(UVec2::new(w.parse().ok()?, h.parse().ok()?))))
        .unwrap_or(UVec2::new(64, 36));
    let mut app = view::app(tree, riders, size, env("FL_LEVEL", 6));
    app.insert_resource(bevy::render::error_handler::RenderErrorHandler(|error, _, _| {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| eprintln!("{}", error.description));
        bevy::render::error_handler::RenderErrorPolicy::Ignore
    }));
    for _ in 0..env("FL_WARM", 5) * 60 {
        app.update();
    }
    app.insert_resource(TimeUpdateStrategy::Automatic);
    app.update();
    if std::env::var_os("FL_PLAIN").is_some() {
        playlibre_engine::view::FPS_CAP.store(9999, std::sync::atomic::Ordering::Relaxed);
    }
    let length = Duration::from_secs(env("FL_SECONDS", 10));
    let began = Instant::now();
    let (mut stepped, mut between) = (Vec::new(), Vec::new());
    let mut step = 0.0;
    if std::env::var_os("FL_LOOK").is_some() {
        app.world_mut().resource_mut::<ButtonInput<MouseButton>>().press(MouseButton::Right);
    }
    while began.elapsed() < length {
        if std::env::var_os("FL_LOOK").is_some() {
            app.world_mut().write_message(bevy::input::mouse::MouseMotion { delta: Vec2::new(0.4, 0.0) });
        }
        let t = Instant::now();
        app.update();
        let took = t.elapsed().as_secs_f64() * 1e3;
        if playlibre_engine::between::was_between(app.world()) {
            between.push(took);
        } else {
            step += f64::from(app.world().resource::<StepTime>().0) * 1e3;
            stepped.push(took);
        }
    }
    playlibre_engine::between::settle(app.world_mut());
    let errors = app
        .world()
        .non_send::<EngineState>()
        .log
        .iter()
        .filter(|l| l.level == playlibre_engine::LogLevel::Error)
        .count();
    let secs = began.elapsed().as_secs_f64();
    let mean = |v: &[f64]| v.iter().sum::<f64>() / v.len().max(1) as f64;
    let mut all: Vec<f64> = stepped.iter().chain(&between).copied().collect();
    all.sort_by(f64::total_cmp);
    println!(
        "{:.0} fps, {:.0} steps a second of {:.2} ms; frames with a step {:.2} ms, between {:.2} ms, 99th {:.2} ms, {errors} errors",
        all.len() as f64 / secs,
        stepped.len() as f64 / secs,
        step / stepped.len().max(1) as f64,
        mean(&stepped),
        mean(&between),
        all[all.len() * 99 / 100],
    );
}
