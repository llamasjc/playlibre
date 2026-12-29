//! What terrain hides: for each direction round the camera, how much of the
//! view is blocked by solid ground up to each distance.

use std::collections::{BTreeSet, HashSet};
use std::f32::consts::{PI, TAU};

use bevy::math::Vec3A;
use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use playlibre_instance::Material;
use playlibre_instance::voxels::{CELL, CHUNK, CHUNK_STUDS, Voxels, cell_at};

/// Studs across a square of ground.
const SQUARE: f32 = 2.0 * CELL;
/// Squares across a chunk.
const ACROSS: i32 = CHUNK / 2;
const WAYS: usize = 360;
const WAY: f32 = TAU / WAYS as f32;
/// Studs between looks at the ground up close, and further out.
const STEP: f32 = 8.0;
const FAR_STEP: f32 = 16.0;
/// Past this a direction is wider than the ground looked at for it.
const REACH: f32 = 680.0;
/// Studs the camera moves before it is looked round again.
const SLACK: f32 = 2.0;
/// Studs a rough level of detail may be lower than the ground's cells.
const ROUGH: f32 = 8.0;
const COLUMNS_A_FRAME: usize = 8;
const EVEN_A_FRAME: usize = 32;
/// Chunks up a column that is looked at at all.
const TALLEST: i32 = 64;

/// From where up to where something is solid.
type Span = (f32, f32);
const NOTHING: Span = (f32::INFINITY, f32::NEG_INFINITY);

fn both(a: Span, b: Span) -> Span {
    (a.0.max(b.0), a.1.min(b.1))
}

/// A column of chunks, by square.
struct Column {
    /// The lowest and highest chunk it has had cells in.
    ends: (i32, i32),
    /// Solid all over the square.
    own: [Span; (ACROSS * ACROSS) as usize],
    /// Solid all over the square and the 8 round it.
    near: [Span; (ACROSS * ACROSS) as usize],
    /// The same for squares twice as big.
    far: [Span; (ACROSS * ACROSS / 4) as usize],
}

impl Column {
    fn new(y: i32) -> Self {
        Column {
            ends: (y, y),
            own: [NOTHING; (ACROSS * ACROSS) as usize],
            near: [NOTHING; (ACROSS * ACROSS) as usize],
            far: [NOTHING; (ACROSS * ACROSS / 4) as usize],
        }
    }
}

#[derive(Resource)]
pub(crate) struct Hills {
    columns: HashMap<(i32, i32), Column>,
    ground: Voxels,
    mark: Option<(u64, u64)>,
    /// Columns to read again, and to work `near` and `far` out for again.
    read: BTreeSet<(i32, i32)>,
    even: BTreeSet<(i32, i32)>,
    eye: Vec3A,
    ranges: (f32, f32),
    /// How far each look is, and how many are up close.
    steps: Vec<f32>,
    close: usize,
    done: Vec<bool>,
    /// For each direction and step, the slopes blocked up to there.
    blocked: Vec<Span>,
    /// The steepest slope blocked in each direction, and in the view.
    peaks: [f32; WAYS],
    steepest: f32,
    /// The first direction in view and how many are.
    view: (usize, usize),
    /// Counts up each time the ground is another one.
    version: u32,
    /// The distances terrain's levels of detail change at, as drawn.
    pub(crate) drawn: (f32, f32),
}

impl Default for Hills {
    fn default() -> Self {
        Hills {
            columns: HashMap::default(),
            ground: Voxels::default(),
            mark: None,
            read: BTreeSet::new(),
            even: BTreeSet::new(),
            eye: Vec3A::ZERO,
            ranges: (0.0, 0.0),
            steps: Vec::new(),
            close: 0,
            done: Vec::new(),
            blocked: Vec::new(),
            peaks: [f32::NEG_INFINITY; WAYS],
            steepest: f32::NEG_INFINITY,
            view: (0, 0),
            version: 0,
            drawn: (512.0, 1024.0),
        }
    }
}

