//! Opens damaged copies of mesh and video files and checks that each one
//! either opens or is turned down, never crashing or hanging.
//!
//! ```text
//! FUZZ_ROUNDS=20000 cargo test -p playlibre-engine --test fuzz_assets -- --nocapture
//! ```

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::time::{Duration, Instant};

use playlibre_engine::mesh_files;
use playlibre_engine::video::{Clip, Player};

const SLOW: Duration = Duration::from_secs(3);
const CLIP: &[u8] = include_bytes!("video/clip.mpg");

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

fn damage(rng: &mut Rng, bytes: &[u8]) -> Vec<u8> {
    let mut out = bytes.to_vec();
    for _ in 0..=rng.below(4) {
        if out.is_empty() {
            break;
        }
        let at = rng.below(out.len());
        match rng.below(7) {
            0 => out[at] ^= 1 << rng.below(8),
            1 => out[at] = [0x00, 0xFF, 0x7F, 0x80][rng.below(4)],
            2 => out.truncate(at),
            3 => {
                let n = rng.below(8).min(out.len() - at);
                out[at..at + n].fill(0xFF);
            }
            4 => {
                let end = (at + rng.below(64)).min(out.len());
                let copy = out[at..end].to_vec();
                out.splice(at..at, copy);
            }
            5 => {
                let end = (at + rng.below(64)).min(out.len());
                out.drain(at..end);
            }
            _ => {
                let word: &[u8] = [&b"-9223372036854775808"[..], b"nan", b"1e39", b"-0", b"0"][rng.below(5)];
                out.splice(at..at, word.iter().copied());
            }
        }
    }
    out
}

fn check(what: &str, bytes: &[u8], open: impl FnOnce(&[u8])) -> Option<String> {
    let began = Instant::now();
    let ran = catch_unwind(AssertUnwindSafe(|| open(bytes)));
    match ran {
        Err(why) => {
            let why = why
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| why.downcast_ref::<&str>().map(|s| s.to_string()))
                .unwrap_or_default();
            let path = std::env::temp_dir().join(format!("playlibre-fuzz-{what}-{}", bytes.len()));
            let _ = std::fs::write(&path, bytes);
            Some(format!("{what}: panicked ({why}); saved as {}", path.display()))
        }
        Ok(()) if began.elapsed() > SLOW => {
            Some(format!("{what}: took {:.1}s", began.elapsed().as_secs_f32()))
        }
        Ok(()) => None,
    }
}

fn mesh_v2() -> Vec<u8> {
    let mut out = b"version 2.00\n".to_vec();
    out.extend(12u16.to_le_bytes());
    out.extend([36u8, 12]);
    out.extend(4u32.to_le_bytes());
    out.extend(2u32.to_le_bytes());
    for (x, y) in [(0.0f32, 0.0f32), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)] {
        for f in [x, y, 0.0, 0.0, 0.0, 1.0, x, y, 0.0] {
            out.extend(f.to_le_bytes());
        }
    }
    for i in [0u32, 1, 2, 0, 2, 3] {
        out.extend(i.to_le_bytes());
    }
    out
}

fn mesh_v4() -> Vec<u8> {
    let mut out = b"version 4.00\n".to_vec();
    out.extend(24u16.to_le_bytes());
    out.extend(0u16.to_le_bytes());
    out.extend(4u32.to_le_bytes());
    out.extend(2u32.to_le_bytes());
    out.extend(2u16.to_le_bytes());
    out.extend(0u16.to_le_bytes());
    out.extend(0u32.to_le_bytes());
    out.extend(0u16.to_le_bytes());
    out.extend([0u8, 0]);
    for (x, y) in [(0.0f32, 0.0f32), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)] {
        for f in [x, y, 0.0, 0.0, 0.0, 1.0, x, y] {
            out.extend(f.to_le_bytes());
        }
        out.extend([0u8, 0, 0, 0, 255, 255, 255, 255]);
    }
    for i in [0u32, 1, 2, 0, 2, 3] {
        out.extend(i.to_le_bytes());
    }
    for lod in [0u32, 2] {
        out.extend(lod.to_le_bytes());
    }
    out
}

