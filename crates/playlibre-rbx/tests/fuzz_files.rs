//! Opens damaged copies of the sample files (bytes flipped, cut short,
//! repeated) and checks that each one either opens or is turned down, never
//! crashing or hanging. A game file is anything a player downloads, so it
//! is untrusted.
//!
//! The quick pass runs with the other tests; more rounds:
//!
//! ```text
//! FUZZ_ROUNDS=20000 cargo test -p playlibre-rbx --release --test fuzz_files -- --nocapture
//! ```

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::time::{Duration, Instant};

use playlibre_instance::{InstanceTree, place};

const SLOW: Duration = Duration::from_secs(3);

/// A small, repeatable random source.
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

/// One damaged copy of `bytes`.
fn damage(rng: &mut Rng, bytes: &[u8]) -> Vec<u8> {
    let mut out = bytes.to_vec();
    for _ in 0..=rng.below(4) {
        if out.is_empty() {
            break;
        }
        let at = rng.below(out.len());
        match rng.below(8) {
            0 => out[at] ^= 1 << rng.below(8),
            1 => out[at] = [0x00, 0xFF, 0x7F, 0x80][rng.below(4)],
            2 => out.truncate(at),
            3 => {
                // A run of the same byte, as a damaged length field.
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
            6 => {
                // Digits in a text file, made huge or strange.
                let word: &[u8] =
                    [&b"1e39"[..], b"-0", b"nan", b"inf", b"99999999999", b"-2147483649"][rng.below(6)];
                out.splice(at..at, word.iter().copied());
            }
            _ => {
                let n = (rng.below(4) + 1).min(out.len() - at);
                for b in &mut out[at..at + n] {
                    *b = rng.next() as u8;
                }
            }
        }
    }
    out
}

/// Runs `open` on `bytes`; says what went wrong if it panicked or hung.
fn check(what: &str, bytes: &[u8], open: impl FnOnce(&[u8])) -> Option<String> {
    let began = Instant::now();
    let ran = catch_unwind(AssertUnwindSafe(|| open(bytes)));
    let took = began.elapsed();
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
        Ok(()) if took > SLOW => {
            let path = std::env::temp_dir().join(format!("playlibre-slow-{what}-{}", bytes.len()));
            let _ = std::fs::write(&path, bytes);
            Some(format!("{what}: took {:.1}s; saved as {}", took.as_secs_f32(), path.display()))
        }
        Ok(()) => None,
    }
}

fn open_studio_file(bytes: &[u8]) {
    if let Ok(dom) = playlibre_rbx::read_dom(bytes) {
        let mut tree = InstanceTree::new();
        let _ = playlibre_rbx::import_place(&mut tree, &dom);
    }
}

fn open_lrx(bytes: &[u8]) {
    if let Ok(text) = std::str::from_utf8(bytes) {
        let _ = place::load(text);
    }
}

#[test]
fn damaged_files_never_crash() {
    let rounds: usize = std::env::var("FUZZ_ROUNDS").ok().and_then(|n| n.parse().ok()).unwrap_or(150);
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/files");
    let mut samples: Vec<(String, Vec<u8>)> = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| playlibre_rbx::is_place_file(p))
        .map(|p| (p.file_name().unwrap().to_string_lossy().into_owned(), std::fs::read(&p).unwrap()))
        .collect();
    samples.sort();
    // PlayLibre's own format too, made from one of them.
    let (tree, _) = playlibre_rbx::open(&dir.join("baseplate-566-xml.rbxlx")).unwrap();
    let lrx = place::save(&tree).unwrap().into_bytes();

    let quiet = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let mut problems = Vec::new();
    let mut rng = Rng(0x5eed_1234_abcd_0001);
    for _ in 0..rounds {
        for (name, bytes) in &samples {
            let damaged = damage(&mut rng, bytes);
            problems.extend(check(name, &damaged, open_studio_file));
        }
        let damaged = damage(&mut rng, &lrx);
        problems.extend(check("baseplate.lrx", &damaged, open_lrx));
    }
    std::panic::set_hook(quiet);
    problems.sort();
    problems.dedup();
    assert!(problems.is_empty(), "{} problems:\n{}", problems.len(), problems.join("\n"));
}