impl Hills {
    /// Takes in what changed. New ground counts only once `settled`: when
    /// what is drawn has caught up with the cells.
    pub(crate) fn follow(&mut self, voxels: Option<&Voxels>, settled: bool) {
        let Some(voxels) = voxels.filter(|v| !v.is_empty()) else {
            if self.mark.take().is_some() {
                *self = Hills { version: self.version.wrapping_add(1), ..Hills::default() };
            }
            return;
        };
        let mark = voxels.mark();
        if self.mark != Some(mark) {
            let changed: Option<HashSet<_>> =
                self.mark.and_then(|m| voxels.changed_since(m)).map(|list| list.collect());
            self.mark = Some(mark);
            self.ground = voxels.clone();
            let changed = changed.unwrap_or_else(|| {
                self.columns.clear();
                self.read.clear();
                self.even.clear();
                voxels.chunks().collect()
            });
            for (x, y, z) in changed {
                let column = self.columns.entry((x, z)).or_insert_with(|| Column::new(y));
                column.ends = (column.ends.0.min(y), column.ends.1.max(y));
                self.read.insert((x, z));
            }
            for (x, z) in self.read.clone() {
                for at in around(x, z) {
                    if let Some(column) = self.columns.get_mut(&at) {
                        column.near.fill(NOTHING);
                        column.far.fill(NOTHING);
                        self.even.insert(at);
                    }
                }
            }
            self.forget();
        }
        if !settled {
            return;
        }
        for _ in 0..COLUMNS_A_FRAME {
            let Some(at) = self.read.pop_first() else { break };
            if let Some(column) = self.columns.get_mut(&at) {
                column.own = solid(&self.ground, at, column.ends);
            }
        }
        if !self.read.is_empty() || self.even.is_empty() {
            return;
        }
        for _ in 0..EVEN_A_FRAME {
            let Some(at) = self.even.pop_first() else { break };
            self.even_out(at);
        }
        self.forget();
    }

    fn forget(&mut self) {
        self.done.fill(false);
        self.version = self.version.wrapping_add(1);
    }

    pub(crate) fn version(&self) -> u32 {
        self.version
    }

    /// Whether `eye` is in the ground, or all but. (From in there its surface
    /// is see-through.)
    pub(crate) fn inside(&self, eye: Vec3A) -> bool {
        let (x, y, z) = cell_at(playlibre_instance::Vec3::new(
            eye.x - CELL / 2.0,
            eye.y - CELL / 2.0,
            eye.z - CELL / 2.0,
        ));
        (0..8).any(|i| self.ground.is_solid(x + (i & 1), y + (i >> 1 & 1), z + (i >> 2)))
    }

    fn even_out(&mut self, (cx, cz): (i32, i32)) {
        const PAD: i32 = 2;
        const SIDE: i32 = ACROSS + 2 * PAD;
        let mut own = [NOTHING; (SIDE * SIDE) as usize];
        for (x, z) in around(cx, cz) {
            let Some(column) = self.columns.get(&(x, z)) else { continue };
            for b in 0..ACROSS {
                for a in 0..ACROSS {
                    let (i, j) = ((x - cx) * ACROSS + a + PAD, (z - cz) * ACROSS + b + PAD);
                    if (0..SIDE).contains(&i) && (0..SIDE).contains(&j) {
                        own[(j * SIDE + i) as usize] = column.own[(b * ACROSS + a) as usize];
                    }
                }
            }
        }
        let over = |a: std::ops::Range<i32>, b: std::ops::Range<i32>| {
            let all = b
                .flat_map(|b| a.clone().map(move |a| (a, b)))
                .map(|(a, b)| own[((b + PAD) * SIDE + a + PAD) as usize])
                .fold((f32::NEG_INFINITY, f32::INFINITY), both);
            let all = (all.0 + SLACK, all.1 - SLACK);
            if all.0 < all.1 { all } else { NOTHING }
        };
        let Some(column) = self.columns.get_mut(&(cx, cz)) else { return };
        for b in 0..ACROSS {
            for a in 0..ACROSS {
                column.near[(b * ACROSS + a) as usize] = over(a - 1..a + 2, b - 1..b + 2);
            }
        }
        for b in 0..ACROSS / 2 {
            for a in 0..ACROSS / 2 {
                let (lo, hi) = over(2 * a - 2..2 * a + 4, 2 * b - 2..2 * b + 4);
                let (lo, hi) = (lo + ROUGH, hi - ROUGH);
                column.far[(b * ACROSS / 2 + a) as usize] = if lo < hi { (lo, hi) } else { NOTHING };
            }
        }
    }

