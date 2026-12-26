//! Viewport frames: the little 3D pictures GUIs show (item icons and the
//! like). The parts inside a ViewportFrame are drawn as its camera sees
//! them, lit by its Ambient, LightColor and LightDirection, into a picture
//! that is made again only when something in it changes. Pictures are made
//! away from the frame (a detailed one takes tens of milliseconds), and the
//! one before stays up until the new one is ready.

use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex, PoisonError};

use bevy::tasks::{AsyncComputeTaskPool, Task, TaskPool, block_on, poll_once};
use bevy_egui::egui;
use playlibre_engine::mesh_files::{self, Model};
use playlibre_engine::pictures;
use playlibre_instance::{
    CFrame, ClassKind, Color3, EnumValue, InstanceId, InstanceTree, NormalId, PartShape, Property,
    PropertyValue, Rotation, Vec3,
};

/// The most pixels a side of the picture has (bigger frames are scaled up).
const MAX_SIDE: usize = 256;
/// Samples across each pixel, for smooth edges.
const SAMPLES: usize = 3;
/// Frames whose picture went unused this many draws let it go.
const FORGET_AFTER: u64 = 600;
/// Frames shown fainter than this (1 - ImageTransparency) draw nothing.
const FAINT: f32 = 0.05;
/// The most pictures being made at once: the same threads do other work the
/// game waits for.
const AT_ONCE: usize = if cfg!(target_arch = "wasm32") { 1 } else { 4 };

/// A picture being made.
struct Making {
    signature: u64,
    quick: Option<u64>,
    task: Task<egui::ColorImage>,
}

struct Made {
    signature: u64,
    /// The frame's GUI print (see [`crate::gui`]) and the size and picture
    /// downloads it was made with: while these match, nothing inside
    /// changed and the picture is used as it is, without looking at its parts.
    quick: Option<u64>,
    /// None until the first one is ready.
    handle: Option<egui::TextureHandle>,
    making: Option<Making>,
    used: u64,
}

struct Picture {
    size: [usize; 2],
    pixels: Vec<u8>,
}

#[derive(Default)]
struct Files {
    seen: pictures::Seen,
    models: HashMap<String, Option<Arc<Model>>>,
    pictures: HashMap<String, Option<Arc<Picture>>>,
}

static FILES: Mutex<Option<Files>> = Mutex::new(None);

thread_local! {
    static MADE: RefCell<(u64, HashMap<InstanceId, Made>)> = RefCell::new((0, HashMap::new()));
}

fn files<T>(f: impl FnOnce(&mut Files) -> T) -> T {
    let mut files = FILES.lock().unwrap_or_else(PoisonError::into_inner);
    let files = files.get_or_insert_default();
    match files.seen.check() {
        pictures::Forget::All => {
            files.models.clear();
            files.pictures.clear();
        }
        pictures::Forget::Missing => {
            files.models.retain(|_, m| m.is_some());
            files.pictures.retain(|_, p| p.is_some());
        }
        pictures::Forget::Nothing => {}
    }
    f(files)
}

fn model(name: &str) -> Option<Arc<Model>> {
    if let Some(known) = files(|f| f.models.get(name).cloned()) {
        return known;
    }
    let model = mesh_files::load(name).map(Arc::new);
    files(|f| f.models.insert(name.to_owned(), model.clone()));
    model
}

fn picture(name: &str) -> Option<Arc<Picture>> {
    if let Some(known) = files(|f| f.pictures.get(name).cloned()) {
        return known;
    }
    let picture = pictures::bytes_for(name)
        .and_then(|bytes| pictures::decode_png(&bytes))
        .map(|(size, pixels)| Arc::new(Picture { size, pixels }));
    files(|f| f.pictures.insert(name.to_owned(), picture.clone()));
    picture
}

/// Whether `id` is a ViewportFrame.
pub fn is_viewport(tree: &InstanceTree, id: InstanceId) -> bool {
    tree.extra_text(id, playlibre_script::names::STAND_IN) == Some("ViewportFrame")
}

/// One part to draw: where it is, its size, shape, colour and how see-through.
struct Solid {
    cf: CFrame,
    size: Vec3,
    shape: PartShape,
    colour: Color3,
    alpha: f32,
    model: Option<Arc<Model>>,
    picture: Option<Arc<Picture>>,
}

/// A solid, and the names of its mesh and its picture, still to be found.
struct Unread {
    solid: Solid,
    mesh: String,
    texture: String,
    decal: bool,
}

impl Unread {
    fn read(self) -> Option<Solid> {
        let Self { mut solid, mesh, texture, decal } = self;
        if decal {
            solid.model = Some(quad());
            solid.picture = Some(picture(&texture)?);
            return Some(solid);
        }
        solid.model = (!mesh.is_empty()).then(|| model(&mesh)).flatten();
        solid.picture = (solid.model.is_some() && !texture.is_empty()).then(|| picture(&texture)).flatten();
        Some(solid)
    }
}

