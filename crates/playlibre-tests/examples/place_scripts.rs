//! Plays a place without drawing it and prints what its scripts cost a frame:
//!
//! `cargo run --release -p playlibre-tests --example place_scripts -- <place file> [warm-up seconds] [measured seconds]`
//!
//! `PP_EDITS=<file>` changes the game's code first, as in `place_probe`.
//! `PP_LUA=<file>` adds that code as a LocalScript in StarterPlayerScripts.
//! `PP_LOG=1` prints the game's output. `PP_TOP=30` sets how many scripts to list.

use std::collections::HashMap;
use std::time::Instant;

use playlibre_engine::{CharacterInput, LogLevel, PlaySession};
use playlibre_instance::{ClassKind, Property, PropertyValue};

const DT: f32 = 1.0 / 60.0;

fn edited(tree: &mut playlibre_instance::InstanceTree) {
    let Some(file) = std::env::var_os("PP_EDITS") else { return };
    let edits = std::fs::read_to_string(file).expect("PP_EDITS is a file");
    let edits: Vec<(String, String)> = edits
        .lines()
        .filter_map(|l| l.split_once(" ==> "))
        .map(|(old, new)| (old.replace("\\n", "\n"), new.replace("\\n", "\n")))
        .collect();
    for id in tree.descendants(tree.root()).unwrap() {
        let Some(source) = tree.get_string(id, Property::Source) else { continue };
        let changed = edits.iter().fold(source.clone(), |s, (old, new)| s.replace(old.as_str(), new));
        if changed != source {
            tree.set(id, Property::Source, PropertyValue::String(changed)).unwrap();
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let place = args.get(1).expect("the first argument names a place file");
    let seconds = |i: usize, or: u32| args.get(i).and_then(|s| s.parse().ok()).unwrap_or(or);
    let (warm, measured) = (seconds(2, 40) * 60, seconds(3, 20) * 60);
    let mut tree = playlibre_rbx::open(std::path::Path::new(place)).expect("the place opens").0;
    edited(&mut tree);
    if let Some(file) = std::env::var_os("PP_LUA") {
        let code = std::fs::read_to_string(file).expect("PP_LUA is a file");
        let player = tree.service(ClassKind::StarterPlayer).expect("a StarterPlayer");
        let scripts =
            tree.find_first_child(player, "StarterPlayerScripts").unwrap().expect("StarterPlayerScripts");
        let script = tree.create(ClassKind::LocalScript, "Probe").unwrap();
        tree.set(script, Property::Source, PropertyValue::String(code)).unwrap();
        tree.set_parent(script, Some(scripts)).unwrap();
    }
    let tree: playlibre_script::SharedTree = std::rc::Rc::new(std::cell::RefCell::new(tree));
    let mut session = PlaySession::start(tree, true).expect("the game starts");
    session.set_viewport(1920.0, 1080.0);
    let log = std::env::var_os("PP_LOG").is_some();
    let frame = |session: &mut PlaySession| {
        let began = Instant::now();
        session.step(DT, CharacterInput::default());
        let took = began.elapsed().as_secs_f64() * 1e3;
        for line in session.take_log() {
            if log || line.level == LogLevel::Error {
                eprintln!("{}", line.text);
            }
        }
        took
    };
    for _ in 0..warm {
        frame(&mut session);
    }
    let times = |s: &PlaySession| -> HashMap<String, (f64, u64)> {
        s.runtime().script_times().into_iter().map(|(n, t, r)| (n, (t, r))).collect()
    };
    let before = times(&session);
    session.take_frame_times();
    let mut frames: Vec<f64> = (0..measured).map(|_| frame(&mut session)).collect();
    let n = f64::from(measured.max(1));
    let split = session.take_frame_times();
    frames.sort_by(f64::total_cmp);
    println!(
        "{measured} frames: step mean {:.2} ms, median {:.2}, 99th {:.2}, worst {:.1} | scripts {:.2}, change events {:.2}, physics {:.2}",
        frames.iter().sum::<f64>() / n,
        frames[frames.len() / 2],
        frames[frames.len() * 99 / 100],
        frames[frames.len() - 1],
        split.scripts * 1e3 / n,
        split.change_events * 1e3 / n,
        split.physics * 1e3 / n,
    );
    let mut rows: Vec<(String, f64, u64)> = times(&session)
        .into_iter()
        .map(|(name, (t, r))| {
            let (t0, r0) = before.get(&name).copied().unwrap_or_default();
            (name, (t - t0) * 1e3 / n, r - r0)
        })
        .collect();
    rows.sort_by(|a, b| b.1.total_cmp(&a.1));
    let top = std::env::var("PP_TOP").ok().and_then(|v| v.parse().ok()).unwrap_or(25);
    for (name, ms, runs) in rows.into_iter().take(top) {
        println!("{name:>28}: {ms:>7.3} ms a frame ({runs} runs)");
    }
}

#[global_allocator]
static ALLOC: mimalloc::MiMalloc = mimalloc::MiMalloc;
