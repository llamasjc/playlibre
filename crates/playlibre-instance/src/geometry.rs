//! Ray tests against the parts and terrain in a tree, for picking and
//! script raycasts, and overlap tests for finding the parts in a box, a
//! ball or another part.

use crate::{ClassKind, InstanceId, InstanceTree, PartShape, Property, PropertyValue, Rotation, Vec3};

/// Where a ray met a part.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RayHit {
    pub part: InstanceId,
    pub position: Vec3,
    /// The outward surface normal at the hit, in world space.
    pub normal: Vec3,
    pub distance: f32,
}

/// Casts a ray from `origin` along `direction` (whose length is the ray's
/// reach) against every part in the workspace that `keep` accepts, and
/// returns the nearest hit. Terrain is hit too (its `part` is the
/// terrain) if `keep` accepts it. Parts the ray starts inside are not hit.
pub fn raycast(
    tree: &InstanceTree,
    origin: Vec3,
    direction: Vec3,
    keep: impl Fn(InstanceId) -> bool,
) -> Option<RayHit> {
    let reach = direction.length();
    if reach <= 0.0 {
        return None;
    }
    let dir = direction / reach;
    let best = tree.with_part_index(|index| nearest_part(tree, index, origin, dir, reach, &keep));
    with_terrain(tree, origin, dir, reach, &keep, best)
}

pub fn raycast_close(
    tree: &InstanceTree,
    index: &PartIndex,
    origin: Vec3,
    direction: Vec3,
    keep: impl Fn(InstanceId) -> bool,
) -> Option<RayHit> {
    let reach = direction.length();
    if reach <= 0.0 {
        return None;
    }
    let dir = direction / reach;
    let best = nearest_part(tree, index, origin, dir, reach, &keep);
    with_terrain(tree, origin, dir, reach, &keep, best)
}

fn nearest_part(
    tree: &InstanceTree,
    index: &PartIndex,
    origin: Vec3,
    dir: Vec3,
    reach: f32,
    keep: &impl Fn(InstanceId) -> bool,
) -> Option<RayHit> {
    let mut best: Option<RayHit> = None;
    index.visit_ray_close(origin, dir, reach, |part, entered| {
        nearest_hit(tree, part, entered, origin, dir, reach, keep, &mut best)
    });
    best
}

fn with_terrain(
    tree: &InstanceTree,
    origin: Vec3,
    dir: Vec3,
    reach: f32,
    keep: &impl Fn(InstanceId) -> bool,
    mut best: Option<RayHit>,
) -> Option<RayHit> {
    if let Some(terrain) = tree.terrain().filter(|t| keep(*t))
        && let Ok(voxels) = tree.voxels(terrain)
        && let Some((t, normal, _)) = voxels.raycast(origin, dir, best.map_or(reach, |b| b.distance))
    {
        best = Some(RayHit { part: terrain, position: origin + dir * t, normal, distance: t });
    }
    best
}

/// Whether [`raycast`] would hit anything. Looks no further than the first
/// thing found in the way.
pub fn blocked(
    tree: &InstanceTree,
    origin: Vec3,
    direction: Vec3,
    keep: impl Fn(InstanceId) -> bool,
) -> bool {
    let reach = direction.length();
    if reach <= 0.0 {
        return false;
    }
    let dir = direction / reach;
    let mut hit = None;
    tree.visit_ray(origin, dir, reach, |part, entered| {
        nearest_hit(tree, part, entered, origin, dir, reach, &keep, &mut hit) && hit.is_none()
    });
    hit.is_some()
        || tree
            .terrain()
            .filter(|t| keep(*t))
            .and_then(|t| tree.voxels(t).ok())
            .is_some_and(|voxels| voxels.raycast(origin, dir, reach).is_some())
}

/// A ray from `origin` along the unit vector `dir` against one part: how
/// far along it hits, and the outward normal there.
pub fn ray_part(tree: &InstanceTree, part: InstanceId, origin: Vec3, dir: Vec3) -> Option<(f32, Vec3)> {
    ray_part_within(tree, part, origin, dir, f32::INFINITY)
}

/// [`ray_part`], which may leave out a hit further along than `most`.
fn ray_part_within(
    tree: &InstanceTree,
    part: InstanceId,
    origin: Vec3,
    dir: Vec3,
    most: f32,
) -> Option<(f32, Vec3)> {
    let pos = tree.get_vec3(part, Property::Position)?;
    let size = tree.get_vec3(part, Property::Size)?;
    // Most parts a ray is tried on are nowhere near it: when it passes the
    // ball round the part, how the part is turned doesn't matter.
    let to = pos - origin;
    let around = size.length() * 0.5 * 1.001 + 0.01 + to.length() * 1e-4;
    let along = to.dot(dir);
    if along < -around || along - around > most || to.cross(dir).length() > around {
        return None;
    }
    let shape = tree.part_shape(part);
    let rot = tree.turn(part);
    let inv = rot.transpose();
    let (t, local_normal) = ray_shape(shape, size / 2.0, inv.apply(origin - pos), inv.apply(dir))?;
    Some((t, rot.apply(local_normal)))
}

/// A region to look for parts in.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Region {
    /// A box: its middle, how it's turned, and half its size.
    Box { center: Vec3, rot: Rotation, half: Vec3 },
    /// A ball: its middle and radius.
    Ball { center: Vec3, radius: f32 },
}

impl Region {
    /// The smallest upright box around it: its lowest and highest corners.
    pub fn bounds(self) -> (Vec3, Vec3) {
        let reach = match self {
            Region::Box { rot, half, .. } => {
                let abs = |v: Vec3| Vec3::new(v.x.abs(), v.y.abs(), v.z.abs());
                abs(rot.x) * half.x + abs(rot.y) * half.y + abs(rot.z) * half.z
            }
            Region::Ball { radius, .. } => Vec3::new(radius, radius, radius),
        };
        let center = match self {
            Region::Box { center, .. } | Region::Ball { center, .. } => center,
        };
        (center - reach, center + reach)
    }

    /// The space `part` takes up: a ball for a ball part, else its box.
    pub fn of_part(tree: &InstanceTree, part: InstanceId) -> Option<Region> {
        let center = tree.get_vec3(part, Property::Position)?;
        let size = tree.get_vec3(part, Property::Size)?;
        if tree.part_shape(part) == PartShape::Ball {
            return Some(Region::Ball { center, radius: size.x.min(size.y).min(size.z) / 2.0 });
        }
        let rot = tree.turn(part);
        Some(Region::Box { center, rot, half: size / 2.0 })
    }

    /// Whether `point` is in it.
    pub fn holds(self, point: Vec3) -> bool {
        match self {
            Region::Box { center, rot, half } => {
                let local = rot.transpose().apply(point - center);
                local.x.abs() <= half.x.abs()
                    && local.y.abs() <= half.y.abs()
                    && local.z.abs() <= half.z.abs()
            }
            Region::Ball { center, radius } => (point - center).length() <= radius,
        }
    }

    /// The same region grown by `margin` on every side.
    pub fn grown(self, margin: f32) -> Region {
        match self {
            Region::Box { center, rot, half } => {
                Region::Box { center, rot, half: half + Vec3::new(margin, margin, margin) }
            }
            Region::Ball { center, radius } => Region::Ball { center, radius: radius + margin },
        }
    }

    /// Whether the two regions overlap (touching counts).
    pub fn overlaps(self, other: Region) -> bool {
        match (self, other) {
            (Region::Ball { center: a, radius: ra }, Region::Ball { center: b, radius: rb }) => {
                (a - b).length() <= ra + rb
            }
            (Region::Box { center, rot, half }, Region::Ball { center: c, radius })
            | (Region::Ball { center: c, radius }, Region::Box { center, rot, half }) => {
                // The nearest point of the box to the ball's middle.
                let local = rot.transpose().apply(c - center);
                let nearest = Vec3::new(
                    // (`abs`: a script can give a box a negative size, and
                    // `clamp` panics on bounds the wrong way round.)
                    local.x.max(-half.x.abs()).min(half.x.abs()),
                    local.y.max(-half.y.abs()).min(half.y.abs()),
                    local.z.max(-half.z.abs()).min(half.z.abs()),
                );
                (local - nearest).length() <= radius
            }
            (
                Region::Box { center: ca, rot: ra, half: ha },
                Region::Box { center: cb, rot: rb, half: hb },
            ) => boxes_overlap(ca, ra, ha, cb, rb, hb),
        }
    }
}