/// A square one stud across facing +Z, its picture the right way up.
fn quad() -> Arc<Model> {
    static QUAD: std::sync::OnceLock<Arc<Model>> = std::sync::OnceLock::new();
    QUAD.get_or_init(|| {
        let corners = [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 0.0), (1.0, 1.0), (0.0, 1.0)];
        Arc::new(Model {
            positions: corners.iter().map(|&(u, v)| [u - 0.5, 0.5 - v, 0.0]).collect(),
            normals: vec![[0.0, 0.0, 1.0]; 6],
            uvs: corners.iter().map(|&(u, v)| [u, v]).collect(),
            size: bevy::math::Vec3::ONE,
        })
    })
    .clone()
}

/// Where a decal on `face` of a part at `cf` the size of `size` goes: the
/// square of [`quad`] turned and stretched over that side, just off it.
fn decal_place(cf: CFrame, size: Vec3, face: NormalId) -> (CFrame, Vec3) {
    let (normal, up) = match face {
        NormalId::Right => (Vec3::new(1.0, 0.0, 0.0), Vec3::new(0.0, 1.0, 0.0)),
        NormalId::Left => (Vec3::new(-1.0, 0.0, 0.0), Vec3::new(0.0, 1.0, 0.0)),
        NormalId::Back => (Vec3::new(0.0, 0.0, 1.0), Vec3::new(0.0, 1.0, 0.0)),
        NormalId::Front => (Vec3::new(0.0, 0.0, -1.0), Vec3::new(0.0, 1.0, 0.0)),
        NormalId::Top => (Vec3::new(0.0, 1.0, 0.0), Vec3::new(0.0, 0.0, -1.0)),
        NormalId::Bottom => (Vec3::new(0.0, -1.0, 0.0), Vec3::new(0.0, 0.0, 1.0)),
    };
    let right = up.cross(normal);
    let extent = |a: Vec3| (a.x * size.x).abs() + (a.y * size.y).abs() + (a.z * size.z).abs();
    let lift = extent(normal) / 2.0 + 0.002 * size.x.max(size.y).max(size.z);
    let pos = cf.point_to_world(normal * lift);
    let rot = cf.rot * Rotation { x: right, y: up, z: normal };
    (CFrame::new(pos, rot), Vec3::new(extent(right), extent(up), 1.0))
}

fn extra_color(tree: &InstanceTree, id: InstanceId, key: &str, fallback: Color3) -> Color3 {
    match tree.get_extra(id, key) {
        Ok(Some(PropertyValue::Color3(c))) => c,
        _ => fallback,
    }
}

fn extra_vec3(tree: &InstanceTree, id: InstanceId, key: &str, fallback: Vec3) -> Vec3 {
    match tree.get_extra(id, key) {
        Ok(Some(PropertyValue::Vec3(v))) => v,
        _ => fallback,
    }
}

/// What a frame's picture is made for: the frame, its GUI print (see
/// [`crate::gui`]) and its size in pixels.
#[derive(Clone, Copy)]
pub struct For {
    id: InstanceId,
    print: u64,
    w: usize,
    h: usize,
}

impl For {
    fn quick(&self) -> u64 {
        let mut quick = std::collections::hash_map::DefaultHasher::new();
        (self.print, self.w, self.h, pictures::generation(), pictures::arrivals()).hash(&mut quick);
        quick.finish()
    }
}

/// The picture already made for `what`, if nothing it shows changed since.
pub fn made(what: &For) -> Option<egui::TextureId> {
    let quick = Some(what.quick());
    MADE.with_borrow_mut(|(clock, made)| {
        let m = made.get_mut(&what.id).filter(|m| m.quick == quick)?;
        m.used = *clock;
        m.handle.as_ref().map(egui::TextureHandle::id)
    })
}

/// Puts up the picture of `id` made in the meantime. Returns whether one is
/// being made that is still right for `quick`, and the picture there is.
fn finished(id: InstanceId, quick: Option<u64>, ctx: &egui::Context) -> (bool, Option<egui::TextureId>) {
    MADE.with_borrow_mut(|(_, made)| {
        let Some(m) = made.get_mut(&id) else { return (false, None) };
        if let Some(making) = m.making.take_if(|making| making.task.is_finished())
            && let Some(image) = block_on(poll_once(making.task))
        {
            match &mut m.handle {
                Some(handle) => handle.set(image, egui::TextureOptions::LINEAR),
                None => {
                    let name = format!("viewport:{id:?}");
                    m.handle = Some(ctx.load_texture(name, image, egui::TextureOptions::LINEAR));
                }
            }
            (m.signature, m.quick) = (making.signature, making.quick);
        }
        let going = m.making.as_ref().is_some_and(|making| quick.is_some() && making.quick == quick);
        (going, m.handle.as_ref().map(egui::TextureHandle::id))
    })
}

