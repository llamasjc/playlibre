//! Times opening a real place file, step by step: reading it, building its
//! tree, and the whole of `open`. Give a folder to keep rebuilt union
//! shapes in, as the app does, to time opening it again.
//!
//! cargo run --release -p playlibre-rbx --example open_timing -- <place.rbxl> [shape folder]
use std::time::Instant;

fn main() {
    let Some(path) = std::env::args().nth(1).map(std::path::PathBuf::from) else {
        eprintln!("usage: open_timing <place file> [shape folder]");
        return;
    };
    if let Some(dir) = std::env::args().nth(2) {
        playlibre_rbx::set_union_cache(Some(dir.into()));
    }
    for _ in 0..3 {
        let bytes = std::fs::read(&path).expect("the file can be read");
        let began = Instant::now();
        let dom = playlibre_rbx::read_dom(&bytes).expect("the file opens");
        let read = began.elapsed();
        let began = Instant::now();
        let mut tree = playlibre_instance::InstanceTree::new();
        let report = playlibre_rbx::import_place(&mut tree, &dom);
        let build = began.elapsed();
        drop(dom);
        let began = Instant::now();
        let _ = playlibre_rbx::open(&path).expect("the file opens");
        println!(
            "{} instances, {} made files: read {read:.2?}, build {build:.2?}, whole open {:.2?}",
            report.instances,
            report.files.len(),
            began.elapsed()
        );
    }
}
