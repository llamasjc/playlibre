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
    /// A picture by name, which copy of it, and what it was found to be.
    Picture(String, crate::images::Sampled, Option<crate::images::Found>),
    /// The picture of a frame showing 3D models, and what it was made for.
    Models(crate::viewport_frame::For, egui::TextureId),
}

impl Look {
    fn same(&self, ctx: &egui::Context) -> bool {
        match self {
            Look::Picture(name, copy, was) => crate::images::copy(ctx, name, *copy) == *was,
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
    points: Rect,
    buttons: Rect,
    /// Whether it covers the whole view (see `gui::cover`).
    covers: bool,
    reach: Option<Rect>,
    /// Where it was drawn, and whether all of it was inside the clip there.
    at: Rect,
    whole: bool,
}

impl Kept {
    /// A button looks different with the pointer on it, so one that is
    /// pointed at is drawn, not taken from here.
    fn fits(&self, pointer: Option<Pos2>) -> bool {
        pointer.is_none_or(|p| !self.buttons.contains(p) || !self.notes.on_button(p))
    }
}

impl Notes {
    fn on_button(&self, p: Pos2) -> bool {
        self.points.iter().any(|o| o.class.is_button() && o.shows.contains(p))
    }
}

struct Piece {
    key: Key,
    /// Its print but for where it is.
    look: Option<u64>,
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
    /// What hangs over things in the world, kept wherever on the screen it is.
    hanging: foldhash::HashMap<InstanceId, Hanging>,
    /// Counts the times that is drawn.
    hung: u64,
}

struct Hanging {
    print: u64,
    used: u64,
    wait: u64,
    /// The corner it was drawn at.
    at: Pos2,
    kept: Option<Rc<Kept>>,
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

impl Pieces {
    fn check(&mut self, fonts: ([usize; 2], f32)) {
        if self.fonts.0 != fonts.0 || fonts.1 < self.fonts.1 {
            self.pieces.clear();
            self.hanging.clear();
        }
        self.fonts = fonts;
    }
}

/// Starts drawing what hangs over things in the world.
pub fn begin_hanging(ctx: &egui::Context) {
    let fonts = fonts(ctx);
    PIECES.with_borrow_mut(|p| {
        p.check(fonts);
        p.hung += 1;
        if p.hung.is_multiple_of(64) {
            let since = p.hung.saturating_sub(KEEP);
            p.hanging.retain(|_, h| h.used >= since);
        }
    });
}

/// Starts drawing the game's screens. `setting` is a hash of what they
/// depend on besides the instances themselves.
pub fn begin(ctx: &egui::Context, setting: u64) {
    let fonts = fonts(ctx);
    PIECES.with_borrow_mut(|p| {
        p.check(fonts);
        if p.setting != setting {
            p.pieces.clear();
        }
        p.setting = setting;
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
        let grown = !(p.pieces.is_empty() && p.hanging.is_empty()) && p.fonts.0 != fonts(ctx).0;
        if grown {
            p.pieces.clear();
            p.hanging.clear();
        }
        grown
    });
    let grown = grown
        || SHOWN.with_borrow_mut(|s| {
            let grown = !s.all.is_empty() && s.fonts.0 != fonts(ctx).0;
            if grown {
                s.all.clear();
            }
            grown
        });
    if grown {
        ctx.request_discard("the font picture grew");
    }
}

#[cfg(test)]
pub fn forget() {
    PIECES.with_borrow_mut(|p| {
        p.pieces.clear();
        p.hanging.clear();
    });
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
    /// Moved by the first, its triangles by the second (whole pixels).
    Again(Rc<Kept>, egui::Vec2, egui::Vec2),
}

impl Key {
    /// Whether `self` is `was` moved, as far as can be told without its print.
    fn moved(&self, was: &Key) -> bool {
        self.at.size() == was.at.size()
            && (self.clip, self.scale, self.opacity) == (was.clip, was.scale, was.opacity)
    }
}

/// How far a kept piece is from where it was drawn, and that in whole pixels.
fn moved_by(ctx: &egui::Context, kept: &Kept, at: Rect) -> (egui::Vec2, egui::Vec2) {
    let by = at.min - kept.at.min;
    let ppp = ctx.pixels_per_point();
    (by, (by * ppp).round() / ppp)
}

/// Draws the GUI object `id`, which is at `at`, with `draw`, or puts back
/// what it drew before when that would come out the same. Gives back what
/// `draw` does: where it could have drawn, if all of it is out of sight.
/// `look` gives its print but for where it is: one that only moved is put
/// back where it is now.
#[allow(clippy::too_many_arguments)]
pub fn piece(
    painter: &egui::Painter,
    id: InstanceId,
    at: Rect,
    scale: f32,
    pointer: Option<Pos2>,
    hit: &mut GuiHit,
    boxes: &mut TextBoxes,
    look: impl Fn() -> Option<u64>,
    draw: impl FnOnce(&mut GuiHit, &mut TextBoxes) -> Option<Rect>,
) -> Option<Rect> {
    let ctx = painter.ctx();
    let what = PIECES.with_borrow_mut(|p| {
        if !p.on || p.paused > 0 {
            return Do::Draw;
        }
        let Some(print) = crate::gui::print_of(id) else { return Do::Draw };
        let key = Key { print, at, clip: painter.clip_rect(), scale, opacity: painter.opacity() };
        let pass = p.pass;
        let again = |kept: &Rc<Kept>| {
            let (by, mesh_by) = moved_by(ctx, kept, at);
            let fits = kept.fits(pointer.map(|p| p - by)) && (by == egui::Vec2::ZERO || !kept.covers);
            if fits { Do::Again(kept.clone(), by, mesh_by) } else { Do::Draw }
        };
        match p.pieces.get_mut(&id) {
            Some(piece) if piece.key == key => {
                piece.used = pass;
                match &piece.kept {
                    Some(kept) => again(kept),
                    None if p.notes.is_none() && piece.wait <= pass => Do::Keep,
                    None => Do::Draw,
                }
            }
            Some(piece) if key.moved(&piece.key) && piece.look.is_some() && piece.look == look() => {
                piece.key = key;
                piece.used = pass;
                match &piece.kept {
                    Some(kept) if kept.whole => again(kept),
                    Some(_) => {
                        piece.kept = None;
                        piece.wait = pass + WAIT;
                        Do::Draw
                    }
                    None if p.notes.is_none() && piece.wait <= pass => Do::Keep,
                    None => Do::Draw,
                }
            }
            _ => {
                p.pieces.insert(id, Piece { key, look: look(), used: pass, wait: 0, kept: None });
                Do::Draw
            }
        }
    });
    match what {
        Do::Draw => draw(hit, boxes),
        Do::Keep => keep(painter, id, at, pointer, hit, boxes, draw),
        Do::Again(kept, by, mesh_by) if kept.notes.looks.iter().all(|l| l.same(painter.ctx())) => {
            again(painter, &kept, by, mesh_by, pointer, hit, boxes);
            kept.reach.map(|r| r.translate(by))
        }
        Do::Again(..) => {
            PIECES.with_borrow_mut(|p| p.pieces.remove(&id));
            draw(hit, boxes)
        }
    }
}

/// Draws what hangs with its corner at `at`, a whole pixel, with `draw`, or
/// puts back what it drew before somewhere else on the screen. `print` is a
/// hash of everything that decides how it comes out.
#[allow(clippy::too_many_arguments)]
pub fn hanging(
    painter: &egui::Painter,
    id: InstanceId,
    print: u64,
    at: Pos2,
    pointer: Option<Pos2>,
    hit: &mut GuiHit,
    boxes: &mut TextBoxes,
    draw: impl FnOnce(&egui::Painter, &mut GuiHit, &mut TextBoxes),
) {
    let what = PIECES.with_borrow_mut(|p| {
        let hung = p.hung;
        match p.hanging.get_mut(&id) {
            Some(h) if h.print == print => {
                h.used = hung;
                match &h.kept {
                    Some(kept) => {
                        let by = at - h.at;
                        let fits =
                            kept.fits(pointer.map(|p| p - by)) && !(kept.covers && by != egui::Vec2::ZERO);
                        if fits { Do::Again(kept.clone(), by, by) } else { Do::Draw }
                    }
                    None if h.wait <= hung => {
                        h.at = at;
                        Do::Keep
                    }
                    None => Do::Draw,
                }
            }
            _ => {
                p.hanging.insert(id, Hanging { print, used: hung, wait: 0, at, kept: None });
                Do::Draw
            }
        }
    });
    match what {
        Do::Again(kept, by, _) if kept.notes.looks.iter().all(|l| l.same(painter.ctx())) => {
            again(painter, &kept, by, by, pointer, hit, boxes);
        }
        Do::Keep => {
            // Drawn as if the screen went on, so it is whole when it moves.
            let area = painter.clip_rect();
            let mut wide = painter.clone();
            wide.set_clip_rect(area.expand(WIDE));
            let from = boxes.inputs.len();
            let first = painter.ctx().graphics_mut(|g| g.entry(painter.layer_id()).next_idx());
            let (_, kept) = record(
                &wide,
                Rect::from_min_size(at, egui::Vec2::ZERO),
                pointer,
                hit,
                boxes,
                |hit, boxes| {
                    draw(&wide, hit, boxes);
                    None
                },
            );
            for (_, _, shows) in &mut boxes.inputs[from..] {
                *shows = cut(*shows, egui::Vec2::ZERO, area);
            }
            painter.ctx().graphics_mut(|g| {
                let list = g.entry(painter.layer_id());
                for i in first.0..list.next_idx().0 {
                    list.mutate_shape(egui::layers::ShapeIdx(i), |s| {
                        s.clip_rect = s.clip_rect.intersect(area)
                    });
                }
            });
            PIECES.with_borrow_mut(|p| {
                let wait = p.hung + WAIT;
                let Some(h) = p.hanging.get_mut(&id) else { return };
                match kept {
                    Some(kept) => h.kept = Some(Rc::new(kept)),
                    None => h.wait = wait,
                }
            });
        }
        Do::Again(..) => {
            PIECES.with_borrow_mut(|p| p.hanging.remove(&id));
            draw(painter, hit, boxes);
        }
        Do::Draw => draw(painter, hit, boxes),
    }
}

/// How far past the edges of the screen what hangs is drawn, in points.
const WIDE: f32 = 100_000.0;

/// `r` moved by `by`, as much of it as is in `area`.
fn cut(r: Rect, by: egui::Vec2, area: Rect) -> Rect {
    let r = r.translate(by).intersect(area);
    if r.is_positive() { r } else { Rect::NOTHING }
}

/// Puts a kept piece on the screen again, `by` from where it was (its
/// triangles `mesh_by`).
fn again(
    painter: &egui::Painter,
    kept: &Kept,
    by: egui::Vec2,
    mesh_by: egui::Vec2,
    pointer: Option<Pos2>,
    hit: &mut GuiHit,
    boxes: &mut TextBoxes,
) {
    let area = painter.clip_rect();
    show(painter, &kept.meshes, mesh_by);
    boxes.rects.extend(kept.rects.iter().map(|&(id, r)| (id, r.translate(by))));
    boxes.inputs.extend(kept.inputs.iter().map(|&(id, class, r)| (id, class, cut(r, by, area))));
    boxes.found.extend(kept.found.iter().map(|&(id, r)| (id, r.translate(by))));
    if kept.covers {
        crate::gui::cover();
    }
    if let Some(at) = pointer.map(|p| p - by).filter(|at| kept.points.contains(*at)) {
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
            Look::Picture(name, copy, was) => Look::Picture(name.clone(), *copy, *was),
            Look::Models(what, was) => Look::Models(*what, *was),
        }));
    }
}