/// Two turned boxes overlap unless some axis separates them: one of either
/// box's three axes, or a cross product of one axis from each.
fn boxes_overlap(ca: Vec3, ra: Rotation, ha: Vec3, cb: Vec3, rb: Rotation, hb: Vec3) -> bool {
    let a = [ra.x, ra.y, ra.z];
    let b = [rb.x, rb.y, rb.z];
    let (ea, eb) = ([ha.x, ha.y, ha.z], [hb.x, hb.y, hb.z]);
    let gap = cb - ca;
    let apart = |axis: Vec3| {
        let reach = |axes: &[Vec3; 3], e: &[f32; 3]| {
            e[0] * axes[0].dot(axis).abs() + e[1] * axes[1].dot(axis).abs() + e[2] * axes[2].dot(axis).abs()
        };
        gap.dot(axis).abs() > reach(&a, &ea) + reach(&b, &eb) + 1e-4
    };
    let separates = |axis: Vec3| {
        let length = axis.length();
        length >= 1e-6 && apart(axis / length)
    };
    if a.into_iter().chain(b).any(apart) {
        return false;
    }
    ra == rb || !a.into_iter().flat_map(|i| b.into_iter().map(move |j| i.cross(j))).any(separates)
}

/// Every part in the workspace that `keep` accepts and that overlaps
/// `region`, judged by its box (or ball), at most `limit` of them.

/// What [`PartIndex::near_boxes_of`] works in, kept between calls.
#[derive(Default)]
struct NearScratch {
    spans: Vec<((i32, i32, i32), (i32, i32, i32))>,
    cells: Vec<(i32, i32, i32)>,
    marked: Vec<bool>,
    seen: Vec<u64>,
    stamp: u32,
}

#[cfg(test)]
fn parts_in(
    tree: &InstanceTree,
    region: Region,
    limit: usize,
    keep: impl Fn(InstanceId) -> bool,
) -> Vec<InstanceId> {
    let mut found = Vec::new();
    for part in tree.descendants_of_class(tree.workspace(), ClassKind::Part) {
        if found.len() >= limit {
            break;
        }
        if keep(part) && Region::of_part(tree, part).is_some_and(|r| r.overlaps(region)) {
            found.push(part);
        }
    }
    found
}

/// A ray against a shape centred on the origin: the distance and the normal.
fn ray_shape(shape: PartShape, half: Vec3, o: Vec3, d: Vec3) -> Option<(f32, Vec3)> {
    match shape {
        PartShape::Ball => ray_sphere(half.x.min(half.y).min(half.z), o, d),
        PartShape::Cylinder => ray_cylinder(half.x, half.y.min(half.z), o, d),
        PartShape::Block => ray_box(half, o, d),
        PartShape::Wedge => {
            let mut planes = box_planes(half).to_vec();
            // Drop the top and front faces; the slope replaces both.
            planes.retain(|(n, _)| *n != Vec3::new(0.0, 1.0, 0.0) && *n != Vec3::new(0.0, 0.0, -1.0));
            let slope = Vec3::new(0.0, half.z, -half.y).normalize_or_zero();
            planes.push((slope, 0.0));
            ray_planes(&planes, o, d)
        }
    }
}

/// The six faces of a box as (outward normal, offset) with `n · p <= offset` inside.
fn box_planes(half: Vec3) -> [(Vec3, f32); 6] {
    [
        (Vec3::new(1.0, 0.0, 0.0), half.x),
        (Vec3::new(-1.0, 0.0, 0.0), half.x),
        (Vec3::new(0.0, 1.0, 0.0), half.y),
        (Vec3::new(0.0, -1.0, 0.0), half.y),
        (Vec3::new(0.0, 0.0, 1.0), half.z),
        (Vec3::new(0.0, 0.0, -1.0), half.z),
    ]
}

/// [`ray_planes`] with [`box_planes`].
fn ray_box(half: Vec3, o: Vec3, d: Vec3) -> Option<(f32, Vec3)> {
    let (mut near, mut far) = (f32::NEG_INFINITY, f32::INFINITY);
    let mut face = (0, 0.0);
    for (axis, (h, o, d)) in
        [(half.x, o.x, d.x), (half.y, o.y, d.y), (half.z, o.z, d.z)].into_iter().enumerate()
    {
        if d.abs() < 1e-9 {
            if o - h > 0.0 || -o - h > 0.0 {
                return None;
            }
            continue;
        }
        let side = -d.signum();
        let t = (h - o * side) / (d * side);
        if t > near {
            near = t;
            face = (axis, side);
        }
        far = far.min((h + o * side) / (-d * side));
    }
    let normal = match face {
        (0, side) => Vec3::new(side, 0.0, 0.0),
        (1, side) => Vec3::new(0.0, side, 0.0),
        (_, side) => Vec3::new(0.0, 0.0, side),
    };
    (near <= far && near >= 0.0).then_some((near, normal))
}

/// A ray against the convex shape where every `n · p <= offset`.
fn ray_planes(planes: &[(Vec3, f32)], o: Vec3, d: Vec3) -> Option<(f32, Vec3)> {
    let (mut near, mut far) = (f32::NEG_INFINITY, f32::INFINITY);
    let mut normal = Vec3::ZERO;
    for &(n, offset) in planes {
        let denom = n.dot(d);
        let dist = n.dot(o) - offset;
        if denom.abs() < 1e-9 {
            if dist > 0.0 {
                return None;
            }
            continue;
        }
        let t = -dist / denom;
        if denom < 0.0 {
            if t > near {
                near = t;
                normal = n;
            }
        } else {
            far = far.min(t);
        }
    }
    (near <= far && near >= 0.0).then_some((near, normal))
}

fn ray_sphere(radius: f32, o: Vec3, d: Vec3) -> Option<(f32, Vec3)> {
    let b = o.dot(d);
    let c = o.dot(o) - radius * radius;
    let disc = b * b - c;
    if disc < 0.0 || c < 0.0 {
        return None;
    }
    let t = -b - disc.sqrt();
    (t >= 0.0).then(|| (t, (o + d * t).normalize_or_zero()))
}

/// A cylinder along X with half-length `half_len`.
fn ray_cylinder(half_len: f32, radius: f32, o: Vec3, d: Vec3) -> Option<(f32, Vec3)> {
    let inside_round = o.y * o.y + o.z * o.z <= radius * radius;
    if inside_round && o.x.abs() <= half_len {
        return None;
    }
    let mut best: Option<(f32, Vec3)> = None;
    let mut consider = |t: f32, n: Vec3| {
        if t >= 0.0 && best.is_none_or(|(bt, _)| t < bt) {
            best = Some((t, n));
        }
    };
    // The round side.
    let a = d.y * d.y + d.z * d.z;
    if a > 1e-12 {
        let b = o.y * d.y + o.z * d.z;
        let c = o.y * o.y + o.z * o.z - radius * radius;
        let disc = b * b - a * c;
        if disc >= 0.0 {
            let t = (-b - disc.sqrt()) / a;
            let p = o + d * t;
            if p.x.abs() <= half_len {
                consider(t, Vec3::new(0.0, p.y, p.z).normalize_or_zero());
            }
        }
    }
    // The flat ends.
    if d.x.abs() > 1e-12 {
        for side in [-1.0f32, 1.0] {
            let t = (side * half_len - o.x) / d.x;
            let p = o + d * t;
            if p.y * p.y + p.z * p.z <= radius * radius {
                consider(t, Vec3::new(side, 0.0, 0.0));
            }
        }
    }
    best
}

/// Where the workspace's parts are, in a grid of cells, so a ray or a box
/// only looks at the parts near it instead of every part in a big world.
/// It catches up with the tree's moved log each time it is used.
#[derive(Debug, Default, Clone)]
pub struct PartIndex {
    built: bool,
    epoch: u64,
    read: usize,
    /// The same for the arranged log.
    arranged: (u64, usize),
    cells: Grid,
    /// Parts too big for the grid, checked by every query.
    huge: Huge,
    /// The cells each part was put in (none for a huge part).
    placed: Placed,
    /// The parts that aren't anchored (the ones that can move by themselves).
    loose: foldhash::HashSet<InstanceId>,
    mark: Option<fn(&InstanceTree, InstanceId) -> bool>,
    /// The parts `mark` picked out.
    marked: foldhash::HashSet<InstanceId>,
}

