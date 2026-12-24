//! Frame time of a big place being played with the 3D view drawn off screen.
//!
//! `cargo test --release -p playlibre-tests --test view_cost -- --ignored --nocapture`
//!
//! `VC_PLACE=<folder or place file>` plays that place instead of the built-in
//! factory, `VC_FRAMES`, `VC_LEVEL` and `VC_SIZE=1920x1080` set how many frames, the
//! graphics level and the picture size, `VC_SHOT=view.png` saves the last frame.
//! `VC_WALL=-30` stands a big wall across the view at that Z (most of the
//! factory behind it), to see what hidden things cost. `VC_NO_OCCLUSION=1`
//! draws without occlusion culling. `VC_WARM=60` plays that many seconds first
//! at a tiny size. `VC_PASSES=1` prints each render pass's
//! time on the graphics card (or on what stands in for one).

use std::time::{Duration, Instant};

use bevy::camera::visibility::ViewVisibility;
use bevy::mesh::Mesh3d;
use bevy::pbr::MeshMaterial3d;
use bevy::prelude::*;
use playlibre_engine::view::{EngineState, StepTime};
use playlibre_instance::{ClassKind, Property, PropertyValue};
use playlibre_tests::view;

fn env<T: std::str::FromStr>(name: &str, default: T) -> T {
    std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(default)
}

#[test]
#[ignore = "draws with the machine's graphics; run by hand"]
fn a_big_place_plays_smoothly() {
    let (tree, riders) = match std::env::var_os("VC_PLACE") {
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
    let mut tree = tree;
    if std::env::var_os("VC_WALL").is_some() {
        let ws = tree.workspace();
        let wall = tree.create(ClassKind::Part, "Wall").unwrap();
        tree.set(wall, Property::Size, PropertyValue::Vec3(playlibre_instance::Vec3::new(600.0, 80.0, 2.0)))
            .unwrap();
        tree.set(
            wall,
            Property::Position,
            PropertyValue::Vec3(playlibre_instance::Vec3::new(
                0.0,
                40.0,
                std::env::var("VC_WALL").unwrap().parse().unwrap(),
            )),
        )
        .unwrap();
        tree.set(wall, Property::Anchored, PropertyValue::Bool(true)).unwrap();
        tree.set_parent(wall, Some(ws)).unwrap();
    }
    let size = std::env::var("VC_SIZE")
        .ok()
        .and_then(|s| s.split_once('x').and_then(|(w, h)| Some(UVec2::new(w.parse().ok()?, h.parse().ok()?))))
        .unwrap_or(UVec2::new(960, 540));
    let warm: usize = env("VC_WARM", 0);
    let first = if warm > 0 { UVec2::new(64, 36) } else { size };
    let mut app = view::app(tree, riders, first, env("VC_LEVEL", 6));
    if std::env::var_os("VC_NO_OCCLUSION").is_some() {
        app.world_mut().resource_mut::<playlibre_engine::occlusion::Occlusion>().on = false;
    }

    if warm > 0 {
        for _ in 0..warm * 60 {
            app.update();
        }
        view::resize(&mut app, size);
    }
    let count: usize = env("VC_FRAMES", 600);
    let settle = count / 3;
    let (mut frames, mut steps) = (Vec::new(), Vec::new());
    playlibre_engine::view::take_sync_seconds();
    let mut sync = 0.0;
    for i in 0..count {
        let t = Instant::now();
        app.update();
        frames.push(t.elapsed());
        steps.push(app.world().resource::<StepTime>().0);
        let engine = app.world_mut().non_send_mut::<EngineState>().into_inner();
        if let Some(session) = engine.session.as_mut() {
            let log = session.take_log();
            engine.log.extend(log);
        }
        if std::env::var_os("VC_LOG").is_some() && i % 300 == 299 {
            let recent = &frames[i - 299..];
            let (parts, merged, clusters) = playlibre_engine::view::cluster_counts();
            eprintln!(
                "frame {}: {:.1} ms, {parts} parts, {merged} merged, {clusters} clusters",
                i + 1,
                recent.iter().sum::<Duration>().as_secs_f64() * 1e3 / 300.0
            );
        }
        if i == count - settle - 1 {
            playlibre_engine::view::take_sync_seconds();
            if let Some(mut store) = app.world_mut().get_resource_mut::<bevy::diagnostic::DiagnosticsStore>()
            {
                store.iter_mut().for_each(bevy::diagnostic::Diagnostic::clear_history);
            }
        }
        if i == count - 1 {
            sync = playlibre_engine::view::take_sync_seconds();
        }
    }
    for line in &app.world().non_send::<EngineState>().log {
        if line.level == playlibre_engine::LogLevel::Error || std::env::var_os("VC_LOG").is_some() {
            eprintln!("{}", line.text);
        }
    }
    let settled = &frames[count - settle..];
    let mean = settled.iter().sum::<Duration>().as_secs_f64() * 1e3 / settle as f64;
    let step = steps[count - settle..].iter().map(|s| f64::from(*s)).sum::<f64>() * 1e3 / settle as f64;
    let mut sorted = settled.to_vec();
    sorted.sort();

    let world = app.world_mut();
    let mut drawn = Vec::new();
    let mut query = world.query::<(&ViewVisibility, &Mesh3d, &MeshMaterial3d<StandardMaterial>)>();
    for (seen, mesh, material) in query.iter(world) {
        if seen.get() {
            drawn.push((mesh.0.id(), material.0.id()));
        }
    }
    let batches = drawn.iter().copied().collect::<std::collections::HashSet<_>>().len();
    let materials = drawn.iter().map(|d| d.1).collect::<std::collections::HashSet<_>>().len();
    let (parts, merged, clusters) = playlibre_engine::view::cluster_counts();
    println!(
        "view cost: {:.2} ms a frame (95th {:.2}), game step {step:.2}, view sync {:.2}, the rest {:.2}; \
         {} drawn, {batches} mesh and material pairs, {materials} materials; \
         {parts} parts, {merged} merged into {clusters} clusters, {} hidden behind others",
        mean,
        sorted[sorted.len() * 95 / 100].as_secs_f64() * 1e3,
        sync * 1e3 / settle as f64,
        mean - step - sync * 1e3 / settle as f64,
        drawn.len(),
        playlibre_engine::occlusion::hidden(),
    );
    if let Some(store) = app.world().get_resource::<bevy::diagnostic::DiagnosticsStore>() {
        let mut passes: Vec<(f64, &str)> = store
            .iter()
            .filter_map(|d| {
                Some((d, d.path().as_str().strip_prefix("render/")?.strip_suffix("/elapsed_gpu")?))
            })
            .filter_map(|(d, name)| Some((d.average()?, name)))
            .collect();
        passes.sort_by(|a, b| b.0.total_cmp(&a.0));
        for (ms, name) in passes {
            println!("  {name}: {ms:.2} ms");
        }
    }
    if let Some(path) = std::env::var_os("VC_SHOT") {
        let target = app.world().resource::<view::Target>().0.clone();
        app.world_mut()
            .spawn(bevy::render::view::screenshot::Screenshot::image(target))
            .observe(bevy::render::view::screenshot::save_to_disk(std::path::PathBuf::from(path)));
        for _ in 0..10 {
            app.update();
        }
    }
}
