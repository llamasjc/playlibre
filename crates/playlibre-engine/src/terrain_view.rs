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
}

impl Field {
    fn new(voxels: &Voxels, chunk: (i32, i32, i32)) -> Self {
        let origin = (chunk.0 * CHUNK - PAD, chunk.1 * CHUNK - PAD, chunk.2 * CHUNK - PAD);
        let n = (SPAN * SPAN * SPAN) as usize;
        let mut solid = voxels.cube(origin, SPAN);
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
        Field { origin, solid, density }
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
            (c.0 as f32 + 0.5 + local[0]) * CELL,
            (c.1 as f32 + 0.5 + local[1]) * CELL,
            (c.2 as f32 + 0.5 + local[2]) * CELL,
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
    let field = Field::new(voxels, chunk);
    let mut out: HashMap<Material, Faces> = HashMap::new();
    // Each box's surface point, worked out the first time a face needs it.
    let mut points: Vec<Option<Point>> = vec![None; (SPAN * SPAN * SPAN) as usize];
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
                    let quad = boxes.map(|c| {
                        let l = (c.0 - field.origin.0, c.1 - field.origin.1, c.2 - field.origin.2);
                        *points[Field::at(l.0, l.1, l.2)].get_or_insert_with(|| field.vertex(c))
                    });
                    let faces = out.entry(material).or_default();
                    let base = faces.positions.len() as u32;
                    for (pos, normal) in quad {
                        faces.positions.push(pos);
                        faces.normals.push(normal);
                        faces.uvs.push(terrain_uv(pos, normal));
                    }
                    // Wind it to face out of the ground.
                    let p = |i: usize| bevy::math::Vec3::from_array(quad[i].0);
                    let facing = (p(1) - p(0)).cross(p(2) - p(0))[axis] * outward;
                    if facing >= 0.0 {
                        faces.indices.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
                    } else {
                        faces.indices.extend([base, base + 2, base + 1, base, base + 3, base + 2]);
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
/// [`chunk_faces`] gives for water, read a chunk at a time.
fn water_faces(voxels: &Voxels, chunk: (i32, i32, i32)) -> Option<Faces> {
    let side = CHUNK + 2;
    let origin = (chunk.0 * CHUNK - 1, chunk.1 * CHUNK - 1, chunk.2 * CHUNK - 1);
    let cube = voxels.cube(origin, side);
    let at = |x: i32, y: i32, z: i32| cube[((y * side + z) * side + x) as usize];
    let mut faces = Faces::default();
    for y in 1..=CHUNK {
        for z in 1..=CHUNK {
            for x in 1..=CHUNK {
                if at(x, y, z) != Some(Material::Water) {
                    continue;
                }
                let world = (origin.0 + x, origin.1 + y, origin.2 + z);
                let level = voxels.water_level(world.0, world.1, world.2);
                for (normal, corners) in &SIDES {
                    if at(x + normal[0], y + normal[1], z + normal[2]).is_some() {
                        continue;
                    }
                    let base = faces.positions.len() as u32;
                    for c in corners {
                        let p = [
                            (world.0 as f32 + c[0]) * CELL,
                            (world.1 as f32 + c[1] * level) * CELL,
                            (world.2 as f32 + c[2]) * CELL,
                        ];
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
                }
            }
        }
    }
    (!faces.indices.is_empty()).then_some(faces)
}

/// A chunk and what's drawn for it.
type ChunkDrawing = ((i32, i32, i32), HashMap<Material, Faces>);

/// Everything drawn for one chunk, by material: smooth ground and water.
pub(crate) fn chunk_drawing(voxels: &Voxels, chunk: (i32, i32, i32)) -> HashMap<Material, Faces> {
    let mut faces = smooth_faces(voxels, chunk);
    if let Some(water) = water_faces(voxels, chunk) {
        faces.insert(Material::Water, water);
    }
    faces
}

/// [`chunk_drawing`] for many chunks, shared out over the processor's
/// cores: a big map has thousands of chunks, and making them one after
/// another held up the first frame for over a second.
pub(crate) fn draw_chunks(voxels: &Voxels, chunks: &[(i32, i32, i32)]) -> Vec<ChunkDrawing> {
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get()).min(16);
    if cores <= 1 || chunks.len() < 4 {
        return chunks.iter().map(|c| (*c, chunk_drawing(voxels, *c))).collect();
    }
    let share = chunks.len().div_ceil(cores);
    std::thread::scope(|scope| {
        let workers: Vec<_> = chunks
            .chunks(share)
            .map(|part| {
                scope.spawn(move || part.iter().map(|c| (*c, chunk_drawing(voxels, *c))).collect::<Vec<_>>())
            })
            .collect();
        workers.into_iter().flat_map(|w| w.join().unwrap_or_default()).collect()
    })
}

/// A chunk's mesh, packed small and kept only on the graphics side (it's
/// made again from the cells when they change).
fn mesh_of(faces: Faces) -> Mesh {
    let mut mesh = Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::RENDER_WORLD)
        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, faces.positions)
        .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, faces.normals)
        .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, faces.uvs)
        .with_inserted_indices(Indices::U32(faces.indices));
    crate::view::pack_mesh(&mut mesh);
    mesh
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
    materials: HashMap<Material, Handle<StandardMaterial>>,
    /// How far water's ripples have drifted (in texture repeats, 0 to 5).
    flowed: f32,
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
) {
    let Some(textures) = textures else { return };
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
    // Water flows: its ripples drift along at the terrain's WaterWaveSpeed.
    if let Some(handle) = drawn.materials.get(&Material::Water).cloned()
        && let Some(t) = terrain
    {
        let extra = |name: &str| match tree.get_extra(t, name) {
            Ok(Some(playlibre_instance::PropertyValue::Number(n))) if n.is_finite() => Some(n as f32),
            _ => None,
        };
        let speed = extra("WaterWaveSpeed").unwrap_or(WATER_WAVE_SPEED).clamp(0.0, 100.0);
        drawn.flowed = (drawn.flowed + time.delta_secs().min(0.1) * speed * WATER_FLOW).rem_euclid(5.0);
        if speed > 0.0
            && let Some(mut mat) = materials.get_mut(&handle)
        {
            // (After five repeats both ways are whole, so the wrap doesn't show.)
            let along = Vec2::new(0.8, 0.6) * drawn.flowed;
            mat.uv_transform = bevy::math::Affine2::from_translation(along);
        }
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
                    let uv = mat.uv_transform;
                    *mat = material_for(&look(*m), &textures);
                    mat.uv_transform = uv;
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
    if terrain == drawn.terrain && drawn.version == Some(version) {
        return;
    }
    drawn.terrain = terrain;
    drawn.version = Some(version);
    let empty = Voxels::default();
    let voxels = terrain.and_then(|t| tree.voxels(t).ok()).unwrap_or(&empty);
    let chunks = to_redraw(voxels, drawn.chunks.iter().map(|(c, (f, _))| (*c, *f)));
    if chunks.is_empty() {
        return;
    }
    let wanted: Vec<_> = chunks.iter().filter(|(_, f)| *f != 0).map(|(c, _)| *c).collect();
    let mut job = Job { generation: drawn.generation, voxels: voxels.copy_around(&wanted), chunks };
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

/// The chunks to mesh again, with their fingerprints (0: gone), given
/// what's drawn now.
fn to_redraw(
    voxels: &Voxels,
    drawn: impl Iterator<Item = ((i32, i32, i32), u64)>,
) -> Vec<((i32, i32, i32), u64)> {
    let drawn: HashMap<(i32, i32, i32), u64> = drawn.collect();
    // A chunk is redrawn when it or a neighbour changed (its edge faces depend on them).
    let now: HashMap<(i32, i32, i32), u64> =
        voxels.chunks().map(|c| (c, voxels.chunk_fingerprint(c))).collect();
    let changed: HashSet<(i32, i32, i32)> = now
        .iter()
        .filter(|(c, f)| drawn.get(c).copied() != Some(**f))
        .map(|(c, _)| *c)
        .chain(drawn.keys().filter(|c| !now.contains_key(c)).copied())
        .collect();
    let mut redraw = HashSet::new();
    for c in &changed {
        for d in [(0, 0, 0), (1, 0, 0), (-1, 0, 0), (0, 1, 0), (0, -1, 0), (0, 0, 1), (0, 0, -1)] {
            redraw.insert((c.0 + d.0, c.1 + d.1, c.2 + d.2));
        }
    }
    redraw
        .into_iter()
        .filter_map(|c| match now.get(&c) {
            Some(f) => Some((c, *f)),
            None => drawn.contains_key(&c).then_some((c, 0)),
        })
        .collect()
}

struct Job {
    generation: u64,
    voxels: Voxels,
    /// Chunks to mesh and their fingerprints (0: gone).
    chunks: Vec<((i32, i32, i32), u64)>,
}

type Meshed = ((i32, i32, i32), u64, Vec<(Material, Mesh)>);

struct Done {
    generation: u64,
    chunks: Vec<Meshed>,
}

fn mesh_job(job: Job) -> Done {
    let wanted: Vec<_> = job.chunks.iter().filter(|(_, f)| *f != 0).map(|(c, _)| *c).collect();
    let mut faces: HashMap<_, _> = draw_chunks(&job.voxels, &wanted).into_iter().collect();
    let chunks = job
        .chunks
        .into_iter()
        .map(|(c, f)| {
            let meshes =
                faces.remove(&c).unwrap_or_default().into_iter().map(|(m, f)| (m, mesh_of(f))).collect();
            (c, f, meshes)
        })
        .collect();
    Done { generation: job.generation, chunks }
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
            w.floats(f.positions.as_flattened());
            w.floats(f.normals.as_flattened());
            w.floats(f.uvs.as_flattened());
            w.u32s(&f.indices);
        }
    }
    w.0
}

