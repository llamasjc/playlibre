//! Shapes swept through the world: a block, a ball or a part's own shape
//! moved in a straight line until it meets a part or terrain.

use crate::geometry::{PartIndex, RayHit};
use crate::voxels::{CELL, Voxels};
use crate::{InstanceId, InstanceTree, PartShape, Property, Rotation, Vec3};

/// Closer than this, two shapes touch.
const TOUCHING: f64 = 1e-3;
/// Most terrain looked through for one cast, in cells.
const MOST_CELLS: f32 = 200_000.0;

/// Numbers with room to spare: parts can be far out and thin.
#[derive(Clone, Copy, Debug)]
struct V([f64; 3]);

impl V {
    fn of(v: Vec3) -> V {
        V([v.x.into(), v.y.into(), v.z.into()])
    }
    fn to(self) -> Vec3 {
        Vec3::new(self.0[0] as f32, self.0[1] as f32, self.0[2] as f32)
    }
    fn plus(self, o: V, times: f64) -> V {
        V(std::array::from_fn(|i| self.0[i] + o.0[i] * times))
    }
    fn minus(self, o: V) -> V {
        self.plus(o, -1.0)
    }
    fn dot(self, o: V) -> f64 {
        (0..3).map(|i| self.0[i] * o.0[i]).sum()
    }
}

/// A solid shape somewhere in the world.
#[derive(Debug, Clone, Copy)]
pub struct Solid {
    shape: PartShape,
    center: Vec3,
    rot: Rotation,
    half: Vec3,
}

impl Solid {
    pub fn block(center: Vec3, rot: Rotation, size: Vec3) -> Solid {
        let half = Vec3::new(size.x.abs(), size.y.abs(), size.z.abs()) / 2.0;
        Solid { shape: PartShape::Block, center, rot, half }
    }

    pub fn ball(center: Vec3, radius: f32) -> Solid {
        let r = radius.abs();
        Solid { shape: PartShape::Ball, center, rot: Rotation::IDENTITY, half: Vec3::new(r, r, r) }
    }

    /// The shape of a part, where it is.
    pub fn of_part(tree: &InstanceTree, part: InstanceId) -> Option<Solid> {
        let center = tree.get_vec3(part, Property::Position)?;
        let size = tree.get_vec3(part, Property::Size)?;
        let shape = tree.part_shape(part);
        Some(Solid { shape, ..Solid::block(center, tree.turn(part), size) })
    }

    /// The ball around the middle that holds all of it.
    fn reach(&self) -> f32 {
        match self.shape {
            PartShape::Ball => self.half.x.min(self.half.y).min(self.half.z),
            _ => self.half.length(),
        }
    }

    /// The smallest upright box around it, from its middle.
    fn extent(&self) -> Vec3 {
        if self.shape == PartShape::Ball {
            let r = self.reach();
            return Vec3::new(r, r, r);
        }
        let abs = |v: Vec3| Vec3::new(v.x.abs(), v.y.abs(), v.z.abs());
        abs(self.rot.x) * self.half.x + abs(self.rot.y) * self.half.y + abs(self.rot.z) * self.half.z
    }

    /// The point furthest along `dir`, from `origin`.
    fn furthest(&self, dir: V, origin: V) -> V {
        let axes = [V::of(self.rot.x), V::of(self.rot.y), V::of(self.rot.z)];
        let half = V::of(self.half).0;
        let local: [f64; 3] = std::array::from_fn(|i| axes[i].dot(dir));
        let side = |v: f64| if v < 0.0 { -1.0 } else { 1.0 };
        let point = match self.shape {
            PartShape::Block => std::array::from_fn(|i| half[i] * side(local[i])),
            PartShape::Ball => {
                let r = half[0].min(half[1]).min(half[2]);
                let long = V(local).dot(V(local)).sqrt().max(1e-300);
                local.map(|v| v / long * r)
            }
            PartShape::Cylinder => {
                let r = half[1].min(half[2]);
                let long = local[1].hypot(local[2]);
                let round = if long > 1e-12 { r / long } else { 0.0 };
                [half[0] * side(local[0]), local[1] * round, local[2] * round]
            }
            // Full height at the back (+Z), down to nothing at the front.
            PartShape::Wedge => {
                let (low, back) = (-half[1], half[2]);
                let corners = [(low, -back), (low, back), (half[1], back)];
                let best = corners
                    .into_iter()
                    .max_by(|a, b| {
                        let along = |c: &(f64, f64)| c.0 * local[1] + c.1 * local[2];
                        along(a).total_cmp(&along(b))
                    })
                    .unwrap_or((low, back));
                [half[0] * side(local[0]), best.0, best.1]
            }
        };
        let middle = V::of(self.center).minus(origin);
        (0..3).fold(middle, |sum, i| sum.plus(axes[i], point[i]))
    }
}