/// Draws the viewport frame `id` into `rect`.
pub fn draw(painter: &egui::Painter, tree: &InstanceTree, id: InstanceId, rect: egui::Rect) {
    let ppp = painter.ctx().pixels_per_point();
    let w = ((rect.width() * ppp).round() as usize).clamp(1, MAX_SIDE);
    let h = ((rect.height() * ppp).round() as usize).clamp(1, MAX_SIDE);
    if rect.width() < 1.0 || rect.height() < 1.0 {
        return;
    }
    let Some(camera) = tree.find_first_child_of_class(id, ClassKind::Camera).ok().flatten() else { return };
    let cam_cf = CFrame::new(
        tree.get_vec3(camera, Property::Position).unwrap_or_default(),
        Rotation::from_orientation(tree.get_vec3(camera, Property::Orientation).unwrap_or_default()),
    );
    let fov = tree.get_number(camera, Property::FieldOfView).unwrap_or(70.0) as f32;
    let ambient = extra_color(tree, id, "Ambient", Color3::from_rgb8(200, 200, 200));
    let light = extra_color(tree, id, "LightColor", Color3::from_rgb8(140, 140, 140));
    let light_dir = extra_vec3(tree, id, "LightDirection", Vec3::new(-1.0, -1.0, -1.0)).normalize_or_zero();
    let tint = extra_color(tree, id, "ImageColor3", Color3::WHITE);
    let image_alpha = tree.extra_number(id, "ImageTransparency").map_or(1.0, |t| 1.0 - t as f32);
    // A picture this faint can't be seen, so it isn't made: games keep
    // nearly see-through frames full of models around to load them early
    // ("warming" them), and drawing those on the processor took up to a
    // quarter of a second a frame.
    if image_alpha < FAINT {
        return;
    }

    let what = crate::gui::print_of(id).map(|print| For { id, print, w, h });
    let quick = what.map(|what| what.quick());
    let kept = what.as_ref().and_then(made);
    let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
    let to = |v: f32| (v.clamp(0.0, 1.0) * 255.0) as u8;
    let colour = egui::Color32::from_rgba_unmultiplied(to(tint.r), to(tint.g), to(tint.b), to(image_alpha));
    let paint = |texture| {
        painter.with_clip_rect(rect.intersect(painter.clip_rect())).image(texture, rect, uv, colour)
    };
    if let (Some(texture), Some(what)) = (kept, what) {
        crate::gui_pieces::note_look(|| crate::gui_pieces::Look::Models(what, texture));
        paint(texture);
        return;
    }
    // Being made, or still to be made.
    crate::gui_pieces::note_moving();
    painter.ctx().request_repaint();
    let (going, shown) = finished(id, quick, painter.ctx());
    if going || quick.is_some() && MADE.with_borrow(|(_, m)| m.get(&id).is_some_and(|m| m.quick == quick)) {
        if let Some(texture) = shown {
            paint(texture);
        }
        return;
    }
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    (w, h, pictures::generation(), pictures::arrivals()).hash(&mut hasher);
    for v in [cam_cf.pos, tree.get_vec3(camera, Property::Orientation).unwrap_or_default(), light_dir] {
        [v.x, v.y, v.z].map(f32::to_bits).hash(&mut hasher);
    }
    for c in [ambient, light] {
        [c.r, c.g, c.b].map(f32::to_bits).hash(&mut hasher);
    }
    fov.to_bits().hash(&mut hasher);
    let solids = solids_of(tree, id, &mut hasher);
    let signature = hasher.finish();

    MADE.with_borrow_mut(|(clock, made)| {
        *clock += 1;
        let now = *clock;
        // Pictures of frames that went away are let go now and then.
        if now.is_multiple_of(120) {
            made.retain(|_, m| now - m.used < FORGET_AFTER);
        }
        let busy = made.values().filter(|m| m.making.is_some()).count();
        let m =
            made.entry(id).or_insert(Made { signature, quick: None, handle: None, making: None, used: now });
        m.used = now;
        if m.handle.is_some() && m.signature == signature {
            m.quick = quick;
        } else if m.making.is_none() && busy < AT_ONCE {
            let pool = AsyncComputeTaskPool::get_or_init(TaskPool::default);
            let task = pool.spawn(async move {
                let solids: Vec<Solid> = solids.into_iter().filter_map(Unread::read).collect();
                render(&solids, cam_cf, fov, w, h, ambient, light, light_dir)
            });
            m.making = Some(Making { signature, quick, task });
        }
    });
    if let Some(texture) = shown {
        paint(texture);
    }
}