/// The parts too big for the grid, each with the ball round it, so a ray
/// can pass over them without looking each one up (a big world has hundreds).
#[derive(Debug, Default, Clone)]
struct Huge {
    /// Each part's middle, the square of the radius round it, and the part.
    balls: Vec<(Vec3, f32, InstanceId)>,
    /// Those that aren't anchored.
    loose: foldhash::HashSet<InstanceId>,
    /// Where each part is in `balls`.
    at: foldhash::HashMap<InstanceId, usize>,
}

impl Huge {
    fn clear(&mut self) {
        self.balls.clear();
        self.loose.clear();
        self.at.clear();
    }

    fn insert(&mut self, id: InstanceId, middle: Vec3, radius: f32, loose: bool) {
        self.remove(&id);
        if loose {
            self.loose.insert(id);
        }
        self.at.insert(id, self.balls.len());
        self.balls.push((middle, radius * radius, id));
    }

    fn remove(&mut self, id: &InstanceId) {
        let Some(i) = self.at.remove(id) else { return };
        self.loose.remove(id);
        self.balls.swap_remove(i);
        if let Some((_, _, moved)) = self.balls.get(i) {
            self.at.insert(*moved, i);
        }
    }

    fn iter(&self) -> impl Iterator<Item = &InstanceId> {
        self.balls.iter().map(|(_, _, id)| id)
    }
}

/// Whether a ray along the unit vector `dir` clearly passes by a ball whose
/// middle is `to` from the ray's start and whose radius squared is
/// `reach_sq`.
#[inline]
fn misses_ball(to: Vec3, reach_sq: f32, dir: Vec3) -> bool {
    let along = to.dot(dir);
    let far_sq = to.dot(to);
    // Room for rounding, which grows with how far away the part is.
    let slack = far_sq * 1.0e-5 + 1.0e-3;
    (far_sq > reach_sq + slack && along < 0.0) || far_sq - along * along > reach_sq * 1.001 + slack
}

/// Whether a ray from `origin` along `dir` passes by the ball round a part
/// (with more room than [`ray_part`] gives).
#[inline(always)]
fn passes(spot: &Spot, origin: Vec3, dir: Vec3) -> bool {
    let to = spot.middle - origin;
    let around = spot.reach * 1.001 + 0.02 + to.length() * 2e-4;
    let side = to.cross(dir);
    side.dot(side) > around * around || to.dot(dir) < -around
}

/// Whether a ball (its middle and the square of its radius) reaches the box
/// from `lo` to `hi`, give or take rounding. One that isn't anywhere
/// (NaN) counts as reaching it.
#[inline]
fn ball_meets(middle: Vec3, radius_sq: f32, (lo, hi): (Vec3, Vec3)) -> bool {
    let out = |v: f32, lo: f32, hi: f32| (lo - v).max(v - hi).max(0.0);
    let gap = Vec3::new(out(middle.x, lo.x, hi.x), out(middle.y, lo.y, hi.y), out(middle.z, lo.z, hi.z));
    let far = gap.dot(gap);
    far <= radius_sq * 1.001 + 1.0e-3 || !radius_sq.is_finite()
}

/// A box of grid cells: its lowest and highest corners.
type CellRange = ((i32, i32, i32), (i32, i32, i32));

/// The cells in blocks of 8x8x8, so growing never rehashes every cell.
#[derive(Debug, Default, Clone)]
struct Grid(foldhash::HashMap<(i32, i32, i32), foldhash::HashMap<u16, Cell>>);

/// The parts in one cell: most cells hold one or two.
type Cell = smallvec::SmallVec<[InstanceId; 2]>;

/// Where each part was put, looked up by its place in the tree, in pages so
/// growing never copies every part (and a hole in the ids costs little).
#[derive(Debug, Default, Clone)]
struct Placed {
    pages: Vec<Option<Box<Page>>>,
    len: usize,
}

const PAGE: usize = 256;

#[derive(Debug, Clone)]
struct Page {
    used: usize,
    spots: [Option<Spot>; PAGE],
}

#[derive(Debug, Clone, Copy)]
struct Spot {
    id: InstanceId,
    /// Half its diagonal, which stays what it is while it only moves.
    reach: f32,
    /// Where it is.
    middle: Vec3,
    /// None for a huge part.
    cells: Option<CellRange>,
}

impl Placed {
    #[inline(always)]
    fn split(id: InstanceId) -> (usize, usize) {
        let index = id.to_bits() as u32 as usize;
        (index / PAGE, index % PAGE)
    }

    fn clear(&mut self) {
        self.pages.clear();
        self.len = 0;
    }

    #[inline(always)]
    fn get(&self, id: InstanceId) -> Option<&Spot> {
        let (page, at) = Self::split(id);
        self.pages.get(page)?.as_ref()?.spots[at].as_ref().filter(|s| s.id == id)
    }

    #[inline(always)]
    fn get_mut(&mut self, id: InstanceId) -> Option<&mut Spot> {
        let (page, at) = Self::split(id);
        self.pages.get_mut(page)?.as_mut()?.spots[at].as_mut().filter(|s| s.id == id)
    }

    fn insert(&mut self, id: InstanceId, reach: f32, middle: Vec3, cells: Option<CellRange>) {
        let (page, at) = Self::split(id);
        if self.pages.len() <= page {
            self.pages.resize(page + 1, None);
        }
        let page = self.pages[page].get_or_insert_with(|| Box::new(Page { used: 0, spots: [None; PAGE] }));
        if page.spots[at].replace(Spot { id, reach, middle, cells }).is_none() {
            page.used += 1;
            self.len += 1;
        }
    }

    fn remove(&mut self, id: InstanceId) -> Option<Spot> {
        let (number, at) = Self::split(id);
        let page = self.pages.get_mut(number)?.as_mut()?;
        let out = page.spots[at].take_if(|s| s.id == id)?;
        page.used -= 1;
        self.len -= 1;
        if page.used == 0 {
            self.pages[number] = None;
        }
        Some(out)
    }

    fn len(&self) -> usize {
        self.len
    }

    fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// The parts in cells (all but the huge ones).
    fn in_cells(&self) -> impl Iterator<Item = InstanceId> {
        let spots = self.pages.iter().flatten().flat_map(|p| p.spots.iter().flatten());
        spots.filter(|s| s.cells.is_some()).map(|s| s.id)
    }
}

impl Grid {
    #[inline(always)]
    fn split((x, y, z): (i32, i32, i32)) -> ((i32, i32, i32), u16) {
        ((x >> 3, y >> 3, z >> 3), ((x & 7) | (y & 7) << 3 | (z & 7) << 6) as u16)
    }

    fn clear(&mut self) {
        self.0.clear();
    }

    #[inline(always)]
    fn get(&self, cell: &(i32, i32, i32)) -> Option<&Cell> {
        let (block, at) = Self::split(*cell);
        self.0.get(&block)?.get(&at)
    }

    fn push_range(&mut self, (lo, hi): CellRange, id: InstanceId) {
        for bx in lo.0 >> 3..=hi.0 >> 3 {
            for by in lo.1 >> 3..=hi.1 >> 3 {
                for bz in lo.2 >> 3..=hi.2 >> 3 {
                    let cells = self.0.entry((bx, by, bz)).or_default();
                    for x in lo.0.max(bx << 3)..=hi.0.min((bx << 3) | 7) {
                        for y in lo.1.max(by << 3)..=hi.1.min((by << 3) | 7) {
                            for z in lo.2.max(bz << 3)..=hi.2.min((bz << 3) | 7) {
                                cells.entry(Self::split((x, y, z)).1).or_default().push(id);
                            }
                        }
                    }
                }
            }
        }
    }

    /// Takes `id` from the cells `old` to the cells `new`.
    fn shift(&mut self, old: CellRange, new: CellRange, id: InstanceId) {
        let within = |(lo, hi): CellRange, (x, y, z): (i32, i32, i32)| {
            lo.0 <= x && x <= hi.0 && lo.1 <= y && y <= hi.1 && lo.2 <= z && z <= hi.2
        };
        let each = |(lo, hi): CellRange| {
            (lo.0..=hi.0)
                .flat_map(move |x| (lo.1..=hi.1).flat_map(move |y| (lo.2..=hi.2).map(move |z| (x, y, z))))
        };
        for cell in each(old).filter(|cell| !within(new, *cell)) {
            self.take(cell, id);
        }
        for cell in each(new).filter(|cell| !within(old, *cell)) {
            self.push_range((cell, cell), id);
        }
    }

