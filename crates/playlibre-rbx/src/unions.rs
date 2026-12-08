//! A union's shape rebuilt from what the file keeps of it: its drawn
//! shape, the parts it was made from, or its collision pieces.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use rbx_dom_weak::types::Variant;
use rbx_dom_weak::{Instance, WeakDom};

use crate::csg::{self, Frame, Polygon, V3};
use crate::meshes::{self, Triangles};

const DEEPEST: u32 = 8;
const MOST: usize = 200_000;

thread_local! {
    /// The sides round parts are made with while rebuilding a union.
    static ROUND_SIDES: std::cell::Cell<usize> = const { std::cell::Cell::new(32) };
}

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

pub fn graphics_bytes(inst: &Instance) -> Option<&[u8]> {
    bytes(inst, &["MeshData", "MeshData2"])
}

/// The collision pieces kept in the file.
pub fn physics_bytes(inst: &Instance) -> Option<&[u8]> {
    bytes(inst, &["PhysicsData", "PhysicalConfigData"])
}

/// The parts the union was made from, as a file of their own.
fn child_bytes(inst: &Instance) -> Option<&[u8]> {
    bytes(inst, &["ChildData2", "ChildData"])
}

/// The shape rebuilt from the parts the union was made from, in its own
/// space at its current size.
pub fn from_parts(inst: &Instance, find: Find) -> Option<Triangles> {
    from_parts_in(inst, child_bytes(inst)?, find)
}

/// The shape rebuilt from `data`, a file of the parts `inst` was made
/// from (its own, or its saved asset's), in its own space at its size.
pub fn from_parts_in(inst: &Instance, data: &[u8], find: Find) -> Option<Triangles> {
    let size = vec3(inst, "Size")?;
    // Many round parts cut by many others can split into more pieces than
    // are kept: rounder first, then coarser until it fits.
    let pieces = [32, 16, 8].into_iter().find_map(|sides| {
        ROUND_SIDES.set(sides);
        let made = from_child_data(data, 0, find);
        ROUND_SIDES.set(32);
        made
    })?;
    let scale = stretched(inst, size);
    let polys: Vec<Polygon> =
        pieces.into_iter().flat_map(|p| csg::transform(p, scale, &Frame::IDENTITY)).collect();
    to_triangles(&polys)
}

/// Finds the file saved for an asset number (see [`read_saved`]).
pub type Find<'a> = &'a (dyn Fn(&str) -> Option<Vec<u8>> + Sync);

/// Finds nothing: for files opened with nothing saved beside them.
#[cfg(test)]
fn find_nothing(_: &str) -> Option<Vec<u8>> {
    None
}

/// The file saved for asset number `id` in `dir`: `id`, `id.rbxm` or `id.rbxmx`.
pub fn read_saved(dir: &Path, id: &str) -> Option<Vec<u8>> {
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    ["", ".rbxm", ".rbxmx"].iter().find_map(|e| std::fs::read(dir.join(format!("{id}{e}"))).ok())
}

/// The asset number a published union keeps its shape under.
pub fn online_number(inst: &Instance) -> Option<String> {
    ["AssetId", "Content"].iter().find_map(|n| {
        let url = match inst.properties.get(&(*n).into()) {
            Some(Variant::ContentId(c)) => c.as_str().to_owned(),
            Some(Variant::Content(c)) => c.as_uri()?.to_owned(),
            Some(Variant::String(s)) => s.clone(),
            _ => return None,
        };
        crate::asset_number(&url)
    })
}

/// What a union's asset holds: as served, a model file with one instance
/// carrying the union's drawn shape, collision pieces and parts (or just
/// the drawn shape on its own).
#[derive(Debug, Default, Clone)]
pub struct Asset {
    pub mesh: Option<Vec<u8>>,
    pub physics: Option<Vec<u8>>,
    pub children: Option<Vec<u8>>,
}

