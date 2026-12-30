//! 3D models from files, for parts with a `MeshId`: Wavefront .obj files
//! and the reference editor's .mesh files, found the same way as pictures (see [`pictures`](crate::pictures)). A
//! model is stretched to fit its part's Size, as a box would be; it still
//! bumps into things as that box.

#[cfg(feature = "view")]
use std::collections::HashMap;

/// For the maps used while reading a model, which only look things up.
type FastMap<K, V> = bevy::platform::collections::HashMap<K, V>;

#[cfg(feature = "view")]
use bevy::asset::RenderAssetUsages;
#[cfg(feature = "view")]
use bevy::mesh::{Indices, PrimitiveTopology};
use bevy::prelude::*;

/// A model read from a file: triangles, with a normal and a texture
/// position at each corner, fitted into a 1 by 1 by 1 box round the origin.
#[derive(Debug, Clone, PartialEq)]
pub struct Model {
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub uvs: Vec<[f32; 2]>,
    /// How big the model was in its file, in studs (its natural size).
    pub size: Vec3,
}

fn index(token: Option<&str>, len: usize) -> Option<usize> {
    let n: i64 = token.filter(|t| !t.is_empty())?.parse().ok()?;
    let i = if n < 0 { (len as i64).checked_add(n)? } else { n - 1 };
    (0..len as i64).contains(&i).then_some(i as usize)
}

/// Reads an .obj file's text. Faces with more than three corners are split
/// into triangles; corners without normals get their face's.
pub fn parse_obj(text: &str) -> Option<Model> {
    let (mut vs, mut vts, mut vns) = (Vec::new(), Vec::new(), Vec::new());
    let mut corners: Vec<(usize, Option<usize>, Option<usize>)> = Vec::new();
    let mut face = Vec::new();
    // The first numbers on a line (words that aren't numbers are passed
    // over), and how many there were, up to three.
    let numbers = |words: std::str::SplitWhitespace| -> ([f32; 3], usize) {
        let mut n = ([0.0; 3], 0);
        for x in words.filter_map(|w| w.parse::<f32>().ok()).take(3) {
            n.0[n.1] = x;
            n.1 += 1;
        }
        n
    };
    for line in text.lines() {
        let mut words = line.split_whitespace();
        match words.next() {
            Some("v") => {
                let (n, count) = numbers(words);
                (count == 3).then_some(())?;
                vs.push(Vec3::from_array(n));
            }
            Some("vt") => {
                let (n, count) = numbers(words);
                (count >= 1).then_some(())?;
                vts.push(Vec2::new(n[0], n[1]));
            }
            Some("vn") => {
                let (n, count) = numbers(words);
                (count == 3).then_some(())?;
                vns.push(Vec3::from_array(n));
            }
            Some("f") => {
                face.clear();
                face.extend(words.filter_map(|w| {
                    let mut parts = w.split('/');
                    let v = index(parts.next(), vs.len())?;
                    Some((v, index(parts.next(), vts.len()), index(parts.next(), vns.len())))
                }));
                for i in 1..face.len().saturating_sub(1) {
                    corners.extend([face[0], face[i], face[i + 1]]);
                }
            }
            _ => {}
        }
    }
    let soup = corners
        .iter()
        .map(|&(v, t, n)| (vs[v], t.map(|t| Vec2::new(vts[t].x, 1.0 - vts[t].y)), n.map(|n| vns[n])))
        .collect();
    fit(soup)
}

/// A corner of a triangle: where it is, its texture position (rows from
/// the top) and its normal, if the file gave them.
type Corner = (Vec3, Option<Vec2>, Option<Vec3>);

/// Triangles (three corners each) fitted into a 1 by 1 by 1 box.
fn fit(corners: Vec<Corner>) -> Option<Model> {
    if corners.len() < 3 {
        return None;
    }
    let (mut lo, mut hi) = (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY));
    for (v, ..) in &corners {
        lo = lo.min(*v);
        hi = hi.max(*v);
    }
    if !lo.is_finite() || !hi.is_finite() {
        return None;
    }
    let size = hi - lo;
    let centre = (lo + hi) / 2.0;
    // A flat side stays flat rather than becoming infinitely thin maths.
    let scale = Vec3::new(1.0 / size.x.max(1e-4), 1.0 / size.y.max(1e-4), 1.0 / size.z.max(1e-4));
    let mut model = Model {
        positions: Vec::with_capacity(corners.len()),
        normals: Vec::with_capacity(corners.len()),
        uvs: Vec::with_capacity(corners.len()),
        size,
    };
    for tri in corners.as_chunks::<3>().0 {
        let p = tri.each_ref().map(|c| (c.0 - centre) * scale);
        let flat = (p[1] - p[0]).cross(p[2] - p[0]).normalize_or(Vec3::Y);
        for (corner, at) in tri.iter().zip(p) {
            model.positions.push(at.to_array());
            // Stretching to fit bends normals the other way.
            let n = corner.2.map_or(flat, |n| (n / scale).normalize_or(flat));
            model.normals.push(n.to_array());
            model.uvs.push(corner.1.unwrap_or(Vec2::ZERO).to_array());
        }
    }
    Some(model)
}