    fn take(&mut self, cell: (i32, i32, i32), id: InstanceId) {
        let (block, at) = Self::split(cell);
        let Some(cells) = self.0.get_mut(&block) else { return };
        if let Some(list) = cells.get_mut(&at) {
            list.retain(|p| *p != id);
            if list.is_empty() {
                cells.remove(&at);
                if cells.is_empty() {
                    self.0.remove(&block);
                }
            }
        }
    }
}

const INDEX_CELL: f32 = 16.0;
/// A part over more cells than this goes in the huge list instead.
const INDEX_MAX_CELLS: i64 = 512;

fn index_cell(v: Vec3) -> (i32, i32, i32) {
    let c = |x: f32| crate::math::floor_i32((x / INDEX_CELL).clamp(-1.0e9, 1.0e9));
    (c(v.x), c(v.y), c(v.z))
}

/// Whether a part in the cells `old` can stay there now that it covers
/// `new`: the same cells, or fewer of them and not many too many. (A part
/// swinging over the edge of a cell would otherwise be taken out and put
/// back each time it crosses.)
fn still_fits(old: CellRange, new: CellRange) -> bool {
    if old == new {
        return true;
    }
    let count = |(lo, hi): CellRange| (hi.0 - lo.0 + 1) * (hi.1 - lo.1 + 1) * (hi.2 - lo.2 + 1);
    let ((a, b), (c, d)) = (old, new);
    a.0 <= c.0
        && a.1 <= c.1
        && a.2 <= c.2
        && d.0 <= b.0
        && d.1 <= b.1
        && d.2 <= b.2
        && count(old) <= (count(new) * 2).max(8)
}

/// Whether a part at `pos` is well inside the cells `old`, and they are few
/// enough to keep it there: the quick answer for most parts that moved.
#[inline]
fn stays_in((lo, hi): CellRange, pos: Vec3, reach: f32) -> bool {
    let inside = |lo: i32, hi: i32, at: f32| {
        (lo as f32 * INDEX_CELL <= at - reach) & (at + reach < (hi as f32 + 1.0) * INDEX_CELL)
    };
    (hi.0 - lo.0 + 1) * (hi.1 - lo.1 + 1) * (hi.2 - lo.2 + 1) <= 8
        && inside(lo.0, hi.0, pos.x) & inside(lo.1, hi.1, pos.y) & inside(lo.2, hi.2, pos.z)
}

/// The cells a part at `pos` reaching `reach` round it covers, or None for
/// one too big (or far) for cells.
#[inline]
fn cells_round(pos: Vec3, reach: f32) -> Option<CellRange> {
    if !(pos.x.is_finite() && pos.y.is_finite() && pos.z.is_finite() && reach.is_finite()) {
        return None;
    }
    let reach = Vec3::new(reach, reach, reach);
    let (lo, hi) = (index_cell(pos - reach), index_cell(pos + reach));
    let count = (i64::from(hi.0) - i64::from(lo.0) + 1)
        .saturating_mul(i64::from(hi.1) - i64::from(lo.1) + 1)
        .saturating_mul(i64::from(hi.2) - i64::from(lo.2) + 1);
    (count <= INDEX_MAX_CELLS).then_some((lo, hi))
}

impl PartIndex {
    pub fn new() -> Self {
        Self::default()
    }

    /// An index that also keeps the parts `mark` picks, for [`marked_near`](Self::marked_near).
    pub fn marking(mark: fn(&InstanceTree, InstanceId) -> bool) -> Self {
        Self { mark: Some(mark), ..Self::default() }
    }

    /// The marked parts that might be in the box from `lo` to `hi`.
    pub fn marked_near(&self, lo: Vec3, hi: Vec3) -> Vec<InstanceId> {
        if self.marked.is_empty() {
            return Vec::new();
        }
        if self.marked.len() > 64 {
            let mut near = self.near_box(lo, hi);
            near.retain(|p| self.marked.contains(p));
            return near;
        }
        let (a, b) = (index_cell(lo), index_cell(hi));
        let mut out: Vec<InstanceId> = self
            .marked
            .iter()
            .copied()
            .filter(|p| match self.placed.get(*p).and_then(|s| s.cells) {
                Some((lo, hi)) => {
                    lo.0 <= b.0 && hi.0 >= a.0 && lo.1 <= b.1 && hi.1 >= a.1 && lo.2 <= b.2 && hi.2 >= a.2
                }
                _ => true,
            })
            .collect();
        out.sort_unstable_by_key(|id| id.to_bits());
        out
    }

    /// Half the diagonal of a part in the index.
    #[inline]
    pub fn reach(&self, id: InstanceId) -> Option<f32> {
        self.placed.get(id).map(|s| s.reach)
    }

    /// Brings the index in line with the tree.
    pub fn behind(&self, tree: &InstanceTree) -> Option<usize> {
        self.built.then(|| tree.moved_end().saturating_sub(self.read))
    }

    pub fn refresh(&mut self, tree: &InstanceTree) {
        let (epoch, moved) = tree.moved_since(self.read);
        let (arranged_epoch, arranged) = tree.arranged_since(self.arranged.1);
        if !self.built || epoch != self.epoch || arranged_epoch != self.arranged.0 {
            self.cells.clear();
            self.huge.clear();
            self.placed.clear();
            self.loose.clear();
            self.marked.clear();
            for part in tree.descendants_of_class(tree.workspace(), ClassKind::Part) {
                self.place(tree, part);
            }
            self.built = true;
            self.epoch = tree.moved_epoch();
            self.read = tree.moved_len();
            self.arranged = (tree.arranged_epoch(), tree.arranged_len());
            return;
        }
        self.read = tree.moved_len();
        self.arranged.1 = tree.arranged_len();
        let mut seen = foldhash::HashSet::default();
        for &id in arranged {
            if !seen.insert(id) {
                continue;
            }
            self.update(tree, id);
            // A model moved in or out of the world takes its parts along.
            if tree.class(id).is_ok_and(|c| !c.is_a(ClassKind::Part))
                || !tree.children(id).is_ok_and(|c| c.is_empty())
            {
                for d in tree.descendants(id).unwrap_or_default() {
                    if seen.insert(d) {
                        self.update(tree, d);
                    }
                }
            }
        }
        // The rest only went somewhere else: what isn't in the index isn't a
        // part of the workspace, and most of what is stays in its cells.
        for &id in moved {
            let Some(spot) = self.placed.get_mut(id) else { continue };
            if let Some(old) = spot.cells
                && let Some(PropertyValue::Vec3(pos)) = tree.peek(id, Property::Position)
            {
                spot.middle = *pos;
                if stays_in(old, *pos, spot.reach) {
                    continue;
                }
                if let Some(new) = cells_round(*pos, spot.reach) {
                    if !still_fits(old, new) {
                        let reach = spot.reach;
                        self.cells.shift(old, new, id);
                        self.placed.insert(id, reach, *pos, Some(new));
                        if self.mark.is_some_and(|mark| mark(tree, id)) {
                            self.marked.insert(id);
                        } else {
                            self.marked.remove(&id);
                        }
                    }
                    continue;
                }
            }
            self.update(tree, id);
        }
    }

    fn update(&mut self, tree: &InstanceTree, id: InstanceId) {
        let live = tree.exists(id) && !tree.is_destroyed(id).unwrap_or(true);
        if live
            && tree.class(id).is_ok_and(|c| c.is_a(ClassKind::Part))
            && tree.is_descendant_of(id, tree.workspace()).unwrap_or(false)
        {
            // A part that moved a little usually stays in the same cells:
            // nothing to do then (animated machines move thousands a frame).
            let loose = tree.get_bool(id, Property::Anchored) == Some(false);
            if let Some(old) = self.placed.get(id).and_then(|s| s.cells)
                && let (Some(pos), Some(size)) =
                    (tree.get_vec3(id, Property::Position), tree.get_vec3(id, Property::Size))
                && let reach = size.length() * 0.5
                && cells_round(pos, reach).is_some_and(|new| still_fits(old, new))
                && self.loose.contains(&id) == loose
            {
                self.placed.insert(id, reach, pos, Some(old));
                return;
            }
            self.remove(id);
            self.place(tree, id);
        } else {
            self.remove(id);
        }
    }

