//! How many memory allocations a play-session frame makes in a real place
//! (each one costs time and scatters what the frame reads), and how long a
//! frame takes.
//!
//! cargo run --release -p playlibre-rbx --example frame_allocs -- <place file> [frames]
use std::time::Instant;

use playlibre_engine::CharacterInput;
use playlibre_engine::session::start_on;
use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};

#[global_allocator]
static GLOBAL: &StatsAlloc<std::alloc::System> = &INSTRUMENTED_SYSTEM;

fn main() {
    let path = std::env::args().nth(1).expect("a place file");
    let frames: usize = std::env::args().nth(2).and_then(|n| n.parse().ok()).unwrap_or(300);
    let (tree, _) = playlibre_rbx::open(std::path::Path::new(&path)).expect("place opens");
    let mut session = start_on(tree, true).expect("session starts");
    // Let scripts start and loose parts settle first.
    for _ in 0..120 {
        session.step(1.0 / 60.0, CharacterInput::default());
    }
    let region = Region::new(GLOBAL);
    let started = Instant::now();
    let mut times = Vec::with_capacity(frames);
    for _ in 0..frames {
        let t = Instant::now();
        session.step(1.0 / 60.0, CharacterInput::default());
        times.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    let total = started.elapsed().as_secs_f64() * 1000.0;
    let change = region.change();
    times.sort_by(f64::total_cmp);
    println!(
        "{frames} frames: {:.2} ms a frame (median {:.2}), {} allocations and {:.0} KiB allocated a frame",
        total / frames as f64,
        times[frames / 2],
        (change.allocations + change.reallocations) / frames,
        change.bytes_allocated as f64 / frames as f64 / 1024.0
    );
}
