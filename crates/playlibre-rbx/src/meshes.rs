//! Shapes stored inside a file, turned into Wavefront .obj text the
//! engine can draw: a union's drawn shape (`MeshData`), or when that isn't
//! in the file (a published union keeps it online), the convex pieces of
//! its collision shape (`PhysicsData`).

use std::fmt::Write;

use rbx_mesh::union_graphics::UnionGraphics;
use rbx_mesh::union_physics::UnionPhysics;

/// Triangles with optional normals and texture positions at each corner.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Triangles {
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub uvs: Vec<[f32; 2]>,
    /// Corners, three per triangle, as indices into the lists above.
    pub corners: Vec<u32>,
}

impl Triangles {
    fn add_indexed(&mut self, positions: &[[f32; 3]], faces: impl IntoIterator<Item = [u32; 3]>) {
        let start = self.positions.len() as u32;
        self.positions.extend_from_slice(positions);
        for face in faces {
            if face.iter().all(|&i| (i as usize) < positions.len()) {
                self.corners.extend(face.map(|i| start + i));
            }
        }
    }

    pub fn is_empty(&self) -> bool {
        self.corners.is_empty()
    }

    /// As .obj text. Big games hold hundreds of these, so the numbers are
    /// written by hand ([`push_number`]) rather than through `write!`,
    /// which took a quarter of the time to open one; the text is the same
    /// to the byte (file names come from it).
    pub fn to_obj(&self) -> String {
        let mut out = String::with_capacity(
            48 + self.positions.len() * 30
                + self.normals.len() * 30
                + self.uvs.len() * 22
                + self.corners.len() * 12,
        );
        out.push_str("# Made by PlayLibre from an imported file\n");
        let mut numbers = ryu::Buffer::new();
        let mut line = |out: &mut String, tag: &str, values: &[f32]| {
            out.push_str(tag);
            for &v in values {
                out.push(' ');
                push_number(out, &mut numbers, v);
            }
            out.push('\n');
        };
        for p in &self.positions {
            line(&mut out, "v", p);
        }
        let with_normals = self.normals.len() == self.positions.len();
        let with_uvs = self.uvs.len() == self.positions.len();
        if with_normals {
            for n in &self.normals {
                line(&mut out, "vn", n);
            }
        }
        if with_uvs {
            for t in &self.uvs {
                // .obj texture rows count up from the bottom.
                line(&mut out, "vt", &[t[0], 1.0 - t[1]]);
            }
        }
        let mut whole = itoa::Buffer::new();
        for tri in self.corners.as_chunks::<3>().0 {
            out.push('f');
            for &i in tri {
                let i = whole.format(u64::from(i) + 1);
                out.push(' ');
                out.push_str(i);
                if with_uvs || with_normals {
                    out.push('/');
                    if with_uvs {
                        out.push_str(i);
                    }
                    if with_normals {
                        out.push('/');
                        out.push_str(i);
                    }
                }
            }
            out.push('\n');
        }
        out
    }
}

/// Writes `v` exactly as `{}` would (the shortest digits that read back
/// as `v`, never with an exponent), but several times faster.
pub fn push_number(out: &mut String, buffer: &mut ryu::Buffer, v: f32) {
    if !v.is_finite() {
        let _ = write!(out, "{v}");
        return;
    }
    let text = buffer.format_finite(v);
    if !could_be_halfway(v) {
        // ryu writes `1.0` for `{}`'s `1`, and big and small numbers as `1e-7`.
        if !text.contains('e') {
            out.push_str(text.strip_suffix(".0").unwrap_or(text));
            return;
        }
        let negative = text.starts_with('-');
        let (digits, point) = Digits::of(text.trim_start_matches('-'));
        push_digits(out, negative, digits.as_bytes(), point);
        return;
    }
    // ryu finds the same shortest digits as `{}`, except when two are as
    // near as each other: it then takes the even one, `{}` the higher.
    // That happens only when `v` is exactly halfway, which its exact value
    // (in f64, where it has room to show all its digits) gives away.
    let negative = v.is_sign_negative();
    let v = v.abs();
    let (mut digits, mut point) = Digits::of(buffer.format_finite(v));
    let exact = Digits::of(buffer.format_finite(f64::from(v)));
    if exact.0.len == digits.len + 1 && exact.0.last() == Some(b'5') && exact.1 == point {
        digits = exact.0;
        digits.len -= 1;
        if digits.round_up() {
            point += 1;
        }
    }
    push_digits(out, negative, digits.as_bytes(), point);
}

