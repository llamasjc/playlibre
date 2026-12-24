//! Shapes a script makes from parts while a game plays (`UnionAsync`,
//! `SubtractAsync`, `IntersectAsync`). The shape is kept as a `MeshId`
//! holding how to make it again, so every computer builds the same one.

use std::sync::{Arc, Mutex};

use crate::Vec3;
use crate::csg::{self, Frame, Polygon, V3};

pub const PREFIX: &str = "csg:";
const DEEPEST: u32 = 8;
const MOST_PIECES: usize = 96;
const MOST_OPERANDS: usize = 256;
const KEPT: usize = 64;

type Solids = Arc<Vec<Vec<Polygon>>>;

static MADE: Mutex<Vec<(bool, String, Option<Solids>)>> = Mutex::new(Vec::new());

fn remembered(
    convex: bool,
    id: &str,
    depth: u32,
    make: impl FnOnce() -> Option<Vec<Vec<Polygon>>>,
) -> Option<Solids> {
    {
        let mut made = MADE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(i) = made.iter().position(|(c, m, _)| *c == convex && m == id) {
            let hit = made.remove(i);
            let out = hit.2.clone();
            made.push(hit);
            return out;
        }
    }
    let out = make().map(Arc::new);
    if out.is_none() && depth > 0 {
        return None;
    }
    let mut made = MADE.lock().unwrap_or_else(|e| e.into_inner());
    if made.len() >= KEPT {
        made.remove(0);
    }
    made.push((convex, id.to_owned(), out.clone()));
    out
}

fn made_solids(id: &str, depth: u32) -> Option<Solids> {
    remembered(false, id, depth, || {
        let (op, inner) = decode(id)?;
        solids(op, &inner, depth)
    })
}

fn made_pieces(id: &str, depth: u32) -> Option<Solids> {
    remembered(true, id, depth, || {
        let (op, inner) = decode(id)?;
        convex(op, &inner, depth)
    })
}