/// Reads a mesh file in the format the reference editor saves and serves meshes
/// in (versions 1 to 5), using its most detailed level.
pub fn parse_asset_mesh(bytes: &[u8]) -> Option<Model> {
    use rbx_mesh::mesh::{Mesh, Vertices2};
    let mesh = rbx_mesh::read_mesh_versioned(std::io::Cursor::new(bytes)).ok()?;
    let corner = |pos: [f32; 3], tex: [f32; 2], norm: [f32; 3]| -> Corner {
        (Vec3::from_array(pos), Some(Vec2::from_array(tex)), Some(Vec3::from_array(norm)))
    };
    let pick = |vertices: Vec<Corner>, faces: &[rbx_mesh::mesh::Face2], lods: &[rbx_mesh::mesh::Lod3]| {
        // The first level of detail is the full one.
        let end = match lods {
            [_, next, ..] if (next.0 as usize) <= faces.len() && next.0 > 0 => next.0 as usize,
            _ => faces.len(),
        };
        let mut soup = Vec::with_capacity(end * 3);
        for face in &faces[..end] {
            let ids = [face.0[0].0, face.0[1].0, face.0[2].0];
            if ids.iter().all(|&i| (i as usize) < vertices.len()) {
                soup.extend(ids.map(|i| vertices[i as usize]));
            }
        }
        soup
    };
    let from_v2 = |v: &Vertices2| -> Vec<Corner> {
        match v {
            Vertices2::Full(v) => v.iter().map(|v| corner(v.pos, v.tex, v.norm)).collect(),
            Vertices2::Truncated(v) => v.iter().map(|v| corner(v.pos, v.tex, v.norm)).collect(),
        }
    };
    let soup = match mesh {
        Mesh::V1(m) => m.vertices.iter().map(|v| corner(v.pos, [v.tex[0], v.tex[1]], v.norm)).collect(),
        Mesh::V2(m) => pick(from_v2(&m.vertices), &m.faces, &[]),
        Mesh::V3(m) => pick(from_v2(&m.vertices), &m.faces, &m.lods),
        Mesh::V4(m) => {
            let v = m.vertices.iter().map(|v| corner(v.pos, v.tex, v.norm)).collect();
            pick(v, &m.faces, &m.lods)
        }
        Mesh::V5(m) => {
            let v = m.vertices.iter().map(|v| corner(v.pos, v.tex, v.norm)).collect();
            pick(v, &m.faces, &m.lods)
        }
    };
    fit(soup)
}

/// Reads a union's shape as the reference platform serves it for a union's asset.
pub fn parse_union(bytes: &[u8]) -> Option<Model> {
    use rbx_mesh::union_graphics::UnionGraphics;
    let corner = |pos: [f32; 3], tex: [f32; 2], norm: [f32; 3]| -> Corner {
        (Vec3::from_array(pos), Some(Vec2::from_array(tex)), Some(Vec3::from_array(norm)))
    };
    let mut soup = Vec::new();
    match rbx_mesh::read_union_graphics_versioned(std::io::Cursor::new(bytes)).ok()? {
        UnionGraphics::CSGK(_) => return None,
        UnionGraphics::V2(m) => {
            let v = &m.mesh.vertices;
            for f in &m.mesh.faces {
                let ids = [f[0].0, f[1].0, f[2].0].map(|i| i as usize);
                if ids.iter().all(|&i| i < v.len()) {
                    soup.extend(ids.map(|i| corner(v[i].pos, v[i].tex, v[i].norm)));
                }
            }
        }
        UnionGraphics::V4(m) => {
            let v = &m.mesh.vertices;
            for f in &m.mesh.faces {
                let ids = [f[0].0, f[1].0, f[2].0].map(|i| i as usize);
                if ids.iter().all(|&i| i < v.len()) {
                    soup.extend(ids.map(|i| corner(v[i].pos, v[i].tex, v[i].norm)));
                }
            }
        }
        UnionGraphics::V5(m) => {
            let n = m.positions.len();
            for f in m.faces.indices.as_chunks::<3>().0 {
                let ids = f.map(|i| i as usize);
                if ids.iter().all(|&i| i < n) {
                    soup.extend(ids.map(|i| {
                        (
                            Vec3::from_array(m.positions[i]),
                            m.tex.get(i).map(|t| Vec2::from_array(*t)),
                            m.normals.get(i).map(|n| Vec3::from_array(n.0)),
                        )
                    }));
                }
            }
        }
    }
    fit(soup)
}

/// Reads a model from a file's bytes, whichever kind it is.
pub fn parse(bytes: &[u8]) -> Option<Model> {
    if bytes.starts_with(b"version ") {
        parse_asset_mesh(bytes)
    } else if bytes.starts_with(b"CSG") {
        parse_union(bytes)
    } else {
        match std::str::from_utf8(bytes) {
            Ok(text) => parse_obj(text),
            Err(_) => parse_obj(&String::from_utf8_lossy(bytes)),
        }
    }
}

impl Model {
    /// The model at the size it has in its file, round its middle.
    pub fn natural(mut self) -> Model {
        let size = self.size.max(Vec3::splat(1e-4));
        for p in &mut self.positions {
            *p = (Vec3::from(*p) * size).to_array();
        }
        for n in &mut self.normals {
            *n = (Vec3::from(*n) / size).normalize_or(Vec3::Y).to_array();
        }
        self
    }

    /// The model as a mesh for the graphics chip. Its triangles come as
    /// three corners each, so most corners appear several times; each is
    /// kept once and the triangles point at it, which the chip then works
    /// out once instead of for every triangle that shares it. The mesh is
    /// kept only on the graphics side once it's there (its bounds stay).
    #[cfg(feature = "view")]
    pub fn to_mesh(&self) -> Mesh {
        welded_mesh(weld(&self.positions, &self.normals, &self.uvs))
    }

    /// Like [`to_mesh`](Self::to_mesh), with the tangents a bump picture
    /// (a normal map) needs. None when they can't be worked out.
    #[cfg(feature = "view")]
    pub fn to_mesh_with_tangents(&self) -> Option<Mesh> {
        let (positions, normals, uvs, indices) = weld(&self.positions, &self.normals, &self.uvs);
        let mut mesh = Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::RENDER_WORLD)
            .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, positions)
            .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, normals)
            .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, uvs)
            .with_inserted_indices(indices);
        mesh.generate_tangents().ok()?;
        crate::view::pack_mesh(&mut mesh);
        Some(mesh)
    }
}