    fn remove(&mut self, id: InstanceId) {
        self.loose.remove(&id);
        self.marked.remove(&id);
        match self.placed.remove(id).map(|s| s.cells) {
            Some(Some((lo, hi))) => {
                for x in lo.0..=hi.0 {
                    for y in lo.1..=hi.1 {
                        for z in lo.2..=hi.2 {
                            self.cells.take((x, y, z), id);
                        }
                    }
                }
            }
            Some(None) => {
                self.huge.remove(&id);
            }
            None => {}
        }
    }

    fn place(&mut self, tree: &InstanceTree, part: InstanceId) {
        let (Some(pos), Some(size)) =
            (tree.get_vec3(part, Property::Position), tree.get_vec3(part, Property::Size))
        else {
            return;
        };
        let loose = tree.get_bool(part, Property::Anchored) == Some(false);
        if loose {
            self.loose.insert(part);
        }
        if self.mark.is_some_and(|mark| mark(tree, part)) {
            self.marked.insert(part);
        }
        let r = size.length() * 0.5;
        let cells = cells_round(pos, r);
        match cells {
            Some(range) => self.cells.push_range(range, part),
            None => self.huge.insert(part, pos, r, loose),
        }
        self.placed.insert(part, r, pos, cells);
    }

    /// How many parts the index holds.
    pub fn len(&self) -> usize {
        self.placed.len()
    }

    pub fn is_empty(&self) -> bool {
        self.placed.is_empty()
    }

    pub fn contains(&self, id: InstanceId) -> bool {
        self.placed.get(id).is_some()
    }

    pub fn is_loose(&self, id: InstanceId) -> bool {
        self.loose.contains(&id)
    }

    /// The parts that aren't anchored.
    pub fn loose(&self) -> impl Iterator<Item = InstanceId> + '_ {
        self.loose.iter().copied()
    }

    /// The parts that might be in the box from `lo` to `hi`.
    pub fn near_box(&self, lo: Vec3, hi: Vec3) -> Vec<InstanceId> {
        let (mut out, huge) = self.gather(lo, hi);
        if index_cell(lo) != index_cell(hi) {
            out[huge..].sort_unstable_by_key(|id| id.to_bits());
            out.dedup();
        }
        out
    }

    fn gather(&self, lo: Vec3, hi: Vec3) -> (Vec<InstanceId>, usize) {
        let (a, b) = (index_cell(lo), index_cell(hi));
        let count = (i64::from(b.0) - i64::from(a.0) + 1)
            .saturating_mul(i64::from(b.1) - i64::from(a.1) + 1)
            .saturating_mul(i64::from(b.2) - i64::from(a.2) + 1);
        let mut out: Vec<InstanceId> = self.huge.iter().copied().collect();
        let huge = out.len();
        if count > 4096 {
            // A very big box: every part is a candidate.
            out.extend(self.placed.in_cells());
            let all = out.len();
            return (out, all);
        }
        for x in a.0..=b.0 {
            for y in a.1..=b.1 {
                for z in a.2..=b.2 {
                    if let Some(list) = self.cells.get(&(x, y, z)) {
                        out.extend_from_slice(list);
                    }
                }
            }
        }
        (out, huge)
    }

    /// The parts that might be in any of the boxes (each `(lo, hi)`), each
    /// part once, in id order. Boxes that overlap (a character's parts, a
    /// crowd) look each cell up only once. Leaves out anchored parts too big
    /// for the grid that are out of reach of every one of `reach`.
    pub fn near_boxes_of(&self, boxes: &[(Vec3, Vec3)], reach: Option<&[(Vec3, Vec3)]>) -> Vec<InstanceId> {
        thread_local! {
            static SCRATCH: std::cell::RefCell<NearScratch> = std::cell::RefCell::default();
        }
        SCRATCH.with(|s| match s.try_borrow_mut() {
            Ok(mut s) => self.near_boxes_in(&mut s, boxes, reach),
            Err(_) => self.near_boxes_in(&mut NearScratch::default(), boxes, reach),
        })
    }

    fn near_boxes_in(
        &self,
        scratch: &mut NearScratch,
        boxes: &[(Vec3, Vec3)],
        reach: Option<&[(Vec3, Vec3)]>,
    ) -> Vec<InstanceId> {
        let NearScratch { spans, cells, marked, seen, stamp } = scratch;
        spans.clear();
        cells.clear();
        let (mut lo_all, mut hi_all) = ((i32::MAX, i32::MAX, i32::MAX), (i32::MIN, i32::MIN, i32::MIN));
        for (lo, hi) in boxes {
            let (a, b) = (index_cell(*lo), index_cell(*hi));
            let count = (i64::from(b.0) - i64::from(a.0) + 1)
                .saturating_mul(i64::from(b.1) - i64::from(a.1) + 1)
                .saturating_mul(i64::from(b.2) - i64::from(a.2) + 1);
            if count > 4096 {
                // A very big box: every part is a candidate anyway.
                let mut out = self.near_box(*lo, *hi);
                out.sort_unstable_by_key(|id| id.to_bits());
                out.dedup();
                return out;
            }
            lo_all = (lo_all.0.min(a.0), lo_all.1.min(a.1), lo_all.2.min(a.2));
            hi_all = (hi_all.0.max(b.0), hi_all.1.max(b.1), hi_all.2.max(b.2));
            spans.push((a, b));
        }
        // Each cell looked up once. The boxes usually sit in a small part of
        // the world, so the cells they cover are marked in a grid over just
        // that part (far cheaper than a set when thousands of loose parts
        // move); boxes spread too far apart use a set.
        let size = |a: i32, b: i32| (i64::from(b) - i64::from(a) + 1).max(0);
        let (sx, sy, sz) = (size(lo_all.0, hi_all.0), size(lo_all.1, hi_all.1), size(lo_all.2, hi_all.2));
        if sx.saturating_mul(sy).saturating_mul(sz) <= 1 << 22 {
            let (sx, sy) = (sx as usize, sy as usize);
            marked.clear();
            marked.resize(sx * sy * sz as usize, false);
            for (a, b) in spans.iter() {
                for x in a.0..=b.0 {
                    for y in a.1..=b.1 {
                        for z in a.2..=b.2 {
                            let i = ((z - lo_all.2) as usize * sy + (y - lo_all.1) as usize) * sx
                                + (x - lo_all.0) as usize;
                            if !marked[i] {
                                marked[i] = true;
                                cells.push((x, y, z));
                            }
                        }
                    }
                }
            }
            if marked.len() > 1 << 16 {
                *marked = Vec::new();
            }
        } else {
            let mut seen = foldhash::HashSet::default();
            for (a, b) in spans.iter() {
                for x in a.0..=b.0 {
                    for y in a.1..=b.1 {
                        for z in a.2..=b.2 {
                            if seen.insert((x, y, z)) {
                                cells.push((x, y, z));
                            }
                        }
                    }
                }
            }
        }
        // Everything found, then sorted once to drop repeats: much cheaper
        // than checking each part against a set as it is found (a part is
        // in every cell it covers, and crowded cells are looked at often).
        let mut out: Vec<InstanceId> = match reach {
            Some(reach) => self
                .huge
                .balls
                .iter()
                .filter(|(middle, radius_sq, _)| reach.iter().any(|b| ball_meets(*middle, *radius_sq, *b)))
                .map(|(_, _, id)| *id)
                .chain(self.huge.loose.iter().copied())
                .collect(),
            None => self.huge.iter().copied().collect(),
        };
        *stamp = stamp.wrapping_add(1);
        if *stamp == 0 {
            seen.fill(0);
            *stamp = 1;
        }
        let stamp = u64::from(*stamp) << 32;
        let mut first = |id: InstanceId| {
            let bits = id.to_bits();
            let at = bits as u32 as usize;
            if seen.len() <= at {
                seen.resize(at + 1, 0);
            }
            let key = stamp | (bits >> 32);
            let new = seen[at] != key;
            seen[at] = key;
            new
        };
        for &id in out.iter() {
            first(id);
        }
        for cell in cells.iter() {
            if let Some(list) = self.cells.get(cell) {
                out.extend(list.iter().copied().filter(|id| first(*id)));
            }
        }
        if seen.len() > 1 << 20 {
            *seen = Vec::new();
        }
        out.sort_unstable_by_key(|id| id.to_bits());
        out.dedup();
        out
    }

    /// Hands `visit` each part that might be along the ray from `origin`
    /// along the unit vector `dir` for `reach` studs, with how far along the
    /// ray the cell it was found in starts, nearest cells first. Stops once
    /// `visit` returns false; a part may come more than once. A part is in
    /// every cell it overlaps, so once a hit is nearer than where a cell
    /// starts, nothing further on can be nearer.
    pub fn visit_ray(&self, origin: Vec3, dir: Vec3, reach: f32, visit: impl FnMut(InstanceId, f32) -> bool) {
        self.visit_ray_with(origin, dir, reach, false, visit);
    }

    /// [`visit_ray`](Self::visit_ray) leaving out the parts whose ball the
    /// ray passes by, for an index that is up to date.
    pub fn visit_ray_close(
        &self,
        origin: Vec3,
        dir: Vec3,
        reach: f32,
        visit: impl FnMut(InstanceId, f32) -> bool,
    ) {
        self.visit_ray_with(origin, dir, reach, true, visit);
    }

    fn visit_ray_with(
        &self,
        origin: Vec3,
        dir: Vec3,
        reach: f32,
        close: bool,
        mut visit: impl FnMut(InstanceId, f32) -> bool,
    ) {
        for (middle, reach_sq, part) in &self.huge.balls {
            if !misses_ball(*middle - origin, *reach_sq, dir) && !visit(*part, 0.0) {
                return;
            }
        }
        let reach = reach.min(1.0e6);
        let mut lately = [None; 64];
        // Walk the cells the ray passes through, in order (a voxel walk).
        let mut cell = index_cell(origin);
        let step = |d: f32| {
            if d > 0.0 {
                1
            } else if d < 0.0 {
                -1
            } else {
                0
            }
        };
        let (sx, sy, sz) = (step(dir.x), step(dir.y), step(dir.z));
        let next_edge = |c: i32, s: i32| (c + i32::from(s > 0)) as f32 * INDEX_CELL;
        let first =
            |o: f32, d: f32, c: i32, s: i32| if s == 0 { f32::INFINITY } else { (next_edge(c, s) - o) / d };
        let delta = |d: f32| if d == 0.0 { f32::INFINITY } else { INDEX_CELL / d.abs() };
        let (mut tx, mut ty, mut tz) = (
            first(origin.x, dir.x, cell.0, sx),
            first(origin.y, dir.y, cell.1, sy),
            first(origin.z, dir.z, cell.2, sz),
        );
        let (dx, dy, dz) = (delta(dir.x), delta(dir.y), delta(dir.z));
        let max_cells = (reach / INDEX_CELL) as usize * 3 + 4;
        if max_cells > 60000 {
            for id in self.placed.in_cells() {
                if !visit(id, 0.0) {
                    return;
                }
            }
            return;
        }
        let mut entered = 0.0;
        let (mut block, _) = Grid::split(cell);
        let mut cells = self.cells.0.get(&block);
        for _ in 0..max_cells {
            let (within, at) = Grid::split(cell);
            if within != block {
                block = within;
                cells = self.cells.0.get(&block);
            }
            if let Some(list) = cells.and_then(|cells| cells.get(&at)) {
                for part in list {
                    let last = &mut lately[part.to_bits() as usize & 63];
                    if *last != Some(*part) {
                        *last = Some(*part);
                        if close && self.placed.get(*part).is_some_and(|s| passes(s, origin, dir)) {
                            continue;
                        }
                        if !visit(*part, entered) {
                            return;
                        }
                    }
                }
            }
            let t = tx.min(ty).min(tz);
            if t > reach {
                break;
            }
            entered = t;
            if t == tx {
                cell.0 += sx;
                tx += dx;
            } else if t == ty {
                cell.1 += sy;
                ty += dy;
            } else {
                cell.2 += sz;
                tz += dz;
            }
        }
    }
}

