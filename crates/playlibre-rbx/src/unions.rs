//! A union's shape rebuilt from what the file keeps of it: its drawn
//! shape, the parts it was made from, or its collision pieces.

use std::collections::HashMap;

use rbx_dom_weak::types::Variant;
use rbx_dom_weak::{Instance, WeakDom};

use crate::csg::{self, Frame, Polygon, V3};
use crate::meshes::{self, Triangles};

const DEEPEST: u32 = 8;
const MOST: usize = 200_000;

/// Closed pieces that together make a shape.
type Solid = Vec<Vec<Polygon>>;

fn bytes<'a>(inst: &'a Instance, names: &[&str]) -> Option<&'a [u8]> {
    names.iter().find_map(|n| match inst.properties.get(&(*n).into()) {
        Some(Variant::BinaryString(b)) => Some(<_ as AsRef<[u8]>>::as_ref(b)).filter(|b| !b.is_empty()),
        Some(Variant::SharedString(s)) => Some(s.data()).filter(|b| !b.is_empty()),
        _ => None,
    })
}

fn vec3(inst: &Instance, name: &str) -> Option<V3> {
    match inst.properties.get(&name.into()) {
        Some(Variant::Vector3(v)) => Some(V3::new(f64::from(v.x), f64::from(v.y), f64::from(v.z))),
        _ => None,
    }
}

fn frame(inst: &Instance) -> Frame {
    match inst.properties.get(&"CFrame".into()) {
        Some(Variant::CFrame(cf)) => {
            let m = cf.orientation;
            let v = |x: f32, y: f32, z: f32| V3::new(f64::from(x), f64::from(y), f64::from(z));
            Frame {
                x: v(m.x.x, m.y.x, m.z.x),
                y: v(m.x.y, m.y.y, m.z.y),
                z: v(m.x.z, m.y.z, m.z.z),
                at: v(cf.position.x, cf.position.y, cf.position.z),
            }
        }
        _ => Frame::IDENTITY,
    }
}

/// How much `inst` was stretched since it was made.
fn stretched(inst: &Instance, size: V3) -> V3 {
    let initial = vec3(inst, "InitialSize").filter(|s| s.x > 0.0 && s.y > 0.0 && s.z > 0.0).unwrap_or(size);
    V3::new(size.x / initial.x, size.y / initial.y, size.z / initial.z)
}

/// The drawn shape kept in the file, for a union made in an older version.
pub fn graphics(inst: &Instance) -> Option<Triangles> {
    meshes::union_graphics(bytes(inst, &["MeshData", "MeshData2"])?)
}

/// The collision pieces kept in the file.
pub fn physics_bytes(inst: &Instance) -> Option<&[u8]> {
    bytes(inst, &["PhysicsData", "PhysicalConfigData"])
}

/// The shape rebuilt from the parts the union was made from, in its own
/// space at its current size.
pub fn from_parts(inst: &Instance) -> Option<Triangles> {
    let size = vec3(inst, "Size")?;
    let pieces = from_child_data(bytes(inst, &["ChildData2", "ChildData"])?, 0)?;
    let scale = stretched(inst, size);
    let polys: Vec<Polygon> =
        pieces.into_iter().flat_map(|p| csg::transform(p, scale, &Frame::IDENTITY)).collect();
    to_triangles(&polys)
}

/// Every union in a file whose shape has to be rebuilt from its parts,
/// worked out before the file's instances are made. Rebuilding cuts and
/// joins solids, which for a big game's hundreds of unions took seconds
/// (a pipe bend of 48 cylinders and 24 cuts alone took 1.5 s): copies of
/// the same union (the same parts at the same size, as in a game's many
/// placed machines) are worked out once, the different ones side by side
/// on every core, biggest first, and each is kept in the shape cache (see
/// [`set_shape_cache`]) so opening the game again doesn't redo them.
#[derive(Default)]
pub struct Rebuilt {
    shapes: HashMap<u64, Option<Triangles>>,
    /// The shapes as .obj text, made once for all the copies of a union.
    texts: HashMap<u64, Option<String>>,
}

