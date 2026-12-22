//! Finished pieces of the game's screens, kept from frame to frame.
//!
//! Most of what a game's screens show is the same as it was a moment ago:
//! a few counters tick while the panels, pictures and buttons round them
//! stay. A GUI object that comes out the same twice in a row (the same
//! print, see `gui::print_of`, at the same place under the same clip) is
//! kept as the triangles it was drawn with, along with what it left in
//! [`TextBoxes`]. Until something in it changes, drawing it again is one
//! look-up, whether it is a label or a screen of hundreds of objects.
//!
//! What a piece shows that its print doesn't cover is noted while it is
//! drawn (see [`Look`]) and compared each time before it is used again.

use std::rc::Rc;
use std::sync::Arc;

use bevy_egui::egui::{self, Pos2, Rect};
use playlibre_instance::{ClassKind, InstanceId};

use crate::gui::{GuiHit, TextBoxes};

/// Something a piece shows that can change without the game's GUI changing.
pub enum Look {
    /// A picture by name, and what it was found to be.
    Picture(String, Option<(egui::TextureId, egui::Vec2)>),
    /// The picture of a frame showing 3D models, and what it was made for.
    Models(crate::viewport_frame::For, egui::TextureId),
}

impl Look {
    fn same(&self, ctx: &egui::Context) -> bool {
        match self {
            Look::Picture(name, was) => crate::images::texture(ctx, name) == *was,
            Look::Models(what, was) => crate::viewport_frame::made(what) == Some(*was),
        }
    }
}

/// Everything that decides how a piece comes out.
#[derive(Clone, Copy, PartialEq)]
struct Key {
    print: u64,
    at: Rect,
    clip: Rect,
    scale: f32,
    opacity: f32,
}

/// An object the pointer could be on, where it shows.
struct Point {
    id: InstanceId,
    class: ClassKind,
    shows: Rect,
    takes_input: bool,
}

#[derive(Default)]
struct Notes {
    points: Vec<Point>,
    /// Scrolling frames, where they show and how far they scroll.
    scrolls: Vec<(InstanceId, Rect, egui::Vec2)>,
    looks: Vec<Look>,
    /// Something in it is drawn anew each frame.
    moving: bool,
}

struct Kept {
    meshes: Vec<(Rect, Arc<egui::Mesh>)>,
    rects: Vec<(InstanceId, Rect)>,
    inputs: Vec<(InstanceId, ClassKind, Rect)>,
    found: Vec<(InstanceId, Rect)>,
    notes: Rc<Notes>,
    /// Whether it covers the whole view (see `gui::cover`).
    covers: bool,
    reach: Option<Rect>,
}

impl Kept {
    /// A button looks different with the pointer on it, so one that is
    /// pointed at is drawn, not taken from here.
    fn fits(&self, pointer: Option<Pos2>) -> bool {
        pointer.is_none_or(|p| !self.notes.on_button(p))
    }
}

impl Notes {
    fn on_button(&self, p: Pos2) -> bool {
        self.points.iter().any(|o| o.class.is_button() && o.shows.contains(p))
    }
}

struct Piece {
    key: Key,
    used: u64,
    /// Not tried again before this pass: it couldn't be kept, and trying
    /// keeps the smaller pieces in it from being kept instead.
    wait: u64,
    kept: Option<Rc<Kept>>,
}

#[derive(Default)]
struct Pieces {
    /// Counts the passes drawn with pieces.
    pass: u64,
    on: bool,
    /// More than zero inside something turned or tinted once it's drawn.
    paused: u32,
    /// What every piece depends on besides its key.
    setting: u64,
    fonts: ([usize; 2], f32),
    pieces: foldhash::HashMap<InstanceId, Piece>,
    /// Of the piece being drawn to be kept.
    notes: Option<Notes>,
}

/// How many passes a piece not drawn is kept, and how long one that
/// couldn't be kept is left alone.
const KEEP: u64 = 120;
const WAIT: u64 = 60;

thread_local! {
    static PIECES: std::cell::RefCell<Pieces> = std::cell::RefCell::new(Pieces::default());
}

/// The font picture's size and how full it is. Kept triangles point into
/// it, so they are no good once it has grown or was started over.
fn fonts(ctx: &egui::Context) -> ([usize; 2], f32) {
    ctx.fonts(|f| (f.font_image_size(), f.font_atlas_fill_ratio()))
}

/// Starts drawing the game's screens. `setting` is a hash of what they
/// depend on besides the instances themselves.
pub fn begin(ctx: &egui::Context, setting: u64) {
    let fonts = fonts(ctx);
    PIECES.with_borrow_mut(|p| {
        if p.setting != setting || p.fonts.0 != fonts.0 || fonts.1 < p.fonts.1 {
            p.pieces.clear();
        }
        p.setting = setting;
        p.fonts = fonts;
        p.pass += 1;
        p.on = true;
        p.paused = 0;
        p.notes = None;
        if p.pass.is_multiple_of(64) {
            let since = p.pass.saturating_sub(KEEP);
            p.pieces.retain(|_, piece| piece.used >= since);
        }
    });
}