/// The parts inside the frame `id` and the decals on them, noted in `hasher`.
fn solids_of(tree: &InstanceTree, id: InstanceId, hasher: &mut impl Hasher) -> Vec<Unread> {
    let mut solids = Vec::new();
    for part in tree.descendants(id).unwrap_or_default() {
        if !tree.class(part).is_ok_and(|c| c.is_physical()) {
            continue;
        }
        let alpha = 1.0 - tree.get_number(part, Property::Transparency).unwrap_or(0.0) as f32;
        if alpha <= 0.01 {
            continue;
        }
        let pos = tree.get_vec3(part, Property::Position).unwrap_or_default();
        let orientation = tree.get_vec3(part, Property::Orientation).unwrap_or_default();
        let size = tree.get_vec3(part, Property::Size).unwrap_or(Vec3::new(1.0, 1.0, 1.0));
        let size = playlibre_engine::view::drawn_size(tree, part, size);
        let colour = tree.get_color(part, Property::Color).unwrap_or(Color3::from_rgb8(160, 160, 160));
        let shape = match tree.get_enum(part, Property::Shape) {
            Some(EnumValue::Shape(s)) => s,
            _ => PartShape::Block,
        };
        let mesh = tree.get_string(part, Property::MeshId).unwrap_or_default().trim().to_owned();
        let texture = tree.get_string(part, Property::MeshTexture).unwrap_or_default().trim().to_owned();
        for v in [pos, orientation, size] {
            [v.x, v.y, v.z].map(f32::to_bits).hash(hasher);
        }
        [colour.r, colour.g, colour.b, alpha].map(f32::to_bits).hash(hasher);
        (shape as u8, &mesh, &texture).hash(hasher);
        let cf = CFrame::new(pos, Rotation::from_orientation(orientation));
        let solid = Solid { cf, size, shape, colour, alpha, model: None, picture: None };
        solids.push(Unread { solid, mesh, texture, decal: false });
        for &decal in tree.children(part).unwrap_or_default() {
            if tree.class(decal) != Ok(ClassKind::Decal) {
                continue;
            }
            let picture = tree.get_string(decal, Property::Texture).unwrap_or_default().trim().to_owned();
            let alpha = 1.0 - tree.get_number(decal, Property::Transparency).unwrap_or(0.0) as f32;
            if picture.is_empty() || alpha <= 0.01 {
                continue;
            }
            let face = match tree.get_enum(decal, Property::Face) {
                Some(EnumValue::NormalId(face)) => face,
                _ => NormalId::Front,
            };
            (&picture, face as u8, alpha.to_bits()).hash(hasher);
            let (cf, size) = decal_place(cf, size, face);
            let solid =
                Solid { cf, size, shape: PartShape::Block, colour, alpha, model: None, picture: None };
            solids.push(Unread { solid, mesh: String::new(), texture: picture, decal: true });
        }
    }
    solids
}

/// Triangles in a part's own space: corners, their normals and texture spots.
#[derive(Default)]
struct Shape {
    points: Vec<Vec3>,
    normals: Vec<Vec3>,
    uvs: Vec<[f32; 2]>,
}

impl Shape {
    fn flat(&mut self, tri: [Vec3; 3], centre: Vec3) {
        let mut n = (tri[1] - tri[0]).cross(tri[2] - tri[0]).normalize_or_zero();
        let middle = (tri[0] + tri[1] + tri[2]) * (1.0 / 3.0);
        if n.dot(middle - centre) < 0.0 {
            n = n * -1.0;
        }
        for p in tri {
            self.points.push(p);
            self.normals.push(n);
            self.uvs.push([0.0, 0.0]);
        }
    }

    fn smooth(&mut self, tri: [(Vec3, Vec3); 3]) {
        for (p, n) in tri {
            self.points.push(p);
            self.normals.push(n);
            self.uvs.push([0.0, 0.0]);
        }
    }
}

fn v3(a: [f32; 3]) -> Vec3 {
    Vec3::new(a[0], a[1], a[2])
}