    /// Looks round from `eye` over the directions the `corners` of the view
    /// point in. What is hidden is so from anywhere within `slack` of the eye.
    /// `false` when the ground can't be said to hide anything.
    pub(crate) fn look(&mut self, eye: Vec3A, slack: f32, corners: [Vec3A; 4], ranges: (f32, f32)) -> bool {
        if self.columns.is_empty() || !eye.is_finite() {
            return false;
        }
        if self.inside(eye) {
            return false;
        }
        let ahead = corners.iter().sum::<Vec3A>().xz();
        let Some(ahead) = ahead.try_normalize() else { return false };
        let mut turns = (0.0f32, 0.0f32);
        for c in corners {
            let c = c.xz();
            if c.dot(ahead) < c.length() * 0.05 || c.length() < 1e-3 {
                return false;
            }
            let turn = ahead.angle_to(c);
            turns = (turns.0.min(turn), turns.1.max(turn));
        }
        if self.eye.distance(eye) > SLACK - slack || self.ranges != ranges || self.steps.is_empty() {
            (self.eye, self.ranges) = (eye, ranges);
            // How far out groups are sure to be drawn at a level of detail
            // no rougher than the one a range ends.
            let out = |range: f32| {
                let r = range - GROUP_REACH;
                if r > eye.y.abs() { (r * r - eye.y * eye.y).sqrt().min(REACH) } else { 0.0 }
            };
            let (close, far) = (out(ranges.0), out(ranges.1));
            self.steps.clear();
            let mut r = STEP;
            while r <= close {
                self.steps.push(r);
                r += STEP;
            }
            self.close = self.steps.len();
            while r <= far {
                self.steps.push(r);
                r += FAR_STEP;
            }
            if self.steps.is_empty() {
                return false;
            }
            self.done.clear();
            self.done.resize(WAYS, false);
            self.blocked.resize(WAYS * self.steps.len(), NOTHING);
        }
        let from = ahead.y.atan2(ahead.x);
        // The camera may be off to the side of where it was looked from.
        const PAD: i32 = 8;
        let first = ((from + turns.0) / WAY).floor() as i32 - PAD;
        let last = ((from + turns.1) / WAY).floor() as i32 + PAD;
        self.view = (first.rem_euclid(WAYS as i32) as usize, (last - first + 1) as usize);
        self.steepest = f32::NEG_INFINITY;
        for i in 0..self.view.1 {
            let way = (self.view.0 + i) % WAYS;
            if !self.done[way] {
                self.done[way] = true;
                self.look_along(way);
            }
            self.steepest = self.steepest.max(self.peaks[way]);
        }
        true
    }

    fn look_along(&mut self, way: usize) {
        let (sin, cos) = ((way as f32 + 0.5) * WAY).sin_cos();
        let (mut blocked, mut peak) = (NOTHING, f32::NEG_INFINITY);
        let mut at = (i32::MAX, i32::MAX);
        let mut column = None;
        let count = self.steps.len();
        let out = &mut self.blocked[way * count..(way + 1) * count];
        for (i, (r, out)) in self.steps.iter().zip(out).enumerate() {
            let (x, z) = (self.eye.x + cos * r, self.eye.z + sin * r);
            let (a, b) = ((x / SQUARE).floor() as i32, (z / SQUARE).floor() as i32);
            let chunk = (a.div_euclid(ACROSS), b.div_euclid(ACROSS));
            if chunk != at {
                at = chunk;
                column = self.columns.get(&chunk);
            }
            if let Some(column) = column {
                let (a, b) = (a.rem_euclid(ACROSS), b.rem_euclid(ACROSS));
                let (lo, hi) = if i < self.close {
                    column.near[(b * ACROSS + a) as usize]
                } else {
                    column.far[(b / 2 * (ACROSS / 2) + a / 2) as usize]
                };
                if lo < hi {
                    let new = ((lo - self.eye.y) / r, (hi - self.eye.y) / r);
                    if new.0 <= blocked.1 && blocked.0 <= new.1 {
                        blocked = (blocked.0.min(new.0), blocked.1.max(new.1));
                    } else if blocked == NOTHING || new.1 - new.0 > blocked.1 - blocked.0 {
                        blocked = new;
                    }
                }
            }
            *out = blocked;
            peak = peak.max(blocked.1);
        }
        self.peaks[way] = peak;
    }