const OBJ: &str =
    "v 0 0 0\nv 1 0 0\nv 1 1 0\nv 0 1 0\nvt 0 0\nvt 1 1\nvn 0 0 1\nf 1/1/1 2/2/1 3/1/1 4/2/1\nf -1 -2 -3\n";
const MESH_V1: &str = "version 1.00\n1\n[0,0,0][0,0,1][0,0,0][1,0,0][0,0,1][1,0,0][1,1,0][0,0,1][1,1,0]";

#[test]
fn damaged_meshes_never_crash() {
    let rounds: usize = std::env::var("FUZZ_ROUNDS").ok().and_then(|n| n.parse().ok()).unwrap_or(300);
    let samples: Vec<(&str, Vec<u8>)> = vec![
        ("v1", MESH_V1.as_bytes().to_vec()),
        ("v2", mesh_v2()),
        ("v4", mesh_v4()),
        ("obj", OBJ.as_bytes().to_vec()),
    ];
    for (name, bytes) in &samples {
        if *name != "v1" {
            assert!(mesh_files::parse(bytes).is_some(), "{name} should open");
        }
    }
    let quiet = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let mut problems = Vec::new();
    let mut rng = Rng(0x5eed_7777_0000_0001);
    for _ in 0..rounds {
        for (name, bytes) in &samples {
            let damaged = damage(&mut rng, bytes);
            problems.extend(check(name, &damaged, |b| {
                if let Some(model) = mesh_files::parse(b) {
                    let _ = model.natural();
                }
            }));
        }
    }
    std::panic::set_hook(quiet);
    problems.sort();
    problems.dedup();
    assert!(problems.is_empty(), "{} problems:\n{}", problems.len(), problems.join("\n"));
}

#[test]
fn damaged_videos_never_crash() {
    let rounds: usize = std::env::var("FUZZ_ROUNDS").ok().and_then(|n| n.parse().ok()).unwrap_or(40);
    let quiet = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let mut problems = Vec::new();
    let mut rng = Rng(0x5eed_7777_0000_0002);
    let mut opened = 0;
    for _ in 0..rounds {
        let mut damaged = CLIP.to_vec();
        for _ in 0..1 + rng.below(30) {
            damaged = damage(&mut rng, &damaged);
        }
        problems.extend(check("clip", &damaged, |b| {
            let Some(clip) = Clip::from_bytes(b) else { return };
            opened += 1;
            let clip = Arc::new(clip);
            let mut player = Player::new(clip.clone());
            for t in [0.0, 0.5, 1.9, 0.1, 1e9, -1.0] {
                player.show(t, 64);
            }
        }));
    }
    std::panic::set_hook(quiet);
    problems.sort();
    problems.dedup();
    assert!(problems.is_empty(), "{} problems:\n{}", problems.len(), problems.join("\n"));
    assert!(opened > 0);
}

#[test]
fn mesh_counts_past_the_file_are_turned_down() {
    let quiet = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let mut problems = Vec::new();
    let cases: Vec<(&str, Vec<u8>)> = vec![
        ("v1 huge", b"version 1.00\n4294967295\n[0,0,0][0,0,1][0,0,0]".to_vec()),
        ("v1 overflow", b"version 1.00\n1431655766\n[0,0,0][0,0,1][0,0,0]".to_vec()),
        ("obj index", b"v 0 0 0\nv 1 0 0\nv 0 1 0\nf -9223372036854775808 1 2\nf 1 2 3\n".to_vec()),
        ("obj min", b"v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1/-9223372036854775808 2 3\n".to_vec()),
    ];
    for (name, bytes) in &cases {
        problems.extend(check(name, bytes, |b| {
            let _ = mesh_files::parse(b);
        }));
    }
    std::panic::set_hook(quiet);
    assert!(problems.is_empty(), "{} problems:\n{}", problems.len(), problems.join("\n"));
}
