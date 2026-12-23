//! Drawing terrain: one mesh per chunk and material. Solid ground is drawn
//! smooth (a surface threaded between the cells' middles, rounded off over
//! their neighbours), so hills slope and balls of ground look round; water
//! is drawn as the faces of its cells that look out onto air. A chunk is
//! rebuilt when its cells change.

use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};

use bevy::asset::RenderAssetUsages;
use bevy::mesh::{Indices, PrimitiveTopology};
use bevy::prelude::*;
use playlibre_instance::voxels::{CELL, CHUNK, TERRAIN_MATERIALS, Voxels};
use playlibre_instance::{InstanceId, Material};

use crate::view::{EngineState, MaterialTextures, PartAppearance, material_for};

/// Studs per repeat of a material's texture on terrain.
const TEXTURE_STUDS: f32 = 8.0;

/// A chunk's faces for one material.
#[derive(Debug, Default, Clone, PartialEq)]
pub(crate) struct Faces {
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub uvs: Vec<[f32; 2]>,
    pub indices: Vec<u32>,
}

/// The six sides of a cell: outward normal and its four corners (counter-clockwise from outside).
const SIDES: [([i32; 3], [[f32; 3]; 4]); 6] = [
    ([1, 0, 0], [[1.0, 0.0, 1.0], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [1.0, 1.0, 1.0]]),
    ([-1, 0, 0], [[0.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, 1.0, 1.0], [0.0, 1.0, 0.0]]),
    ([0, 1, 0], [[0.0, 1.0, 1.0], [1.0, 1.0, 1.0], [1.0, 1.0, 0.0], [0.0, 1.0, 0.0]]),
    ([0, -1, 0], [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 0.0, 1.0], [0.0, 0.0, 1.0]]),
    ([0, 0, 1], [[0.0, 0.0, 1.0], [1.0, 0.0, 1.0], [1.0, 1.0, 1.0], [0.0, 1.0, 1.0]]),
    ([0, 0, -1], [[1.0, 0.0, 0.0], [0.0, 0.0, 0.0], [0.0, 1.0, 0.0], [1.0, 1.0, 0.0]]),
];

/// How far round a cell's neighbours the ground is smoothed: cells sampled
/// either side of a chunk, beyond the cells it draws.
const PAD: i32 = 3;
const SPAN: i32 = CHUNK + 2 * PAD;

/// A chunk's solid cells and their neighbours, and how full of ground each
/// place is once smoothed over its neighbours (over a half for solid cells,
/// under for the rest).
struct Field {
    origin: (i32, i32, i32),
    solid: Vec<Option<Material>>,
    density: Vec<f32>,
    /// Studs across a cell: [`CELL`], or more for a rougher level (see
    /// [`coarse_cube`]).
    cell: f32,
}

impl Field {
    /// A chunk at `level` of detail: 0 is the cells themselves, and each
    /// level above has cells twice as big across (a chunk as many of them).
    fn new(voxels: &Voxels, chunk: (i32, i32, i32), level: u32) -> Self {
        let origin = (chunk.0 * CHUNK - PAD, chunk.1 * CHUNK - PAD, chunk.2 * CHUNK - PAD);
        let n = (SPAN * SPAN * SPAN) as usize;
        let scale = 1 << level;
        let mut solid =
            if level == 0 { voxels.cube(origin, SPAN) } else { coarse_cube(voxels, origin, SPAN, scale) };
        for m in &mut solid {
            if *m == Some(Material::Water) {
                *m = None;
            }
        }
        // How many of the 3 x 3 x 3 cells round each place are ground,
        // summed one direction at a time (3 + 3 + 3 reads instead of 27).
        let full: Vec<f32> = solid.iter().map(|m| if m.is_some() { 1.0 } else { 0.0 }).collect();
        let mut along_x = vec![0.0f32; n];
        for y in 0..SPAN {
            for z in 0..SPAN {
                for x in 1..SPAN - 1 {
                    let i = Self::at(x, y, z);
                    along_x[i] = full[i - 1] + full[i] + full[i + 1];
                }
            }
        }
        let row = SPAN as usize;
        let mut along_z = vec![0.0f32; n];
        for y in 0..SPAN {
            for z in 1..SPAN - 1 {
                for x in 1..SPAN - 1 {
                    let i = Self::at(x, y, z);
                    along_z[i] = along_x[i - row] + along_x[i] + along_x[i + row];
                }
            }
        }
        let layer = row * row;
        let mut density = vec![0.0; n];
        for y in 1..SPAN - 1 {
            for z in 1..SPAN - 1 {
                for x in 1..SPAN - 1 {
                    let i = Self::at(x, y, z);
                    let own = full[i];
                    let around = along_z[i - layer] + along_z[i] + along_z[i + layer] - own;
                    density[i] = 0.5 * own + 0.5 * around / NEIGHBOURS.len() as f32;
                }
            }
        }
        Field { origin, solid, density, cell: CELL * scale as f32 }
    }

    fn at(x: i32, y: i32, z: i32) -> usize {
        ((y * SPAN + z) * SPAN + x) as usize
    }

    /// Local coordinates of a world cell, if it's sampled.
    fn local(&self, c: (i32, i32, i32)) -> Option<(i32, i32, i32)> {
        let l = (c.0 - self.origin.0, c.1 - self.origin.1, c.2 - self.origin.2);
        let inside = |v: i32| (1..SPAN - 1).contains(&v);
        (inside(l.0) && inside(l.1) && inside(l.2)).then_some(l)
    }

    fn solid(&self, c: (i32, i32, i32)) -> Option<Material> {
        let l = self.local(c)?;
        self.solid[Self::at(l.0, l.1, l.2)]
    }

    fn density(&self, c: (i32, i32, i32)) -> f32 {
        self.local(c).map_or(0.0, |l| self.density[Self::at(l.0, l.1, l.2)])
    }

    /// The surface's point in the box between the middles of cell `c` and
    /// its seven neighbours above, and the surface's outward direction there.
    fn vertex(&self, c: (i32, i32, i32)) -> Point {
        let corner =
            |i: usize| (c.0 + (i & 1) as i32, c.1 + ((i >> 1) & 1) as i32, c.2 + ((i >> 2) & 1) as i32);
        let d: [f32; 8] = std::array::from_fn(|i| self.density(corner(i)));
        let full: [bool; 8] = std::array::from_fn(|i| self.solid(corner(i)).is_some());
        let mut sum = [0.0f32; 3];
        let mut count = 0.0;
        for (a, b) in BOX_EDGES {
            if full[a] == full[b] {
                continue;
            }
            // Where the smoothed fullness crosses a half along this edge.
            let t = if (d[b] - d[a]).abs() > 1e-6 {
                ((0.5 - d[a]) / (d[b] - d[a])).clamp(0.05, 0.95)
            } else {
                0.5
            };
            for (k, s) in sum.iter_mut().enumerate() {
                let (pa, pb) = (((a >> k) & 1) as f32, ((b >> k) & 1) as f32);
                *s += pa + (pb - pa) * t;
            }
            count += 1.0;
        }
        let local = if count > 0.0 { sum.map(|s| s / count) } else { [0.5; 3] };
        // Cell middles are at whole numbers plus a half.
        let pos = [
            (c.0 as f32 + 0.5 + local[0]) * self.cell,
            (c.1 as f32 + 0.5 + local[1]) * self.cell,
            (c.2 as f32 + 0.5 + local[2]) * self.cell,
        ];
        // Outward: from fuller towards emptier.
        let mut g = [0.0f32; 3];
        for (i, v) in d.iter().enumerate() {
            for (k, gk) in g.iter_mut().enumerate() {
                *gk += if (i >> k) & 1 == 1 { -v } else { *v };
            }
        }
        let len = (g[0] * g[0] + g[1] * g[1] + g[2] * g[2]).sqrt();
        let normal = if len > 1e-6 { g.map(|v| v / len) } else { [0.0, 1.0, 0.0] };
        (pos, normal)
    }
}

/// A point on the surface, and the surface's outward direction there.
type Point = ([f32; 3], [f32; 3]);

/// The cells of a rough level of detail, `scale` cells across each: ground
/// where at least half of the cells under it are ground (so flat ground
/// keeps its height), in the material most of the highest ground cells
/// at or just above it have (so grass over rock stays green from afar). Water counts
/// as empty here, as it does for smooth ground. `origin` and `side` count
/// rough cells.
fn coarse_cube(voxels: &Voxels, origin: (i32, i32, i32), side: i32, scale: i32) -> Vec<Option<Material>> {
    let fine_side = side * scale;
    let fine = voxels.cube((origin.0 * scale, origin.1 * scale, origin.2 * scale), fine_side);
    let at = |x: i32, y: i32, z: i32| fine[((y * fine_side + z) * fine_side + x) as usize];
    let half = (scale * scale * scale / 2).max(1);
    let mut out = vec![None; (side * side * side) as usize];
    let mut tally: Vec<(Material, i32)> = Vec::with_capacity(8);
    for y in 0..side {
        for z in 0..side {
            for x in 0..side {
                let mut ground = 0;
                for dy in 0..scale {
                    for dz in 0..scale {
                        for dx in 0..scale {
                            let m = at(x * scale + dx, y * scale + dy, z * scale + dz);
                            ground += i32::from(m.is_some_and(|m| m != Material::Water));
                        }
                    }
                }
                // The material on top: looked for from the rough cell above
                // down, since ground too thin to fill the one above (grass
                // over rock, say) still colours this one's top.
                tally.clear();
                let reach = (2 * scale).min(fine_side - y * scale);
                for dy in (0..reach).rev() {
                    for dz in 0..scale {
                        for dx in 0..scale {
                            let m = at(x * scale + dx, y * scale + dy, z * scale + dz);
                            let Some(m) = m.filter(|m| *m != Material::Water) else { continue };
                            match tally.iter_mut().find(|t| t.0 == m) {
                                Some(t) => t.1 += 1,
                                None => tally.push((m, 1)),
                            }
                        }
                    }
                    if !tally.is_empty() {
                        break;
                    }
                }
                if ground >= half {
                    out[((y * side + z) * side + x) as usize] = tally.iter().max_by_key(|t| t.1).map(|t| t.0);
                }
            }
        }
    }
    out
}

/// The 26 cells round a cell.
const NEIGHBOURS: [(i32, i32, i32); 26] = {
    let mut out = [(0, 0, 0); 26];
    let mut i = 0;
    let mut n = 0;
    while n < 27 {
        let (x, y, z) = (n % 3 - 1, (n / 3) % 3 - 1, n / 9 - 1);
        if x != 0 || y != 0 || z != 0 {
            out[i] = (x, y, z);
            i += 1;
        }
        n += 1;
    }
    out
};

/// The twelve edges of a box, by corner (bit 0 is X, 1 is Y, 2 is Z).
const BOX_EDGES: [(usize, usize); 12] =
    [(0, 1), (2, 3), (4, 5), (6, 7), (0, 2), (1, 3), (4, 6), (5, 7), (0, 4), (1, 5), (2, 6), (3, 7)];

