//! The editor's terrain tools: a brush that adds, digs, paints, smooths or
//! flattens cells where you click, and a hill maker.

use playlibre_instance::voxels::{CELL, Voxels, cell_at, fits_one_edit, middle_of};
use playlibre_instance::{Material, Vec3};

/// What the terrain brush does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrushMode {
    Add,
    Dig,
    Paint,
    Smooth,
    Flatten,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Brush {
    pub mode: BrushMode,
    pub material: Material,
    /// Across, in studs.
    pub size: f32,
}

impl Default for Brush {
    fn default() -> Self {
        Self { mode: BrushMode::Add, material: Material::Grass, size: 12.0 }
    }
}

/// Uses the brush where a ray met the terrain (or something else) at
/// `point`, on a surface facing `normal`. Returns how many cells changed.
pub fn apply_brush(voxels: &mut Voxels, brush: Brush, point: Vec3, normal: Vec3) -> usize {
    let radius = (brush.size / 2.0).max(CELL / 2.0);
    match brush.mode {
        // Grow out of the surface, or dig into it.
        BrushMode::Add => voxels.fill_ball(point + normal * (radius * 0.4), radius, Some(brush.material)),
        BrushMode::Dig => voxels.fill_ball(point - normal * (radius * 0.4), radius, None),
        BrushMode::Paint => voxels.paint_ball(point, radius, brush.material),
        BrushMode::Smooth => smooth(voxels, point, radius),
        BrushMode::Flatten => flatten(voxels, point, radius, brush.material),
    }
}

/// Rounds off the ground in a ball: lone bumps go, dents fill in with the
/// ground round them. Water is left alone.
pub fn smooth(voxels: &mut Voxels, centre: Vec3, radius: f32) -> usize {
    let r = Vec3::new(radius, radius, radius);
    let (min, max) = (cell_at(centre - r), cell_at(centre + r));
    if !fits_one_edit(min, max) {
        return 0;
    }
    let mut changed = Vec::new();
    let mut tally: Vec<(Material, u32)> = Vec::with_capacity(4);
    for y in min.1..=max.1 {
        for z in min.2..=max.2 {
            for x in min.0..=max.0 {
                if (middle_of((x, y, z)) - centre).length() > radius {
                    continue;
                }
                let here = voxels.get(x, y, z);
                if here == Some(Material::Water) {
                    continue;
                }
                tally.clear();
                let mut solid = 0;
                for dy in -1..=1 {
                    for dz in -1..=1 {
                        for dx in -1..=1 {
                            if (dx, dy, dz) == (0, 0, 0) {
                                continue;
                            }
                            let Some(m) =
                                voxels.get(x + dx, y + dy, z + dz).filter(|m| *m != Material::Water)
                            else {
                                continue;
                            };
                            solid += 1;
                            match tally.iter_mut().find(|t| t.0 == m) {
                                Some(t) => t.1 += 1,
                                None => tally.push((m, 1)),
                            }
                        }
                    }
                }
                if here.is_some() && solid <= 9 {
                    changed.push(((x, y, z), None));
                } else if here.is_none() && solid >= 17 {
                    changed.push(((x, y, z), tally.iter().max_by_key(|t| t.1).map(|t| t.0)));
                }
            }
        }
    }
    let n = changed.len();
    if n > 0 {
        voxels.set_cells(changed);
    }
    n
}

/// Levels the ground in a round column at the height of `point`, to the
/// nearest cell: ground above is dug away, and gaps below are filled with
/// `material`.
pub fn flatten(voxels: &mut Voxels, point: Vec3, radius: f32, material: Material) -> usize {
    let level = (point.y / CELL).round() as i32;
    let reach = (radius / CELL).ceil() as i32;
    let r = Vec3::new(radius, 0.0, radius);
    let (low, high) = (cell_at(point - r), cell_at(point + r));
    let (min, max) = ((low.0, level - reach, low.2), (high.0, level + 2 * reach, high.2));
    if !fits_one_edit(min, max) {
        return 0;
    }
    let mut changed = Vec::new();
    for z in min.2..=max.2 {
        for x in min.0..=max.0 {
            let m = middle_of((x, level, z));
            if Vec3::new(m.x - point.x, 0.0, m.z - point.z).length() > radius {
                continue;
            }
            for y in min.1..=max.1 {
                let here = voxels.get(x, y, z);
                if here == Some(Material::Water) {
                    continue;
                }
                if y >= level && here.is_some() {
                    changed.push(((x, y, z), None));
                } else if y < level && here.is_none() {
                    changed.push(((x, y, z), Some(material)));
                }
            }
        }
    }
    let n = changed.len();
    if n > 0 {
        voxels.set_cells(changed);
    }
    n
}