/// Parts bigger than this many studs, or further apart, aren't joined or cut.
const FURTHEST: f64 = 1.0e6;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Union,
    Subtract,
    Intersect,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Shape {
    Ball,
    Block,
    Cylinder,
    Wedge,
    CornerWedge,
    Made(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Operand {
    pub shape: Shape,
    pub negative: bool,
    pub size: V3,
    pub frame: Frame,
}

/// A made shape: its `MeshId`, and its middle and size in the space the
/// operands were given in.
#[derive(Debug, Clone, PartialEq)]
pub struct Made {
    pub mesh_id: String,
    pub centre: V3,
    pub size: V3,
}

/// A part's placement from its position and orientation in degrees (Y, then X, then Z).
pub fn frame_of(pos: Vec3, degrees: Vec3) -> Frame {
    let (sx, cx) = f64::from(degrees.x).to_radians().sin_cos();
    let (sy, cy) = f64::from(degrees.y).to_radians().sin_cos();
    let (sz, cz) = f64::from(degrees.z).to_radians().sin_cos();
    let ry = [V3::new(cy, 0.0, -sy), V3::new(0.0, 1.0, 0.0), V3::new(sy, 0.0, cy)];
    let rx = [V3::new(1.0, 0.0, 0.0), V3::new(0.0, cx, sx), V3::new(0.0, -sx, cx)];
    let rz = [V3::new(cz, sz, 0.0), V3::new(-sz, cz, 0.0), V3::new(0.0, 0.0, 1.0)];
    let apply = |m: &[V3; 3], v: V3| m[0] * v.x + m[1] * v.y + m[2] * v.z;
    let col = |v: V3| apply(&ry, apply(&rx, apply(&rz, v)));
    Frame {
        x: col(V3::new(1.0, 0.0, 0.0)),
        y: col(V3::new(0.0, 1.0, 0.0)),
        z: col(V3::new(0.0, 0.0, 1.0)),
        at: V3::new(f64::from(pos.x), f64::from(pos.y), f64::from(pos.z)),
    }
}

/// `frame` seen from `from`.
pub fn relative(from: &Frame, frame: &Frame) -> Frame {
    let back = |v: V3| V3::new(from.x.dot(v), from.y.dot(v), from.z.dot(v));
    Frame { x: back(frame.x), y: back(frame.y), z: back(frame.z), at: back(frame.at - from.at) }
}

/// Makes the shape: `operands[0]` is the part asked, the rest the others.
pub fn make(op: Op, operands: Vec<Operand>) -> Option<Made> {
    if operands.is_empty() || operands.len() > MOST_OPERANDS {
        return None;
    }
    // (A script can make parts of any size, or send them off to NaN.)
    let sane = |v: V3| [v.x, v.y, v.z].iter().all(|n| n.abs() <= FURTHEST);
    if !operands.iter().all(|o| sane(o.size) && sane(o.frame.at) && sane(o.frame.x)) {
        return None;
    }
    let drawn = solids(op, &operands, 0)?;
    let (lo, hi) = csg::bounds(&drawn.concat())?;
    let centre = (lo + hi) * 0.5;
    let size = hi - lo;
    if !(size.x > 0.0 && size.y > 0.0 && size.z > 0.0) {
        return None;
    }
    let moved: Vec<Operand> = operands
        .into_iter()
        .map(|mut o| {
            o.frame.at = o.frame.at - centre;
            o
        })
        .collect();
    Some(Made { mesh_id: encode(op, &moved), centre, size })
}

/// The drawn shape a `MeshId` from [`make`] means, round its middle.
pub fn drawn(mesh_id: &str) -> Option<Vec<Polygon>> {
    let out: Vec<Polygon> = made_solids(mesh_id, 0)?.concat();
    (!out.is_empty()).then_some(out)
}

/// The convex pieces a `MeshId` from [`make`] collides as, as their
/// corners (in the same space as [`drawn`]). None when it would take too
/// many.
pub fn pieces(mesh_id: &str) -> Option<Vec<Vec<V3>>> {
    let pieces = made_pieces(mesh_id, 0)?;
    let out: Vec<Vec<V3>> = pieces
        .iter()
        .map(|p| p.iter().flat_map(|q| q.vertices.iter().map(|v| v.pos)).collect::<Vec<_>>())
        .filter(|p: &Vec<V3>| p.len() >= 4)
        .collect();
    (!out.is_empty()).then_some(out)
}

fn primitive(shape: &Shape, size: V3, frame: &Frame, coarse: bool) -> Option<Vec<Polygon>> {
    Some(match shape {
        Shape::Ball if coarse => csg::ball_with(size, frame, 8, 4),
        Shape::Ball => csg::ball(size, frame),
        Shape::Cylinder if coarse => csg::cylinder_with(size, frame, 12),
        Shape::Cylinder => csg::cylinder(size, frame),
        Shape::Wedge => csg::wedge(size, frame),
        Shape::CornerWedge => csg::corner_wedge(size, frame),
        Shape::Block => csg::block(size, frame),
        Shape::Made(_) => return None,
    })
}

/// A made shape inside another, stretched from its own size to `size`.
fn placed(inner: Vec<Vec<Polygon>>, own: V3, size: V3, frame: &Frame) -> Vec<Vec<Polygon>> {
    let scale = V3::new(size.x / own.x.max(1e-9), size.y / own.y.max(1e-9), size.z / own.z.max(1e-9));
    inner.into_iter().map(|s| csg::transform(s, scale, frame)).filter(|s| !s.is_empty()).collect()
}

fn operand_solids(o: &Operand, depth: u32) -> Option<Vec<Vec<Polygon>>> {
    match &o.shape {
        Shape::Made(id) => {
            let made = made_solids(id, depth + 1)?;
            let (lo, hi) = csg::bounds(&made.concat())?;
            Some(placed(made.to_vec(), hi - lo, o.size, &o.frame))
        }
        shape => Some(vec![primitive(shape, o.size, &o.frame, false)?]),
    }
}

fn operand_pieces(o: &Operand, depth: u32) -> Option<Vec<Vec<Polygon>>> {
    match &o.shape {
        Shape::Made(id) => {
            let (lo, hi) = csg::bounds(&made_solids(id, depth + 1)?.concat())?;
            Some(placed(made_pieces(id, depth + 1)?.to_vec(), hi - lo, o.size, &o.frame))
        }
        shape => Some(vec![primitive(shape, o.size, &o.frame, true)?]),
    }
}

/// Which operands are kept, and which cut: (kept, cuts, intersected with).
fn roles(op: Op, operands: &[Operand]) -> (Vec<&Operand>, Vec<&Operand>, Vec<&Operand>) {
    let (first, rest) = operands.split_first().expect("operands");
    match op {
        Op::Union => (
            operands.iter().filter(|o| !o.negative).collect(),
            operands.iter().filter(|o| o.negative).collect(),
            Vec::new(),
        ),
        Op::Subtract => (vec![first], rest.iter().collect(), Vec::new()),
        Op::Intersect => (
            vec![first],
            rest.iter().filter(|o| o.negative).collect(),
            rest.iter().filter(|o| !o.negative).collect(),
        ),
    }
}

fn solids(op: Op, operands: &[Operand], depth: u32) -> Option<Vec<Vec<Polygon>>> {
    if depth > DEEPEST || operands.is_empty() {
        return None;
    }
    let (kept, cuts, with) = roles(op, operands);
    let mut acc: Vec<Vec<Polygon>> = Vec::new();
    for o in kept {
        acc.extend(operand_solids(o, depth)?);
    }
    for o in with {
        let other = operand_solids(o, depth)?;
        acc = acc
            .iter()
            .flat_map(|a| other.iter().map(|b| csg::intersect(a.clone(), b.clone())))
            .filter(|s| !s.is_empty())
            .collect();
    }
    let mut cut: Vec<Vec<Polygon>> = Vec::new();
    for o in cuts {
        cut.extend(operand_solids(o, depth)?);
    }
    Some(acc.into_iter().map(|s| csg::subtract_all(s, &cut)).filter(|s| !s.is_empty()).collect())
}

fn overlap(a: &[Polygon], b: &[Polygon]) -> bool {
    match (csg::bounds(a), csg::bounds(b)) {
        (Some(a), Some(b)) => {
            a.0.x < b.1.x && b.0.x < a.1.x && a.0.y < b.1.y && b.0.y < a.1.y && a.0.z < b.1.z && b.0.z < a.1.z
        }
        _ => false,
    }
}

fn solid_enough(p: &[Polygon]) -> bool {
    csg::volume(p).abs() > 1e-6
}

/// What's left of convex `piece` outside convex `cut`, in convex pieces.
fn minus(piece: Vec<Polygon>, cut: &[Polygon]) -> Vec<Vec<Polygon>> {
    if !overlap(&piece, cut) {
        return vec![piece];
    }
    let mut out = Vec::new();
    let mut rest = piece;
    for (n, w) in csg::planes(cut) {
        let (front, back) = csg::cut(&rest, n, w);
        if !front.is_empty() && solid_enough(&front) {
            out.push(front);
        }
        rest = back;
        if rest.is_empty() {
            break;
        }
    }
    out
}

/// What's inside both convex `a` and convex `b`.
fn within(a: Vec<Polygon>, b: &[Polygon]) -> Option<Vec<Polygon>> {
    if !overlap(&a, b) {
        return None;
    }
    let mut rest = a;
    for (n, w) in csg::planes(b) {
        rest = csg::cut(&rest, n, w).1;
        if rest.is_empty() {
            return None;
        }
    }
    solid_enough(&rest).then_some(rest)
}

fn convex(op: Op, operands: &[Operand], depth: u32) -> Option<Vec<Vec<Polygon>>> {
    if depth > DEEPEST || operands.is_empty() {
        return None;
    }
    let (kept, cuts, with) = roles(op, operands);
    let mut acc: Vec<Vec<Polygon>> = Vec::new();
    for o in kept {
        acc.extend(operand_pieces(o, depth)?);
    }
    for o in with {
        let other = operand_pieces(o, depth)?;
        acc = acc.iter().flat_map(|a| other.iter().filter_map(|b| within(a.clone(), b))).collect();
    }
    for o in cuts {
        for c in operand_pieces(o, depth)? {
            acc = acc.into_iter().flat_map(|p| minus(p, &c)).collect();
            if acc.len() > MOST_PIECES {
                return None;
            }
        }
    }
    (acc.len() <= MOST_PIECES).then_some(acc)
}

const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

fn to_text(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 4 / 3 + 4);
    for chunk in bytes.chunks(3) {
        let n = chunk.iter().enumerate().fold(0u32, |n, (i, b)| n | u32::from(*b) << (16 - 8 * i));
        for i in 0..=chunk.len() {
            out.push(LETTERS[(n >> (18 - 6 * i) & 63) as usize] as char);
        }
    }
    out
}

fn from_text(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let (mut n, mut bits) = (0u32, 0u32);
    for c in text.bytes() {
        let v = LETTERS.iter().position(|l| *l == c)? as u32;
        n = n << 6 | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((n >> bits & 255) as u8);
        }
    }
    Some(out)
}