/// Where a texture lands on a point of terrain facing `normal`: projected
/// along whichever axis it faces most, so neighbouring cells line up.
fn terrain_uv(p: [f32; 3], normal: [f32; 3]) -> [f32; 2] {
    let (ax, ay, az) = (normal[0].abs(), normal[1].abs(), normal[2].abs());
    let uv = if ax >= ay && ax >= az {
        [p[2], -p[1]]
    } else if ay >= az {
        [p[0], p[2]]
    } else {
        [p[0], -p[1]]
    };
    [uv[0] / TEXTURE_STUDS, uv[1] / TEXTURE_STUDS]
}

/// One chunk's smooth ground, by material: a face across every pair of
/// neighbouring cells where ground meets air or water, joining the
/// surface's points in the four boxes round them.
pub(crate) fn smooth_faces(voxels: &Voxels, chunk: (i32, i32, i32)) -> HashMap<Material, Faces> {
    smooth_faces_at(voxels, chunk, 0)
}

/// [`smooth_faces`] at a level of detail (see [`Field::new`]): `chunk`
/// counts that level's chunks.
fn smooth_faces_at(voxels: &Voxels, chunk: (i32, i32, i32), level: u32) -> HashMap<Material, Faces> {
    let field = Field::new(voxels, chunk, level);
    let mut out: HashMap<Material, Faces> = HashMap::new();
    // Each box's surface point, worked out the first time a face needs it.
    let mut points: Vec<Option<Point>> = vec![None; (SPAN * SPAN * SPAN) as usize];
    // For each material drawn, where each box's point is in its faces.
    let mut shared: Vec<(Material, Vec<u32>)> = Vec::new();
    let start = (chunk.0 * CHUNK, chunk.1 * CHUNK, chunk.2 * CHUNK);
    for y in 0..CHUNK {
        for z in 0..CHUNK {
            for x in 0..CHUNK {
                let a = (start.0 + x, start.1 + y, start.2 + z);
                for axis in 0..3 {
                    let step = |c: (i32, i32, i32), k: usize, by: i32| match k {
                        0 => (c.0 + by, c.1, c.2),
                        1 => (c.0, c.1 + by, c.2),
                        _ => (c.0, c.1, c.2 + by),
                    };
                    let b = step(a, axis, 1);
                    let (ma, mb) = (field.solid(a), field.solid(b));
                    // Ground on one side only. A pair is drawn by the chunk
                    // holding its lower cell.
                    let (material, outward) = match (ma, mb) {
                        (Some(m), None) => (m, 1.0),
                        (None, Some(m)) => (m, -1.0),
                        _ => continue,
                    };
                    // The four boxes round the edge between a and b.
                    let (u, v) = ((axis + 1) % 3, (axis + 2) % 3);
                    let boxes =
                        [(0, 0), (1, 0), (1, 1), (0, 1)].map(|(du, dv)| step(step(a, u, -du), v, -dv));
                    let at = boxes.map(|c| {
                        let l = (c.0 - field.origin.0, c.1 - field.origin.1, c.2 - field.origin.2);
                        Field::at(l.0, l.1, l.2)
                    });
                    let quad: [Point; 4] =
                        std::array::from_fn(|k| *points[at[k]].get_or_insert_with(|| field.vertex(boxes[k])));
                    let slot = match shared.iter().position(|(m, _)| *m == material) {
                        Some(slot) => slot,
                        None => {
                            shared.push((material, vec![u32::MAX; points.len()]));
                            shared.len() - 1
                        }
                    };
                    let faces = out.entry(material).or_default();
                    // A box's point is shared by every face of its material
                    // round it (up to twelve), so it's put in once.
                    let index = at.map(|i| {
                        let known = &mut shared[slot].1[i];
                        if *known == u32::MAX {
                            *known = faces.positions.len() as u32;
                            let (pos, normal) = points[i].unwrap_or_default();
                            faces.positions.push(pos);
                            faces.normals.push(normal);
                            faces.uvs.push(terrain_uv(pos, normal));
                        }
                        *known
                    });
                    // Wind it to face out of the ground.
                    let p = |i: usize| bevy::math::Vec3::from_array(quad[i].0);
                    let facing = (p(1) - p(0)).cross(p(2) - p(0))[axis] * outward;
                    let [i0, i1, i2, i3] = index;
                    if facing >= 0.0 {
                        faces.indices.extend([i0, i1, i2, i0, i2, i3]);
                    } else {
                        faces.indices.extend([i0, i2, i1, i0, i3, i2]);
                    }
                }
            }
        }
    }
    out
}

/// The faces of one chunk that look out onto air, by material (cell by
/// cell: the drawing uses [`water_faces`], checked against this).
#[cfg(test)]
pub(crate) fn chunk_faces(voxels: &Voxels, chunk: (i32, i32, i32)) -> HashMap<Material, Faces> {
    let mut out: HashMap<Material, Faces> = HashMap::new();
    for ((x, y, z), material) in voxels.cells_in_chunk(chunk) {
        for (normal, corners) in &SIDES {
            let (nx, ny, nz) = (x + normal[0], y + normal[1], z + normal[2]);
            // Solid cells show through water; water only shows against air.
            let hidden = if material == Material::Water {
                voxels.get(nx, ny, nz).is_some()
            } else {
                voxels.is_solid(nx, ny, nz)
            };
            if hidden {
                continue;
            }
            let faces = out.entry(material).or_default();
            let base = faces.positions.len() as u32;
            let level = if material == Material::Water { voxels.water_level(x, y, z) } else { 1.0 };
            for c in corners {
                let p =
                    [(x as f32 + c[0]) * CELL, (y as f32 + c[1] * level) * CELL, (z as f32 + c[2]) * CELL];
                faces.positions.push(p);
                faces.normals.push([normal[0] as f32, normal[1] as f32, normal[2] as f32]);
                // Textures run across the world, so neighbouring cells line up.
                let uv = if normal[0] != 0 {
                    [p[2], -p[1]]
                } else if normal[1] != 0 {
                    [p[0], p[2]]
                } else {
                    [p[0], -p[1]]
                };
                faces.uvs.push([uv[0] / TEXTURE_STUDS, uv[1] / TEXTURE_STUDS]);
            }
            faces.indices.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
        }
    }
    out
}

/// The faces of one chunk's water that look out onto air: as
/// [`chunk_faces`] gives for water, read a chunk at a time, with
/// neighbouring faces that line up merged into one (a lake's top is a
/// handful of faces, not one for every cell).
fn water_faces(voxels: &Voxels, chunk: (i32, i32, i32)) -> Option<Faces> {
    let side = CHUNK + 2;
    let origin = (chunk.0 * CHUNK - 1, chunk.1 * CHUNK - 1, chunk.2 * CHUNK - 1);
    let cube = voxels.cube(origin, side);
    let at = |c: [i32; 3]| cube[((c[1] * side + c[2]) * side + c[0]) as usize];
    let n = CHUNK as usize;
    let cell = |c: [i32; 3]| ((c[1] * CHUNK + c[2]) * CHUNK + c[0]) as usize;
    // How full each water cell is, which of its sides look out onto air,
    // and which slices have any such side, in one look at the cells.
    let mut levels = vec![0.0f32; n * n * n];
    let mut open = vec![0u8; n * n * n];
    let mut slices = [[false; CHUNK as usize]; 6];
    for y in 0..CHUNK {
        for z in 0..CHUNK {
            for x in 0..CHUNK {
                if at([x + 1, y + 1, z + 1]) != Some(Material::Water) {
                    continue;
                }
                let i = cell([x, y, z]);
                levels[i] = voxels.water_level(origin.0 + x + 1, origin.1 + y + 1, origin.2 + z + 1);
                for (s, (normal, _)) in SIDES.iter().enumerate() {
                    if at([x + 1 + normal[0], y + 1 + normal[1], z + 1 + normal[2]]).is_none() {
                        open[i] |= 1 << s;
                        let k = normal.iter().position(|v| *v != 0).unwrap_or(1);
                        slices[s][[x, y, z][k] as usize] = true;
                    }
                }
            }
        }
    }
    let mut faces = Faces::default();
    // Which faces of a slice show, and how high their water is (faces only
    // merge with others as high).
    let mut mask: Vec<Option<f32>> = vec![None; n * n];
    for (s, (normal, corners)) in SIDES.iter().enumerate() {
        let k = normal.iter().position(|v| *v != 0).unwrap_or(1);
        let (u, v) = ((k + 1) % 3, (k + 2) % 3);
        for d in 0..CHUNK {
            if !slices[s][d as usize] {
                continue;
            }
            for b in 0..CHUNK {
                for a in 0..CHUNK {
                    let mut c = [0; 3];
                    c[k] = d;
                    c[u] = a;
                    c[v] = b;
                    let i = cell(c);
                    mask[b as usize * n + a as usize] = (open[i] & (1 << s) != 0).then(|| {
                        // A face underneath sits at the bottom of its cell however full.
                        if normal[1] < 0 { 1.0 } else { levels[i] }
                    });
                }
            }
            for b in 0..n {
                let mut a = 0;
                while a < n {
                    let Some(level) = mask[b * n + a] else {
                        a += 1;
                        continue;
                    };
                    // Up the side of water only where it's full: a cell part
                    // full leaves a gap above it.
                    let stacks = |axis: usize| axis != 1 || level >= 1.0;
                    let mut wide = 1;
                    if stacks(u) {
                        while a + wide < n && mask[b * n + a + wide] == Some(level) {
                            wide += 1;
                        }
                    }
                    let mut tall = 1;
                    if stacks(v) {
                        while b + tall < n && (a..a + wide).all(|i| mask[(b + tall) * n + i] == Some(level)) {
                            tall += 1;
                        }
                    }
                    for row in b..b + tall {
                        mask[row * n + a..row * n + a + wide].fill(None);
                    }
                    // The cells' corner, and how far the face reaches along each axis.
                    let mut low = [0.0f32; 3];
                    low[k] = d as f32;
                    low[u] = a as f32;
                    low[v] = b as f32;
                    let mut reach = [1.0f32; 3];
                    reach[u] = wide as f32;
                    reach[v] = tall as f32;
                    // Water's top is `level` up its top cell.
                    reach[1] += level - 1.0;
                    let base = faces.positions.len() as u32;
                    for corner in corners {
                        let p: [f32; 3] = std::array::from_fn(|i| {
                            let o = [origin.0 + 1, origin.1 + 1, origin.2 + 1][i] as f32;
                            (o + low[i] + corner[i] * reach[i]) * CELL
                        });
                        faces.positions.push(p);
                        faces.normals.push([normal[0] as f32, normal[1] as f32, normal[2] as f32]);
                        let uv = if normal[0] != 0 {
                            [p[2], -p[1]]
                        } else if normal[1] != 0 {
                            [p[0], p[2]]
                        } else {
                            [p[0], -p[1]]
                        };
                        faces.uvs.push([uv[0] / TEXTURE_STUDS, uv[1] / TEXTURE_STUDS]);
                    }
                    faces.indices.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
                    a += wide;
                }
            }
        }
    }
    (!faces.indices.is_empty()).then_some(faces)
}