/// A corner `p` of the difference of two shapes, and where on the second it is.
#[derive(Clone, Copy)]
struct Corner {
    p: V,
    b: V,
}

/// Up to four corners, with how much of each is in a point.
#[derive(Clone, Copy)]
struct Shares {
    corners: [Corner; 4],
    weights: [f64; 4],
    len: usize,
}

impl Shares {
    fn one(c: Corner) -> Shares {
        Shares { corners: [c; 4], weights: [1.0, 0.0, 0.0, 0.0], len: 1 }
    }

    fn point_on_b(&self) -> V {
        (0..self.len).fold(V([0.0; 3]), |sum, i| sum.plus(self.corners[i].b, self.weights[i]))
    }
}

/// The point nearest the origin on a point, line, triangle or tetrahedron,
/// as how much of each corner is in it. Tries every face, edge and corner
/// with the last corner in it (the one just found, which is nearer than
/// the rest): there are at most eight.
fn nearest(corners: &[Corner]) -> (Shares, V) {
    let mut best: Option<(Shares, V, f64)> = None;
    let newest = 1u32 << (corners.len() - 1);
    for mask in (1u32..1 << corners.len()).filter(|m| m & newest != 0) {
        let mut some = Shares { corners: [corners[0]; 4], weights: [0.0; 4], len: 0 };
        for (i, c) in corners.iter().enumerate() {
            if mask >> i & 1 == 1 {
                some.corners[some.len] = *c;
                some.len += 1;
            }
        }
        let Some(weights) = weights(&some.corners[..some.len]) else { continue };
        some.weights = weights;
        // (All the corners at once, inside a tetrahedron: they overlap.)
        let at = (0..some.len).fold(V([0.0; 3]), |sum, i| sum.plus(some.corners[i].p, weights[i]));
        let far = at.dot(at);
        if best.as_ref().is_none_or(|b| far < b.2 - 1e-18) {
            best = Some((some, at, far));
        }
    }
    let (parts, at, _) = best.unwrap_or_else(|| (Shares::one(corners[0]), corners[0].p, 0.0));
    (parts, at)
}

/// How much of each corner makes the point nearest the origin on the flat
/// (point, line, plane or space) through them, if that point is between them.
fn weights(corners: &[Corner]) -> Option<[f64; 4]> {
    let base = corners[0].p;
    let n = corners.len() - 1;
    let mut edges = [V([0.0; 3]); 3];
    for (e, c) in edges.iter_mut().zip(&corners[1..]) {
        *e = c.p.minus(base);
    }
    // Solve (edges · edges) w = -(edges · base) by elimination.
    let mut m = [[0.0f64; 4]; 3];
    for i in 0..n {
        for j in 0..n {
            m[i][j] = edges[i].dot(edges[j]);
        }
        m[i][3] = -edges[i].dot(base);
    }
    let scale = (0..n).map(|i| m[i][i]).fold(0.0, f64::max);
    for i in 0..n {
        let pivot = (i..n).max_by(|a, b| m[*a][i].abs().total_cmp(&m[*b][i].abs()))?;
        m.swap(i, pivot);
        if m[i][i].abs() <= scale * 1e-12 {
            return None;
        }
        let top = m[i];
        for (_, row) in m[..n].iter_mut().enumerate().filter(|(at, _)| *at != i) {
            let by = row[i] / top[i];
            for (x, t) in row.iter_mut().zip(top).skip(i) {
                *x -= by * t;
            }
        }
    }
    let mut out = [0.0; 4];
    for i in 0..n {
        out[i + 1] = m[i][3] / m[i][i];
    }
    out[0] = 1.0 - out.iter().sum::<f64>();
    out[..=n].iter().all(|w| *w >= -1e-12).then_some(out)
}