fn encode(op: Op, operands: &[Operand]) -> String {
    let mut b = vec![1u8, op as u8];
    b.extend((operands.len() as u16).to_le_bytes());
    let num = |b: &mut Vec<u8>, v: f64| b.extend((v as f32).to_le_bytes());
    for o in operands {
        let code = match o.shape {
            Shape::Ball => 0,
            Shape::Block => 1,
            Shape::Cylinder => 2,
            Shape::Wedge => 3,
            Shape::CornerWedge => 4,
            Shape::Made(_) => 5,
        };
        b.push(code);
        b.push(u8::from(o.negative));
        for v in [o.size, o.frame.x, o.frame.y, o.frame.z, o.frame.at] {
            for c in [v.x, v.y, v.z] {
                num(&mut b, c);
            }
        }
        if let Shape::Made(id) = &o.shape {
            b.extend((id.len() as u32).to_le_bytes());
            b.extend(id.as_bytes());
        }
    }
    format!("{PREFIX}{}", to_text(&b))
}

fn decode(mesh_id: &str) -> Option<(Op, Vec<Operand>)> {
    let b = from_text(mesh_id.trim().strip_prefix(PREFIX)?)?;
    let mut at = 0usize;
    let mut take = |n: usize| -> Option<&[u8]> {
        let s = b.get(at..at + n)?;
        at += n;
        Some(s)
    };
    if take(1)? != [1] {
        return None;
    }
    let op = match take(1)?[0] {
        0 => Op::Union,
        1 => Op::Subtract,
        2 => Op::Intersect,
        _ => return None,
    };
    let count = u16::from_le_bytes(take(2)?.try_into().ok()?) as usize;
    if count == 0 || count > MOST_OPERANDS {
        return None;
    }
    let mut operands = Vec::with_capacity(count);
    for _ in 0..count {
        let code = take(1)?[0];
        let negative = take(1)?[0] != 0;
        let mut v = [V3::default(); 5];
        for slot in &mut v {
            let mut c = [0.0f64; 3];
            for x in &mut c {
                let f = f32::from_le_bytes(take(4)?.try_into().ok()?);
                if !f.is_finite() {
                    return None;
                }
                *x = f64::from(f);
            }
            *slot = V3::new(c[0], c[1], c[2]);
        }
        let shape = match code {
            0 => Shape::Ball,
            1 => Shape::Block,
            2 => Shape::Cylinder,
            3 => Shape::Wedge,
            4 => Shape::CornerWedge,
            5 => {
                let len = u32::from_le_bytes(take(4)?.try_into().ok()?) as usize;
                Shape::Made(String::from_utf8(take(len)?.to_vec()).ok()?)
            }
            _ => return None,
        };
        operands.push(Operand {
            shape,
            negative,
            size: v[0],
            frame: Frame { x: v[1], y: v[2], z: v[3], at: v[4] },
        });
    }
    Some((op, operands))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(x: f64, y: f64, z: f64) -> Frame {
        Frame { at: V3::new(x, y, z), ..Frame::IDENTITY }
    }

    fn block(size: f64, frame: Frame, negative: bool) -> Operand {
        Operand { shape: Shape::Block, negative, size: V3::new(size, size, size), frame }
    }

    #[test]
    fn a_union_covers_both_parts() {
        let made =
            make(Op::Union, vec![block(2.0, at(0.0, 0.0, 0.0), false), block(2.0, at(3.0, 0.0, 0.0), false)])
                .unwrap();
        assert!((made.size - V3::new(5.0, 2.0, 2.0)).length() < 1e-6);
        assert!((made.centre - V3::new(1.5, 0.0, 0.0)).length() < 1e-6);
        let (lo, hi) = csg::bounds(&drawn(&made.mesh_id).unwrap()).unwrap();
        assert!((hi - lo - made.size).length() < 1e-4);
        assert!(((lo + hi) * 0.5).length() < 1e-4);
        assert_eq!(pieces(&made.mesh_id).unwrap().len(), 2);
    }

    #[test]
    fn enormous_and_lost_parts_are_not_joined() {
        for size in [1.0e12, f64::NAN, f64::INFINITY] {
            assert!(
                make(
                    Op::Union,
                    vec![block(2.0, at(0.0, 0.0, 0.0), false), block(size, at(0.0, 0.0, 0.0), false)]
                )
                .is_none()
            );
            assert!(
                make(
                    Op::Union,
                    vec![block(2.0, at(0.0, 0.0, 0.0), false), block(2.0, at(size, 0.0, 0.0), false)]
                )
                .is_none()
            );
        }
    }

    #[test]
    fn a_subtraction_carves_a_hole() {
        let made = make(
            Op::Subtract,
            vec![block(4.0, Frame::IDENTITY, false), block(2.0, at(0.0, 2.0, 0.0), false)],
        )
        .unwrap();
        let v = csg::volume(&drawn(&made.mesh_id).unwrap());
        assert!((v - (64.0 - 4.0)).abs() < 1e-3, "{v}");
        let pieces = pieces(&made.mesh_id).unwrap();
        assert!(pieces.len() >= 4);
        let notch = V3::new(0.0, 1.5 - made.centre.y, 0.0);
        for p in &pieces {
            let lo = p
                .iter()
                .fold(V3::new(1e9, 1e9, 1e9), |a, b| V3::new(a.x.min(b.x), a.y.min(b.y), a.z.min(b.z)));
            let hi = p
                .iter()
                .fold(V3::new(-1e9, -1e9, -1e9), |a, b| V3::new(a.x.max(b.x), a.y.max(b.y), a.z.max(b.z)));
            let inside = notch.x > lo.x + 1e-6
                && notch.x < hi.x - 1e-6
                && notch.z > lo.z + 1e-6
                && notch.z < hi.z - 1e-6
                && notch.y > lo.y + 1e-6
                && notch.y < hi.y - 1e-6;
            assert!(!inside, "{lo:?} {hi:?}");
        }
    }

    #[test]
    fn an_intersection_keeps_the_overlap() {
        let made = make(
            Op::Intersect,
            vec![block(4.0, Frame::IDENTITY, false), block(4.0, at(2.0, 0.0, 0.0), false)],
        )
        .unwrap();
        assert!((made.size - V3::new(2.0, 4.0, 4.0)).length() < 1e-6);
        let v = csg::volume(&drawn(&made.mesh_id).unwrap());
        assert!((v - 32.0).abs() < 1e-3, "{v}");
    }

    #[test]
    fn unions_nest() {
        let inner =
            make(Op::Union, vec![block(2.0, Frame::IDENTITY, false), block(2.0, at(2.0, 0.0, 0.0), false)])
                .unwrap();
        let nested = Operand {
            shape: Shape::Made(inner.mesh_id),
            negative: false,
            size: inner.size,
            frame: Frame::IDENTITY,
        };
        let made = make(Op::Union, vec![nested, block(2.0, at(0.0, 3.0, 0.0), false)]).unwrap();
        assert!((made.size - V3::new(4.0, 5.0, 2.0)).length() < 1e-5);
        assert!(drawn(&made.mesh_id).is_some());
        assert_eq!(pieces(&made.mesh_id).unwrap().len(), 3);
    }

    #[test]
    fn frames_turn_like_parts() {
        let f = frame_of(Vec3::new(0.0, 0.0, 0.0), Vec3::new(0.0, 90.0, 0.0));
        assert!((f.x - V3::new(0.0, 0.0, -1.0)).length() < 1e-9);
        let back = relative(&f, &f);
        assert!((back.x - V3::new(1.0, 0.0, 0.0)).length() < 1e-9);
    }

    #[test]
    fn junk_is_refused() {
        assert!(drawn("csg:").is_none());
        assert!(drawn("csg:!!").is_none());
        assert!(drawn("rock.obj").is_none());
    }
}