/// A chunk and what's drawn for it.
type ChunkDrawing = ((i32, i32, i32), HashMap<Material, Faces>);

/// Chunks across a group (in X and Z, from the bottom of the world to the
/// top). Far away, a group's ground is drawn rougher (see [`LEVELS`]), all
/// of it at once, so the only places two levels of detail meet are a
/// group's sides, and only there do they need skirts to hide the seam.
const GROUP: i32 = 4;
/// Studs across a group.
const GROUP_STUDS: f32 = (GROUP * CHUNK) as f32 * CELL;
/// Rougher levels of detail far away: level 1 has cells twice as big
/// across as the terrain's own, level 2 four times. Each has a quarter of
/// the faces of the one before, and a group has one mesh per material for
/// each, where up close it has one per chunk.
const LEVELS: u32 = 2;

/// The group a chunk belongs to.
fn group_of(chunk: (i32, i32, i32)) -> (i32, i32) {
    (chunk.0.div_euclid(GROUP), chunk.2.div_euclid(GROUP))
}

/// The point a group's distance from the camera is measured to (its
/// middle, at height 0, so every chunk in it switches together).
fn group_middle(group: (i32, i32)) -> Vec3 {
    Vec3::new((group.0 as f32 + 0.5) * GROUP_STUDS, 0.0, (group.1 as f32 + 0.5) * GROUP_STUDS)
}

/// Hangs a strip straight down from each open edge of the ground that runs
/// along one of its group's sides (within `reach` studs), `depth` studs
/// deep and seen from both sides. Where the group next door is drawn at
/// another level of detail its ground is a little higher or lower there;
/// the strips fill what would show between the two as a crack of sky.
/// Within a group the strips hang inside the ground, out of sight.
fn add_skirts(faces: &mut Faces, group: (i32, i32), reach: f32, depth: f32) {
    let key = |p: [f32; 3]| p.map(|v| (v * 64.0).round() as i32);
    type Edge = ([i32; 3], [i32; 3]);
    let mut edges: HashMap<Edge, (u32, u32, u32)> = HashMap::new();
    for tri in faces.indices.chunks(3) {
        for i in 0..3 {
            let (a, b) = (tri[i], tri[(i + 1) % 3]);
            let (ka, kb) = (key(faces.positions[a as usize]), key(faces.positions[b as usize]));
            let e = if ka < kb { (ka, kb) } else { (kb, ka) };
            edges.entry(e).or_insert((a, b, 0)).2 += 1;
        }
    }
    let lo = (group.0 as f32 * GROUP_STUDS, group.1 as f32 * GROUP_STUDS);
    let hi = (lo.0 + GROUP_STUDS, lo.1 + GROUP_STUDS);
    let mut open: Vec<(Edge, u32, u32)> = edges
        .into_iter()
        .filter(|(_, (a, b, n))| {
            let (pa, pb) = (faces.positions[*a as usize], faces.positions[*b as usize]);
            let mid = [(pa[0] + pb[0]) / 2.0, (pa[2] + pb[2]) / 2.0];
            let side = (mid[0] - lo.0).abs() < reach
                || (mid[0] - hi.0).abs() < reach
                || (mid[1] - lo.1).abs() < reach
                || (mid[1] - hi.1).abs() < reach;
            let d = [pb[0] - pa[0], pb[1] - pa[1], pb[2] - pa[2]];
            let level = d[1].abs() <= (d[0] * d[0] + d[2] * d[2]).sqrt();
            *n == 1 && side && level
        })
        .map(|(e, (a, b, _))| (e, a, b))
        .collect();
    // In a fixed order, so the same ground always gives the same mesh.
    open.sort_unstable_by_key(|(e, _, _)| *e);
    for (_, a, b) in open {
        let base = faces.positions.len() as u32;
        for (i, down) in [(a, 0.0), (b, 0.0), (b, depth), (a, depth)] {
            let p = faces.positions[i as usize];
            let p = [p[0], p[1] - down, p[2]];
            let normal = faces.normals[i as usize];
            faces.positions.push(p);
            faces.normals.push(normal);
            faces.uvs.push(terrain_uv(p, normal));
        }
        faces.indices.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
        faces.indices.extend([base, base + 2, base + 1, base, base + 3, base + 2]);
    }
}

/// How deep the skirts hang at a level of detail: past the most two levels'
/// ground can differ by at a group's side.
fn skirt_depth(level: u32) -> f32 {
    CELL * 4.0 * (1 << level) as f32
}

/// Whether a chunk lies along one of its group's sides.
fn on_group_side(chunk: (i32, i32, i32)) -> bool {
    let edge = |v: i32| {
        let at = v.rem_euclid(GROUP);
        at == 0 || at == GROUP - 1
    };
    edge(chunk.0) || edge(chunk.2)
}

/// Everything drawn for one chunk, by material: smooth ground and water.
pub(crate) fn chunk_drawing(voxels: &Voxels, chunk: (i32, i32, i32)) -> HashMap<Material, Faces> {
    let mut faces = smooth_faces(voxels, chunk);
    if on_group_side(chunk) {
        for ground in faces.values_mut() {
            add_skirts(ground, group_of(chunk), CELL, skirt_depth(0));
        }
    }
    if let Some(water) = water_faces(voxels, chunk) {
        faces.insert(Material::Water, water);
    }
    faces
}

/// A group's ground at each rougher level of detail, by material: one mesh
/// for all of the group's chunks at that level, with skirts round its
/// sides. `chunks` are the group's chunks that have cells.
fn group_drawing(
    voxels: &Voxels,
    group: (i32, i32),
    chunks: &[(i32, i32, i32)],
) -> Vec<(u32, HashMap<Material, Faces>)> {
    (1..=LEVELS)
        .map(|level| {
            let scale = 1 << level;
            let mut rough: Vec<(i32, i32, i32)> = chunks
                .iter()
                .map(|c| (c.0.div_euclid(scale), c.1.div_euclid(scale), c.2.div_euclid(scale)))
                .collect();
            rough.sort_unstable();
            rough.dedup();
            let mut out: HashMap<Material, Faces> = HashMap::new();
            for c in rough {
                for (material, faces) in smooth_faces_at(voxels, c, level) {
                    let all = out.entry(material).or_default();
                    let base = all.positions.len() as u32;
                    all.positions.extend(faces.positions);
                    all.normals.extend(faces.normals);
                    all.uvs.extend(faces.uvs);
                    all.indices.extend(faces.indices.into_iter().map(|i| i + base));
                }
            }
            let cell = CELL * scale as f32;
            for faces in out.values_mut() {
                add_skirts(faces, group, cell, skirt_depth(level));
            }
            (level, out)
        })
        .collect()
}

/// `work` for each of `items`, shared out over the processor's cores.
fn on_every_core<T: Sync, R: Send>(items: &[T], work: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get()).min(16);
    if cores <= 1 || items.len() < 4 {
        return items.iter().map(&work).collect();
    }
    let share = items.len().div_ceil(cores);
    let work = &work;
    std::thread::scope(|scope| {
        let workers: Vec<_> = items
            .chunks(share)
            .map(|part| scope.spawn(move || part.iter().map(work).collect::<Vec<_>>()))
            .collect();
        workers.into_iter().flat_map(|w| w.join().unwrap_or_default()).collect()
    })
}

/// [`chunk_drawing`] for many chunks, shared out over the processor's
/// cores: a big map has thousands of chunks, and making them one after
/// another held up the first frame for over a second.
pub(crate) fn draw_chunks(voxels: &Voxels, chunks: &[(i32, i32, i32)]) -> Vec<ChunkDrawing> {
    on_every_core(chunks, |c| (*c, chunk_drawing(voxels, *c)))
}

/// Some chunks, by place.
type Chunks = Vec<(i32, i32, i32)>;

/// A group, and its chunks that have cells.
type GroupChunks = ((i32, i32), Chunks);

/// A group, and its ground at each rougher level of detail.
type GroupDrawing = ((i32, i32), Vec<(u32, HashMap<Material, Faces>)>);

/// [`group_drawing`] for many groups, shared out over the processor's cores.
fn draw_groups(voxels: &Voxels, groups: &[GroupChunks]) -> Vec<GroupDrawing> {
    on_every_core(groups, |(g, chunks)| (*g, group_drawing(voxels, *g, chunks)))
}

/// Which level of detail a terrain mesh is drawn at (see [`LEVELS`]).
#[derive(Component)]
pub(crate) struct TerrainLevel(u32);

/// How far from the camera a level of detail is drawn: up close the
/// terrain's own cells, from `near` studs level 1, from `far` level 2.
/// Each change fades over a tenth of its distance.
fn level_range(level: u32, (near, far): (f32, f32)) -> bevy::camera::visibility::VisibilityRange {
    let fade = |d: f32| d..d * 1.1;
    let (start, end) = match level {
        0 => (0.0..0.0, fade(near)),
        1 => (fade(near), fade(far)),
        _ => (fade(far), 1.0e7..1.0e7),
    };
    bevy::camera::visibility::VisibilityRange { start_margin: start, end_margin: end, use_aabb: false }
}

/// A chunk's mesh, packed small and kept only on the graphics side (it's
/// made again from the cells when they change). Its points are given from
/// `middle`.
fn mesh_of(mut faces: Faces, middle: Vec3) -> Mesh {
    if middle != Vec3::ZERO {
        for p in &mut faces.positions {
            *p = (Vec3::from_array(*p) - middle).to_array();
        }
    }
    let mut mesh = Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::RENDER_WORLD)
        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, faces.positions)
        .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, faces.normals)
        .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, faces.uvs)
        .with_inserted_indices(Indices::U32(faces.indices));
    crate::view::pack_mesh(&mut mesh);
    mesh
}

fn ground_material(look: &PartAppearance, textures: &MaterialTextures) -> StandardMaterial {
    let mut out = material_for(look, textures);
    if let Some(t) = textures.ground(look.material) {
        out.base_color_texture = Some(t);
    }
    out
}

/// The colour each terrain material is drawn in.
pub fn terrain_color(material: Material) -> Color {
    let (r, g, b) = match material {
        Material::Grass => (106, 168, 79),
        Material::Sand => (222, 204, 150),
        Material::Rock => (128, 126, 122),
        Material::Snow => (240, 244, 250),
        Material::Brick => (170, 92, 70),
        Material::Wood => (150, 105, 65),
        Material::Metal => (150, 150, 160),
        Material::Neon => (90, 200, 255),
        Material::Glass => (170, 210, 240),
        Material::Water => (50, 130, 210),
        Material::Slate => (63, 127, 107),
        Material::Concrete => (127, 102, 63),
        Material::Cobblestone => (132, 123, 90),
        Material::Ice => (129, 194, 224),
        Material::WoodPlanks => (139, 109, 79),
        Material::Mud => (58, 46, 36),
        Material::Ground => (102, 92, 59),
        Material::Basalt => (30, 30, 37),
        Material::Asphalt => (115, 123, 107),
        Material::LeafyGrass => (115, 132, 74),
        Material::Salt => (198, 189, 181),
        Material::Limestone => (206, 173, 148),
        Material::Pavement => (148, 148, 140),
        Material::Sandstone => (137, 90, 71),
        Material::Glacier => (101, 176, 234),
        Material::CrackedLava => (232, 156, 74),
        _ => (163, 162, 165),
    };
    Color::srgb_u8(r, g, b)
}