/// Whether `v` could lie exactly halfway between two shortest ways of
/// writing it. Its exact value is a whole number over 2 to the power of
/// the binary places it needs, so it has at least that many decimal
/// places, and at least as many digits as 5 to that power; past 14
/// places that is more digits than an f32 is ever written with plus one.
fn could_be_halfway(v: f32) -> bool {
    let bits = v.to_bits();
    let exponent = ((bits >> 23) & 0xff) as i32;
    let mantissa = match exponent {
        0 => bits & 0x7f_ffff,
        _ => (bits & 0x7f_ffff) | 0x80_0000,
    };
    if mantissa == 0 {
        return false;
    }
    let places = 150 - exponent.max(1) - mantissa.trailing_zeros() as i32;
    places <= 14
}

/// Writes `digits` with the point `point` places from their start.
fn push_digits(out: &mut String, negative: bool, digits: &[u8], point: i32) {
    if negative {
        out.push('-');
    }
    if digits.is_empty() {
        out.push('0');
        return;
    }
    fn ascii(d: &[u8]) -> &str {
        std::str::from_utf8(d).unwrap_or("0")
    }
    let n = digits.len() as i32;
    if point <= 0 {
        out.push_str("0.");
        out.extend(std::iter::repeat_n('0', (-point) as usize));
        out.push_str(ascii(digits));
    } else if point >= n {
        out.push_str(ascii(digits));
        out.extend(std::iter::repeat_n('0', (point - n) as usize));
    } else {
        out.push_str(ascii(&digits[..point as usize]));
        out.push('.');
        out.push_str(ascii(&digits[point as usize..]));
    }
}

/// A number's significant digits, without leading or trailing zeros.
#[derive(Clone, Copy)]
struct Digits {
    bytes: [u8; 40],
    len: usize,
}

impl Digits {
    /// The digits of ryu's text for a positive number (`1.0`, `0.001`,
    /// `1e-7`, `1.5e20`) and where the point goes among them.
    fn of(text: &str) -> (Self, i32) {
        let (mantissa, exponent) = match text.split_once(['e', 'E']) {
            Some((m, e)) => (m, e.parse::<i32>().unwrap_or(0)),
            None => (text, 0),
        };
        let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
        let mut d = Self { bytes: [0; 40], len: 0 };
        let mut point = whole.len() as i32 + exponent;
        for &b in whole.as_bytes().iter().chain(fraction.as_bytes()) {
            if d.len == 0 && b == b'0' {
                point -= 1;
            } else if d.len < d.bytes.len() {
                d.bytes[d.len] = b;
                d.len += 1;
            }
        }
        while d.len > 0 && d.bytes[d.len - 1] == b'0' {
            d.len -= 1;
        }
        (d, point)
    }

    fn as_bytes(&self) -> &[u8] {
        &self.bytes[..self.len]
    }

    fn last(&self) -> Option<u8> {
        self.as_bytes().last().copied()
    }

    /// Adds one in the last place, returning whether that made it a digit
    /// longer (999 to 1000, kept as 1).
    fn round_up(&mut self) -> bool {
        for i in (0..self.len).rev() {
            if self.bytes[i] == b'9' {
                self.bytes[i] = b'0';
            } else {
                self.bytes[i] += 1;
                while self.len > 0 && self.bytes[self.len - 1] == b'0' {
                    self.len -= 1;
                }
                return false;
            }
        }
        self.bytes[0] = b'1';
        self.len = 1;
        true
    }
}