#[cfg(feature = "view")]
fn welded_mesh((positions, normals, uvs, indices): Welded) -> Mesh {
    let mut mesh = Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::RENDER_WORLD)
        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, positions)
        .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, normals)
        .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, uvs)
        .with_inserted_indices(indices);
    crate::view::pack_mesh(&mut mesh);
    mesh
}

#[cfg(feature = "view")]
type Welded = (Vec<[f32; 3]>, Vec<[f32; 3]>, Vec<[f32; 2]>, Indices);

/// Corners that are exactly the same (place, normal and texture position)
/// kept once, with the triangles as indices into them.
#[cfg(feature = "view")]
fn weld(positions: &[[f32; 3]], normals: &[[f32; 3]], uvs: &[[f32; 2]]) -> Welded {
    let mut seen: FastMap<[u32; 8], u32> = FastMap::with_capacity(positions.len() / 2);
    let (mut p, mut n, mut t) = (Vec::new(), Vec::new(), Vec::new());
    let mut indices = Vec::with_capacity(positions.len());
    for (i, at) in positions.iter().enumerate() {
        let normal = normals.get(i).copied().unwrap_or([0.0, 1.0, 0.0]);
        let uv = uvs.get(i).copied().unwrap_or([0.0, 0.0]);
        // (+0.0 and -0.0 are the same corner.)
        let bits = |x: f32| (x + 0.0).to_bits();
        let key = [
            bits(at[0]),
            bits(at[1]),
            bits(at[2]),
            bits(normal[0]),
            bits(normal[1]),
            bits(normal[2]),
            bits(uv[0]),
            bits(uv[1]),
        ];
        let index = *seen.entry(key).or_insert_with(|| {
            p.push(*at);
            n.push(normal);
            t.push(uv);
            (p.len() - 1) as u32
        });
        indices.push(index);
    }
    (p, n, t, Indices::U32(indices))
}

/// How a model file is named to be drawn at its own size rather than
/// stretched over its part.
pub(crate) const NATURAL: &str = "#natural";

/// Reads the model a `MeshId` names, if it can be found and read: an
/// .obj or .mesh file, or an asset number (see [`crate::pictures`]) whose
/// file is either.
pub fn load(name: &str) -> Option<Model> {
    let name = name.trim();
    if name.starts_with(playlibre_instance::solid::PREFIX) {
        return made(name);
    }
    if let Some(corners) = playlibre_instance::solid::triangles(name) {
        return fit(corners.as_chunks::<3>().0.iter().map(|c| (Vec3::from_array(*c), None, None)).collect());
    }
    if let Some(corners) = playlibre_instance::solid::shaded(name) {
        return fit(corners
            .as_chunks::<8>()
            .0
            .iter()
            .map(|c| {
                let n = Vec3::new(c[3], c[4], c[5]);
                (Vec3::new(c[0], c[1], c[2]), Some(Vec2::new(c[6], c[7])), (n != Vec3::ZERO).then_some(n))
            })
            .collect());
    }
    if let Some(file) = name.strip_suffix(NATURAL) {
        return load(file).map(Model::natural);
    }
    let lower = name.to_ascii_lowercase();
    let bytes = if crate::pictures::asset_id(name).is_some() {
        crate::pictures::bytes_for_kind(name, &["mesh", "obj"])?
    } else if lower.ends_with(".obj") || lower.ends_with(".mesh") || lower.starts_with("rbxasset://") {
        crate::pictures::bytes_for(name)?
    } else {
        return None;
    };
    parse(&bytes)
}

pub fn corners(name: &str) -> Option<Vec<f32>> {
    let model = load(name)?;
    let mut out = Vec::with_capacity(model.positions.len() * 8);
    for (i, p) in model.positions.iter().enumerate() {
        let p = Vec3::from_array(*p) * model.size;
        let n = model.normals.get(i).map_or(Vec3::ZERO, |n| {
            (Vec3::from_array(*n) / model.size.max(Vec3::splat(1e-4))).normalize_or_zero()
        });
        let uv = model.uvs.get(i).copied().unwrap_or_default();
        out.extend([p.x, p.y, p.z, n.x, n.y, n.z, uv[0], uv[1]]);
    }
    Some(out)
}

/// A shape a script made from parts (see [`playlibre_instance::solid`]).
fn made(name: &str) -> Option<Model> {
    let polys = playlibre_instance::solid::drawn(name)?;
    let v = |p: playlibre_instance::csg::V3| Vec3::from(p.to_f32());
    let mut corners: Vec<Corner> = Vec::new();
    for p in &polys {
        let first = &p.vertices[0];
        for pair in p.vertices[1..].windows(2) {
            for c in [first, &pair[0], &pair[1]] {
                corners.push((v(c.pos), None, Some(v(c.normal))));
            }
        }
    }
    fit(corners)
}

/// How finely [`Model::simplified`] keeps a model's shape: corners closer
/// than a tenth of its size each way merge.
const FAR_CELLS: f32 = 10.0;
/// How finely each of [`Model::rough_levels`] keeps a model's shape.
#[cfg(feature = "view")]
const LEVEL_CELLS: [f32; 3] = [FAR_CELLS, 5.0, 2.5];
/// The same for a model's shadow copy.
#[cfg(feature = "view")]
const SHADOW_CELLS: f32 = 6.0;