fn shape_of(solid: &Solid) -> Shape {
    let size = solid.size;
    let h = size * 0.5;
    let mut out = Shape::default();
    if let Some(model) = &solid.model {
        let safe = Vec3::new(size.x.max(1e-4), size.y.max(1e-4), size.z.max(1e-4));
        for ((p, n), uv) in model.positions.iter().zip(&model.normals).zip(&model.uvs) {
            out.points.push(v3(*p) * size);
            out.normals.push((v3(*n) / safe).normalize_or_zero());
            out.uvs.push(*uv);
        }
        return out;
    }
    match solid.shape {
        PartShape::Block | PartShape::Wedge => {
            let mut v: Vec<Vec3> = (0..8)
                .map(|i| {
                    Vec3::new(
                        if i & 1 == 0 { -h.x } else { h.x },
                        if i & 2 == 0 { -h.y } else { h.y },
                        if i & 4 == 0 { -h.z } else { h.z },
                    )
                })
                .collect();
            if solid.shape == PartShape::Wedge {
                v[2].y = -h.y;
                v[3].y = -h.y;
            }
            let quads = [[0, 1, 3, 2], [4, 6, 7, 5], [0, 4, 5, 1], [2, 3, 7, 6], [0, 2, 6, 4], [1, 5, 7, 3]];
            for q in quads {
                for t in [[q[0], q[1], q[2]], [q[0], q[2], q[3]]] {
                    let tri = t.map(|i| v[i]);
                    if (tri[1] - tri[0]).cross(tri[2] - tri[0]).length() > 1e-6 {
                        out.flat(tri, Vec3::ZERO);
                    }
                }
            }
        }
        PartShape::Cylinder => {
            let n = 64;
            let r = h.y.min(h.z);
            let ring = |i: usize| {
                let (s, c) = (i as f32 / n as f32 * std::f32::consts::TAU).sin_cos();
                Vec3::new(0.0, c, s)
            };
            for i in 0..n {
                let (a, b) = (ring(i), ring(i + 1));
                let at = |x: f32, d: Vec3| Vec3::new(x, d.y * r, d.z * r);
                out.smooth([(at(-h.x, a), a), (at(-h.x, b), b), (at(h.x, b), b)]);
                out.smooth([(at(-h.x, a), a), (at(h.x, b), b), (at(h.x, a), a)]);
                for x in [-h.x, h.x] {
                    out.flat([Vec3::new(x, 0.0, 0.0), at(x, a), at(x, b)], Vec3::ZERO);
                }
            }
        }
        PartShape::Ball => {
            let r = h.x.min(h.y).min(h.z);
            let (rings, segs) = (32, 64);
            let dir = |i: usize, j: usize| {
                let phi = i as f32 / rings as f32 * std::f32::consts::PI;
                let th = j as f32 / segs as f32 * std::f32::consts::TAU;
                Vec3::new(phi.sin() * th.cos(), phi.cos(), phi.sin() * th.sin())
            };
            for i in 0..rings {
                for j in 0..segs {
                    let [a, b, c, d] = [dir(i, j), dir(i, j + 1), dir(i + 1, j + 1), dir(i + 1, j)];
                    out.smooth([(a * r, a), (b * r, b), (c * r, c)]);
                    out.smooth([(a * r, a), (c * r, c), (d * r, d)]);
                }
            }
        }
    }
    out
}

fn sample(picture: &Picture, uv: [f32; 2]) -> [f32; 4] {
    let [w, h] = picture.size;
    let x = (uv[0] - uv[0].floor()) * w as f32 - 0.5;
    let y = (uv[1] - uv[1].floor()) * h as f32 - 0.5;
    let (x0, y0) = (x.floor(), y.floor());
    let (fx, fy) = (x - x0, y - y0);
    let at = |x: f32, y: f32| {
        let x = (x as isize).rem_euclid(w as isize) as usize;
        let y = (y as isize).rem_euclid(h as isize) as usize;
        let o = (y * w + x) * 4;
        [0, 1, 2, 3].map(|k| f32::from(picture.pixels[o + k]) / 255.0)
    };
    let (a, b, c, d) = (at(x0, y0), at(x0 + 1.0, y0), at(x0, y0 + 1.0), at(x0 + 1.0, y0 + 1.0));
    [0, 1, 2, 3].map(|k| {
        let top = a[k] + (b[k] - a[k]) * fx;
        let bottom = c[k] + (d[k] - c[k]) * fx;
        top + (bottom - top) * fy
    })
}