fn decode_done(bytes: &[u8], generation: u64) -> Option<Done> {
    let mut r = crate::offload::Reader(bytes);
    let n = r.u32()?;
    let mut chunks = Vec::new();
    for _ in 0..n {
        let c = r.at()?;
        let f = r.u64()?;
        let mut meshes = Vec::new();
        for _ in 0..r.u32()? {
            let m = *TERRAIN_MATERIALS.get(usize::from(r.u8()?))?;
            let faces =
                Faces { positions: r.floats()?, normals: r.floats()?, uvs: r.floats()?, indices: r.u32s()? };
            meshes.push((m, mesh_of(faces)));
        }
        chunks.push((c, f, meshes));
    }
    Some(Done { generation, chunks })
}

fn clear_chunks(drawn: &mut TerrainDrawn, commands: &mut Commands, ready: &crate::ready::MeshesReady) {
    for (_, (_, entities)) in drawn.chunks.drain() {
        for e in entities {
            commands.entity(e).despawn();
        }
    }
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
    for (chunk, fingerprint, chunk_meshes) in done.chunks {
        if let Some((_, entities)) = drawn.chunks.remove(&chunk) {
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
        }
        if fingerprint == 0 {
            continue;
        }
        let mut entities = Vec::new();
        for (material, mesh) in chunk_meshes {
            let handle = drawn
                .materials
                .entry(material)
                .or_insert_with(|| materials.add(material_for(&look(material), textures)))
                .clone();
            let mesh = meshes.add(mesh);
            let id = mesh.id();
            ready.ask(id);
            let e = commands
                .spawn((Mesh3d(mesh), MeshMaterial3d(handle), Transform::IDENTITY, Visibility::Hidden))
                .id();
            swap.new.push(e);
            swap.waiting.push((e, id));
            entities.push(e);
        }
        drawn.chunks.insert(chunk, (fingerprint, entities));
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
        for chunk in v.chunks().collect::<Vec<_>>() {
            assert_eq!(water_faces(&v, chunk), chunk_faces(&v, chunk).remove(&Material::Water), "{chunk:?}");
        }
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
        let job = Job { generation: 3, voxels: v.copy_around(&wanted), chunks: chunks.clone() };
        let worked = decode_done(&work(&encode_job(&job)), 3).unwrap();
        let direct = mesh_job(job);
        assert_eq!(worked.chunks.len(), direct.chunks.len());
        let shown = |d: &Done| {
            let mut out: Vec<String> = d
                .chunks
                .iter()
                .map(|(c, f, meshes)| {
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
                    format!("{c:?} {f} {m:?}")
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
            let redraw = to_redraw(&v, drawn.iter().map(|(c, f)| (*c, *f)));
            let wanted: Vec<_> = redraw.iter().filter(|(_, f)| *f != 0).map(|(c, _)| *c).collect();
            let job = Job { generation: 0, voxels: v.copy_around(&wanted), chunks: redraw };
            frame.push(began.elapsed().as_secs_f64() * 1000.0);
            let began = web_time::Instant::now();
            let done = mesh_job(job);
            thread.push(began.elapsed().as_secs_f64() * 1000.0);
            chunks += done.chunks.len();
            for (c, f, _) in done.chunks {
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
            println!("{name}: mean {mean:.2} ms, median {:.2} ms, worst {:.2} ms", t[t.len() / 2], t[t.len() - 1]);
        };
        show("frame per edit", &mut frame);
        show("meshing per edit", &mut thread);
        println!("{:.1} chunks per edit", chunks as f64 / edits as f64);
        for c in v.chunks() {
            assert_eq!(drawn.get(&c), Some(&v.chunk_fingerprint(c)), "{c:?}");
        }
    }
}
