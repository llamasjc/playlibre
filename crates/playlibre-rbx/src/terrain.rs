//! Terrain from a place file: the `SmoothGrid` blob a terrain saves its
//! voxels in, turned into PlayLibre's terrain cells (one per voxel).
//!
//! The blob starts with a version byte (1) and the base-2 log of a chunk's
//! size (5, so chunks of 32 × 32 × 32 voxels, each voxel 4 studs across).
//! Then come chunks until the blob ends. Each starts with how far it is
//! from the one before in whole chunks (three big-endian `i32`s, stored
//! with their bytes interleaved), then its voxels, run-length encoded and
//! ordered by Y, then Z, then X. A voxel is a flag byte (material in the
//! low six bits; bit 6: an occupancy byte follows; bit 7: a count byte
//! follows, where a count of 0 means a water-occupancy byte follows
//! instead and any other count repeats the voxel that many more times).

use std::collections::HashMap;

use playlibre_instance::Material;

/// Studs along each side of one voxel in the file.
pub const VOXEL: i32 = 4;
const CHUNK_LOG2: u8 = 5;
const CHUNK: i32 = 1 << CHUNK_LOG2;
const CHUNK_VOXELS: i32 = CHUNK * CHUNK * CHUNK;

/// Past this many filled cells, the rest of the terrain is left out.
pub const MAX_CELLS: usize = 12_000_000;

/// The most voxels read from one terrain blob: few enough (a few hundred
/// MB) to hold.
const MAX_VOXELS: usize = 12_000_000;

/// The file's terrain materials, by their number in a voxel.
pub const MATERIALS: &[&str] = &[
    "Air",
    "Water",
    "Grass",
    "Slate",
    "Concrete",
    "Brick",
    "Sand",
    "WoodPlanks",
    "Rock",
    "Glacier",
    "Snow",
    "Sandstone",
    "Mud",
    "Basalt",
    "Ground",
    "CrackedLava",
    "Asphalt",
    "Cobblestone",
    "Ice",
    "LeafyGrass",
    "Salt",
    "Limestone",
    "Pavement",
];

/// The PlayLibre terrain material for a file's material number.
pub fn material(id: u8) -> Option<Material> {
    Some(match MATERIALS.get(id as usize).copied()? {
        "Air" => return None,
        "Water" => Material::Water,
        "Grass" => Material::Grass,
        "Slate" => Material::Slate,
        "Concrete" => Material::Concrete,
        "Brick" => Material::Brick,
        "Sand" => Material::Sand,
        "WoodPlanks" => Material::WoodPlanks,
        "Rock" => Material::Rock,
        "Glacier" => Material::Glacier,
        "Snow" => Material::Snow,
        "Sandstone" => Material::Sandstone,
        "Mud" => Material::Mud,
        "Basalt" => Material::Basalt,
        "Ground" => Material::Ground,
        "CrackedLava" => Material::CrackedLava,
        "Asphalt" => Material::Asphalt,
        "Cobblestone" => Material::Cobblestone,
        "Ice" => Material::Ice,
        "LeafyGrass" => Material::LeafyGrass,
        "Salt" => Material::Salt,
        "Limestone" => Material::Limestone,
        "Pavement" => Material::Pavement,
        _ => return None,
    })
}

/// A cell and what fills it.
pub type Cell = ((i32, i32, i32), Material);

/// One filled voxel.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Voxel {
    /// The material's number (see [`MATERIALS`]).
    pub material: u8,
    /// How full of the material it is, 0 to 1.
    pub solid: f32,
    /// How full of water the rest of it is, 0 to 1.
    pub water: f32,
}

/// Why a terrain blob couldn't be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GridError {
    /// Not version 1 with 32-voxel chunks.
    Header(u8, u8),
    /// The blob stopped partway through a chunk.
    Truncated,
    /// A material number past the known ones.
    Material(u8),
}

impl std::fmt::Display for GridError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GridError::Header(v, s) => write!(f, "unknown terrain format (version {v}, chunk size {s})"),
            GridError::Truncated => write!(f, "the terrain data stops partway through"),
            GridError::Material(m) => write!(f, "unknown terrain material {m}"),
        }
    }
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn byte(&mut self) -> Result<u8, GridError> {
        let b = *self.bytes.get(self.at).ok_or(GridError::Truncated)?;
        self.at += 1;
        Ok(b)
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], GridError> {
        let end = self.at.checked_add(n).filter(|e| *e <= self.bytes.len()).ok_or(GridError::Truncated)?;
        let out = &self.bytes[self.at..end];
        self.at = end;
        Ok(out)
    }

    fn string(&mut self) -> Result<&'a [u8], GridError> {
        let n = u32::from_le_bytes(self.take(4)?.try_into().map_err(|_| GridError::Truncated)?);
        self.take(n as usize)
    }

    fn done(&self) -> bool {
        self.at >= self.bytes.len()
    }
}