/// Seconds without an edit before a group's rough levels are redrawn.
const ROUGH_QUIET: f32 = 0.3;
/// Seconds a group's rough levels stay out of date at most while edits go on.
const ROUGH_LATEST: f32 = 2.0;

/// Chunks round a changed chunk whose rough levels it can change: the
/// rough cells it is in, the [`PAD`] they are smoothed over and the cells
/// above that colour a rough cell's top reach this far at the roughest
/// level.
const ROUGH_REACH: i32 = (((PAD + 2) << LEVELS) + CHUNK - 1) / CHUNK;

/// The fingerprint drawn for a chunk with no cells of its own beside one
/// that has (a chunk draws the faces between its cells and the cells just
/// above, east and south of it, so ground at its edge can be its to draw).
/// Real fingerprints are odd.
const EMPTY: u64 = 2;

/// Chunks to mesh again with their fingerprints (0: gone), and groups
/// whose rough levels to.
type Redraw = (Vec<((i32, i32, i32), u64)>, HashSet<(i32, i32)>);

/// What to redraw after the terrain changed, given what's drawn now:
/// every chunk whose fingerprint changed and the 26 round it (smooth
/// ground is rounded off over the cells round it, so an edit by a chunk's
/// corner changes the chunk across that corner too), and the groups near
/// enough for their rough levels to change.
fn to_redraw(voxels: &Voxels, drawn: impl Iterator<Item = ((i32, i32, i32), u64)>) -> Redraw {
    let drawn: HashMap<(i32, i32, i32), u64> = drawn.collect();
    let now: HashMap<(i32, i32, i32), u64> =
        voxels.chunks().map(|c| (c, voxels.chunk_fingerprint(c))).collect();
    let changed: HashSet<(i32, i32, i32)> = now
        .iter()
        .filter(|(c, f)| drawn.get(c).copied() != Some(**f))
        .map(|(c, _)| *c)
        .chain(drawn.iter().filter(|(c, f)| **f != EMPTY && !now.contains_key(c)).map(|(c, _)| *c))
        .collect();
    let mut redraw = HashSet::new();
    let mut groups = HashSet::new();
    for c in &changed {
        for d in NEIGHBOURS.iter().chain([&(0, 0, 0)]) {
            redraw.insert((c.0 + d.0, c.1 + d.1, c.2 + d.2));
        }
        for dx in -ROUGH_REACH..=ROUGH_REACH {
            for dz in -ROUGH_REACH..=ROUGH_REACH {
                groups.insert(group_of((c.0 + dx, 0, c.2 + dz)));
            }
        }
    }
    let chunks = redraw
        .into_iter()
        .filter_map(|c| match now.get(&c) {
            Some(f) => Some((c, *f)),
            None if NEIGHBOURS.iter().any(|d| now.contains_key(&(c.0 + d.0, c.1 + d.1, c.2 + d.2))) => {
                Some((c, EMPTY))
            }
            None => drawn.contains_key(&c).then_some((c, 0)),
        })
        .collect();
    (chunks, groups)
}

/// Each of `groups` with its chunks that have cells (none: the group is
/// gone), and the chunks the rough levels of them are made from (theirs
/// and those of the groups' neighbours along their sides).
fn chunks_of_groups(voxels: &Voxels, groups: &HashSet<(i32, i32)>) -> (Vec<GroupChunks>, Chunks) {
    let mut out: HashMap<(i32, i32), Chunks> = groups.iter().map(|g| (*g, Vec::new())).collect();
    let mut near = Vec::new();
    if !groups.is_empty() {
        for c in voxels.chunks() {
            if let Some(list) = out.get_mut(&group_of(c)) {
                list.push(c);
                near.push(c);
                continue;
            }
            // A chunk just over a group's side.
            let close = [(-1, 0), (1, 0), (0, -1), (0, 1), (-1, -1), (-1, 1), (1, -1), (1, 1)]
                .iter()
                .any(|(dx, dz)| groups.contains(&group_of((c.0 + dx, 0, c.2 + dz))));
            if close {
                near.push(c);
            }
        }
    }
    let mut out: Vec<GroupChunks> = out.into_iter().collect();
    out.sort_unstable();
    (out, near)
}

/// Each chunk's water.
type ChunkWater = HashMap<(i32, i32, i32), Faces>;

/// What's drawn for the terrain now.
#[derive(Default)]
pub(crate) struct TerrainDrawn {
    terrain: Option<InstanceId>,
    version: Option<u64>,
    /// Goes up when the drawn chunks are thrown away, so meshes made before are too.
    generation: u64,
    mesher: Option<Mesher>,
    /// The terrain's revision when its material colours were last applied.
    revision: u64,
    /// Each drawn chunk's fingerprint and its entities.
    chunks: HashMap<(i32, i32, i32), (u64, Vec<Entity>)>,
    /// Each group's entities at the rougher levels of detail.
    groups: HashMap<(i32, i32), Vec<Entity>>,
    /// Each group's water, by chunk, and the one mesh it's drawn with.
    water: HashMap<(i32, i32), (ChunkWater, Option<Entity>)>,
    /// Groups whose rough levels are out of date after edits, with when
    /// they first and last were (in seconds of [`Time`]).
    stale: HashMap<(i32, i32), (f32, f32)>,
    /// The distances the levels of detail change at, as last applied.
    ranges: (f32, f32),
    materials: HashMap<Material, Handle<StandardMaterial>>,
    /// The tag water is drawn with (see [`water_tag`]), and the shader
    /// time it was worked out at.
    flow: (u32, f32),
    frame: u32,
    /// Redrawn chunks wait hidden until the graphics card has their meshes,
    /// then replace the old ones in one frame, so no hole shows between.
    swap: Option<TerrainSwap>,
}

struct TerrainSwap {
    old: Vec<Entity>,
    new: Vec<Entity>,
    waiting: Vec<(Entity, AssetId<Mesh>)>,
    at: u32,
}

/// Frames redrawn chunks wait for their meshes at most.
const SWAP_FRAMES: u32 = 30;

/// How fast water's ripples drift by default (the terrain's WaterWaveSpeed).
const WATER_WAVE_SPEED: f32 = 10.0;
/// Texture repeats a second the ripples drift, for each unit of WaterWaveSpeed.
const WATER_FLOW: f32 = 0.004;
/// A mesh tag's mark for water (see `tint.wesl`).
const WATER: u32 = 2 << 24;

/// Water drawn by the terrain.
#[derive(Component)]
pub(crate) struct TerrainWater;

/// How far ripples drawn with `tag` have drifted at shader time `t`, in
/// texture repeats (0 to 5).
fn water_flowed(tag: u32, t: f32) -> f32 {
    let rate = (tag & 0xfff) as f32 * WATER_FLOW / 40.0;
    let phase = ((tag >> 12) & 0xfff) as f32 * 5.0 / 4096.0;
    (phase + rate * t).rem_euclid(5.0)
}