/// Reads a union's asset file.
pub fn read_asset(data: &[u8]) -> Option<Asset> {
    if data.starts_with(b"CSG") {
        return Some(Asset { mesh: Some(data.to_vec()), ..Asset::default() });
    }
    let dom = crate::read_dom(data).ok()?;
    dom.descendants().find_map(|i| {
        let asset = Asset {
            mesh: bytes(i, &["MeshData", "MeshData2"]).map(<[u8]>::to_vec),
            physics: physics_bytes(i).map(<[u8]>::to_vec),
            children: child_bytes(i).map(<[u8]>::to_vec),
        };
        (asset.mesh.is_some() || asset.children.is_some()).then_some(asset)
    })
}

/// The asset saved for a published union, if there is one.
pub fn saved_asset(inst: &Instance, find: Find) -> Option<Asset> {
    read_asset(&find(&online_number(inst)?)?)
}

/// A published union's shape from its saved asset: its drawn shape, or
/// else the parts it was made from.
pub fn from_asset(inst: &Instance, asset: &Asset, find: Find) -> Option<Triangles> {
    asset
        .mesh
        .as_deref()
        .and_then(meshes::union_graphics)
        .or_else(|| from_parts_in(inst, asset.children.as_deref()?, find))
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
    /// The shapes as .obj text with their file names, made once for all
    /// the copies of a union.
    texts: HashMap<u64, Option<(String, String)>>,
}

impl Rebuilt {
    pub fn all_in(dom: &WeakDom, find: Find) -> Self {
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
                                // A shape made with a saved asset (a union inside
                                // it that keeps its shape online) isn't kept: it
                                // changes once that asset is saved.
                                let asked = AtomicBool::new(false);
                                let tracked = |id: &str| {
                                    asked.store(true, Ordering::Relaxed);
                                    find(id)
                                };
                                let shape = from_parts(inst, &tracked);
                                if let Some(file) = &file
                                    && !asked.load(Ordering::Relaxed)
                                {
                                    keep(file, &encode(shape.as_ref()));
                                }
                                shape
                            }
                        };
                    // Its text too, here rather than one by one as the file's instances are made.
                    let text = shape.as_ref().map(named_obj);
                    done.push((key, shape, text));
                }
                done
            };
            let helpers: Vec<_> = (1..workers).map(|_| scope.spawn(work)).collect();
            let mut done = work();
            for helper in helpers {
                // A helper that fell over leaves its unions to be rebuilt
                // one by one when they're asked for.
                if let Ok(more) = helper.join() {
                    done.extend(more);
                }
            }
            done
        });
        let mut rebuilt = Self::default();
        for (key, shape, text) in shapes {
            rebuilt.shapes.insert(key, shape);
            rebuilt.texts.insert(key, text);
        }
        rebuilt
    }

    /// [`Rebuilt::shape`] as .obj text, and the file name for it.
    pub fn obj(&mut self, inst: &Instance, find: Find) -> Option<(String, String)> {
        let key = key(inst)?;
        if let Some(text) = self.texts.get(&key) {
            return text.clone();
        }
        let text = self.shape(inst, find).as_ref().map(named_obj);
        self.texts.insert(key, text.clone());
        text
    }

    /// `inst`'s shape rebuilt from its parts, as [`from_parts`].
    pub fn shape(&self, inst: &Instance, find: Find) -> Option<Triangles> {
        match key(inst).and_then(|k| self.shapes.get(&k)) {
            Some(shape) => shape.clone(),
            None => from_parts(inst, find),
        }
    }
}

/// Every drawn shape kept in a file (see [`graphics`]) as .obj text with
/// its file name, worked out on every core before the file's instances
/// are made: for a big game's hundreds of unions, reading them and
/// writing them out as text took most of the time to open it.
#[derive(Default)]
pub struct Drawn {
    /// By where the shape's bytes are in the file, so copies sharing them are done once.
    made: HashMap<(usize, usize), Option<(String, String)>>,
}