pub const TRIANGLES: &str = "tris:";
const MOST_TRIANGLES: usize = 20_000;
const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// A `MeshId` holding the triangles themselves, nine numbers (three corners) each.
pub fn triangles_id(corners: &[f32]) -> Option<String> {
    pack(TRIANGLES, corners, 9)
}

/// The corners a `MeshId` from [`triangles_id`] holds.
pub fn triangles(mesh_id: &str) -> Option<Vec<f32>> {
    unpack(mesh_id.strip_prefix(TRIANGLES)?, 9)
}

pub const SHADED: &str = "tris8:";

pub fn shaded_id(corners: &[f32]) -> Option<String> {
    pack(SHADED, corners, 24)
}

pub fn shaded(mesh_id: &str) -> Option<Vec<f32>> {
    unpack(mesh_id.strip_prefix(SHADED)?, 24)
}

fn pack(prefix: &str, corners: &[f32], per: usize) -> Option<String> {
    if corners.is_empty() || !corners.len().is_multiple_of(per) || corners.len() / per > MOST_TRIANGLES {
        return None;
    }
    let bytes: Vec<u8> = corners.iter().flat_map(|f| f.to_le_bytes()).collect();
    let mut out = String::with_capacity(prefix.len() + bytes.len().div_ceil(3) * 4);
    out.push_str(prefix);
    for chunk in bytes.chunks(3) {
        let n = chunk.iter().enumerate().fold(0u32, |n, (i, b)| n | u32::from(*b) << (16 - 8 * i));
        for i in 0..=chunk.len() {
            out.push(B64[(n >> (18 - 6 * i) & 63) as usize] as char);
        }
    }
    Some(out)
}

