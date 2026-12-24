//! Terrain voxels: a grid of [`CELL`]-stud cubes, each empty (air) or
//! filled with a material. Cell `(x, y, z)` covers the box from
//! `(x, y, z) * CELL` to `(x + 1, y + 1, z + 1) * CELL` in world studs.
//!
//! Cells are kept in chunks of 16 × 16 × 16. Saved and sent as text: each
//! chunk is `cx,cy,cz:` followed by runs of `code*count`, chunks joined by
//! `;`, where a code is a material's place in [`TERRAIN_MATERIALS`] plus one.
//! A whole terrain's text starts with `v2;`; text without it is from before
//! cells were 4 studs, and is read as one-stud cells.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use foldhash::{HashMap, HashMapExt};

use crate::{Material, Vec3};

/// Studs along each side of a cell.
pub const CELL: f32 = 4.0;

/// The size of a chunk along each side, in cells.
pub const CHUNK: i32 = 16;

/// Studs along each side of a chunk.
pub const CHUNK_STUDS: f32 = CHUNK as f32 * CELL;

const HEADER: &str = "v2";
const CHUNK_CELLS: usize = (CHUNK * CHUNK * CHUNK) as usize;
const MAX_CHUNK: u32 = (i32::MAX / CHUNK / 2) as u32;

/// Materials terrain cells can be, in the order of their codes (code 0 is air).
pub const TERRAIN_MATERIALS: &[Material] = &[
    Material::Grass,
    Material::Sand,
    Material::Rock,
    Material::Snow,
    Material::Brick,
    Material::Wood,
    Material::Plastic,
    Material::SmoothPlastic,
    Material::Metal,
    Material::Neon,
    Material::Glass,
    // New materials go at the end, so saved codes keep their meaning.
    Material::Water,
    Material::Slate,
    Material::Concrete,
    Material::Cobblestone,
    Material::Ice,
    Material::WoodPlanks,
    Material::Mud,
    Material::Ground,
    Material::Basalt,
    Material::Asphalt,
    Material::LeafyGrass,
    Material::Salt,
    Material::Limestone,
    Material::Pavement,
    Material::Sandstone,
    Material::Glacier,
    Material::CrackedLava,
];

/// The code a material is stored as; 0 for air, or anything terrain can't be.
fn code_of(material: Material) -> u8 {
    TERRAIN_MATERIALS.iter().position(|m| *m == material).map_or(0, |i| i as u8 + 1)
}

fn material_of(code: u8) -> Option<Material> {
    if code > PARTIAL_WATER && code < PARTIAL_WATER + WATER_STEPS {
        return Some(Material::Water);
    }
    code.checked_sub(1).and_then(|i| TERRAIN_MATERIALS.get(i as usize)).copied()
}

/// Codes above this are water filling only the bottom of its cell:
/// `code - PARTIAL_WATER` [`WATER_STEPS`]ths of it (the reference engine
/// keeps how full each cell is, and draws water's top that high).
const PARTIAL_WATER: u8 = 239;

const WATER: u8 = 12;

fn is_water_code(code: u8) -> bool {
    code == WATER || (code > PARTIAL_WATER && code < PARTIAL_WATER + WATER_STEPS)
}

fn is_solid_code(code: u8) -> bool {
    code != 0 && code != WATER && usize::from(code) <= TERRAIN_MATERIALS.len()
}

/// How finely a cell's water height is kept.
const WATER_STEPS: u8 = 16;

/// The code for water filling `level` (0 to 1) of its cell; full water for
/// 1, and at least the smallest step.
fn water_code(level: f32) -> u8 {
    let steps = (level * f32::from(WATER_STEPS)).round().clamp(1.0, f32::from(WATER_STEPS)) as u8;
    if steps >= WATER_STEPS { code_of(Material::Water) } else { PARTIAL_WATER + steps }
}

/// How much of its cell a code's water fills, from 0 to 1 (0: not water).
fn water_level_of(code: u8) -> f32 {
    if code > PARTIAL_WATER && code < PARTIAL_WATER + WATER_STEPS {
        f32::from(code - PARTIAL_WATER) / f32::from(WATER_STEPS)
    } else if code != 0 && code == code_of(Material::Water) {
        1.0
    } else {
        0.0
    }
}

type Cells = [u8; CHUNK_CELLS];
type Key = (i32, i32, i32);

#[derive(Debug, Clone, PartialEq)]
struct Chunk {
    cells: Arc<Cells>,
    print: u64,
    water: bool,
}

impl Chunk {
    fn new(cells: Arc<Cells>) -> Self {
        let mut chunk = Chunk { cells, print: 0, water: false };
        chunk.look();
        chunk
    }

    fn look(&mut self) {
        self.print = print_of(&self.cells);
        self.water = self.cells.iter().any(|c| is_water_code(*c));
    }
}

#[derive(Debug)]
struct Log {
    id: u64,
    from: u64,
    entries: Vec<(u64, Key)>,
}

const MOST_LOGGED: usize = 4096;

impl Log {
    fn new(from: u64) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Log { id: NEXT.fetch_add(1, Ordering::Relaxed), from, entries: Vec::new() }
    }

    fn note(&mut self, version: u64, key: Key) {
        if self.entries.len() >= MOST_LOGGED {
            let mut old = self.entries.drain(..MOST_LOGGED / 2);
            self.from = old.next_back().map_or(self.from, |e| e.0);
        }
        self.entries.push((version, key));
    }
}

/// Every cell of terrain.
#[derive(Debug)]
pub struct Voxels {
    chunks: HashMap<Key, Chunk>,
    bounds: Option<(Key, Key)>,
    /// Goes up with every change, so viewers know when to look again.
    version: u64,
    log: Log,
}

impl Default for Voxels {
    fn default() -> Self {
        Voxels { chunks: HashMap::new(), bounds: None, version: 0, log: Log::new(0) }
    }
}

impl Clone for Voxels {
    fn clone(&self) -> Self {
        Voxels {
            chunks: self.chunks.clone(),
            bounds: self.bounds,
            version: self.version,
            log: Log::new(self.version),
        }
    }
}

impl PartialEq for Voxels {
    fn eq(&self, other: &Self) -> bool {
        self.version == other.version && self.chunks == other.chunks
    }
}

fn print_of(cells: &Cells) -> u64 {
    use std::hash::BuildHasher;
    foldhash::quality::FixedState::with_seed(0).hash_one(&cells[..]) | 1
}

struct Near<'a> {
    voxels: &'a Voxels,
    key: Key,
    cells: Option<&'a Cells>,
}

impl<'a> Near<'a> {
    fn new(voxels: &'a Voxels) -> Self {
        Near { voxels, key: (0, 0, 0), cells: voxels.cells((0, 0, 0)) }
    }

    fn is_solid(&mut self, x: i32, y: i32, z: i32) -> bool {
        let ((cx, lx), (cy, ly), (cz, lz)) = (split(x), split(y), split(z));
        if self.key != (cx, cy, cz) {
            self.key = (cx, cy, cz);
            self.cells = self.voxels.cells(self.key);
        }
        self.cells.is_some_and(|c| is_solid_code(c[index(lx, ly, lz)]))
    }
}

fn split(v: i32) -> (i32, usize) {
    (v.div_euclid(CHUNK), v.rem_euclid(CHUNK) as usize)
}