impl Drawn {
    pub fn all_in(dom: &WeakDom) -> Self {
        let mut seen = std::collections::HashSet::new();
        let wanted: Vec<&[u8]> = dom
            .descendants()
            .filter(|i| is_union(i))
            .filter_map(graphics_bytes)
            .filter(|b| seen.insert((b.as_ptr() as usize, b.len())))
            .collect();
        let made = on_every_core(&wanted, |b| meshes::union_graphics(b).as_ref().map(named_obj));
        Self { made: wanted.iter().map(|b| (b.as_ptr() as usize, b.len())).zip(made).collect() }
    }

    /// `inst`'s drawn shape as .obj text and the file name for it.
    pub fn get(&self, inst: &Instance) -> Option<(String, String)> {
        let b = graphics_bytes(inst)?;
        match self.made.get(&(b.as_ptr() as usize, b.len())) {
            Some(made) => made.clone(),
            None => graphics(inst).as_ref().map(named_obj),
        }
    }
}

/// A union's shape as .obj text, and the file name for it.
fn named_obj(shape: &Triangles) -> (String, String) {
    let text = shape.to_obj();
    let name = meshes::file_name("union", &text);
    (text, name)
}

/// `work` done on each of `items`, shared out over the computer's cores,
/// the answers in the same order. An item whose work fell over is done
/// again here, so a crash still reaches the caller's guard.
fn on_every_core<T: Sync, R: Send>(items: &[T], work: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let workers = std::thread::available_parallelism().map_or(1, |n| n.get()).min(items.len());
    if workers <= 1 {
        return items.iter().map(&work).collect();
    }
    let next = std::sync::atomic::AtomicUsize::new(0);
    let mut answers: Vec<Option<R>> = std::thread::scope(|scope| {
        let worker = || {
            let mut done = Vec::new();
            loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some(item) = items.get(i) else { break };
                done.push((i, work(item)));
            }
            done
        };
        let helpers: Vec<_> = (1..workers).map(|_| scope.spawn(worker)).collect();
        let mut answers: Vec<Option<R>> = (0..items.len()).map(|_| None).collect();
        for (i, r) in worker() {
            answers[i] = Some(r);
        }
        for helper in helpers {
            if let Ok(done) = helper.join() {
                for (i, r) in done {
                    answers[i] = Some(r);
                }
            }
        }
        answers
    });
    answers.iter_mut().zip(items).map(|(a, item)| a.take().unwrap_or_else(|| work(item))).collect()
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
const SHAPE_VERSION: u64 = 3;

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
    let words: Vec<[u8; 4]> = rest.as_chunks::<4>().0.to_vec();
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
        positions: positions.as_chunks::<3>().0.to_vec(),
        normals: normals.as_chunks::<3>().0.to_vec(),
        uvs: uvs.as_chunks::<2>().0.to_vec(),
        corners,
    }))
}

/// The fullest copy of each union shape in a file, found by its asset
/// number or by its size and mass (the same shape, published or not, has
/// the same). Copies of a union can each keep a different part of it: a
/// model saved with a box for collision keeps no shape at all, while the
/// same union elsewhere keeps the parts it was made from.
#[derive(Default)]
pub struct Copies {
    by_number: HashMap<String, (u64, rbx_dom_weak::types::Ref)>,
    by_mass: HashMap<String, (u64, rbx_dom_weak::types::Ref)>,
}

/// A union's size and mass, which only the same shape shares.
fn mass_print(inst: &Instance) -> Option<String> {
    let initial = vec3(inst, "InitialSize")?;
    let centre = vec3(inst, "UnscaledCofm")?;
    let diagonal = vec3(inst, "UnscaledVolInertiaDiags")?;
    let off = vec3(inst, "UnscaledVolInertiaOffDiags").unwrap_or(V3::new(0.0, 0.0, 0.0));
    if diagonal.x == 0.0 && diagonal.y == 0.0 && diagonal.z == 0.0 {
        return None;
    }
    let round =
        |v: V3| [v.x, v.y, v.z].map(|n| if n.abs() < 1e-6 { "0".to_owned() } else { format!("{n:.4e}") });
    Some(format!("{:?}{:?}{:?}{:?}", round(initial), round(centre), round(diagonal), round(off)))
}