/// A union's drawn shape, from its `MeshData`. None for a published union,
/// whose shape is kept online rather than in the file.
pub fn union_graphics(bytes: &[u8]) -> Option<Triangles> {
    let mut t = Triangles::default();
    match rbx_mesh::read_union_graphics_versioned(std::io::Cursor::new(bytes)).ok()? {
        UnionGraphics::CSGK(_) => return None,
        UnionGraphics::V2(m) => {
            let v = &m.mesh.vertices;
            t.normals = v.iter().map(|v| v.norm).collect();
            t.uvs = v.iter().map(|v| v.tex).collect();
            let positions: Vec<_> = v.iter().map(|v| v.pos).collect();
            t.add_indexed(&positions, m.mesh.faces.iter().map(|f| [f[0].0, f[1].0, f[2].0]));
        }
        UnionGraphics::V4(m) => {
            let v = &m.mesh.vertices;
            t.normals = v.iter().map(|v| v.norm).collect();
            t.uvs = v.iter().map(|v| v.tex).collect();
            let positions: Vec<_> = v.iter().map(|v| v.pos).collect();
            t.add_indexed(&positions, m.mesh.faces.iter().map(|f| [f[0].0, f[1].0, f[2].0]));
        }
        UnionGraphics::V5(m) => {
            if m.normals.len() == m.positions.len() {
                t.normals = m.normals.iter().map(|n| n.0).collect();
            }
            if m.tex.len() == m.positions.len() {
                t.uvs = m.tex.clone();
            }
            let faces = m.faces.indices.as_chunks::<3>().0.iter().copied();
            t.add_indexed(&m.positions, faces);
        }
    }
    (!t.is_empty()).then_some(t)
}

/// A union's collision shape, from its `PhysicsData`: one or more convex
/// pieces. Good enough to show the shape when the drawn one isn't in the file.
pub fn union_physics(bytes: &[u8]) -> Option<Triangles> {
    let mut t = Triangles::default();
    for p in union_pieces(bytes)? {
        t.add_indexed(&p.positions, p.corners.as_chunks::<3>().0.iter().copied());
    }
    (!t.is_empty()).then_some(t)
}

/// Each convex piece of a union's collision shape.
pub fn union_pieces(bytes: &[u8]) -> Option<Vec<Triangles>> {
    let mut out = Vec::new();
    let mut add = |positions: &[[f32; 3]], faces: &mut dyn Iterator<Item = [u32; 3]>| {
        let mut t = Triangles::default();
        t.add_indexed(positions, faces);
        if !t.is_empty() {
            out.push(t);
        }
    };
    let mut mesh = |m: &rbx_mesh::union_physics::Mesh| {
        add(&m.positions, &mut m.faces.iter().map(|f| [f[0].0, f[1].0, f[2].0]))
    };
    match rbx_mesh::read_union_physics_versioned(std::io::Cursor::new(bytes)).ok()? {
        UnionPhysics::CSGK(_) | UnionPhysics::Block(_) => return None,
        UnionPhysics::V3(p) => p.meshes.iter().for_each(&mut mesh),
        UnionPhysics::V5(p) => p.meshes.iter().for_each(&mut mesh),
        UnionPhysics::V6(p) => mesh(&p.mesh),
        UnionPhysics::V7(p) => p.meshes.iter().for_each(&mut mesh),
        UnionPhysics::V8(p) => {
            for hull in p.mesh.hulls.iter_hulls() {
                add(hull.positions, &mut hull.faces.iter().copied());
            }
        }
    }
    (!out.is_empty()).then_some(out)
}

/// A union's collision shape as .obj text with one `o` group per convex
/// piece, the way the engine reads a model's collision file.
pub fn union_collision(bytes: &[u8]) -> Option<String> {
    let mut pieces: Vec<Vec<[f32; 3]>> = Vec::new();
    let mut add = |m: &rbx_mesh::union_physics::Mesh| pieces.push(m.positions.clone());
    match rbx_mesh::read_union_physics_versioned(std::io::Cursor::new(bytes)).ok()? {
        UnionPhysics::CSGK(_) | UnionPhysics::Block(_) => return None,
        UnionPhysics::V3(p) => p.meshes.iter().for_each(&mut add),
        UnionPhysics::V5(p) => p.meshes.iter().for_each(&mut add),
        UnionPhysics::V6(p) => add(&p.mesh),
        UnionPhysics::V7(p) => p.meshes.iter().for_each(&mut add),
        UnionPhysics::V8(p) => {
            for hull in p.mesh.hulls.iter_hulls() {
                pieces.push(hull.positions.to_vec());
            }
        }
    }
    pieces.retain(|p| p.len() >= 4);
    if pieces.is_empty() {
        return None;
    }
    let mut out =
        String::from("# A union's collision shape, one convex piece per group, made by PlayLibre\n");
    let mut numbers = ryu::Buffer::new();
    for (i, piece) in pieces.iter().enumerate() {
        let _ = writeln!(out, "o piece{i}");
        for p in piece {
            out.push('v');
            for &v in p {
                out.push(' ');
                push_number(&mut out, &mut numbers, v);
            }
            out.push('\n');
        }
    }
    Some(out)
}

