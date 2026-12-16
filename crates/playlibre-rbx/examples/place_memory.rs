//! How much memory a place's instance tree holds once it is open, and how
//! long a sweep reading every instance's properties takes (what the renderer
//! and physics do each frame), so memory work can be measured on a real map.
//!
//! cargo run --release -p playlibre-rbx --example place_memory -- <place file> [sweeps]
use std::time::Instant;

use playlibre_instance::{Property, PropertyValue};
use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};

#[global_allocator]
static GLOBAL: &StatsAlloc<std::alloc::System> = &INSTRUMENTED_SYSTEM;

fn held() -> isize {
    let s = GLOBAL.stats();
    s.bytes_allocated as isize - s.bytes_deallocated as isize
}

fn main() {
    let path = std::env::args().nth(1).expect("a place file");
    let sweeps: usize = std::env::args().nth(2).and_then(|n| n.parse().ok()).unwrap_or(200);
    let before = held();
    let region = Region::new(GLOBAL);
    let started = Instant::now();
    let (tree, report) = playlibre_rbx::open(std::path::Path::new(&path)).expect("place opens");
    let opened = started.elapsed();
    let allocs = region.change().allocations;
    drop(report);
    let bytes = held() - before;
    let all = tree.descendants(tree.root()).unwrap_or_default();
    let n = all.len() + 1;
    let parts = all.iter().filter(|id| tree.class(**id).is_ok_and(|c| c.is_physical())).count();
    println!("{n} instances ({parts} parts), opened in {:.0} ms", opened.as_secs_f64() * 1000.0);
    println!(
        "tree holds {:.1} MiB, {:.0} bytes an instance, {} allocations while opening",
        bytes as f64 / 1048576.0,
        bytes as f64 / n as f64,
        allocs
    );

    // A sweep like a frame's: each part's place, size, colour and look.
    let reads = [
        Property::Position,
        Property::Size,
        Property::Orientation,
        Property::Color,
        Property::Transparency,
        Property::Material,
    ];
    let mut best = f64::MAX;
    let mut sum = 0.0f64;
    for _ in 0..sweeps {
        let t = Instant::now();
        for id in &all {
            for p in reads {
                match tree.peek(*id, p) {
                    Some(PropertyValue::Vec3(v)) => sum += f64::from(v.x),
                    Some(PropertyValue::Number(x)) => sum += x,
                    Some(PropertyValue::Color3(c)) => sum += f64::from(c.r),
                    Some(_) => sum += 1.0,
                    None => {}
                }
            }
        }
        best = best.min(t.elapsed().as_secs_f64());
    }
    println!("property sweep: {:.0} us (best of {sweeps}) [{sum:.0}]", best * 1e6);
    drop(all);
    let with_tree = held();
    drop(tree);
    let own = with_tree - held();
    println!(
        "the tree itself: {:.1} MiB, {:.0} bytes an instance (the rest is kept by the loader's caches)",
        own as f64 / 1048576.0,
        own as f64 / n as f64
    );
}