/// How far apart two shapes are, `a` moved by `offset`: the vector from the
/// nearest point of `b` to the nearest point of `a`, and that point of `b`.
/// `None` when they overlap. Everything is measured from `origin`.
#[cfg(test)]
fn gap(a: &Solid, offset: V, b: &Solid, origin: V) -> Option<(V, V)> {
    gap_from(a, offset, b, origin, V([1.0, 0.0, 0.0]), 0.0).map(|(apart, on_b, _)| (apart, on_b))
}

/// [`gap`], starting from the corner furthest along `start`, and how far
/// apart they are at least. The distance can be out by `slack` of how much
/// further apart than touching they are, and by `slack` of 1e-5 studs.
fn gap_from(a: &Solid, offset: V, b: &Solid, origin: V, start: V, slack: f64) -> Option<(V, V, f64)> {
    let corner = |dir: V| {
        let pa = a.furthest(dir, origin).plus(offset, 1.0);
        let pb = b.furthest(V([0.0; 3]).minus(dir), origin);
        Corner { p: pa.minus(pb), b: pb }
    };
    let first = corner(start);
    let mut simplex = [first; 4];
    let mut len = 1;
    let mut found = (Shares::one(first), first.p);
    for _ in 0..64 {
        let at = found.1;
        let far = at.dot(at);
        if far < TOUCHING * TOUCHING * 0.01 {
            return None;
        }
        let next = corner(V([0.0; 3]).minus(at));
        let long = far.sqrt();
        // No corner is nearer: this is the nearest point.
        if far - at.dot(next.p) <= (1e-7 * long).max(slack * (long - TOUCHING)).max(slack * 1e-5) * long {
            break;
        }
        simplex[len] = next;
        len += 1;
        let better = nearest(&simplex[..len]);
        if better.0.len == 4 {
            return None;
        }
        if better.1.dot(better.1) >= far {
            break;
        }
        len = better.0.len;
        simplex[..len].copy_from_slice(&better.0.corners[..len]);
        found = better;
    }
    let at = found.1;
    let least = at.dot(corner(V([0.0; 3]).minus(at)).p) / at.dot(at).sqrt();
    Some((at, found.0.point_on_b(), least))
}

/// Moves `a` along the unit vector `dir` until it meets `b`: how far it
/// goes, the outward normal of `b` there and the point they meet at. `None`
/// when they don't meet within `reach`, or overlap from the start.
fn sweep(a: &Solid, dir: Vec3, reach: f32, b: &Solid) -> Option<(f32, Vec3, Vec3)> {
    if a.shape == PartShape::Ball && matches!(b.shape, PartShape::Block | PartShape::Ball) {
        return sweep_ball(a, dir, reach, b);
    }
    sweep_hulls(a, dir, reach, b)
}