impl Copies {
    pub fn all_in(dom: &WeakDom) -> Self {
        let mut copies = Self::default();
        for inst in dom.descendants().filter(|i| is_union(i)) {
            let score = if graphics(inst).is_some() {
                3u64 << 32
            } else if child_bytes(inst).is_some() {
                2 << 32
            } else {
                physics_bytes(inst)
                    .filter(|b| meshes::union_pieces(b).is_some())
                    .map_or(0, |b| (1 << 32) + b.len() as u64)
            };
            if score == 0 {
                continue;
            }
            let keep = |map: &mut HashMap<String, (u64, rbx_dom_weak::types::Ref)>, key: String| {
                let entry = map.entry(key).or_insert((score, inst.referent()));
                if score > entry.0 {
                    *entry = (score, inst.referent());
                }
            };
            if let Some(number) = online_number(inst) {
                keep(&mut copies.by_number, number);
            }
            if let Some(print) = mass_print(inst) {
                keep(&mut copies.by_mass, print);
            }
        }
        copies
    }

    /// The fullest copy of `inst`'s shape that isn't `inst` itself, and
    /// keeps more of it.
    pub fn best<'d>(&self, dom: &'d WeakDom, inst: &Instance) -> Option<&'d Instance> {
        let mut found = [
            online_number(inst).and_then(|n| self.by_number.get(&n)),
            mass_print(inst).and_then(|p| self.by_mass.get(&p)),
        ];
        found.sort_by_key(|f| std::cmp::Reverse(f.map_or(0, |f| f.0)));
        found.into_iter().flatten().find(|f| f.1 != inst.referent()).and_then(|f| dom.get_by_ref(f.1))
    }
}

fn is_union(inst: &Instance) -> bool {
    matches!(inst.class.as_str(), "UnionOperation" | "NegateOperation" | "PartOperation")
}

/// `inst`'s shape in its own space at its current size: its drawn shape,
/// its parts, its saved asset, or its collision pieces.
fn solid(inst: &Instance, depth: u32, find: Find) -> Option<Solid> {
    if depth > DEEPEST {
        return None;
    }
    let size = vec3(inst, "Size")?;
    let scale = stretched(inst, size);
    let asset = std::cell::OnceCell::new();
    let asset = || asset.get_or_init(|| saved_asset(inst, find).unwrap_or_default());
    let one = V3::new(1.0, 1.0, 1.0);
    let made = graphics(inst)
        .map(|t| vec![triangles(&t, one)])
        .or_else(|| child_bytes(inst).and_then(|b| from_child_data(b, depth, find)))
        .or_else(|| meshes::union_graphics(asset().mesh.as_deref()?).map(|t| vec![triangles(&t, one)]))
        .or_else(|| from_child_data(asset().children.as_deref()?, depth, find))
        .or_else(|| {
            let physics = asset().physics.as_deref().or_else(|| physics_bytes(inst))?;
            let pieces = meshes::union_pieces(physics)?;
            Some(pieces.iter().map(|t| triangles(t, one)).collect())
        });
    match made {
        Some(pieces) => {
            Some(pieces.into_iter().map(|p| csg::transform(p, scale, &Frame::IDENTITY)).collect())
        }
        None if inst.class.as_str() == "NegateOperation" => Some(vec![csg::block(size, &Frame::IDENTITY)]),
        None => None,
    }
}

fn from_child_data(data: &[u8], depth: u32, find: Find) -> Option<Solid> {
    let dom = crate::read_dom(data).ok()?;
    let children: Vec<&Instance> = dom.root().children().iter().filter_map(|r| dom.get_by_ref(*r)).collect();
    let negative = |i: &Instance| i.class.as_str() == "NegateOperation";
    let keep: Solid =
        children.iter().filter(|i| !negative(i)).filter_map(|i| piece(i, depth, find)).flatten().collect();
    if keep.is_empty() {
        return None;
    }
    let cut: Solid =
        children.iter().filter(|i| negative(i)).filter_map(|i| piece(i, depth, find)).flatten().collect();
    let out = if keep.len() > 1 && !cut.is_empty() {
        vec![csg::subtract_from_all(keep, &cut)]
    } else {
        keep.into_iter().map(|p| csg::subtract_all(p, &cut)).collect::<Solid>()
    };
    let out: Solid = out.into_iter().filter(|p| !p.is_empty()).collect();
    if out.iter().map(Vec::len).sum::<usize>() > MOST {
        return None;
    }
    (!out.is_empty()).then_some(out)
}

