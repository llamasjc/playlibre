//! Plays a real place file off screen and saves pictures of it, to see how
//! it looks at a time of day.
//!
//! `PP_PLACE=<place file> cargo test --release -p playlibre-tests --test place_probe -- --ignored --nocapture`
//!
//! The place is a file, or `baseplate` for a bare one (to build a scene with
//! `PP_LUA`).
//!
//! `PP_HOUR=0` starts the clock at that hour and stops it there (written into a
//! script that sets `local START_TIME = ...`, and the `TimeFrozen` attribute on
//! ReplicatedStorage), `PP_FRAMES=1600` sets how many frames to play,
//! `PP_SHOTS=1400,1600` which frames to save and `PP_OUT=shots` where (as
//! `<out>-<frame>.png`). `PP_SIZE=1280x720` and `PP_LEVEL=6` as in `view_cost`.
//! `PP_LOG=1` prints the game's output. `PP_EDITS=<file>` changes the game's
//! scripts first (to step round a bug in them): each line of the file is
//! `old text ==> new text` (`\\n` for a line break), replaced in every script
//! it is in. `PP_LUA=<file>` adds that code as a LocalScript in
//! StarterPlayerScripts (to move the camera somewhere, say). With `PP_LOG`, the
//! end prints Lighting and, if the script set the workspace's `ProbeX` and
//! `ProbeZ` attributes, the terrain cells there.
//!
//! To hunt for hitches: the end prints the frame times (median, p95, p99,
//! max), and every frame over 100 ms is printed with where its time went
//! (copying parts to the view, scripts, change events, physics), the scripts
//! that ran longest in it and, with `PP_SERIAL=1` (drawing on the main thread,
//! so a frame's time includes its drawing), the shaders that became ready in
//! it. `PP_PHONE=1` uses a phone's graphics settings.

use bevy::prelude::*;
use playlibre_engine::view::EngineState;
use playlibre_instance::{ClassKind, Property, PropertyValue};
use playlibre_tests::view;

fn env<T: std::str::FromStr>(name: &str, default: T) -> T {
    std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(default)
}