/// Folders inside folders a hundred thousand deep, which a reader that
/// calls itself for each level would run out of stack on.
#[test]
fn deeply_nested_files_are_turned_down() {
    let mut xml = String::from("<roblox version=\"4\">");
    for _ in 0..100_000 {
        xml.push_str("<Item class=\"Folder\"><Properties><string name=\"Name\">F</string></Properties>");
    }
    for _ in 0..100_000 {
        xml.push_str("</Item>");
    }
    xml.push_str("</roblox>");
    assert!(matches!(playlibre_rbx::read_dom(xml.as_bytes()), Err(playlibre_rbx::ImportError::TooDeep)));

    // A binary file names each instance's parent in a list, so it can say
    // the same in a few bytes.
    let mut dom = rbx_dom_weak::WeakDom::new(rbx_dom_weak::InstanceBuilder::new("DataModel"));
    let mut at = dom.root_ref();
    for _ in 0..5000 {
        at = dom.insert(at, rbx_dom_weak::InstanceBuilder::new("Folder"));
    }
    let mut bytes = Vec::new();
    rbx_binary::to_writer(&mut bytes, &dom, dom.root().children()).unwrap();
    assert!(matches!(playlibre_rbx::read_dom(&bytes), Err(playlibre_rbx::ImportError::TooDeep)));

    // Ordinary nesting still opens.
    let mut dom = rbx_dom_weak::WeakDom::new(rbx_dom_weak::InstanceBuilder::new("DataModel"));
    let mut at = dom.root_ref();
    for _ in 0..50 {
        at = dom.insert(at, rbx_dom_weak::InstanceBuilder::new("Folder"));
    }
    let mut bytes = Vec::new();
    rbx_binary::to_writer(&mut bytes, &dom, dom.root().children()).unwrap();
    assert!(playlibre_rbx::read_dom(&bytes).is_ok());
}

fn blobs_in(dom: &rbx_dom_weak::WeakDom) -> Vec<Vec<u8>> {
    use rbx_dom_weak::types::Variant;
    let mut out = Vec::new();
    for inst in dom.descendants() {
        for value in inst.properties.values() {
            match value {
                Variant::BinaryString(b) => {
                    let b: &[u8] = b.as_ref();
                    if !b.is_empty() {
                        out.push(b.to_vec());
                    }
                }
                Variant::SharedString(s) if !s.data().is_empty() => out.push(s.data().to_vec()),
                _ => {}
            }
        }
    }
    out
}

fn open_blob(bytes: &[u8]) {
    let _ = playlibre_rbx::terrain::decode(bytes);
    let _ = playlibre_rbx::terrain::decode_expanded(bytes, &Default::default());
    let _ = playlibre_rbx::meshes::union_graphics(bytes);
    let _ = playlibre_rbx::meshes::union_physics(bytes);
    let _ = playlibre_rbx::meshes::union_pieces(bytes);
    let _ = playlibre_rbx::meshes::union_collision(bytes);
    if playlibre_rbx::is_animation_file(bytes) {
        let _ = playlibre_rbx::animation_model(bytes);
        let mut tree = InstanceTree::new();
        let _ = playlibre_rbx::import_animation(&mut tree, bytes, "rbxassetid://1");
    }
}

#[test]
fn damaged_blobs_never_crash() {
    let rounds: usize = std::env::var("FUZZ_ROUNDS").ok().and_then(|n| n.parse().ok()).unwrap_or(150);
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/files");
    let mut blobs = vec![std::fs::read(dir.join("expanded-terrain-sample.bin")).unwrap()];
    let mut names: Vec<_> =
        std::fs::read_dir(&dir).unwrap().filter_map(|e| e.ok().map(|e| e.path())).collect();
    names.sort();
    for path in names.iter().filter(|p| playlibre_rbx::is_place_file(p)) {
        if let Ok(dom) = playlibre_rbx::read_dom(&std::fs::read(path).unwrap()) {
            blobs.extend(blobs_in(&dom));
        }
    }
    blobs.sort();
    blobs.dedup();
    assert!(blobs.len() > 1);

    let quiet = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let mut problems = Vec::new();
    let mut rng = Rng(0x5eed_1234_abcd_0002);
    for _ in 0..rounds {
        for (i, blob) in blobs.iter().enumerate() {
            let damaged = damage(&mut rng, blob);
            problems.extend(check(&format!("blob{i}"), &damaged, open_blob));
        }
    }
    std::panic::set_hook(quiet);
    problems.sort();
    problems.dedup();
    assert!(problems.is_empty(), "{} problems:\n{}", problems.len(), problems.join("\n"));
}