/// One step of a ray cast: tries `part` (found in a cell that starts
/// `entered` along the ray) against the nearest hit so far. False once
/// nothing further along can be nearer.
#[allow(clippy::too_many_arguments)]
fn nearest_hit(
    tree: &InstanceTree,
    part: InstanceId,
    entered: f32,
    origin: Vec3,
    dir: Vec3,
    reach: f32,
    keep: &impl Fn(InstanceId) -> bool,
    best: &mut Option<RayHit>,
) -> bool {
    if best.is_some_and(|b| b.distance < entered) {
        return false;
    }
    if !tree.exists(part) || tree.is_destroyed(part).unwrap_or(true) {
        return true;
    }
    let most = best.map_or(reach, |b| b.distance.min(reach));
    let Some((t, normal)) = ray_part_within(tree, part, origin, dir, most) else { return true };
    // (`keep` last: it may walk up the tree, and few parts are hit at all.)
    if t > reach || best.is_some_and(|b| b.distance <= t) || !keep(part) {
        return true;
    }
    *best = Some(RayHit { part, position: origin + dir * t, normal, distance: t });
    true
}

/// [`raycast`] with an up-to-date index of where the parts are.
pub fn raycast_indexed(
    tree: &InstanceTree,
    index: &PartIndex,
    origin: Vec3,
    direction: Vec3,
    keep: impl Fn(InstanceId) -> bool,
) -> Option<RayHit> {
    let reach = direction.length();
    if reach <= 0.0 {
        return None;
    }
    let dir = direction / reach;
    let mut best: Option<RayHit> = None;
    index.visit_ray(origin, dir, reach, |part, entered| {
        nearest_hit(tree, part, entered, origin, dir, reach, &keep, &mut best)
    });
    if let Some(terrain) = tree.terrain().filter(|t| keep(*t))
        && let Ok(voxels) = tree.voxels(terrain)
        && let Some((t, normal, _)) = voxels.raycast(origin, dir, best.map_or(reach, |b| b.distance))
    {
        best = Some(RayHit { part: terrain, position: origin + dir * t, normal, distance: t });
    }
    best
}

/// [`raycast_indexed`] for a script's ray, with an index that is up to
/// date: `quick` is asked before anything else, so parts no ray can hit cost
/// next to nothing, and `keep`, which may look through everything a part is
/// in, only about a part that would be the nearest hit.
pub fn raycast_filtered(
    tree: &InstanceTree,
    index: &PartIndex,
    origin: Vec3,
    direction: Vec3,
    quick: impl Fn(InstanceId) -> bool,
    keep: impl Fn(InstanceId) -> bool,
) -> Option<RayHit> {
    let reach = direction.length();
    if reach <= 0.0 {
        return None;
    }
    let dir = direction / reach;
    let mut best: Option<RayHit> = None;
    index.visit_ray_close(origin, dir, reach, |part, entered| {
        if best.is_some_and(|b| b.distance < entered) {
            return false;
        }
        if !tree.exists(part) || tree.is_destroyed(part).unwrap_or(true) || !quick(part) {
            return true;
        }
        let Some((t, normal)) = ray_part(tree, part, origin, dir) else { return true };
        if t <= reach && best.is_none_or(|b| t < b.distance) && keep(part) {
            best = Some(RayHit { part, position: origin + dir * t, normal, distance: t });
        }
        true
    });
    if let Some(terrain) = tree.terrain().filter(|t| quick(*t) && keep(*t))
        && let Ok(voxels) = tree.voxels(terrain)
        && let Some((t, normal, _)) = voxels.raycast(origin, dir, best.map_or(reach, |b| b.distance))
    {
        best = Some(RayHit { part: terrain, position: origin + dir * t, normal, distance: t });
    }
    best
}