/// [`sweep`] for a ball against a block or a ball, worked out directly.
fn sweep_ball(a: &Solid, dir: Vec3, reach: f32, b: &Solid) -> Option<(f32, Vec3, Vec3)> {
    let r = f64::from(a.reach());
    let axes = [V::of(b.rot.x), V::of(b.rot.y), V::of(b.rot.z)];
    let half = if b.shape == PartShape::Ball {
        let rb = f64::from(b.reach());
        [rb, rb, rb]
    } else {
        V::of(b.half).0
    };
    let to = V::of(a.center).minus(V::of(b.center));
    let (o, d) = if b.shape == PartShape::Ball {
        (to, V::of(dir))
    } else {
        (V(axes.map(|x| x.dot(to))), V(axes.map(|x| x.dot(V::of(dir)))))
    };
    let nearest = |p: V| -> (V, V, f64) {
        if b.shape == PartShape::Ball {
            let long = p.dot(p).sqrt();
            let on = if long > 1e-300 { V(p.0.map(|v| v / long * half[0])) } else { V([0.0; 3]) };
            (on, p.minus(on), (long - half[0]).max(0.0))
        } else {
            let on = V(std::array::from_fn(|i| p.0[i].clamp(-half[i], half[i])));
            let off = p.minus(on);
            (on, off, off.dot(off).sqrt())
        }
    };
    let world = |v: V, point: bool| {
        let turned = if b.shape == PartShape::Ball {
            v
        } else {
            (0..3).fold(V([0.0; 3]), |sum, i| sum.plus(axes[i], v.0[i]))
        };
        if point { turned.plus(V::of(b.center), 1.0) } else { turned }
    };
    let met = |t: f64| {
        let (on, off, far) = nearest(o.plus(d, t));
        let normal = if far > 1e-300 { V(off.0.map(|v| v / far)) } else { V([0.0; 3]).minus(d) };
        Some((t as f32, world(normal, false).to(), world(on, true).to()))
    };
    let (_, off, far) = nearest(o);
    let apart = far - r;
    if apart < TOUCHING * 0.1 {
        return None;
    }
    if apart <= TOUCHING {
        let closing = -off.dot(d) / far;
        return if closing <= 1e-6 { None } else { met(0.0) };
    }
    let reach = f64::from(reach);
    let into_ball = |at: V| {
        let o = o.minus(at);
        let b = o.dot(d);
        let disc = b * b - (o.dot(o) - r * r);
        (disc >= 0.0).then(|| -b - disc.sqrt())
    };
    let mut first = f64::INFINITY;
    let mut take = |t: f64| {
        if t >= 0.0 && t < first {
            first = t;
        }
    };
    if b.shape == PartShape::Ball {
        let grown = half[0] + r;
        let bb = o.dot(d);
        let disc = bb * bb - (o.dot(o) - grown * grown);
        if disc >= 0.0 {
            take(-bb - disc.sqrt());
        }
    } else {
        let slack = 1e-9 * (half[0] + half[1] + half[2] + r);
        for i in 0..3 {
            let (j, k) = ((i + 1) % 3, (i + 2) % 3);
            if d.0[i].abs() > 1e-12 {
                for side in [-1.0, 1.0] {
                    if d.0[i] * side < 0.0 {
                        let t = (side * (half[i] + r) - o.0[i]) / d.0[i];
                        let p = o.plus(d, t);
                        if p.0[j].abs() <= half[j] + slack && p.0[k].abs() <= half[k] + slack {
                            take(t);
                        }
                    }
                }
            }
            let a2 = d.0[j] * d.0[j] + d.0[k] * d.0[k];
            if a2 > 1e-12 {
                for (sj, sk) in [(-1.0, -1.0), (-1.0, 1.0), (1.0, -1.0), (1.0, 1.0)] {
                    let (oj, ok) = (o.0[j] - sj * half[j], o.0[k] - sk * half[k]);
                    let b2 = oj * d.0[j] + ok * d.0[k];
                    let disc = b2 * b2 - a2 * (oj * oj + ok * ok - r * r);
                    if disc >= 0.0 {
                        let t = (-b2 - disc.sqrt()) / a2;
                        if (o.0[i] + d.0[i] * t).abs() <= half[i] + slack {
                            take(t);
                        }
                    }
                }
            }
        }
        for corner in 0..8 {
            let at = V(std::array::from_fn(|i| if corner >> i & 1 == 1 { half[i] } else { -half[i] }));
            if let Some(t) = into_ball(at) {
                take(t);
            }
        }
    }
    (first <= reach).then(|| met(first)).flatten()
}

/// [`sweep`] for any two shapes, a step at a time.
fn sweep_hulls(a: &Solid, dir: Vec3, reach: f32, b: &Solid) -> Option<(f32, Vec3, Vec3)> {
    let (origin, way, reach) = (V::of(a.center), V::of(dir), f64::from(reach));
    let mut gone = 0.0;
    let mut met = None;
    // Each step goes as far as the plane between the two allows, so it can
    // never pass through; flat sides meet after a step or two.
    for _ in 0..64 {
        let start = met.map_or(V::of(b.center - a.center), |(normal, _): (V, V)| V([0.0; 3]).minus(normal));
        let offset = V([0.0; 3]).plus(way, gone);
        let Some((apart, on_b, least)) = gap_from(a, offset, b, origin, start, 0.01) else { break };
        let far = apart.dot(apart).sqrt();
        let normal = V([0.0; 3]).plus(apart, 1.0 / far);
        let closing = -normal.dot(way);
        if far <= TOUCHING {
            // Side by side, or leaving: they only brush past each other.
            if closing <= 1e-6 {
                return None;
            }
            met = Some((normal, on_b));
            break;
        }
        if closing <= 1e-9 {
            return None;
        }
        met = Some((normal, on_b));
        // (Short by half of what counts as touching, to end up beside it.)
        gone += (least - TOUCHING * 0.5).max(0.0) / closing;
        if gone > reach {
            return None;
        }
    }
    let (normal, on_b) = met?;
    let left = TOUCHING * 0.5 / (-normal.dot(way)).max(0.05);
    Some(((gone + left).min(reach) as f32, normal.to(), on_b.plus(origin, 1.0).to()))
}