fn index(x: usize, y: usize, z: usize) -> usize {
    (y * CHUNK as usize + z) * CHUNK as usize + x
}

/// The most cells one fill or replace looks at: a flat 16384 by 16384
/// stud map 64 studs deep. Bigger (or endless, from a NaN or infinite size)
/// would keep the game busy for minutes and take gigabytes.
pub const MOST_EDIT_CELLS: u64 = 1 << 28;

/// Whether the cells from `min` to `max` (inclusive) are few enough for one edit.
pub fn fits_one_edit(min: (i32, i32, i32), max: (i32, i32, i32)) -> bool {
    let span = |lo: i32, hi: i32| (i64::from(hi) - i64::from(lo) + 1).max(0) as u64;
    span(min.0, max.0)
        .checked_mul(span(min.1, max.1))
        .and_then(|n| n.checked_mul(span(min.2, max.2)))
        .is_some_and(|n| n <= MOST_EDIT_CELLS)
}

/// The furthest a ray walks through terrain, as for parts.
const MOST_RAY_REACH: f32 = 1.0e6;

/// Terrain ends this many cells out: a billion studs from the middle of the
/// world, far enough from where whole numbers run out that a few cells or
/// a chunk can be added to any cell's place.
const EDGE: i32 = 1 << 28;

/// The cell a point is in; for a point past the end of the world, the cell
/// at the end of it, where terrain can't be.
pub fn cell_at(p: Vec3) -> (i32, i32, i32) {
    let cell = |v: f32| ((v / CELL).floor() as i32).clamp(-EDGE, EDGE);
    (cell(p.x), cell(p.y), cell(p.z))
}

/// The middle of a cell, in world studs.
pub fn middle_of(c: (i32, i32, i32)) -> Vec3 {
    Vec3::new((c.0 as f32 + 0.5) * CELL, (c.1 as f32 + 0.5) * CELL, (c.2 as f32 + 0.5) * CELL)
}

fn meets(origin: Vec3, dir: Vec3, reach: f32, lo: Key, hi: Key) -> bool {
    let (mut start, mut end) = (0.0f32, reach);
    for (o, d, lo, hi) in
        [(origin.x, dir.x, lo.0, hi.0), (origin.y, dir.y, lo.1, hi.1), (origin.z, dir.z, lo.2, hi.2)]
    {
        let (lo, hi) = (lo as f32 - 1.0, hi as f32 + 2.0);
        if d == 0.0 {
            if o < lo || o > hi {
                return false;
            }
        } else {
            let (a, b) = ((lo - o) / d, (hi - o) / d);
            start = start.max(a.min(b));
            end = end.min(a.max(b));
        }
    }
    start <= end
}

impl Voxels {
    pub fn new() -> Self {
        Self::default()
    }

    /// Changes with every edit.
    pub fn version(&self) -> u64 {
        self.version
    }

    pub fn is_empty(&self) -> bool {
        self.chunks.is_empty()
    }

    fn cells(&self, key: Key) -> Option<&Cells> {
        self.chunks.get(&key).map(|c| &*c.cells)
    }

    fn insert(&mut self, key: Key, chunk: Chunk) {
        self.grow(key);
        self.chunks.insert(key, chunk);
    }

    fn grow(&mut self, key: Key) {
        let (lo, hi) = self.bounds.unwrap_or((key, key));
        self.bounds = Some((
            (lo.0.min(key.0), lo.1.min(key.1), lo.2.min(key.2)),
            (hi.0.max(key.0), hi.1.max(key.1), hi.2.max(key.2)),
        ));
    }

    /// Where the changes so far end, for [`changed_since`](Self::changed_since).
    pub fn mark(&self) -> (u64, u64) {
        (self.log.id, self.version)
    }