/// An odd value for a property, of the type it has or another.
fn odd_value(rng: &mut Rng, old: &rbx_dom_weak::types::Variant) -> rbx_dom_weak::types::Variant {
    use rbx_dom_weak::types::*;
    let f =
        [0.0f32, -0.0, 1e30, -1e30, f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -1.0, 1e-40][rng.below(9)];
    let d = f64::from(f);
    let v = Vector3::new(f, [f, 0.0, 1.0][rng.below(3)], f);
    match rng.below(18) {
        0 => Variant::Float32(f),
        1 => Variant::Float64(d),
        2 => Variant::Int32([0, -1, i32::MIN, i32::MAX][rng.below(4)]),
        3 => Variant::Int64([0, -1, i64::MIN, i64::MAX][rng.below(4)]),
        4 => Variant::String(
            ["".into(), "\0".into(), "x".repeat(70_000), "rbxassetid://-1".into()][rng.below(4)].clone(),
        ),
        5 => Variant::Vector3(v),
        6 => Variant::CFrame(CFrame::new(v, Matrix3::new(v, v, v))),
        7 => Variant::Color3(Color3::new(f, f, f)),
        8 => Variant::Color3uint8(Color3uint8::new(255, 0, 255)),
        9 => Variant::Bool(true),
        10 => Variant::Ref(Ref::new()),
        11 => Variant::Enum(Enum::from_u32([0, 1, 255, u32::MAX][rng.below(4)])),
        12 => Variant::UDim2(UDim2::new(UDim::new(f, i32::MAX), UDim::new(f, i32::MIN))),
        13 => Variant::Vector2(Vector2::new(f, f)),
        14 => Variant::NumberRange(NumberRange::new(f, -f)),
        15 => Variant::BinaryString(vec![0xFF; rng.below(64)].into()),
        16 => Variant::Vector3int16(Vector3int16::new(i16::MIN, i16::MAX, -1)),
        _ => match old {
            Variant::Float32(_) => Variant::Float32(f),
            Variant::Float64(_) => Variant::Float64(d),
            Variant::Vector3(_) => Variant::Vector3(v),
            Variant::CFrame(_) => Variant::CFrame(CFrame::new(v, Matrix3::identity())),
            Variant::Int32(_) => Variant::Int32(i32::MIN),
            Variant::Enum(_) => Variant::Enum(Enum::from_u32(u32::MAX)),
            other => other.clone(),
        },
    }
}

/// Files whose values are odd (NaN, huge, of another type, links to
/// nothing) still open: a game can be saved by any tool.
#[test]
fn odd_values_never_crash() {
    let rounds: usize = std::env::var("FUZZ_ROUNDS").ok().and_then(|n| n.parse().ok()).unwrap_or(150);
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/files");
    let mut doms = Vec::new();
    let mut names: Vec<_> =
        std::fs::read_dir(&dir).unwrap().filter_map(|e| e.ok().map(|e| e.path())).collect();
    names.sort();
    for path in names.iter().filter(|p| playlibre_rbx::is_place_file(p)) {
        if let Ok(dom) = playlibre_rbx::read_dom(&std::fs::read(path).unwrap()) {
            let refs: Vec<_> = dom.descendants().map(|i| i.referent()).collect();
            doms.push((path.file_name().unwrap().to_string_lossy().into_owned(), dom, refs));
        }
    }

    let quiet = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let mut problems = Vec::new();
    let mut rng = Rng(0x5eed_1234_abcd_0003);
    for round in 0..rounds {
        for (name, dom, refs) in &mut doms {
            let mut changed = Vec::new();
            for _ in 0..=rng.below(40) {
                let at = refs[rng.below(refs.len())];
                let Some(inst) = dom.get_by_ref_mut(at) else { continue };
                let keys: Vec<_> = inst.properties.keys().copied().collect();
                if keys.is_empty() {
                    continue;
                }
                let key = keys[rng.below(keys.len())];
                let old = inst.properties.get(&key).cloned().unwrap();
                let new = odd_value(&mut rng, &old);
                let mut note = format!("{}.{key}={new:?}", inst.class);
                note.truncate(200);
                changed.push(note);
                inst.properties.insert(key, new);
            }
            let began = Instant::now();
            let ran = catch_unwind(AssertUnwindSafe(|| {
                let mut tree = InstanceTree::new();
                let _ = playlibre_rbx::import_place(&mut tree, dom);
                let _ = place::save(&tree);
            }));
            match ran {
                Err(why) => {
                    let why = why
                        .downcast_ref::<String>()
                        .cloned()
                        .or_else(|| why.downcast_ref::<&str>().map(|s| s.to_string()))
                        .unwrap_or_default();
                    problems
                        .push(format!("{name} round {round}: panicked ({why}) after {}", changed.join(", ")));
                }
                Ok(()) if began.elapsed() > SLOW => {
                    problems.push(format!("{name} round {round}: took {:.1}s", began.elapsed().as_secs_f32()))
                }
                Ok(()) => {}
            }
            if !problems.is_empty() {
                break;
            }
        }
        if !problems.is_empty() {
            break;
        }
    }
    std::panic::set_hook(quiet);
    assert!(problems.is_empty(), "{} problems:\n{}", problems.len(), problems.join("\n"));
}