fn show(painter: &egui::Painter, meshes: &[(Rect, Arc<egui::Mesh>)], by: egui::Vec2) {
    if meshes.is_empty() {
        return;
    }
    // Straight onto the layer: a painter would fade them a second time.
    painter.ctx().graphics_mut(|g| {
        let list = g.entry(painter.layer_id());
        for (clip, mesh) in meshes {
            if by == egui::Vec2::ZERO {
                list.add(clip.intersect(painter.clip_rect()), egui::Shape::Mesh(mesh.clone()));
                continue;
            }
            let clip = clip.translate(by).intersect(painter.clip_rect());
            if clip.is_positive() {
                list.add(clip, bevy_egui::PlacedMesh { mesh: mesh.clone(), at: by }.into_shape());
            }
        }
    });
}

/// Draws a piece and keeps it, if it can be.
#[allow(clippy::too_many_arguments)]
fn keep(
    painter: &egui::Painter,
    id: InstanceId,
    at: Rect,
    pointer: Option<Pos2>,
    hit: &mut GuiHit,
    boxes: &mut TextBoxes,
    draw: impl FnOnce(&mut GuiHit, &mut TextBoxes) -> Option<Rect>,
) -> Option<Rect> {
    let (reach, kept) = record(painter, at, pointer, hit, boxes, draw);
    PIECES.with_borrow_mut(|p| {
        let wait = p.pass + WAIT;
        let Some(piece) = p.pieces.get_mut(&id) else { return };
        match kept {
            Some(kept) => piece.kept = Some(Rc::new(kept)),
            None => piece.wait = wait,
        }
    });
    reach
}