/// The tag water flowing at `speed` is drawn with, its ripples `flowed`
/// along at shader time `t`.
fn water_tag(speed: f32, flowed: f32, t: f32) -> u32 {
    let rate = (speed.clamp(0.0, 100.0) * 40.0).round() as u32;
    let phase = (flowed - rate as f32 * WATER_FLOW / 40.0 * t).rem_euclid(5.0);
    let phase = ((phase * 4096.0 / 5.0).round() as u32) % 4096;
    WATER | phase << 12 | rate
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn sync_terrain(
    engine: NonSend<EngineState>,
    mut commands: Commands,
    textures: Option<Res<MaterialTextures>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut drawn: Local<TerrainDrawn>,
    time: Res<Time>,
    ready: Res<crate::ready::MeshesReady>,
    quality: Option<Res<crate::view::GraphicsQuality>>,
    mut levels: Query<(&TerrainLevel, &mut bevy::camera::visibility::VisibilityRange)>,
    mut water: Query<&mut bevy::mesh::MeshTag, With<TerrainWater>>,
) {
    let Some(textures) = textures else { return };
    let ranges = quality.as_ref().map_or((512.0, 1024.0), |q| q.terrain_detail());
    if ranges != drawn.ranges {
        drawn.ranges = ranges;
        for (level, mut range) in &mut levels {
            *range = level_range(level.0, ranges);
        }
    }
    drawn.frame = drawn.frame.wrapping_add(1);
    let frame = drawn.frame;
    if let Some(mut swap) = drawn.swap.take() {
        swap.waiting.retain(|(_, mesh)| !ready.take(*mesh));
        if !swap.waiting.is_empty() && frame < swap.at {
            drawn.swap = Some(swap);
        } else {
            for (_, mesh) in swap.waiting {
                ready.forget(mesh);
            }
            for e in swap.old {
                commands.entity(e).despawn();
            }
            for e in swap.new {
                commands.entity(e).insert(Visibility::Inherited);
            }
        }
    }
    let tree = engine.tree.borrow();
    let terrain = tree.terrain();
    let speed = match terrain.map(|t| tree.get_extra(t, "WaterWaveSpeed")) {
        Some(Ok(Some(playlibre_instance::PropertyValue::Number(n)))) if n.is_finite() => n as f32,
        _ => WATER_WAVE_SPEED,
    };
    let t = time.elapsed_secs_wrapped();
    let (tag, at) = drawn.flow;
    let want = (speed.clamp(0.0, 100.0) * 40.0).round() as u32;
    if tag == 0 || tag & 0xfff != want || t < at {
        let flowed = if tag == 0 { 0.0 } else { water_flowed(tag, at.max(t)) };
        let tag = water_tag(speed, flowed, t);
        drawn.flow = (tag, t);
        for mut drawn_tag in &mut water {
            drawn_tag.value = tag;
        }
    } else {
        drawn.flow.1 = t;
    }
    let version = terrain.and_then(|t| tree.voxels(t).ok()).map_or(0, |v| v.version());
    let revision = terrain.and_then(|t| tree.revision(t).ok()).unwrap_or(0);
    let kept = |name: &str| terrain.and_then(|t| tree.get_extra(t, name).ok().flatten());
    // A place (or a script) can change what colour each material is.
    let colour = |m: Material| {
        let key = if m == Material::Water { "WaterColor".to_owned() } else { format!("MaterialColor.{m:?}") };
        match kept(&key) {
            Some(playlibre_instance::PropertyValue::Color3(c)) => Color::srgb(c.r, c.g, c.b),
            _ => terrain_color(m),
        }
    };
    let number = |name: &str| match kept(name) {
        Some(playlibre_instance::PropertyValue::Number(n)) if n.is_finite() => {
            Some((n as f32).clamp(0.0, 1.0))
        }
        _ => None,
    };
    let look = |material: Material| PartAppearance {
        color: colour(material),
        transparency: if material == Material::Water {
            number("WaterTransparency").unwrap_or(0.45)
        } else {
            0.0
        },
        material,
        texture_repeat: 1.0,
        reflectance: if material == Material::Water {
            number("WaterReflectance").unwrap_or(0.0)
        } else {
            0.0
        },
        shadow: true,
    };
    if revision != drawn.revision {
        drawn.revision = revision;
        for (m, handle) in &drawn.materials {
            if let Some(mut mat) = materials.get_mut(handle) {
                if *m == Material::Water {
                    *mat = material_for(&look(*m), &textures);
                } else {
                    let alpha = mat.base_color.alpha();
                    mat.base_color = colour(*m).with_alpha(alpha);
                }
            }
        }
    }
    let busy = drawn.mesher.as_ref().is_some_and(|m| m.busy);
    if let Some(done) = drawn.mesher.as_mut().and_then(Mesher::poll) {
        if done.generation == drawn.generation {
            place_chunks(
                &mut drawn,
                done,
                &mut commands,
                &mut meshes,
                &mut materials,
                &textures,
                &look,
                &ready,
            );
        }
    } else if drawn.mesher.as_ref().is_some_and(|m| m.dead) {
        drawn.mesher = None;
        drawn.version = None;
    } else if busy {
        if terrain != drawn.terrain {
            clear_chunks(&mut drawn, &mut commands, &ready);
        }
        return;
    }
    if terrain != drawn.terrain {
        clear_chunks(&mut drawn, &mut commands, &ready);
    }
    let now_secs = time.elapsed_secs();
    let edited = terrain != drawn.terrain || drawn.version != Some(version);
    // Rough levels left out of date by edits are redrawn once the edits
    // there stop for a moment (or have gone on for a while).
    let due = |(first, last): &(f32, f32)| now_secs - last >= ROUGH_QUIET || now_secs - first >= ROUGH_LATEST;
    if !edited && !drawn.stale.values().any(due) {
        return;
    }
    drawn.terrain = terrain;
    drawn.version = Some(version);
    let empty = Voxels::default();
    let voxels = terrain.and_then(|t| tree.voxels(t).ok()).unwrap_or(&empty);
    let (chunks, mut regroup) = if edited {
        to_redraw(voxels, drawn.chunks.iter().map(|(c, (f, _))| (*c, *f)))
    } else {
        (Vec::new(), HashSet::new())
    };
    // Groups already drawn wait (their rough levels are only seen from
    // afar); new ones are drawn now.
    let TerrainDrawn { groups, stale, .. } = &mut *drawn;
    regroup.retain(|g| {
        if groups.contains_key(g) {
            let first = stale.get(g).map_or(now_secs, |s| s.0);
            stale.insert(*g, (first, now_secs));
            false
        } else {
            true
        }
    });
    stale.retain(|g, when| {
        if due(when) {
            regroup.insert(*g);
            false
        } else {
            true
        }
    });
    let (groups, near) = chunks_of_groups(voxels, &regroup);
    // A group with no cells that was never drawn needs nothing.
    let groups: Vec<GroupChunks> =
        groups.into_iter().filter(|(g, list)| !list.is_empty() || drawn.groups.contains_key(g)).collect();
    if chunks.is_empty() && groups.is_empty() {
        return;
    }
    let mut wanted: Vec<_> = chunks.iter().filter(|(_, f)| *f != 0).map(|(c, _)| *c).collect();
    wanted.extend(near);
    let mut job = Job { generation: drawn.generation, voxels: voxels.copy_around(&wanted), chunks, groups };
    if drawn.mesher.is_none() {
        drawn.mesher = Mesher::start();
    }
    if let Some(mesher) = &mut drawn.mesher {
        match mesher.send(job) {
            Ok(()) => return,
            Err(failed) => {
                drawn.mesher = None;
                job = failed;
            }
        }
    }
    let done = mesh_job(job);
    place_chunks(&mut drawn, done, &mut commands, &mut meshes, &mut materials, &textures, &look, &ready);
}

struct Job {
    generation: u64,
    voxels: Voxels,
    /// Chunks to mesh and their fingerprints (0: gone).
    chunks: Vec<((i32, i32, i32), u64)>,
    /// Groups whose rough levels to mesh, with their chunks (none: gone).
    groups: Vec<GroupChunks>,
}

/// A chunk, its fingerprint, its ground's meshes and its water.
type Meshed = ((i32, i32, i32), u64, Vec<(Material, Mesh)>, Option<Faces>);

/// A group and its meshes at each rough level, by material.
type GroupMeshed = ((i32, i32), Vec<(u32, Material, Mesh)>);

struct Done {
    generation: u64,
    chunks: Vec<Meshed>,
    groups: Vec<GroupMeshed>,
}

/// Where a chunk's ground is drawn from: its group's middle (see [`level_range`]).
fn chunk_middle(chunk: (i32, i32, i32)) -> Vec3 {
    group_middle(group_of(chunk))
}

fn mesh_job(job: Job) -> Done {
    let wanted: Vec<_> = job.chunks.iter().filter(|(_, f)| *f != 0).map(|(c, _)| *c).collect();
    let mut faces: HashMap<_, _> = draw_chunks(&job.voxels, &wanted).into_iter().collect();
    let chunks = job
        .chunks
        .into_iter()
        .map(|(c, f)| {
            let mut faces = faces.remove(&c).unwrap_or_default();
            let water = faces.remove(&Material::Water);
            let meshes = faces.into_iter().map(|(m, f)| (m, mesh_of(f, chunk_middle(c)))).collect();
            (c, f, meshes, water)
        })
        .collect();
    let groups = draw_groups(&job.voxels, &job.groups)
        .into_iter()
        .map(|(g, levels)| {
            let meshes = levels
                .into_iter()
                .flat_map(|(level, faces)| {
                    faces.into_iter().map(move |(m, f)| (level, m, mesh_of(f, group_middle(g))))
                })
                .collect();
            (g, meshes)
        })
        .collect();
    Done { generation: job.generation, chunks, groups }
}

/// Meshes chunks on its own thread, or a web page's worker, one job at a time.
struct Mesher {
    way: Way,
    busy: bool,
    dead: bool,
}

enum Way {
    Thread(Sender<Job>, Receiver<Done>),
    Worker(u64),
}

impl Mesher {
    fn start() -> Option<Self> {
        if cfg!(target_arch = "wasm32") {
            crate::offload::worker()?;
            return Some(Mesher { way: Way::Worker(0), busy: false, dead: false });
        }
        let (jobs, inbox) = channel::<Job>();
        let (outbox, done) = channel();
        let _ = std::thread::Builder::new().name("terrain".into()).spawn(move || {
            for job in inbox {
                if outbox.send(mesh_job(job)).is_err() {
                    break;
                }
            }
        });
        Some(Mesher { way: Way::Thread(jobs, done), busy: false, dead: false })
    }

    fn send(&mut self, job: Job) -> Result<(), Job> {
        match &mut self.way {
            Way::Thread(jobs, _) => jobs.send(job).map_err(|e| e.0)?,
            Way::Worker(generation) => {
                let Some(worker) = crate::offload::worker() else { return Err(job) };
                *generation = job.generation;
                if !worker.send(crate::offload::TERRAIN, encode_job(&job)) {
                    return Err(job);
                }
            }
        }
        self.busy = true;
        Ok(())
    }

    fn poll(&mut self) -> Option<Done> {
        if !self.busy {
            return None;
        }
        let got = match &self.way {
            Way::Thread(_, done) => done.try_recv(),
            Way::Worker(generation) => match crate::offload::worker() {
                None => Err(TryRecvError::Disconnected),
                Some(worker) => match worker.take(crate::offload::TERRAIN) {
                    None => Err(TryRecvError::Empty),
                    Some(bytes) => decode_done(&bytes, *generation).ok_or(TryRecvError::Disconnected),
                },
            },
        };
        match got {
            Ok(done) => {
                self.busy = false;
                Some(done)
            }
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                self.busy = false;
                self.dead = true;
                None
            }
        }
    }
}

fn encode_job(job: &Job) -> Vec<u8> {
    let mut w = crate::offload::Writer::default();
    w.u32(job.chunks.len() as u32);
    for (c, f) in &job.chunks {
        w.at(*c);
        w.u64(*f);
    }
    w.u32(job.groups.len() as u32);
    for (g, chunks) in &job.groups {
        w.at((g.0, 0, g.1));
        w.u32(chunks.len() as u32);
        for c in chunks {
            w.at(*c);
        }
    }
    for (c, cells) in job.voxels.raw_chunks() {
        w.at(c);
        w.bytes(cells);
    }
    w.0
}

pub(crate) fn work(job: &[u8]) -> Vec<u8> {
    let mut r = crate::offload::Reader(job);
    let n = r.u32().unwrap_or(0);
    let chunks: Vec<_> = (0..n).map_while(|_| Some((r.at()?, r.u64()?))).collect();
    let n = r.u32().unwrap_or(0);
    let groups: Vec<GroupChunks> = (0..n)
        .map_while(|_| {
            let (gx, _, gz) = r.at()?;
            let n = r.u32()?;
            let chunks = (0..n).map_while(|_| r.at()).collect();
            Some(((gx, gz), chunks))
        })
        .collect();
    let mut cells = Vec::new();
    while let (Some(c), Some(b)) = (r.at(), r.bytes()) {
        cells.push((c, b));
    }
    let voxels = Voxels::from_raw(cells);
    let wanted: Vec<_> = chunks.iter().filter(|(_, f)| *f != 0).map(|(c, _)| *c).collect();
    let mut faces: HashMap<_, _> = draw_chunks(&voxels, &wanted).into_iter().collect();
    let mut w = crate::offload::Writer::default();
    w.u32(chunks.len() as u32);
    for (c, f) in chunks {
        w.at(c);
        w.u64(f);
        let drawn: Vec<_> = faces
            .remove(&c)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|(m, f)| Some((TERRAIN_MATERIALS.iter().position(|t| *t == m)? as u8, f)))
            .collect();
        w.u32(drawn.len() as u32);
        for (m, f) in drawn {
            w.u8(m);
            write_faces(&mut w, &f);
        }
    }
    let drawn = draw_groups(&voxels, &groups);
    w.u32(drawn.len() as u32);
    for (g, levels) in drawn {
        w.at((g.0, 0, g.1));
        let faces: Vec<_> = levels
            .into_iter()
            .flat_map(|(level, faces)| faces.into_iter().map(move |(m, f)| (level, m, f)))
            .filter_map(|(level, m, f)| {
                Some((level, TERRAIN_MATERIALS.iter().position(|t| *t == m)? as u8, f))
            })
            .collect();
        w.u32(faces.len() as u32);
        for (level, m, f) in faces {
            w.u8(level as u8);
            w.u8(m);
            write_faces(&mut w, &f);
        }
    }
    w.0
}