/// Sweeps `shape` along `direction` (whose length is how far) against
/// `parts`, those of them `keep` accepts, and returns the nearest hit:
/// `distance` is how far the shape went, `position` where it touched. Parts
/// it overlaps at the start aren't hit.
pub fn cast_against(
    tree: &InstanceTree,
    parts: impl IntoIterator<Item = InstanceId>,
    shape: &Solid,
    direction: Vec3,
    keep: impl Fn(InstanceId) -> bool,
) -> Option<RayHit> {
    let reach = direction.length();
    if !(reach > 0.0 && reach.is_finite()) {
        return None;
    }
    let dir = direction / reach;
    // Those it could meet, the nearest first.
    let mut near: Vec<(f32, InstanceId, Solid)> = parts
        .into_iter()
        .filter(|part| !tree.is_destroyed(*part).unwrap_or(true))
        .filter_map(|part| Some((part, Solid::of_part(tree, part)?)))
        .filter_map(|(part, solid)| {
            let to = solid.center - shape.center;
            let around = (solid.reach() + shape.reach()) * 1.001 + 0.01;
            let along = to.dot(dir);
            let aside = (to - dir * along).length();
            let first = along - around;
            (aside <= around && along >= -around && first <= reach).then_some((first, part, solid))
        })
        .collect();
    near.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut best: Option<RayHit> = None;
    for (first, part, solid) in near {
        let limit = best.map_or(reach, |b| b.distance);
        if first > limit {
            break;
        }
        if let Some((distance, normal, position)) = sweep(shape, dir, limit, &solid)
            && best.is_none_or(|b| distance < b.distance)
            && keep(part)
        {
            best = Some(RayHit { part, position, normal, distance });
        }
    }
    best
}