/// Runs `draw`, and gives back what it drew too, if that can be kept.
fn record(
    painter: &egui::Painter,
    at: Rect,
    pointer: Option<Pos2>,
    hit: &mut GuiHit,
    boxes: &mut TextBoxes,
    draw: impl FnOnce(&mut GuiHit, &mut TextBoxes) -> Option<Rect>,
) -> (Option<Rect>, Option<Kept>) {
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
    let kept = (!notes.moving && !pointer.is_some_and(|p| notes.on_button(p)))
        .then(|| meshes_since(ctx, layer, first))
        .flatten()
        .map(|meshes| {
            let points = notes.points.iter().map(|o| o.shows).chain(notes.scrolls.iter().map(|s| s.1));
            let buttons = notes.points.iter().filter(|o| o.class.is_button()).map(|o| o.shows);
            let area = painter.clip_rect();
            let whole = meshes.iter().all(|(_, mesh)| area.contains_rect(mesh.calc_bounds()));
            Kept {
                at,
                whole,
                meshes,
                rects: boxes.rects[from.0..].to_vec(),
                inputs: boxes.inputs[from.1..].to_vec(),
                found: boxes.found[from.2..].to_vec(),
                points: points.fold(Rect::NOTHING, Rect::union),
                buttons: buttons.fold(Rect::NOTHING, Rect::union),
                notes: Rc::new(notes),
                covers,
                reach,
            }
        });
    (reach, kept)
}