impl Rebuilt {
    pub fn all_in(dom: &WeakDom) -> Self {
        let mut wanted: HashMap<u64, &Instance> = HashMap::new();
        for inst in dom.descendants() {
            if is_union(inst)
                && let Some(key) = key(inst)
                && graphics(inst).is_none()
            {
                wanted.entry(key).or_insert(inst);
            }
        }
        let mut wanted: Vec<(u64, &Instance)> = wanted.into_iter().collect();
        // The ones made of the most parts take longest: start them first so
        // no core is left with a big one at the end.
        let weight = |inst: &Instance| bytes(inst, &["ChildData2", "ChildData"]).map_or(0, <[u8]>::len);
        wanted.sort_by_key(|(_, inst)| std::cmp::Reverse(weight(inst)));
        let cache = cache_dir();
        let workers = std::thread::available_parallelism().map_or(1, |n| n.get()).min(wanted.len().max(1));
        let next = std::sync::atomic::AtomicUsize::new(0);
        let shapes = std::thread::scope(|scope| {
            let work = || {
                let mut done = Vec::new();
                loop {
                    let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some(&(key, inst)) = wanted.get(i) else { break };
                    let file = cache.as_ref().map(|dir| dir.join(format!("union-{key:016x}.shape")));
                    let shape =
                        match file.as_ref().and_then(|f| std::fs::read(f).ok()).and_then(|b| decode(&b)) {
                            Some(shape) => shape,
                            None => {
                                let shape = from_parts(inst);
                                if let Some(file) = &file {
                                    keep(file, &encode(shape.as_ref()));
                                }
                                shape
                            }
                        };
                    done.push((key, shape));
                }
                done
            };
            let helpers: Vec<_> = (1..workers).map(|_| scope.spawn(work)).collect();
            let mut shapes: HashMap<u64, Option<Triangles>> = work().into_iter().collect();
            for helper in helpers {
                // A helper that fell over leaves its unions to be rebuilt
                // one by one when they're asked for.
                if let Ok(done) = helper.join() {
                    shapes.extend(done);
                }
            }
            shapes
        });
        Self { shapes, texts: HashMap::new() }
    }

    /// [`Rebuilt::shape`] as .obj text.
    pub fn obj(&mut self, inst: &Instance) -> Option<String> {
        let Some(key) = key(inst) else { return from_parts(inst).map(|s| s.to_obj()) };
        if let Some(text) = self.texts.get(&key) {
            return text.clone();
        }
        let text = self.shape(inst).map(|s| s.to_obj());
        self.texts.insert(key, text.clone());
        text
    }

    /// `inst`'s shape rebuilt from its parts, as [`from_parts`].
    pub fn shape(&self, inst: &Instance) -> Option<Triangles> {
        match key(inst).and_then(|k| self.shapes.get(&k)) {
            Some(shape) => shape.clone(),
            None => from_parts(inst),
        }
    }
}

static SHAPE_CACHE: std::sync::Mutex<Option<std::path::PathBuf>> = std::sync::Mutex::new(None);

/// Where rebuilt union shapes are kept between runs (none: not kept).
pub fn set_shape_cache(dir: Option<std::path::PathBuf>) {
    *SHAPE_CACHE.lock().unwrap_or_else(|e| e.into_inner()) = dir;
}