/// A smooth bumpy value from 0 to 1 for a point on the ground.
fn bumps(x: f32, z: f32, seed: u32) -> f32 {
    let hash = |ix: i32, iz: i32| {
        let mut n = (ix as u32).wrapping_mul(374_761_393)
            ^ (iz as u32).wrapping_mul(668_265_263)
            ^ seed.wrapping_mul(2_246_822_519);
        n = (n ^ (n >> 13)).wrapping_mul(1_274_126_177);
        (n ^ (n >> 16)) as f32 / u32::MAX as f32
    };
    let smooth = |t: f32| t * t * (3.0 - 2.0 * t);
    let (fx, fz) = (x.floor(), z.floor());
    let (tx, tz) = (smooth(x - fx), smooth(z - fz));
    let (ix, iz) = (fx as i32, fz as i32);
    let top = hash(ix, iz) + (hash(ix + 1, iz) - hash(ix, iz)) * tx;
    let bottom = hash(ix, iz + 1) + (hash(ix + 1, iz + 1) - hash(ix, iz + 1)) * tx;
    top + (bottom - top) * tz
}

/// Builds a hill on the ground at height `base`: grass on top, rock under
/// it, a sandy edge, and snow on the highest bits. Sizes are in studs.
pub fn hill(voxels: &mut Voxels, centre: Vec3, radius: f32, height: f32, seed: u32) {
    let (radius, height) = (radius / CELL, height / CELL);
    let r = radius.ceil() as i32;
    let (cx, base, cz) = cell_at(centre);
    let (fx, fz) = (centre.x / CELL, centre.z / CELL);
    let mut cells = Vec::new();
    for z in cz - r..=cz + r {
        for x in cx - r..=cx + r {
            let (dx, dz) = (x as f32 + 0.5 - fx, z as f32 + 0.5 - fz);
            let d = (dx * dx + dz * dz).sqrt() / radius;
            let (sx, sz) = (x as f32 * CELL, z as f32 * CELL);
            // A wobbly edge, so it isn't a perfect circle.
            let edge = 0.85 + 0.3 * bumps(sx / 36.0, sz / 36.0, seed + 7);
            if d > edge {
                continue;
            }
            let fall = 1.0 - (d / edge);
            let shape = fall * fall * (3.0 - 2.0 * fall);
            let lumps = bumps(sx / 24.0, sz / 24.0, seed) * 0.35 + 0.65;
            let h = ((height * shape * lumps).round() as i32).max(1);
            for y in 0..h {
                let depth = h - 1 - y;
                let material = if h <= 1 {
                    Material::Sand
                } else if depth >= 2 {
                    Material::Rock
                } else if depth == 0 && h as f32 > height * 0.8 {
                    Material::Snow
                } else {
                    Material::Grass
                };
                cells.push(((x, base + y, z), Some(material)));
            }
        }
    }
    voxels.set_cells(cells);
}