    /// The chunks changed since `mark` (some maybe twice), or `None` when
    /// that isn't known any more: look at them all.
    pub fn changed_since(&self, mark: (u64, u64)) -> Option<impl Iterator<Item = (i32, i32, i32)> + '_> {
        let known = mark.0 == self.log.id && (self.log.from..=self.version).contains(&mark.1);
        known.then(|| {
            let start = self.log.entries.partition_point(|e| e.0 <= mark.1);
            self.log.entries[start..].iter().map(|e| e.1)
        })
    }

    /// What fills a cell, or `None` for air.
    pub fn get(&self, x: i32, y: i32, z: i32) -> Option<Material> {
        let ((cx, lx), (cy, ly), (cz, lz)) = (split(x), split(y), split(z));
        let chunk = self.cells((cx, cy, cz))?;
        material_of(chunk[index(lx, ly, lz)])
    }

    /// Whether a cell is filled with something that isn't water.
    pub fn is_solid(&self, x: i32, y: i32, z: i32) -> bool {
        let ((cx, lx), (cy, ly), (cz, lz)) = (split(x), split(y), split(z));
        self.cells((cx, cy, cz)).is_some_and(|c| is_solid_code(c[index(lx, ly, lz)]))
    }

    /// Whether a cell is water.
    pub fn is_water(&self, x: i32, y: i32, z: i32) -> bool {
        self.get(x, y, z) == Some(Material::Water)
    }

    /// The chunks that hold any water.
    pub fn water_chunks(&self) -> Vec<(i32, i32, i32)> {
        self.chunks.iter().filter(|(_, c)| c.water).map(|(key, _)| *key).collect()
    }

    /// How much of a cell its water fills, from the cell's bottom up: 1 for
    /// a full cell, 0 for one that isn't water.
    pub fn water_level(&self, x: i32, y: i32, z: i32) -> f32 {
        let ((cx, lx), (cy, ly), (cz, lz)) = (split(x), split(y), split(z));
        self.cells((cx, cy, cz)).map_or(0.0, |chunk| water_level_of(chunk[index(lx, ly, lz)]))
    }

    /// Fills a cell with water `level` (0 to 1) of the way up.
    pub fn set_water(&mut self, x: i32, y: i32, z: i32, level: f32) {
        self.put(x, y, z, water_code(level));
        self.tidy([(x.div_euclid(CHUNK), y.div_euclid(CHUNK), z.div_euclid(CHUNK))]);
        self.version += 1;
    }

    /// Whether the point `p` is in water.
    pub fn water_at(&self, p: Vec3) -> bool {
        let (x, y, z) = cell_at(p);
        let level = self.water_level(x, y, z);
        level > 0.0 && p.y < (y as f32 + level) * CELL
    }

    /// The height of the ground at `(x, z)` for something whose feet are at
    /// `feet`, as terrain is drawn: smooth, sloping between neighbouring
    /// cells that are a step apart instead of in stairs. Columns
    /// more than a step higher or lower are cliffs, not slopes, and are
    /// left out. `None` when there is no top of the ground near the feet.
    pub fn ground_height(&self, x: f32, z: f32, feet: f32) -> Option<f32> {
        if ![x, z, feet].iter().all(|v| v.is_finite() && v.abs() < 1.0e7) {
            return None;
        }
        let (x, z, feet) = (x / CELL, z / CELL, feet / CELL);
        let base = feet.floor() as i32;
        // The top of the ground in a column, near the feet.
        let mut near = Near::new(self);
        let mut top = |cx: i32, cz: i32| {
            (base - 2..=base + 1)
                .rev()
                .find(|&y| near.is_solid(cx, y, cz) && !near.is_solid(cx, y + 1, cz))
                .map(|y| (y + 1) as f32)
        };
        let own = top(x.floor() as i32, z.floor() as i32)?;
        // Heights sit at the middles of the cells; between them the ground
        // slopes evenly.
        let (fx, fz) = (x - 0.5, z - 0.5);
        let (ix, iz) = (fx.floor() as i32, fz.floor() as i32);
        let (tx, tz) = (fx - ix as f32, fz - iz as f32);
        let mut height =
            |cx: i32, cz: i32| top(cx, cz).filter(|h| (h - own).abs() <= 1.0 + 1e-3).unwrap_or(own);
        let near = height(ix, iz) * (1.0 - tx) + height(ix + 1, iz) * tx;
        let far = height(ix, iz + 1) * (1.0 - tx) + height(ix + 1, iz + 1) * tx;
        Some((near * (1.0 - tz) + far * tz) * CELL)
    }

    fn put(&mut self, x: i32, y: i32, z: i32, code: u8) {
        let ((cx, lx), (cy, ly), (cz, lz)) = (split(x), split(y), split(z));
        let key = (cx, cy, cz);
        if code != 0 && !self.chunks.contains_key(&key) {
            self.insert(key, Chunk::new(Arc::new([0; CHUNK_CELLS])));
        }
        if let Some(chunk) = self.chunks.get_mut(&key) {
            Arc::make_mut(&mut chunk.cells)[index(lx, ly, lz)] = code;
        }
    }

    /// Drops the given chunks if they ended up empty. (Only the chunks an
    /// edit touched: looking over every chunk of a big map on each edit
    /// cost more than the edit.)
    fn tidy(&mut self, touched: impl IntoIterator<Item = Key>) {
        for key in touched {
            if let Some(chunk) = self.chunks.get_mut(&key) {
                if chunk.cells.iter().all(|v| *v == 0) {
                    self.chunks.remove(&key);
                } else {
                    chunk.look();
                }
            }
            self.log.note(self.version + 1, key);
        }
    }

    /// Fills one cell (`None` empties it).
    pub fn set(&mut self, x: i32, y: i32, z: i32, material: Option<Material>) {
        self.put(x, y, z, material.map_or(0, code_of));
        self.tidy([(x.div_euclid(CHUNK), y.div_euclid(CHUNK), z.div_euclid(CHUNK))]);
        self.version += 1;
    }

    /// Fills every cell whose middle is inside `test`, within the cells
    /// from `min` to `max` (inclusive). Returns how many cells changed.
    fn fill_where(
        &mut self,
        min: (i32, i32, i32),
        max: (i32, i32, i32),
        material: Option<Material>,
        test: impl Fn(Vec3) -> bool,
    ) -> usize {
        let code = material.map_or(0, code_of);
        self.change_where(min, max, code != 0, |p, now| (now != code && test(middle_of(p))).then_some(code))
    }

    /// Turns every cell of `from` in the cells from `min` to `max`
    /// (inclusive) into `to` (`None` is air). Returns how many changed.
    pub fn replace(
        &mut self,
        min: (i32, i32, i32),
        max: (i32, i32, i32),
        from: Option<Material>,
        to: Option<Material>,
    ) -> usize {
        let (from, to) = (from.map_or(0, code_of), to.map_or(0, code_of));
        if from == to {
            return 0;
        }
        let water = from != 0 && from == code_of(Material::Water);
        self.change_where(min, max, from == 0, |_, now| {
            (now == from || (water && water_level_of(now) > 0.0)).then_some(to)
        })
    }

    /// Looks at every cell from `min` to `max` (inclusive) and sets the
    /// code `change` gives (from its position and current code), a chunk at
    /// a time. Chunks not there yet are looked at only when `fill_empty`.
    fn change_where(
        &mut self,
        min: (i32, i32, i32),
        max: (i32, i32, i32),
        fill_empty: bool,
        change: impl Fn((i32, i32, i32), u8) -> Option<u8>,
    ) -> usize {
        // (Wholly past the end, no cells are left between the two.)
        let max = (max.0.min(EDGE - 1), max.1.min(EDGE - 1), max.2.min(EDGE - 1));
        let min = (min.0.max(1 - EDGE), min.1.max(1 - EDGE), min.2.max(1 - EDGE));
        if !fits_one_edit(min, max) {
            return 0;
        }
        let mut changed = 0;
        let mut touched = Vec::new();
        // A chunk at a time, straight into its cells.
        let (lo, hi) = (
            (min.0.div_euclid(CHUNK), min.1.div_euclid(CHUNK), min.2.div_euclid(CHUNK)),
            (max.0.div_euclid(CHUNK), max.1.div_euclid(CHUNK), max.2.div_euclid(CHUNK)),
        );
        for cy in lo.1..=hi.1 {
            for cz in lo.2..=hi.2 {
                for cx in lo.0..=hi.0 {
                    let key = (cx, cy, cz);
                    let existing = self.cells(key);
                    if !fill_empty && existing.is_none() {
                        continue;
                    }
                    let mut cells: Option<Arc<Cells>> = None;
                    let old = existing.unwrap_or(&[0; CHUNK_CELLS]);
                    let base = (cx * CHUNK, cy * CHUNK, cz * CHUNK);
                    let span = |lo: i32, hi: i32, start: i32| lo.max(start)..=hi.min(start + CHUNK - 1);
                    for y in span(min.1, max.1, base.1) {
                        for z in span(min.2, max.2, base.2) {
                            for x in span(min.0, max.0, base.0) {
                                let at = index(
                                    (x - base.0) as usize,
                                    (y - base.1) as usize,
                                    (z - base.2) as usize,
                                );
                                if let Some(code) = change((x, y, z), old[at])
                                    && code != old[at]
                                {
                                    let cells = cells.get_or_insert_with(|| Arc::new(*old));
                                    Arc::make_mut(cells)[at] = code;
                                    changed += 1;
                                }
                            }
                        }
                    }
                    if let Some(cells) = cells {
                        self.insert(key, Chunk { cells, print: 0, water: false });
                        touched.push(key);
                    }
                }
            }
        }
        self.tidy(touched);
        if changed > 0 {
            self.version += 1;
        }
        changed
    }

    /// Fills a box, turned by `rotation` (its three axes), centred on
    /// `centre`, `size` studs big. Air empties it.
    pub fn fill_block(
        &mut self,
        centre: Vec3,
        axes: [Vec3; 3],
        size: Vec3,
        material: Option<Material>,
    ) -> usize {
        let half = size * 0.5;
        // The box's reach along each world axis.
        let reach = Vec3::new(
            (axes[0].x * half.x).abs() + (axes[1].x * half.y).abs() + (axes[2].x * half.z).abs(),
            (axes[0].y * half.x).abs() + (axes[1].y * half.y).abs() + (axes[2].y * half.z).abs(),
            (axes[0].z * half.x).abs() + (axes[1].z * half.y).abs() + (axes[2].z * half.z).abs(),
        );
        let (min, max) = (cell_at(centre - reach), cell_at(centre + reach));
        // Upright water fills cells as far up as it reaches, as the
        // reference engine keeps how full each cell is: a lake whose top
        // is partway up a cell has its surface there, not at the cell's top.
        if material == Some(Material::Water) && axes[1].y.abs() > 0.999 {
            let (bottom, top) = (centre.y - reach.y, centre.y + reach.y);
            let full = code_of(Material::Water);
            return self.change_where(min, max, true, |c, now| {
                let p = middle_of(c);
                let d = p - centre;
                if d.dot(axes[0]).abs() > half.x || d.dot(axes[2]).abs() > half.z {
                    return None;
                }
                let low = c.1 as f32 * CELL;
                let wet = (top.min(low + CELL) - bottom.max(low)) / CELL;
                if wet * f32::from(WATER_STEPS) < 0.5 {
                    return None;
                }
                let code = if wet >= 1.0 { full } else { water_code(wet) };
                let was = water_level_of(now);
                (if was > 0.0 { water_level_of(code) > was } else { now != code }).then_some(code)
            });
        }
        self.fill_where(min, max, material, |p| {
            let d = p - centre;
            d.dot(axes[0]).abs() <= half.x && d.dot(axes[1]).abs() <= half.y && d.dot(axes[2]).abs() <= half.z
        })
    }

    /// Fills an upright (along `axes[1]`) cylinder `height` tall. Air empties it.
    pub fn fill_cylinder(
        &mut self,
        centre: Vec3,
        axes: [Vec3; 3],
        height: f32,
        radius: f32,
        material: Option<Material>,
    ) -> usize {
        let reach = height.max(radius * 2.0);
        let r = Vec3::new(reach, reach, reach);
        let (min, max) = (cell_at(centre - r), cell_at(centre + r));
        self.fill_where(min, max, material, |p| {
            let d = p - centre;
            let along = d.dot(axes[1]);
            let off = d - axes[1] * along;
            along.abs() <= height / 2.0 && off.length() <= radius
        })
    }

    /// Fills a wedge the shape of a wedge part: `size` studs, turned by
    /// `rotation` (its three axes), sloping from its top at the back (+Z)
    /// down to its front (-Z). Air empties it.
    pub fn fill_wedge(
        &mut self,
        centre: Vec3,
        axes: [Vec3; 3],
        size: Vec3,
        material: Option<Material>,
    ) -> usize {
        let half = size * 0.5;
        let reach = half.length();
        let r = Vec3::new(reach, reach, reach);
        let (min, max) = (cell_at(centre - r), cell_at(centre + r));
        self.fill_where(min, max, material, |p| {
            let d = p - centre;
            let (x, y, z) = (d.dot(axes[0]), d.dot(axes[1]), d.dot(axes[2]));
            let inside = x.abs() <= half.x && y.abs() <= half.y && z.abs() <= half.z;
            // How high the slope is here, 0 at the front to 1 at the back.
            inside && (y + half.y) / size.y.max(1e-3) <= (z + half.z) / size.z.max(1e-3)
        })
    }

    /// Fills a ball. Air empties it.
    pub fn fill_ball(&mut self, centre: Vec3, radius: f32, material: Option<Material>) -> usize {
        let r = Vec3::new(radius, radius, radius);
        let (min, max) = (cell_at(centre - r), cell_at(centre + r));
        self.fill_where(min, max, material, |p| (p - centre).length() <= radius)
    }

    /// Sets many cells at once (`None` empties one).
    pub fn set_cells(&mut self, cells: impl IntoIterator<Item = ((i32, i32, i32), Option<Material>)>) {
        let mut touched = Vec::new();
        for ((x, y, z), material) in cells {
            self.put(x, y, z, material.map_or(0, code_of));
            let key = (x.div_euclid(CHUNK), y.div_euclid(CHUNK), z.div_euclid(CHUNK));
            if touched.last() != Some(&key) {
                touched.push(key);
            }
        }
        touched.sort_unstable();
        touched.dedup();
        self.tidy(touched);
        self.version += 1;
    }

    /// Changes the material of the filled cells in a ball, leaving air alone.
    pub fn paint_ball(&mut self, centre: Vec3, radius: f32, material: Material) -> usize {
        let r = Vec3::new(radius, radius, radius);
        let (min, max) = (cell_at(centre - r), cell_at(centre + r));
        if !fits_one_edit(min, max) {
            return 0;
        }
        let code = code_of(material);
        let mut changed = Vec::new();
        for y in min.1..=max.1 {
            for z in min.2..=max.2 {
                for x in min.0..=max.0 {
                    if (middle_of((x, y, z)) - centre).length() <= radius
                        && self.get(x, y, z).is_some_and(|m| code_of(m) != code)
                    {
                        changed.push(((x, y, z), Some(material)));
                    }
                }
            }
        }
        let n = changed.len();
        if n > 0 {
            self.set_cells(changed);
        }
        n
    }

    /// Empties every cell.
    pub fn clear(&mut self) {
        if !self.chunks.is_empty() {
            self.chunks.clear();
            self.bounds = None;
            self.version += 1;
            self.log = Log::new(self.version);
        }
    }

    /// The chunks that have anything in them, by chunk position.
    pub fn chunks(&self) -> impl Iterator<Item = (i32, i32, i32)> + '_ {
        self.chunks.keys().copied()
    }

    /// The chunks there are from `lo` to `hi` (inclusive), in any order. Quick
    /// for a box of any size: it looks up each place in a small one, and
    /// goes through the chunks for a big one.
    pub fn chunks_between(&self, lo: Key, hi: Key) -> Vec<Key> {
        let places = [(lo.0, hi.0), (lo.1, hi.1), (lo.2, hi.2)]
            .into_iter()
            .fold(1u64, |n, (lo, hi)| n.saturating_mul((i64::from(hi) - i64::from(lo) + 1).max(0) as u64));
        if places > self.chunks.len() as u64 {
            let within = |v: i32, lo: i32, hi: i32| (lo..=hi).contains(&v);
            return self
                .chunks()
                .filter(|c| within(c.0, lo.0, hi.0) && within(c.1, lo.1, hi.1) && within(c.2, lo.2, hi.2))
                .collect();
        }
        let mut out = Vec::new();
        for x in lo.0..=hi.0 {
            for y in lo.1..=hi.1 {
                for z in lo.2..=hi.2 {
                    if self.chunks.contains_key(&(x, y, z)) {
                        out.push((x, y, z));
                    }
                }
            }
        }
        out
    }

    pub fn raw_chunks(&self) -> impl Iterator<Item = ((i32, i32, i32), &[u8])> + '_ {
        self.chunks.iter().map(|(k, c)| (*k, &c.cells[..]))
    }

    pub fn from_raw<'a>(chunks: impl IntoIterator<Item = ((i32, i32, i32), &'a [u8])>) -> Voxels {
        let mut out = Voxels::default();
        for (key, cells) in chunks {
            if let Ok(cells) = <[u8; CHUNK_CELLS]>::try_from(cells) {
                out.insert(key, Chunk::new(Arc::new(cells)));
            }
        }
        out
    }

    /// A copy of just the given chunks and the chunks touching them.
    pub fn copy_around(&self, chunks: &[(i32, i32, i32)]) -> Voxels {
        let mut out = Voxels { version: self.version, ..Voxels::default() };
        for &(cx, cy, cz) in chunks {
            for dy in -1..=1 {
                for dz in -1..=1 {
                    for dx in -1..=1 {
                        let key = (cx + dx, cy + dy, cz + dz);
                        if out.chunks.contains_key(&key) {
                            continue;
                        }
                        if let Some(chunk) = self.chunks.get(&key) {
                            out.insert(key, chunk.clone());
                        }
                    }
                }
            }
        }
        out
    }

    /// A number that changes when a chunk's cells do (0 for an empty chunk).
    pub fn chunk_fingerprint(&self, chunk: (i32, i32, i32)) -> u64 {
        self.chunks.get(&chunk).map_or(0, |c| c.print)
    }

    /// What fills each cell of the cube `side` cells wide from `origin`,
    /// row by row (index `(y * side + z) * side + x`).
    pub fn cube(&self, origin: (i32, i32, i32), side: i32) -> Vec<Option<Material>> {
        self.block(origin, [side; 3])
    }

    /// What fills each cell of the block `size` cells big from `origin`,
    /// row by row (index `(y * size[2] + z) * size[0] + x`). Read a chunk at
    /// a time, which is many times quicker than asking cell by cell.
    pub fn block(&self, origin: (i32, i32, i32), size: [i32; 3]) -> Vec<Option<Material>> {
        let size = size.map(|v| v.max(0));
        let mut out = vec![None; size.iter().map(|v| *v as usize).product()];
        if out.is_empty() {
            return out;
        }
        let materials: [Option<Material>; 256] = std::array::from_fn(|code| material_of(code as u8));
        let end = (origin.0 + size[0] - 1, origin.1 + size[1] - 1, origin.2 + size[2] - 1);
        for cy in split(origin.1).0..=split(end.1).0 {
            for cz in split(origin.2).0..=split(end.2).0 {
                for cx in split(origin.0).0..=split(end.0).0 {
                    let Some(cells) = self.cells((cx, cy, cz)) else { continue };
                    // The part of this chunk inside the block, in world cells.
                    let span = |c: i32, o: i32, e: i32| ((c * CHUNK).max(o), (c * CHUNK + CHUNK - 1).min(e));
                    let (ys, zs, xs) =
                        (span(cy, origin.1, end.1), span(cz, origin.2, end.2), span(cx, origin.0, end.0));
                    let wide = (xs.1 - xs.0 + 1) as usize;
                    for y in ys.0..=ys.1 {
                        for z in zs.0..=zs.1 {
                            let from = index(split(xs.0).1, split(y).1, split(z).1);
                            let to = (((y - origin.1) * size[2] + (z - origin.2)) * size[0]
                                + (xs.0 - origin.0)) as usize;
                            for (o, code) in out[to..to + wide].iter_mut().zip(&cells[from..from + wide]) {
                                *o = materials[usize::from(*code)];
                            }
                        }
                    }
                }
            }
        }
        out
    }

    /// Every filled cell of one chunk, as world cell positions.
    pub fn cells_in_chunk(&self, chunk: (i32, i32, i32)) -> Vec<((i32, i32, i32), Material)> {
        let Some(cells) = self.cells(chunk) else { return Vec::new() };
        let mut out = Vec::new();
        for y in 0..CHUNK as usize {
            for z in 0..CHUNK as usize {
                for x in 0..CHUNK as usize {
                    if let Some(m) = material_of(cells[index(x, y, z)]) {
                        let at = (
                            chunk.0 * CHUNK + x as i32,
                            chunk.1 * CHUNK + y as i32,
                            chunk.2 * CHUNK + z as i32,
                        );
                        out.push((at, m));
                    }
                }
            }
        }
        out
    }

    /// Filled cells inside the box from `min` to `max` (world studs), as
    /// boxes: runs of cells along X merged into one.
    pub fn boxes_in(&self, min: Vec3, max: Vec3) -> Vec<(Vec3, Vec3)> {
        let (lo, hi) = (cell_at(min), cell_at(max));
        let chunk = |c: Key| (c.0.div_euclid(CHUNK), c.1.div_euclid(CHUNK), c.2.div_euclid(CHUNK));
        // Only where there are chunks: a part may be a million studs long.
        // Chunks side by side along X are looked through as one.
        let mut chunks = self.chunks_between(chunk(lo), chunk(hi));
        chunks.sort_unstable_by_key(|c| (c.1, c.2, c.0));
        let mut out = Vec::new();
        let mut near = Near::new(self);
        for row in chunks.chunk_by(|a, b| (a.0 + 1, a.1, a.2) == *b) {
            let (first, last) = (row[0], row[row.len() - 1]);
            let end = |hi: i32, chunk: i32| hi.min(chunk * CHUNK + CHUNK - 1);
            let (x0, x1) = (lo.0.max(first.0 * CHUNK), end(hi.0, last.0));
            for y in lo.1.max(first.1 * CHUNK)..=end(hi.1, first.1) {
                for z in lo.2.max(first.2 * CHUNK)..=end(hi.2, first.2) {
                    let mut run: Option<i32> = None;
                    for x in x0..=x1 + 1 {
                        let solid = x <= x1 && near.is_solid(x, y, z);
                        match (solid, run) {
                            (true, None) => run = Some(x),
                            (false, Some(start)) => {
                                out.push((
                                    Vec3::new(start as f32, y as f32, z as f32) * CELL,
                                    Vec3::new(x as f32, y as f32 + 1.0, z as f32 + 1.0) * CELL,
                                ));
                                run = None;
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
        out
    }

    /// The first filled cell a ray from `origin` along `dir` (a unit vector)
    /// meets within `reach` studs: the distance, the face's outward normal and
    /// the cell. A ray starting inside a filled cell doesn't hit it.
    pub fn raycast(&self, origin: Vec3, dir: Vec3, reach: f32) -> Option<(f32, Vec3, (i32, i32, i32))> {
        let (lo, hi) = self.bounds?;
        if self.chunks.is_empty() || ![origin.x, origin.y, origin.z].iter().all(|v| v.is_finite()) {
            return None;
        }
        let reach = reach.min(MOST_RAY_REACH) / CELL;
        let origin = origin * (1.0 / CELL);
        // Past the last chunk on the way out there is nothing to hit.
        let (lo, hi) = (
            (lo.0 * CHUNK, lo.1 * CHUNK, lo.2 * CHUNK),
            (hi.0 * CHUNK + CHUNK - 1, hi.1 * CHUNK + CHUNK - 1, hi.2 * CHUNK + CHUNK - 1),
        );
        if !meets(origin, dir, reach, lo, hi) {
            return None;
        }
        let mut near = Near::new(self);
        let leaving = |c: i32, s: i32, lo: i32, hi: i32| (s > 0 && c > hi) || (s < 0 && c < lo);
        let mut cell = (origin.x.floor() as i32, origin.y.floor() as i32, origin.z.floor() as i32);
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
        let next = |p: f32, c: i32, s: i32, d: f32| {
            if s == 0 { f32::INFINITY } else { ((c + (s > 0) as i32) as f32 - p) / d }
        };
        let delta = |d: f32| if d == 0.0 { f32::INFINITY } else { 1.0 / d.abs() };
        let mut t_max = Vec3::new(
            next(origin.x, cell.0, sx, dir.x),
            next(origin.y, cell.1, sy, dir.y),
            next(origin.z, cell.2, sz, dir.z),
        );
        let t_delta = Vec3::new(delta(dir.x), delta(dir.y), delta(dir.z));
        loop {
            let (t, normal) = if t_max.x <= t_max.y && t_max.x <= t_max.z {
                cell.0 += sx;
                let t = t_max.x;
                t_max.x += t_delta.x;
                (t, Vec3::new(-sx as f32, 0.0, 0.0))
            } else if t_max.y <= t_max.z {
                cell.1 += sy;
                let t = t_max.y;
                t_max.y += t_delta.y;
                (t, Vec3::new(0.0, -sy as f32, 0.0))
            } else {
                cell.2 += sz;
                let t = t_max.z;
                t_max.z += t_delta.z;
                (t, Vec3::new(0.0, 0.0, -sz as f32))
            };
            if t > reach
                || !t.is_finite()
                || leaving(cell.0, sx, lo.0, hi.0)
                || leaving(cell.1, sy, lo.1, hi.1)
                || leaving(cell.2, sz, lo.2, hi.2)
            {
                return None;
            }
            if near.is_solid(cell.0, cell.1, cell.2) {
                return Some((t * CELL, normal, cell));
            }
        }
    }

    /// As text, for saving and sending.
    pub fn encode(&self) -> String {
        let mut keys: Vec<Key> = self.chunks.keys().copied().collect();
        keys.sort_unstable();
        let chunks = self.encode_chunks(keys);
        if chunks.is_empty() { HEADER.to_owned() } else { format!("{HEADER};{chunks}") }
    }

    /// [`encode`](Self::encode) for only some chunks; an empty one is sent
    /// as all air.
    pub fn encode_chunks(&self, chunks: impl IntoIterator<Item = (i32, i32, i32)>) -> String {
        const AIR: [u8; CHUNK_CELLS] = [0; CHUNK_CELLS];
        let mut out = String::new();
        for (cx, cy, cz) in chunks {
            let cells = self.cells((cx, cy, cz)).unwrap_or(&AIR);
            if !out.is_empty() {
                out.push(';');
            }
            out.push_str(&format!("{cx},{cy},{cz}:"));
            let mut i = 0;
            let mut first = true;
            while i < CHUNK_CELLS {
                let code = cells[i];
                let mut n = 1;
                while i + n < CHUNK_CELLS && cells[i + n] == code {
                    n += 1;
                }
                if !first {
                    out.push(',');
                }
                first = false;
                if n == 1 {
                    out.push_str(&code.to_string());
                } else {
                    out.push_str(&format!("{code}*{n}"));
                }
                i += n;
            }
        }
        out
    }

    /// Replaces the chunks in [`encode_chunks`](Self::encode_chunks)'s text,
    /// leaving the rest.
    pub fn patch(&mut self, text: &str) {
        let mut parts = Self::parse(text);
        let named = text.split(';').filter_map(|chunk| {
            let at: Vec<i32> =
                chunk.split_once(':')?.0.split(',').filter_map(|v| v.trim().parse().ok()).collect();
            let [cx, cy, cz] = at[..] else { return None };
            Some((cx, cy, cz))
        });
        for key in named {
            match parts.chunks.remove(&key) {
                Some(chunk) => self.insert(key, chunk),
                None => {
                    self.chunks.remove(&key);
                }
            }
            self.log.note(self.version + 1, key);
        }
        self.version += 1;
    }

    /// Reads [`encode`](Self::encode)'s text. Anything malformed is skipped.
    pub fn decode(text: &str) -> Voxels {
        if text.split(';').any(|c| c.trim() == HEADER) {
            Self::parse(text)
        } else {
            Self::parse(text).shrunk()
        }
    }

    /// One-stud cells as cells [`CELL`] studs across: a cell is filled
    /// when at least a quarter of the small cells in it were, with the
    /// commonest of their materials.
    fn shrunk(&self) -> Voxels {
        let n = CELL as i32;
        let mut counts: std::collections::HashMap<(i32, i32, i32), Vec<(u8, u32)>> = Default::default();
        for (&(cx, cy, cz), chunk) in &self.chunks {
            for (i, &code) in chunk.cells.iter().enumerate().filter(|(_, c)| **c != 0) {
                let (x, z, y) = (i as i32 % CHUNK, (i as i32 / CHUNK) % CHUNK, i as i32 / (CHUNK * CHUNK));
                let at = (
                    (cx * CHUNK + x).div_euclid(n),
                    (cy * CHUNK + y).div_euclid(n),
                    (cz * CHUNK + z).div_euclid(n),
                );
                let seen = counts.entry(at).or_default();
                match seen.iter_mut().find(|c| c.0 == code) {
                    Some(c) => c.1 += 1,
                    None => seen.push((code, 1)),
                }
            }
        }
        let mut out = Voxels::default();
        let quarter = (n * n * n / 4) as u32;
        out.set_cells(counts.into_iter().filter_map(|(at, seen)| {
            let total: u32 = seen.iter().map(|c| c.1).sum();
            let most = seen.iter().max_by_key(|c| (c.1, std::cmp::Reverse(c.0)))?.0;
            (total >= quarter).then(|| (at, material_of(most)))
        }));
        out.version = 1;
        out.log = Log::new(1);
        out
    }

    fn parse(text: &str) -> Voxels {
        let mut voxels = Voxels::default();
        for chunk in text.split(';').filter(|c| !c.trim().is_empty()) {
            let Some((at, runs)) = chunk.split_once(':') else { continue };
            let at: Vec<i32> = at.split(',').filter_map(|v| v.trim().parse().ok()).collect();
            let [cx, cy, cz] = at[..] else { continue };
            if [cx, cy, cz].iter().any(|c| c.unsigned_abs() > MAX_CHUNK) {
                continue;
            }
            let mut cells = [0u8; CHUNK_CELLS];
            let mut i: usize = 0;
            for run in runs.split(',') {
                let (code, n) = match run.split_once('*') {
                    Some((c, n)) => (c.trim().parse::<u8>().ok(), n.trim().parse::<usize>().ok()),
                    None => (run.trim().parse::<u8>().ok(), Some(1)),
                };
                let (Some(code), Some(n)) = (code, n) else { break };
                let code = if material_of(code).is_some() { code } else { 0 };
                let end = i.saturating_add(n).min(CHUNK_CELLS);
                cells[i..end].fill(code);
                i = end;
            }
            if cells.iter().any(|c| *c != 0) {
                voxels.insert((cx, cy, cz), Chunk::new(Arc::new(cells)));
            }
        }
        voxels.version = 1;
        voxels.log = Log::new(1);
        voxels
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AXES: [Vec3; 3] = [Vec3::new(1.0, 0.0, 0.0), Vec3::new(0.0, 1.0, 0.0), Vec3::new(0.0, 0.0, 1.0)];

    #[test]
    fn water_has_its_own_code() {
        assert_eq!(code_of(Material::Water), WATER);
        for code in 0..=255 {
            let m = material_of(code);
            assert_eq!(is_water_code(code), m == Some(Material::Water), "{code}");
            assert_eq!(is_solid_code(code), m.is_some_and(|m| m != Material::Water), "{code}");
        }
    }

    #[test]
    fn changes_are_known_by_chunk() {
        let mut v = Voxels::new();
        v.set(1, 1, 1, Some(Material::Rock));
        let mark = v.mark();
        let since = |v: &Voxels, mark| v.changed_since(mark).map(|c| c.collect::<Vec<_>>());
        assert_eq!(since(&v, mark), Some(vec![]));
        v.set(20, 1, 1, Some(Material::Water));
        v.set(1, 1, 1, None);
        assert_eq!(since(&v, mark), Some(vec![(1, 0, 0), (0, 0, 0)]));
        assert_eq!(v.water_chunks(), vec![(1, 0, 0)]);
        assert_eq!(since(&v.clone(), mark), None);
        let mark = v.mark();
        for i in 0..MOST_LOGGED as i32 + 5 {
            v.set(i, 1, 1, Some(Material::Rock));
        }
        assert_eq!(since(&v, mark), None);
        let mark = v.mark();
        v.clear();
        assert_eq!(since(&v, mark), None);
    }

    #[test]
    fn far_off_and_enormous_places_are_harmless() {
        let mut v = Voxels::new();
        v.fill_ball(Vec3::new(8.0, 8.0, 8.0), 12.0, Some(Material::Rock));
        let before = v.chunks().count();
        for at in [1.0e10, -1.0e10, 1.0e30, f32::INFINITY, f32::NEG_INFINITY] {
            v.fill_ball(Vec3::new(at, 0.0, 0.0), 12.0, Some(Material::Rock));
            v.fill_ball(Vec3::new(at, at, at), 12.0, Some(Material::Grass));
            v.get(cell_at(Vec3::new(at, at, at)).0, 0, 0);
        }
        assert_eq!(v.chunks().count(), before);
        let far = Vec3::new(1.0e12, 1.0e12, 1.0e12);
        let near = v.boxes_in(Vec3::new(-100.0, -100.0, -100.0), Vec3::new(100.0, 100.0, 100.0));
        assert!(!near.is_empty());
        assert_eq!(v.boxes_in(-far, far), near);
        assert_eq!(v.boxes_in(far, far), vec![]);
    }

    #[test]
    fn boxes_cover_just_the_solid_cells_asked_about() {
        let mut v = Voxels::new();
        v.fill_ball(Vec3::new(3.0, 5.0, -2.0), 70.0, Some(Material::Rock));
        v.fill_ball(Vec3::new(30.0, 5.0, -2.0), 20.0, None);
        let (lo, hi) = (Vec3::new(-90.0, -30.0, -75.0), Vec3::new(61.0, 80.0, 33.0));
        let mut cells = std::collections::HashSet::new();
        for (a, b) in v.boxes_in(lo, hi) {
            let (a, b) = (cell_at(a), cell_at(b - Vec3::ONE));
            for x in a.0..=b.0 {
                assert!(cells.insert((x, a.1, a.2)), "a cell is in two boxes");
            }
        }
        let (lo, hi) = (cell_at(lo), cell_at(hi));
        let mut count = 0;
        for x in lo.0..=hi.0 {
            for y in lo.1..=hi.1 {
                for z in lo.2..=hi.2 {
                    let solid = v.get(x, y, z).is_some();
                    assert_eq!(cells.contains(&(x, y, z)), solid, "{x} {y} {z}");
                    count += usize::from(solid);
                }
            }
        }
        assert_eq!(cells.len(), count);
    }

    #[test]
    fn chunks_between_finds_the_same_in_small_and_big_boxes() {
        let mut v = Voxels::new();
        v.fill_ball(Vec3::new(8.0, 8.0, 8.0), 200.0, Some(Material::Rock));
        let all: std::collections::HashSet<_> = v.chunks().collect();
        for (lo, hi) in
            [((0, 0, 0), (1, 1, 1)), ((-1, -9, 0), (4, 2, 0)), ((i32::MIN, 0, -5), (i32::MAX, 1, 5))]
        {
            let mut found = v.chunks_between(lo, hi);
            found.sort_unstable();
            let mut want: Vec<_> = all
                .iter()
                .copied()
                .filter(|c| {
                    (lo.0..=hi.0).contains(&c.0)
                        && (lo.1..=hi.1).contains(&c.1)
                        && (lo.2..=hi.2).contains(&c.2)
                })
                .collect();
            want.sort_unstable();
            assert_eq!(found, want);
        }
    }

    #[test]
    fn a_copy_keeps_its_cells_when_the_first_is_edited() {
        let mut v = Voxels::new();
        v.fill_ball(Vec3::new(8.0, 8.0, 8.0), 30.0, Some(Material::Rock));
        let copy = v.clone();
        v.fill_ball(Vec3::new(8.0, 8.0, 8.0), 12.0, None);
        assert_eq!(v.get(2, 2, 2), None);
        assert_eq!(copy.get(2, 2, 2), Some(Material::Rock));
        assert_ne!(copy.chunk_fingerprint((0, 0, 0)), v.chunk_fingerprint((0, 0, 0)));
    }

    #[test]
    fn a_ray_finds_what_a_slow_walk_finds() {
        let mut v = Voxels::new();
        v.fill_ball(Vec3::new(30.0, -8.0, 60.0), 50.0, Some(Material::Rock));
        v.fill_ball(Vec3::new(200.0, 20.0, -40.0), 24.0, Some(Material::Water));
        v.fill_ball(Vec3::new(260.0, 20.0, -40.0), 24.0, Some(Material::Grass));
        let mut hits = 0;
        for i in 0..400 {
            let a = i as f32 * 0.7;
            let from = Vec3::new(a.sin() * 300.0, 90.0 - i as f32 * 0.4, a.cos() * 300.0);
            let to =
                Vec3::new((i % 40) as f32 * 7.0, (i % 7) as f32 * 6.0 - 20.0, (i % 11) as f32 * 9.0 - 40.0);
            let way = to - from;
            let dir = way * (1.0 / way.length());
            let hit = v.raycast(from, dir, 900.0);
            let slow = (0..90_000).map(|k| k as f32 * 0.01).find(|t| {
                let c = cell_at(from + dir * *t);
                v.is_solid(c.0, c.1, c.2)
            });
            match (hit, slow) {
                (Some((t, _, _)), Some(s)) => {
                    assert!((t - s).abs() < 0.05, "{i}: {t} {s}");
                    hits += 1;
                }
                (None, None) => {}
                (Some((t, _, c)), None) => {
                    let p = from + dir * t;
                    panic!("{i}: only the ray hit {c:?} at {p:?}");
                }
                (None, Some(s)) => panic!("{i}: missed at {s}"),
            }
        }
        assert!(hits > 100);
    }

    #[test]
    fn a_cube_reads_what_get_reads() {
        let mut v = Voxels::new();
        v.fill_ball(Vec3::new(12.0, -8.0, 68.0), 36.0, Some(Material::Rock));
        v.set(-5, 0, 20, Some(Material::Water));
        let origin = (-8, -13, 9);
        let cube = v.cube(origin, 22);
        for y in 0..22 {
            for z in 0..22 {
                for x in 0..22 {
                    let want = v.get(origin.0 + x, origin.1 + y, origin.2 + z);
                    assert_eq!(cube[((y * 22 + z) * 22 + x) as usize], want, "{x} {y} {z}");
                }
            }
        }
    }

    #[test]
    fn a_patch_replaces_only_its_chunks() {
        let mut host = Voxels::new();
        host.set(1, 1, 1, Some(Material::Grass));
        host.set(40, 1, 1, Some(Material::Rock));
        let mut copy = Voxels::new();
        copy.patch(&host.encode_chunks([(0, 0, 0)]));
        assert_eq!(copy.get(1, 1, 1), Some(Material::Grass));
        assert_eq!(copy.get(40, 1, 1), None);
        copy.patch(&host.encode_chunks([(2, 0, 0)]));
        assert_eq!(copy.get(40, 1, 1), Some(Material::Rock));
        copy.patch(&Voxels::new().encode_chunks([(0, 0, 0)]));
        assert_eq!(copy.get(1, 1, 1), None);
        assert_eq!(copy.get(40, 1, 1), Some(Material::Rock));
    }

    #[test]
    fn blocks_and_balls_fill_cells_and_air_empties_them() {
        let mut v = Voxels::new();
        let n =
            v.fill_block(Vec3::new(0.0, -8.0, 0.0), AXES, Vec3::new(32.0, 16.0, 32.0), Some(Material::Grass));
        assert_eq!(n, 8 * 4 * 8);
        assert_eq!(v.get(-4, -4, -4), Some(Material::Grass));
        assert_eq!(v.get(3, -1, 3), Some(Material::Grass));
        assert_eq!(v.get(4, -1, 0), None);
        assert_eq!(v.get(0, 0, 0), None);
        let dug = v.fill_ball(Vec3::new(0.0, 0.0, 0.0), 8.0, None);
        assert!(dug > 0);
        assert_eq!(v.get(0, -1, 0), None);
        assert_eq!(v.get(-4, -4, -4), Some(Material::Grass));
        v.clear();
        assert!(v.is_empty());
    }

    #[test]
    fn text_round_trips() {
        let mut v = Voxels::new();
        v.fill_block(Vec3::new(40.0, 0.0, -120.0), AXES, Vec3::new(80.0, 8.0, 24.0), Some(Material::Sand));
        v.fill_ball(Vec3::new(40.0, 12.0, -120.0), 12.0, Some(Material::Rock));
        let text = v.encode();
        let back = Voxels::decode(&text);
        assert_eq!(back.chunks, v.chunks);
        assert!(text.len() < 2000, "{}", text.len());
        assert!(Voxels::decode("nonsense;1,2:3").is_empty());
    }

    #[test]
    fn rays_stop_at_the_first_filled_cell() {
        let mut v = Voxels::new();
        v.fill_block(Vec3::new(0.0, -2.0, 0.0), AXES, Vec3::new(40.0, 4.0, 40.0), Some(Material::Grass));
        let (t, normal, cell) =
            v.raycast(Vec3::new(1.2, 20.0, 0.8), Vec3::new(0.0, -1.0, 0.0), 400.0).unwrap();
        assert!((t - 20.0).abs() < 1e-4);
        assert_eq!(normal, Vec3::new(0.0, 1.0, 0.0));
        assert_eq!(cell, (0, -1, 0));
        assert!(v.raycast(Vec3::new(1.2, 20.0, 0.8), Vec3::new(0.0, 1.0, 0.0), 400.0).is_none());
        assert!(v.raycast(Vec3::new(1.2, 20.0, 0.8), Vec3::new(0.0, -1.0, 0.0), 16.0).is_none());
        let side = Vec3::new(-1.0, -1.0, 0.0).normalize_or_zero();
        let (_, normal, _) = v.raycast(Vec3::new(40.0, 16.0, 2.0), side, 400.0).unwrap();
        assert_eq!(normal, Vec3::new(1.0, 0.0, 0.0));
    }

    #[test]
    fn damaged_text_never_panics() {
        // A run long enough to wrap around once added up.
        let text = format!("v2;0,0,0:1*5,2*{}", usize::MAX);
        let v = Voxels::decode(&text);
        assert_eq!(v.get(0, 0, 0), Some(material_of(1).unwrap()));
        let mut v = Voxels::new();
        v.patch(&text);
        assert!(Voxels::decode("1,2,3:;;:;,,,:*").is_empty());
        for at in ["2147483647,0,0", "-2147483648,5,5", "0,134217727,0"] {
            let text = format!("{at}:1*4096");
            let mut v = Voxels::decode(&text);
            v.patch(&text);
            let _ = v.encode_chunks(v.chunks());
        }
    }

    #[test]
    fn endless_fills_are_turned_down() {
        let mut v = Voxels::new();
        for size in
            [Vec3::new(f32::INFINITY, 1.0, 1.0), Vec3::new(1e9, 1e9, 1e9), Vec3::new(f32::NAN, 4.0, 4.0)]
        {
            let began = web_time::Instant::now();
            v.fill_block(Vec3::new(0.0, 0.0, 0.0), AXES, size, Some(Material::Grass));
            v.fill_wedge(Vec3::new(0.0, 0.0, 0.0), AXES, size, Some(Material::Grass));
            assert!(began.elapsed().as_secs() < 2, "{size:?}");
        }
        assert_eq!(v.paint_ball(Vec3::new(0.0, 0.0, 0.0), f32::INFINITY, Material::Rock), 0);
        assert_eq!(v.fill_ball(Vec3::new(0.0, 0.0, 0.0), 1e9, None), 0);
        assert!(fits_one_edit((0, 0, 0), (4095, 15, 4095)));
        assert!(!fits_one_edit((i32::MIN, 0, 0), (i32::MAX, 0, 0)));
    }

    #[test]
    fn a_ray_past_the_terrain_stops_at_once() {
        let mut v = Voxels::new();
        v.set(0, 0, 0, Some(Material::Grass));
        let began = web_time::Instant::now();
        assert!(v.raycast(Vec3::new(0.5, 5.0, 0.5), Vec3::new(1.0, 0.0, 0.0), f32::INFINITY).is_none());
        assert!(v.raycast(Vec3::new(0.5, 5.0, 0.5), Vec3::new(0.0, 1.0, 0.0), 1e30).is_none());
        assert!(v.raycast(Vec3::new(f32::NAN, 5.0, 0.5), Vec3::new(0.0, -1.0, 0.0), 10.0).is_none());
        assert!(began.elapsed().as_millis() < 500);
        assert!(v.raycast(Vec3::new(0.5, 5.0, 0.5), Vec3::new(0.0, -1.0, 0.0), f32::INFINITY).is_some());
    }

    #[test]
    fn merged_boxes_cover_the_filled_cells() {
        let mut v = Voxels::new();
        v.fill_block(Vec3::new(0.0, 2.0, 2.0), AXES, Vec3::new(24.0, 4.0, 4.0), Some(Material::Rock));
        let boxes = v.boxes_in(Vec3::new(-40.0, 0.0, 0.0), Vec3::new(40.0, 2.0, 2.0));
        assert_eq!(boxes, vec![(Vec3::new(-12.0, 0.0, 0.0), Vec3::new(12.0, 4.0, 4.0))]);
    }

    #[test]
    fn one_stud_text_is_read_as_four_stud_cells() {
        let mut old = Voxels::new();
        for x in 0..8 {
            for z in 0..4 {
                old.set(x, 0, z, Some(Material::Grass));
                old.set(x, 1, z, Some(Material::Rock));
                old.set(x, 2, z, Some(Material::Rock));
            }
        }
        old.set(20, 20, 20, Some(Material::Sand));
        let v = Voxels::decode(&old.encode_chunks(old.chunks()));
        assert_eq!(v.get(0, 0, 0), Some(Material::Rock));
        assert_eq!(v.get(1, 0, 0), Some(Material::Rock));
        assert_eq!(v.get(5, 5, 5), None);
        assert_eq!(v.cells_in_chunk((0, 0, 0)).len(), 2);
        assert_eq!(Voxels::decode(&v.encode()), v);
    }
}