fn unpack(text: &str, per: usize) -> Option<Vec<f32>> {
    let text = text.as_bytes();
    let mut bytes = Vec::with_capacity(text.len() * 3 / 4);
    for chunk in text.chunks(4) {
        let mut n = 0u32;
        for (i, c) in chunk.iter().enumerate() {
            let v = B64.iter().position(|b| b == c)? as u32;
            n |= v << (18 - 6 * i);
        }
        for i in 0..chunk.len().saturating_sub(1) {
            bytes.push((n >> (16 - 8 * i)) as u8);
        }
    }
    if bytes.len() % (per * 4) != 0 || bytes.is_empty() {
        return None;
    }
    let out: Vec<f32> = bytes.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect();
    out.iter().all(|f| f.is_finite()).then_some(out)
}

#[cfg(test)]
mod triangle_tests {
    #[test]
    fn triangles_come_back() {
        let corners = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.5, -2.25];
        let id = super::triangles_id(&corners).unwrap();
        assert_eq!(super::triangles(&id).unwrap(), corners);
        assert!(super::triangles_id(&corners[..8]).is_none());
        let shaded: Vec<f32> = (0..24).map(|i| i as f32 / 4.0).collect();
        let id = super::shaded_id(&shaded).unwrap();
        assert_eq!(super::shaded(&id).unwrap(), shaded);
        assert!(super::triangles(&id).is_none());
    }
}