/// Every filled voxel in a `SmoothGrid` blob, by voxel position (each
/// voxel covers `VOXEL` studs from `position * VOXEL`).
pub fn decode(bytes: &[u8]) -> Result<HashMap<(i32, i32, i32), Voxel>, GridError> {
    let mut r = Reader { bytes, at: 0 };
    let (version, size) = (r.byte()?, r.byte()?);
    if version != 1 || size != CHUNK_LOG2 {
        return Err(GridError::Header(version, size));
    }
    let mut voxels = HashMap::new();
    let mut chunk = [0i32; 3];
    while !r.done() {
        // Three big-endian i32s with their bytes interleaved.
        let mut raw = [[0u8; 4]; 3];
        for byte in 0..4 {
            for axis in &mut raw {
                axis[byte] = r.byte()?;
            }
        }
        for (c, b) in chunk.iter_mut().zip(raw) {
            *c = c.wrapping_add(i32::from_be_bytes(b));
        }
        let base = (chunk[0].wrapping_mul(CHUNK), chunk[1].wrapping_mul(CHUNK), chunk[2].wrapping_mul(CHUNK));
        let mut index = 0;
        while index < CHUNK_VOXELS {
            let flag = r.byte()?;
            let id = flag & 0x3F;
            if id as usize >= MATERIALS.len() {
                return Err(GridError::Material(id));
            }
            // Without an occupancy byte a voxel is completely full (or, for air, empty).
            let solid = if flag & 0x40 != 0 { f32::from(r.byte()?) / 255.0 } else { 1.0 };
            let (mut repeats, mut water) = (0u32, 0.0);
            if flag & 0x80 != 0 {
                match r.byte()? {
                    0 => water = f32::from(r.byte()?) / 255.0,
                    n => repeats = u32::from(n),
                }
            }
            for _ in 0..=repeats {
                if index >= CHUNK_VOXELS {
                    return Err(GridError::Truncated);
                }
                if id != 0 || water > 0.0 {
                    let (x, y, z) = (index % CHUNK, index / (CHUNK * CHUNK), (index / CHUNK) % CHUNK);
                    let solid = if id == 0 { 0.0 } else { solid };
                    if voxels.len() >= MAX_VOXELS {
                        // More than any world turns into cells (see
                        // [`MAX_CELLS`]); a file saying so is padded or broken.
                        return Ok(voxels);
                    }
                    let at = (base.0.wrapping_add(x), base.1.wrapping_add(y), base.2.wrapping_add(z));
                    voxels.insert(at, Voxel { material: id, solid, water });
                }
                index += 1;
            }
        }
    }
    Ok(voxels)
}

/// Every filled voxel in Studio's expanded terrain (the
/// `VoxelGridAssetContentMap` property): a map of chunk keys to `VXFG`
/// blobs. Only the finest chunks are read. Materials past [`MATERIALS`]
/// are named in `names`, and become the material whose name they contain.
pub fn decode_expanded(
    bytes: &[u8],
    names: &HashMap<u8, String>,
) -> Result<HashMap<(i32, i32, i32), Voxel>, GridError> {
    let mut r = Reader { bytes, at: 0 };
    let flags = r.byte()?;
    let count = u64::from_le_bytes(r.take(8)?.try_into().map_err(|_| GridError::Truncated)?);
    let mut entries = Vec::new();
    for _ in 0..count.min(1 << 20) {
        let key = r.string()?;
        if flags & 1 != 0 {
            r.string()?;
        }
        if flags & 2 != 0 {
            entries.push((key, r.string()?));
        }
    }
    let parse = |key: &[u8]| -> Option<(u32, [i32; 3])> {
        let key = std::str::from_utf8(key).ok()?;
        let mut parts = key.split(';');
        let level = parts.next()?.strip_prefix('L')?.parse().ok().filter(|l| *l <= 7)?;
        let at: Vec<i32> = parts.next()?.split(',').filter_map(|v| v.parse().ok()).collect();
        Some((level, [*at.first()?, *at.get(1)?, *at.get(2)?]))
    };
    let keyed: Vec<_> = entries.iter().filter_map(|(k, d)| Some((parse(k)?, *d))).collect();
    let Some(finest) = keyed.iter().map(|((level, _), _)| *level).min() else { return Ok(HashMap::new()) };
    let mut voxels = HashMap::new();
    for ((level, at), blob) in keyed {
        if level == finest {
            grid(blob, 16 << level, at, names, &mut voxels)?;
        }
    }
    Ok(voxels)
}

