//! Opens a place, hosts it and joins it as Play on Home does, without
//! drawing it, and prints how long each part took and the memory held after it:
//!
//! `cargo run --release -p playlibre-tests --example join_cost -- <place file> [seconds to play]`
//!
//! Rebuilt union shapes are kept in the folder `JC_SHAPES` names, as the app
//! keeps them, and compiled scripts in the one `JC_SCRIPTS` names. `JC_LOG=1` prints the joined game's output with times.
//!
//! `held` is what is allocated, `resident` what the system counts (Linux only).

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use playlibre_engine::{CharacterInput, PlaySession};
use playlibre_instance::InstanceTree;
use stats_alloc::{INSTRUMENTED_SYSTEM, StatsAlloc};

#[global_allocator]
static GLOBAL: &StatsAlloc<std::alloc::System> = &INSTRUMENTED_SYSTEM;

const STEP: Duration = Duration::from_micros(16_667);

fn held() -> f64 {
    let s = GLOBAL.stats();
    (s.bytes_allocated as f64 - s.bytes_deallocated as f64) / 1048576.0
}

fn resident(what: &str) -> f64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let line = status.lines().find_map(|l| l.strip_prefix(what)).unwrap_or("");
    line.trim_start_matches(':').trim().trim_end_matches("kB").trim().parse::<f64>().unwrap_or(0.0) / 1024.0
}

fn mark(what: &str, began: Instant) {
    println!(
        "{what:<28} {:>7.2} s   held {:>7.1} MiB   resident {:>7.1} MiB   most {:>7.1} MiB",
        began.elapsed().as_secs_f64(),
        held(),
        resident("VmRSS"),
        resident("VmHWM"),
    );
}

/// How much of what the scripts hold is only waiting to be collected.
fn garbage(whose: &str, session: &PlaySession) {
    let scripts = session.runtime();
    let before = scripts.used_memory();
    let began = Instant::now();
    scripts.collect_garbage();
    let mib = |bytes: usize| bytes as f64 / 1048576.0;
    println!(
        "the {whose}'s scripts: {:.1} MiB, {:.1} of it in use (collected in {:.0} ms)",
        mib(before),
        mib(scripts.used_memory()),
        began.elapsed().as_secs_f64() * 1000.0
    );
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let place = std::path::Path::new(args.get(1).expect("the first argument names a place file"));
    let play: f64 = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(10.0);
    playlibre_rbx::set_union_cache(std::env::var_os("JC_SHAPES").map(Into::into));
    playlibre_script::set_script_cache(std::env::var_os("JC_SCRIPTS").map(Into::into));
    let began = Instant::now();
    let mut tree = if playlibre_rbx::is_place_file(place) {
        playlibre_rbx::open(place).expect("the place opens").0
    } else {
        let text = std::fs::read_to_string(place).expect("the place can be read");
        playlibre_instance::place::load(&text).expect("the place opens").0
    };
    tree.drain_changes();
    mark("opened", began);

    let stop = Arc::new(AtomicBool::new(false));
    let (tell, told) = std::sync::mpsc::channel();
    let stopping = stop.clone();
    // Only the server's own copy of the game is kept.
    let kept = tree.clone();
    let host = std::thread::spawn(move || {
        let mut host = PlaySession::host_here_only(Rc::new(RefCell::new(tree)), None).expect("it hosts");
        tell.send(host.host_address().expect("an address")).unwrap();
        while !stopping.load(Ordering::Relaxed) {
            let step = Instant::now();
            host.step(STEP.as_secs_f32(), CharacterInput::default());
            host.take_log();
            std::thread::sleep(STEP.saturating_sub(step.elapsed()));
        }
        garbage("host", &host);
    });
    let address = told.recv().expect("the host starts");
    mark("host up", began);

    let joining = Instant::now();
    let world = Rc::new(RefCell::new(InstanceTree::new()));
    let mut guest = PlaySession::join(world.clone(), &address.to_string(), "Bea").expect("it joins");
    guest.set_recording(true);
    let (mut worst, mut here, mut came) = (0.0f64, None, None);
    while here.is_none_or(|at: Instant| at.elapsed().as_secs_f64() < play) {
        let step = Instant::now();
        guest.step(STEP.as_secs_f32(), CharacterInput::default());
        for line in guest.take_log() {
            if std::env::var_os("JC_LOG").is_some() {
                eprintln!("{:.2} {}", joining.elapsed().as_secs_f64(), line.text);
            }
        }
        let took = step.elapsed().as_secs_f64();
        worst = worst.max(took);
        if took > 0.1 {
            println!(
                "  a step of {:.0} ms, {:.2} s after joining",
                took * 1000.0,
                joining.elapsed().as_secs_f64()
            );
        }
        if came.is_none() && guest.joining().is_none() {
            came = Some(());
            mark("world came", began);
        }
        if here.is_none() && guest.character().is_some() {
            here = Some(Instant::now());
            mark("character here", began);
        }
        std::thread::sleep(STEP.saturating_sub(step.elapsed()));
        assert!(joining.elapsed().as_secs() < 240, "never joined");
    }
    mark("played", began);
    // For memory tools that list what was never let go.
    if std::env::var_os("JC_QUIT").is_some() {
        std::process::exit(0);
    }
    println!("{} instances, worst guest step {:.0} ms", world.borrow().len(), worst * 1000.0);

    garbage("guest", &guest);

    // What each copy of the game holds, as it is let go.
    let before = held();
    drop(kept);
    println!("a copy of the opened place: {:.1} MiB", before - held());
    let before = held();
    drop(guest);
    println!("the guest's session: {:.1} MiB", before - held());
    let before = held();
    drop(world);
    println!("the guest's world: {:.1} MiB", before - held());
    let before = held();
    stop.store(true, Ordering::Relaxed);
    let _ = host.join();
    println!("the host: {:.1} MiB, left over {:.1} MiB", before - held(), held());
}