fn write_faces(w: &mut crate::offload::Writer, f: &Faces) {
    w.floats(f.positions.as_flattened());
    w.floats(f.normals.as_flattened());
    w.floats(f.uvs.as_flattened());
    w.u32s(&f.indices);
}

fn read_faces(r: &mut crate::offload::Reader) -> Option<Faces> {
    Some(Faces { positions: r.floats()?, normals: r.floats()?, uvs: r.floats()?, indices: r.u32s()? })
}

fn decode_done(bytes: &[u8], generation: u64) -> Option<Done> {
    let mut r = crate::offload::Reader(bytes);
    let n = r.u32()?;
    let mut chunks = Vec::new();
    for _ in 0..n {
        let c = r.at()?;
        let f = r.u64()?;
        let mut meshes = Vec::new();
        let mut water = None;
        for _ in 0..r.u32()? {
            let m = *TERRAIN_MATERIALS.get(usize::from(r.u8()?))?;
            let faces = read_faces(&mut r)?;
            if m == Material::Water {
                water = Some(faces);
            } else {
                meshes.push((m, mesh_of(faces, chunk_middle(c))));
            }
        }
        chunks.push((c, f, meshes, water));
    }
    let n = r.u32()?;
    let mut groups = Vec::new();
    for _ in 0..n {
        let (gx, _, gz) = r.at()?;
        let mut meshes = Vec::new();
        for _ in 0..r.u32()? {
            let level = u32::from(r.u8()?);
            let m = *TERRAIN_MATERIALS.get(usize::from(r.u8()?))?;
            let faces = read_faces(&mut r)?;
            meshes.push((level, m, mesh_of(faces, group_middle((gx, gz)))));
        }
        groups.push(((gx, gz), meshes));
    }
    Some(Done { generation, chunks, groups })
}

fn clear_chunks(drawn: &mut TerrainDrawn, commands: &mut Commands, ready: &crate::ready::MeshesReady) {
    for (_, (_, entities)) in drawn.chunks.drain() {
        for e in entities {
            commands.entity(e).despawn();
        }
    }
    for (_, entities) in drawn.groups.drain() {
        for e in entities {
            commands.entity(e).despawn();
        }
    }
    for (_, (_, e)) in drawn.water.drain() {
        if let Some(e) = e {
            commands.entity(e).despawn();
        }
    }
    drawn.stale.clear();
    if let Some(swap) = drawn.swap.take() {
        for e in swap.old {
            commands.entity(e).despawn();
        }
        for (_, mesh) in swap.waiting {
            ready.forget(mesh);
        }
    }
    drawn.generation += 1;
    drawn.version = None;
}

/// What a mesh placed is drawn for.
#[derive(Clone, Copy)]
enum Whose {
    Chunk((i32, i32, i32), u64),
    Group((i32, i32)),
    Water((i32, i32)),
}

#[allow(clippy::too_many_arguments)]
fn place_chunks(
    drawn: &mut TerrainDrawn,
    done: Done,
    commands: &mut Commands,
    meshes: &mut Assets<Mesh>,
    materials: &mut Assets<StandardMaterial>,
    textures: &MaterialTextures,
    look: &dyn Fn(Material) -> PartAppearance,
    ready: &crate::ready::MeshesReady,
) {
    let mut swap = drawn.swap.take().unwrap_or(TerrainSwap {
        old: Vec::new(),
        new: Vec::new(),
        waiting: Vec::new(),
        at: drawn.frame + SWAP_FRAMES,
    });
    let ranges = drawn.ranges;
    let mut retire = |swap: &mut TerrainSwap, entities: Vec<Entity>| {
        for e in entities {
            if let Some(at) = swap.new.iter().position(|n| *n == e) {
                swap.new.swap_remove(at);
                if let Some(at) = swap.waiting.iter().position(|(n, _)| *n == e) {
                    ready.forget(swap.waiting.swap_remove(at).1);
                }
                commands.entity(e).despawn();
            } else {
                swap.old.push(e);
            }
        }
    };
    let mut put = Vec::new();
    let mut flooded = HashSet::new();
    for (chunk, fingerprint, chunk_meshes, water) in done.chunks {
        if let Some((_, entities)) = drawn.chunks.remove(&chunk) {
            retire(&mut swap, entities);
        }
        let group = group_of(chunk);
        match water.filter(|_| fingerprint != 0) {
            Some(water) => {
                drawn.water.entry(group).or_default().0.insert(chunk, water);
                flooded.insert(group);
            }
            None => {
                if drawn.water.get_mut(&group).is_some_and(|w| w.0.remove(&chunk).is_some()) {
                    flooded.insert(group);
                }
            }
        }
        if fingerprint != 0 {
            put.push((
                Whose::Chunk(chunk, fingerprint),
                chunk_meshes.into_iter().map(|(m, mesh)| (None, m, mesh)).collect(),
            ));
        }
    }
    for (group, group_meshes) in done.groups {
        if let Some(entities) = drawn.groups.remove(&group) {
            retire(&mut swap, entities);
        }
        put.push((
            Whose::Group(group),
            group_meshes.into_iter().map(|(l, m, mesh)| (Some(l), m, mesh)).collect::<Vec<_>>(),
        ));
    }
    let mut flooded: Vec<_> = flooded.into_iter().collect();
    flooded.sort_unstable();
    for group in flooded {
        let Some((faces, entity)) = drawn.water.get_mut(&group) else { continue };
        if let Some(e) = entity.take() {
            retire(&mut swap, vec![e]);
        }
        if faces.is_empty() {
            drawn.water.remove(&group);
            continue;
        }
        let mut chunks: Vec<_> = faces.keys().copied().collect();
        chunks.sort_unstable();
        let mut all = Faces::default();
        for c in &chunks {
            let f = &faces[c];
            all.positions.extend_from_slice(&f.positions);
            all.normals.extend_from_slice(&f.normals);
            all.uvs.extend_from_slice(&f.uvs);
        }
        for facing in [-1.0, 0.0, 1.0] {
            let mut base = 0;
            for c in &chunks {
                let f = &faces[c];
                for quad in f.indices.chunks(6) {
                    if f.normals[quad[0] as usize][1] == facing {
                        all.indices.extend(quad.iter().map(|i| i + base));
                    }
                }
                base += f.positions.len() as u32;
            }
        }
        put.push((Whose::Water(group), vec![(None, Material::Water, mesh_of(all, Vec3::ZERO))]));
    }
    for (whose, list) in put {
        let mut entities = Vec::new();
        for (level, material, mesh) in list {
            let handle = drawn
                .materials
                .entry(material)
                .or_insert_with(|| materials.add(ground_material(&look(material), textures)))
                .clone();
            let middle = match whose {
                Whose::Chunk(chunk, _) => chunk_middle(chunk),
                Whose::Group(group) => group_middle(group),
                Whose::Water(_) => Vec3::ZERO,
            };
            let mesh = meshes.add(mesh);
            let id = mesh.id();
            ready.ask(id);
            let mut e = commands.spawn((
                Mesh3d(mesh),
                MeshMaterial3d(handle),
                Transform::from_translation(middle),
                Visibility::Hidden,
            ));
            // Water is flat and cheap, and drawn as it is at every distance.
            if material == Material::Water {
                // It is see-through: the sun lights what's under it, and
                // drawing it into every shadow map cost as much again.
                e.insert((
                    bevy::light::NotShadowCaster,
                    TerrainWater,
                    bevy::mesh::MeshTag::new(drawn.flow.0),
                ));
            } else {
                let level = level.unwrap_or(0);
                e.insert((TerrainLevel(level), level_range(level, ranges)));
                if level > 0 {
                    e.insert(bevy::light::NotShadowCaster);
                }
            }
            let e = e.id();
            swap.new.push(e);
            swap.waiting.push((e, id));
            entities.push(e);
        }
        match whose {
            Whose::Chunk(chunk, fingerprint) => {
                drawn.chunks.insert(chunk, (fingerprint, entities));
            }
            Whose::Water(group) => {
                if let Some(water) = drawn.water.get_mut(&group) {
                    water.1 = entities.first().copied();
                }
            }
            Whose::Group(group) => {
                if !entities.is_empty() {
                    drawn.groups.insert(group, entities);
                }
            }
        }
    }
    drawn.swap = Some(swap);
}

#[cfg(test)]
mod tests {
    use super::*;
    use playlibre_instance::Vec3;

    #[test]
    fn water_is_drawn_as_cell_by_cell() {
        let mut v = Voxels::new();
        v.fill_block(
            Vec3::new(32.0, 16.0, 32.0),
            [Vec3::new(1.0, 0.0, 0.0), Vec3::new(0.0, 1.0, 0.0), Vec3::new(0.0, 0.0, 1.0)],
            Vec3::new(120.0, 24.0, 120.0),
            Some(Material::Water),
        );
        v.fill_ball(Vec3::new(40.0, 12.0, 48.0), 16.0, Some(Material::Rock));
        // Some cells part full, down one side of the lake and in a corner.
        for z in 2..30 {
            v.set_water(30, 9, z, 0.5);
        }
        v.set_water(3, 9, 3, 0.25);
        for chunk in v.chunks().collect::<Vec<_>>() {
            assert_same_water(water_faces(&v, chunk), chunk_faces(&v, chunk).remove(&Material::Water), chunk);
        }
    }

    /// Water faces cover just what the cells' own faces do (merged ones
    /// fewer and bigger), facing the same ways.
    fn assert_same_water(merged: Option<Faces>, cells: Option<Faces>, chunk: (i32, i32, i32)) {
        let (Some(merged), Some(cells)) = (merged.clone(), cells.clone()) else {
            assert_eq!(merged.is_none(), cells.is_none(), "{chunk:?}");
            return;
        };
        assert!(merged.indices.len() <= cells.indices.len());
        type Quad = ([f32; 3], [f32; 3], [i32; 3]);
        let quads = |f: &Faces| -> Vec<Quad> {
            f.indices
                .chunks(6)
                .map(|q| {
                    let corners = [q[0], q[1], q[2], q[5]].map(|i| f.positions[i as usize]);
                    let lo = std::array::from_fn(|k| corners.iter().map(|c| c[k]).fold(f32::MAX, f32::min));
                    let hi = std::array::from_fn(|k| corners.iter().map(|c| c[k]).fold(f32::MIN, f32::max));
                    let n = f.normals[q[0] as usize].map(|v| v as i32);
                    // Each winds to face its own way.
                    let p = |i: usize| bevy::math::Vec3::from_array(corners[i]);
                    let facing = (p(1) - p(0)).cross(p(2) - p(0));
                    assert!(facing.dot(bevy::math::Vec3::new(n[0] as f32, n[1] as f32, n[2] as f32)) > 0.0);
                    (lo, hi, n)
                })
                .collect()
        };
        let (big, small) = (quads(&merged), quads(&cells));
        let area = |q: &[Quad], n: [i32; 3]| -> f32 {
            q.iter()
                .filter(|x| x.2 == n)
                .map(|(lo, hi, _)| (0..3).map(|k| hi[k] - lo[k]).filter(|d| *d > 0.0).product::<f32>())
                .sum()
        };
        for (n, _) in SIDES {
            assert!((area(&big, n) - area(&small, n)).abs() < 1e-2, "{chunk:?} {n:?}");
        }
        // Every cell's face lies inside one merged face facing the same way.
        for (lo, hi, n) in &small {
            let mid: [f32; 3] = std::array::from_fn(|k| (lo[k] + hi[k]) / 2.0);
            let inside = big
                .iter()
                .any(|(a, b, m)| m == n && (0..3).all(|k| a[k] - 1e-3 <= mid[k] && mid[k] <= b[k] + 1e-3));
            assert!(inside, "{chunk:?}: {lo:?}..{hi:?} {n:?}");
        }
    }