#[allow(clippy::too_many_arguments)]
fn render(
    solids: &[Solid],
    cam: CFrame,
    fov: f32,
    w: usize,
    h: usize,
    ambient: Color3,
    light: Color3,
    light_dir: Vec3,
) -> egui::ColorImage {
    let (sw, sh) = (w * SAMPLES, h * SAMPLES);
    let mut colour = vec![[0.0f32; 4]; sw * sh];
    let mut depth = vec![f32::INFINITY; sw * sh];
    let view = cam.inverse();
    let focal = (sh as f32 * 0.5) / (fov.to_radians() * 0.5).tan().max(0.01);
    let (cx, cy) = (sw as f32 * 0.5, sh as f32 * 0.5);
    let to_light = view.rot.apply(light_dir) * -1.0;
    let mut order: Vec<&Solid> = solids.iter().filter(|s| s.alpha >= 0.99).collect();
    let mut clear: Vec<(f32, &Solid)> =
        solids.iter().filter(|s| s.alpha < 0.99).map(|s| (view.point_to_world(s.cf.pos).z, s)).collect();
    clear.sort_by(|a, b| a.0.total_cmp(&b.0));
    order.extend(clear.into_iter().map(|(_, s)| s));
    for solid in order {
        let shape = shape_of(solid);
        let rot = view.rot * solid.cf.rot;
        let eye: Vec<Vec3> =
            shape.points.iter().map(|&p| view.point_to_world(solid.cf.point_to_world(p))).collect();
        let normals: Vec<Vec3> = shape.normals.iter().map(|&n| rot.apply(n)).collect();
        let opaque = solid.alpha >= 0.99;
        for t in 0..eye.len() / 3 {
            let i = [t * 3, t * 3 + 1, t * 3 + 2];
            let [a, b, c] = i.map(|i| eye[i]);
            if a.z > -0.05 || b.z > -0.05 || c.z > -0.05 {
                continue;
            }
            let project = |p: Vec3| (cx + p.x / -p.z * focal, cy - p.y / -p.z * focal, 1.0 / -p.z);
            let (p0, p1, p2) = (project(a), project(b), project(c));
            let area = (p1.0 - p0.0) * (p2.1 - p0.1) - (p1.1 - p0.1) * (p2.0 - p0.0);
            if area.abs() < 1e-9 {
                continue;
            }
            let x0 = p0.0.min(p1.0).min(p2.0).floor().max(0.0) as usize;
            let x1 = (p0.0.max(p1.0).max(p2.0).ceil() as isize).clamp(0, sw as isize) as usize;
            let y0 = p0.1.min(p1.1).min(p2.1).floor().max(0.0) as usize;
            let y1 = (p0.1.max(p1.1).max(p2.1).ceil() as isize).clamp(0, sh as isize) as usize;
            let [n0, n1, n2] = i.map(|i| normals[i]);
            let [t0, t1, t2] = i.map(|i| shape.uvs[i]);
            for y in y0..y1 {
                for x in x0..x1 {
                    let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                    let w0 = ((p1.0 - px) * (p2.1 - py) - (p1.1 - py) * (p2.0 - px)) / area;
                    let w1 = ((p2.0 - px) * (p0.1 - py) - (p2.1 - py) * (p0.0 - px)) / area;
                    let w2 = 1.0 - w0 - w1;
                    if w0 < 0.0 || w1 < 0.0 || w2 < 0.0 {
                        continue;
                    }
                    let inv = w0 * p0.2 + w1 * p1.2 + w2 * p2.2;
                    let z = 1.0 / inv;
                    let k = y * sw + x;
                    if z >= depth[k] {
                        continue;
                    }
                    let (b0, b1, b2) = (w0 * p0.2 * z, w1 * p1.2 * z, w2 * p2.2 * z);
                    let point = a * b0 + b * b1 + c * b2;
                    let mut normal = (n0 * b0 + n1 * b1 + n2 * b2).normalize_or_zero();
                    if normal.dot(point) > 0.0 {
                        normal = normal * -1.0;
                    }
                    let lit = to_light.dot(normal).max(0.0);
                    let base = match &solid.picture {
                        Some(p) => {
                            let uv = [0, 1].map(|j| t0[j] * b0 + t1[j] * b1 + t2[j] * b2);
                            sample(p, uv)
                        }
                        None => [solid.colour.r, solid.colour.g, solid.colour.b, 1.0],
                    };
                    let al = base[3] * solid.alpha;
                    if al <= 0.01 {
                        continue;
                    }
                    if opaque && al >= 0.99 {
                        depth[k] = z;
                    }
                    let lit = [
                        (base[0] * (ambient.r + light.r * lit)).clamp(0.0, 1.0),
                        (base[1] * (ambient.g + light.g * lit)).clamp(0.0, 1.0),
                        (base[2] * (ambient.b + light.b * lit)).clamp(0.0, 1.0),
                    ];
                    let old = colour[k];
                    colour[k] = [
                        lit[0] * al + old[0] * (1.0 - al),
                        lit[1] * al + old[1] * (1.0 - al),
                        lit[2] * al + old[2] * (1.0 - al),
                        al + old[3] * (1.0 - al),
                    ];
                }
            }
        }
    }
    let mut rgba = vec![0u8; w * h * 4];
    let share = 1.0 / (SAMPLES * SAMPLES) as f32;
    for y in 0..h {
        for x in 0..w {
            let mut sum = [0.0f32; 4];
            for sy in 0..SAMPLES {
                for sx in 0..SAMPLES {
                    let c = colour[(y * SAMPLES + sy) * sw + x * SAMPLES + sx];
                    for k in 0..4 {
                        sum[k] += c[k];
                    }
                }
            }
            let o = (y * w + x) * 4;
            for k in 0..4 {
                rgba[o + k] = (sum[k] * share * 255.0).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    egui::ColorImage::from_rgba_premultiplied([w, h], &rgba)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_block_in_front_of_the_camera_shows_lit_in_the_middle() {
        let solids = [Solid {
            cf: CFrame::new(Vec3::new(0.0, 0.0, -10.0), Rotation::IDENTITY),
            size: Vec3::new(2.0, 2.0, 2.0),
            shape: PartShape::Block,
            colour: Color3::new(1.0, 0.0, 0.0),
            alpha: 1.0,
            model: None,
            picture: None,
        }];
        let light = Color3::new(0.5, 0.5, 0.5);
        let image = render(
            &solids,
            CFrame::IDENTITY,
            30.0,
            32,
            32,
            Color3::new(0.3, 0.3, 0.3),
            light,
            Vec3::new(0.0, 0.0, -1.0),
        );
        let middle = image.pixels[16 * 32 + 16];
        assert!(middle.a() == 255 && middle.r() > 150 && middle.g() == 0, "{middle:?}");
        assert_eq!(image.pixels[0].a(), 0, "the corner is empty");
    }

    #[test]
    fn a_model_is_drawn_in_its_own_shape_with_its_picture() {
        let pyramid = "v -1 -1 -1\nv 1 -1 -1\nv 1 -1 1\nv -1 -1 1\nv 0 1 0\n\
            vt 0 0\nvt 1 0\nvt 1 1\nvt 0 1\nvt 0.5 0.5\n\
            f 1/1 2/2 3/3 4/4\nf 1/1 2/2 5/5\nf 2/2 3/3 5/5\nf 3/3 4/4 5/5\nf 4/4 1/1 5/5\n";
        let model = Arc::new(mesh_files::parse_obj(pyramid).unwrap());
        let green = Arc::new(Picture { size: [2, 2], pixels: [0, 255, 0, 255].repeat(4) });
        let solids = [Solid {
            cf: CFrame::new(Vec3::new(0.0, 0.0, -10.0), Rotation::IDENTITY),
            size: Vec3::new(4.0, 4.0, 4.0),
            shape: PartShape::Block,
            colour: Color3::new(1.0, 0.0, 0.0),
            alpha: 1.0,
            model: Some(model),
            picture: Some(green),
        }];
        let image = render(
            &solids,
            CFrame::IDENTITY,
            30.0,
            64,
            64,
            Color3::new(0.5, 0.5, 0.5),
            Color3::new(0.5, 0.5, 0.5),
            Vec3::new(0.0, 0.0, -1.0),
        );
        let at = |x: usize, y: usize| image.pixels[y * 64 + x];
        let middle = at(32, 36);
        assert!(middle.a() == 255 && middle.g() > 100 && middle.r() < 20, "{middle:?}");
        assert_eq!(at(22, 20).a(), 0, "a block would fill the top corner");
        let edge = (0..64).map(|x| at(x, 32).a()).find(|a| *a > 0 && *a < 255);
        assert!(edge.is_some(), "edges are smoothed");
    }

    /// A screen of ViewportFrames, each with a camera and a wall of blocks
    /// in front of it; the first one is almost see-through.
    fn frames_scene(count: usize) -> (InstanceTree, Vec<InstanceId>) {
        let mut tree = InstanceTree::new();
        let root = tree.root();
        let mut frames = Vec::new();
        for f in 0..count {
            let frame = tree.create(ClassKind::Frame, format!("View{f}")).unwrap();
            tree.set_parent(frame, Some(root)).unwrap();
            let stand_in = Some(PropertyValue::String("ViewportFrame".into()));
            tree.set_extra(frame, playlibre_script::names::STAND_IN, stand_in).unwrap();
            if f == 0 {
                tree.set_extra(frame, "ImageTransparency", Some(PropertyValue::Number(0.98))).unwrap();
            }
            let camera = tree.create(ClassKind::Camera, "Camera").unwrap();
            tree.set_parent(camera, Some(frame)).unwrap();
            for i in 0..30 {
                let block = tree.create(ClassKind::Part, format!("Block{i}")).unwrap();
                let at = Vec3::new((i % 6) as f32 * 2.0 - 5.0, (i / 6) as f32 * 2.0 - 4.0, -12.0);
                tree.set(block, Property::Position, PropertyValue::Vec3(at)).unwrap();
                tree.set(block, Property::Size, PropertyValue::Vec3(Vec3::new(2.2, 2.2, 2.2))).unwrap();
                tree.set_parent(block, Some(frame)).unwrap();
            }
            frames.push(frame);
        }
        (tree, frames)
    }

    #[test]
    fn faint_frames_draw_nothing_and_new_pictures_fill_in_over_frames() {
        let (tree, frames) = frames_scene(6);
        let ctx = egui::Context::default();
        let made = |ids: &[InstanceId]| {
            MADE.with_borrow(|(_, m)| {
                ids.iter().filter(|id| m.get(id).is_some_and(|m| m.handle.is_some())).count()
            })
        };
        let mut at_once = 0;
        let began = std::time::Instant::now();
        while made(&frames[1..]) < 5 && began.elapsed().as_secs() < 60 {
            let _ = ctx.run_ui(egui::RawInput::default(), |ui| {
                for (i, frame) in frames.iter().enumerate() {
                    let at = egui::pos2(i as f32 * 310.0, 0.0);
                    draw(
                        ui.painter(),
                        &tree,
                        *frame,
                        egui::Rect::from_min_size(at, egui::vec2(300.0, 300.0)),
                    );
                }
            });
            at_once =
                at_once.max(MADE.with_borrow(|(_, m)| m.values().filter(|m| m.making.is_some()).count()));
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert_eq!(made(&frames[..1]), 0, "an almost see-through frame makes no picture");
        assert_eq!(at_once, AT_ONCE, "only some of the pictures are made at once");
        assert_eq!(made(&frames[1..]), 5, "the rest follow on later frames");
    }
    /// A noob photo, as the factory game takes one: a game-built head (a 2
    /// by 1 by 1 part with a head mesh and a face) over a torso. The head
    /// is drawn at a head's size with its face on, not as a block as wide
    /// as the torso.
    #[test]
    fn a_head_mesh_is_drawn_as_a_head_with_its_face() {
        let rt = playlibre_script::ScriptRuntime::new_with_tree(InstanceTree::new()).unwrap();
        rt.run(
            "photo",
            r#"
            local vp = Instance.new("ViewportFrame")
            vp.Parent = workspace
            local torso = Instance.new("Part")
            torso.Size = Vector3.new(2, 2, 1)
            torso.Color = Color3.new(0, 0, 1)
            torso.Parent = vp
            local head = Instance.new("Part")
            head.Size = Vector3.new(2, 1, 1)
            head.Position = Vector3.new(0, 1.5, 0)
            head.Color = Color3.new(1, 1, 0)
            local m = Instance.new("SpecialMesh")
            m.MeshType = Enum.MeshType.Head
            m.Scale = Vector3.new(1.25, 1.25, 1.25)
            m.Parent = head
            local face = Instance.new("Decal")
            face.Texture = "rbxasset://textures/face.png"
            face.Face = Enum.NormalId.Front
            face.Parent = head
            head.Parent = vp
            local cam = Instance.new("Camera")
            cam.FieldOfView = 30
            cam.CFrame = CFrame.lookAt(Vector3.new(0, 1.5, -12), Vector3.new(0, 1.5, 0))
            cam.Parent = vp
            "#,
        )
        .unwrap();
        let tree = rt.tree().borrow();
        let vp = tree.find_first_child_of_class(tree.workspace(), ClassKind::Frame).unwrap().unwrap();
        let camera = tree.find_first_child_of_class(vp, ClassKind::Camera).unwrap().unwrap();
        let cam_cf = CFrame::new(
            tree.get_vec3(camera, Property::Position).unwrap(),
            Rotation::from_orientation(tree.get_vec3(camera, Property::Orientation).unwrap()),
        );
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        let solids: Vec<Solid> =
            solids_of(&tree, vp, &mut hasher).into_iter().filter_map(Unread::read).collect();
        assert_eq!(solids.len(), 3, "torso, head and face");
        let n = 128;
        let white = Color3::WHITE;
        let image =
            render(&solids, cam_cf, 30.0, n, n, white, Color3::new(0.0, 0.0, 0.0), Vec3::new(0.0, -1.0, 0.0));
        let at = |x: usize, y: usize| image.pixels[y * n + x];
        let row = n / 2;
        let yellow = (0..n).filter(|&x| at(x, row).r() > 200 && at(x, row).b() < 80).count();
        let dark =
            (0..n).flat_map(|x| (0..n / 2).map(move |y| (x, y))).filter(|&(x, y)| at(x, y).r() < 60).count();
        let away = 12.0 - playlibre_avatar::HEAD_SIZE.z / 2.0;
        let wide = n as f32 * playlibre_avatar::HEAD_SIZE.x / (2.0 * away * 15f32.to_radians().tan());
        assert!((yellow as f32 - wide).abs() < 3.0, "head {yellow} px across, not {wide}");
        assert!(dark > 20, "the face shows ({dark} dark pixels)");
    }
}