/// Models with fewer triangles than this are drawn as they are at any
/// distance (a far copy would save little).
const FAR_MIN_TRIANGLES: usize = 400;

impl Model {
    /// A rougher copy of the model for drawing far away, where its small
    /// details are smaller than a pixel: corners in the same small box
    /// (a tenth of the model's size each way) become one, and triangles
    /// that shrink to nothing go. Sharp edges stay sharp (corners facing
    /// different ways don't merge their normals) and textures stay put
    /// (nor do corners from different parts of the picture). None when
    /// the model is small already, or the copy wouldn't be much smaller.
    pub fn simplified(&self) -> Option<Model> {
        self.simplified_to(FAR_CELLS)
    }

    /// Rougher and rougher copies for farther and farther away, each kept
    /// to half as fine a grid as the one before and with at most half its
    /// triangles; the first is [`simplified`](Self::simplified).
    #[cfg(feature = "view")]
    pub fn rough_levels(&self) -> Vec<Model> {
        let mut levels: Vec<Model> = Vec::new();
        for cells in LEVEL_CELLS {
            let Some(level) = self.simplified_to(cells) else { break };
            let before = levels.last().map_or(self.positions.len(), |l| l.positions.len());
            if level.positions.len() * 2 > before || level.positions.len() / 3 < FAR_MIN_TRIANGLES / 8 {
                break;
            }
            levels.push(level);
        }
        levels
    }

    fn simplified_to(&self, cells: f32) -> Option<Model> {
        let triangles = self.positions.len() / 3;
        if triangles < FAR_MIN_TRIANGLES {
            return None;
        }
        let cell = |p: [f32; 3]| {
            let c = |x: f32| ((x + 0.5) * cells).floor().clamp(0.0, cells - 1.0) as i32;
            IVec3::new(c(p[0]), c(p[1]), c(p[2]))
        };
        // Each box's corners averaged, so neighbouring triangles still meet.
        let mut middles: FastMap<IVec3, (Vec3, f32)> = FastMap::default();
        for p in &self.positions {
            let m = middles.entry(cell(*p)).or_insert((Vec3::ZERO, 0.0));
            m.0 += Vec3::from(*p);
            m.1 += 1.0;
        }
        // Normals averaged among the corners that face much the same way
        // and show much the same part of the picture.
        let facing = |n: [f32; 3]| {
            let n = Vec3::from(n);
            let axis = n.abs().max_position();
            (axis as i32 + 1) * if n[axis] < 0.0 { -1 } else { 1 }
        };
        let key = |i: usize| {
            let uv = self.uvs.get(i).copied().unwrap_or_default();
            (
                cell(self.positions[i]),
                facing(self.normals[i]),
                IVec2::new((uv[0] * 8.0).floor() as i32, (uv[1] * 8.0).floor() as i32),
            )
        };
        let mut looks: FastMap<(IVec3, i32, IVec2), Vec3> = FastMap::default();
        for (i, n) in self.normals.iter().enumerate().take(self.positions.len()) {
            *looks.entry(key(i)).or_insert(Vec3::ZERO) += Vec3::from(*n);
        }
        let mut far = Model { positions: Vec::new(), normals: Vec::new(), uvs: Vec::new(), size: self.size };
        for t in 0..triangles {
            let corners = [t * 3, t * 3 + 1, t * 3 + 2];
            let cells = corners.map(|i| cell(self.positions[i]));
            if cells[0] == cells[1] || cells[1] == cells[2] || cells[0] == cells[2] {
                continue;
            }
            for i in corners {
                let (m, n) = middles[&cell(self.positions[i])];
                let k = key(i);
                let normal = looks[&k];
                far.positions.push((m / n).to_array());
                far.normals.push(normal.normalize_or(Vec3::from(self.normals[i])).to_array());
                far.uvs.push(self.uvs.get(i).copied().unwrap_or_default());
            }
        }
        (far.positions.len() / 3 * 2 <= triangles && !far.positions.is_empty()).then_some(far)
    }

    /// A much rougher copy, only its shape, for drawing its shadow.
    #[cfg(feature = "view")]
    pub fn shadow(&self) -> Option<Mesh> {
        self.shadow_parts().map(shadow_mesh)
    }

    #[cfg(feature = "view")]
    fn shadow_parts(&self) -> Option<(Vec<[f32; 3]>, Vec<u32>)> {
        let triangles = self.positions.len() / 3;
        if triangles < FAR_MIN_TRIANGLES {
            return None;
        }
        let cell = |p: [f32; 3]| {
            let c = |x: f32| ((x + 0.5) * SHADOW_CELLS).floor().clamp(0.0, SHADOW_CELLS - 1.0) as i32;
            IVec3::new(c(p[0]), c(p[1]), c(p[2]))
        };
        let mut corners: HashMap<IVec3, (u32, Vec3, f32)> = HashMap::new();
        let index = |p: [f32; 3], corners: &mut HashMap<IVec3, (u32, Vec3, f32)>| {
            let next = corners.len() as u32;
            let c = corners.entry(cell(p)).or_insert((next, Vec3::ZERO, 0.0));
            c.1 += Vec3::from(p);
            c.2 += 1.0;
            c.0
        };
        let mut seen = std::collections::HashSet::new();
        let mut indices = Vec::new();
        for t in self.positions.as_chunks::<3>().0 {
            let i = [index(t[0], &mut corners), index(t[1], &mut corners), index(t[2], &mut corners)];
            if i[0] == i[1] || i[1] == i[2] || i[0] == i[2] {
                continue;
            }
            let mut key = i;
            key.sort_unstable();
            if seen.insert(key) {
                indices.extend(i);
            }
        }
        if indices.is_empty() || indices.len() / 3 * 2 > triangles {
            return None;
        }
        let mut positions = vec![[0.0; 3]; corners.len()];
        for (i, sum, n) in corners.into_values() {
            positions[i as usize] = (sum / n).to_array();
        }
        Some((positions, indices))
    }
}

