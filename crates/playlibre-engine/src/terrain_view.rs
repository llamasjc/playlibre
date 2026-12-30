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

impl Faces {
    fn add(&mut self, faces: Faces) {
        let base = self.positions.len() as u32;
        self.positions.extend(faces.positions);
        self.normals.extend(faces.normals);
        self.uvs.extend(faces.uvs);
        self.indices.extend(faces.indices.into_iter().map(|i| i + base));
    }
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
const STEPS: [usize; 3] = [1, (SPAN * SPAN) as usize, SPAN as usize];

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
    fn new(voxels: &Voxels, chunk: (i32, i32, i32), level: u32) -> Option<Self> {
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
        let first = solid[Self::at(PAD, PAD, PAD)].is_some();
        let edge = PAD as usize..(PAD + CHUNK + 1) as usize;
        let same = edge.clone().all(|y| {
            edge.clone().all(|z| {
                let row = Self::at(0, y as i32, z as i32);
                solid[row + edge.start..row + edge.end].iter().all(|m| m.is_some() == first)
            })
        });
        if same {
            return None;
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
        Some(Field { origin, solid, density, cell: CELL * scale as f32 })
    }

    fn at(x: i32, y: i32, z: i32) -> usize {
        ((y * SPAN + z) * SPAN + x) as usize
    }

    /// The surface's point in the box between the middles of cell `c` and
    /// its seven neighbours above, and the surface's outward direction there.
    fn vertex(&self, c: [i32; 3], at: usize) -> Point {
        let corner = |i: usize| at + (i & 1) * STEPS[0] + ((i >> 1) & 1) * STEPS[1] + (i >> 2) * STEPS[2];
        let d: [f32; 8] = std::array::from_fn(|i| self.density[corner(i)]);
        let full: [bool; 8] = std::array::from_fn(|i| self.solid[corner(i)].is_some());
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
            (c[0] as f32 + 0.5 + local[0]) * self.cell,
            (c[1] as f32 + 0.5 + local[1]) * self.cell,
            (c[2] as f32 + 0.5 + local[2]) * self.cell,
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
    let fine: Vec<Option<Material>> = fine.into_iter().map(|m| m.filter(|m| *m != Material::Water)).collect();
    let at = |x: i32, y: i32, z: i32| ((y * fine_side + z) * fine_side + x) as usize;
    let half = (scale * scale * scale / 2).max(1);
    let (s, n) = (scale as usize, side as usize);
    let mut ground = vec![0u16; n * n * n];
    for fy in 0..fine_side {
        for fz in 0..fine_side {
            let row = &fine[at(0, fy, fz)..at(0, fy, fz) + fine_side as usize];
            let out = ((fy / scale) as usize * n + (fz / scale) as usize) * n;
            for (x, cells) in row.chunks_exact(s).enumerate() {
                ground[out + x] += cells.iter().filter(|m| m.is_some()).count() as u16;
            }
        }
    }
    let mut out = vec![None; n * n * n];
    let mut tally: Vec<(Material, i32)> = Vec::with_capacity(8);
    for y in 0..side {
        for z in 0..side {
            for x in 0..side {
                let i = ((y * side + z) * side + x) as usize;
                if i32::from(ground[i]) < half {
                    continue;
                }
                // The material on top: looked for from the rough cell above
                // down, since ground too thin to fill the one above (grass
                // over rock, say) still colours this one's top.
                tally.clear();
                let reach = (2 * scale).min(fine_side - y * scale);
                for dy in (0..reach).rev() {
                    for dz in 0..scale {
                        let from = at(x * scale, y * scale + dy, z * scale + dz);
                        for m in fine[from..from + s].iter().flatten() {
                            match tally.iter_mut().find(|t| t.0 == *m) {
                                Some(t) => t.1 += 1,
                                None => tally.push((*m, 1)),
                            }
                        }
                    }
                    if !tally.is_empty() {
                        break;
                    }
                }
                out[i] = tally.iter().max_by_key(|t| t.1).map(|t| t.0);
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
    smooth_faces_at(voxels, chunk, 0, false)
}

/// [`smooth_faces`] at a level of detail (see [`Field::new`]): `chunk`
/// counts that level's chunks. With `join`, flat ground gets fewer, bigger
/// faces (see [`Sheet`]).
fn smooth_faces_at(
    voxels: &Voxels,
    chunk: (i32, i32, i32),
    level: u32,
    join: bool,
) -> HashMap<Material, Faces> {
    let mut out: HashMap<Material, Faces> = HashMap::new();
    let Some(field) = Field::new(voxels, chunk, level) else { return out };
    // Each box's surface point, worked out the first time a face needs it.
    let mut points: Vec<Point> = Vec::new();
    let mut known = vec![u32::MAX; (SPAN * SPAN * SPAN) as usize];
    // For each material drawn, where each box's point is in its faces.
    let mut shared: Vec<(Material, Vec<u32>)> = Vec::new();
    let mut sheets: Vec<Sheet> = Vec::new();
    let mut needed = vec![false; known.len()];
    for y in 0..CHUNK {
        for z in 0..CHUNK {
            for x in 0..CHUNK {
                let a = Field::at(x + PAD, y + PAD, z + PAD);
                for (axis, step) in STEPS.into_iter().enumerate() {
                    let (ma, mb) = (field.solid[a], field.solid[a + step]);
                    // Ground on one side only. A pair is drawn by the chunk
                    // holding its lower cell.
                    let (material, outward) = match (ma, mb) {
                        (Some(m), None) => (m, 1.0),
                        (None, Some(m)) => (m, -1.0),
                        _ => continue,
                    };
                    // The four boxes round the edge between a and b.
                    let (u, v) = ((axis + 1) % 3, (axis + 2) % 3);
                    let sides = [(0, 0), (1, 0), (1, 1), (0, 1)];
                    let at = sides.map(|(du, dv)| a - du * STEPS[u] - dv * STEPS[v]);
                    let quad: [Point; 4] = std::array::from_fn(|k| {
                        if known[at[k]] == u32::MAX {
                            known[at[k]] = points.len() as u32;
                            let o = field.origin;
                            let mut c = [o.0 + PAD + x, o.1 + PAD + y, o.2 + PAD + z];
                            c[u] -= sides[k].0 as i32;
                            c[v] -= sides[k].1 as i32;
                            points.push(field.vertex(c, at[k]));
                        }
                        points[known[at[k]] as usize]
                    });
                    let up = quad.iter().map(|(_, n)| n[1]).sum::<f32>() / 4.0;
                    let material = side_material(material, up);
                    let slot = match shared.iter().position(|(m, _)| *m == material) {
                        Some(slot) => slot,
                        None => {
                            shared.push((material, vec![u32::MAX; known.len()]));
                            shared.len() - 1
                        }
                    };
                    if join {
                        if let Some(height) = flat_height(&quad, axis, outward, field.cell) {
                            let c = [x, y, z];
                            let key = (slot, axis, outward > 0.0, c[axis]);
                            let sheet = match sheets.iter().rposition(|s| s.key == key) {
                                Some(i) => &mut sheets[i],
                                None => {
                                    sheets.push(Sheet { key, heights: [None; SHEET] });
                                    sheets.last_mut().unwrap()
                                }
                            };
                            sheet.heights[(c[v] * CHUNK + c[u]) as usize] = Some(height);
                            continue;
                        }
                        for i in at {
                            needed[i] = true;
                        }
                    }
                    let faces = out.entry(material).or_default();
                    let index = at.map(|i| put_in(faces, &mut shared[slot].1[i], points[known[i] as usize]));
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
    let joined: Vec<(Sheet, Vec<Rect>)> = sheets
        .into_iter()
        .map(|mut sheet| {
            let rects = sheet.rects();
            for r in &rects {
                for (a, b) in [(0, 0), (r.wide, 0), (0, r.tall), (r.wide, r.tall)] {
                    needed[sheet.at(r.a + a, r.b + b)] = true;
                }
            }
            (sheet, rects)
        })
        .collect();
    for (sheet, rects) in joined {
        let (material, index) = &mut shared[sheet.key.0];
        let faces = out.entry(*material).or_default();
        for r in rects {
            for mut corners in
                r.triangles(|a, b| a == 0 || b == 0 || a == CHUNK || b == CHUNK || needed[sheet.at(a, b)])
            {
                if !sheet.key.2 {
                    corners.swap(1, 2);
                }
                for (a, b) in corners {
                    let i = sheet.at(a, b);
                    let at = put_in(faces, &mut index[i], points[known[i] as usize]);
                    faces.indices.push(at);
                }
            }
        }
    }
    out
}

/// How far up a face may lean before grass on it shows as bare earth.
const STEEP: f32 = 0.6;

/// What a face of `material` is drawn in, `up` being how far it faces up:
/// grass on cliffs, overhangs and walls shows its earth.
fn side_material(material: Material, up: f32) -> Material {
    match material {
        Material::Grass | Material::LeafyGrass if up < STEEP => Material::Ground,
        _ => material,
    }
}

/// Where a point is in `faces`, put in the first time (a box's point is
/// shared by every face of its material round it, up to twelve).
fn put_in(faces: &mut Faces, index: &mut u32, (pos, normal): Point) -> u32 {
    if *index == u32::MAX {
        *index = faces.positions.len() as u32;
        faces.positions.push(pos);
        faces.normals.push(normal);
        faces.uvs.push(terrain_uv(pos, normal));
    }
    *index
}

/// How high along `axis` a face is, if it is flat, faces straight along the
/// axis and has its corners above the middles of its cells' edges.
fn flat_height(quad: &[Point; 4], axis: usize, outward: f32, cell: f32) -> Option<f32> {
    let height = quad[0].0[axis];
    let on_grid = |v: f32| (v / cell - (v / cell).round()).abs() < 1e-4;
    quad.iter()
        .all(|(p, n)| {
            n[axis] * outward > 0.99999
                && (p[axis] - height).abs() < 1e-3
                && on_grid(p[(axis + 1) % 3])
                && on_grid(p[(axis + 2) % 3])
        })
        .then_some(height)
}

const SHEET: usize = (CHUNK * CHUNK) as usize;

/// The flat faces of one slice of a chunk, facing one way in one material.
/// They are joined into rectangles that keep every point along their sides
/// another face has a corner at, and every point along the chunk's sides, so
/// no gaps open between them.
struct Sheet {
    /// The material's place, the axis it faces along, whether it faces up
    /// it, and the slice.
    key: (usize, usize, bool, i32),
    heights: [Option<f32>; SHEET],
}

struct Rect {
    a: i32,
    b: i32,
    wide: i32,
    tall: i32,
}

impl Sheet {
    /// The box whose point is `a`, `b` corners along the sheet.
    fn at(&self, a: i32, b: i32) -> usize {
        let (_, axis, _, slice) = self.key;
        (slice + PAD) as usize * STEPS[axis]
            + (a + PAD - 1) as usize * STEPS[(axis + 1) % 3]
            + (b + PAD - 1) as usize * STEPS[(axis + 2) % 3]
    }

    fn rects(&mut self) -> Vec<Rect> {
        let mut out = Vec::new();
        for b in 0..CHUNK {
            for a in 0..CHUNK {
                let Some(height) = self.heights[(b * CHUNK + a) as usize] else { continue };
                let level = |a: i32, b: i32| {
                    self.heights[(b * CHUNK + a) as usize].is_some_and(|h| (h - height).abs() < 1e-3)
                };
                let mut wide = 1;
                while a + wide < CHUNK && level(a + wide, b) {
                    wide += 1;
                }
                let mut tall = 1;
                while b + tall < CHUNK && (a..a + wide).all(|a| level(a, b + tall)) {
                    tall += 1;
                }
                for row in b..b + tall {
                    self.heights[(row * CHUNK + a) as usize..(row * CHUNK + a + wide) as usize].fill(None);
                }
                out.push(Rect { a, b, wide, tall });
            }
        }
        out
    }
}

impl Rect {
    /// Triangles that fill it, with a corner at each point along its sides
    /// that `needed` asks for.
    fn triangles(&self, needed: impl Fn(i32, i32) -> bool) -> Vec<[(i32, i32); 3]> {
        let (a0, b0, a1, b1) = (self.a, self.b, self.a + self.wide, self.b + self.tall);
        let keep = |p: &(i32, i32)| needed(p.0, p.1);
        if self.wide > 1 && self.tall > 1 {
            let ring: Vec<(i32, i32)> = (a0..a1)
                .map(|a| (a, b0))
                .chain((b0..b1).map(|b| (a1, b)))
                .chain((a0 + 1..=a1).rev().map(|a| (a, b1)))
                .chain((b0 + 1..=b1).rev().map(|b| (a0, b)))
                .filter(keep)
                .collect();
            if ring.len() > 4 {
                let middle = ((a0 + a1) / 2, (b0 + b1) / 2);
                return (0..ring.len()).map(|i| [middle, ring[i], ring[(i + 1) % ring.len()]]).collect();
            }
            return vec![[ring[0], ring[1], ring[2]], [ring[0], ring[2], ring[3]]];
        }
        // One cell across: from side to side along it.
        let (right, left): (Vec<_>, Vec<_>) = if self.tall == 1 {
            (
                (a0..=a1).map(|a| (a, b0)).filter(keep).collect(),
                (a0..=a1).map(|a| (a, b1)).filter(keep).collect(),
            )
        } else {
            (
                (b0..=b1).map(|b| (a1, b)).filter(keep).collect(),
                (b0..=b1).map(|b| (a0, b)).filter(keep).collect(),
            )
        };
        let along = |p: (i32, i32)| p.0 + p.1;
        let start = (along(right[0]), along(left[0]));
        let (mut i, mut j) = (0, 0);
        let mut out = Vec::with_capacity(right.len() + left.len());
        while i + 1 < right.len() || j + 1 < left.len() {
            let ahead = i + 1 < right.len()
                && (j + 1 == left.len() || along(right[i + 1]) - start.0 <= along(left[j + 1]) - start.1);
            if ahead {
                out.push([right[i], right[i + 1], left[j]]);
                i += 1;
            } else {
                out.push([right[i], left[j + 1], left[j]]);
                j += 1;
            }
        }
        out
    }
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
    let lo = (group.0 as f32 * GROUP_STUDS, group.1 as f32 * GROUP_STUDS);
    let hi = (lo.0 + GROUP_STUDS, lo.1 + GROUP_STUDS);
    let hangs = |a: u32, b: u32| {
        let (pa, pb) = (faces.positions[a as usize], faces.positions[b as usize]);
        let mid = [(pa[0] + pb[0]) / 2.0, (pa[2] + pb[2]) / 2.0];
        let side = (mid[0] - lo.0).abs() < reach
            || (mid[0] - hi.0).abs() < reach
            || (mid[1] - lo.1).abs() < reach
            || (mid[1] - hi.1).abs() < reach;
        let d = [pb[0] - pa[0], pb[1] - pa[1], pb[2] - pa[2]];
        side && d[1].abs() <= (d[0] * d[0] + d[2] * d[2]).sqrt()
    };
    let mut edges: bevy::platform::collections::HashMap<Edge, (u32, u32, u32)> = Default::default();
    for tri in faces.indices.chunks(3) {
        for i in 0..3 {
            let (a, b) = (tri[i], tri[(i + 1) % 3]);
            if !hangs(a, b) {
                continue;
            }
            let (ka, kb) = (key(faces.positions[a as usize]), key(faces.positions[b as usize]));
            let e = if ka < kb { (ka, kb) } else { (kb, ka) };
            edges.entry(e).or_insert((a, b, 0)).2 += 1;
        }
    }
    let mut open: Vec<(Edge, u32, u32)> =
        edges.into_iter().filter(|(_, (_, _, n))| *n == 1).map(|(e, (a, b, _))| (e, a, b)).collect();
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
    let mut faces = smooth_faces_at(voxels, chunk, 0, true);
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
                for (material, faces) in smooth_faces_at(voxels, c, level, true) {
                    out.entry(material).or_default().add(faces);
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
pub(crate) struct TerrainLevel(u32, (i32, i32));

/// How far from the camera a level of detail is drawn: up close the
/// terrain's own cells, from `near` studs level 1, from `far` level 2.
/// Each change fades over a tenth of its distance. Until a group's own
/// cells are `grounded`, level 1 is drawn up close too.
fn level_range(
    level: u32,
    (near, far): (f32, f32),
    grounded: bool,
) -> bevy::camera::visibility::VisibilityRange {
    let fade = |d: f32| d..d * 1.1;
    let (start, end) = match level {
        0 => (0.0..0.0, fade(near)),
        1 if !grounded => (0.0..0.0, fade(far)),
        1 => (fade(near), fade(far)),
        _ => (fade(far), 1.0e7..1.0e7),
    };
    bevy::camera::visibility::VisibilityRange { start_margin: start, end_margin: end, use_aabb: false }
}

const KEEP: f32 = 48.0;
const LOOK_AGAIN: f32 = 16.0;

fn levels_wanted(group: (i32, i32), eyes: &[Vec3], ranges: (f32, f32), grounded: bool) -> u8 {
    if eyes.is_empty() {
        return u8::MAX;
    }
    let middle = group_middle(group);
    let mut wanted = 0;
    for eye in eyes {
        let d = middle.distance(*eye);
        for level in 0..=LEVELS {
            let range = level_range(level, ranges, grounded);
            if d >= range.start_margin.start - KEEP && d <= range.end_margin.end + KEEP {
                wanted |= 1 << level;
            }
        }
    }
    wanted
}

/// Studs past where a group's own cells stop being drawn that they are
/// meshed from, and how much further they are kept.
const MESH_AHEAD: f32 = GROUP_STUDS / 2.0;
const MESH_KEEP: f32 = GROUP_STUDS;

/// Whether a group's own cells are meshed, `slack` studs past where they are drawn.
fn wants_ground(group: (i32, i32), eyes: &[Vec3], ranges: (f32, f32), slack: f32) -> bool {
    let reach = level_range(0, ranges, true).end_margin.end + slack;
    eyes.is_empty() || eyes.iter().any(|e| group_middle(group).distance(*e) <= reach)
}

/// A chunk's mesh, packed small and kept only on the graphics side (it's
/// made again from the cells when they change). Its points are given from
/// `middle`.
fn mesh_of(mut faces: Faces, middle: Vec3) -> Mesh {
    let colors: Vec<[f32; 4]> = faces.positions.iter().map(|p| shade(*p)).collect();
    if middle != Vec3::ZERO {
        for p in &mut faces.positions {
            *p = (Vec3::from_array(*p) - middle).to_array();
        }
    }
    let mut mesh = Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::RENDER_WORLD)
        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, faces.positions)
        .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, faces.normals)
        .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, faces.uvs)
        .with_inserted_attribute(Mesh::ATTRIBUTE_COLOR, colors)
        .with_inserted_indices(Indices::U32(faces.indices));
    crate::view::pack_mesh(&mut mesh);
    mesh
}

/// A slow, gentle change of brightness across the ground, so a material's
/// texture doesn't read as the same tile over and over.
fn shade(p: [f32; 3]) -> [f32; 4] {
    let hash = |x: i32, y: i32, z: i32| {
        let mut n = (x as u32).wrapping_mul(374_761_393)
            ^ (y as u32).wrapping_mul(2_246_822_519)
            ^ (z as u32).wrapping_mul(668_265_263);
        n = (n ^ (n >> 13)).wrapping_mul(1_274_126_177);
        (n ^ (n >> 16)) as f32 / u32::MAX as f32
    };
    let noise = |scale: f32| {
        let q = [p[0] / scale, p[1] / scale, p[2] / scale];
        let f = q.map(f32::floor);
        let t = std::array::from_fn::<f32, 3, _>(|i| {
            let t = q[i] - f[i];
            t * t * (3.0 - 2.0 * t)
        });
        let (x, y, z) = (f[0] as i32, f[1] as i32, f[2] as i32);
        let lerp = |a: f32, b: f32, t: f32| a + (b - a) * t;
        let row = |dy: i32, dz: i32| lerp(hash(x, y + dy, z + dz), hash(x + 1, y + dy, z + dz), t[0]);
        let near = lerp(row(0, 0), row(0, 1), t[2]);
        let far = lerp(row(1, 0), row(1, 1), t[2]);
        lerp(near, far, t[1])
    };
    let v = 0.9 + 0.1 * noise(56.0) + 0.05 * noise(15.0);
    [v, v, v, 1.0]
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

/// What to redraw after the terrain changed, given the fingerprint drawn
/// now for each chunk and the chunks that may have changed since:
/// every chunk whose fingerprint changed and the 26 round it (smooth
/// ground is rounded off over the cells round it, so an edit by a chunk's
/// corner changes the chunk across that corner too), and the groups near
/// enough for their rough levels to change.
fn to_redraw(
    voxels: &Voxels,
    drawn: impl Fn((i32, i32, i32)) -> Option<u64>,
    maybe: impl IntoIterator<Item = (i32, i32, i32)>,
) -> Redraw {
    let now = |c| Some(voxels.chunk_fingerprint(c)).filter(|f| *f != 0);
    let maybe: HashSet<(i32, i32, i32)> = maybe.into_iter().collect();
    let changed = maybe.into_iter().filter(|c| match now(*c) {
        Some(f) => drawn(*c) != Some(f),
        None => drawn(*c).is_some_and(|f| f != EMPTY),
    });
    let mut redraw = HashSet::new();
    let mut groups = HashSet::new();
    for c in changed {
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
        .filter_map(|c| match now(c) {
            Some(f) => Some((c, f)),
            None if NEIGHBOURS.iter().any(|d| now((c.0 + d.0, c.1 + d.1, c.2 + d.2)).is_some()) => {
                Some((c, EMPTY))
            }
            None => drawn(c).map(|_| (c, 0)),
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
    version: Option<(u64, u64)>,
    /// Goes up when the drawn chunks are thrown away, so meshes made before are too.
    generation: u64,
    mesher: Option<Mesher>,
    /// The terrain's revision when its material colours were last applied.
    revision: u64,
    /// Each drawn chunk's fingerprint and its pieces.
    chunks: HashMap<(i32, i32, i32), (u64, Vec<Piece>)>,
    /// Each group's pieces at the rougher levels of detail.
    groups: HashMap<(i32, i32), Vec<Piece>>,
    /// The levels each group has entities for, by bit, and its chunks.
    near: HashMap<(i32, i32), (u8, Chunks)>,
    eyes: Vec<Vec3>,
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
    /// Groups near enough for their own cells to be meshed (far ones have
    /// only their water and rough levels), those whose are drawn, and those
    /// being meshed.
    close: HashSet<(i32, i32)>,
    grounded: HashSet<(i32, i32)>,
    coming: Vec<(i32, i32)>,
    relook: bool,
}

struct Piece {
    level: u32,
    material: Material,
    mesh: Handle<Mesh>,
    entity: Option<Entity>,
}

struct TerrainSwap {
    old: Vec<Entity>,
    new: Vec<Entity>,
    waiting: Vec<(Entity, AssetId<Mesh>)>,
    grounded: Vec<(i32, i32)>,
    at: u32,
}

/// Frames redrawn chunks wait for their meshes at most.
const SWAP_FRAMES: u32 = 30;

/// How fast water's ripples drift by default (the terrain's WaterWaveSpeed).
const WATER_WAVE_SPEED: f32 = 10.0;
/// Texture repeats a second the ripples drift, for each unit of WaterWaveSpeed.
const WATER_FLOW: f32 = 0.004;
/// A mesh tag's mark for water (see `surface.wesl`).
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
    mut hills: ResMut<crate::hills::Hills>,
    cameras: Query<(&GlobalTransform, &Camera, &Projection), With<crate::view::CameraRig>>,
) {
    let Some(textures) = textures else { return };
    let (near, far) = quality.as_ref().map_or((512.0, 1024.0), |q| q.terrain_detail());
    let scale = cameras.iter().next().map_or(1.0, |(_, camera, lens)| {
        let scale = crate::view::detail_scale(camera, lens, quality.as_deref());
        ((scale * 8.0).round() / 8.0).clamp(0.5, 4.0)
    });
    let ranges = (near / scale, far / scale);
    hills.drawn = ranges;
    let mut eyes = cameras.iter().map(|(c, ..)| c.translation());
    let still = drawn.eyes.iter().all(|old| eyes.next().is_some_and(|e| e.distance(*old) <= LOOK_AGAIN))
        && eyes.next().is_none();
    let look_again = !still || ranges != drawn.ranges;
    if !still {
        drawn.eyes = cameras.iter().map(|(c, ..)| c.translation()).collect();
    }
    if ranges != drawn.ranges {
        drawn.ranges = ranges;
        for (level, mut range) in &mut levels {
            *range = level_range(level.0, ranges, drawn.grounded.contains(&level.1));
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
            for g in swap.grounded {
                if drawn.close.contains(&g) && drawn.grounded.insert(g) {
                    look_group(&mut drawn, g, true, &mut commands, &ready);
                }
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
    if look_again {
        drawn.relook = true;
        look_near(&mut drawn, &mut commands, &ready);
    }
    let version = terrain.and_then(|t| tree.voxels(t).ok()).map_or((0, 0), |v| v.mark());
    let settled = drawn.swap.is_none()
        && drawn.stale.is_empty()
        && terrain == drawn.terrain
        && drawn.version == Some(version)
        && drawn.mesher.as_ref().is_none_or(|m| !m.busy);
    hills.follow(terrain.and_then(|t| tree.voxels(t).ok()), settled);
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
        let TerrainDrawn { close, coming, .. } = &mut *drawn;
        for g in coming.drain(..) {
            close.remove(&g);
        }
        drawn.relook = true;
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
    if !edited && !drawn.relook && !drawn.stale.values().any(due) {
        return;
    }
    drawn.terrain = terrain;
    let before = drawn.version.replace(version);
    let empty = Voxels::default();
    let voxels = terrain.and_then(|t| tree.voxels(t).ok()).unwrap_or(&empty);
    let (mut chunks, mut regroup) = if edited {
        let was = |c| drawn.chunks.get(&c).map(|(f, _)| *f);
        match before.and_then(|mark| voxels.changed_since(mark)) {
            Some(changed) => to_redraw(voxels, was, changed),
            None => to_redraw(voxels, was, voxels.chunks().chain(drawn.chunks.keys().copied())),
        }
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
    let mut seen: HashSet<(i32, i32)> = chunks.iter().map(|(c, _)| group_of(*c)).collect();
    if std::mem::take(&mut drawn.relook) {
        seen.extend(drawn.near.keys().copied());
        let far: Vec<_> = drawn
            .close
            .iter()
            .copied()
            .filter(|g| !wants_ground(*g, &drawn.eyes, drawn.ranges, MESH_AHEAD + MESH_KEEP))
            .collect();
        for g in far {
            drop_ground(&mut drawn, g, &mut commands, &ready);
        }
    }
    let mut newly: Vec<_> = seen
        .into_iter()
        .filter(|g| !drawn.close.contains(g) && wants_ground(*g, &drawn.eyes, drawn.ranges, MESH_AHEAD))
        .collect();
    if !newly.is_empty() {
        newly.sort_unstable();
        let fresh: HashSet<_> = newly.iter().copied().collect();
        let around = |c: (i32, i32, i32)| {
            (-1..=1).any(|dx| (-1..=1).any(|dz| fresh.contains(&group_of((c.0 + dx, 0, c.2 + dz)))))
        };
        let (more, _) = to_redraw(voxels, |_| None, voxels.chunks().filter(|c| around(*c)));
        let mut all: HashMap<_, _> = chunks.into_iter().collect();
        all.extend(more.into_iter().filter(|(c, _)| fresh.contains(&group_of(*c))));
        chunks = all.into_iter().collect();
        chunks.sort_unstable();
        drawn.close.extend(newly.iter().copied());
        drawn.coming.extend(newly);
    }
    if chunks.is_empty() && groups.is_empty() {
        return;
    }
    let mut water_only: Vec<_> =
        chunks.iter().map(|(c, _)| group_of(*c)).filter(|g| !drawn.close.contains(g)).collect();
    water_only.sort_unstable();
    water_only.dedup();
    let mut wanted: Vec<_> = chunks.iter().filter(|(_, f)| *f != 0).map(|(c, _)| *c).collect();
    wanted.extend(near);
    let mut job =
        Job { generation: drawn.generation, voxels: voxels.copy_around(&wanted), chunks, groups, water_only };
    if drawn.mesher.is_none() {
        drawn.mesher = Mesher::start();
    }
    if let Some(mesher) = &mut drawn.mesher {
        match mesher.send(job) {
            Ok(()) => return,
            Err(failed) => {
                drawn.mesher = None;
                job = *failed;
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
    /// Groups whose chunks are meshed for their water only.
    water_only: Vec<(i32, i32)>,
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

/// What's drawn for each of `chunks`: only water in the groups `water_only`.
fn draw_job(
    voxels: &Voxels,
    chunks: &[((i32, i32, i32), u64)],
    water_only: &[(i32, i32)],
) -> HashMap<(i32, i32, i32), HashMap<Material, Faces>> {
    let (wet, ground): (Vec<_>, Vec<_>) = chunks
        .iter()
        .filter(|(_, f)| *f != 0)
        .map(|(c, _)| *c)
        .partition(|c| water_only.contains(&group_of(*c)));
    let mut out: HashMap<_, _> = draw_chunks(voxels, &ground).into_iter().collect();
    out.extend(on_every_core(&wet, |c| {
        (*c, water_faces(voxels, *c).map(|w| HashMap::from([(Material::Water, w)])).unwrap_or_default())
    }));
    out
}

fn mesh_job(job: Job) -> Done {
    let mut faces = draw_job(&job.voxels, &job.chunks, &job.water_only);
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

    fn send(&mut self, job: Job) -> Result<(), Box<Job>> {
        match &mut self.way {
            Way::Thread(jobs, _) => jobs.send(job).map_err(|e| Box::new(e.0))?,
            Way::Worker(generation) => {
                let Some(worker) = crate::offload::worker() else { return Err(Box::new(job)) };
                *generation = job.generation;
                if !worker.send(crate::offload::TERRAIN, encode_job(&job)) {
                    return Err(Box::new(job));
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
    w.u32(job.water_only.len() as u32);
    for g in &job.water_only {
        w.at((g.0, 0, g.1));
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
    let n = r.u32().unwrap_or(0);
    let water_only: Vec<_> = (0..n).map_while(|_| r.at().map(|(x, _, z)| (x, z))).collect();
    let mut cells = Vec::new();
    while let (Some(c), Some(b)) = (r.at(), r.bytes()) {
        cells.push((c, b));
    }
    let voxels = Voxels::from_raw(cells);
    let mut faces = draw_job(&voxels, &chunks, &water_only);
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
    let chunks = drawn.chunks.drain().flat_map(|(_, (_, pieces))| pieces);
    for e in chunks.chain(drawn.groups.drain().flat_map(|(_, pieces)| pieces)).filter_map(|p| p.entity) {
        commands.entity(e).despawn();
    }
    for (_, (_, e)) in drawn.water.drain() {
        if let Some(e) = e {
            commands.entity(e).despawn();
        }
    }
    drawn.near.clear();
    drawn.stale.clear();
    drawn.close.clear();
    drawn.grounded.clear();
    drawn.coming.clear();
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

impl TerrainSwap {
    fn retire(&mut self, e: Entity, commands: &mut Commands, ready: &crate::ready::MeshesReady) {
        let Some(at) = self.new.iter().position(|n| *n == e) else {
            self.old.push(e);
            return;
        };
        self.new.swap_remove(at);
        if let Some(at) = self.waiting.iter().position(|(n, _)| *n == e) {
            ready.forget(self.waiting.swap_remove(at).1);
        }
        commands.entity(e).despawn();
    }
}

fn spawn_piece(
    piece: &Piece,
    group: (i32, i32),
    seen: Visibility,
    ranges: (f32, f32),
    grounded: bool,
    materials: &HashMap<Material, Handle<StandardMaterial>>,
    commands: &mut Commands,
) -> Option<Entity> {
    let mut e = commands.spawn((
        Mesh3d(piece.mesh.clone()),
        MeshMaterial3d(materials.get(&piece.material)?.clone()),
        Transform::from_translation(group_middle(group)),
        seen,
        TerrainLevel(piece.level, group),
        level_range(piece.level, ranges, grounded),
    ));
    if piece.level > 0 {
        e.insert(bevy::light::NotShadowCaster);
    }
    Some(e.id())
}

fn look_near(drawn: &mut TerrainDrawn, commands: &mut Commands, ready: &crate::ready::MeshesReady) {
    let groups: Vec<_> = drawn.near.keys().copied().collect();
    for g in groups {
        look_group(drawn, g, false, commands, ready);
    }
}

/// Shows the levels of detail of `group` wanted now; `regrounded` when
/// whether its own cells are drawn has changed.
fn look_group(
    drawn: &mut TerrainDrawn,
    group: (i32, i32),
    regrounded: bool,
    commands: &mut Commands,
    ready: &crate::ready::MeshesReady,
) {
    let TerrainDrawn { chunks, groups, near, eyes, ranges, materials, swap, grounded, .. } = drawn;
    let Some((had, members)) = near.get_mut(&group) else { return };
    let on_ground = grounded.contains(&group);
    let wanted = levels_wanted(group, eyes, *ranges, on_ground);
    if wanted == *had && !regrounded {
        return;
    }
    *had = wanted;
    for piece in groups.get_mut(&group).into_iter().flatten() {
        if regrounded && let Some(e) = piece.entity {
            commands.entity(e).insert(level_range(piece.level, *ranges, on_ground));
        }
        show_piece(piece, group, wanted, *ranges, on_ground, materials, swap, commands, ready);
    }
    for c in members.iter() {
        for piece in chunks.get_mut(c).into_iter().flat_map(|(_, pieces)| pieces) {
            show_piece(piece, group, wanted, *ranges, on_ground, materials, swap, commands, ready);
        }
    }
}

/// Lets go of the meshes of a far group's own cells, keeping its water.
fn drop_ground(
    drawn: &mut TerrainDrawn,
    group: (i32, i32),
    commands: &mut Commands,
    ready: &crate::ready::MeshesReady,
) {
    drawn.close.remove(&group);
    drawn.grounded.remove(&group);
    let TerrainDrawn { chunks, near, swap, .. } = &mut *drawn;
    if let Some(swap) = swap {
        swap.grounded.retain(|g| *g != group);
    }
    for c in near.get(&group).into_iter().flat_map(|(_, members)| members) {
        for piece in chunks.get_mut(c).into_iter().flat_map(|(_, pieces)| pieces.drain(..)) {
            if let Some(e) = piece.entity {
                match swap {
                    Some(swap) => swap.retire(e, commands, ready),
                    None => commands.entity(e).despawn(),
                }
            }
        }
    }
    look_group(drawn, group, true, commands, ready);
}

#[allow(clippy::too_many_arguments)]
fn show_piece(
    piece: &mut Piece,
    group: (i32, i32),
    wanted: u8,
    ranges: (f32, f32),
    grounded: bool,
    materials: &HashMap<Material, Handle<StandardMaterial>>,
    swap: &mut Option<TerrainSwap>,
    commands: &mut Commands,
    ready: &crate::ready::MeshesReady,
) {
    if wanted & (1 << piece.level) != 0 {
        if piece.entity.is_none() {
            piece.entity =
                spawn_piece(piece, group, Visibility::Inherited, ranges, grounded, materials, commands);
        }
    } else if let Some(e) = piece.entity.take() {
        match swap {
            Some(swap) => swap.retire(e, commands, ready),
            None => commands.entity(e).despawn(),
        }
    }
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
    let TerrainDrawn {
        chunks,
        groups,
        near,
        eyes,
        ranges,
        water,
        flow,
        materials: known,
        swap,
        frame,
        grounded,
        coming,
        ..
    } = drawn;
    let swap = swap.get_or_insert_with(|| TerrainSwap {
        old: Vec::new(),
        new: Vec::new(),
        waiting: Vec::new(),
        grounded: Vec::new(),
        at: *frame + SWAP_FRAMES,
    });
    swap.grounded.append(coming);
    let mut place =
        |group: (i32, i32), wanted: u8, list: Vec<(u32, Material, Mesh)>, swap: &mut TerrainSwap| {
            let mut pieces = Vec::with_capacity(list.len());
            for (level, material, mesh) in list {
                known
                    .entry(material)
                    .or_insert_with(|| materials.add(ground_material(&look(material), textures)));
                let mut piece = Piece { level, material, mesh: meshes.add(mesh), entity: None };
                if wanted & (1 << level) != 0
                    && let Some(e) = spawn_piece(
                        &piece,
                        group,
                        Visibility::Hidden,
                        *ranges,
                        grounded.contains(&group),
                        known,
                        commands,
                    )
                {
                    let id = piece.mesh.id();
                    ready.ask(id);
                    swap.new.push(e);
                    swap.waiting.push((e, id));
                    piece.entity = Some(e);
                }
                pieces.push(piece);
            }
            pieces
        };
    let mut gone = Vec::new();
    let mut flooded = HashSet::new();
    for (chunk, fingerprint, list, faces) in done.chunks {
        let group = group_of(chunk);
        let old = chunks.remove(&chunk);
        let (wanted, members) = near
            .entry(group)
            .or_insert_with(|| (levels_wanted(group, eyes, *ranges, grounded.contains(&group)), Vec::new()));
        match (old.is_some(), fingerprint != 0) {
            (false, true) => members.push(chunk),
            (true, false) => members.retain(|c| *c != chunk),
            _ => {}
        }
        match faces.filter(|_| fingerprint != 0) {
            Some(faces) => {
                water.entry(group).or_default().0.insert(chunk, faces);
                flooded.insert(group);
            }
            None => {
                if water.get_mut(&group).is_some_and(|w| w.0.remove(&chunk).is_some()) {
                    flooded.insert(group);
                }
            }
        }
        gone.extend(old.into_iter().flat_map(|(_, pieces)| pieces));
        if fingerprint != 0 {
            let list = list.into_iter().map(|(m, mesh)| (0, m, mesh)).collect();
            chunks.insert(chunk, (fingerprint, place(group, *wanted, list, swap)));
        }
    }
    for (group, list) in done.groups {
        gone.extend(groups.remove(&group).into_iter().flatten());
        let (wanted, _) = near
            .entry(group)
            .or_insert_with(|| (levels_wanted(group, eyes, *ranges, grounded.contains(&group)), Vec::new()));
        let pieces = place(group, *wanted, list, swap);
        if !pieces.is_empty() {
            groups.insert(group, pieces);
        }
    }
    let mut flooded: Vec<_> = flooded.into_iter().collect();
    flooded.sort_unstable();
    for group in flooded {
        let Some((faces, entity)) = water.get_mut(&group) else { continue };
        if let Some(e) = entity.take() {
            swap.retire(e, commands, ready);
        }
        if faces.is_empty() {
            water.remove(&group);
            continue;
        }
        let mut wet: Vec<_> = faces.keys().copied().collect();
        wet.sort_unstable();
        let mut all = Faces::default();
        for c in &wet {
            let f = &faces[c];
            all.positions.extend_from_slice(&f.positions);
            all.normals.extend_from_slice(&f.normals);
            all.uvs.extend_from_slice(&f.uvs);
        }
        for facing in [-1.0, 0.0, 1.0] {
            let mut base = 0;
            for c in &wet {
                let f = &faces[c];
                for quad in f.indices.chunks(6) {
                    if f.normals[quad[0] as usize][1] == facing {
                        all.indices.extend(quad.iter().map(|i| i + base));
                    }
                }
                base += f.positions.len() as u32;
            }
        }
        let handle = known
            .entry(Material::Water)
            .or_insert_with(|| materials.add(ground_material(&look(Material::Water), textures)))
            .clone();
        let mesh = meshes.add(mesh_of(all, Vec3::ZERO));
        let id = mesh.id();
        ready.ask(id);
        // It is see-through: the sun lights what's under it, and drawing it
        // into every shadow map cost as much again.
        let e = commands
            .spawn((
                Mesh3d(mesh),
                MeshMaterial3d(handle),
                Transform::default(),
                Visibility::Hidden,
                bevy::light::NotShadowCaster,
                TerrainWater,
                bevy::mesh::MeshTag::new(flow.0),
            ))
            .id();
        swap.new.push(e);
        swap.waiting.push((e, id));
        *entity = Some(e);
    }
    near.retain(|group, (_, members)| !members.is_empty() || groups.contains_key(group));
    for e in gone.into_iter().filter_map(|p| p.entity) {
        swap.retire(e, commands, ready);
    }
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
            let mark = v.mark();
            if i % 2 == 0 {
                v.fill_ball(Vec3::new(x, y, z), 5.0, None);
            } else {
                v.fill_ball(Vec3::new(x, y, z), 5.0, Some(Material::Rock));
            }
            v.set_water(20, 15, 20, 0.5);
            let was: HashMap<_, _> = drawn.iter().copied().collect();
            let every = v.chunks().chain(was.keys().copied());
            let (redraw, _) = to_redraw(&v, |c| was.get(&c).copied(), every);
            let (quick, _) = to_redraw(&v, |c| was.get(&c).copied(), v.changed_since(mark).unwrap());
            assert_eq!(
                redraw.iter().copied().collect::<HashSet<_>>(),
                quick.into_iter().collect::<HashSet<_>>()
            );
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
    fn joined_flat_ground_has_no_gaps() {
        let mut v = Voxels::new();
        let mut cells = Vec::new();
        for x in 0..60 {
            for z in 0..60 {
                for y in 0..14 {
                    cells.push((
                        (x, y, z),
                        Some(if x / 7 % 3 == 1 { Material::Sand } else { Material::Grass }),
                    ));
                }
            }
        }
        v.set_cells(cells);
        v.fill_ball(Vec3::new(100.0, 56.0, 90.0), 14.0, Some(Material::Rock));
        v.fill_ball(Vec3::new(30.0, 56.0, 150.0), 18.0, None);
        v.fill_ball(Vec3::new(128.0, 50.0, 128.0), 9.0, None);
        v.set_cells([((20, 14, 40), Some(Material::Snow)), ((44, 13, 12), None)]);
        let mut chunks: HashSet<_> = v.chunks().collect();
        for c in v.chunks() {
            chunks.extend(NEIGHBOURS.iter().map(|d| (c.0 + d.0, c.1 + d.1, c.2 + d.2)));
        }
        for level in 0..=LEVELS {
            let key = |p: [f32; 3]| p.map(|v| (v * 256.0).round() as i64);
            let measure = |join: bool| {
                let mut edges: HashMap<_, i32> = HashMap::new();
                let mut area: HashMap<Material, bevy::math::Vec3> = HashMap::new();
                let mut count = 0;
                let mut all: Vec<_> = chunks
                    .iter()
                    .map(|c| {
                        (c.0.div_euclid(1 << level), c.1.div_euclid(1 << level), c.2.div_euclid(1 << level))
                    })
                    .collect();
                all.sort_unstable();
                all.dedup();
                for c in all {
                    for (m, faces) in smooth_faces_at(&v, c, level, join) {
                        for tri in faces.indices.chunks(3) {
                            count += 1;
                            let p = [0, 1, 2].map(|i| faces.positions[tri[i] as usize]);
                            for i in 0..3 {
                                *edges.entry((key(p[i]), key(p[(i + 1) % 3]))).or_default() += 1;
                                *edges.entry((key(p[(i + 1) % 3]), key(p[i]))).or_default() -= 1;
                            }
                            let [a, b, c] = p.map(bevy::math::Vec3::from_array);
                            let across = (b - a).cross(c - a);
                            assert!(across.length() > 1e-3, "{p:?}");
                            *area.entry(m).or_default() += across.abs();
                        }
                    }
                }
                assert!(edges.values().all(|n| *n == 0), "level {level}, joined {join}");
                (count, area)
            };
            let ((many, was), (few, now)) = (measure(false), measure(true));
            assert!(few < many && (level > 0 || few * 5 < many * 3), "level {level}: {few} of {many}");
            for (m, a) in was {
                assert!((now[&m] - a).abs().max_element() < a.max_element() * 1e-3, "{m:?}");
            }
        }
    }

    #[test]
    fn grass_shows_earth_on_its_sides() {
        let mut v = Voxels::new();
        let axes = [Vec3::new(1.0, 0.0, 0.0), Vec3::new(0.0, 1.0, 0.0), Vec3::new(0.0, 0.0, 1.0)];
        v.fill_block(Vec3::new(32.0, 32.0, 32.0), axes, Vec3::new(40.0, 40.0, 40.0), Some(Material::Grass));
        let faces = smooth_faces(&v, (0, 0, 0));
        let ups = |m: Material| faces[&m].normals.iter().map(|n| n[1]).collect::<Vec<_>>();
        assert!(ups(Material::Grass).iter().all(|y| *y > 0.0));
        assert!(ups(Material::Ground).iter().any(|y| y.abs() > 0.99));
        assert!(ups(Material::Ground).iter().any(|y| y.abs() < 0.01));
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
            for faces in smooth_faces(&v, chunk).into_values() {
                for tri in faces.indices.chunks(3) {
                    for i in 0..3 {
                        let (a, b) = (
                            key(faces.positions[tri[i] as usize]),
                            key(faces.positions[tri[(i + 1) % 3] as usize]),
                        );
                        let e = if a < b { (a, b) } else { (b, a) };
                        *edges.entry(e).or_default() += 1;
                    }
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
        assert_eq!(level_range(0, at, true).end_margin, level_range(1, at, true).start_margin);
        assert_eq!(level_range(1, at, true).end_margin, level_range(2, at, true).start_margin);
        assert_eq!(level_range(0, at, true).start_margin.start, 0.0);
        assert_eq!(level_range(1, at, false).start_margin.start, 0.0);
        assert!(level_range(2, at, true).end_margin.end > 1.0e6);
    }

    #[test]
    fn pieces_are_ready_wherever_they_would_be_drawn() {
        let ranges = (300.0, 700.0);
        for step in 0..400 {
            let eye = bevy::math::Vec3::new(step as f32 * 9.0, 40.0, 0.0);
            let kept = eye + bevy::math::Vec3::X * LOOK_AGAIN;
            let wanted = levels_wanted((3, 0), &[kept], ranges, true);
            for level in 0..=LEVELS {
                if level_range(level, ranges, true).is_visible_at_all(group_middle((3, 0)).distance(eye)) {
                    assert!(wanted & (1 << level) != 0, "{step} {level}");
                }
            }
        }
        assert!(levels_wanted((3, 0), &[bevy::math::Vec3::new(5000.0, 0.0, 0.0)], ranges, true) & 0b11 == 0);
        assert_eq!(levels_wanted((3, 0), &[], ranges, true), u8::MAX);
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
pub(crate) mod speed {
    use super::*;
    use playlibre_instance::Vec3;

    /// Rolling hills 512 by 512 cells, grass over rock, with a lake.
    pub(crate) fn hills() -> Voxels {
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
        let job = Job {
            generation: 3,
            voxels: v.copy_around(&near),
            chunks: chunks.clone(),
            groups,
            water_only: vec![group_of(chunks[0].0)],
        };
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

    #[test]
    fn far_groups_mesh_only_their_water() {
        let v = hills();
        let chunks: Vec<_> = v.chunks().map(|c| (c, v.chunk_fingerprint(c))).collect();
        let far = group_of(chunks[0].0);
        let all = draw_job(&v, &chunks, &[]);
        let some = draw_job(&v, &chunks, &[far]);
        assert_eq!(all.len(), some.len());
        for (c, faces) in &some {
            if group_of(*c) == far {
                assert!(faces.keys().all(|m| *m == Material::Water));
                assert_eq!(faces.get(&Material::Water), all[c].get(&Material::Water));
            } else {
                assert_eq!(faces, &all[c]);
            }
        }
        assert!(all.iter().any(|(c, f)| group_of(*c) == far && f.keys().any(|m| *m != Material::Water)));
    }

    #[test]
    fn far_groups_are_meshed_ahead_and_let_go_later() {
        let ranges = (512.0, 1024.0);
        let edge = level_range(0, ranges, true).end_margin.end;
        let eye = |d: f32| [group_middle((0, 0)) + bevy::math::Vec3::new(d, 0.0, 0.0)];
        assert!(wants_ground((0, 0), &eye(edge + MESH_AHEAD - 1.0), ranges, MESH_AHEAD));
        assert!(!wants_ground((0, 0), &eye(edge + MESH_AHEAD + 1.0), ranges, MESH_AHEAD));
        assert!(wants_ground((0, 0), &eye(edge + MESH_AHEAD + 1.0), ranges, MESH_AHEAD + MESH_KEEP));
        assert!(wants_ground((0, 0), &[], ranges, 0.0));
        let ungrounded = levels_wanted((0, 0), &eye(0.0), ranges, false);
        assert!(ungrounded & 0b10 != 0);
        assert!(levels_wanted((0, 0), &eye(0.0), ranges, true) & 0b10 == 0);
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
            let mark = v.mark();
            v.fill_ball(Vec3::new(x, 40.0, z), 8.0, None);
            let began = web_time::Instant::now();
            let (redraw, _) = to_redraw(&v, |c| drawn.get(&c).copied(), v.changed_since(mark).unwrap());
            let wanted: Vec<_> = redraw.iter().filter(|(_, f)| *f != 0).map(|(c, _)| *c).collect();
            let job = Job {
                generation: 0,
                voxels: v.copy_around(&wanted),
                chunks: redraw,
                groups: Vec::new(),
                water_only: Vec::new(),
            };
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