    /// Whether a box lined up with the world is wholly behind the ground,
    /// as last looked at.
    pub(crate) fn hide(&self, center: Vec3A, half: Vec3A) -> bool {
        let away = center - self.eye;
        let (half_y, wide) = (half.y + 0.5, half.xz().length() + 0.5);
        let r = away.xz().length();
        let (near, far) = (r - wide, r + wide);
        if near <= STEP {
            return false;
        }
        let (low, high) = (away.y - half_y, away.y + half_y);
        let low = low / if low < 0.0 { near } else { far };
        let high = high / if high > 0.0 { near } else { far };
        if high >= self.steepest {
            return false;
        }
        let count = self.steps.len();
        let before = self.steps.partition_point(|s| *s < near);
        let hidden = |way: usize| {
            let (lo, hi) = self.blocked[way * count + before - 1];
            lo < low && high < hi
        };
        if before == 0 {
            return false;
        }
        let middle = away.z.atan2(away.x);
        let turn = (wide / r).asin();
        let first = ((middle - turn) / WAY).floor() as i32;
        let last = ((middle + turn) / WAY).floor() as i32;
        let mut any = false;
        for way in first..=last {
            let way = way.rem_euclid(WAYS as i32) as usize;
            if (way + WAYS - self.view.0) % WAYS >= self.view.1 {
                continue;
            }
            if !hidden(way) {
                return false;
            }
            any = true;
        }
        any
    }
}

/// How far a chunk's far side can be from the middle of its group.
const GROUP_REACH: f32 = 4.0 * CHUNK_STUDS * 0.75;

fn around(x: i32, z: i32) -> impl Iterator<Item = (i32, i32)> {
    (-1..=1).flat_map(move |dz| (-1..=1).map(move |dx| (x + dx, z + dz)))
}

/// The tallest solid stretch all over each square of a column of chunks,
/// between the middles of its lowest and highest cells.
fn solid(
    voxels: &Voxels,
    (cx, cz): (i32, i32),
    (low, high): (i32, i32),
) -> [Span; (ACROSS * ACROSS) as usize] {
    if high - low >= TALLEST {
        return [NOTHING; (ACROSS * ACROSS) as usize];
    }
    let tall = (high - low + 1) * CHUNK;
    let cells = voxels.block((cx * CHUNK, low * CHUNK, cz * CHUNK), [CHUNK, tall, CHUNK]);
    let side = CHUNK as usize;
    let mut best = vec![(0i32, 0i32); side * side];
    let mut start = vec![0i32; side * side];
    for (y, layer) in cells.chunks(side * side).enumerate() {
        for (i, m) in layer.iter().enumerate() {
            if m.is_none_or(|m| m == Material::Water) {
                start[i] = y as i32 + 1;
            } else if y as i32 + 1 - start[i] > best[i].1 - best[i].0 {
                best[i] = (start[i], y as i32 + 1);
            }
        }
    }
    std::array::from_fn(|i| {
        let (a, b) = (i % ACROSS as usize * 2, i / ACROSS as usize * 2);
        let four = [(a, b), (a + 1, b), (a, b + 1), (a + 1, b + 1)].map(|(a, b)| best[b * side + a]);
        let lo = four.iter().map(|s| s.0).max().unwrap_or(0);
        let hi = four.iter().map(|s| s.1).min().unwrap_or(0);
        if hi - lo < 2 {
            return NOTHING;
        }
        let base = (low * CHUNK) as f32;
        ((base + lo as f32 + 0.5) * CELL, (base + hi as f32 - 0.5) * CELL)
    })
}

const _: () = assert!(REACH * PI / WAYS as f32 <= FAR_STEP - ROUGH - SLACK);

#[cfg(test)]
mod tests {
    use super::*;

    fn followed(voxels: &Voxels) -> Hills {
        let mut hills = Hills::default();
        for _ in 0..200 {
            hills.follow(Some(voxels), true);
        }
        assert!(hills.read.is_empty() && hills.even.is_empty());
        hills
    }

    fn corners(ahead: Vec3) -> [Vec3A; 4] {
        let at = Transform::default().looking_to(ahead, Vec3::Y);
        [(-1.0, -0.6), (1.0, -0.6), (1.0, 0.6), (-1.0, 0.6)]
            .map(|(x, y)| at.rotation.mul_vec3a(Vec3A::new(x, y, -1.0)))
    }

