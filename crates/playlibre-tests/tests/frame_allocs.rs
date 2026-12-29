//! Memory allocations a frame of the factory makes, drawn the way a phone
//! draws it.
//!
//! `cargo test -p playlibre-tests --test frame_allocs -- --ignored --nocapture`

use bevy::prelude::*;
use playlibre_engine::view::GraphicsQuality;
use playlibre_tests::view;
use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};

#[global_allocator]
static GLOBAL: &StatsAlloc<std::alloc::System> = &INSTRUMENTED_SYSTEM;

#[test]
#[ignore = "draws with the machine's graphics; run by hand"]
fn phone_frame_allocations() {
    let (tree, riders) = view::factory();
    let mut app = view::app_with(tree, riders, UVec2::new(960, 540), 3, |app| {
        app.insert_resource(GraphicsQuality::new(false, 3).phone());
    });
    for _ in 0..300 {
        app.update();
    }
    let frames = 300;
    let region = Region::new(GLOBAL);
    for _ in 0..frames {
        app.update();
    }
    let change = region.change();
    let each = (change.allocations + change.reallocations) / frames;
    println!(
        "{each} allocations and {:.1} KiB a frame",
        change.bytes_allocated as f64 / frames as f64 / 1024.0
    );
}