/// What [`same`] drew last, kept as triangles.
struct Shown {
    print: u64,
    /// The pass it was last asked for.
    used: u64,
    /// Where it was drawn, and what it took up.
    from: Pos2,
    took: Rect,
    meshes: Option<Vec<(Rect, Arc<egui::Mesh>)>>,
}

#[derive(Default)]
struct AllShown {
    fonts: ([usize; 2], f32),
    all: foldhash::HashMap<egui::Id, Shown>,
}

thread_local! {
    static SHOWN: std::cell::RefCell<AllShown> = std::cell::RefCell::new(AllShown::default());
}

/// Draws into `ui` with `draw`, or puts back the triangles it drew last
/// time when `print` (a hash of everything it shows) is the same and the
/// pointer isn't on it.
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
pub fn same(ui: &mut egui::Ui, id: egui::Id, print: u64, draw: impl FnOnce(&mut egui::Ui)) {
    let (ctx, layer, from) = (ui.ctx().clone(), ui.layer_id(), ui.max_rect().min);
    let print = (print, ui.opacity().to_bits());
    let again = same_on(&ctx, layer, id, print, from, || {
        draw(ui);
        ui.min_rect()
    });
    if let Some(took) = again {
        ui.advance_cursor_after_rect(took);
    }
}

/// Paints with `draw` onto `layer`, or puts back what it painted last time,
/// as [`same`] does. `draw` gives back what it takes up; so does this when
/// it puts it back.
pub fn same_on(
    ctx: &egui::Context,
    layer: egui::LayerId,
    id: egui::Id,
    print: impl std::hash::Hash,
    from: Pos2,
    draw: impl FnOnce() -> Rect,
) -> Option<Rect> {
    let pass = ctx.cumulative_pass_nr();
    let print = {
        use std::hash::BuildHasher;
        foldhash::fast::FixedState::with_seed(0x52).hash_one((print, ctx.pixels_per_point().to_bits()))
    };
    let fonts = fonts(ctx);
    let pointer = ctx.input(|i| i.pointer.latest_pos());
    enum Do {
        Draw,
        Keep,
        Again(Rect, Vec<(Rect, Arc<egui::Mesh>)>),
    }
    let what = SHOWN.with_borrow_mut(|s| {
        if s.fonts.0 != fonts.0 || fonts.1 < s.fonts.1 {
            s.all.clear();
        }
        s.fonts = fonts;
        if pass.is_multiple_of(64) {
            let since = pass.saturating_sub(KEEP);
            s.all.retain(|_, shown| shown.used >= since);
        }
        let shown = s.all.entry(id).or_insert(Shown {
            print,
            used: u64::MAX,
            from,
            took: Rect::NOTHING,
            meshes: None,
        });
        let seen = shown.print == print && shown.from == from && shown.used.wrapping_add(1) == pass;
        let on = pointer.is_some_and(|p| shown.took.expand(2.0).contains(p));
        let what = match &shown.meshes {
            _ if on => Do::Draw,
            Some(meshes) if seen => Do::Again(shown.took, meshes.clone()),
            None if seen => Do::Keep,
            _ => Do::Draw,
        };
        if !seen || on {
            shown.meshes = None;
        }
        (shown.print, shown.from, shown.used) = (print, from, pass);
        what
    });
    let first = matches!(what, Do::Keep).then(|| ctx.graphics_mut(|g| g.entry(layer).next_idx()));
    let took = match what {
        Do::Again(took, meshes) => {
            ctx.graphics_mut(|g| {
                let list = g.entry(layer);
                for (clip, mesh) in meshes {
                    list.add(clip, egui::Shape::Mesh(mesh));
                }
            });
            return Some(took);
        }
        _ => draw(),
    };
    let meshes = first.and_then(|first| meshes_since(ctx, layer, first));
    SHOWN.with_borrow_mut(|s| {
        if let Some(shown) = s.all.get_mut(&id) {
            shown.took = took;
            shown.meshes = meshes;
        }
    });
    None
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

#[cfg(test)]
mod tests {
    use super::*;

    fn run(
        ctx: &egui::Context,
        pointer: Option<Pos2>,
        said: &str,
        drawn: &mut usize,
    ) -> Vec<(Rect, egui::Mesh)> {
        let mut events = Vec::new();
        if let Some(p) = pointer {
            events.push(egui::Event::PointerMoved(p));
        }
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(800.0, 600.0))),
            events,
            ..Default::default()
        };
        let out = ctx.run_ui(input, |ui| {
            egui::Area::new(egui::Id::new("bar")).fixed_pos(Pos2::new(10.0, 10.0)).show(ui.ctx(), |ui| {
                same(ui, egui::Id::new("bar-lines"), said.len() as u64, |ui| {
                    *drawn += 1;
                    egui::Frame::popup(ui.style()).show(ui, |ui| ui.label(said));
                });
            });
            check_fonts(ui.ctx());
        });
        merged(ctx.tessellate(out.shapes, out.pixels_per_point))
    }

    #[test]
    fn what_stays_the_same_is_put_back() {
        let ctx = egui::Context::default();
        let away = Some(Pos2::new(700.0, 500.0));
        let mut drawn = 0;
        let mut made = Vec::new();
        for _ in 0..60 {
            made.push(run(&ctx, away, "Kills: 3", &mut drawn));
        }
        assert!(drawn < 20, "drawn {drawn} times");
        let last = made.last().unwrap();
        let first = &made[drawn - 1];
        assert_eq!(first.len(), last.len());
        for (a, b) in first.iter().zip(last) {
            assert_eq!(a.0, b.0);
            assert_eq!(a.1.vertices, b.1.vertices);
            assert_eq!(a.1.indices, b.1.indices);
        }
        let before = drawn;
        run(&ctx, Some(Pos2::new(20.0, 20.0)), "Kills: 3", &mut drawn);
        assert_eq!(drawn, before + 1);
        let before = drawn;
        run(&ctx, away, "Kills: 44", &mut drawn);
        assert_eq!(drawn, before + 1);
    }
}