fn cache_dir() -> Option<std::path::PathBuf> {
    SHAPE_CACHE.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Writes `bytes` to `file` whole or not at all (another copy of the app
/// may be reading it).
fn keep(file: &std::path::Path, bytes: &[u8]) {
    let Some(dir) = file.parent() else { return };
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }
    let part = file.with_extension(format!("part{}", std::process::id()));
    if std::fs::write(&part, bytes).is_ok() && std::fs::rename(&part, file).is_err() {
        let _ = std::fs::remove_file(&part);
    }
}

/// Bumped whenever rebuilding changes, so shapes kept by an older version
/// are made again rather than used.
const SHAPE_VERSION: u64 = 1;

/// What a union's rebuilt shape depends on: its parts and its sizes. The
/// same in every run and version of the app, as it names cached shapes.
fn key(inst: &Instance) -> Option<u64> {
    let data = bytes(inst, &["ChildData2", "ChildData"])?;
    // FNV-1a.
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut eat = |bytes: &[u8]| {
        for b in bytes {
            h ^= u64::from(*b);
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
    };
    eat(&SHAPE_VERSION.to_le_bytes());
    eat(&(data.len() as u64).to_le_bytes());
    eat(data);
    for name in ["Size", "InitialSize"] {
        match vec3(inst, name) {
            Some(v) => [v.x, v.y, v.z].iter().for_each(|c| eat(&c.to_le_bytes())),
            None => eat(&[0]),
        }
    }
    Some(h)
}

const MAGIC: &[u8; 4] = b"PLUS";

fn encode(shape: Option<&Triangles>) -> Vec<u8> {
    let mut out = MAGIC.to_vec();
    let Some(t) = shape else {
        out.push(0);
        return out;
    };
    out.push(1);
    for n in [t.positions.len(), t.normals.len(), t.uvs.len(), t.corners.len()] {
        out.extend((n as u32).to_le_bytes());
    }
    let floats = t.positions.iter().flatten().chain(t.normals.iter().flatten()).chain(t.uvs.iter().flatten());
    for f in floats {
        out.extend(f.to_le_bytes());
    }
    for c in &t.corners {
        out.extend(c.to_le_bytes());
    }
    out
}

/// A shape as [`encode`] wrote it: `Some(None)` for a union that couldn't
/// be rebuilt, `None` for a damaged file.
fn decode(bytes: &[u8]) -> Option<Option<Triangles>> {
    let rest = bytes.strip_prefix(MAGIC)?;
    let (&kind, rest) = rest.split_first()?;
    if kind == 0 {
        return rest.is_empty().then_some(None);
    }
    let words: Vec<[u8; 4]> = rest.chunks_exact(4).map(|w| [w[0], w[1], w[2], w[3]]).collect();
    if words.len() * 4 != rest.len() || words.len() < 4 {
        return None;
    }
    let count = |i: usize| u32::from_le_bytes(words[i]) as usize;
    let (p, n, u, c) = (count(0), count(1), count(2), count(3));
    if 4 + p * 3 + n * 3 + u * 2 + c != words.len() || c % 3 != 0 || [n, u].iter().any(|&k| k != 0 && k != p)
    {
        return None;
    }
    let mut at = 4;
    let mut floats = |k: usize| {
        let out: Vec<f32> = words[at..at + k].iter().map(|w| f32::from_le_bytes(*w)).collect();
        at += k;
        out
    };
    let positions = floats(p * 3);
    let normals = floats(n * 3);
    let uvs = floats(u * 2);
    let corners: Vec<u32> = words[at..].iter().map(|w| u32::from_le_bytes(*w)).collect();
    if corners.iter().any(|&i| i as usize >= p) {
        return None;
    }
    Some(Some(Triangles {
        positions: positions.chunks_exact(3).map(|v| [v[0], v[1], v[2]]).collect(),
        normals: normals.chunks_exact(3).map(|v| [v[0], v[1], v[2]]).collect(),
        uvs: uvs.chunks_exact(2).map(|v| [v[0], v[1]]).collect(),
        corners,
    }))
}

fn is_union(inst: &Instance) -> bool {
    matches!(inst.class.as_str(), "UnionOperation" | "NegateOperation" | "PartOperation")
}

/// `inst`'s shape in its own space at its current size.
fn solid(inst: &Instance, depth: u32) -> Option<Solid> {
    if depth > DEEPEST {
        return None;
    }
    let size = vec3(inst, "Size")?;
    let scale = stretched(inst, size);
    let made = graphics(inst)
        .map(|t| vec![triangles(&t, V3::new(1.0, 1.0, 1.0))])
        .or_else(|| bytes(inst, &["ChildData2", "ChildData"]).and_then(|b| from_child_data(b, depth)))
        .or_else(|| {
            let pieces = meshes::union_pieces(physics_bytes(inst)?)?;
            Some(pieces.iter().map(|t| triangles(t, V3::new(1.0, 1.0, 1.0))).collect())
        });
    match made {
        Some(pieces) => {
            Some(pieces.into_iter().map(|p| csg::transform(p, scale, &Frame::IDENTITY)).collect())
        }
        None if inst.class.as_str() == "NegateOperation" => Some(vec![csg::block(size, &Frame::IDENTITY)]),
        None => None,
    }
}

fn from_child_data(data: &[u8], depth: u32) -> Option<Solid> {
    let dom = crate::read_dom(data).ok()?;
    let children: Vec<&Instance> = dom.root().children().iter().filter_map(|r| dom.get_by_ref(*r)).collect();
    let negative = |i: &Instance| i.class.as_str() == "NegateOperation";
    let keep: Solid =
        children.iter().filter(|i| !negative(i)).filter_map(|i| piece(i, depth)).flatten().collect();
    if keep.is_empty() {
        return None;
    }
    let cut: Solid =
        children.iter().filter(|i| negative(i)).filter_map(|i| piece(i, depth)).flatten().collect();
    let mut out = Vec::new();
    let mut count = 0;
    for p in keep {
        let p = csg::subtract_all(p, &cut);
        count += p.len();
        if count > MOST {
            return None;
        }
        if !p.is_empty() {
            out.push(p);
        }
    }
    (!out.is_empty()).then_some(out)
}

/// One of a union's parts, placed in the union's space.
fn piece(inst: &Instance, depth: u32) -> Option<Solid> {
    let class = inst.class.as_str();
    let at = frame(inst);
    if matches!(class, "UnionOperation" | "NegateOperation" | "PartOperation") {
        let local = solid(inst, depth + 1)?;
        return Some(local.into_iter().map(|p| csg::transform(p, V3::new(1.0, 1.0, 1.0), &at)).collect());
    }
    let size = vec3(inst, "Size")?;
    if class == "MeshPart" {
        let scale = stretched(inst, size);
        return Some(match physics_bytes(inst).and_then(meshes::union_pieces) {
            Some(pieces) => pieces
                .iter()
                .map(|t| triangles(t, scale))
                .map(|p| csg::transform(p, V3::new(1.0, 1.0, 1.0), &at))
                .collect(),
            None => vec![csg::block(size, &at)],
        });
    }
    let shape = match class {
        "WedgePart" => 3,
        "CornerWedgePart" => 4,
        _ => match inst.properties.get(&"Shape".into()) {
            Some(Variant::Enum(e)) => e.to_u32(),
            _ => 1,
        },
    };
    Some(vec![match shape {
        0 => csg::ball(size, &at),
        2 => csg::cylinder(size, &at),
        3 => csg::wedge(size, &at),
        4 => csg::corner_wedge(size, &at),
        _ => csg::block(size, &at),
    }])
}

fn triangles(t: &Triangles, scale: V3) -> Vec<Polygon> {
    let positions: Vec<V3> = t.positions.iter().map(|p| V3::from_f32(*p)).collect();
    let normals: Vec<V3> = t.normals.iter().map(|n| V3::from_f32(*n)).collect();
    let normals = (normals.len() == positions.len()).then_some(&normals[..]);
    csg::from_triangles(&positions, normals, &t.corners, scale, &Frame::IDENTITY)
}

fn to_triangles(polys: &[Polygon]) -> Option<Triangles> {
    let mut t = Triangles::default();
    for p in polys {
        let start = t.positions.len() as u32;
        for v in &p.vertices {
            t.positions.push(v.pos.to_f32());
            t.normals.push(v.normal.to_f32());
        }
        for i in 1..p.vertices.len() as u32 - 1 {
            t.corners.extend([start, start + i, start + i + 1]);
        }
    }
    (!t.is_empty()).then_some(t)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two copies of a cup (a block with a block cut from its top) and a
    /// bigger one, saved as the parts they were made of.
    fn cups() -> WeakDom {
        use rbx_dom_weak::InstanceBuilder;
        use rbx_dom_weak::types::{CFrame, Matrix3, Vector3};
        let binary = |dom: &WeakDom| {
            let mut out = Vec::new();
            rbx_binary::to_writer(&mut out, dom, dom.root().children()).unwrap();
            out
        };
        let block = |size: Vector3, y: f32| {
            InstanceBuilder::new("Part")
                .with_property("Size", size)
                .with_property("CFrame", CFrame::new(Vector3::new(0.0, y, 0.0), Matrix3::identity()))
        };
        let hole = binary(&WeakDom::new(
            InstanceBuilder::new("DataModel").with_child(block(Vector3::new(2.0, 2.0, 2.0), 0.0)),
        ));
        let parts = binary(&WeakDom::new(
            InstanceBuilder::new("DataModel").with_child(block(Vector3::new(4.0, 4.0, 4.0), 0.0)).with_child(
                InstanceBuilder::new("NegateOperation")
                    .with_property("Size", Vector3::new(2.0, 2.0, 2.0))
                    .with_property("CFrame", CFrame::new(Vector3::new(0.0, 2.0, 0.0), Matrix3::identity()))
                    .with_property("ChildData", Variant::BinaryString(hole.into())),
            ),
        ));
        let cup = |size: f32| {
            InstanceBuilder::new("UnionOperation")
                .with_property("Size", Vector3::new(size, size, size))
                .with_property("InitialSize", Vector3::new(4.0, 4.0, 4.0))
                .with_property("ChildData", Variant::BinaryString(parts.clone().into()))
        };
        WeakDom::new(InstanceBuilder::new("DataModel").with_child(
            InstanceBuilder::new("Workspace").with_child(cup(4.0)).with_child(cup(4.0)).with_child(cup(8.0)),
        ))
    }

    #[test]
    fn a_shape_comes_back_from_its_cache_file_as_it_went_in() {
        let t = Triangles {
            positions: vec![[0.0, 1.0, 2.0], [3.0, 4.0, 5.0], [6.0, 7.0, 8.5]],
            normals: vec![[0.0, 1.0, 0.0]; 3],
            uvs: Vec::new(),
            corners: vec![0, 1, 2],
        };
        assert_eq!(decode(&encode(Some(&t))), Some(Some(t.clone())));
        assert_eq!(decode(&encode(None)), Some(None), "a union that couldn't be rebuilt is kept too");
        let mut bad = encode(Some(&t));
        bad.truncate(bad.len() - 4);
        assert_eq!(decode(&bad), None, "a cut-off file is made again");
        let mut wrong = encode(Some(&t));
        let last = wrong.len() - 4;
        wrong[last..].copy_from_slice(&9u32.to_le_bytes());
        assert_eq!(decode(&wrong), None, "a corner past the end is made again");
    }

    #[test]
    fn every_union_in_a_file_is_rebuilt_once_and_kept() {
        let dom = cups();
        let unions: Vec<&Instance> = dom.descendants().filter(|i| i.class == "UnionOperation").collect();
        assert_eq!(unions.len(), 3);
        assert_eq!(key(unions[0]), key(unions[1]), "copies are worked out once");
        assert_ne!(key(unions[0]), key(unions[2]), "a bigger one is its own");
        let dir = std::env::temp_dir().join(format!("union-shapes-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        set_shape_cache(Some(dir.clone()));
        let first = Rebuilt::all_in(&dom);
        for inst in &unions {
            assert_eq!(first.shape(inst), from_parts(inst), "{}", inst.name);
        }
        assert!(first.shape(unions[0]).is_some());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2, "one file for each different union");
        // Opened again, the shapes come from the files.
        let again = Rebuilt::all_in(&dom);
        for inst in &unions {
            assert_eq!(again.shape(inst), first.shape(inst));
        }
        set_shape_cache(None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