    #[test]
    fn edits_redraw_every_chunk_they_change() {
        let mut v = Voxels::new();
        v.fill_block(
            Vec3::new(64.0, 30.0, 64.0),
            [Vec3::new(1.0, 0.0, 0.0), Vec3::new(0.0, 1.0, 0.0), Vec3::new(0.0, 0.0, 1.0)],
            Vec3::new(128.0, 60.0, 128.0),
            Some(Material::Grass),
        );
        v.fill_ball(Vec3::new(100.0, 60.0, 30.0), 14.0, Some(Material::Water));
        let all = |v: &Voxels| -> HashMap<(i32, i32, i32), HashMap<Material, Faces>> {
            let mut chunks: HashSet<_> = v.chunks().collect();
            for c in v.chunks() {
                for d in NEIGHBOURS {
                    chunks.insert((c.0 + d.0, c.1 + d.1, c.2 + d.2));
                }
            }
            chunks.into_iter().map(|c| (c, chunk_drawing(v, c))).collect()
        };
        let mut before = all(&v);
        // Holes and lumps at chunk corners, edges and middles, and a cell of water.
        let places = [
            (64.0, 62.0, 64.0),
            (63.0, 58.0, 2.0),
            (30.0, 33.0, 30.0),
            (128.0, 64.0, 128.0),
            (0.0, 0.0, 0.0),
        ];
        for (i, (x, y, z)) in places.into_iter().enumerate() {
            let drawn: Vec<_> = v.chunks().map(|c| (c, v.chunk_fingerprint(c))).collect();
            if i % 2 == 0 {
                v.fill_ball(Vec3::new(x, y, z), 5.0, None);
            } else {
                v.fill_ball(Vec3::new(x, y, z), 5.0, Some(Material::Rock));
            }
            v.set_water(20, 15, 20, 0.5);
            let (redraw, _) = to_redraw(&v, drawn.into_iter());
            let redraw: HashSet<_> = redraw.into_iter().map(|(c, _)| c).collect();
            let after = all(&v);
            for (c, faces) in &after {
                if before.get(c).unwrap_or(&HashMap::new()) != faces {
                    assert!(redraw.contains(c), "edit {i} changed {c:?}, which wasn't redrawn");
                }
            }
            before = after;
        }
    }

    #[test]
    fn water_keeps_flowing_when_its_speed_changes() {
        let slow = water_tag(10.0, 0.0, 0.0);
        let at = water_flowed(slow, 30.0);
        let fast = water_tag(25.0, at, 30.0);
        assert!((water_flowed(fast, 30.0) - at).abs() < 0.002);
        assert!(water_flowed(fast, 31.0) > water_flowed(slow, 31.0));
        let before = water_flowed(fast, 3599.0);
        let wrapped = water_tag(25.0, before, 0.0);
        assert!((water_flowed(wrapped, 0.0) - before).abs() < 0.002);
    }

    #[test]
    fn chunks_drawn_together_match_one_by_one() {
        let mut v = Voxels::new();
        v.fill_ball(Vec3::new(80.0, 40.0, 80.0), 72.0, Some(Material::Grass));
        v.fill_ball(Vec3::new(160.0, 20.0, 20.0), 36.0, Some(Material::Water));
        let chunks: Vec<_> = v.chunks().collect();
        assert!(chunks.len() >= 8);
        let together = draw_chunks(&v, &chunks);
        for (chunk, faces) in together {
            assert_eq!(faces, chunk_drawing(&v, chunk));
        }
    }

    #[test]
    fn chunks_drawn_from_a_copy_match_the_whole() {
        let mut v = Voxels::new();
        v.fill_ball(Vec3::new(80.0, 40.0, 80.0), 72.0, Some(Material::Grass));
        v.fill_ball(Vec3::new(60.0, 70.0, 60.0), 30.0, Some(Material::Water));
        let some: Vec<_> = v.chunks().step_by(3).collect();
        let copy = v.copy_around(&some);
        for c in &some {
            assert_eq!(copy.chunk_fingerprint(*c), v.chunk_fingerprint(*c));
            assert_eq!(chunk_drawing(&copy, *c), chunk_drawing(&v, *c), "{c:?}");
        }
    }

    #[test]
    fn rough_levels_drawn_from_a_copy_match_the_whole() {
        let v = super::speed::hills();
        let groups: HashSet<_> = [(1, 1), (3, 2)].into_iter().collect();
        let (list, near) = chunks_of_groups(&v, &groups);
        let copy = v.copy_around(&near);
        assert_eq!(draw_groups(&copy, &list), draw_groups(&v, &list));
    }

    #[test]
    fn only_faces_onto_air_are_drawn() {
        let mut v = Voxels::new();
        let axes = [Vec3::new(1.0, 0.0, 0.0), Vec3::new(0.0, 1.0, 0.0), Vec3::new(0.0, 0.0, 1.0)];
        // A 2 x 1 x 1 bar: 10 outside faces, the two touching ones hidden.
        v.fill_block(Vec3::new(4.0, 2.0, 2.0), axes, Vec3::new(8.0, 4.0, 4.0), Some(Material::Rock));
        let faces = chunk_faces(&v, (0, 0, 0));
        let rock = &faces[&Material::Rock];
        assert_eq!(rock.positions.len(), 10 * 4);
        assert_eq!(rock.indices.len(), 10 * 6);
        // Each face winds counter-clockwise seen from outside.
        for quad in rock.indices.chunks(6) {
            let p = |i: u32| bevy::math::Vec3::from_array(rock.positions[i as usize]);
            let n = bevy::math::Vec3::from_array(rock.normals[quad[0] as usize]);
            let (a, b, c) = (p(quad[0]), p(quad[1]), p(quad[2]));
            assert!((b - a).cross(c - a).dot(n) > 0.0);
        }
    }

    #[test]
    fn smooth_ground_is_closed_round_and_faces_out() {
        let mut v = Voxels::new();
        v.fill_ball(Vec3::new(32.0, 32.0, 32.0), 20.0, Some(Material::Rock));
        let faces = smooth_faces(&v, (0, 0, 0));
        let rock = &faces[&Material::Rock];
        assert!(!rock.indices.is_empty());
        let centre = bevy::math::Vec3::new(32.0, 32.0, 32.0);
        let mut far: f32 = 0.0;
        let mut near = f32::MAX;
        for tri in rock.indices.chunks(3) {
            let p = |i: u32| bevy::math::Vec3::from_array(rock.positions[i as usize]);
            let (a, b, c) = (p(tri[0]), p(tri[1]), p(tri[2]));
            let mid = (a + b + c) / 3.0;
            // Every face looks away from the middle...
            assert!((b - a).cross(c - a).dot(mid - centre) > 0.0, "{a} {b} {c}");
            far = far.max(mid.distance(centre));
            near = near.min(mid.distance(centre));
        }
        // ...and the ball comes out round, not cubed.
        assert!(far - near < 4.8, "{near}..{far}");
        for n in &rock.normals {
            assert!((bevy::math::Vec3::from_array(*n).length() - 1.0).abs() < 1e-3);
        }
    }

    #[test]
    fn smooth_ground_has_no_gap_between_chunks() {
        let mut v = Voxels::new();
        let axes = [Vec3::new(1.0, 0.0, 0.0), Vec3::new(0.0, 1.0, 0.0), Vec3::new(0.0, 0.0, 1.0)];
        v.fill_block(Vec3::new(64.0, 8.0, 32.0), axes, Vec3::new(80.0, 16.0, 40.0), Some(Material::Grass));
        // Every edge of the surface is shared by exactly two faces, across
        // both chunks together.
        let mut edges: HashMap<([i32; 3], [i32; 3]), i32> = HashMap::new();
        let key = |p: [f32; 3]| p.map(|v| (v * 1000.0).round() as i32);
        for chunk in [(0, 0, 0), (1, 0, 0), (-1, 0, 0), (0, -1, 0), (1, -1, 0), (0, 0, -1), (1, 0, -1)] {
            let Some(grass) = smooth_faces(&v, chunk).remove(&Material::Grass) else { continue };
            for tri in grass.indices.chunks(3) {
                for i in 0..3 {
                    let (a, b) = (
                        key(grass.positions[tri[i] as usize]),
                        key(grass.positions[tri[(i + 1) % 3] as usize]),
                    );
                    let e = if a < b { (a, b) } else { (b, a) };
                    *edges.entry(e).or_default() += 1;
                }
            }
        }
        assert!(!edges.is_empty());
        assert!(edges.values().all(|n| *n == 2), "{:?}", edges.values().filter(|n| **n != 2).count());
    }

    /// Flat ground 24 cells deep (grass on top of rock), across two groups.
    fn flat() -> Voxels {
        let mut v = Voxels::new();
        let mut cells = Vec::new();
        for x in 0..128 {
            for z in 0..32 {
                for y in 0..24 {
                    cells.push(((x, y, z), Some(if y >= 22 { Material::Grass } else { Material::Rock })));
                }
            }
        }
        v.set_cells(cells);
        v
    }

    fn triangles(faces: &HashMap<Material, Faces>) -> usize {
        faces.values().map(|f| f.indices.len() / 3).sum()
    }

    #[test]
    fn far_ground_keeps_its_height_and_colour() {
        let v = flat();
        let chunks: Vec<_> = v.chunks().filter(|c| group_of(*c) == (0, 0)).collect();
        let top = |faces: &Faces| {
            faces
                .positions
                .iter()
                .zip(&faces.normals)
                .filter(|(_, n)| n[1] > 0.9)
                .map(|(p, _)| p[1])
                .fold(f32::MIN, f32::max)
        };
        let near = smooth_faces(&v, (1, 1, 1));
        let near_top = top(&near[&Material::Grass]);
        for (level, faces) in group_drawing(&v, (0, 0), &chunks) {
            let grass = faces.get(&Material::Grass).unwrap_or_else(|| panic!("level {level} lost its grass"));
            assert!((top(grass) - near_top).abs() <= 1.0, "level {level}: {} vs {near_top}", top(grass));
        }
    }