#[cfg(feature = "view")]
fn shadow_mesh((positions, indices): (Vec<[f32; 3]>, Vec<u32>)) -> Mesh {
    Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::RENDER_WORLD)
        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, positions)
        .with_inserted_indices(Indices::U32(indices))
}

/// A model made ready for the graphics card away from the frame: its mesh,
/// its rough copies and its shadow copy.
#[cfg(feature = "view")]
type Made = Option<(Mesh, Vec<Mesh>, Option<Mesh>)>;

/// What [`MeshFiles::find`] knows of a model.
#[cfg(feature = "view")]
pub(crate) enum Found {
    /// Read (None when it couldn't be).
    Ready(Option<Handle<Mesh>>),
    /// Still being read: show [`MeshFiles::pending`] for now.
    Loading,
    /// Being tried again after it couldn't be read: what stands in for it
    /// stays up meanwhile, or it would blink at every try.
    Again,
}

/// Models already read, by name (None when a name couldn't be read).
///
/// A model is read, unpacked and simplified away from the frame, as
/// pictures are: a big game has hundreds of models, and reading each on the
/// frame that first showed it held the game up for seconds when a crowd of
/// new ones came into view at once (zooming in on a busy factory).
#[cfg(feature = "view")]
#[derive(Resource, Default)]
pub(crate) struct MeshFiles {
    loaded: HashMap<String, Option<Handle<Mesh>>>,
    loading: HashMap<String, bevy::tasks::Task<Made>>,
    /// Names that couldn't be read last time, to be tried again.
    missed: std::collections::HashSet<String>,
    /// Each detailed model's meshes, from the full one to the roughest, by
    /// each of them.
    levels_of: HashMap<AssetId<Mesh>, std::sync::Arc<[Handle<Mesh>]>>,
    /// Each detailed model's shadow copy, by the model's mesh and its rough copy.
    shadow_of: HashMap<AssetId<Mesh>, Handle<Mesh>>,
    pending: Option<Handle<Mesh>>,
    seen: crate::pictures::Seen,
    /// Copies with tangents, for models with bump pictures, by name, and
    /// the ones being made.
    with_tangents: HashMap<String, Option<Handle<Mesh>>>,
    tangents_loading: HashMap<String, bevy::tasks::Task<Option<Mesh>>>,
    tangent_arrivals: u64,
    polls: u32,
    /// Models no part showed at the last look: let go of at the next if
    /// still unused, so the graphics card doesn't keep every model a
    /// player ever passed.
    idle: std::collections::HashSet<String>,
    idle_tangents: std::collections::HashSet<String>,
    warned: u32,
}

/// How many frames apart unused models are looked for.
#[cfg(feature = "view")]
const SWEEP: u32 = 600;

#[cfg(feature = "view")]
fn others(handle: &Handle<Mesh>, ours: usize) -> bool {
    match handle {
        Handle::Strong(arc) => std::sync::Arc::strong_count(arc) > ours,
        Handle::Uuid(..) => true,
    }
}

/// Reads a model and makes its meshes (on a worker thread).
#[cfg(all(feature = "view", not(target_arch = "wasm32")))]
fn make(name: &str) -> Made {
    let model = load(name)?;
    let rough = model.rough_levels().iter().map(Model::to_mesh).collect();
    Some((model.to_mesh(), rough, model.shadow()))
}

#[cfg(feature = "view")]
async fn make_away(name: String) -> Made {
    #[cfg(target_arch = "wasm32")]
    {
        let model = load(&name)?;
        let mut w = crate::offload::Writer::default();
        w.floats(model.positions.as_flattened());
        w.floats(model.normals.as_flattened());
        w.floats(model.uvs.as_flattened());
        if let Some(out) = crate::offload::call(crate::offload::MODEL, w.0).await {
            return model_done(&out);
        }
        let rough = model.rough_levels().iter().map(Model::to_mesh).collect();
        Some((model.to_mesh(), rough, model.shadow()))
    }
    #[cfg(not(target_arch = "wasm32"))]
    make(&name)
}

#[cfg(feature = "view")]
fn write_welded(w: &mut crate::offload::Writer, (positions, normals, uvs, indices): &Welded) {
    w.floats(positions.as_flattened());
    w.floats(normals.as_flattened());
    w.floats(uvs.as_flattened());
    w.u32s(&indices.iter().map(|i| i as u32).collect::<Vec<_>>());
}

#[cfg(feature = "view")]
pub(crate) fn model_work(job: &[u8]) -> Vec<u8> {
    let mut r = crate::offload::Reader(job);
    let (Some(positions), Some(normals), Some(uvs)) = (r.floats::<3>(), r.floats::<3>(), r.floats::<2>())
    else {
        return Vec::new();
    };
    let model = Model { positions, normals, uvs, size: Vec3::ONE };
    let mut w = crate::offload::Writer::default();
    w.u8(1);
    write_welded(&mut w, &weld(&model.positions, &model.normals, &model.uvs));
    let rough = model.rough_levels();
    w.u8(rough.len() as u8);
    for level in &rough {
        write_welded(&mut w, &weld(&level.positions, &level.normals, &level.uvs));
    }
    match model.shadow_parts() {
        Some((positions, indices)) => {
            w.u8(1);
            w.floats(positions.as_flattened());
            w.u32s(&indices);
        }
        None => w.u8(0),
    }
    w.0
}