/// A file name for a made model that's the same whenever its contents are.
pub fn file_name(prefix: &str, text: &str) -> String {
    // FNV-1a: small, and the same on every computer.
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in text.bytes() {
        hash = (hash ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
    }
    format!("{prefix}-{hash:016x}.obj")
}

/// A corner wedge: a square base with its top at one corner (the +X, -Z
/// one), fitting a 1 × 1 × 1 box.
pub fn corner_wedge() -> String {
    "# A corner wedge, made by PlayLibre\n\
     v -0.5 -0.5 -0.5\nv 0.5 -0.5 -0.5\nv 0.5 -0.5 0.5\nv -0.5 -0.5 0.5\nv 0.5 0.5 -0.5\n\
     f 1 2 3\nf 1 3 4\nf 2 5 3\nf 1 5 2\nf 4 3 5\nf 1 4 5\n"
        .to_owned()
}

/// Adds a box from `lo` to `hi` to .obj text whose vertices so far number `count`.
fn add_box(out: &mut String, count: &mut u32, lo: [f32; 3], hi: [f32; 3]) {
    for y in [lo[1], hi[1]] {
        for z in [lo[2], hi[2]] {
            for x in [lo[0], hi[0]] {
                let _ = writeln!(out, "v {x} {y} {z}");
            }
        }
    }
    let b = *count;
    for f in [[1, 3, 4, 2], [5, 6, 8, 7], [1, 2, 6, 5], [3, 7, 8, 4], [1, 5, 7, 3], [2, 4, 8, 6]] {
        let _ = writeln!(out, "f {} {} {} {}", f[0] + b, f[1] + b, f[2] + b, f[3] + b);
    }
    *count += 8;
}

/// A truss `cells` 2-stud cells long on each side: bars along every
/// outside edge of the cells. Returns the model and its collision shape (a
/// solid box, so a truss can be stood on and climbed like one).
pub fn truss(cells: [u32; 3]) -> (String, String) {
    let n = cells.map(|c| c.clamp(1, 64));
    let size = n.map(|c| c as f32 * 2.0);
    let half = size.map(|s| s / 2.0);
    let bar = 0.18;
    let mut out = String::from("# A truss, made by PlayLibre\n");
    let mut count = 0;
    // An edge along `axis` at grid position (i, j) on the other two axes is
    // on the outside if either of those is at an end.
    for axis in 0..3 {
        let (a, b) = ((axis + 1) % 3, (axis + 2) % 3);
        for i in 0..=n[a] {
            for j in 0..=n[b] {
                let outside = i == 0 || i == n[a] || j == 0 || j == n[b];
                if !outside {
                    continue;
                }
                let mut lo = [0.0; 3];
                let mut hi = [0.0; 3];
                lo[axis] = -half[axis];
                hi[axis] = half[axis];
                for (k, at) in [(a, i), (b, j)] {
                    let p = -half[k] + at as f32 * 2.0;
                    lo[k] = (p - bar).max(-half[k]);
                    hi[k] = (p + bar).min(half[k]);
                }
                add_box(&mut out, &mut count, lo, hi);
            }
        }
    }
    let mut solid = String::from("# A truss's collision shape: a box\no box\n");
    let mut ignored = 0;
    add_box(&mut solid, &mut ignored, half.map(|h| -h), half);
    (out, solid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn obj_text_lists_corners_from_one() {
        let mut t = Triangles::default();
        t.add_indexed(&[[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]], [[0, 1, 2], [0, 1, 9]]);
        // The face pointing past the end is dropped.
        assert_eq!(t.corners, vec![0, 1, 2]);
        let obj = t.to_obj();
        assert!(obj.contains("v 1 0 0\n"), "{obj}");
        assert!(obj.ends_with("f 1 2 3\n"), "{obj}");
    }

    #[test]
    fn numbers_are_written_as_display_writes_them() {
        let mut buffer = ryu::Buffer::new();
        let mut check = |v: f32| {
            let mut ours = String::new();
            push_number(&mut ours, &mut buffer, v);
            assert_eq!(ours, format!("{v}"), "bits {:#x}", v.to_bits());
        };
        for v in [0.0, -0.0, 1.0, -1.0, 0.5, 1e-7, 1.5e20, 123456.78, f32::MIN_POSITIVE, f32::MAX, f32::MIN] {
            check(v);
        }
        for v in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 1e-45, 3.4028235e38, 0.1, 0.3, 100.0, 1e10] {
            check(v);
        }
        // Every exponent, with a spread of digits (a small random walk over the bits).
        let mut bits: u32 = 0x1234_5678;
        for _ in 0..2_000_000 {
            bits ^= bits << 13;
            bits ^= bits >> 17;
            bits ^= bits << 5;
            check(f32::from_bits(bits));
        }
        // Whole numbers and simple fractions, as models are full of.
        for i in -5000..5000 {
            check(i as f32);
            check(i as f32 / 8.0);
            check(i as f32 / 1000.0);
        }
    }

    /// Every f32 there is, on every core: takes some minutes.
    #[test]
    #[ignore]
    fn every_number_is_written_as_display_writes_it() {
        let cores = std::thread::available_parallelism().map_or(1, |n| n.get()) as u64;
        let wrong: u64 = std::thread::scope(|scope| {
            let workers: Vec<_> = (0..cores)
                .map(|first| {
                    scope.spawn(move || {
                        let (mut buffer, mut ours, mut theirs) =
                            (ryu::Buffer::new(), String::new(), String::new());
                        let mut wrong = 0;
                        for bits in (first..=u64::from(u32::MAX)).step_by(cores as usize) {
                            let v = f32::from_bits(bits as u32);
                            ours.clear();
                            theirs.clear();
                            push_number(&mut ours, &mut buffer, v);
                            let _ = write!(theirs, "{v}");
                            if ours != theirs {
                                wrong += 1;
                            }
                        }
                        wrong
                    })
                })
                .collect();
            workers.into_iter().map(|w| w.join().unwrap()).sum()
        });
        assert_eq!(wrong, 0);
    }

    #[test]
    fn obj_text_is_the_same_as_before() {
        // The text written with `write!` before numbers were written by hand:
        // file names follow it, so it must not change.
        let mut t = Triangles::default();
        t.add_indexed(&[[0.1, -2.5, 1e-7], [123.456, 0.0, -0.0], [7.0, 1.5e20, 0.3333]], [[0, 1, 2]]);
        t.normals = vec![[0.0, 1.0, 0.0], [0.6, 0.8, 0.0], [-1.0, 0.0, 0.0]];
        t.uvs = vec![[0.25, 0.75], [1.0, 0.0], [0.1, 0.9]];
        let mut old = String::from("# Made by PlayLibre from an imported file\n");
        for p in &t.positions {
            let _ = writeln!(old, "v {} {} {}", p[0], p[1], p[2]);
        }
        for n in &t.normals {
            let _ = writeln!(old, "vn {} {} {}", n[0], n[1], n[2]);
        }
        for u in &t.uvs {
            let _ = writeln!(old, "vt {} {}", u[0], 1.0 - u[1]);
        }
        old.push_str("f 1/1/1 2/2/2 3/3/3\n");
        assert_eq!(t.to_obj(), old);
        t.uvs.clear();
        assert!(t.to_obj().ends_with("f 1//1 2//2 3//3\n"));
        t.normals.clear();
        assert!(t.to_obj().ends_with("f 1 2 3\n"));
    }

    #[test]
    fn names_follow_contents() {
        assert_eq!(file_name("union", "a"), file_name("union", "a"));
        assert_ne!(file_name("union", "a"), file_name("union", "b"));
        assert!(file_name("union", "a").ends_with(".obj"));
    }

    #[test]
    fn a_truss_is_bars_round_its_cells() {
        let (model, solid) = truss([1, 5, 1]);
        let boxes = model.lines().filter(|l| l.starts_with("f ")).count() / 6;
        // Four posts, then rings of four bars at each of the six levels.
        assert_eq!(boxes, 4 + 6 * 4);
        assert!(model.contains("v -1 -5 -1\n"), "{model}");
        assert_eq!(solid.lines().filter(|l| l.starts_with("v ")).count(), 8);
    }

    #[test]
    fn rubbish_is_not_a_union() {
        assert!(union_graphics(b"nothing here").is_none());
        assert!(union_physics(b"nothing here").is_none());
    }
}