pub fn end() {
    PIECES.with_borrow_mut(|p| p.on = false);
}

/// Call at the end of the UI: draws it once more when new letters made the
/// font picture grow after some of it was already made into triangles.
pub fn check_fonts(ctx: &egui::Context) {
    let grown = PIECES.with_borrow_mut(|p| {
        let grown = !p.pieces.is_empty() && p.fonts.0 != fonts(ctx).0;
        if grown {
            p.pieces.clear();
        }
        grown
    });
    if grown {
        ctx.request_discard("the font picture grew");
    }
}

#[cfg(test)]
pub fn forget() {
    PIECES.with_borrow_mut(|p| p.pieces.clear());
}

/// Batches as egui makes them, with neighbours that could have been one put
/// together: where it splits them depends on what drew nothing between.
#[cfg(test)]
pub fn merged(made: Vec<egui::ClippedPrimitive>) -> Vec<(Rect, egui::Mesh)> {
    let mut out: Vec<(Rect, egui::Mesh)> = Vec::new();
    for one in made {
        let egui::epaint::Primitive::Mesh(mesh) = one.primitive else { panic!("not triangles") };
        match out.last_mut() {
            Some((clip, all)) if *clip == one.clip_rect && all.texture_id == mesh.texture_id => {
                all.append(mesh);
            }
            _ => out.push((one.clip_rect, mesh)),
        }
    }
    out
}

/// Draws with `f` without using or keeping pieces, if `pause` says so.
pub fn paused<R>(pause: bool, f: impl FnOnce() -> R) -> R {
    if !pause {
        return f();
    }
    PIECES.with_borrow_mut(|p| p.paused += 1);
    let r = f();
    PIECES.with_borrow_mut(|p| p.paused -= 1);
    r
}

fn note(f: impl FnOnce(&mut Notes)) {
    PIECES.with_borrow_mut(|p| {
        if let Some(notes) = p.notes.as_mut() {
            f(notes);
        }
    });
}

/// Notes a picture shown.
pub fn note_look(look: impl FnOnce() -> Look) {
    note(|n| n.looks.push(look()));
}

/// Notes that something is drawn anew each frame (a video, say).
pub fn note_moving() {
    note(|n| n.moving = true);
}

/// Notes an object the pointer could be on.
pub fn note_point(id: InstanceId, class: ClassKind, shows: Rect, takes_input: bool) {
    note(|n| n.points.push(Point { id, class, shows, takes_input }));
}

/// Notes a scrolling frame and how far it can scroll.
pub fn note_scroll(id: InstanceId, shows: Rect, max: egui::Vec2) {
    note(|n| n.scrolls.push((id, shows, max)));
}

enum Do {
    Draw,
    Keep,
    Again(Rc<Kept>),
}

/// Draws the GUI object `id`, which is at `at`, with `draw`, or puts back
/// what it drew before when that would come out the same. Gives back what
/// `draw` does: where it could have drawn, if all of it is out of sight.
#[allow(clippy::too_many_arguments)]
pub fn piece(
    painter: &egui::Painter,
    id: InstanceId,
    at: Rect,
    scale: f32,
    pointer: Option<Pos2>,
    hit: &mut GuiHit,
    boxes: &mut TextBoxes,
    draw: impl FnOnce(&mut GuiHit, &mut TextBoxes) -> Option<Rect>,
) -> Option<Rect> {
    let what = PIECES.with_borrow_mut(|p| {
        if !p.on || p.paused > 0 {
            return Do::Draw;
        }
        let Some(print) = crate::gui::print_of(id) else { return Do::Draw };
        let key = Key { print, at, clip: painter.clip_rect(), scale, opacity: painter.opacity() };
        let pass = p.pass;
        match p.pieces.get_mut(&id) {
            Some(piece) if piece.key == key => {
                piece.used = pass;
                match &piece.kept {
                    Some(kept) if kept.fits(pointer) => Do::Again(kept.clone()),
                    None if p.notes.is_none() && piece.wait <= pass => Do::Keep,
                    _ => Do::Draw,
                }
            }
            _ => {
                p.pieces.insert(id, Piece { key, used: pass, wait: 0, kept: None });
                Do::Draw
            }
        }
    });
    match what {
        Do::Draw => draw(hit, boxes),
        Do::Keep => keep(painter, id, pointer, hit, boxes, draw),
        Do::Again(kept) if kept.notes.looks.iter().all(|l| l.same(painter.ctx())) => {
            again(painter, &kept, pointer, hit, boxes);
            kept.reach
        }
        Do::Again(_) => {
            PIECES.with_borrow_mut(|p| p.pieces.remove(&id));
            draw(hit, boxes)
        }
    }
}