fn zstd_raw(data: &[u8]) -> Vec<u8> {
    let mut out = vec![0x28, 0xB5, 0x2F, 0xFD, 0x00, 7 << 3];
    let chunks: Vec<&[u8]> = if data.is_empty() { vec![&[][..]] } else { data.chunks(1 << 17).collect() };
    for (i, chunk) in chunks.iter().enumerate() {
        let head = (chunk.len() as u32) << 3 | u32::from(i + 1 == chunks.len());
        out.extend(&head.to_le_bytes()[..3]);
        out.extend(*chunk);
    }
    out
}

/// A CSGPHS v8 union physics blob holding `symbols` (each a bit string),
/// with the counts given.
fn physics_v8(hulls: u32, positions: u32, faces: u32, symbols: &[&str], points: &[f32]) -> Vec<u8> {
    let bits: Vec<bool> = symbols.iter().flat_map(|s| s.bytes().map(|b| b == b'1')).collect();
    let mut clers = Vec::new();
    for word in bits.chunks(32) {
        let mut w = 0u32;
        for (i, b) in word.iter().enumerate() {
            w |= u32::from(*b) << (word.len() - 1 - i);
        }
        clers.extend(w.to_le_bytes());
    }
    let mut raw = Vec::new();
    for n in [hulls, positions, faces, 0, 0, 0, bits.len() as u32, clers.len() as u32, 0] {
        raw.extend(n.to_le_bytes());
    }
    raw.extend([0u8; 24]);
    raw.extend(&clers);
    for p in points {
        raw.extend(p.to_le_bytes());
    }
    let mut out = b"CSGPHS\x08\0\0\0".to_vec();
    out.extend([0, 0]);
    out.extend(zstd_raw(&raw));
    out
}

fn open_physics(bytes: &[u8]) {
    let _ = playlibre_rbx::meshes::union_physics(bytes);
    let _ = playlibre_rbx::meshes::union_collision(bytes);
}

#[test]
fn broken_union_physics_never_crashes() {
    let points: Vec<f32> = (0..30).map(|i| i as f32).collect();
    let splits = vec!["100"; 200_000];
    let mut many = vec!["0"; 64];
    many.push("111");
    let cases: Vec<(&str, Vec<u8>)> = vec![
        ("nested splits", physics_v8(1, 10, 200_001, &splits, &points)),
        ("faces past the count", physics_v8(1, 10, 1, &many, &points)),
        ("position count overflow", physics_v8(1, 0x6000_0000, 2, &["0", "111"], &points)),
        ("huge face count", physics_v8(1, 10, u32::MAX, &["0", "111"], &points)),
        ("huge hull count", physics_v8(u32::MAX, 10, 2, &["0", "111"], &points)),
        ("hulls past the points", physics_v8(2, 1, 8, &["0", "0", "111", "0", "0", "111"], &[0.0; 3])),
    ];
    let good =
        physics_v8(1, 4, 3, &["0", "111"], &[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0]);
    assert!(playlibre_rbx::meshes::union_physics(&good).is_some());
    let quiet = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let mut problems = Vec::new();
    for (name, bytes) in &cases {
        problems.extend(check(name, bytes, open_physics));
    }
    let rounds: usize = std::env::var("FUZZ_ROUNDS").ok().and_then(|n| n.parse().ok()).unwrap_or(150) * 4;
    let mut rng = Rng(0x5eed_1234_abcd_0004);
    let words = ["0", "100", "101", "110", "111"];
    for _ in 0..rounds {
        let symbols: Vec<&str> = (0..rng.below(400)).map(|_| words[rng.below(5)]).collect();
        let hulls = 1 + rng.below(4) as u32;
        let faces = rng.below(symbols.len() + 8) as u32;
        let positions = rng.below(64) as u32;
        let bytes = physics_v8(hulls, positions, faces, &symbols, &points);
        problems.extend(check("random hulls", &bytes, open_physics));
    }
    std::panic::set_hook(quiet);
    problems.sort();
    problems.dedup();
    assert!(problems.is_empty(), "{} problems:\n{}", problems.len(), problems.join("\n"));
}
