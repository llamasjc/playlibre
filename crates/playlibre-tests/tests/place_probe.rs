//! Plays a real place file off screen and saves pictures of it, to see how
//! it looks at a time of day.
//!
//! `PP_PLACE=<place file> cargo test --release -p playlibre-tests --test place_probe -- --ignored --nocapture`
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
    let mut tree = playlibre_rbx::open(std::path::Path::new(&path)).expect("the place opens").0;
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
    for frame in 1..=frames {
        app.update();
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