    #[test]
    fn only_what_rays_through_the_ground_miss_is_hidden() {
        let v = crate::terrain_view::speed::hills();
        let mut hills = followed(&v);
        let (mut hidden, mut all) = (0, 0);
        for (i, eye) in [(700.0, 848.0), (946.0, 1033.0), (1192.0, 959.0)].into_iter().enumerate() {
            let above = playlibre_instance::Vec3::new(eye.0, 1000.0, eye.1);
            let down = playlibre_instance::Vec3::new(0.0, -1.0, 0.0);
            let ground = 1000.0 - v.raycast(above, down, 1000.0).unwrap().0;
            let eye = Vec3A::new(eye.0, ground + 7.0, eye.1);
            let ahead = Quat::from_rotation_y(i as f32 * 1.7) * Vec3::NEG_Z;
            assert!(hills.look(eye + Vec3A::new(1.0, 0.0, -1.0), 0.0, corners(ahead), (512.0, 1024.0)));
            assert!(hills.look(eye, 0.0, corners(ahead), (512.0, 1024.0)));
            for n in 0..2000 {
                let spin = |k: f32| (n as f32 * k).fract() - 0.5;
                let center = Vec3A::new(spin(0.618) * 900.0, spin(0.414) * 160.0 + 40.0, spin(0.732) * 900.0)
                    + Vec3A::new(eye.x, 0.0, eye.z);
                let half = Vec3A::splat(1.0 + (n % 7) as f32);
                let out = center - eye;
                if out.normalize().dot(ahead.into()) < 0.8 {
                    continue;
                }
                all += 1;
                if !hills.hide(center, half) {
                    continue;
                }
                hidden += 1;
                for k in 0..27 {
                    let to = center
                        + half
                            * Vec3A::new(
                                (k % 3) as f32 - 1.0,
                                (k / 3 % 3) as f32 - 1.0,
                                (k / 9) as f32 - 1.0,
                            );
                    let to = to - eye;
                    let vec = |v: Vec3A| playlibre_instance::Vec3::new(v.x, v.y, v.z);
                    let reach = to.length();
                    assert!(v.raycast(vec(eye), vec(to / reach), reach).is_some(), "{center} from {eye}");
                }
            }
        }
        assert!(hidden * 5 > all && hidden < all, "{hidden} of {all}");
    }

    #[test]
    fn a_hole_shows_what_is_behind_at_once() {
        let mut v = Voxels::new();
        let mut cells = Vec::new();
        for x in -40..40 {
            for y in 0..20 {
                cells.extend((10..20).map(|z| ((x, y, z), Some(Material::Rock))));
            }
        }
        v.set_cells(cells);
        let mut hills = followed(&v);
        let eye = Vec3A::new(0.0, 30.0, 0.0);
        let (behind, half) = (Vec3A::new(0.0, 30.0, 140.0), Vec3A::splat(4.0));
        let look = |hills: &mut Hills| hills.look(eye, 0.0, corners(Vec3::Z), (512.0, 1024.0));
        assert!(look(&mut hills) && hills.hide(behind, half));
        assert!(!hills.hide(Vec3A::new(0.0, 300.0, 140.0), half));
        assert!(!hills.hide(Vec3A::new(0.0, 30.0, 30.0), half));
        v.fill_ball(playlibre_instance::Vec3::new(0.0, 30.0, 60.0), 40.0, None);
        hills.follow(Some(&v), false);
        assert!(look(&mut hills) && !hills.hide(behind, half));
        for _ in 0..9 {
            hills.follow(Some(&v), true);
        }
        assert!(look(&mut hills) && !hills.hide(behind, half));
        assert!(!hills.look(Vec3A::new(120.0, 30.0, 60.0), 0.0, corners(Vec3::X), (512.0, 1024.0)));
    }

    #[test]
    #[ignore = "timing; run by hand"]
    fn looking_round_speed() {
        let v = crate::terrain_view::speed::hills();
        let mut hills = followed(&v);
        let t = web_time::Instant::now();
        for i in 0..1000 {
            hills.look(Vec3A::new(i as f32 * 2.5, 200.0, 1000.0), 0.0, corners(Vec3::X), (512.0, 1024.0));
        }
        println!("look: {:?}", t.elapsed() / 1000);
        let t = web_time::Instant::now();
        let n = (0..100_000)
            .filter(|i| hills.hide(Vec3A::new(2800.0, 10.0, 900.0 + (i % 200) as f32), Vec3A::splat(8.0)))
            .count();
        println!("hide: {:?} ({n})", t.elapsed() / 100_000);
    }
}