#[cfg(all(feature = "view", target_arch = "wasm32"))]
fn model_done(out: &[u8]) -> Made {
    let mut r = crate::offload::Reader(out);
    let welded = |r: &mut crate::offload::Reader| -> Option<Welded> {
        Some((r.floats::<3>()?, r.floats::<3>()?, r.floats::<2>()?, Indices::U32(r.u32s()?)))
    };
    (r.u8()? == 1).then_some(())?;
    let near = welded_mesh(welded(&mut r)?);
    let mut rough = Vec::new();
    for _ in 0..r.u8()? {
        rough.push(welded_mesh(welded(&mut r)?));
    }
    let shadow = if r.u8()? == 1 { Some(shadow_mesh((r.floats::<3>()?, r.u32s()?))) } else { None };
    Some((near, rough, shadow))
}

#[cfg(feature = "view")]
impl MeshFiles {
    fn forget(&mut self, forget: crate::pictures::Forget) {
        match forget {
            crate::pictures::Forget::All => {
                self.loaded.clear();
                self.loading.clear();
                self.missed.clear();
                self.levels_of.clear();
                self.shadow_of.clear();
                self.with_tangents.clear();
                self.tangents_loading.clear();
            }
            // Models already read keep their meshes (parts showing them
            // would blink while new copies went to the graphics card).
            crate::pictures::Forget::Missing => {
                let missed = &mut self.missed;
                self.loaded.retain(|name, m| {
                    if m.is_none() {
                        missed.insert(name.clone());
                    }
                    m.is_some()
                });
                self.with_tangents.retain(|_, m| m.is_some());
            }
            crate::pictures::Forget::Nothing => {}
        }
    }

    /// Takes in the models finished since last time (and forgets what the
    /// game's files changed); true when any arrived, so parts waiting for
    /// one look again.
    pub(crate) fn poll(&mut self, meshes: &mut Assets<Mesh>) -> bool {
        let forget = self.seen.check();
        self.forget(forget);
        self.polls += 1;
        let warned = crate::memory_low();
        if self.warned != warned {
            self.warned = warned;
            self.polls = 0;
            self.sweep();
            self.sweep();
        }
        if self.polls >= SWEEP {
            self.polls = 0;
            self.sweep();
        }
        let mut arrived = false;
        let with_tangents = &mut self.with_tangents;
        let before = with_tangents.len();
        self.tangents_loading.retain(|name, task| {
            if !task.is_finished() {
                return true;
            }
            let made = bevy::tasks::block_on(bevy::tasks::poll_once(task)).flatten();
            with_tangents.insert(name.clone(), made.map(|m| meshes.add(m)));
            false
        });
        if with_tangents.len() != before {
            self.tangent_arrivals += 1;
        }
        let (loaded, missed) = (&mut self.loaded, &mut self.missed);
        let (levels_of, shadow_of) = (&mut self.levels_of, &mut self.shadow_of);
        self.loading.retain(|name, task| {
            if !task.is_finished() {
                return true;
            }
            let made =
                bevy::tasks::block_on(bevy::tasks::poll_once(task)).flatten().map(|(near, rough, shadow)| {
                    let levels: std::sync::Arc<[Handle<Mesh>]> =
                        std::iter::once(near).chain(rough).map(|m| meshes.add(m)).collect();
                    let shadow = shadow.map(|s| meshes.add(s));
                    for level in levels.iter() {
                        if let Some(shadow) = &shadow {
                            shadow_of.insert(level.id(), shadow.clone());
                        }
                        if levels.len() > 1 {
                            levels_of.insert(level.id(), levels.clone());
                        }
                    }
                    levels[0].clone()
                });
            missed.remove(name);
            loaded.insert(name.clone(), made);
            arrived = true;
            false
        });
        arrived
    }

    /// Whether anything outside this cache holds `name`'s meshes.
    fn used(&self, name: &str) -> bool {
        let Some(Some(near)) = self.loaded.get(name) else { return false };
        let levels = self.levels_of.get(&near.id());
        let shadows = levels.map_or(1, |l| l.len());
        others(near, 1 + usize::from(levels.is_some()))
            || levels.is_some_and(|l| l[1..].iter().any(|m| others(m, 1)))
            || self.shadow_of.get(&near.id()).is_some_and(|s| others(s, shadows))
    }

    /// Lets go of models nothing has shown since the last look.
    fn sweep(&mut self) {
        let unused: std::collections::HashSet<String> = self
            .loaded
            .iter()
            .filter(|(_, m)| m.is_some())
            .map(|(name, _)| name)
            .filter(|name| !self.used(name))
            .cloned()
            .collect();
        for name in unused.intersection(&self.idle) {
            let Some(Some(near)) = self.loaded.remove(name) else { continue };
            self.shadow_of.remove(&near.id());
            if let Some(levels) = self.levels_of.remove(&near.id()) {
                for level in levels.iter() {
                    self.levels_of.remove(&level.id());
                    self.shadow_of.remove(&level.id());
                }
            }
        }
        self.idle = unused;
        let unused: std::collections::HashSet<String> = self
            .with_tangents
            .iter()
            .filter(|(_, m)| m.as_ref().is_some_and(|m| !others(m, 1)))
            .map(|(name, _)| name.clone())
            .collect();
        for name in unused.intersection(&self.idle_tangents) {
            self.with_tangents.remove(name);
        }
        self.idle_tangents = unused;
    }

    /// The model `name` names, starting to read it if it's new.
    pub(crate) fn find(&mut self, name: &str) -> Found {
        if let Some(known) = self.loaded.get(name) {
            return Found::Ready(known.clone());
        }
        if !self.loading.contains_key(name) {
            let owned = name.to_owned();
            let pool = bevy::tasks::AsyncComputeTaskPool::get_or_init(bevy::tasks::TaskPool::default);
            self.loading.insert(name.to_owned(), pool.spawn(make_away(owned)));
        }
        if self.missed.contains(name) { Found::Again } else { Found::Loading }
    }