/// Whether a part, however it is turned, might reach `region` (with bounds `lo` to `hi`).
fn near_region(spot: &Spot, region: Region, lo: Vec3, hi: Vec3) -> bool {
    let (pos, radius) = (spot.middle, spot.reach);
    let gap = |v: f32, lo: f32, hi: f32| (lo - v).max(v - hi).max(0.0);
    let (gap, reach) = match region {
        Region::Ball { center, radius: ball } => ((pos - center).length(), radius + ball),
        Region::Box { .. } => {
            let gap = Vec3::new(gap(pos.x, lo.x, hi.x), gap(pos.y, lo.y, hi.y), gap(pos.z, lo.z, hi.z));
            (gap.length(), radius)
        }
    };
    let apart = gap > reach * 1.001 + pos.length() * 1e-5 + 1e-2;
    !apart
}

/// Every part in the workspace that `keep` accepts and that overlaps
/// `region`, at most `limit` of them, with an up-to-date index of where the parts are.
pub fn parts_in_indexed(
    tree: &InstanceTree,
    index: &PartIndex,
    region: Region,
    limit: usize,
    keep: impl Fn(InstanceId) -> bool,
) -> Vec<InstanceId> {
    let (lo, hi) = region.bounds();
    let (mut candidates, _) = index.gather(lo, hi);
    candidates.retain(|part| index.placed.get(*part).is_some_and(|spot| near_region(spot, region, lo, hi)));
    // In the tree's order, as without the index.
    candidates.sort_unstable_by_key(|id| id.to_bits() as u32);
    candidates.dedup();
    let mut found = Vec::new();
    for part in candidates {
        if found.len() >= limit {
            break;
        }
        if !tree.is_destroyed(part).unwrap_or(true)
            && (index.placed.get(part).is_some_and(|spot| region.holds(spot.middle))
                || Region::of_part(tree, part).is_some_and(|r| r.overlaps(region)))
            && keep(part)
        {
            found.push(part);
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{EnumValue, PropertyValue};

    fn part(
        tree: &mut InstanceTree,
        pos: Vec3,
        size: Vec3,
        shape: PartShape,
        orientation: Vec3,
    ) -> InstanceId {
        let id = tree.create(ClassKind::Part, "P").unwrap();
        tree.set_parent(id, Some(tree.workspace())).unwrap();
        tree.set(id, Property::Position, PropertyValue::Vec3(pos)).unwrap();
        tree.set(id, Property::Size, PropertyValue::Vec3(size)).unwrap();
        tree.set(id, Property::Shape, PropertyValue::Enum(EnumValue::Shape(shape))).unwrap();
        tree.set(id, Property::Orientation, PropertyValue::Vec3(orientation)).unwrap();
        id
    }

    fn near(a: Vec3, b: Vec3) -> bool {
        (a - b).length() < 1e-3
    }

    #[test]
    fn blocked_agrees_with_raycast() {
        let mut tree = InstanceTree::new();
        let ws = tree.workspace();
        let mut parts = Vec::new();
        for i in 0..60 {
            let p = tree.create(ClassKind::Part, "Part").unwrap();
            let at =
                Vec3::new((i * 37 % 80) as f32 - 40.0, (i * 11 % 30) as f32, (i * 53 % 90) as f32 - 45.0);
            tree.set(p, Property::Position, PropertyValue::Vec3(at)).unwrap();
            tree.set(p, Property::Size, PropertyValue::Vec3(Vec3::new(3.0, 5.0, 2.0))).unwrap();
            tree.set_parent(p, Some(ws)).unwrap();
            parts.push(p);
        }
        let eye = Vec3::new(1.0, 12.0, 2.0);
        let mut both = [0, 0];
        for i in 0..400 {
            let turn = i as f32 * 0.7;
            let way = Vec3::new(turn.cos() * 40.0, (i % 41) as f32 - 20.0, turn.sin() * 40.0);
            let keep = |p| p != parts[i % parts.len()];
            let hit = raycast(&tree, eye, way, keep).is_some();
            assert_eq!(blocked(&tree, eye, way, keep), hit);
            both[usize::from(hit)] += 1;
        }
        assert!(both.iter().all(|n| *n > 20), "{both:?}");
    }

    #[test]
    fn big_anchored_parts_out_of_reach_are_left_out() {
        let mut tree = InstanceTree::new();
        let ws = tree.workspace();
        let mut part = |at: Vec3, anchored: bool| {
            let part = tree.create(ClassKind::Part, "Floor").unwrap();
            tree.set(part, Property::Size, PropertyValue::Vec3(Vec3::new(400.0, 1.0, 400.0))).unwrap();
            tree.set(part, Property::Position, PropertyValue::Vec3(at)).unwrap();
            tree.set(part, Property::Anchored, PropertyValue::Bool(anchored)).unwrap();
            tree.set_parent(part, Some(ws)).unwrap();
            part
        };
        let here = part(Vec3::new(150.0, 0.0, 0.0), true);
        let away = part(Vec3::new(900.0, 0.0, 0.0), true);
        let loose = part(Vec3::new(900.0, 50.0, 0.0), false);
        let mut index = PartIndex::new();
        index.refresh(&tree);
        let boxes = [(Vec3::new(-5.0, 0.0, -5.0), Vec3::new(5.0, 8.0, 5.0))];
        assert_eq!(index.near_boxes_of(&boxes, None), [here, away, loose]);
        assert_eq!(index.near_boxes_of(&boxes, Some(&boxes)), [here, loose]);
        // It is found again once it comes near.
        tree.set(away, Property::Position, PropertyValue::Vec3(Vec3::ZERO)).unwrap();
        index.refresh(&tree);
        assert_eq!(index.near_boxes_of(&boxes, Some(&boxes)), [here, away, loose]);
    }

    #[test]
    fn an_index_kept_up_answers_as_a_new_one_does() {
        let mut tree = InstanceTree::new();
        let ws = tree.workspace();
        let mut seed = 7u64;
        let mut next = move |n: u64| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) % n
        };
        let model = tree.create(ClassKind::Model, "Model").unwrap();
        tree.set_parent(model, Some(ws)).unwrap();
        let mut parts: Vec<InstanceId> = Vec::new();
        let mut index = PartIndex::new();
        for round in 0..400 {
            for _ in 0..12 {
                let at = [next(180), next(18), next(180)].map(|n| n as f32 * 0.7 - 60.0);
                let at = PropertyValue::Vec3(Vec3::new(at[0], at[1] + 60.0, at[2]));
                let what = next(12);
                if what < 3 || parts.is_empty() {
                    let part = tree.create(ClassKind::Part, "Part").unwrap();
                    tree.set(part, Property::Position, at).unwrap();
                    tree.set_parent(part, Some(if next(2) == 0 { ws } else { model })).unwrap();
                    parts.push(part);
                    continue;
                }
                let pick = next(parts.len() as u64) as usize;
                let part = parts[pick];
                match what {
                    3 => {
                        let side = [0.2, 3.0, 40.0, 900.0][next(4) as usize];
                        let size = PropertyValue::Vec3(Vec3::new(side, 1.0, side));
                        tree.set(part, Property::Size, size).unwrap();
                    }
                    4 => tree.set(part, Property::Anchored, PropertyValue::Bool(next(2) == 0)).unwrap(),
                    5 => tree.set_parent(part, [None, Some(ws), Some(model)][next(3) as usize]).unwrap(),
                    6 => {
                        tree.destroy(part).unwrap();
                        parts.swap_remove(pick);
                        if next(2) == 0 {
                            // (Its place in the tree goes to the next one made.)
                            index.refresh(&tree);
                            tree.purge(&[part]);
                        }
                    }
                    _ => tree.set(part, Property::Position, at).unwrap(),
                }
            }
            match round % 40 {
                20 => tree.set_parent(model, None).unwrap(),
                30 => tree.set_parent(model, Some(ws)).unwrap(),
                _ => {}
            }
            index.refresh(&tree);
            let mut anew = PartIndex::new();
            anew.refresh(&tree);
            assert_eq!(index.len(), anew.len(), "round {round}");
            let loose = |index: &PartIndex| index.loose().collect::<std::collections::BTreeSet<_>>();
            assert_eq!(loose(&index), loose(&anew), "round {round}");
            for corner in [-60.0, -20.0, 0.0, 25.0] {
                let lo = Vec3::new(corner, 0.0, corner);
                let hi = lo + Vec3::new(12.0, 9.0, 12.0);
                let (kept, fresh) = (index.near_box(lo, hi), anew.near_box(lo, hi));
                assert!(fresh.iter().all(|p| kept.contains(p)), "round {round}: a part went missing");
                assert!(kept.iter().all(|p| anew.contains(*p)), "round {round}: a part was left behind");
            }
        }
    }

    #[test]
    fn the_part_index_finds_what_a_full_search_finds_as_parts_move() {
        let mut tree = InstanceTree::new();
        let mut parts = Vec::new();
        for i in 0..400 {
            let f = i as f32;
            let pos = Vec3::new((f * 37.0) % 300.0 - 150.0, (f * 13.0) % 60.0, (f * 71.0) % 300.0 - 150.0);
            let size = Vec3::new(1.0 + f % 7.0, 1.0 + f % 3.0, 2.0 + f % 5.0);
            parts.push(part(&mut tree, pos, size, PartShape::Block, Vec3::new(0.0, f % 90.0, 0.0)));
        }
        let floor = part(
            &mut tree,
            Vec3::new(0.0, -5.0, 0.0),
            Vec3::new(5000.0, 2.0, 5000.0),
            PartShape::Block,
            Vec3::ZERO,
        );
        // Big turned ones, which the index keeps apart from the grid.
        for i in 0..40 {
            let f = i as f32;
            let pos = Vec3::new((f * 97.0) % 600.0 - 300.0, (f * 11.0) % 70.0, (f * 53.0) % 600.0 - 300.0);
            let turn = Vec3::new(f * 9.0, f * 31.0, f * 5.0);
            parts.push(part(&mut tree, pos, Vec3::new(150.0 + f, 3.0, 40.0), PartShape::Block, turn));
        }
        let mut index = PartIndex::new();
        let check = |tree: &InstanceTree, index: &mut PartIndex| {
            index.refresh(tree);
            for i in 0..200 {
                let f = i as f32;
                let origin = Vec3::new((f * 17.0) % 320.0 - 160.0, 80.0, (f * 29.0) % 320.0 - 160.0);
                let dir = Vec3::new((f * 0.37).sin() * 40.0, -100.0, (f * 0.53).cos() * 40.0);
                let full = raycast(tree, origin, dir, |_| true).map(|h| h.part);
                let fast = raycast_indexed(tree, index, origin, dir, |_| true).map(|h| h.part);
                assert_eq!(full, fast, "ray {i}");
                // Some parts left out, by the quick check or the slow one.
                let odd = |p: InstanceId| !p.to_bits().is_multiple_of(3);
                let dull = |p: InstanceId| !p.to_bits().is_multiple_of(5);
                assert_eq!(
                    raycast_indexed(tree, index, origin, dir, |p| odd(p) && dull(p)),
                    raycast_filtered(tree, index, origin, dir, odd, dull),
                    "ray {i} with parts left out"
                );
                // Every part tried against the ray, with no short cuts.
                let unit = dir / dir.length();
                let slow = tree
                    .descendants_of_class(tree.workspace(), ClassKind::Part)
                    .into_iter()
                    .filter_map(|p| {
                        let get = |prop| tree.get_vec3(p, prop).unwrap();
                        let rot = Rotation::from_orientation(get(Property::Orientation));
                        let inv = rot.transpose();
                        let from = inv.apply(origin - get(Property::Position));
                        let half = get(Property::Size) / 2.0;
                        let (t, _) = ray_shape(PartShape::Block, half, from, inv.apply(unit))?;
                        (t <= dir.length()).then_some((t, p))
                    })
                    .min_by(|a, b| a.0.total_cmp(&b.0));
                assert_eq!(slow.map(|s| s.1), fast, "ray {i} against every part");
                let region = Region::Ball { center: origin - Vec3::new(0.0, 60.0, 0.0), radius: 20.0 };
                let mut a = parts_in(tree, region, usize::MAX, |_| true);
                let mut b = parts_in_indexed(tree, index, region, usize::MAX, |_| true);
                a.sort_by_key(|p| p.to_bits());
                b.sort_by_key(|p| p.to_bits());
                assert_eq!(a, b, "region {i}");
            }
        };
        check(&tree, &mut index);
        // Move half the parts, destroy some, and add a model of new ones.
        for (i, p) in parts.iter().enumerate().step_by(2) {
            let f = i as f32;
            tree.set(
                *p,
                Property::Position,
                PropertyValue::Vec3(Vec3::new(f % 200.0 - 100.0, 5.0, (f * 3.0) % 200.0 - 100.0)),
            )
            .unwrap();
        }
        for p in parts.iter().skip(1).step_by(5) {
            tree.destroy(*p).unwrap();
        }
        let model = tree.create(ClassKind::Model, "M").unwrap();
        for i in 0..20 {
            let p = tree.create(ClassKind::Part, "Q").unwrap();
            tree.set(p, Property::Position, PropertyValue::Vec3(Vec3::new(i as f32 * 9.0 - 90.0, 10.0, 0.0)))
                .unwrap();
            tree.set(p, Property::Size, PropertyValue::Vec3(Vec3::new(4.0, 4.0, 4.0))).unwrap();
            tree.set_parent(p, Some(model)).unwrap();
        }
        tree.set_parent(model, Some(tree.workspace())).unwrap();
        check(&tree, &mut index);
        tree.set_parent(model, None).unwrap();
        tree.destroy(floor).unwrap();
        check(&tree, &mut index);
    }

    #[test]
    fn rays_hit_each_shape_with_the_right_normal() {
        let mut tree = InstanceTree::new();
        let floor = part(&mut tree, Vec3::ZERO, Vec3::new(10.0, 2.0, 10.0), PartShape::Block, Vec3::ZERO);
        let down = Vec3::new(0.0, -50.0, 0.0);
        let hit = raycast(&tree, Vec3::new(1.0, 10.0, 1.0), down, |_| true).unwrap();
        assert_eq!(hit.part, floor);
        assert!(near(hit.position, Vec3::new(1.0, 1.0, 1.0)), "{hit:?}");
        assert!(near(hit.normal, Vec3::new(0.0, 1.0, 0.0)));
        assert!((hit.distance - 9.0).abs() < 1e-4);
        // Too short to reach, or filtered out.
        assert!(raycast(&tree, Vec3::new(1.0, 10.0, 1.0), Vec3::new(0.0, -5.0, 0.0), |_| true).is_none());
        assert!(raycast(&tree, Vec3::new(1.0, 10.0, 1.0), down, |p| p != floor).is_none());
        // Starting inside a part doesn't hit it.
        assert!(raycast(&tree, Vec3::ZERO, down, |_| true).is_none());

        let ball =
            part(&mut tree, Vec3::new(20.0, 0.0, 0.0), Vec3::new(4.0, 4.0, 4.0), PartShape::Ball, Vec3::ZERO);
        let hit = raycast(&tree, Vec3::new(20.0, 0.0, 10.0), Vec3::new(0.0, 0.0, -20.0), |_| true).unwrap();
        assert_eq!(hit.part, ball);
        assert!(near(hit.position, Vec3::new(20.0, 0.0, 2.0)) && near(hit.normal, Vec3::new(0.0, 0.0, 1.0)));

        // A wedge: the slope faces up and towards -Z.
        let wedge = part(
            &mut tree,
            Vec3::new(40.0, 0.0, 0.0),
            Vec3::new(2.0, 2.0, 2.0),
            PartShape::Wedge,
            Vec3::ZERO,
        );
        let hit = raycast(&tree, Vec3::new(40.0, 5.0, 0.0), down, |_| true).unwrap();
        assert_eq!(hit.part, wedge);
        assert!(near(hit.position, Vec3::new(40.0, 0.0, 0.0)), "{hit:?}");
        let s = std::f32::consts::FRAC_1_SQRT_2;
        assert!(near(hit.normal, Vec3::new(0.0, s, -s)), "{hit:?}");

        // A cylinder along X, turned to stand upright.
        let cyl = part(
            &mut tree,
            Vec3::new(60.0, 0.0, 0.0),
            Vec3::new(4.0, 2.0, 2.0),
            PartShape::Cylinder,
            Vec3::new(0.0, 0.0, 90.0),
        );
        let hit = raycast(&tree, Vec3::new(60.0, 10.0, 0.0), down, |_| true).unwrap();
        assert_eq!(hit.part, cyl);
        assert!(near(hit.position, Vec3::new(60.0, 2.0, 0.0)), "{hit:?}");
        assert!(near(hit.normal, Vec3::new(0.0, 1.0, 0.0)), "{hit:?}");
    }
}