/// One channel of a node: a palette of 8-byte entries (one byte for each
/// voxel of a 2 × 2 × 2 group) and each group's place in it.
struct Channel<'a> {
    palette: &'a [u8],
    bits: u32,
    index: &'a [u8],
}

impl Channel<'_> {
    fn group(&self, g: u32) -> [u8; 8] {
        let mut at = 0usize;
        for t in 0..self.bits {
            let bit = (g * self.bits + t) as usize;
            at |= usize::from(self.index.get(bit >> 3).is_some_and(|b| b >> (bit & 7) & 1 != 0)) << t;
        }
        self.palette.get(at * 8..at * 8 + 8).and_then(|e| e.try_into().ok()).unwrap_or([0; 8])
    }
}

fn grid(
    bytes: &[u8],
    size: i32,
    chunk: [i32; 3],
    names: &HashMap<u8, String>,
    voxels: &mut HashMap<(i32, i32, i32), Voxel>,
) -> Result<(), GridError> {
    let mut r = Reader { bytes, at: 0 };
    if r.take(4)? != b"VXFG" {
        return Err(GridError::Header(0, 0));
    }
    r.take(9)?;
    let mut channels = Vec::new();
    for _ in 0..r.byte()? {
        let n = r.byte()?;
        channels.push(r.take(n as usize)?);
    }
    let find = |name: &[u8]| channels.iter().position(|c| *c == name);
    let (Some(material), Some(solid), water) =
        (find(b"SolidMaterial"), find(b"SolidOccupancy"), find(b"LiquidOccupancy"))
    else {
        return Ok(());
    };
    let mut leaves = Vec::new();
    while !r.done() {
        let key = r.take(4)?;
        let mut node = Vec::new();
        for _ in 0..r.byte()? {
            let head = r.take(4)?;
            let (bits, entries) = (u32::from(head[2]), usize::from(head[3]));
            let palette = r.take(entries * 8)?;
            let index = r.take(bits as usize * 8)?;
            node.push(Channel { palette, bits: if entries == 0 { 0 } else { bits / 8 }, index });
        }
        if key[0] & 0xE0 == 0 {
            leaves.push((key, node));
        }
    }
    leaves.sort_by_key(|(key, _)| key[0]);
    for (key, node) in leaves {
        let level = i32::from(key[0] & 0x1F);
        if level > 8 || size >> level < 16 {
            continue;
        }
        let side = size >> level;
        let sub = side / 16;
        let base = [
            chunk[0].wrapping_mul(size).wrapping_add(i32::from(key[1]) * side),
            chunk[1].wrapping_mul(size).wrapping_add(i32::from(key[2]) * side),
            chunk[2].wrapping_mul(size).wrapping_add(i32::from(key[3]) * side),
        ];
        let (Some(m), Some(o)) = (node.get(material), node.get(solid)) else { continue };
        let w = water.and_then(|i| node.get(i));
        for g in 0..512u32 {
            let (gz, gx, gy) = ((g & 7) as i32, (g >> 3 & 7) as i32, (g >> 6 & 7) as i32);
            let (m, o) = (m.group(g), o.group(g));
            let w = w.map_or([0; 8], |w| w.group(g));
            for s in 0..8 {
                if m[s] == 0 && w[s] == 0 {
                    continue;
                }
                let id = if (m[s] as usize) < MATERIALS.len() { m[s] } else { named(names.get(&m[s])) };
                let voxel = Voxel {
                    material: id,
                    solid: if id == 0 { 0.0 } else { f32::from(o[s]) / 255.0 },
                    water: f32::from(w[s]) / 255.0,
                };
                let (sz, sy, sx) = ((s & 1) as i32, (s >> 1 & 1) as i32, (s >> 2 & 1) as i32);
                let corner = [
                    base[0].wrapping_add((gx * 2 + sx) * sub),
                    base[1].wrapping_add((gy * 2 + sy) * sub),
                    base[2].wrapping_add((gz * 2 + sz) * sub),
                ];
                for dy in 0..sub {
                    for dz in 0..sub {
                        for dx in 0..sub {
                            if voxels.len() >= MAX_VOXELS {
                                return Ok(());
                            }
                            let at = (
                                corner[0].wrapping_add(dx),
                                corner[1].wrapping_add(dy),
                                corner[2].wrapping_add(dz),
                            );
                            voxels.insert(at, voxel);
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

/// The material a named custom material is most like, by the material
/// name it contains (grass if none).
fn named(name: Option<&String>) -> u8 {
    let name = name.map(|n| n.to_lowercase()).unwrap_or_default();
    MATERIALS
        .iter()
        .enumerate()
        .skip(1)
        .filter(|(_, m)| name.contains(&m.to_lowercase()))
        .max_by_key(|(_, m)| m.len())
        .map_or(2, |(i, _)| i as u8)
}

/// Cells for decoded voxels, one per voxel: a voxel at least half full
/// of its material is that material, else one at least half full of water
/// is water. Stops at [`MAX_CELLS`]; the second value says whether it had to.
pub fn cells(voxels: &HashMap<(i32, i32, i32), Voxel>) -> (Vec<Cell>, bool) {
    let mut keys: Vec<_> = voxels.keys().copied().collect();
    keys.sort_unstable_by_key(|&(x, y, z)| (y, z, x));
    let mut out = Vec::new();
    for at in keys {
        let v = voxels[&at];
        let fill = match material(v.material) {
            Some(Material::Water) if v.solid.max(v.water) >= 0.5 => Material::Water,
            Some(m) if m != Material::Water && v.solid >= 0.5 => m,
            _ if v.water >= 0.5 => Material::Water,
            _ => continue,
        };
        if out.len() >= MAX_CELLS {
            return (out, true);
        }
        out.push((at, fill));
    }
    (out, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two chunks side by side, each with a water voxel and a pavement
    /// voxel at its first corner and air elsewhere: the reference blob
    /// from rbx-dom's SmoothGrid tests (MIT licensed), shortened by
    /// building the air runs here.
    fn reference() -> Vec<u8> {
        let mut blob = vec![0x01, 0x05];
        for offset in [[0u8; 12], [0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0]] {
            blob.extend(offset);
            blob.extend([0x01, 0x16]);
            // 32766 voxels of air: 127 runs of 256, then 254.
            for _ in 0..127 {
                blob.extend([0x80, 0xFF]);
            }
            blob.extend([0x80, 0xFD]);
        }
        blob
    }

    #[test]
    fn the_reference_blob_decodes() {
        let voxels = decode(&reference()).unwrap();
        assert_eq!(voxels.len(), 4);
        assert_eq!(voxels[&(0, 0, 0)], Voxel { material: 1, solid: 1.0, water: 0.0 });
        assert_eq!(voxels[&(1, 0, 0)].material, 22);
        assert_eq!(voxels[&(32, 0, 0)].material, 1);
        assert_eq!(voxels[&(33, 0, 0)].material, 22);
    }

    #[test]
    fn bad_blobs_are_refused() {
        assert_eq!(decode(&[2, 5]).unwrap_err(), GridError::Header(2, 5));
        let mut short = reference();
        short.truncate(40);
        assert_eq!(decode(&short).unwrap_err(), GridError::Truncated);
        // A header alone is an empty terrain.
        assert!(decode(&[1, 5]).unwrap().is_empty());
    }

    #[test]
    fn occupancy_and_runs() {
        // One chunk at chunk (0, -1, 0): rock half full, then a run of
        // three full grass voxels, a voxel of half water, then air.
        let mut blob = vec![0x01, 0x05];
        let minus_one = (-1i32).to_be_bytes();
        for byte in minus_one {
            blob.extend([0, byte, 0]);
        }
        blob.extend([0x48, 0x80, 0x82, 0x02, 0x80, 0x00, 0x80]);
        let left = CHUNK_VOXELS - 5;
        let mut left = left as u32;
        while left > 0 {
            let n = left.min(256);
            blob.extend([0x80, (n - 1) as u8]);
            left -= n;
        }
        let voxels = decode(&blob).unwrap();
        assert_eq!(voxels.len(), 5);
        let rock = voxels[&(0, -32, 0)];
        assert_eq!(rock.material, 8);
        assert!((rock.solid - 128.0 / 255.0).abs() < 1e-6);
        assert_eq!(voxels[&(3, -32, 0)].material, 2);
        let water = voxels[&(4, -32, 0)];
        assert_eq!((water.material, water.solid), (0, 0.0));
        assert!((water.water - 0.5).abs() < 0.01);

        let (cells, cut) = cells(&voxels);
        assert!(!cut);
        let at = |p: (i32, i32, i32)| cells.iter().find(|(c, _)| *c == p).map(|(_, m)| *m);
        assert_eq!(at((0, -32, 0)), Some(Material::Rock));
        assert_eq!(at((1, -32, 0)), Some(Material::Grass));
        assert_eq!(at((3, -32, 0)), Some(Material::Grass));
        assert_eq!(at((4, -32, 0)), Some(Material::Water));
        assert_eq!(cells.len(), 5);
    }

    #[test]
    fn every_file_material_has_a_playlibre_one() {
        assert_eq!(material(0), None);
        for id in 1..MATERIALS.len() as u8 {
            assert!(material(id).is_some(), "{}", MATERIALS[id as usize]);
        }
        assert_eq!(material(1), Some(Material::Water));
        assert_eq!(material(19), Some(Material::LeafyGrass));
    }
}