/// Puts a kept piece on the screen again.
fn again(
    painter: &egui::Painter,
    kept: &Kept,
    pointer: Option<Pos2>,
    hit: &mut GuiHit,
    boxes: &mut TextBoxes,
) {
    show(painter, &kept.meshes);
    boxes.rects.extend_from_slice(&kept.rects);
    boxes.inputs.extend_from_slice(&kept.inputs);
    boxes.found.extend_from_slice(&kept.found);
    if kept.covers {
        crate::gui::cover();
    }
    if let Some(at) = pointer {
        for o in kept.notes.points.iter().filter(|o| o.shows.contains(at)) {
            boxes.under.push(o.id);
            *hit = Some((o.id, o.class));
            if o.takes_input {
                boxes.input = *hit;
            }
        }
        if let Some((id, _, max)) = kept.notes.scrolls.iter().rfind(|(_, shows, _)| shows.contains(at)) {
            boxes.scroll = Some((*id, *max));
        }
    }
    // Part of a bigger piece now.
    note(|n| n.add(&kept.notes));
}

impl Notes {
    fn add(&mut self, more: &Notes) {
        self.points.extend(more.points.iter().map(|o| Point { ..*o }));
        self.scrolls.extend_from_slice(&more.scrolls);
        self.looks.extend(more.looks.iter().map(|l| match l {
            Look::Picture(name, was) => Look::Picture(name.clone(), *was),
            Look::Models(what, was) => Look::Models(*what, *was),
        }));
    }
}

fn show(painter: &egui::Painter, meshes: &[(Rect, Arc<egui::Mesh>)]) {
    if meshes.is_empty() {
        return;
    }
    // Straight onto the layer: a painter would fade them a second time.
    painter.ctx().graphics_mut(|g| {
        let list = g.entry(painter.layer_id());
        for (clip, mesh) in meshes {
            list.add(*clip, egui::Shape::Mesh(mesh.clone()));
        }
    });
}

/// Draws a piece and keeps it, if it can be.
fn keep(
    painter: &egui::Painter,
    id: InstanceId,
    pointer: Option<Pos2>,
    hit: &mut GuiHit,
    boxes: &mut TextBoxes,
    draw: impl FnOnce(&mut GuiHit, &mut TextBoxes) -> Option<Rect>,
) -> Option<Rect> {
    let ctx = painter.ctx();
    let layer = painter.layer_id();
    let covered = crate::gui::take_cover();
    let from = (boxes.rects.len(), boxes.inputs.len(), boxes.found.len());
    let first = ctx.graphics_mut(|g| g.entry(layer).next_idx());
    PIECES.with_borrow_mut(|p| p.notes = Some(Notes::default()));
    let reach = draw(hit, boxes);
    let notes = PIECES.with_borrow_mut(|p| p.notes.take()).unwrap_or_default();
    let covers = crate::gui::take_cover();
    if covers || covered {
        crate::gui::cover();
    }
    let meshes = (!notes.moving && !pointer.is_some_and(|p| notes.on_button(p)))
        .then(|| meshes_since(ctx, layer, first))
        .flatten();
    PIECES.with_borrow_mut(|p| {
        let wait = p.pass + WAIT;
        let Some(piece) = p.pieces.get_mut(&id) else { return };
        let Some(meshes) = meshes else {
            piece.wait = wait;
            return;
        };
        piece.kept = Some(Rc::new(Kept {
            meshes,
            rects: boxes.rects[from.0..].to_vec(),
            inputs: boxes.inputs[from.1..].to_vec(),
            found: boxes.found[from.2..].to_vec(),
            notes: Rc::new(notes),
            covers,
            reach,
        }));
    });
    reach
}

/// Makes the shapes drawn on `layer` since `first` into triangles, in their
/// place, and gives those back; `None` when it can't be done.
fn meshes_since(
    ctx: &egui::Context,
    layer: egui::LayerId,
    first: egui::layers::ShapeIdx,
) -> Option<Vec<(Rect, Arc<egui::Mesh>)>> {
    let shapes: Vec<egui::epaint::ClippedShape> =
        ctx.graphics(|g| g.get(layer).map(|list| list.all_entries().skip(first.0).cloned().collect()))?;
    if shapes.is_empty() {
        return Some(Vec::new());
    }
    // Emoji are painted over their letters at the end of the frame.
    if crate::emoji::any(ctx, &shapes) {
        return None;
    }
    let mut meshes = Vec::new();
    for made in ctx.tessellate(shapes, ctx.pixels_per_point()) {
        match made.primitive {
            egui::epaint::Primitive::Mesh(mesh) => meshes.push((made.clip_rect, Arc::new(mesh))),
            egui::epaint::Primitive::Callback(_) => return None,
        }
    }
    ctx.graphics_mut(|g| {
        let list = g.entry(layer);
        for i in first.0..list.next_idx().0 {
            list.reset_shape(egui::layers::ShapeIdx(i));
        }
        for (clip, mesh) in &meshes {
            list.add(*clip, egui::Shape::Mesh(mesh.clone()));
        }
    });
    Some(meshes)
}