    #[test]
    fn far_ground_has_far_fewer_faces() {
        let v = super::speed::hills();
        let chunks: Vec<_> = v.chunks().filter(|c| group_of(*c) == (1, 1)).collect();
        let near: usize = chunks.iter().map(|c| triangles(&smooth_faces(&v, *c))).sum();
        let levels = group_drawing(&v, (1, 1), &chunks);
        let (one, two) = (triangles(&levels[0].1), triangles(&levels[1].1));
        // A quarter of the faces each, give or take the skirts.
        assert!(one * 5 < near * 2, "{near} -> {one}");
        assert!(two * 5 < one * 2, "{one} -> {two}");
    }

    #[test]
    fn skirts_hang_only_along_a_groups_sides() {
        let v = flat();
        let chunks: Vec<_> = v.chunks().filter(|c| group_of(*c) == (0, 0)).collect();
        let levels = group_drawing(&v, (0, 0), &chunks);
        let grass = &levels[1].1[&Material::Grass];
        let surface = 24.0 * CELL;
        let hanging: Vec<_> =
            grass.positions.iter().filter(|p| p[1] < surface - skirt_depth(2) / 2.0).collect();
        assert!(!hanging.is_empty());
        // (Within a rough cell of the side, give or take an edge's length.)
        let side = |v: f32| v.abs() < 32.0 || (v - GROUP_STUDS).abs() < 32.0;
        assert!(hanging.iter().all(|p| side(p[0]) || side(p[2])), "{hanging:?}");
        // A chunk in the middle of its group gets none.
        let middle = chunk_drawing(&v, (1, 1, 1));
        let below = |f: &Faces| f.positions.iter().filter(|p| p[1] < surface - 8.0).count();
        assert_eq!(below(&middle[&Material::Grass]), below(&smooth_faces(&v, (1, 1, 1))[&Material::Grass]));
    }

    #[test]
    fn levels_of_detail_hand_over_without_a_gap() {
        let at = (300.0, 700.0);
        assert_eq!(level_range(0, at).end_margin, level_range(1, at).start_margin);
        assert_eq!(level_range(1, at).end_margin, level_range(2, at).start_margin);
        assert_eq!(level_range(0, at).start_margin.start, 0.0);
        assert!(level_range(2, at).end_margin.end > 1.0e6);
    }

    #[test]
    fn faces_between_chunks_are_hidden() {
        let mut v = Voxels::new();
        let axes = [Vec3::new(1.0, 0.0, 0.0), Vec3::new(0.0, 1.0, 0.0), Vec3::new(0.0, 0.0, 1.0)];
        v.fill_block(Vec3::new(64.0, 2.0, 2.0), axes, Vec3::new(8.0, 4.0, 4.0), Some(Material::Grass));
        assert_eq!(v.chunks().count(), 2);
        let left = chunk_faces(&v, (0, 0, 0));
        assert_eq!(left[&Material::Grass].positions.len(), 5 * 4);
    }
}

#[cfg(test)]
mod speed {
    use super::*;
    use playlibre_instance::Vec3;

    /// Rolling hills 512 by 512 cells, grass over rock, with a lake.
    pub(super) fn hills() -> Voxels {
        let mut v = Voxels::new();
        let mut cells = Vec::new();
        for x in 0..512 {
            for z in 0..512 {
                let h = (12.0 + 8.0 * ((x as f32) * 0.05).sin() + 6.0 * ((z as f32) * 0.07).cos()) as i32;
                for y in 0..h {
                    cells.push(((x, y, z), Some(if y + 2 >= h { Material::Grass } else { Material::Rock })));
                }
                for y in h..10 {
                    cells.push(((x, y, z), Some(Material::Water)));
                }
            }
        }
        v.set_cells(cells);
        v.fill_ball(Vec3::new(400.0, 80.0, 400.0), 48.0, Some(Material::Sand));
        v
    }

    #[test]
    fn meshed_in_a_worker_matches() {
        let v = hills();
        let mut chunks: Vec<_> = v.chunks().take(40).map(|c| (c, v.chunk_fingerprint(c))).collect();
        chunks.push(((99, 99, 99), 0));
        let wanted: Vec<_> = chunks.iter().filter(|(_, f)| *f != 0).map(|(c, _)| *c).collect();
        let groups: HashSet<_> = [(0, 0), (2, 1), (40, 40)].into_iter().collect();
        let (groups, mut near) = chunks_of_groups(&v, &groups);
        near.extend(&wanted);
        let job = Job { generation: 3, voxels: v.copy_around(&near), chunks: chunks.clone(), groups };
        let worked = decode_done(&work(&encode_job(&job)), 3).unwrap();
        let direct = mesh_job(job);
        assert_eq!(worked.chunks.len(), direct.chunks.len());
        assert_eq!(worked.groups.len(), 3);
        let rough = |d: &Done| {
            let mut out: Vec<String> = d
                .groups
                .iter()
                .flat_map(|(g, meshes)| {
                    meshes.iter().map(move |(l, m, mesh)| {
                        format!(
                            "{g:?} {l} {m:?} {:?} {:?}",
                            mesh.attribute(Mesh::ATTRIBUTE_POSITION),
                            mesh.indices()
                        )
                    })
                })
                .collect();
            out.sort();
            out
        };
        assert_eq!(rough(&worked), rough(&direct));
        assert!(!rough(&direct).is_empty());
        let shown = |d: &Done| {
            let mut out: Vec<String> = d
                .chunks
                .iter()
                .map(|(c, f, meshes, water)| {
                    let mut m: Vec<String> = meshes
                        .iter()
                        .map(|(m, mesh)| {
                            format!(
                                "{m:?} {:?} {:?}",
                                mesh.attribute(Mesh::ATTRIBUTE_POSITION),
                                mesh.indices()
                            )
                        })
                        .collect();
                    m.sort();
                    format!("{c:?} {f} {m:?} {water:?}")
                })
                .collect();
            out.sort();
            out
        };
        assert_eq!(shown(&worked), shown(&direct));
    }

    /// `cargo test --release -p playlibre-engine terrain_meshing_speed -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn terrain_meshing_speed() {
        let v = hills();
        let chunks: Vec<_> = v.chunks().collect();
        let mut best = f64::MAX;
        for _ in 0..3 {
            let began = web_time::Instant::now();
            let mut quads = 0;
            for c in &chunks {
                quads += smooth_faces(&v, *c).values().map(|f| f.indices.len() / 6).sum::<usize>();
                quads += water_faces(&v, *c).map_or(0, |f| f.indices.len() / 6);
            }
            best = best.min(began.elapsed().as_secs_f64() * 1000.0);
            println!("{} chunks, {quads} quads", chunks.len());
        }
        println!("one by one: {best:.1} ms");
        let mut best = f64::MAX;
        for _ in 0..3 {
            let began = web_time::Instant::now();
            let drawn = draw_chunks(&v, &chunks);
            best = best.min(began.elapsed().as_secs_f64() * 1000.0);
            assert_eq!(drawn.len(), chunks.len());
        }
        println!("on every core: {best:.1} ms");
        let drawn = draw_chunks(&v, &chunks);
        let count = |water: bool| {
            drawn
                .iter()
                .flat_map(|(_, f)| f.iter())
                .filter(|(m, _)| (**m == Material::Water) == water)
                .fold((0, 0), |(p, t), (_, f)| (p + f.positions.len(), t + f.indices.len() / 3))
        };
        let (ground, water) = (count(false), count(true));
        println!(
            "ground: {} points, {} triangles; water: {} points, {} triangles",
            ground.0, ground.1, water.0, water.1
        );
        let all: HashSet<_> = chunks.iter().map(|c| group_of(*c)).collect();
        let (groups, _) = chunks_of_groups(&v, &all);
        let began = web_time::Instant::now();
        let drawn = draw_groups(&v, &groups);
        println!("rough levels on every core: {:.1} ms", began.elapsed().as_secs_f64() * 1000.0);
        let mut per_level = [0usize; LEVELS as usize];
        for (_, levels) in &drawn {
            for (level, faces) in levels {
                per_level[*level as usize - 1] += faces.values().map(|f| f.indices.len() / 3).sum::<usize>();
            }
        }
        println!(
            "triangles: near {}, level 1 {}, level 2 {}",
            ground.1 + water.1,
            per_level[0],
            per_level[1]
        );
    }
    /// `cargo test --release -p playlibre-engine terrain_edit_speed -- --ignored --nocapture`:
    /// digging a trench through the hills, one hole at a time. For each
    /// hole: the time the game's own frame spends choosing chunks and
    /// copying their cells (the part that holds up a frame), then the time
    /// the meshing thread spends on them.
    #[test]
    #[ignore]
    fn terrain_edit_speed() {
        let mut v = hills();
        let mut drawn: HashMap<(i32, i32, i32), u64> =
            v.chunks().map(|c| (c, v.chunk_fingerprint(c))).collect();
        let (mut frame, mut thread) = (Vec::new(), Vec::new());
        let mut chunks = 0;
        let edits = 60;
        for i in 0..edits {
            let x = 160.0 + i as f32 * 6.0;
            let z = 700.0 + (i as f32 * 0.3).sin() * 40.0;
            v.fill_ball(Vec3::new(x, 40.0, z), 8.0, None);
            let began = web_time::Instant::now();
            let (redraw, _) = to_redraw(&v, drawn.iter().map(|(c, f)| (*c, *f)));
            let wanted: Vec<_> = redraw.iter().filter(|(_, f)| *f != 0).map(|(c, _)| *c).collect();
            let job =
                Job { generation: 0, voxels: v.copy_around(&wanted), chunks: redraw, groups: Vec::new() };
            frame.push(began.elapsed().as_secs_f64() * 1000.0);
            let began = web_time::Instant::now();
            let done = mesh_job(job);
            thread.push(began.elapsed().as_secs_f64() * 1000.0);
            chunks += done.chunks.len();
            for (c, f, _, _) in done.chunks {
                if f == 0 {
                    drawn.remove(&c);
                } else {
                    drawn.insert(c, f);
                }
            }
        }
        let show = |name: &str, t: &mut Vec<f64>| {
            t.sort_by(f64::total_cmp);
            let mean = t.iter().sum::<f64>() / t.len() as f64;
            println!(
                "{name}: mean {mean:.2} ms, median {:.2} ms, worst {:.2} ms",
                t[t.len() / 2],
                t[t.len() - 1]
            );
        };
        show("frame per edit", &mut frame);
        show("meshing per edit", &mut thread);
        println!("{:.1} chunks per edit", chunks as f64 / edits as f64);
        for c in v.chunks() {
            assert_eq!(drawn.get(&c), Some(&v.chunk_fingerprint(c)), "{c:?}");
        }
    }
}