/// A square pool of water `depth` cells deep on the ground at `centre`,
/// `2 * half` cells across inside, with a rim of rock steps to climb in by.
#[cfg(test)]
pub fn pool(voxels: &mut Voxels, centre: Vec3, half: i32, depth: i32) {
    let (cx, base, cz) = cell_at(centre);
    let outer = half + depth;
    let mut cells = Vec::new();
    for z in -outer..outer {
        for x in -outer..outer {
            // How many rings out from the water this column is (0 = water).
            let ring = (x.max(-x - 1) - half + 1).max(z.max(-z - 1) - half + 1).max(0);
            let (material, height) =
                if ring == 0 { (Material::Water, depth) } else { (Material::Rock, depth - ring + 1) };
            for y in 0..height {
                cells.push(((cx + x, base + y, cz + z), Some(material)));
            }
        }
    }
    voxels.set_cells(cells);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pool_has_water_inside_a_stepped_rim() {
        let mut v = Voxels::new();
        pool(&mut v, Vec3::new(0.0, 0.0, 0.0), 3, 4);
        assert!(v.is_water(0, 0, 0) && v.is_water(-3, 3, 2) && !v.is_water(0, 4, 0));
        // The rim steps down from the water's edge.
        let height = |x: i32| (0..10).filter(|y| v.is_solid(x, *y, 0)).count();
        assert_eq!([height(3), height(4), height(5), height(6), height(7)], [4, 3, 2, 1, 0]);
        assert_eq!([height(-4), height(-7), height(-8)], [4, 1, 0]);
    }

    #[test]
    fn a_hill_is_highest_in_the_middle_with_sand_round_the_edge() {
        let mut v = Voxels::new();
        hill(&mut v, Vec3::new(0.0, 0.0, 0.0), 80.0, 40.0, 3);
        let top = |x: i32, z: i32| (0..40).rev().find(|y| v.is_solid(x, *y, z));
        let middle = top(0, 0).unwrap();
        assert!(middle >= 6, "{middle}");
        assert!(top(30, 30).is_none());
        // Somewhere along a line out from the middle, the top turns to sand.
        let edge = (0..30).rev().find_map(|x| top(x, 0).map(|y| (x, y))).unwrap();
        assert_eq!(v.get(edge.0, edge.1, 0), Some(Material::Sand));
        assert_eq!(v.get(0, 0, 0), Some(Material::Rock));
    }

    #[test]
    fn brushes_add_dig_and_paint() {
        let mut v = Voxels::new();
        let up = Vec3::new(0.0, 1.0, 0.0);
        let mut brush = Brush { size: 16.0, ..Default::default() };
        assert!(apply_brush(&mut v, brush, Vec3::new(0.0, 0.0, 0.0), up) > 0);
        assert!(v.is_solid(0, 1, 0));
        brush.mode = BrushMode::Paint;
        brush.material = Material::Snow;
        apply_brush(&mut v, brush, Vec3::new(0.0, 4.0, 0.0), up);
        assert_eq!(v.get(0, 1, 0), Some(Material::Snow));
        brush.mode = BrushMode::Dig;
        apply_brush(&mut v, brush, Vec3::new(0.0, 12.0, 0.0), up);
        assert!(!v.is_solid(0, 2, 0));
    }

    #[test]
    fn smoothing_takes_off_a_spike_and_fills_a_pit() {
        let mut v = Voxels::new();
        let mut cells = Vec::new();
        for z in -6..=6 {
            for x in -6..=6 {
                for y in 0..3 {
                    cells.push(((x, y, z), Some(Material::Rock)));
                }
            }
        }
        cells.push(((0, 3, 0), Some(Material::Rock)));
        cells.push(((3, 2, 3), None));
        v.set_cells(cells);
        assert!(smooth(&mut v, Vec3::new(6.0, 10.0, 6.0), 24.0) >= 2);
        assert!(!v.is_solid(0, 3, 0));
        assert_eq!(v.get(3, 2, 3), Some(Material::Rock));
        assert!(v.is_solid(0, 2, 0) && v.is_solid(-2, 2, 2));
    }

    #[test]
    fn flattening_levels_to_the_point() {
        let mut v = Voxels::new();
        hill(&mut v, Vec3::new(0.0, 0.0, 0.0), 40.0, 24.0, 5);
        assert!(v.is_solid(0, 3, 0));
        flatten(&mut v, Vec3::new(0.0, 8.1, 0.0), 12.0, Material::Grass);
        for (x, z) in [(0, 0), (1, 1), (-1, 0), (0, -2)] {
            assert!(v.is_solid(x, 1, z), "{x} {z}");
            assert!(!v.is_solid(x, 2, z), "{x} {z}");
        }
        let mut v = Voxels::new();
        flatten(&mut v, Vec3::new(0.0, 8.0, 0.0), 8.0, Material::Sand);
        assert_eq!(v.get(0, 1, 0), Some(Material::Sand));
        assert!(!v.is_solid(0, 2, 0) && !v.is_solid(0, -2, 0));
    }
}