    /// What a part shows while its model is read: nothing.
    pub(crate) fn pending(&mut self, meshes: &mut Assets<Mesh>) -> Handle<Mesh> {
        self.pending
            .get_or_insert_with(|| {
                // One triangle with no area: draws nothing, and the
                // graphics side has a mesh to hold.
                meshes.add(
                    Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::RENDER_WORLD)
                        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, vec![[0.0f32; 3]; 3])
                        .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, vec![[0.0f32, 1.0, 0.0]; 3])
                        .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, vec![[0.0f32; 2]; 3])
                        .with_inserted_indices(Indices::U32(vec![0, 1, 2])),
                )
            })
            .clone()
    }

    /// Reads `name` now, on this thread (for tests).
    #[cfg(test)]
    pub(crate) fn get_now(&mut self, name: &str, meshes: &mut Assets<Mesh>) -> Option<Handle<Mesh>> {
        if let Found::Ready(found) = self.find(name) {
            return found;
        }
        while !self.loading.get(name).is_some_and(|t| t.is_finished()) {
            std::thread::yield_now();
        }
        self.poll(meshes);
        self.loaded.get(name).cloned().flatten()
    }

    /// The model `name` with tangents (for a bump picture), starting to
    /// make it if it's new. It has no rough copy: it is always drawn in
    /// full. Made away from the frame, like the model itself.
    pub(crate) fn find_with_tangents(&mut self, name: &str) -> Found {
        if let Some(known) = self.with_tangents.get(name) {
            return Found::Ready(known.clone());
        }
        if !self.tangents_loading.contains_key(name) {
            let owned = name.to_owned();
            let pool = bevy::tasks::AsyncComputeTaskPool::get_or_init(bevy::tasks::TaskPool::default);
            let task = pool.spawn(async move { load(&owned).and_then(|m| m.to_mesh_with_tangents()) });
            self.tangents_loading.insert(name.to_owned(), task);
        }
        Found::Loading
    }

    /// Changes each time models with tangents arrive, so parts waiting for
    /// one look again.
    pub(crate) fn tangent_arrivals(&self) -> u64 {
        self.tangent_arrivals
    }

    /// Whether no model has a rough copy (nothing to switch).
    pub(crate) fn is_empty(&self) -> bool {
        self.levels_of.is_empty()
    }

    pub(crate) fn shadow(&self, mesh: AssetId<Mesh>) -> Option<Handle<Mesh>> {
        self.shadow_of.get(&mesh).cloned()
    }

    /// For a model's mesh (any copy), its full and rough copies, if it has
    /// rough ones.
    pub(crate) fn levels(&self, mesh: AssetId<Mesh>) -> Option<&[Handle<Mesh>]> {
        self.levels_of.get(&mesh).map(|l| &l[..])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PYRAMID: &str = "# a pyramid\nv 0 0 0\nv 4 0 0\nv 4 0 2\nv 0 0 2\nv 2 3 1\n\
        vt 0 0\nvt 1 0\nvt 1 1\nvt 0 1\n\
        f 1/1 2/2 3/3 4/4\nf 1 2 5\nf 2 3 5\nf 3 4 5\nf -2 1 5\n";

    #[test]
    fn an_obj_file_becomes_triangles_fitted_into_a_unit_box() {
        let model = parse_obj(PYRAMID).unwrap();
        // The square base splits into two triangles, plus four sides.
        assert_eq!(model.positions.len(), 6 * 3);
        assert_eq!(model.size, Vec3::new(4.0, 3.0, 2.0));
        let (lo, hi) = model.positions.iter().fold((Vec3::splat(9.0), Vec3::splat(-9.0)), |(lo, hi), p| {
            (lo.min(Vec3::from(*p)), hi.max(Vec3::from(*p)))
        });
        assert_eq!((lo, hi), (Vec3::splat(-0.5), Vec3::splat(0.5)));
        assert!(model.normals.iter().all(|n| (Vec3::from(*n).length() - 1.0).abs() < 1e-4));
        assert_eq!(model.uvs[2], [1.0, 0.0], "texture rows count down from the top");
        assert!(parse_obj("# nothing\nv 1 2 3\n").is_none());
        assert!(load("model.png").is_none(), "only .obj and .mesh files are models");
    }

    #[test]
    fn shared_corners_are_kept_once() {
        let model = parse_obj(PYRAMID).unwrap();
        let (points, normals, uvs, indices) = weld(&model.positions, &model.normals, &model.uvs);
        // 18 corners as triangles; the base's two triangles share two corners.
        assert_eq!(indices.len(), 18);
        assert_eq!(points.len(), 16);
        assert_eq!((normals.len(), uvs.len()), (16, 16));
        // Every triangle still has the same corners as in the file.
        let rebuilt: Vec<[f32; 3]> = indices.iter().map(|i| points[i]).collect();
        assert_eq!(rebuilt, model.positions);

        // As drawn: 16-bit indices, packed corners, and its box kept.
        let mesh = model.to_mesh();
        assert!(matches!(mesh.indices(), Some(Indices::U16(i)) if i.len() == 18));
        assert_eq!(mesh.count_vertices(), 16);
        assert!(matches!(
            mesh.attribute(Mesh::ATTRIBUTE_NORMAL),
            Some(bevy::mesh::VertexAttributeValues::Snorm16x2(n)) if n.len() == 16
        ));
    }

    /// A smooth ball of `rings` by `rings * 2` squares, as an .obj file.
    fn ball(rings: usize) -> String {
        let segments = rings * 2;
        let mut text = String::new();
        for r in 0..=rings {
            let a = std::f32::consts::PI * r as f32 / rings as f32;
            for s in 0..=segments {
                let b = std::f32::consts::TAU * s as f32 / segments as f32;
                let (x, y, z) = (a.sin() * b.cos(), a.cos(), a.sin() * b.sin());
                text += &format!("v {x} {y} {z}\nvn {x} {y} {z}\n");
            }
        }
        let at = |r: usize, s: usize| r * (segments + 1) + s + 1;
        for r in 0..rings {
            for s in 0..segments {
                let (a, b, c, d) = (at(r, s), at(r, s + 1), at(r + 1, s + 1), at(r + 1, s));
                text += &format!("f {a}//{a} {b}//{b} {c}//{c}\nf {a}//{a} {c}//{c} {d}//{d}\n");
            }
        }
        text
    }

    #[test]
    fn models_are_read_away_from_the_frame() {
        let mut files = MeshFiles::default();
        let mut meshes = Assets::<Mesh>::default();
        // Not ready on the frame that asks; a name that can't be read comes
        // back as None once looked at, and isn't looked for again.
        assert!(matches!(files.find("no-such-model.obj"), Found::Loading));
        assert!(matches!(files.find("no-such-model.obj"), Found::Loading));
        assert_eq!(files.get_now("no-such-model.obj", &mut meshes), None);
        assert!(matches!(files.find("no-such-model.obj"), Found::Ready(None)));
        assert!(files.loading.is_empty());
        // Files came from the Hub, so it is tried again, and is still known
        // to have been missing until there is an answer.
        files.forget(crate::pictures::Forget::Missing);
        assert!(matches!(files.find("no-such-model.obj"), Found::Again));
        assert!(matches!(files.find("new-model.obj"), Found::Loading));
        assert_eq!(files.get_now("no-such-model.obj", &mut meshes), None);
        // The stand-in draws nothing and is made once.
        let pending = files.pending(&mut meshes);
        assert_eq!(files.pending(&mut meshes), pending);
        assert_eq!(meshes.len(), 1);
    }

    #[test]
    fn models_nothing_shows_are_let_go() {
        let mut files = MeshFiles::default();
        let mut meshes = Assets::<Mesh>::default();
        let mut mesh = || meshes.add(parse_obj(PYRAMID).unwrap().to_mesh());
        let (near, far, farther, shadow, lone) = (mesh(), mesh(), mesh(), mesh(), mesh());
        let levels: std::sync::Arc<[Handle<Mesh>]> = [near.clone(), far, farther].into();
        for level in levels.iter() {
            files.shadow_of.insert(level.id(), shadow.clone());
            files.levels_of.insert(level.id(), levels.clone());
        }
        drop((levels, shadow));
        files.loaded.insert("shown".into(), Some(near.clone()));
        files.loaded.insert("passed".into(), Some(lone));
        let part = near;
        files.sweep();
        assert_eq!(files.loaded.len(), 2);
        files.sweep();
        assert!(files.loaded.contains_key("shown") && !files.loaded.contains_key("passed"));
        drop(part);
        files.sweep();
        assert!(files.loaded.contains_key("shown"));
        files.sweep();
        assert!(files.loaded.is_empty() && files.levels_of.is_empty() && files.shadow_of.is_empty());
    }

    #[test]
    fn detailed_models_get_a_rough_copy_for_far_away() {
        let model = parse_obj(&ball(32)).unwrap();
        let far = model.simplified().expect("a detailed ball has a rough copy");
        let (near, rough) = (model.positions.len() / 3, far.positions.len() / 3);
        assert!(rough * 4 <= near, "{near} triangles became {rough}");
        assert!(rough >= 100, "still a ball, not a blob: {rough}");
        // Still the same ball: every corner near its surface, normals outwards.
        for (p, n) in far.positions.iter().zip(&far.normals) {
            let (p, n) = (Vec3::from(*p), Vec3::from(*n));
            assert!((p.length() - 0.5).abs() < 0.08, "{p}");
            assert!(p.normalize().dot(n) > 0.8, "{p} {n}");
        }
        assert_eq!(far.size, model.size);
        // Small models are drawn as they are.
        assert!(parse_obj(PYRAMID).unwrap().simplified().is_none());
        assert!(parse_obj(&ball(6)).unwrap().simplified().is_none());
    }

    #[test]
    fn detailed_models_get_rougher_copies_for_farther_away() {
        let model = parse_obj(&ball(64)).unwrap();
        let levels = model.rough_levels();
        assert!(levels.len() >= 2, "{}", levels.len());
        assert_eq!(levels[0].positions, model.simplified().unwrap().positions);
        let mut before = model.positions.len();
        for level in &levels {
            assert!(level.positions.len() * 2 <= before);
            before = level.positions.len();
            for p in &level.positions {
                assert!((Vec3::from(*p).length() - 0.5).abs() < 0.2, "{p:?}");
            }
        }
        assert!(parse_obj(PYRAMID).unwrap().rough_levels().is_empty());
    }

    #[test]
    fn an_asset_mesh_file_is_read() {
        // Version 1.00 files are twice the size they mean.
        let text = "version 1.00\n1\n[0,0,0][0,1,0][0,0,0][4,0,0][0,1,0][1,0,0][0,0,8][0,1,0][0,1,0]";
        let model = parse(text.as_bytes()).unwrap();
        assert_eq!(model.positions.len(), 3);
        assert_eq!(model.size, Vec3::new(2.0, 0.0, 4.0));
        assert!(parse(b"version 9.99\nnot a mesh").is_none());
    }
}