/// [`cast_against`] the parts in an index and, when `terrain` is given (the
/// terrain and its cells), the terrain.
pub fn shape_cast(
    tree: &InstanceTree,
    index: &PartIndex,
    terrain: Option<(InstanceId, &Voxels)>,
    shape: &Solid,
    direction: Vec3,
    keep: impl Fn(InstanceId) -> bool,
) -> Option<RayHit> {
    let end = shape.center + direction;
    let extent = shape.extent() + Vec3::ONE * 0.01;
    let low = |a: Vec3, b: Vec3| Vec3::new(a.x.min(b.x), a.y.min(b.y), a.z.min(b.z)) - extent;
    let high = |a: Vec3, b: Vec3| Vec3::new(a.x.max(b.x), a.y.max(b.y), a.z.max(b.z)) + extent;
    let candidates = index.near_box(low(shape.center, end), high(shape.center, end));
    let mut best = cast_against(tree, candidates, shape, direction, keep);
    let Some((id, voxels)) = terrain.filter(|(_, v)| !v.is_empty()) else { return best };
    let reach = direction.length();
    if !(reach > 0.0 && reach.is_finite()) {
        return best;
    }
    let dir = direction / reach;
    // A stretch at a time, so a long cast stops at the first ground it meets.
    let stretch = (shape.reach() * 2.0).max(CELL * 8.0);
    let mut from = 0.0;
    let mut looked = 0.0;
    while from < best.map_or(reach, |b| b.distance) {
        let to = (from + stretch).min(reach);
        let (a, b) = (shape.center + dir * from, shape.center + dir * to);
        let (lo, hi) = (low(a, b), high(a, b));
        let cells = (hi - lo) / CELL + Vec3::ONE;
        looked += cells.x * cells.y * cells.z;
        if looked > MOST_CELLS {
            break;
        }
        for (lo, hi) in voxels.boxes_in(lo, hi) {
            let cell = Solid::block((lo + hi) / 2.0, Rotation::IDENTITY, hi - lo);
            let limit = best.map_or(reach, |b| b.distance);
            if let Some((distance, normal, position)) = sweep(shape, dir, limit, &cell)
                && best.is_none_or(|b| distance < b.distance)
            {
                best = Some(RayHit { part: id, position, normal, distance });
            }
        }
        if best.is_some_and(|b| b.distance <= to) {
            break;
        }
        from = to;
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOWN: Vec3 = Vec3::new(0.0, -1.0, 0.0);

    fn turned(x: f32, y: f32, z: f32) -> Rotation {
        Rotation::from_orientation(Vec3::new(x, y, z))
    }

    #[track_caller]
    fn near(a: f32, b: f32) {
        assert!((a - b).abs() < 0.003, "{a} is not {b}");
    }

    #[test]
    fn a_block_stops_on_a_block() {
        let floor = Solid::block(Vec3::ZERO, Rotation::IDENTITY, Vec3::new(4.0, 4.0, 4.0));
        let falling = Solid::block(Vec3::new(1.0, 20.0, 0.0), Rotation::IDENTITY, Vec3::ONE);
        let (t, n, p) = sweep(&falling, DOWN, 50.0, &floor).unwrap();
        near(t, 17.5);
        near(n.y, 1.0);
        near(p.y, 2.0);
        assert!(sweep(&falling, DOWN, 17.0, &floor).is_none());
        // On its corner it goes less far, and still stands on the top.
        let falling = Solid::block(Vec3::new(1.0, 20.0, 0.0), turned(0.0, 0.0, 45.0), Vec3::ONE);
        let (t, n, p) = sweep(&falling, DOWN, 50.0, &floor).unwrap();
        near(t, 18.0 - 0.5f32.sqrt());
        near(n.y, 1.0);
        near(p.x, 1.0);
        // Past the side, or overlapping from the start: nothing.
        let past = Solid::block(Vec3::new(2.6, 20.0, 0.0), Rotation::IDENTITY, Vec3::ONE);
        assert!(sweep(&past, DOWN, 50.0, &floor).is_none());
        let inside = Solid::block(Vec3::new(0.0, 2.2, 0.0), Rotation::IDENTITY, Vec3::ONE);
        assert!(sweep(&inside, DOWN, 50.0, &floor).is_none());
    }

    #[test]
    fn a_ball_meets_faces_edges_balls_and_slopes() {
        let floor = Solid::block(Vec3::ZERO, Rotation::IDENTITY, Vec3::new(4.0, 4.0, 4.0));
        let (t, _, p) = sweep(&Solid::ball(Vec3::new(0.5, 20.0, 0.5), 1.0), DOWN, 50.0, &floor).unwrap();
        near(t, 17.0);
        near(p.x, 0.5);
        // Half over the edge: it touches the edge, and the normal leans out.
        let (t, n, p) = sweep(&Solid::ball(Vec3::new(2.6, 20.0, 0.0), 1.0), DOWN, 50.0, &floor).unwrap();
        near(t, 18.0 - 0.8);
        near(n.x, 0.6);
        near(p.x, 2.0);
        let ball = Solid::ball(Vec3::ZERO, 2.0);
        let (t, n, _) = sweep(&Solid::ball(Vec3::new(0.0, 20.0, 0.0), 1.0), DOWN, 50.0, &ball).unwrap();
        near(t, 17.0);
        near(n.y, 1.0);
        let ramp = Solid { shape: PartShape::Wedge, ..floor };
        let (t, n, _) = sweep(&Solid::ball(Vec3::new(0.0, 20.0, 0.0), 1.0), DOWN, 50.0, &ramp).unwrap();
        near(t, 20.0 - 2f32.sqrt());
        near(n.y, 0.5f32.sqrt());
        near(n.z, -(0.5f32.sqrt()));
    }

    #[test]
    fn stepping_finely_agrees() {
        // Against the slow way: moving a little at a time until they touch.
        let mut seed = 9u32;
        let mut next = move |low: f32, high: f32| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            low + (high - low) * (seed >> 16) as f32 / 65535.0
        };
        let shapes = [PartShape::Block, PartShape::Ball, PartShape::Cylinder, PartShape::Wedge];
        let mut hits = 0;
        for round in 0..200 {
            let mut solid = |at: Vec3, shape: PartShape| Solid {
                shape,
                ..Solid::block(
                    at,
                    turned(next(-90.0, 90.0), next(-180.0, 180.0), next(-180.0, 180.0)),
                    Vec3::new(next(0.5, 5.0), next(0.5, 5.0), next(0.5, 5.0)),
                )
            };
            let a = solid(Vec3::new(1000.0, 8.0, 0.0), shapes[round % 4]);
            let b = solid(Vec3::new(1001.0, 0.0, 0.5), shapes[round / 4 % 4]);
            let apart = |t: f32| gap(&a, V::of(DOWN * t), &b, V::of(a.center));
            if apart(0.0).is_none() {
                continue;
            }
            let slow = (0..1600).map(|i| i as f32 * 0.01).find(|t| apart(*t).is_none());
            let quick = sweep(&a, DOWN, 16.0, &b);
            match (slow, quick) {
                (Some(slow), Some((t, n, _))) => {
                    assert!((slow - t).abs() < 0.02, "round {round}: {slow} {t}");
                    near(n.length(), 1.0);
                    hits += 1;
                }
                (None, None) => {}
                // (Brushing past: the steps can miss that.)
                (None, Some((t, ..))) => assert!(apart(t).is_none_or(|g| g.0.dot(g.0) < 1e-4)),
                (Some(slow), None) => panic!("round {round}: missed what steps meet at {slow}"),
            }
        }
        assert!(hits > 100, "{hits}");
    }

    #[test]
    fn a_ball_sweeps_as_any_shape_does() {
        let mut seed = 5u32;
        let mut next = move |low: f32, high: f32| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            low + (high - low) * (seed >> 16) as f32 / 65535.0
        };
        let mut hits = 0;
        for round in 0..2000 {
            let shape = if round % 3 == 0 { PartShape::Ball } else { PartShape::Block };
            let size = if round % 7 == 0 {
                Vec3::new(next(100.0, 2000.0), next(0.5, 4.0), next(100.0, 2000.0))
            } else {
                Vec3::new(next(0.5, 8.0), next(0.5, 8.0), next(0.5, 8.0))
            };
            let at = Vec3::new(next(-500.0, 500.0), next(-50.0, 50.0), next(-500.0, 500.0));
            let rot = turned(next(-90.0, 90.0), next(-180.0, 180.0), next(-180.0, 180.0));
            let b = Solid { shape, ..Solid::block(at, rot, size) };
            let from = at + Vec3::new(next(-12.0, 12.0), next(-12.0, 12.0), next(-12.0, 12.0));
            let ball = Solid::ball(from, next(0.2, 4.0));
            let towards = (at + Vec3::new(next(-3.0, 3.0), next(-3.0, 3.0), next(-3.0, 3.0)) - from)
                .normalize_or_zero();
            if towards == Vec3::ZERO {
                continue;
            }
            match (sweep_ball(&ball, towards, 40.0, &b), sweep_hulls(&ball, towards, 40.0, &b)) {
                (Some((t, n, p)), Some((u, m, q))) => {
                    assert!(
                        (t - u).abs() < 0.001 / n.dot(towards).abs().max(0.01),
                        "round {round}: {t} {u} {}",
                        n.dot(towards)
                    );
                    assert!((n - m).length() < 0.02, "round {round}: {n:?} {m:?}");
                    assert!(
                        (p - q).length() < 0.02 * (1.0 + q.length() * 1e-3),
                        "round {round}: {p:?} {q:?}"
                    );
                    hits += 1;
                    let apart = |t: f32| gap(&ball, V::of(towards * t), &b, V::of(ball.center));
                    let back = 0.002 / n.dot(towards).abs().max(0.01);
                    assert!(apart(t).is_none_or(|g| g.0.dot(g.0) < 1e-7), "round {round}");
                    assert!(t < back || apart(t - back).is_some(), "round {round}");
                }
                (None, None) => {}
                (Some((t, n, _)), None) | (None, Some((t, n, _))) => {
                    assert!(n.dot(towards).abs() < 0.05 || t < 0.002, "round {round}: {t} {n:?}");
                }
            }
        }
        assert!(hits > 800, "{hits}");
    }
}