#[test]
#[ignore = "draws with the machine's graphics; run by hand"]
fn a_place_is_pictured() {
    let Some(path) = std::env::var_os("PP_PLACE") else {
        eprintln!("set PP_PLACE to a place file");
        return;
    };
    let path = std::path::Path::new(&path);
    let mut tree = if path == std::path::Path::new("baseplate") {
        playlibre_tests::baseplate()
    } else if path.extension().is_some_and(|e| e == "lrx") {
        let text = std::fs::read_to_string(path).expect("the place is read");
        playlibre_instance::place::load(&text).expect("the place opens").0
    } else {
        playlibre_rbx::open(path).expect("the place opens").0
    };
    let edits = std::env::var_os("PP_EDITS").map(|f| std::fs::read_to_string(f).expect("PP_EDITS is a file"));
    let edits: Vec<(String, String)> = edits
        .as_deref()
        .unwrap_or("")
        .lines()
        .filter_map(|l| l.split_once(" ==> "))
        .map(|(old, new)| (old.replace("\\n", "\n"), new.replace("\\n", "\n")))
        .collect();
    if !edits.is_empty() {
        for id in tree.descendants(tree.root()).unwrap() {
            let Some(source) = tree.get_string(id, Property::Source) else { continue };
            let changed = edits.iter().fold(source.clone(), |s, (old, new)| s.replace(old.as_str(), new));
            if changed != source {
                tree.set(id, Property::Source, PropertyValue::String(changed)).unwrap();
            }
        }
    }
    if let Ok(hour) = std::env::var("PP_HOUR") {
        let hour: f32 = hour.parse().expect("PP_HOUR is an hour");
        for id in tree.descendants(tree.root()).unwrap() {
            let Some(source) = tree.get_string(id, Property::Source) else { continue };
            let Some(at) = source.find("local START_TIME") else { continue };
            let end = source[at..].find('\n').map_or(source.len(), |e| at + e);
            let changed = format!("{}local START_TIME = {hour}{}", &source[..at], &source[end..]);
            tree.set(id, Property::Source, PropertyValue::String(changed)).unwrap();
        }
        if let Some(storage) = tree.service(ClassKind::ReplicatedStorage) {
            tree.set_attribute(storage, "TimeFrozen", Some(PropertyValue::Bool(true))).unwrap();
        }
    }
    if let Some(file) = std::env::var_os("PP_LUA") {
        let code = std::fs::read_to_string(file).expect("PP_LUA is a file");
        let player = tree.service(ClassKind::StarterPlayer).expect("a StarterPlayer");
        let scripts =
            tree.find_first_child(player, "StarterPlayerScripts").unwrap().expect("StarterPlayerScripts");
        let script = tree.create(ClassKind::LocalScript, "Probe").unwrap();
        tree.set(script, Property::Source, PropertyValue::String(code)).unwrap();
        tree.set_parent(script, Some(scripts)).unwrap();
    }
    let size = std::env::var("PP_SIZE")
        .ok()
        .and_then(|s| s.split_once('x').and_then(|(w, h)| Some(UVec2::new(w.parse().ok()?, h.parse().ok()?))))
        .unwrap_or(UVec2::new(1280, 720));
    let mut app = view::app(tree, view::Riders::default(), size, env("PP_LEVEL", 6));
    let frames: usize = env("PP_FRAMES", 1600);
    let shots: Vec<usize> = std::env::var("PP_SHOTS")
        .unwrap_or_else(|_| frames.to_string())
        .split(',')
        .filter_map(|s| s.trim().parse().ok())
        .collect();
    let out = std::env::var("PP_OUT").unwrap_or_else(|_| "shot".into());
    let log = std::env::var_os("PP_LOG").is_some();
    let mut times: Vec<(f64, usize)> = Vec::new();
    let mut apart: Vec<usize> = Vec::new();
    let mut copies: Vec<[f64; 4]> = Vec::new();
    let mut ready_before = 0usize;
    let mut last_script: std::collections::HashMap<String, f64> = Default::default();
    for frame in 1..=frames {
        let t0 = std::time::Instant::now();
        app.update();
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        times.push((ms, frame));
        let split = playlibre_engine::view::take_sync_split().map(|s| s * 1000.0);
        copies.push(split);
        let (parts, merged, _) = playlibre_engine::view::cluster_counts();
        apart.push(parts.saturating_sub(merged));
        let sync: f64 = split.iter().sum();
        let mut new_pipes: Vec<String> = Vec::new();
        'pipes: {
            use bevy::render::render_resource::{CachedPipelineState, PipelineCache};
            let Some(cache) = app
                .get_sub_app(bevy::render::RenderApp)
                .and_then(|a| a.world().get_resource::<PipelineCache>())
            else {
                break 'pipes;
            };
            let ready: Vec<String> = cache
                .pipelines()
                .filter(|p| matches!(p.state, CachedPipelineState::Ok(_)))
                .map(|p| format!("{:?}", p.descriptor).chars().take(90).collect())
                .collect();
            if ready.len() > ready_before {
                new_pipes = ready[ready_before..].to_vec();
            }
            ready_before = ready.len();
        }
        let ft = app.world_mut().non_send_mut::<EngineState>().session.as_mut().map(|s| s.take_frame_times());
        let st: Vec<(String, f64, u64)> = app
            .world()
            .non_send::<EngineState>()
            .session
            .as_ref()
            .map(|s| s.runtime().script_times())
            .unwrap_or_default();
        let mut deltas: Vec<(f64, String)> =
            st.iter().map(|(n, t, _)| (t - last_script.get(n).copied().unwrap_or(0.0), n.clone())).collect();
        deltas.sort_by(|a, b| b.0.total_cmp(&a.0));
        last_script = st.into_iter().map(|(n, t, _)| (n, t)).collect();
        if ms > 100.0 && frame > 30 {
            let ft = ft.unwrap_or_default();
            eprintln!(
                "[{frame}] SLOW FRAME {ms:.0} ms: sync {sync:.0} scripts {:.0} change {:.0} physics {:.0} other {:.0}",
                ft.scripts * 1000.0,
                ft.change_events * 1000.0,
                ft.physics * 1000.0,
                ft.other * 1000.0
            );
            eprintln!("    new pipelines ready: {}", new_pipes.len());
            for p in new_pipes.iter().take(6) {
                eprintln!("      {p}");
            }
            for (t, n) in deltas.iter().take(4) {
                eprintln!("    {n}: {:.1} ms", t * 1000.0);
            }
        }
        let engine = app.world_mut().non_send_mut::<EngineState>().into_inner();
        if let Some(session) = engine.session.as_mut() {
            for line in session.take_log() {
                if log || line.level == playlibre_engine::LogLevel::Error {
                    eprintln!("[{frame}] {}", line.text);
                }
            }
        }
        if shots.contains(&frame) {
            let target = app.world().resource::<view::Target>().0.clone();
            let file = format!("{out}-{frame}.png");
            app.world_mut()
                .spawn(bevy::render::view::screenshot::Screenshot::image(target))
                .observe(bevy::render::view::screenshot::save_to_disk(std::path::PathBuf::from(&file)));
            eprintln!("saving {file}");
        }
    }
    for _ in 0..10 {
        app.update();
    }
    // A shader that doesn't compile leaves what it draws out of the picture.
    if let Some(cache) = app
        .get_sub_app(bevy::render::RenderApp)
        .and_then(|a| a.world().get_resource::<bevy::render::render_resource::PipelineCache>())
    {
        use bevy::render::render_resource::CachedPipelineState;
        let failed = cache.pipelines().filter_map(|p| match &p.state {
            CachedPipelineState::Err(e) => Some(e.to_string()),
            _ => None,
        });
        for e in failed.collect::<std::collections::BTreeSet<_>>() {
            eprintln!("SHADER ERROR {e}");
        }
    }
    let mut sorted: Vec<f64> = times.iter().skip(30).map(|t| t.0).collect();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
    if !sorted.is_empty() {
        let q = |f: f64| sorted[((sorted.len() - 1) as f64 * f) as usize];
        eprintln!("FRAME MS median {:.1} p95 {:.1} p99 {:.1} max {:.1}", q(0.5), q(0.95), q(0.99), q(1.0));
    }
    // The parts copied to the view, over the last third (the game settled).
    let settled = &copies[copies.len() * 2 / 3..];
    let (parts, merged, clusters) = playlibre_engine::view::cluster_counts();
    let summary = |name: &str, pick: &dyn Fn(&[f64; 4]) -> f64| {
        let mut all: Vec<f64> = settled.iter().map(pick).collect();
        all.sort_by(f64::total_cmp);
        let q = |f: f64| all[((all.len() - 1) as f64 * f) as usize];
        let mean = all.iter().sum::<f64>() / all.len() as f64;
        eprintln!("COPY {name}: mean {mean:.3} median {:.3} p95 {:.3} max {:.3} ms", q(0.5), q(0.95), q(1.0));
    };
    if !settled.is_empty() {
        summary("all", &|s| s.iter().sum());
        summary("changed parts", &|s| s[0]);
        summary("merging", &|s| s[1]);
        summary("hidden parts", &|s| s[2]);
        summary("meshes and materials", &|s| s[3]);
        let alone = &apart[apart.len() * 2 / 3..];
        eprintln!(
            "COPY {parts} parts, {merged} merged into {clusters} clusters; {} drawn on their own on average",
            alone.iter().sum::<usize>() / alone.len()
        );
    }
    let engine = app.world().non_send::<EngineState>();
    for line in &engine.log {
        if log || line.level == playlibre_engine::LogLevel::Error {
            eprintln!("{}", line.text);
        }
    }
    if log {
        let tree = engine.tree.borrow();
        if let Some(lighting) = tree.service(ClassKind::Lighting) {
            for name in [
                "Ambient",
                "OutdoorAmbient",
                "Brightness",
                "ExposureCompensation",
                "ClockTime",
                "EnvironmentSpecularScale",
                "EnvironmentDiffuseScale",
            ] {
                let value = Property::from_file_name(name)
                    .and_then(|p| tree.get(lighting, p).ok())
                    .or_else(|| tree.get_extra(lighting, name).ok().flatten());
                eprintln!("Lighting.{name} = {value:?}");
            }
            // The terrain at the workspace's ProbeX / ProbeZ attributes (a
            // PP_LUA script can set them).
            let ws = tree.workspace();
            let at = |name| match tree.get_attribute(ws, name) {
                Ok(Some(PropertyValue::Number(n))) => Some(n as f32),
                _ => None,
            };
            if let Some(t) = tree.terrain()
                && let (Some(x), Some(z)) = (at("ProbeX"), at("ProbeZ"))
            {
                let cell = |v: f32| (v / playlibre_instance::voxels::CELL).floor() as i32;
                let (x, z) = (cell(x), cell(z));
                let voxels = tree.voxels(t).unwrap();
                for y in (-6..4).rev() {
                    eprintln!(
                        "cell {x},{y},{z}: {:?} water level {}",
                        voxels.get(x, y, z),
                        voxels.water_level(x, y, z)
                    );
                }
            }
            for effect in tree.descendants(lighting).unwrap() {
                eprintln!("  {} {:?}", tree.name(effect).unwrap_or("?"), tree.class(effect));
            }
        }
    }
}