/// One of a union's parts, placed in the union's space.
fn piece(inst: &Instance, depth: u32, find: Find) -> Option<Solid> {
    let class = inst.class.as_str();
    let at = frame(inst);
    if is_union(inst) {
        let local = solid(inst, depth + 1, find)?;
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
        2 => csg::cylinder_with(size, &at, ROUND_SIDES.get()),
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

/// The asset numbers of the union shapes `dom` keeps only online (unions
/// with neither a drawn shape nor parts that rebuild them in the file,
/// nested ones included) that `find` has no file for yet, each once.
pub fn online_shapes(dom: &WeakDom, find: Find) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    online_in(dom, find, 0, &mut seen, &mut out);
    out
}

/// Adds to `out` what [`online_shapes`] lists for `dom`. True when some
/// union in it can't be rebuilt even once those are saved, so whatever
/// it is part of needs its own saved shape.
fn online_in(
    dom: &WeakDom,
    find: Find,
    depth: u32,
    seen: &mut std::collections::HashSet<String>,
    out: &mut Vec<String>,
) -> bool {
    if depth > DEEPEST {
        return true;
    }
    let inside = |data: &[u8], seen: &mut _, out: &mut _| match crate::read_dom(data) {
        Ok(parts) => !online_in(&parts, find, depth + 1, seen, out),
        Err(_) => false,
    };
    let mut stuck = false;
    for inst in dom.descendants().filter(|i| is_union(i)) {
        if graphics(inst).is_some() || child_bytes(inst).is_some_and(|d| inside(d, seen, out)) {
            continue;
        }
        let Some(id) = online_number(inst) else {
            stuck |= inst.class.as_str() != "NegateOperation";
            continue;
        };
        if !seen.insert(id.clone()) {
            continue;
        }
        match find(&id).and_then(|b| read_asset(&b)) {
            Some(Asset { mesh: Some(_), .. }) => {}
            Some(Asset { children: Some(data), .. }) => stuck |= !inside(&data, seen, out),
            Some(_) => stuck = true,
            None => out.push(id),
        }
    }
    stuck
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
        let first = Rebuilt::all_in(&dom, &find_nothing);
        for inst in &unions {
            assert_eq!(first.shape(inst, &find_nothing), from_parts(inst, &find_nothing), "{}", inst.name);
        }
        assert!(first.shape(unions[0], &find_nothing).is_some());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2, "one file for each different union");
        // Opened again, the shapes come from the files.
        let again = Rebuilt::all_in(&dom, &find_nothing);
        for inst in &unions {
            assert_eq!(again.shape(inst, &find_nothing), first.shape(inst, &find_nothing));
        }
        set_shape_cache(None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_union_saved_without_its_shape_takes_it_from_a_copy() {
        use rbx_dom_weak::InstanceBuilder;
        use rbx_dom_weak::types::Vector3;
        let mut dom = cups();
        let full = dom.descendants().find(|i| i.class == "UnionOperation").unwrap().referent();
        let mass = |b: InstanceBuilder| {
            b.with_property("InitialSize", Vector3::new(4.0, 4.0, 4.0))
                .with_property("UnscaledCofm", Vector3::new(0.0, -0.25, 0.0))
                .with_property("UnscaledVolInertiaDiags", Vector3::new(9.0, 8.0, 9.0))
        };
        let ws = dom.root().children()[0];
        let props: Vec<_> = dom.get_by_ref(full).unwrap().properties.clone().into_iter().collect();
        let mut with_mass = mass(InstanceBuilder::new("UnionOperation"));
        for (k, v) in props {
            if k.as_str() != "InitialSize" {
                with_mass = with_mass.with_property(k, v);
            }
        }
        let copy = dom.insert(ws, with_mass);
        let bare = dom.insert(
            ws,
            mass(InstanceBuilder::new("UnionOperation")).with_property("Size", Vector3::new(2.0, 2.0, 2.0)),
        );
        let other = dom.insert(
            ws,
            InstanceBuilder::new("UnionOperation")
                .with_property("Size", Vector3::new(2.0, 2.0, 2.0))
                .with_property("InitialSize", Vector3::new(4.0, 4.0, 4.0))
                .with_property("UnscaledCofm", Vector3::new(0.0, 0.25, 0.0))
                .with_property("UnscaledVolInertiaDiags", Vector3::new(9.0, 8.0, 9.0)),
        );
        let copies = Copies::all_in(&dom);
        let found = copies.best(&dom, dom.get_by_ref(bare).unwrap()).map(Instance::referent);
        assert_eq!(found, Some(copy), "the same size and mass");
        assert!(copies.best(&dom, dom.get_by_ref(other).unwrap()).is_none(), "another shape");
        assert!(copies.best(&dom, dom.get_by_ref(copy).unwrap()).is_none(), "never itself");
    }

    #[test]
    fn a_ring_cut_from_many_round_parts_is_rebuilt() {
        use rbx_dom_weak::InstanceBuilder;
        use rbx_dom_weak::types::{CFrame, Enum, Matrix3, Vector3};
        let binary = |dom: &WeakDom| {
            let mut out = Vec::new();
            rbx_binary::to_writer(&mut out, dom, dom.root().children()).unwrap();
            out
        };
        let disc = |size: Vector3, turn: f32| {
            let (s, c) = turn.sin_cos();
            let m =
                Matrix3::new(Vector3::new(c, 0.0, s), Vector3::new(0.0, 1.0, 0.0), Vector3::new(-s, 0.0, c));
            let at = Vector3::new(8.0 * (1.0 - c), 0.0, 8.0 * s);
            InstanceBuilder::new("Part")
                .with_property("Size", size)
                .with_property("Shape", Enum::from_u32(2))
                .with_property("CFrame", CFrame::new(at, m))
        };
        let mut parts = InstanceBuilder::new("DataModel");
        for i in 0..24 {
            let turn = i as f32 / 23.0 * std::f32::consts::FRAC_PI_2;
            let hole = binary(&WeakDom::new(
                InstanceBuilder::new("DataModel").with_child(disc(Vector3::new(4.0, 13.6, 13.6), 0.0)),
            ));
            let (s, c) = turn.sin_cos();
            parts = parts.with_child(disc(Vector3::new(2.4, 16.0, 16.0), turn)).with_child(
                InstanceBuilder::new("NegateOperation")
                    .with_property("Size", Vector3::new(4.0, 13.6, 13.6))
                    .with_property(
                        "CFrame",
                        CFrame::new(
                            Vector3::new(8.0 * (1.0 - c), 0.0, 8.0 * s),
                            Matrix3::new(
                                Vector3::new(c, 0.0, s),
                                Vector3::new(0.0, 1.0, 0.0),
                                Vector3::new(-s, 0.0, c),
                            ),
                        ),
                    )
                    .with_property("ChildData", Variant::BinaryString(hole.into())),
            );
        }
        let data = binary(&WeakDom::new(parts));
        let dom = WeakDom::new(
            InstanceBuilder::new("DataModel").with_child(
                InstanceBuilder::new("UnionOperation")
                    .with_property("Size", Vector3::new(16.0, 16.0, 16.0))
                    .with_property("ChildData", Variant::BinaryString(data.into())),
            ),
        );
        let arc = dom.descendants().find(|i| i.class == "UnionOperation").unwrap();
        let shape = from_parts(arc, &find_nothing).expect("rebuilt");
        assert!(shape.corners.len() / 3 < 100_000, "{} triangles", shape.corners.len() / 3);
    }
}
