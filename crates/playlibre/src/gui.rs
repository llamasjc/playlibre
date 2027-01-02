//! Draws screen GUIs (frames, labels and buttons) over the 3D view.
//!
//! While playing, these are the player's own copies; while editing, the
//! starter GUIs are shown as a preview so they can be laid out and selected.

use bevy_egui::egui::{self, Align2, Color32, Pos2, Rect, Stroke, StrokeKind};
use playlibre_instance::curves;
use playlibre_instance::{
    ClassKind, Color3, InstanceId, InstanceTree, Property, PropertyValue, UDim, UDim2, Vec2, Vec3,
};

/// The GUI object under the pointer, if any, and its class.
pub type GuiHit = Option<(InstanceId, ClassKind)>;

/// Text boxes: where each one was drawn (so the caller can put a text
/// field there), and the one being typed into, whose text the field draws.
#[derive(Debug, Default)]
pub struct TextBoxes {
    pub found: Vec<(InstanceId, Rect)>,
    pub typing: Option<InstanceId>,
    /// The innermost scrolling frame under the pointer, and how far it can
    /// scroll (in pixels, on each axis), so the mouse wheel can move it.
    pub scroll: Option<(InstanceId, egui::Vec2)>,
    /// Where each screen GUI object was drawn, from the view's top left
    /// corner, for scripts' AbsolutePosition and AbsoluteSize.
    pub rects: Vec<(InstanceId, Rect)>,
    /// The topmost object under the pointer that takes input while playing:
    /// a button, a text box or an Active object. Labels and frames let the
    /// press through to what's under them, as on the reference platform.
    pub input: GuiHit,
    /// Where every object that takes input while playing shows, in the
    /// order drawn (the last is on top), so a finger on one isn't taken
    /// for the touch controls and a second finger's tap finds its button.
    pub inputs: Vec<(InstanceId, ClassKind, Rect)>,
    /// Every screen GUI object the pointer is over (where it shows), in
    /// the order drawn, for MouseEnter and MouseLeave.
    pub under: Vec<InstanceId>,
    /// The object a controller has selected (the GUI service's
    /// SelectedObject), drawn with a highlight round it.
    pub navigated: Option<InstanceId>,
    /// The shapes of what scripts put over places in the world, if wanted.
    pub placed: Option<Vec<(std::ops::Range<usize>, Vec3)>>,
}

impl TextBoxes {
    /// The button a finger at `at` is on: the topmost object there that
    /// takes input, if it's a button (a text box over a button keeps the tap).
    pub fn button_at(&self, at: Pos2) -> Option<InstanceId> {
        let (id, class, _) = self.inputs.iter().rev().find(|(_, _, r)| r.contains(at))?;
        class.is_button().then_some(*id)
    }
}

/// Where the pointer is for the game's GUI this frame. A finger lifting
/// off a touch screen lets go and leaves in the same frame, so where it
/// let go is kept for that frame: otherwise the release lands on nothing
/// and the tap never clicks the button it pressed.
pub fn pointer_pos(input: &egui::InputState) -> Option<Pos2> {
    input.pointer.hover_pos().or(input.pointer.interact_pos())
}

fn color(c: Color3, alpha: f32) -> Color32 {
    let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    Color32::from_rgba_unmultiplied(byte(c.r), byte(c.g), byte(c.b), byte(alpha))
}

fn udim2(tree: &InstanceTree, id: InstanceId, property: Property) -> UDim2 {
    match tree.get(id, property) {
        Ok(PropertyValue::UDim2(u)) => u,
        _ => UDim2::default(),
    }
}

fn vec2(tree: &InstanceTree, id: InstanceId, property: Property) -> Vec2 {
    match tree.get(id, property) {
        Ok(PropertyValue::Vec2(v)) => v,
        _ => Vec2::ZERO,
    }
}

fn udim(tree: &InstanceTree, id: InstanceId, property: Property) -> UDim {
    match tree.get(id, property) {
        Ok(PropertyValue::UDim(u)) => u,
        _ => UDim::default(),
    }
}

/// The first child of `id` of `class`.
fn child_of_class(tree: &InstanceTree, id: InstanceId, class: ClassKind) -> Option<InstanceId> {
    if tree.children(id).map_or(true, |c| c.is_empty()) {
        return None;
    }
    let k = || kit(tree, id);
    match class {
        ClassKind::UIPadding => k().padding,
        ClassKind::UISizeConstraint => k().limits,
        ClassKind::UIAspectRatioConstraint => k().aspect,
        ClassKind::UIGridLayout => k().grid,
        ClassKind::UIListLayout => k().list,
        ClassKind::UICorner => k().corner,
        ClassKind::UIGradient => k().gradient,
        ClassKind::UITextSizeConstraint => k().text_limit,
        _ => tree.find_first_child_of_class(id, class).ok().flatten(),
    }
}

#[derive(Clone, Copy)]
struct Kit {
    padding: Option<InstanceId>,
    limits: Option<InstanceId>,
    aspect: Option<InstanceId>,
    grid: Option<InstanceId>,
    list: Option<InstanceId>,
    corner: Option<InstanceId>,
    gradient: Option<InstanceId>,
    text_limit: Option<InstanceId>,
    flex: Option<InstanceId>,
    scale: f32,
    auto: i64,
    canvas_auto: i64,
}

impl Kit {
    fn of(tree: &InstanceTree, id: InstanceId) -> Kit {
        let mut kit = Kit {
            padding: None,
            limits: None,
            aspect: None,
            grid: None,
            list: None,
            corner: None,
            gradient: None,
            text_limit: None,
            flex: None,
            scale: 1.0,
            auto: extra_enum(tree, id, "AutomaticSize").unwrap_or(0),
            canvas_auto: extra_enum(tree, id, "AutomaticCanvasSize").unwrap_or(0),
        };
        for &c in tree.children(id).unwrap_or_default() {
            let Ok(class) = tree.class(c) else { continue };
            let slot = match class {
                ClassKind::UIPadding => &mut kit.padding,
                ClassKind::UISizeConstraint => &mut kit.limits,
                ClassKind::UIAspectRatioConstraint => &mut kit.aspect,
                ClassKind::UIGridLayout => &mut kit.grid,
                ClassKind::UIListLayout => &mut kit.list,
                ClassKind::UICorner => &mut kit.corner,
                ClassKind::UIGradient => &mut kit.gradient,
                ClassKind::UITextSizeConstraint => &mut kit.text_limit,
                ClassKind::UIScale => {
                    kit.scale *= tree.get_number(c, Property::Scale).unwrap_or(1.0).max(0.0) as f32;
                    continue;
                }
                ClassKind::Other if tree.get_str(c, Property::OtherClass) == Some("UIFlexItem") => {
                    &mut kit.flex
                }
                _ => continue,
            };
            slot.get_or_insert(c);
        }
        kit
    }
}

fn kit(tree: &InstanceTree, id: InstanceId) -> Kit {
    MEMO.with_borrow_mut(|m| {
        if !m.on {
            return Kit::of(tree, id);
        }
        if let Some(kit) = m.kits.get(&id) {
            return *kit;
        }
        let kit = Kit::of(tree, id);
        if m.prints.contains_key(&id) {
            m.kits.insert(id, kit);
        }
        kit
    })
}

/// A kept property playlibre has no setting for (see
/// `InstanceTree::get_extra`), borrowed rather than copied: GUI drawing
/// reads several for every object every frame.
fn extra<'a>(tree: &'a InstanceTree, id: InstanceId, name: &str) -> Option<&'a PropertyValue> {
    tree.extras(id).ok()?.get(name)
}

/// The children of `id` made as a class PlayLibre keeps by name only
/// (such as UIFlexItem or UIShadow).
fn others_named<'a>(
    tree: &'a InstanceTree,
    id: InstanceId,
    name: &'a str,
) -> impl Iterator<Item = InstanceId> + 'a {
    tree.children(id).unwrap_or_default().iter().copied().filter(move |&c| {
        tree.class(c) == Ok(ClassKind::Other) && tree.get_str(c, Property::OtherClass) == Some(name)
    })
}

/// An enumeration kept in an instance's extras, by its number.
/// Whether a text object reads tags in its text (its RichText is on).
fn is_rich(tree: &InstanceTree, id: InstanceId) -> bool {
    matches!(extra(tree, id, "RichText"), Some(&PropertyValue::Bool(true)))
}

fn extra_enum(tree: &InstanceTree, id: InstanceId, name: &str) -> Option<i64> {
    match extra(tree, id, name) {
        Some(&PropertyValue::Number(n)) => Some(n as i64),
        _ => None,
    }
}

fn extra_bool(tree: &InstanceTree, id: InstanceId, name: &str, default: bool) -> bool {
    match extra(tree, id, name) {
        Some(&PropertyValue::Bool(b)) => b,
        _ => default,
    }
}

fn extra_vec2(tree: &InstanceTree, id: InstanceId, name: &str) -> Option<Vec2> {
    match extra(tree, id, name) {
        Some(&PropertyValue::Vec2(v)) => Some(v),
        _ => None,
    }
}

fn extra_color(tree: &InstanceTree, id: InstanceId, name: &str) -> Option<Color3> {
    match extra(tree, id, name) {
        Some(&PropertyValue::Color3(c)) => Some(c),
        _ => None,
    }
}

fn extra_number(tree: &InstanceTree, id: InstanceId, name: &str) -> Option<f32> {
    match extra(tree, id, name) {
        Some(&PropertyValue::Number(n)) => Some(n as f32),
        _ => None,
    }
}

/// The part of a picture an image object shows, in the picture's own 0..1
/// terms: the rectangle ImageRectOffset and ImageRectSize pick out (pixels
/// of a sprite sheet), or all of it when ImageRectSize is zero. Also the
/// size in pixels of what's shown.
pub fn image_rect(tree: &InstanceTree, id: InstanceId, picture: egui::Vec2) -> (Rect, egui::Vec2) {
    let full = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
    let size = extra_vec2(tree, id, "ImageRectSize").unwrap_or(Vec2::ZERO);
    if size.x <= 0.0 || size.y <= 0.0 || picture.x <= 0.0 || picture.y <= 0.0 {
        return (full, picture);
    }
    let offset = extra_vec2(tree, id, "ImageRectOffset").unwrap_or(Vec2::ZERO);
    let min = Pos2::new(offset.x / picture.x, offset.y / picture.y);
    let max = Pos2::new((offset.x + size.x) / picture.x, (offset.y + size.y) / picture.y);
    (Rect::from_min_max(min, max), egui::vec2(size.x, size.y))
}

/// The outline text objects draw round their letters with
/// TextStrokeTransparency below 1 (a UI stroke inside them wins).
fn text_stroke(tree: &InstanceTree, id: InstanceId, text_alpha: f32) -> Option<(Color32, f32)> {
    let transparency = extra_number(tree, id, "TextStrokeTransparency").unwrap_or(1.0);
    if transparency >= 1.0 {
        return None;
    }
    let c = extra_color(tree, id, "TextStrokeColor3").unwrap_or(Color3::new(0.0, 0.0, 0.0));
    Some((color(c, (1.0 - transparency) * text_alpha), 1.0))
}

/// Which ways a scrolling frame scrolls (ScrollingDirection: X is 1, Y 2
/// and XY, the default, 4), and not at all when ScrollingEnabled is off.
pub fn scroll_axes(tree: &InstanceTree, id: InstanceId) -> (bool, bool) {
    if !extra_bool(tree, id, "ScrollingEnabled", true) {
        return (false, false);
    }
    match extra_enum(tree, id, "ScrollingDirection") {
        Some(1) => (true, false),
        Some(2) => (false, true),
        _ => (true, true),
    }
}

/// A scrolling frame's canvas (pixels): its CanvasSize, grown to hold its
/// children along the axes AutomaticCanvasSize names (X 1, Y 2, XY 3), and
/// never smaller than the frame.
pub fn canvas_size(tree: &InstanceTree, id: InstanceId, frame: Rect, k: f32) -> egui::Vec2 {
    let axes = extra_enum(tree, id, "AutomaticCanvasSize").unwrap_or(0);
    let canvas = res2(udim2(tree, id, Property::CanvasSize), Vec2::new(frame.width(), frame.height()), k);
    let fixed = egui::vec2(canvas.x, canvas.y).max(frame.size());
    if axes == 0 {
        return fixed;
    }
    let bar = tree.get_number(id, Property::ScrollBarThickness).unwrap_or(12.0) as f32 * k;
    let (sideways, upright) = scroll_axes(tree, id);
    let inset = |name: &str, shows: bool| match extra_enum(tree, id, name) {
        Some(2) => bar,
        Some(1) if shows => bar,
        _ => 0.0,
    };
    let measure = |canvas: egui::Vec2| {
        // The scroll bars that show leave less room for what's inside.
        let taken = egui::vec2(
            inset("VerticalScrollBarInset", upright && canvas.y > frame.height() + 0.5),
            inset("HorizontalScrollBarInset", sideways && canvas.x > frame.width() + 0.5),
        );
        let origin = Rect::from_min_size(Pos2::ZERO, (frame.size() - taken).max(egui::Vec2::ZERO));
        let size = Vec2::new(origin.width(), origin.height());
        let held = held(tree, id, size, (false, false), Vec2::new(f32::INFINITY, f32::INFINITY), k);
        egui::vec2(
            if axes & 1 != 0 { fixed.x.max(held.x + taken.x) } else { fixed.x },
            if axes & 2 != 0 { fixed.y.max(held.y + taken.y) } else { fixed.y },
        )
    };
    let work = || {
        let first = measure(fixed);
        if first == fixed { first } else { measure(first) }
    };
    let Some(print) = inner_print(id) else { return work() };
    let key = (id, print, [frame.width(), frame.height(), k].map(f32::to_bits));
    let found = MEMO.with_borrow_mut(|m| {
        let pass = m.pass;
        m.canvases.get_mut(&key).map(|(c, used)| {
            *used = pass;
            *c
        })
    });
    if let Some(c) = found {
        return c;
    }
    let c = work();
    MEMO.with_borrow_mut(|m| {
        let pass = m.pass;
        m.canvases.insert(key, (c, pass));
    });
    c
}

/// The space the reference platform's top bar takes at the top of the screen, in pixels.
/// Screen GUIs start below it unless they ignore the inset.
pub const GUI_INSET: f32 = playlibre_script::GUI_INSET;

/// How many of the app's points one pixel of the game's GUI takes. On
/// Windows, Linux and in browsers, games lay out their GUI in the screen's
/// real pixels, as on the reference platform: a bigger or sharper screen
/// gives the game more pixels (ViewportSize grows), and pixel sizes stay
/// pixel sizes instead of being blown up by the computer's display scaling.
/// Macs, phones and tablets count in points there too, so nothing changes.
pub fn gui_px(ctx: &egui::Context) -> f32 {
    if cfg!(any(target_os = "macos", target_os = "ios", target_os = "android", target_arch = "wasm32")) {
        1.0 / ctx.zoom_factor()
    } else {
        points_per_gui_pixel(ctx.pixels_per_point())
    }
}

pub fn screen_px(ctx: &egui::Context, area: Rect) -> f32 {
    let wide = area.width() / area.height().max(1.0);
    gui_px(ctx) * (wide * 9.0 / 16.0).clamp(0.75, 1.0)
}

/// Where `world` is on screen, in the UI's points.
pub fn to_screen(
    ctx: &egui::Context,
    (cam, gt): (&bevy::prelude::Camera, &bevy::prelude::GlobalTransform),
    world: bevy::prelude::Vec3,
) -> Option<Pos2> {
    let p = cam.world_to_viewport(gt, world).ok()? / ctx.zoom_factor();
    Some(Pos2::new(p.x, p.y))
}

/// [`to_screen`] for many points seen by one camera: the camera's matrices
/// are worked out once instead of for every point (surface GUIs place each
/// corner of every letter this way).
struct Projector {
    clip_from_world: bevy::prelude::Mat4,
    viewport: bevy::math::Rect,
    zoom: f32,
}

impl Projector {
    fn new(
        ctx: &egui::Context,
        (cam, gt): (&bevy::prelude::Camera, &bevy::prelude::GlobalTransform),
    ) -> Option<Self> {
        let view_from_world = bevy::prelude::Mat4::from(gt.affine().inverse());
        Some(Self {
            clip_from_world: cam.clip_from_view() * view_from_world,
            viewport: cam.logical_viewport_rect()?,
            zoom: ctx.zoom_factor(),
        })
    }

    /// As [`to_screen`] does it.
    fn to_screen(&self, world: bevy::prelude::Vec3) -> Option<Pos2> {
        let ndc = self.clip_from_world.project_point3(world);
        if ndc.is_nan() || ndc.z < 0.0 || ndc.z > 1.0 {
            return None;
        }
        let at = (bevy::prelude::Vec2::new(ndc.x, -ndc.y) + bevy::prelude::Vec2::ONE) / 2.0
            * self.viewport.size()
            + self.viewport.min;
        Some(Pos2::new(at.x / self.zoom, at.y / self.zoom))
    }
}

pub fn labels(
    ui: &egui::Ui,
    tree: &InstanceTree,
    eye: Vec3,
    viewer: Option<InstanceId>,
    own: Option<InstanceId>,
) -> Vec<playlibre_engine::labels::Label> {
    thread_local! {
        static SIGHT: std::cell::RefCell<playlibre_engine::labels::Sight> = std::cell::RefCell::default();
    }
    let now = ui.ctx().input(|i| i.time);
    SIGHT.with_borrow_mut(|sight| {
        playlibre_engine::labels::labels_with(tree, eye, viewer, own, Some((sight, now)))
    })
}

/// Draws names and health bars over characters' heads (see
/// [`playlibre_engine::labels`]).
pub fn overhead_labels(
    ui: &egui::Ui,
    view: (&bevy::prelude::Camera, &bevy::prelude::GlobalTransform),
    labels: &[playlibre_engine::labels::Label],
) {
    let painter = ui.painter();
    let area = ui.max_rect();
    let ppp = ui.ctx().pixels_per_point();
    let (mut hit, mut boxes) = (None, TextBoxes::default());
    for label in labels {
        let at = bevy::prelude::Vec3::new(label.at.x, label.at.y, label.at.z);
        let Some(p) = to_screen(ui.ctx(), view, at + crate::kept_gui::lag(label.head)) else { continue };
        if !area.contains(p) {
            continue;
        }
        let print = hash(&(&label.name, label.health.map(f32::to_bits), ppp.to_bits()));
        let spot = crate::kept_gui::whole_pixels(p, ppp);
        crate::kept_gui::hanging(ui, Some(label.head), at, p, p, || {
            crate::gui_pieces::hanging(
                painter,
                label.head,
                print,
                spot,
                None,
                &mut hit,
                &mut boxes,
                |painter, _, _| overhead_label(painter, label, spot),
            );
        });
    }
}

fn hash(of: &impl std::hash::Hash) -> u64 {
    use std::hash::BuildHasher;
    foldhash::fast::FixedState::with_seed(0x51).hash_one(of)
}

fn overhead_label(painter: &egui::Painter, label: &playlibre_engine::labels::Label, p: Pos2) {
    let mut y = p.y;
    if let Some(health) = label.health {
        let size = egui::vec2(64.0, 7.0);
        let bar = Rect::from_center_size(Pos2::new(p.x, y - size.y / 2.0), size);
        painter.rect_filled(bar.expand(1.0), 2.0, Color32::from_black_alpha(170));
        let (r, g) =
            if health > 0.5 { ((2.0 - 2.0 * health) * 255.0, 255.0) } else { (255.0, health * 2.0 * 255.0) };
        let fill = Color32::from_rgb(r.clamp(0.0, 255.0) as u8, g.clamp(0.0, 255.0) as u8, 60);
        let mut left = bar;
        left.set_width(bar.width() * health);
        painter.rect_filled(left, 2.0, fill);
        y = bar.top() - 3.0;
    }
    if let Some(name) = &label.name {
        let galley = painter.layout_no_wrap(name.clone(), egui::FontId::proportional(15.0), Color32::WHITE);
        let at = Align2::CENTER_BOTTOM.anchor_size(Pos2::new(p.x, y), galley.size()).min;
        let shadow = Color32::from_black_alpha(200);
        painter.galley_with_override_text_color(at + egui::vec2(1.0, 1.0), galley.clone(), shadow);
        painter.galley(at, galley, Color32::WHITE);
    }
}

/// The camera's ray through `at`, in the UI's points.
pub fn ray_at(
    ctx: &egui::Context,
    (cam, gt): (&bevy::prelude::Camera, &bevy::prelude::GlobalTransform),
    at: Pos2,
) -> Option<bevy::prelude::Ray3d> {
    cam.viewport_to_world(gt, bevy::prelude::Vec2::new(at.x, at.y) * ctx.zoom_factor()).ok()
}

/// [`gui_px`] for a screen of `pixels_per_point`.
pub fn points_per_gui_pixel(pixels_per_point: f32) -> f32 {
    if cfg!(any(target_os = "macos", target_os = "ios", target_os = "android", target_arch = "wasm32")) {
        1.0
    } else {
        1.0 / pixels_per_point.clamp(0.25, 8.0)
    }
}

/// Whether a screen GUI covers the top bar too (IgnoreGuiInset, or
/// ScreenInsets set to None or DeviceSafeInsets).
pub fn ignores_inset(tree: &InstanceTree, screen: InstanceId) -> bool {
    matches!(extra(tree, screen, "IgnoreGuiInset"), Some(&PropertyValue::Bool(true)))
        || matches!(extra_enum(tree, screen, "ScreenInsets"), Some(0 | 1))
}

/// `u` resolved against `span`, with its offset (in pixels) times `k`, the
/// UI scale it is under.
fn res1(u: UDim, span: f32, k: f32) -> f32 {
    u.scale * span + u.offset * k
}

/// `u` resolved against `parent`, offsets times `k`.
fn res2(u: UDim2, parent: Vec2, k: f32) -> Vec2 {
    Vec2::new(u.x_scale * parent.x + u.x_offset * k, u.y_scale * parent.y + u.y_offset * k)
}

/// How much a GUI object's own UI scales (the UIScales inside it) enlarge
/// it and everything in it. Several multiply: a game can add one to fit a
/// panel on screen beside another that animates it popping open, and the
/// fit must not be lost behind the first one found.
fn own_scale(tree: &InstanceTree, id: InstanceId) -> f32 {
    if tree.children(id).map_or(true, |c| c.is_empty()) {
        return 1.0;
    }
    kit(tree, id).scale
}

/// A GUI object's size in its parent: its Size, with its SizeConstraint
/// (RelativeXX and RelativeYY size both axes from one side of the parent).
fn size_in(tree: &InstanceTree, id: InstanceId, parent: Vec2, k: f32) -> Vec2 {
    let base = match extra(tree, id, "SizeConstraint") {
        Some(&PropertyValue::Number(n)) if n as i64 == 1 => Vec2::new(parent.x, parent.x),
        Some(&PropertyValue::Number(n)) if n as i64 == 2 => Vec2::new(parent.y, parent.y),
        _ => parent,
    };
    res2(udim2(tree, id, Property::GuiSize), base, k)
}

/// How round each corner of a box is, in pixels: top left, top right,
/// bottom right and bottom left.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
struct Round([f32; 4]);

impl Round {
    fn most(self) -> f32 {
        self.0.into_iter().fold(0.0, f32::max)
    }

    fn shrunk(self, by: f32) -> Self {
        Self(self.0.map(|r| (r - by).max(0.0)))
    }
}

impl From<Round> for egui::CornerRadius {
    fn from(Round(r): Round) -> Self {
        let [nw, ne, se, sw] = r.map(|r| r.round().clamp(0.0, 255.0) as u8);
        Self { nw, ne, sw, se }
    }
}

/// How round a GUI object's corners are, in pixels, from a UI corner inside
/// it: its CornerRadius, but for corners with a radius of their own.
fn rounding(tree: &InstanceTree, id: InstanceId, rect: Rect, k: f32) -> Round {
    let Some(corner) = child_of_class(tree, id, ClassKind::UICorner) else { return Round::default() };
    let short = rect.width().min(rect.height());
    let all = udim(tree, corner, Property::CornerRadius);
    Round(playlibre_script::names::CORNER_RADII.map(|name| {
        let own = match extra(tree, corner, name) {
            Some(&PropertyValue::UDim(u)) => u,
            _ => all,
        };
        res1(own, short, k).clamp(0.0, short / 2.0)
    }))
}

/// The space inside `rect` left after a UI padding in `id`.
fn padded(tree: &InstanceTree, id: InstanceId, rect: Rect, k: f32) -> Rect {
    let Some(pad) = child_of_class(tree, id, ClassKind::UIPadding) else { return rect };
    let (w, h) = (rect.width(), rect.height());
    let left = res1(udim(tree, pad, Property::PaddingLeft), w, k);
    let right = res1(udim(tree, pad, Property::PaddingRight), w, k);
    let top = res1(udim(tree, pad, Property::PaddingTop), h, k);
    let bottom = res1(udim(tree, pad, Property::PaddingBottom), h, k);
    let min = Pos2::new(rect.min.x + left, rect.min.y + top);
    let max = Pos2::new((rect.max.x - right).max(min.x), (rect.max.y - bottom).max(min.y));
    Rect::from_min_max(min, max)
}

fn by_layout_order(tree: &InstanceTree, layout: InstanceId, items: &mut [(InstanceId, ClassKind)]) {
    if extra_enum(tree, layout, "SortOrder") == Some(0) {
        items.sort_by(|a, b| tree.name(a.0).unwrap_or("").cmp(tree.name(b.0).unwrap_or("")));
        return;
    }
    // Lowest LayoutOrder first; ties keep their order in the tree.
    items.sort_by(|a, b| {
        let order = |id| tree.get_number(id, Property::LayoutOrder).unwrap_or(0.0);
        order(a.0).total_cmp(&order(b.0))
    });
}

/// The visible GUI objects inside `parent`, in drawing order, each with its
/// rectangle. A list or grid layout inside `parent` lines them up instead of
/// using their positions. Higher ZIndex is drawn later (on top).
#[cfg(test)]
fn arrange(tree: &InstanceTree, parent: InstanceId, rect: Rect) -> Vec<(InstanceId, ClassKind, Rect)> {
    arrange_scaled(tree, parent, rect, 1.0).iter().collect()
}

/// [`arrange`] for children under a UI scale of `k` (the parent's own
/// scale included).
fn arrange_scaled(tree: &InstanceTree, parent: InstanceId, rect: Rect, k: f32) -> Arranged {
    arranged(tree, parent, rect, k, true)
}

/// The GUI objects in a parent and their rectangles (see [`arranged`]):
/// worked out in a box of the parent's size at the origin, and moved to
/// where the parent is when read, so a list that only moves (scrolls) is
/// not worked out again.
struct Arranged {
    placed: Placed,
    at: egui::Vec2,
}

impl Arranged {
    fn iter(&self) -> impl Iterator<Item = (InstanceId, ClassKind, Rect)> + '_ {
        self.placed.iter().map(|&(c, class, r)| (c, class, moved(r, self.at)))
    }
}

/// The visible GUI objects inside `parent` and their rectangles, in tree
/// order (or drawing order when `sorted`), kept from earlier passes
/// while nothing inside `parent` changed (see [`Memo`]).
fn arranged(tree: &InstanceTree, parent: InstanceId, rect: Rect, k: f32, sorted: bool) -> Arranged {
    let at = rect.min.to_vec2();
    let size = rect.size();
    let origin = Rect::from_min_size(Pos2::ZERO, size);
    let work = || -> Placed {
        if !sorted {
            return arrange_now(tree, parent, origin, k).into();
        }
        // The same arrangement in drawing order (a scrolling frame's
        // canvas has just been measured from it).
        let mut out = arranged(tree, parent, origin, k, false).placed.to_vec();
        out.sort_by(|a, b| {
            let z = |id| tree.get_number(id, Property::ZIndex).unwrap_or(1.0);
            z(a.0).total_cmp(&z(b.0))
        });
        out.into()
    };
    let Some(print) = inner_print(parent) else { return Arranged { placed: work(), at } };
    let key = (parent, print, [size.x, size.y, k].map(f32::to_bits), sorted);
    let found = MEMO.with_borrow_mut(|m| {
        let pass = m.pass;
        m.arranged.get_mut(&key).map(|(p, used)| {
            *used = pass;
            p.clone()
        })
    });
    if let Some(placed) = found {
        return Arranged { placed, at };
    }
    let placed = work();
    MEMO.with_borrow_mut(|m| {
        let pass = m.pass;
        m.arranged.insert(key, (placed.clone(), pass));
    });
    Arranged { placed, at }
}

fn arrange_unsorted(tree: &InstanceTree, parent: InstanceId, rect: Rect, k: f32) -> Arranged {
    arranged(tree, parent, rect, k, false)
}

fn arrange_now(
    tree: &InstanceTree,
    parent: InstanceId,
    rect: Rect,
    k: f32,
) -> Vec<(InstanceId, ClassKind, Rect)> {
    let start = rect.min.to_vec2();
    let rect = padded(tree, parent, rect, k);
    let mut items = shown_in(tree, parent);
    if let Some(grid) = child_of_class(tree, parent, ClassKind::UIGridLayout) {
        by_layout_order(tree, grid, &mut items);
        let parent_size = Vec2::new(rect.width(), rect.height());
        let Grid { cell, gap, rows_first, per_line, cols, rows, block } =
            Grid::of(tree, grid, items.len(), parent_size, rect.size(), k);
        let (cw, ch) = (cell.x, cell.y);
        let place = |align: Option<i64>, free: f32| match align {
            Some(0) => free / 2.0,
            Some(2) => free,
            _ => 0.0,
        };
        let origin = Pos2::new(
            rect.min.x + place(extra_enum(tree, grid, "HorizontalAlignment"), rect.width() - block.x),
            rect.min.y + place(extra_enum(tree, grid, "VerticalAlignment"), rect.height() - block.y),
        );
        let corner = extra_enum(tree, grid, "StartCorner").unwrap_or(0);
        let (from_right, from_bottom) = (corner == 1 || corner == 3, corner >= 2);
        return items
            .into_iter()
            .enumerate()
            .map(|(i, (c, class))| {
                let (line, along) = (i / per_line, i % per_line);
                let (mut col, mut row) = if rows_first { (along, line) } else { (line, along) };
                if from_right {
                    col = cols.saturating_sub(1) - col.min(cols.saturating_sub(1));
                }
                if from_bottom {
                    row = rows.saturating_sub(1) - row.min(rows.saturating_sub(1));
                }
                let min =
                    Pos2::new(origin.x + col as f32 * (cw + gap.x), origin.y + row as f32 * (ch + gap.y));
                let size = limited(tree, c, cell, parent_size, k);
                (c, class, Rect::from_min_size(min, egui::vec2(size.x.max(0.0), size.y.max(0.0))))
            })
            .collect();
    }
    if let Some(cells) = table_cells(tree, parent) {
        let at = |c| cells.iter().find(|(id, _)| *id == c).map(|(_, r)| moved(*r, start));
        return items.into_iter().filter_map(|(c, class)| Some((c, class, at(c)?))).collect();
    }
    let Some(list) = child_of_class(tree, parent, ClassKind::UIListLayout) else {
        return items.into_iter().map(|(c, class)| (c, class, layout(tree, c, rect, k))).collect();
    };
    if stands_for(tree, list, "UITableLayout") {
        return Table::of(tree, parent, list, rect.size(), k).place(rect);
    }
    let flow = Flow::of(tree, list, rect.size(), k);
    by_layout_order(tree, list, &mut items);
    let parent_size = Vec2::new(rect.width(), rect.height());
    let sized: Vec<(InstanceId, ClassKind, egui::Vec2)> = items
        .into_iter()
        .map(|(c, class)| {
            let size = constrained(tree, c, size_in(tree, c, parent_size, k), parent_size, k);
            (c, class, egui::vec2(size.x.max(0.0), size.y.max(0.0)))
        })
        .collect();
    if stands_for(tree, list, "UIPageLayout") {
        let at = extra_number(tree, list, "PageAt").unwrap_or(0.0);
        let step = flow.along(rect.size()) + flow.gap;
        return sized
            .into_iter()
            .enumerate()
            .map(|(i, (c, class, size))| {
                let shift = (i as f32 - at) * step;
                let spot = flow.place(&[size], rect.size())[0]
                    + if flow.horizontal { egui::vec2(shift, 0.0) } else { egui::vec2(0.0, shift) };
                (c, class, Rect::from_min_size(rect.min + spot, size))
            })
            .collect();
    }
    let sizes: Vec<egui::Vec2> = sized.iter().map(|(_, _, s)| *s).collect();
    let flex: Vec<FlexItem> = sized.iter().map(|(c, _, _)| FlexItem::of(tree, *c, k)).collect();
    if flow.flexes() || flex.iter().any(|f| f.set) {
        let across = |i: usize, along: f32| across_at(tree, sized[i].0, along, &flow, parent_size, k);
        let boxes = flow.flex(&sizes, &flex, &across, rect.size()).0;
        return sized
            .into_iter()
            .zip(boxes)
            .map(|((c, class, _), (at, size))| (c, class, Rect::from_min_size(rect.min + at, size)))
            .collect();
    }
    let spots = flow.place(&sizes, rect.size());
    sized
        .into_iter()
        .zip(spots)
        .map(|((c, class, size), at)| (c, class, Rect::from_min_size(rect.min + at, size)))
        .collect()
}

/// Whether a list layout was made as the layout class `name`.
fn stands_for(tree: &InstanceTree, list: InstanceId, name: &str) -> bool {
    matches!(extra(tree, list, "ClassName"), Some(PropertyValue::String(c)) if c == name)
}

type Cells = std::rc::Rc<[(InstanceId, Rect)]>;

thread_local! {
    /// Where the cells of each table's rows go in their row.
    static CELLS: std::cell::RefCell<foldhash::HashMap<InstanceId, Cells>> =
        std::cell::RefCell::new(foldhash::HashMap::default());
}

/// The cells of `row`, when it is a row (or column) of a table.
fn table_cells(tree: &InstanceTree, row: InstanceId) -> Option<Cells> {
    let table = tree.parent(row).ok().flatten()?;
    let list = child_of_class(tree, table, ClassKind::UIListLayout)?;
    if !stands_for(tree, list, "UITableLayout") {
        return None;
    }
    CELLS.with_borrow(|c| c.get(&row).cloned())
}

/// A table layout: the GUI objects beside it are its rows, and theirs its
/// cells (columns and their cells with MajorAxis ColumnMajor). Cells in a
/// row are as tall as its tallest, and in a column as wide as its widest.
struct Table {
    lines: Vec<(InstanceId, ClassKind)>,
    cells: Vec<Vec<InstanceId>>,
    /// Column widths and row heights.
    widths: Vec<f32>,
    heights: Vec<f32>,
    gap: Vec2,
    columns: bool,
    align: (i64, i64),
    room: Vec2,
    k: f32,
    block: egui::Vec2,
}

impl Table {
    fn of(tree: &InstanceTree, parent: InstanceId, list: InstanceId, room: egui::Vec2, k: f32) -> Table {
        let room = Vec2::new(room.x, room.y);
        let columns = extra_enum(tree, list, "MajorAxis") == Some(1);
        let gap = match extra(tree, list, "Padding") {
            Some(&PropertyValue::UDim2(u)) => res2(u, room, k),
            _ => Vec2::ZERO,
        };
        let mut lines = shown_in(tree, parent);
        by_layout_order(tree, list, &mut lines);
        let cells: Vec<Vec<InstanceId>> = lines
            .iter()
            .map(|(line, _)| {
                let mut cells = shown_in(tree, *line);
                by_layout_order(tree, list, &mut cells);
                cells.into_iter().map(|(c, _)| c).collect()
            })
            .collect();
        let most = cells.iter().map(Vec::len).max().unwrap_or(0);
        let (cols, rows) = if columns { (lines.len(), most) } else { (most, lines.len()) };
        let long =
            |sizes: &[f32], gap: f32| sizes.iter().sum::<f32>() + gap * sizes.len().saturating_sub(1) as f32;
        let share = |on: &str, span: f32, gap: f32, n: usize| {
            (extra_bool(tree, list, on, false) && n > 0)
                .then(|| ((span - gap * (n - 1) as f32) / n as f32).max(0.0))
        };
        let wide = share("FillEmptySpaceColumns", room.x, gap.x, cols);
        let tall = share("FillEmptySpaceRows", room.y, gap.y, rows);
        let mut widths = vec![wide.unwrap_or(0.0); cols];
        let mut heights = vec![tall.unwrap_or(0.0); rows];
        for (i, line) in cells.iter().enumerate() {
            for (j, &cell) in line.iter().enumerate() {
                let (col, row) = if columns { (i, j) } else { (j, i) };
                let mut size = size_in(tree, cell, room, k);
                size = Vec2::new(wide.unwrap_or(size.x), tall.unwrap_or(size.y));
                let size = constrained(tree, cell, size, room, k);
                widths[col] = widths[col].max(size.x);
                heights[row] = heights[row].max(size.y);
            }
        }
        let block = egui::vec2(long(&widths, gap.x), long(&heights, gap.y));
        let align = |name| extra_enum(tree, list, name).unwrap_or(1);
        let align = (align("HorizontalAlignment"), align("VerticalAlignment"));
        let table = Table { lines, cells, widths, heights, gap, columns, align, room, k, block };
        CELLS.with_borrow_mut(|kept| {
            if kept.len() > 4096 {
                kept.clear();
            }
            for (i, (line, _)) in table.lines.iter().enumerate() {
                kept.insert(*line, table.cells_of(tree, i));
            }
        });
        table
    }

    fn starts(sizes: &[f32], gap: f32) -> Vec<f32> {
        let next = |at: &mut f32, size: &f32| {
            let start = *at;
            *at += size + gap;
            Some(start)
        };
        sizes.iter().scan(0.0, next).collect()
    }

    fn cells_of(&self, tree: &InstanceTree, line: usize) -> Cells {
        let (sizes, gap) =
            if self.columns { (&self.heights, self.gap.y) } else { (&self.widths, self.gap.x) };
        let starts = Table::starts(sizes, gap);
        self.cells[line]
            .iter()
            .enumerate()
            .map(|(j, &cell)| {
                let (at, size) = if self.columns {
                    (egui::vec2(0.0, starts[j]), Vec2::new(self.widths[line], sizes[j]))
                } else {
                    (egui::vec2(starts[j], 0.0), Vec2::new(sizes[j], self.heights[line]))
                };
                let size = limited(tree, cell, size, self.room, self.k);
                (cell, Rect::from_min_size(at.to_pos2(), egui::vec2(size.x.max(0.0), size.y.max(0.0))))
            })
            .collect()
    }

    fn place(self, rect: Rect) -> Vec<(InstanceId, ClassKind, Rect)> {
        let place = |align: i64, free: f32| match align {
            0 => free / 2.0,
            2 => free,
            _ => 0.0,
        };
        let free = rect.size() - self.block;
        let min = rect.min + egui::vec2(place(self.align.0, free.x), place(self.align.1, free.y));
        let (xs, ys) = (Table::starts(&self.widths, self.gap.x), Table::starts(&self.heights, self.gap.y));
        self.lines
            .iter()
            .enumerate()
            .map(|(i, &(line, class))| {
                let (at, size) = if self.columns {
                    (egui::vec2(xs[i], 0.0), egui::vec2(self.widths[i], self.block.y))
                } else {
                    (egui::vec2(0.0, ys[i]), egui::vec2(self.block.x, self.heights[i]))
                };
                (line, class, Rect::from_min_size(min + at, size))
            })
            .collect()
    }
}

/// How a grid layout splits a box into cells.
struct Grid {
    cell: Vec2,
    gap: Vec2,
    rows_first: bool,
    per_line: usize,
    cols: usize,
    rows: usize,
    /// How much room the cells take (AbsoluteContentSize).
    block: egui::Vec2,
}

impl Grid {
    /// `count` cells sized by `parent`, on lines as long as `room`.
    fn of(
        tree: &InstanceTree,
        grid: InstanceId,
        count: usize,
        parent: Vec2,
        room: egui::Vec2,
        k: f32,
    ) -> Grid {
        let cell = res2(udim2(tree, grid, Property::CellSize), parent, k);
        let gap = res2(udim2(tree, grid, Property::CellPadding), parent, k);
        let cell = at_ratio(tree, grid, Vec2::new(cell.x.max(0.0), cell.y.max(0.0)), parent);
        let rows_first = tree.get_enum(grid, Property::FillDirection)
            != Some(playlibre_instance::EnumValue::FillDirection(
                playlibre_instance::FillDirection::Vertical,
            ));
        let (span, size, space) = if rows_first { (room.x, cell.x, gap.x) } else { (room.y, cell.y, gap.y) };
        // How many cells fit on a line (at least one): four quarters do,
        // whatever the rounding.
        let mut per_line = if span.is_finite() {
            (((span + space) / (size + space).max(1.0) + 1e-3).floor() as usize).max(1)
        } else {
            count.max(1)
        };
        if let Some(most) = extra_number(tree, grid, "FillDirectionMaxCells").filter(|n| *n >= 1.0) {
            per_line = per_line.min(most as usize);
        }
        let lines = count.div_ceil(per_line);
        let used = count.min(per_line);
        let (cols, rows) = if rows_first { (used, lines) } else { (lines, used) };
        let long = |n: usize, size: f32, gap: f32| if n > 0 { n as f32 * (size + gap) - gap } else { 0.0 };
        let block = egui::vec2(long(cols, cell.x, gap.x), long(rows, cell.y, gap.y));
        Grid { cell, gap, rows_first, per_line, cols, rows, block }
    }
}

/// How a list layout lines things up: which way it fills, the gap between
/// them, how it aligns them and whether it wraps onto more lines.
struct Flow {
    horizontal: bool,
    gap: f32,
    /// Alignment along the fill direction and across it, as the reference
    /// platform numbers them: Center = 0, Left/Top = 1, Right/Bottom = 2.
    along: i64,
    across: i64,
    wraps: bool,
    /// How spare room is shared out along the fill direction and across it
    /// (HorizontalFlex and VerticalFlex, as UIFlexAlignment numbers them:
    /// None = 0, Fill = 1, SpaceAround = 2, SpaceBetween = 3, SpaceEvenly = 4).
    main_flex: i64,
    cross_flex: i64,
    /// ItemLineAlignment: Automatic = 0, Start = 1, Center = 2, End = 3,
    /// Stretch = 4.
    line_align: i64,
}

/// What a UIFlexItem inside a list's item asks of it.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct FlexItem {
    /// It has a UIFlexItem at all (that alone makes the list a flex one).
    set: bool,
    grow: f32,
    shrink: f32,
    /// Its own ItemLineAlignment (0 = the list's).
    line_align: i64,
    /// The sizes its size constraint keeps it between.
    limits: Option<(egui::Vec2, egui::Vec2)>,
    /// The axes it sizes itself on (AutomaticSize).
    auto: i64,
}

impl FlexItem {
    fn of(tree: &InstanceTree, id: InstanceId, k: f32) -> FlexItem {
        let limits = child_of_class(tree, id, ClassKind::UISizeConstraint).map(|c| {
            let k = k * own_scale(tree, id);
            let v = |p| {
                let v = vec2(tree, c, p);
                egui::vec2(v.x * k, v.y * k)
            };
            let lo = v(Property::MinSize);
            (lo, v(Property::MaxSize).max(lo))
        });
        let auto = extra_enum(tree, id, "AutomaticSize").unwrap_or(0);
        let flex = tree.children(id).is_ok_and(|c| !c.is_empty()).then(|| kit(tree, id).flex).flatten();
        let Some(item) = flex else {
            return FlexItem { limits, auto, ..Default::default() };
        };
        // FlexMode: None = 0, Grow = 1, Shrink = 2, Fill = 3, Custom = 4.
        let (grow, shrink) = match extra_enum(tree, item, "FlexMode").unwrap_or(0) {
            1 => (1.0, 0.0),
            2 => (0.0, 1.0),
            3 => (1.0, 1.0),
            4 => (
                extra_number(tree, item, "GrowRatio").unwrap_or(0.0).max(0.0),
                extra_number(tree, item, "ShrinkRatio").unwrap_or(0.0).max(0.0),
            ),
            _ => (0.0, 0.0),
        };
        FlexItem {
            set: true,
            grow,
            shrink,
            line_align: extra_enum(tree, item, "ItemLineAlignment").unwrap_or(0),
            limits,
            auto,
        }
    }

    fn within(&self, size: f32, axis: impl Fn(egui::Vec2) -> f32) -> f32 {
        self.limits.map_or(size, |(lo, hi)| size.max(axis(lo)).min(axis(hi)))
    }
}

impl Flow {
    fn of(tree: &InstanceTree, list: InstanceId, room: egui::Vec2, k: f32) -> Flow {
        let horizontal = tree.get_enum(list, Property::FillDirection)
            == Some(playlibre_instance::EnumValue::FillDirection(
                playlibre_instance::FillDirection::Horizontal,
            ));
        let span = if horizontal { room.x } else { room.y };
        let gap = res1(udim(tree, list, Property::Padding), span, k);
        let h_align = extra_enum(tree, list, "HorizontalAlignment").unwrap_or(1);
        let v_align = extra_enum(tree, list, "VerticalAlignment").unwrap_or(1);
        let (along, across) = if horizontal { (h_align, v_align) } else { (v_align, h_align) };
        let h_flex = extra_enum(tree, list, "HorizontalFlex").unwrap_or(0);
        let v_flex = extra_enum(tree, list, "VerticalFlex").unwrap_or(0);
        let (main_flex, cross_flex) = if horizontal { (h_flex, v_flex) } else { (v_flex, h_flex) };
        Flow {
            horizontal,
            gap,
            along,
            across,
            wraps: extra_bool(tree, list, "Wraps", false),
            main_flex,
            cross_flex,
            line_align: extra_enum(tree, list, "ItemLineAlignment").unwrap_or(0),
        }
    }

    /// Whether the list itself asks for flex layout.
    fn flexes(&self) -> bool {
        self.main_flex != 0 || self.cross_flex != 0 || self.line_align != 0
    }

    fn vec(&self, along: f32, across: f32) -> egui::Vec2 {
        if self.horizontal { egui::vec2(along, across) } else { egui::vec2(across, along) }
    }

    /// Flex layout: where each item goes, from the top left of a box of
    /// `area`, and how big it ends up. Items with room to spare grow by
    /// their grow ratios (every item, under Fill), and shrink by their
    /// shrink ratios when the line is too long; what is left is spread by
    /// the Space modes. Across the line each item is aligned, or stretched,
    /// by its own or the list's ItemLineAlignment. `across_at` measures an
    /// item again once its length changed (wrapped text gets taller). Also
    /// how much room the lines take.
    fn flex(
        &self,
        sizes: &[egui::Vec2],
        items: &[FlexItem],
        across_at: &dyn Fn(usize, f32) -> f32,
        area: egui::Vec2,
    ) -> (Vec<(egui::Vec2, egui::Vec2)>, egui::Vec2) {
        let place = |align: i64, free: f32| match align {
            0 => free / 2.0,
            2 => free,
            _ => 0.0,
        };
        // Leading space and extra gap for `free` spare room over `n` items or lines.
        let spread = |mode: i64, free: f32, n: usize, align: i64| -> (f32, f32) {
            let n = n.max(1) as f32;
            match mode {
                2 if free > 0.0 => (free / (2.0 * n), free / n),
                3 if free > 0.0 && n > 1.0 => (0.0, free / (n - 1.0)),
                4 if free > 0.0 => (free / (n + 1.0), free / (n + 1.0)),
                _ => (place(align, free), 0.0),
            }
        };
        let room = self.along(area);
        let lines = self.lines(sizes, room);
        let mut out = vec![(egui::Vec2::ZERO, egui::Vec2::ZERO); sizes.len()];
        let mut alongs: Vec<f32> = sizes.iter().map(|s| self.along(*s)).collect();
        let fill = self.main_flex == 1;
        let share = |i: usize, grows: bool| match (items[i].set, grows) {
            (true, true) => items[i].grow,
            (true, false) => items[i].shrink * self.along(sizes[i]),
            (false, true) => f32::from(fill),
            (false, false) => f32::from(fill) * self.along(sizes[i]),
        };
        for line in &lines {
            let spare = room - self.length(&sizes[line.clone()]);
            if spare == 0.0 || !spare.is_finite() {
                continue;
            }
            // An item stopped by its size constraint leaves its part to the others.
            let mut open: Vec<usize> = line.clone().filter(|&i| share(i, spare > 0.0) > 0.0).collect();
            let mut free = spare;
            while !open.is_empty() && free * spare > 0.0 {
                let total: f32 = open.iter().map(|&i| share(i, spare > 0.0)).sum();
                let size = |i: usize| {
                    let wants = self.along(sizes[i]) + free * share(i, spare > 0.0) / total;
                    (wants, items[i].within(wants.max(0.0), |v| self.along(v)))
                };
                let stopped: Vec<usize> = open
                    .iter()
                    .copied()
                    .filter(|&i| {
                        let (wants, gets) = size(i);
                        (wants - gets) * spare > 1e-3
                    })
                    .collect();
                if stopped.is_empty() {
                    for &i in &open {
                        alongs[i] = size(i).1;
                    }
                    break;
                }
                for &i in &stopped {
                    alongs[i] = size(i).1;
                }
                for &i in &stopped {
                    free -= alongs[i] - self.along(sizes[i]);
                }
                open.retain(|i| !stopped.contains(i));
            }
        }
        let grown = if self.horizontal { 2 } else { 1 };
        let acrosses: Vec<f32> = sizes
            .iter()
            .enumerate()
            .map(|(i, s)| {
                if items[i].auto & grown != 0 && (alongs[i] - self.along(*s)).abs() > 0.01 {
                    across_at(i, alongs[i])
                } else {
                    self.across(*s)
                }
            })
            .collect();
        let tallest: Vec<f32> =
            lines.iter().map(|l| acrosses[l.clone()].iter().copied().fold(0.0, f32::max)).collect();
        let line_length = |l: &std::ops::Range<usize>| {
            alongs[l.clone()].iter().sum::<f32>() + self.gap * l.len().saturating_sub(1) as f32
        };
        let block = |c: &[f32]| c.iter().sum::<f32>() + self.gap * c.len().saturating_sub(1) as f32;
        let content = self.vec(lines.iter().map(line_length).fold(0.0, f32::max), block(&tallest));
        // Across: one line has the whole box; several each have their tallest.
        let mut crosses: Vec<f32> = if lines.len() == 1 { vec![self.across(area)] } else { tallest };
        let mut cross_free = if lines.len() == 1 { 0.0 } else { self.across(area) - block(&crosses) };
        if self.cross_flex == 1 && cross_free > 0.0 {
            let each = cross_free / crosses.len() as f32;
            crosses.iter_mut().for_each(|c| *c += each);
            cross_free = 0.0;
        }
        let (mut cross_at, cross_gap) = spread(self.cross_flex, cross_free, lines.len(), self.across);
        for (line, cross) in lines.iter().zip(&crosses) {
            let (mut cursor, extra_gap) =
                spread(self.main_flex, room - line_length(line), line.len(), self.along);
            for i in line.clone() {
                let mut across = acrosses[i];
                let stretched = items[i].within(*cross, |v| self.across(v));
                let how = if items[i].line_align != 0 { items[i].line_align } else { self.line_align };
                let off = match how {
                    1 => 0.0,
                    2 => (cross - across) / 2.0,
                    3 => cross - across,
                    4 => {
                        across = stretched;
                        0.0
                    }
                    // Automatic: stretched under Fill across, else the list's alignment.
                    _ if self.cross_flex == 1 => {
                        across = stretched;
                        0.0
                    }
                    _ => place(self.across, cross - across),
                };
                out[i] = (self.vec(cursor, cross_at + off), self.vec(alongs[i], across.max(0.0)));
                cursor += alongs[i] + self.gap + extra_gap;
            }
            cross_at += cross + self.gap + cross_gap;
        }
        (out, content)
    }

    fn along(&self, s: egui::Vec2) -> f32 {
        if self.horizontal { s.x } else { s.y }
    }

    fn across(&self, s: egui::Vec2) -> f32 {
        if self.horizontal { s.y } else { s.x }
    }

    /// The items split into lines: all on one, or (when it wraps) as many
    /// as fit in `room` along the fill direction on each.
    fn lines(&self, sizes: &[egui::Vec2], room: f32) -> Vec<std::ops::Range<usize>> {
        let mut lines = Vec::new();
        let mut start = 0;
        let mut used = 0.0;
        for (i, s) in sizes.iter().enumerate() {
            let next = if i == start { self.along(*s) } else { used + self.gap + self.along(*s) };
            if self.wraps && i > start && next > room + 0.01 {
                lines.push(start..i);
                start = i;
                used = self.along(*s);
            } else {
                used = next;
            }
        }
        if start < sizes.len() || lines.is_empty() {
            lines.push(start..sizes.len());
        }
        lines
    }

    /// How long a line is along the fill direction, gaps included.
    fn length(&self, sizes: &[egui::Vec2]) -> f32 {
        sizes.iter().map(|s| self.along(*s)).sum::<f32>() + self.gap * sizes.len().saturating_sub(1) as f32
    }

    /// How much room the items take (AbsoluteContentSize), laid out in
    /// `room` along the fill direction. Alignment plays no part in it.
    fn content(&self, sizes: &[egui::Vec2], room: f32) -> egui::Vec2 {
        let lines = self.lines(sizes, room);
        let along = lines.iter().map(|l| self.length(&sizes[l.clone()])).fold(0.0, f32::max);
        let across = lines
            .iter()
            .map(|l| sizes[l.clone()].iter().map(|s| self.across(*s)).fold(0.0, f32::max))
            .sum::<f32>()
            + self.gap * lines.len().saturating_sub(1) as f32;
        if self.horizontal { egui::vec2(along, across) } else { egui::vec2(across, along) }
    }

    /// Where each item goes, from the top left of a box of `area`.
    fn place(&self, sizes: &[egui::Vec2], area: egui::Vec2) -> Vec<egui::Vec2> {
        let place = |align: i64, free: f32| match align {
            0 => free / 2.0,
            2 => free,
            _ => 0.0,
        };
        let room = self.along(area);
        let lines = self.lines(sizes, room);
        // One line lines its items up across the whole box; several are
        // stacked as a block, each item aligned within its own line.
        let crosses: Vec<f32> = if lines.len() == 1 {
            vec![self.across(area)]
        } else {
            lines
                .iter()
                .map(|l| sizes[l.clone()].iter().map(|s| self.across(*s)).fold(0.0, f32::max))
                .collect()
        };
        let block = crosses.iter().sum::<f32>() + self.gap * crosses.len().saturating_sub(1) as f32;
        let mut cross_at = if lines.len() == 1 { 0.0 } else { place(self.across, self.across(area) - block) };
        let mut out = Vec::with_capacity(sizes.len());
        for (line, cross) in lines.iter().zip(&crosses) {
            let row = &sizes[line.clone()];
            let mut cursor = place(self.along, room - self.length(row));
            for s in row {
                let off = cross_at + place(self.across, cross - self.across(*s));
                out.push(if self.horizontal { egui::vec2(cursor, off) } else { egui::vec2(off, cursor) });
                cursor += self.along(*s) + self.gap;
            }
            cross_at += cross + self.gap;
        }
        out
    }
}

/// A GUI object's size after its UI scale, size constraint and aspect
/// ratio constraint.
fn constrained(tree: &InstanceTree, id: InstanceId, size: Vec2, parent: Vec2, k: f32) -> Vec2 {
    let Some(print) = outer_print(id) else { return constrained_now(tree, id, size, parent, k) };
    let most = most_auto(tree, id, parent);
    let by = if fits_parent(tree, id) { parent } else { Vec2::ZERO };
    let key = (id, print, [size.x, size.y, by.x, by.y, k, most.x, most.y].map(f32::to_bits));
    let found = MEMO.with_borrow_mut(|m| {
        let pass = m.pass;
        m.sizes.get_mut(&key).map(|(s, used)| {
            *used = pass;
            *s
        })
    });
    if let Some(s) = found {
        return s;
    }
    let s = constrained_now(tree, id, size, parent, k);
    MEMO.with_borrow_mut(|m| {
        let pass = m.pass;
        m.sizes.insert(key, (s, pass));
    });
    s
}

/// What one arrangement of a GUI object's children is: each child, its
/// class and its rectangle.
type Placed = std::rc::Rc<[(InstanceId, ClassKind, Rect)]>;

/// What an arrangement is kept under: the object, its print, its size and
/// UI scale, and whether it is in drawing order.
type ArrangeKey = (InstanceId, u64, [u32; 3], bool);

/// Layout kept from one frame to the next. Every GUI object drawn gets a
/// print of itself and everything inside it (which objects are in it and
/// their properties); a size or arrangement is kept under the print it was
/// worked out for, so it is used again only while nothing inside that
/// object has changed. A clock ticking in one label redoes the label and
/// the frames around it, not the rest.
///
/// Prints are kept too: each pass reads the tree's log of changed
/// instances and prints again only those and what they're in. Anything
/// reparented or destroyed, another tree, or a log longer than printing
/// everything again would take, and every print is made afresh.
#[derive(Default)]
struct Memo {
    /// Whether a drawing pass is going on (prints are only made then).
    on: bool,
    /// Counts drawing passes, to forget what hasn't been used for a while.
    pass: u64,
    prints: foldhash::HashMap<InstanceId, Print>,
    printed: Marks,
    /// The parent each printed child had when its parent was printed, so
    /// that a child moving away reprints the parent it left.
    parents: foldhash::HashMap<InstanceId, InstanceId>,
    /// Which tree the prints are of (its epoch), and how far into its
    /// touched and moved logs they had read.
    synced: Option<(u64, usize, usize)>,
    sizes: foldhash::HashMap<(InstanceId, u64, [u32; 7]), (Vec2, u64)>,
    arranged: foldhash::HashMap<ArrangeKey, (Placed, u64)>,
    unseen: foldhash::HashMap<(InstanceId, u64, [u32; 3]), (Unseen, u64)>,
    kits: foldhash::HashMap<InstanceId, Kit>,
    canvases: foldhash::HashMap<(InstanceId, u64, [u32; 3]), (egui::Vec2, u64)>,
}

thread_local! {
    static MEMO: std::cell::RefCell<Memo> = std::cell::RefCell::new(Memo::default());
    static FITS: std::cell::RefCell<foldhash::HashMap<u64, f32>> =
        std::cell::RefCell::new(foldhash::HashMap::default());
    static LAST_FIT: std::cell::RefCell<foldhash::HashMap<InstanceId, (f32, egui::Vec2)>> =
        std::cell::RefCell::new(foldhash::HashMap::default());
    /// Text sizes measured (see [`measure_text`]), by a hash of what was measured.
    static MEASURED: std::cell::RefCell<foldhash::HashMap<u64, (f32, f32)>> =
        std::cell::RefCell::new(foldhash::HashMap::default());
}

thread_local! {
    /// Which fonts text is measured with (see [`fonts_key`]).
    static FONTS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// A number that changes when `ctx`'s fonts are swapped (the app's
/// language changing, say), so text measured with the old ones is
/// measured again.
fn fonts_key(ctx: &egui::Context) -> u64 {
    use std::hash::{BuildHasher, Hash, Hasher};
    ctx.fonts(|f| {
        let mut h = foldhash::fast::FixedState::with_seed(0xf0).build_hasher();
        crate::rich_text::set_faces(crate::theme::has_faces(&f.definitions().families));
        for (name, data) in &f.definitions().font_data {
            name.hash(&mut h);
            (std::sync::Arc::as_ptr(data) as usize).hash(&mut h);
        }
        h.finish()
    })
}

/// Starts a drawing pass: layout kept from earlier passes may be used.
fn sizes_on(tree: &InstanceTree) {
    MEMO.with_borrow_mut(|m| {
        m.on = true;
        m.pass += 1;
        sync_prints(tree, m);
    });
}

/// Ends a drawing pass, forgetting layout no pass has used for a while.
fn sizes_off() {
    MEMO.with_borrow_mut(|m| {
        m.on = false;
        // Billboards, surfaces and screens each make a pass every frame.
        const KEEP: u64 = 8;
        if m.pass % 16 == 0 {
            let since = m.pass.saturating_sub(KEEP);
            m.sizes.retain(|_, (_, used)| *used > since);
            m.arranged.retain(|_, (_, used)| *used > since);
            m.unseen.retain(|_, (_, used)| *used > since);
            m.canvases.retain(|_, (_, used)| *used > since);
        }
    });
}

#[derive(Default)]
struct Marks(Vec<u64>);

impl Marks {
    fn slot(id: InstanceId) -> usize {
        id.to_bits() as u32 as usize
    }

    fn set(&mut self, id: InstanceId) {
        let i = Self::slot(id);
        if self.0.len() <= i / 64 {
            self.0.resize(i / 64 + 1, 0);
        }
        self.0[i / 64] |= 1 << (i % 64);
    }

    fn has(&self, id: InstanceId) -> bool {
        let i = Self::slot(id);
        self.0.get(i / 64).is_some_and(|w| w & (1 << (i % 64)) != 0)
    }
}

#[derive(Clone, Copy)]
struct Print {
    all: u64,
    inner: u64,
    outer: u64,
}

/// The print of `id` from its own revision and its children's prints,
/// printing children that have none yet.
fn print_one(
    tree: &InstanceTree,
    id: InstanceId,
    prints: &mut foldhash::HashMap<InstanceId, Print>,
    parents: &mut foldhash::HashMap<InstanceId, InstanceId>,
    kits: &mut foldhash::HashMap<InstanceId, Kit>,
    printed: &mut Marks,
) -> Print {
    use std::hash::{BuildHasher, Hasher};
    let hasher = |seed| {
        let mut h = foldhash::fast::FixedState::with_seed(seed).build_hasher();
        h.write_u64(id.to_bits());
        h
    };
    let (mut all, mut inner, mut outer) = (hasher(0x9e37), hasher(0x9e39), hasher(0x9e3a));
    // A rename changes the revision too (lists can order by name).
    let revision = tree.revision(id).unwrap_or(0);
    let fits = extra_enum(tree, id, "AutomaticSize").unwrap_or(0) != 0;
    let shape = if fits { revision } else { tree.shape_revision(id).unwrap_or(0) };
    all.write_u64(revision);
    inner.write_u64(shape);
    outer.write_u64(shape);
    let children = tree.children(id).unwrap_or_default();
    let table = children
        .iter()
        .any(|&c| tree.class(c) == Ok(ClassKind::UIListLayout) && stands_for(tree, c, "UITableLayout"));
    for &c in children {
        let child = match prints.get(&c) {
            Some(p) => *p,
            None => print_one(tree, c, prints, parents, kits, printed),
        };
        parents.insert(c, id);
        all.write_u64(child.all);
        if !table && tree.class(c).is_ok_and(|class| class.is_gui_object()) {
            inner.write_u64(child.outer);
        } else {
            inner.write_u64(child.all);
            outer.write_u64(child.all);
        }
    }
    let inner = inner.finish();
    let print = Print { all: all.finish(), inner, outer: if fits { inner } else { outer.finish() } };
    prints.insert(id, print);
    kits.remove(&id);
    printed.set(id);
    print
}

/// Brings the kept prints up to date with `tree` (see [`Memo`]).
///
/// Changed objects come from the touched log, and objects that moved to
/// another parent (or were destroyed) from the arranged log; each one, the
/// parent it was printed under and everything they're in are printed
/// again. (Starting over whenever anything anywhere was reparented made
/// every pass a full reprint in games that make and remove parts all the
/// time.)
fn sync_prints(tree: &InstanceTree, m: &mut Memo) {
    let at = (tree.touched_epoch(), tree.touched_len(), tree.arranged_len());
    let fresh = match m.synced {
        Some((epoch, read, moved_read)) if epoch == at.0 && read <= at.1 && moved_read <= at.2 => {
            let (epoch, touched) = tree.touched_since(read);
            let (moved_epoch, moved) = tree.arranged_since(moved_read);
            if epoch != tree.touched_epoch()
                || moved_epoch != tree.arranged_epoch()
                || touched.len() + moved.len() > 16 * m.prints.len() + 4096
            {
                true
            } else {
                let mut seeds: Vec<InstanceId> =
                    touched.iter().copied().filter(|id| m.printed.has(*id)).collect();
                for &id in moved {
                    if let Some(old) = m.parents.get(&id).copied() {
                        seeds.push(old);
                    }
                    match tree.parent(id).ok().flatten() {
                        Some(now) => {
                            seeds.push(now);
                            seeds.push(id);
                        }
                        // Destroyed or taken out: nothing draws it now.
                        None => {
                            m.prints.remove(&id);
                            m.kits.remove(&id);
                            m.parents.remove(&id);
                        }
                    }
                }
                // Each changed object and everything it's in, innermost first.
                let mut dirty: Vec<(usize, InstanceId)> = Vec::new();
                let mut seen = foldhash::HashSet::default();
                for t in seeds {
                    let mut cur = Some(t);
                    while let Some(id) = cur.filter(|id| m.printed.has(*id) && m.prints.contains_key(id)) {
                        if !seen.insert(id) {
                            break;
                        }
                        let mut depth = 0;
                        let mut up = tree.parent(id).ok().flatten();
                        while let Some(p) = up {
                            depth += 1;
                            up = tree.parent(p).ok().flatten();
                        }
                        dirty.push((depth, id));
                        cur = tree.parent(id).ok().flatten();
                    }
                }
                dirty.sort_unstable_by_key(|d| std::cmp::Reverse(d.0));
                let Memo { prints, parents, kits, printed, .. } = m;
                for (_, id) in dirty {
                    print_one(tree, id, prints, parents, kits, printed);
                }
                false
            }
        }
        _ => true,
    };
    if fresh {
        m.prints.clear();
        m.kits.clear();
        m.parents.clear();
        m.printed.0.clear();
    }
    m.synced = Some(at);
}

/// Makes sure `root` and everything inside it have prints this pass.
fn print_tree(tree: &InstanceTree, root: InstanceId) {
    MEMO.with_borrow_mut(|m| {
        if m.on && !m.prints.contains_key(&root) {
            let Memo { prints, parents, kits, printed, .. } = m;
            print_one(tree, root, prints, parents, kits, printed);
        }
    });
}

/// `id`'s print this pass, if it has one.
pub(crate) fn print_of(id: InstanceId) -> Option<u64> {
    MEMO.with_borrow(|m| m.prints.get(&id).map(|p| p.all))
}

fn inner_print(id: InstanceId) -> Option<u64> {
    MEMO.with_borrow(|m| m.prints.get(&id).map(|p| p.inner))
}

fn outer_print(id: InstanceId) -> Option<u64> {
    MEMO.with_borrow(|m| m.prints.get(&id).map(|p| p.outer))
}

/// `id`'s print but for where it is (its own `Position`).
pub(crate) fn look_of(tree: &InstanceTree, id: InstanceId) -> Option<u64> {
    use std::hash::{BuildHasher, Hasher};
    let mut h = foldhash::fast::FixedState::with_seed(0x9e38).build_hasher();
    h.write_u64(id.to_bits());
    h.write_u64(tree.look_revision(id).ok()?);
    MEMO.with_borrow(|m| {
        for c in tree.children(id).unwrap_or_default() {
            h.write_u64(m.prints.get(c)?.all);
        }
        Some(h.finish())
    })
}

fn fits_parent(tree: &InstanceTree, id: InstanceId) -> bool {
    child_of_class(tree, id, ClassKind::UIAspectRatioConstraint)
        .is_some_and(|a| extra_enum(tree, a, "AspectType") == Some(1))
}

/// `size` at the ratio an aspect ratio constraint inside `id` asks for. It
/// fits inside `size` itself or, with ScaleWithParentSize, inside `parent`;
/// its DominantAxis keeps its length where the other then fits.
fn at_ratio(tree: &InstanceTree, id: InstanceId, size: Vec2, parent: Vec2) -> Vec2 {
    let Some(aspect) = child_of_class(tree, id, ClassKind::UIAspectRatioConstraint) else { return size };
    let ratio = tree.get_number(aspect, Property::AspectRatio).unwrap_or(1.0).max(0.001) as f32;
    let most = if extra_enum(tree, aspect, "AspectType") == Some(1) { parent } else { size };
    if extra_enum(tree, aspect, "DominantAxis") == Some(1) {
        let y = size.y.min(most.y);
        if y * ratio <= most.x { Vec2::new(y * ratio, y) } else { Vec2::new(most.x, most.x / ratio) }
    } else {
        let x = size.x.min(most.x);
        if x / ratio <= most.y { Vec2::new(x, x / ratio) } else { Vec2::new(most.y * ratio, most.y) }
    }
}

fn constrained_now(tree: &InstanceTree, id: InstanceId, size: Vec2, parent: Vec2, k: f32) -> Vec2 {
    let axes = extra_enum(tree, id, "AutomaticSize").unwrap_or(0);
    let size = automatic(tree, id, size, most_auto(tree, id, parent), axes, k);
    limited(tree, id, size, parent, k)
}

/// `size` after the size constraint, UI scale and aspect ratio in `id`.
fn limited(tree: &InstanceTree, id: InstanceId, size: Vec2, parent: Vec2, k: f32) -> Vec2 {
    let mut size = size;
    if let Some(limits) = child_of_class(tree, id, ClassKind::UISizeConstraint) {
        let lo = vec2(tree, limits, Property::MinSize);
        let hi = vec2(tree, limits, Property::MaxSize);
        let (lo, hi) = (Vec2::new(lo.x * k, lo.y * k), Vec2::new(hi.x * k, hi.y * k));
        // `max` then `min`, not `clamp`: a script can make a limit NaN.
        size = Vec2::new(size.x.max(lo.x).min(hi.x.max(lo.x)), size.y.max(lo.y).min(hi.y.max(lo.y)));
    }
    let own = own_scale(tree, id);
    size = Vec2::new(size.x * own, size.y * own);
    at_ratio(tree, id, size, Vec2::new(parent.x * own, parent.y * own))
}

/// The most room an object with AutomaticSize can grow into: its parent's
/// size, on the axes the parent doesn't size itself on.
fn most_auto(tree: &InstanceTree, id: InstanceId, parent: Vec2) -> Vec2 {
    if extra_enum(tree, id, "AutomaticSize").unwrap_or(0) == 0 {
        return Vec2::ZERO;
    }
    let up = tree.parent(id).ok().flatten();
    let grows = up.map_or(0, |up| {
        let kit = kit(tree, up);
        kit.auto | kit.canvas_auto
    });
    let most = |bit: i64, span: f32| if grows & bit == 0 && span > 0.0 { span } else { f32::INFINITY };
    Vec2::new(most(1, parent.x), most(2, parent.y))
}

/// How big a list's item is across the line when it is `along` long.
fn across_at(tree: &InstanceTree, id: InstanceId, along: f32, flow: &Flow, parent: Vec2, k: f32) -> f32 {
    let own = own_scale(tree, id).max(1e-3);
    let mut size = size_in(tree, id, parent, k);
    let axis = if flow.horizontal {
        size.x = along / own;
        2
    } else {
        size.y = along / own;
        1
    };
    let size = automatic(tree, id, size, most_auto(tree, id, parent), axis, k);
    let size = limited(tree, id, size, parent, k);
    flow.across(egui::vec2(size.x, size.y)).max(0.0)
}

thread_local! {
    /// The context GUI text is laid out with, so sizes match what's drawn.
    static TEXT_CONTEXT: std::cell::RefCell<Option<egui::Context>> = const { std::cell::RefCell::new(None) };
}

/// Has the thread the game steps on measure text as this one does.
pub(crate) fn share_text_context() -> Box<dyn FnOnce() + Send> {
    let context = TEXT_CONTEXT.with_borrow(|context| {
        context.as_ref().map(|context| {
            let mut shared = bevy_egui::EguiContext::default();
            *shared.get_mut() = context.clone();
            shared
        })
    });
    let (fonts, faces) = (FONTS.get(), crate::rich_text::faces());
    Box::new(move || {
        TEXT_CONTEXT.set(context.map(|mut context| context.get_mut().clone()));
        FONTS.set(fonts);
        crate::rich_text::set_faces(faces);
    })
}

/// How wide and tall `text` is at `size` points, wrapped at `width`: laid
/// out with the drawing fonts while drawing, or estimated otherwise.
#[cfg(test)]
fn measure_text(text: &str, size: f32, width: f32, rich: Option<f32>) -> (f32, f32) {
    measure_text_in(text, size, width, rich, TextLook::default())
}

#[derive(Clone, Copy, PartialEq, Debug)]
struct TextLook {
    face: crate::rich_text::Face,
    line: f32,
}

impl Default for TextLook {
    fn default() -> Self {
        TextLook { face: crate::rich_text::Face::default(), line: 1.0 }
    }
}

fn text_look(tree: &InstanceTree, id: InstanceId) -> TextLook {
    let line = extra_number(tree, id, "LineHeight").filter(|n| n.is_finite()).unwrap_or(1.0).clamp(1.0, 3.0);
    TextLook { face: face_of(tree, id), line }
}

fn face_of(tree: &InstanceTree, id: InstanceId) -> crate::rich_text::Face {
    if let Some(PropertyValue::String(t)) = extra(tree, id, "playlibre.face")
        && let Some(f) = face_from_text(t)
    {
        return f;
    }
    if let Some(PropertyValue::String(t)) = extra(tree, id, "FontFace")
        && let Some(f) = t
            .strip_prefix(playlibre_instance::RICH_ATTRIBUTE)
            .and_then(|t| t.strip_prefix("Font "))
            .and_then(face_from_text)
    {
        return f;
    }
    if let Some(n) = extra_number(tree, id, "Font")
        && let Some(name) = playlibre_script::reflection::enum_item("TextLabel", "Font", n as u32)
    {
        return face_from_name(name);
    }
    crate::rich_text::Face::default()
}

const HEAVY_FAMILIES: [&str; 4] = ["fredoka", "luckiest", "bangers", "denkone"];

fn mono_family(family: &str) -> bool {
    family.contains("mono") || family.contains("code")
}

fn face_from_text(text: &str) -> Option<crate::rich_text::Face> {
    let mut parts = text.splitn(3, ' ');
    let weight = match parts.next()? {
        "Thin" => 100,
        "ExtraLight" => 200,
        "Light" => 300,
        "Regular" => 400,
        "Medium" => 500,
        "SemiBold" => 600,
        "Bold" => 700,
        "ExtraBold" => 800,
        "Heavy" => 900,
        _ => return None,
    };
    let italic = parts.next()? == "Italic";
    let family = parts.next().unwrap_or_default().to_ascii_lowercase();
    let family = family.rsplit('/').next().unwrap_or_default();
    let weight = if HEAVY_FAMILIES.iter().any(|h| family.contains(h)) { weight.max(700) } else { weight };
    Some(crate::rich_text::Face::weighing(weight, mono_family(family), italic))
}

fn face_from_name(name: &str) -> crate::rich_text::Face {
    let lower = name.to_ascii_lowercase();
    let weight = if HEAVY_FAMILIES.iter().any(|h| lower.contains(h))
        || ["bold", "black", "heavy"].iter().any(|w| lower.ends_with(w))
    {
        700
    } else if lower.ends_with("semibold") || lower.ends_with("medium") {
        600
    } else if lower.ends_with("light") {
        300
    } else {
        400
    };
    crate::rich_text::Face::weighing(weight, mono_family(&lower), lower.ends_with("italic"))
}

fn text_job(
    text: &str,
    size: f32,
    look: TextLook,
    colour: Color32,
    width: f32,
    rich: Option<f32>,
) -> (egui::text::LayoutJob, Vec<Option<crate::rich_text::TagStroke>>) {
    let (mut job, mut tags) = match rich {
        Some(k) => crate::rich_text::job_and_strokes(text, size, look.face, colour, width, k),
        None => (crate::rich_text::plain_job(text, size, look.face, colour, width), Vec::new()),
    };
    tags.resize(job.sections.len(), None);
    if look.line > 1.0 {
        for s in &mut job.sections {
            s.format.line_height = s.format.line_height.map(|row| row * look.line);
        }
    }
    (job, tags)
}

fn measure_text_in(text: &str, size: f32, width: f32, rich: Option<f32>, look: TextLook) -> (f32, f32) {
    if text.is_empty() {
        return (0.0, 0.0);
    }
    // On a canvas drawn bigger or smaller, by its own size (see `draw_text`).
    let detail = crate::rich_text::detail();
    if detail != 1.0 {
        crate::rich_text::set_detail(1.0);
        let (w, h) = measure_text_in(text, size / detail, width / detail, rich.map(|k| k / detail), look);
        crate::rich_text::set_detail(detail);
        return (w * detail, h * detail);
    }
    let laid = TEXT_CONTEXT.with_borrow(|ctx| {
        ctx.as_ref().map(|ctx| {
            // Laying text out (and reading its tags) every frame is most of
            // what sizing a GUI costs, and the same text measures the same.
            let key = {
                use std::hash::{BuildHasher, Hash, Hasher};
                let mut h = foldhash::fast::FixedState::with_seed(0x51ce).build_hasher();
                text.hash(&mut h);
                [size, width, rich.unwrap_or(-1.0), ctx.pixels_per_point(), look.line]
                    .map(f32::to_bits)
                    .hash(&mut h);
                look.face.hash(&mut h);
                FONTS.get().hash(&mut h);
                h.finish()
            };
            if let Some(found) = MEASURED.with_borrow(|m| m.get(&key).copied()) {
                return found;
            }
            let job = text_job(text, size, look, Color32::WHITE, width, rich).0;
            let galley = ctx.fonts_mut(|f| f.layout_job(job));
            let found = (galley.size().x, galley.size().y);
            MEASURED.with_borrow_mut(|m| {
                if m.len() > 8192 {
                    m.clear();
                }
                m.insert(key, found);
            });
            found
        })
    });
    laid.unwrap_or_else(|| {
        let per_line =
            if width.is_finite() { (width / (size * 0.55)).floor().max(1.0) } else { f32::INFINITY };
        let mut lines = 0.0;
        let mut widest: f32 = 0.0;
        for line in text.lines() {
            let n = line.chars().count() as f32;
            lines += (n / per_line).ceil().max(1.0);
            widest = widest.max(n.min(per_line));
        }
        (widest * size * 0.55, lines.max(1.0) * size)
    })
}

/// The visible GUI objects inside `parent`, in tree order.
fn shown_in(tree: &InstanceTree, parent: InstanceId) -> Vec<(InstanceId, ClassKind)> {
    tree.children(parent)
        .unwrap_or_default()
        .iter()
        .filter_map(|&c| Some((c, tree.class(c).ok()?)))
        .filter(|(c, class)| class.is_gui_object() && tree.get_bool(*c, Property::Visible) != Some(false))
        .collect()
}

/// A GUI object's size grown to fit what's inside it along `axes` (X = 1,
/// Y = 2, XY = 3): its children, and its text. Text and cells wrap at
/// `most` at the latest.
fn automatic(tree: &InstanceTree, id: InstanceId, size: Vec2, most: Vec2, axes: i64, k: f32) -> Vec2 {
    if axes == 0 {
        return size;
    }
    let grows = (axes & 1 != 0, axes & 2 != 0);
    let mut extent = held(tree, id, size, grows, most, k);
    if let Ok(class) = tree.class(id)
        && is_text(class)
    {
        let mut text = tree.get_string(id, Property::Text).unwrap_or_default();
        if text.is_empty() && class == ClassKind::TextBox {
            text = tree.get_string(id, Property::PlaceholderText).unwrap_or_default();
        }
        let text_size = tree.get_number(id, Property::TextSize).unwrap_or(14.0).max(1.0) as f32 * k;
        let room = Room::of(tree, id, size, grows, most, k);
        let wraps = tree.get_bool(id, Property::TextWrapped) == Some(true);
        let width = if wraps { room.most.x.max(1.0) } else { f32::INFINITY };
        let (w, h) =
            measure_text_in(&text, text_size, width, is_rich(tree, id).then_some(k), text_look(tree, id));
        extent = extent.max(egui::vec2(w, h) + room.pads);
    }
    Vec2::new(
        if grows.0 { size.x.max(extent.x) } else { size.x },
        if grows.1 { size.y.max(extent.y) } else { size.y },
    )
}

/// The space inside a GUI object's padding.
struct Room {
    inner: Rect,
    pads: egui::Vec2,
    /// How far what's inside can go before it wraps: on an axis the object
    /// grows on, to the biggest it may get.
    most: egui::Vec2,
}

impl Room {
    fn of(
        tree: &InstanceTree,
        id: InstanceId,
        size: Vec2,
        (grow_x, grow_y): (bool, bool),
        most: Vec2,
        k: f32,
    ) -> Room {
        let origin = Rect::from_min_size(Pos2::ZERO, egui::vec2(size.x.max(0.0), size.y.max(0.0)));
        let inner = padded(tree, id, origin, k);
        // Read the far-side padding itself: an empty box clamps its inner rect.
        let far = child_of_class(tree, id, ClassKind::UIPadding).map_or(egui::Vec2::ZERO, |pad| {
            egui::vec2(
                res1(udim(tree, pad, Property::PaddingRight), origin.width(), k),
                res1(udim(tree, pad, Property::PaddingBottom), origin.height(), k),
            )
        });
        let pads = inner.min.to_vec2() + far;
        let limit =
            child_of_class(tree, id, ClassKind::UISizeConstraint).map(|c| vec2(tree, c, Property::MaxSize));
        let own = own_scale(tree, id).max(1e-3);
        let far = |grows: bool, now: f32, least: f32, limit: Option<f32>, most: f32, pad: f32| {
            if grows {
                (limit.map_or(f32::INFINITY, |m| m * k).min((most / own).max(least)) - pad).max(0.0)
            } else {
                now
            }
        };
        let most = egui::vec2(
            far(grow_x, inner.width(), size.x, limit.map(|l| l.x), most.x, pads.x),
            far(grow_y, inner.height(), size.y, limit.map(|l| l.y), most.y, pads.y),
        );
        Room { inner, pads, most }
    }
}

/// How big `id` has to be to hold its children and padding. A layout's
/// children take what the layout needs, wherever its alignment puts them:
/// centred items in a box still being measured would otherwise stick out
/// on the left and count for only half.
fn held(
    tree: &InstanceTree,
    id: InstanceId,
    size: Vec2,
    grows: (bool, bool),
    most: Vec2,
    k: f32,
) -> egui::Vec2 {
    let room = Room::of(tree, id, size, grows, most, k);
    if let Some(grid) = child_of_class(tree, id, ClassKind::UIGridLayout) {
        let parent = Vec2::new(room.inner.width(), room.inner.height());
        let count = shown_in(tree, id).len();
        return Grid::of(tree, grid, count, parent, room.most, k).block + room.pads;
    }
    if let Some(list) = child_of_class(tree, id, ClassKind::UIListLayout) {
        if stands_for(tree, list, "UITableLayout") {
            return Table::of(tree, id, list, room.inner.size(), k).block + room.pads;
        }
        return list_content(tree, id, list, room.inner, room.most, k) + room.pads;
    }
    let origin = Rect::from_min_size(Pos2::ZERO, egui::vec2(size.x.max(0.0), size.y.max(0.0)));
    let far = room.pads - room.inner.min.to_vec2();
    let mut extent = egui::Vec2::ZERO;
    for (_, _, r) in arrange_unsorted(tree, id, origin, k).iter() {
        extent = extent.max(r.max.to_vec2() + far);
    }
    extent
}

/// The room a list in `id` takes, its lines at most `room` long.
fn list_content(
    tree: &InstanceTree,
    id: InstanceId,
    list: InstanceId,
    inner: Rect,
    room: egui::Vec2,
    k: f32,
) -> egui::Vec2 {
    let flow = Flow::of(tree, list, inner.size(), k);
    let mut items = shown_in(tree, id);
    by_layout_order(tree, list, &mut items);
    let parent = Vec2::new(inner.width(), inner.height());
    let sizes: Vec<egui::Vec2> = items
        .iter()
        .map(|(c, _)| {
            let s = constrained(tree, *c, size_in(tree, *c, parent, k), parent, k);
            egui::vec2(s.x.max(0.0), s.y.max(0.0))
        })
        .collect();
    // (A box that grows along the list leaves nothing to share out.)
    if flow.along(room) == flow.along(inner.size()) {
        let flex: Vec<FlexItem> = items.iter().map(|(c, _)| FlexItem::of(tree, *c, k)).collect();
        if flow.flexes() || flex.iter().any(|f| f.set) {
            let across = |i: usize, along: f32| across_at(tree, items[i].0, along, &flow, parent, k);
            return flow.flex(&sizes, &flex, &across, inner.size()).1;
        }
    }
    flow.content(&sizes, flow.along(room))
}

/// Where a GUI object sits inside its parent's rectangle.
pub fn layout(tree: &InstanceTree, id: InstanceId, parent: Rect, k: f32) -> Rect {
    let parent_size = Vec2::new(parent.width(), parent.height());
    let size = constrained(tree, id, size_in(tree, id, parent_size, k), parent_size, k);
    let pos = res2(udim2(tree, id, Property::GuiPosition), parent_size, k);
    let anchor = vec2(tree, id, Property::AnchorPoint);
    let min = Pos2::new(parent.min.x + pos.x - anchor.x * size.x, parent.min.y + pos.y - anchor.y * size.y);
    Rect::from_min_size(min, egui::vec2(size.x.max(0.0), size.y.max(0.0)))
}

thread_local! {
    /// The screen area being drawn, and whether something solid covers it all.
    static COVER: std::cell::Cell<(Rect, bool)> = const { std::cell::Cell::new((Rect::NOTHING, false)) };
}

/// Notes that something solid covers the whole view.
pub(crate) fn cover() {
    COVER.set((COVER.get().0, true));
}

/// Whether something noted so far covers it, starting over.
pub(crate) fn take_cover() -> bool {
    let (area, covered) = COVER.get();
    COVER.set((area, false));
    covered
}

/// Draws every enabled screen GUI inside `container` over `area`, and
/// returns the topmost GUI object under the pointer.
pub fn draw(
    ui: &egui::Ui,
    tree: &InstanceTree,
    container: InstanceId,
    area: Rect,
    selected: Option<InstanceId>,
    boxes: &mut TextBoxes,
) -> GuiHit {
    let pointer = ui.ctx().input(pointer_pos).filter(|p| area.contains(*p));
    let painter = ui.painter().with_clip_rect(area);
    let mut hit = None;
    // Higher DisplayOrder is drawn later, on top.
    let screens: Vec<InstanceId> = tree
        .children(container)
        .unwrap_or_default()
        .iter()
        .copied()
        .filter(|s| {
            tree.class(*s) == Ok(ClassKind::ScreenGui) && tree.get_bool(*s, Property::Enabled) != Some(false)
        })
        .collect();
    let order = |s: InstanceId| match extra(tree, s, "DisplayOrder") {
        Some(&PropertyValue::Number(n)) => n,
        _ => 0.0,
    };
    let mut screens: Vec<(f64, InstanceId)> = screens.into_iter().map(|s| (order(s), s)).collect();
    screens.sort_by(|a, b| a.0.total_cmp(&b.0));
    boxes.under.clear();
    TEXT_CONTEXT.with_borrow_mut(|c| *c = Some(ui.ctx().clone()));
    FONTS.set(fonts_key(ui.ctx()));
    playlibre_script::set_text_measure(|text, size, width, font| {
        let face = face_from_text(font).unwrap_or_else(|| face_from_name(font));
        measure_text_in(text, size, width, None, TextLook { face, line: 1.0 })
    });
    COVER.set((area, false));
    sizes_on(tree);
    // Offsets, text sizes and the top bar are in the game's pixels.
    let px = screen_px(ui.ctx(), area);
    crate::gui_pieces::begin(ui.ctx(), {
        use std::hash::{BuildHasher, Hash, Hasher};
        let mut h = foldhash::fast::FixedState::with_seed(0x51).build_hasher();
        (tree.touched_epoch(), FONTS.get(), painter.layer_id()).hash(&mut h);
        (boxes.typing, boxes.navigated, selected).hash(&mut h);
        [ui.ctx().pixels_per_point(), px].map(f32::to_bits).hash(&mut h);
        [area.min.x, area.min.y, area.max.x, area.max.y].map(f32::to_bits).hash(&mut h);
        h.finish()
    });
    for (_, screen) in screens {
        let k = own_scale(tree, screen) * px;
        let mut screen_area = area;
        if !ignores_inset(tree, screen) {
            screen_area.min.y = (area.min.y + GUI_INSET * px).min(area.max.y);
        }
        print_tree(tree, screen);
        let look = || look_of(tree, screen);
        crate::gui_pieces::piece(
            &painter,
            screen,
            screen_area,
            k,
            pointer,
            &mut hit,
            boxes,
            look,
            |hit, boxes| draw_children(&painter, tree, screen, screen_area, k, pointer, selected, hit, boxes),
        );
    }
    crate::gui_pieces::end();
    sizes_off();
    playlibre_engine::view::VIEW_COVERED.store(COVER.get().1, std::sync::atomic::Ordering::Relaxed);
    // The reference platform measures AbsolutePosition from just below the top bar.
    // Scripts get them in the game's pixels.
    let origin = area.min.to_vec2() + egui::vec2(0.0, GUI_INSET * px);
    for (_, r) in &mut boxes.rects {
        let at = r.translate(-origin);
        *r = Rect::from_min_size((at.min.to_vec2() / px).to_pos2(), at.size() / px);
    }
    hit
}

/// The start of `text` with at most `most` letters, then `end`. In rich
/// text the markup doesn't count, and is kept, and `&lt;` and the like
/// count as one.
fn first_letters(text: &str, most: usize, rich: bool, end: &str) -> String {
    let mut shown = 0;
    let mut out = String::new();
    let mut end = Some(end);
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if rich && c == '<' {
            // Markup: kept whole, not counted.
            out.push(c);
            for c in chars.by_ref() {
                out.push(c);
                if c == '>' {
                    break;
                }
            }
            continue;
        }
        if shown >= most {
            out.push_str(end.take().unwrap_or_default());
            if rich {
                continue;
            }
            break;
        }
        out.push(c);
        if rich && c == '&' {
            while let Some(&n) = chars.peek() {
                chars.next();
                out.push(n);
                if n == ';' || !n.is_ascii_alphanumeric() && n != '#' {
                    break;
                }
            }
        }
        shown += 1;
    }
    out
}

/// How text that doesn't fit is cut short (TextTruncate): not at all,
/// after the last whole word that fits, or after the last letter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Truncate {
    No,
    AtEnd,
    SplitWord,
}

/// The longest start of `text` that, with "..." after it, `fits`; all of
/// `text` when it fits as it is.
pub fn truncated(text: &str, how: Truncate, rich: bool, fits: impl Fn(&str) -> bool) -> String {
    if how == Truncate::No || fits(text) {
        return text.to_owned();
    }
    let plain: Vec<char> =
        if rich { crate::rich_text::plain(text) } else { text.to_owned() }.chars().collect();
    let cut = |end: usize| {
        let spaces = plain[..end].iter().rev().take_while(|c| c.is_whitespace()).count();
        first_letters(text, end - spaces, rich, "...")
    };
    let longest = |ends: &[usize]| {
        // The most that fits, found by halving the gap.
        let (mut lo, mut hi) = (0usize, ends.len());
        while hi - lo > 1 {
            let mid = (lo + hi) / 2;
            if fits(&cut(ends[mid])) {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        ends.get(lo).copied().unwrap_or(0)
    };
    if how == Truncate::AtEnd {
        let words: Vec<usize> =
            std::iter::once(0).chain((0..plain.len()).filter(|&i| plain[i].is_whitespace())).collect();
        let end = longest(&words);
        if end > 0 {
            return cut(end);
        }
    }
    let letters: Vec<usize> = (0..plain.len()).collect();
    cut(longest(&letters))
}

/// Whether `galley` breaks a line inside a word.
fn splits_words(galley: &egui::Galley) -> bool {
    let letter = |c: char| c.is_alphanumeric() && c < '\u{2e80}';
    galley.rows.windows(2).any(|w| {
        !w[0].ends_with_newline
            && w[0].row.glyphs.last().is_some_and(|g| letter(g.chr))
            && w[1].row.glyphs.first().is_some_and(|g| letter(g.chr))
    })
}

/// An outline round text.
struct Outline {
    colour: Color32,
    width: f32,
    /// The width is a share of the text's size.
    scaled: bool,
    square: bool,
    gradient: Option<Gradient>,
}

/// An outline ready to draw: its width, whether its corners are square, its
/// gradient, the text and the colour that goes over the text's own.
type Line<'a> = (f32, bool, Option<&'a Gradient>, std::sync::Arc<egui::Galley>, Option<Color32>);

/// Where copies of text go to outline it by `width`.
fn outline_steps(width: f32, square: bool) -> Vec<egui::Vec2> {
    let mut steps = Vec::new();
    let mut r = width;
    while r > 0.0 {
        let n = (r * std::f32::consts::TAU / 2.5).ceil().clamp(8.0, 24.0) as usize;
        for i in 0..n {
            let (y, x) = (i as f32 / n as f32 * std::f32::consts::TAU).sin_cos();
            let by = if square { 1.0 / x.abs().max(y.abs()) } else { 1.0 };
            steps.push(egui::vec2(x, y) * r * by);
        }
        r -= (width / 3.0).max(2.0);
    }
    steps
}

/// Draws `text` inside `rect` as a text object's properties say: aligned,
/// wrapped or scaled to fit, tinted by `gradient`, over its `outlines`.
#[allow(clippy::too_many_arguments)]
fn draw_text(
    painter: &egui::Painter,
    bounds_rect: Rect,
    tree: &InstanceTree,
    id: InstanceId,
    rect: Rect,
    text: String,
    size: f32,
    colour: Color32,
    gradient: Option<&Gradient>,
    outlines: &[Outline],
    scale: f32,
) {
    use playlibre_instance::{EnumValue, TextXAlignment, TextYAlignment};
    let x = match tree.get_enum(id, Property::TextXAlignment) {
        Some(EnumValue::TextXAlignment(a)) => a,
        _ => TextXAlignment::Center,
    };
    let y = match tree.get_enum(id, Property::TextYAlignment) {
        Some(EnumValue::TextYAlignment(a)) => a,
        _ => TextYAlignment::Center,
    };
    let wrapped = tree.get_bool(id, Property::TextWrapped) == Some(true);
    let scaled = tree.get_bool(id, Property::TextScaled) == Some(true);
    let halign = match x {
        TextXAlignment::Left => egui::Align::LEFT,
        TextXAlignment::Center => egui::Align::Center,
        TextXAlignment::Right => egui::Align::RIGHT,
    };
    let rich = is_rich(tree, id);
    // A sign's canvas is drawn `detail` times its own size (see
    // `canvas_detail`). Letters are not quite as wide for their height at
    // every size, so what fits and where lines break is worked out at the
    // canvas's own size, or text would jump about as the player walks up.
    let detail = crate::rich_text::detail();
    let (room, size, own_scale) = (rect.size() / detail, size / detail, scale / detail);
    let truncate = match extra_number(tree, id, "TextTruncate").map(|n| n as u32) {
        Some(1) if !scaled => Truncate::AtEnd,
        Some(2) if !scaled => Truncate::SplitWord,
        _ => Truncate::No,
    };
    crate::rich_text::set_detail(1.0);
    let look = text_look(tree, id);
    let lay_text = |text: &str, size: f32| {
        let width = if wrapped { room.x.max(1.0) } else { f32::INFINITY };
        let mut job = text_job(text, size, look, colour, width, rich.then_some(own_scale)).0;
        job.halign = halign;
        painter.layout_job(job)
    };
    // A text size constraint keeps the size (scaled or not) within its limits.
    let (least, most) = match child_of_class(tree, id, ClassKind::UITextSizeConstraint) {
        Some(c) => {
            let lo = tree.get_number(c, Property::MinTextSize).unwrap_or(1.0).max(1.0) as f32;
            (lo, (tree.get_number(c, Property::MaxTextSize).unwrap_or(100.0) as f32).max(lo))
        }
        None => (1.0, 100.0),
    };
    let (least, most) = (least * own_scale, most * own_scale);
    let size = size.max(least).min(most);
    let text = if truncate == Truncate::No {
        text
    } else {
        truncated(&text, truncate, rich, |t| {
            let g = lay_text(t, size);
            g.size().x <= room.x + 0.5 && g.size().y <= room.y.max(size) + 0.5
        })
    };
    let shown = extra_number(tree, id, "MaxVisibleGraphemes").filter(|n| *n >= 0.0).map(|n| n as usize);
    let wraps = wrapped || scaled;
    let wrap = if wraps { room.x.max(1.0) } else { f32::INFINITY };
    let job_at = |size: f32, width: f32, scale: f32| {
        let (mut job, tags) = text_job(&text, size, look, colour, width, rich.then_some(scale));
        job.halign = halign;
        (job, tags)
    };
    let lay = |size: f32| painter.layout_job(job_at(size, wrap, own_scale).0);
    let size = if scaled {
        let key = {
            use std::hash::{BuildHasher, Hash, Hasher};
            let mut h = foldhash::fast::FixedState::with_seed(0xf175).build_hasher();
            text.hash(&mut h);
            for v in [room.x, room.y, least, most, own_scale] {
                v.to_bits().hash(&mut h);
            }
            (rich, wrapped, look.face).hash(&mut h);
            look.line.to_bits().hash(&mut h);
            h.finish()
        };
        FITS.with_borrow(|f| f.get(&key).copied()).unwrap_or_else(|| {
            // The biggest whole size that fits, found by halving the gap.
            let fits = |at: f32| {
                let g = lay(at);
                g.size().x <= room.x + 0.5 && g.size().y <= room.y + 0.5 && !splits_words(&g)
            };
            let guess = LAST_FIT.with_borrow(|l| l.get(&id).copied()).map(|(was, at)| {
                let by = (room.x / at.x.max(1.0)).min(room.y / at.y.max(1.0));
                (was * by).floor()
            });
            let lo = biggest_fit(least.round().max(1.0), most.round().max(1.0) + 1.0, guess, fits);
            LAST_FIT.with_borrow_mut(|l| {
                if l.len() > 4096 {
                    l.clear();
                }
                l.insert(id, (lo, room));
            });
            FITS.with_borrow_mut(|f| {
                if f.len() > 4096 {
                    f.clear();
                }
                f.insert(key, lo);
            });
            lo
        })
    } else {
        size
    };
    crate::rich_text::set_detail(detail);
    let width = if detail == 1.0 { wrap } else { f32::INFINITY };
    let (mut job, mut tags) = job_at(size * detail, width, scale);
    let hidden = shown.map_or(usize::MAX, |n| crate::rich_text::split_after(&mut job, &mut tags, n));
    if detail != 1.0 && wraps {
        crate::rich_text::set_detail(1.0);
        let own = lay(size);
        crate::rich_text::set_detail(detail);
        crate::rich_text::keep_lines(&mut job, &own);
    }
    let (size, slack) = (size * detail, 0.5 * detail);
    let mut laid = None;
    if wrapped && !scaled {
        // Lines that would end below the box aren't drawn.
        let whole = painter.layout_job(job.clone());
        let fit = whole.rows.iter().take_while(|r| r.rect().max.y <= rect.height() + slack).count().max(1);
        if fit < whole.rows.len() {
            job.wrap.max_rows = fit;
            job.wrap.overflow_character = None;
        } else {
            laid = Some(whole);
        }
    }
    // Letters not shown yet keep their place.
    let paint = |colour_of: &dyn Fn(usize) -> Option<Color32>| {
        let mut job = job.clone();
        for (i, s) in job.sections.iter_mut().enumerate() {
            let c = if i < hidden { colour_of(i) } else { Some(Color32::TRANSPARENT) };
            if let Some(c) = c {
                s.format.color = c;
                s.format.underline.color = c;
                s.format.strikethrough.color = c;
                s.format.background = Color32::TRANSPARENT;
            }
        }
        painter.layout_job(job)
    };
    let galley = match laid {
        Some(g) if hidden == usize::MAX => g,
        _ if hidden == usize::MAX => painter.layout_job(job.clone()),
        _ => paint(&|_| None),
    };
    let mut lines: Vec<Line> = Vec::new();
    let tagged = tags.iter().any(Option::is_some);
    for o in outlines {
        let width = if o.scaled { o.width * size } else { o.width };
        let (galley, over) = if tagged || hidden != usize::MAX {
            let clear = Color32::TRANSPARENT;
            (paint(&|i| Some(if tags[i].is_none() { o.colour } else { clear })), None)
        } else {
            (galley.clone(), Some(o.colour))
        };
        lines.push((width, o.square, o.gradient.as_ref(), galley, over));
    }
    let mut seen: Vec<crate::rich_text::TagStroke> = Vec::new();
    for t in tags.iter().flatten() {
        if !seen.contains(t) {
            seen.push(*t);
            let galley = paint(&|i| Some(if tags[i] == Some(*t) { t.colour } else { Color32::TRANSPARENT }));
            let width = if t.scaled { t.width * size } else { t.width * scale };
            lines.push((width, t.square, None, galley, None));
        }
    }
    let bounds = galley.rect;
    let left = match x {
        TextXAlignment::Left => rect.min.x,
        TextXAlignment::Center => rect.center().x - bounds.width() / 2.0,
        TextXAlignment::Right => rect.max.x - bounds.width(),
    };
    let top = match y {
        TextYAlignment::Top => rect.min.y,
        TextYAlignment::Center => rect.center().y - bounds.height() / 2.0,
        TextYAlignment::Bottom => rect.max.y - bounds.height(),
    };
    let pos = Pos2::new(left, top) - bounds.min.to_vec2();
    // Text is cut off at its object's edges. Text that is well inside them
    // keeps the clip of what's around it: every change of clip starts a
    // new batch for the graphics card, and a screen of labels each with
    // its own was a draw call per label.
    let ink = galley
        .mesh_bounds
        .translate(pos.to_vec2())
        .expand(lines.iter().map(|l| l.0.max(slack)).fold(0.0, f32::max));
    let clipped;
    let painter = if bounds_rect.contains_rect(ink) {
        painter
    } else {
        clipped = painter.with_clip_rect(bounds_rect.intersect(painter.clip_rect()));
        &clipped
    };
    for (width, square, over, galley, colour) in lines {
        if width <= 0.0 {
            continue;
        }
        let start = next_shape(painter);
        for step in outline_steps(width.max(slack), square) {
            match colour {
                Some(c) => painter.galley_with_override_text_color(pos + step, galley.clone(), c),
                None => painter.galley(pos + step, galley.clone(), Color32::TRANSPARENT),
            }
        }
        if let Some(g) = over {
            gradient_since(painter, start, bounds_rect, g);
        }
    }
    if colour.a() > 0 {
        let start = next_shape(painter);
        painter.galley(pos, galley, colour);
        if let Some(g) = gradient {
            gradient_since(painter, start, bounds_rect, g);
        }
    }
}

/// The biggest whole size in `lo..hi` that `fits` (`lo` if none), found by
/// halving the gap, starting with `guess` and the size after it.
fn biggest_fit(mut lo: f32, mut hi: f32, guess: Option<f32>, fits: impl Fn(f32) -> bool) -> f32 {
    if let Some(guess) = guess.filter(|g| *g > lo && *g < hi) {
        if fits(guess) {
            lo = guess;
            if guess + 1.0 < hi && !fits(guess + 1.0) {
                hi = guess + 1.0;
            }
        } else {
            hi = guess;
        }
    }
    while hi - lo > 1.0 {
        let mid = ((lo + hi) / 2.0).floor();
        if fits(mid) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    lo
}

/// Which side of the edge a stroke or border is drawn on (0 outside,
/// 1 over the edge, 2 inside).
fn stroke_side(position: Option<i64>) -> StrokeKind {
    match position {
        Some(1) => StrokeKind::Middle,
        Some(2) => StrokeKind::Inside,
        _ => StrokeKind::Outside,
    }
}

/// A UI stroke round a GUI object's box.
struct Edge {
    colour: Color32,
    width: f32,
    /// How far out from the object's edge the stroke's outer side is.
    out: f32,
    square: bool,
    gradient: Option<Gradient>,
}

impl Edge {
    fn draw(&self, painter: &egui::Painter, r: Rect, round: Round) {
        if self.width <= 0.0 || self.colour == Color32::TRANSPARENT {
            return;
        }
        let corner =
            Round(round.0.map(|r| if r > 0.0 || !self.square { (r + self.out).max(0.0) } else { 0.0 }));
        let start = self.gradient.as_ref().map(|_| next_shape(painter));
        let stroke = Stroke::new(self.width, self.colour);
        painter.rect_stroke(r.expand(self.out), corner, stroke, StrokeKind::Inside);
        if let Some((g, start)) = self.gradient.as_ref().zip(start) {
            gradient_since(painter, start, r, g);
        }
    }
}

/// The enabled UI strokes inside `id` (drawn at `r`), lowest ZIndex first:
/// those round its box, and those round its text.
fn strokes_of(
    tree: &InstanceTree,
    id: InstanceId,
    class: ClassKind,
    r: Rect,
    k: f32,
) -> (Vec<Edge>, Vec<Outline>) {
    let mut found: Vec<InstanceId> = tree
        .children(id)
        .unwrap_or_default()
        .iter()
        .copied()
        .filter(|&s| {
            tree.class(s) == Ok(ClassKind::UIStroke) && tree.get_bool(s, Property::Enabled) != Some(false)
        })
        .collect();
    found.sort_by(|a, b| {
        let z = |s| extra_number(tree, s, "ZIndex").unwrap_or(1.0);
        z(*a).total_cmp(&z(*b))
    });
    let (mut edges, mut outlines) = (Vec::new(), Vec::new());
    for s in found {
        let alpha = 1.0 - tree.get_number(s, Property::Transparency).unwrap_or(0.0) as f32;
        let colour = color(tree.get_color(s, Property::Color).unwrap_or(Color3::new(0.0, 0.0, 0.0)), alpha);
        let width = tree.get_number(s, Property::Thickness).unwrap_or(1.0).max(0.0) as f32;
        let scaled = extra_enum(tree, s, "StrokeSizingMode") == Some(1);
        let square = extra_enum(tree, s, "LineJoinMode") == Some(2);
        let gradient = gradient_of(tree, s);
        if is_text(class) && extra_enum(tree, s, "ApplyStrokeMode") != Some(1) {
            let width = if scaled { width } else { width * k };
            outlines.push(Outline { colour, width, scaled, square, gradient });
            continue;
        }
        let short = r.width().min(r.height());
        let width = if scaled { width * short } else { width * k };
        let offset = match extra(tree, s, "BorderOffset") {
            Some(&PropertyValue::UDim(u)) => res1(u, short, k),
            _ => 0.0,
        };
        let out = offset
            + match stroke_side(extra_enum(tree, s, "BorderStrokePosition")) {
                StrokeKind::Outside => width,
                StrokeKind::Middle => width / 2.0,
                StrokeKind::Inside => 0.0,
            };
        edges.push(Edge { colour, width, out, square, gradient });
    }
    (edges, outlines)
}

/// An image label's or button's picture, tinted and scaled as it says.
/// Draws an image object's picture: round when it has a UI corner.
#[allow(clippy::too_many_arguments)]
fn draw_image(
    painter: &egui::Painter,
    tree: &InstanceTree,
    id: InstanceId,
    rect: Rect,
    round: Round,
    hovered: bool,
    k: f32,
) {
    let mut name = match action_image(tree, id) {
        Some(image) => image,
        None => tree.get_string(id, Property::Image).unwrap_or_default().to_owned(),
    };
    // A button shows its HoverImage, when it has one, while pointed at, and
    // its PressedImage while held down.
    let mut darker = hovered && auto_colour(tree, id);
    if hovered {
        let own = |name| match extra(tree, id, name) {
            Some(PropertyValue::String(own)) if !own.is_empty() => Some(own.clone()),
            _ => None,
        };
        let pressed = painter.ctx().input(|i| i.pointer.primary_down());
        let other = pressed.then(|| own("PressedImage")).flatten().or_else(|| own("HoverImage"));
        if let Some(other) = other {
            name = other;
            darker = false;
        }
    }
    use crate::images::Sampled;
    let pixelated = extra_enum(tree, id, "ResampleMode") == Some(1);
    let whole = if pixelated { Sampled::Pixelated } else { Sampled::Halved(0) };
    let Some(crate::images::Found { size: picture, .. }) = crate::images::copy(painter.ctx(), &name, whole)
    else {
        crate::gui_pieces::note_look(|| crate::gui_pieces::Look::Picture(name, whole, None));
        return;
    };
    use playlibre_instance::ScaleType;
    let scale = match tree.get_enum(id, Property::ScaleType) {
        Some(playlibre_instance::EnumValue::ScaleType(s)) => s,
        _ => ScaleType::Stretch,
    };
    let (shown, size) = image_rect(tree, id, picture);
    // (Sliced pictures keep their corners at their own size.)
    let tile = match scale {
        ScaleType::Tile => {
            let part = match extra(tree, id, "TileSize") {
                Some(PropertyValue::UDim2(u)) => *u,
                _ => UDim2::new(1.0, 0.0, 1.0, 0.0),
            };
            res2(part, Vec2::new(rect.width(), rect.height()), k)
        }
        _ => Vec2::ZERO,
    };
    let (at, uv) = crate::images::placement(rect, size, scale);
    let drawn = match scale {
        ScaleType::Slice => size * uv.size(),
        ScaleType::Tile => egui::vec2(tile.x, tile.y),
        _ => at.size(),
    } * painter.ctx().pixels_per_point();
    let copy = if pixelated {
        Sampled::Pixelated
    } else {
        Sampled::Halved(crate::images::halvings(size * uv.size(), drawn))
    };
    let found = crate::images::copy(painter.ctx(), &name, copy);
    crate::gui_pieces::note_look(|| crate::gui_pieces::Look::Picture(name, copy, found));
    let Some(found) = found else { return };
    let texture = found.texture;
    let mut tint = tree
        .get_color(id, Property::ImageColor)
        .or_else(|| extra_color(tree, id, "ImageColor3"))
        .unwrap_or(Color3::WHITE);
    if darker {
        tint = tint.lerp(Color3::new(0.0, 0.0, 0.0), 0.15);
    }
    let transparency = tree.get_number(id, Property::ImageTransparency).map(|n| n as f32);
    let alpha = 1.0 - transparency.or_else(|| extra_number(tree, id, "ImageTransparency")).unwrap_or(0.0);
    if alpha <= 0.0 {
        return;
    }
    let painter = painter.with_clip_rect(rect.intersect(painter.clip_rect()));
    let tint = color(tint, alpha);
    let quads = match scale {
        ScaleType::Slice => {
            let centre =
                extra(tree, id, "SliceCenter").and_then(|v| playlibre_instance::rich_numbers(v, "Rect"));
            let slice_scale = extra_number(tree, id, "SliceScale").unwrap_or(1.0);
            // Never said, or nothing: stretched whole.
            let centre = centre.filter(|c| c.iter().any(|n| *n != 0.0));
            sliced(rect, shown, size, centre.as_deref(), slice_scale * k)
        }
        ScaleType::Tile => tiled(rect, shown, egui::vec2(tile.x, tile.y)),
        _ => {
            let uv = Rect::from_min_max(
                shown.min + uv.min.to_vec2() * shown.size(),
                shown.min + uv.max.to_vec2() * shown.size(),
            );
            vec![(at, uv)]
        }
    };
    let quads: Vec<(Rect, Rect)> = quads.into_iter().map(|(at, uv)| (at, found.uv(uv))).collect();
    if round.most() <= 0.0 {
        match quads[..] {
            [(at, uv)] => painter.image(texture, at, uv, tint),
            _ => painter.add(quads_mesh(texture, &quads, tint)),
        };
        return;
    }
    let outline = rounded_outline(if let [(at, _)] = quads[..] { at.intersect(rect) } else { rect }, round);
    let mut mesh = egui::Mesh::with_texture(texture);
    for (at, uv) in quads {
        add_picture(&mut mesh, &cut_to(&outline, at), at, uv, tint);
    }
    painter.add(egui::Shape::mesh(mesh));
}

/// Fills `outline` (with no dents) with the picture that spans `at`.
fn add_picture(mesh: &mut egui::Mesh, outline: &[Pos2], at: Rect, uv: Rect, tint: Color32) {
    if outline.len() < 3 {
        return;
    }
    let first = mesh.vertices.len() as u32;
    let middle = outline.iter().fold(egui::Vec2::ZERO, |sum, p| sum + p.to_vec2()) / outline.len() as f32;
    for pos in std::iter::once(middle.to_pos2()).chain(outline.iter().copied()) {
        let f = (pos - at.min) / at.size();
        let uv = egui::pos2(uv.min.x + f.x * uv.width(), uv.min.y + f.y * uv.height());
        mesh.vertices.push(egui::epaint::Vertex { pos, uv, color: tint });
    }
    let n = outline.len() as u32;
    for i in 0..n {
        mesh.indices.extend([first, first + 1 + i, first + 1 + (i + 1) % n]);
    }
}

/// The part of `outline` (with no dents) inside `rect`.
fn cut_to(outline: &[Pos2], rect: Rect) -> Vec<Pos2> {
    let mut left = outline.to_vec();
    let edges: [fn(Pos2, Rect) -> f32; 4] =
        [|p, r| p.x - r.min.x, |p, r| r.max.x - p.x, |p, r| p.y - r.min.y, |p, r| r.max.y - p.y];
    for edge in edges {
        let mut kept = Vec::with_capacity(left.len() + 2);
        for (i, &p) in left.iter().enumerate() {
            let q = left[(i + 1) % left.len()];
            let (a, b) = (edge(p, rect), edge(q, rect));
            if a >= 0.0 {
                kept.push(p);
            }
            if (a >= 0.0) != (b >= 0.0) {
                kept.push(p + (q - p) * (a / (a - b)));
            }
        }
        left = kept;
    }
    left
}

/// Whether a button darkens by itself when pointed at (AutoButtonColor).
fn auto_colour(tree: &InstanceTree, id: InstanceId) -> bool {
    extra_bool(tree, id, "AutoButtonColor", true)
}

fn sliced(
    rect: Rect,
    shown: Rect,
    size: egui::Vec2,
    centre: Option<&[f32]>,
    scale: f32,
) -> Vec<(Rect, Rect)> {
    let whole = vec![(rect, shown)];
    let Some(&[x0, y0, x1, y1]) = centre else { return whole };
    if size.x <= 0.0 || size.y <= 0.0 || [x0, y0, x1, y1, scale].iter().any(|n| !n.is_finite()) {
        return whole;
    }
    let (x0, y0) = (x0.clamp(0.0, size.x), y0.clamp(0.0, size.y));
    let (x1, y1) = (x1.clamp(x0, size.x), y1.clamp(y0, size.y));
    let scale = scale.max(0.0);
    let edges = |near: f32, far: f32, room: f32| {
        let (near, far) = (near * scale, far * scale);
        let fit = if near + far > room && near + far > 0.0 { room / (near + far) } else { 1.0 };
        (near * fit, far * fit)
    };
    let (left, right) = edges(x0, size.x - x1, rect.width());
    let (top, bottom) = edges(y0, size.y - y1, rect.height());
    let xs = [rect.min.x, rect.min.x + left, rect.max.x - right, rect.max.x];
    let ys = [rect.min.y, rect.min.y + top, rect.max.y - bottom, rect.max.y];
    let us = [0.0, x0 / size.x, x1 / size.x, 1.0].map(|u| shown.min.x + u * shown.width());
    let vs = [0.0, y0 / size.y, y1 / size.y, 1.0].map(|v| shown.min.y + v * shown.height());
    let mut out = Vec::with_capacity(9);
    for j in 0..3 {
        for i in 0..3 {
            let at = Rect::from_min_max(Pos2::new(xs[i], ys[j]), Pos2::new(xs[i + 1], ys[j + 1]));
            if at.width() > 0.0 && at.height() > 0.0 {
                out.push((at, Rect::from_min_max(Pos2::new(us[i], vs[j]), Pos2::new(us[i + 1], vs[j + 1]))));
            }
        }
    }
    out
}

fn tiled(rect: Rect, shown: Rect, tile: egui::Vec2) -> Vec<(Rect, Rect)> {
    if !(tile.x.is_finite() && tile.y.is_finite()) || tile.x < 0.5 || tile.y < 0.5 {
        return Vec::new();
    }
    let across = (rect.width() / tile.x).ceil().max(0.0) as usize;
    let down = (rect.height() / tile.y).ceil().max(0.0) as usize;
    if across.saturating_mul(down) > 16_384 {
        return vec![(rect, shown)];
    }
    let mut out = Vec::with_capacity(across * down);
    for j in 0..down {
        for i in 0..across {
            let min = rect.min + egui::vec2(i as f32 * tile.x, j as f32 * tile.y);
            let at = Rect::from_min_size(min, tile);
            let cut = at.intersect(rect);
            let f0 = (cut.min - at.min) / tile;
            let f1 = (cut.max - at.min) / tile;
            let uv = Rect::from_min_max(shown.min + f0 * shown.size(), shown.min + f1 * shown.size());
            out.push((cut, uv));
        }
    }
    out
}

fn quads_mesh(texture: egui::TextureId, quads: &[(Rect, Rect)], tint: Color32) -> egui::Shape {
    let mut mesh = egui::Mesh::with_texture(texture);
    for (at, uv) in quads {
        mesh.add_rect_with_uv(*at, *uv, tint);
    }
    egui::Shape::mesh(mesh)
}

/// The picture an input action label shows instead of its text, if any.
fn action_image(tree: &InstanceTree, id: InstanceId) -> Option<String> {
    tree.extra_text(id, playlibre_script::names::ACTION_LABEL_IMAGE)
        .filter(|image| !image.is_empty())
        .map(str::to_owned)
}

fn is_text(class: ClassKind) -> bool {
    matches!(class, ClassKind::TextLabel | ClassKind::TextButton | ClassKind::TextBox)
}

/// What drawing the children of a GUI object that turned out to be all
/// out of sight left in [`TextBoxes`], to add again next time instead of
/// going through them all (see [`draw_children`]).
/// `r` moved by `v`, corner by corner (an empty rectangle stays empty).
fn moved(r: Rect, v: egui::Vec2) -> Rect {
    Rect::from_min_max(r.min + v, r.max + v)
}

struct Unseen {
    /// Where everything in it could draw (borders and strokes included),
    /// from the parent's top left corner.
    reach: Rect,
    rects: Vec<(InstanceId, Rect)>,
    inputs: Vec<(InstanceId, ClassKind, Rect)>,
    found: Vec<(InstanceId, Rect)>,
}

/// Draws the GUI objects in `parent`. When every one of them (and
/// everything in them) is out of sight, with nothing drawn and nothing the
/// pointer could be on, gives back where they could have drawn. Those are
/// kept: a long list costs one look-up for each row out of sight instead
/// of a walk through it, scrolled or not, until something in it changes.
#[allow(clippy::too_many_arguments)]
fn draw_children(
    painter: &egui::Painter,
    tree: &InstanceTree,
    parent: InstanceId,
    rect: Rect,
    scale: f32,
    pointer: Option<Pos2>,
    selected: Option<InstanceId>,
    hit: &mut GuiHit,
    boxes: &mut TextBoxes,
) -> Option<Rect> {
    let Some(print) = print_of(parent) else {
        return draw_children_now(painter, tree, parent, rect, scale, pointer, selected, hit, boxes);
    };
    let clip = painter.clip_rect();
    let key = (parent, print, [rect.width(), rect.height(), scale].map(f32::to_bits));
    let at = rect.min.to_vec2();
    let kept = MEMO.with_borrow_mut(|m| {
        let pass = m.pass;
        let (u, used) = m.unseen.get_mut(&key)?;
        let reach = moved(u.reach, at);
        if reach.intersects(clip) {
            return None;
        }
        *used = pass;
        boxes.rects.extend(u.rects.iter().map(|&(c, r)| (c, moved(r, at))));
        boxes.inputs.extend(u.inputs.iter().map(|&(c, class, r)| (c, class, moved(r, at))));
        boxes.found.extend(u.found.iter().map(|&(c, r)| (c, moved(r, at))));
        Some(reach)
    });
    if kept.is_some() {
        return kept;
    }
    let from = (boxes.rects.len(), boxes.inputs.len(), boxes.found.len());
    let unseen = draw_children_now(painter, tree, parent, rect, scale, pointer, selected, hit, boxes);
    if let Some(reach) = unseen {
        let u = Unseen {
            reach: moved(reach, -at),
            rects: boxes.rects[from.0..].iter().map(|&(c, r)| (c, moved(r, -at))).collect(),
            inputs: boxes.inputs[from.1..].iter().map(|&(c, class, r)| (c, class, moved(r, -at))).collect(),
            found: boxes.found[from.2..].iter().map(|&(c, r)| (c, moved(r, -at))).collect(),
        };
        MEMO.with_borrow_mut(|m| {
            let pass = m.pass;
            m.unseen.insert(key, (u, pass));
        });
    }
    unseen
}

#[allow(clippy::too_many_arguments)]
fn draw_children_now(
    painter: &egui::Painter,
    tree: &InstanceTree,
    parent: InstanceId,
    rect: Rect,
    scale: f32,
    pointer: Option<Pos2>,
    selected: Option<InstanceId>,
    hit: &mut GuiHit,
    boxes: &mut TextBoxes,
) -> Option<Rect> {
    // Whether all of it is out of sight, and where it could draw.
    let mut all = Some(Rect::NOTHING);
    let placing = boxes.placed.is_some() && tree.class(parent) == Ok(ClassKind::ScreenGui);
    for (child, class, r) in arrange_scaled(tree, parent, rect, scale).iter() {
        let over = if placing { placed_over(tree, child) } else { None };
        let start = next_shape(painter).0;
        let look = || look_of(tree, child);
        let one =
            crate::gui_pieces::piece(painter, child, r, scale, pointer, hit, boxes, look, |hit, boxes| {
                draw_child(painter, tree, (child, class, r), scale, pointer, selected, hit, boxes)
            });
        if let (Some(world), Some(placed)) = (over, &mut boxes.placed) {
            placed.push((start..next_shape(painter).0, world));
        }
        all = all.zip(one).map(|(all, one)| all.union(one));
    }
    all
}

/// The place in the world a script put this over.
fn placed_over(tree: &InstanceTree, id: InstanceId) -> Option<Vec3> {
    let at = udim2(tree, id, Property::GuiPosition);
    if at.x_scale != 0.0 || at.y_scale != 0.0 {
        return None;
    }
    playlibre_script::placed_at(at.x_offset, at.y_offset)
}

/// Draws the GUI object `child`, which is at `r`, and everything in it.
/// Gives back where it could have drawn when all of it is out of sight.
#[allow(clippy::too_many_arguments)]
fn draw_child(
    painter: &egui::Painter,
    tree: &InstanceTree,
    (child, class, r): (InstanceId, ClassKind, Rect),
    scale: f32,
    pointer: Option<Pos2>,
    selected: Option<InstanceId>,
    hit: &mut GuiHit,
    boxes: &mut TextBoxes,
) -> Option<Rect> {
    let mut unseen = true;
    let mut reaches = Rect::NOTHING;
    let mut add = |more: Option<Rect>, reaches: &mut Rect| match more {
        Some(r) => *reaches = reaches.union(r),
        None => unseen = false,
    };
    // The child and what's in it are under its own UI scale too.
    let k = scale * own_scale(tree, child);
    boxes.rects.push((child, r));
    // A canvas group draws itself and everything in it as one picture:
    // faded by GroupTransparency, tinted by GroupColor3, cut to its box.
    let group = canvas_group(tree, child);
    let group_painter;
    let painter = match group {
        Some((_, fade)) => {
            let mut p = painter.with_clip_rect(r.intersect(painter.clip_rect()));
            p.multiply_opacity(fade);
            group_painter = p;
            &group_painter
        }
        None => painter,
    };
    let first_shape = group.map(|_| next_shape(painter));
    let rotation = match extra(tree, child, "Rotation") {
        Some(&PropertyValue::Number(n)) if n != 0.0 => n as f32,
        _ => 0.0,
    };
    let turn = (rotation != 0.0).then(|| {
        let start = next_shape(painter);
        (start, painter.clip_rect())
    });
    // What's in it is turned or tinted as a whole once it's all drawn.
    let altered = turn.is_some() || group.is_some_and(|(tint, _)| tint != Color3::WHITE);
    // Only what shows (inside any clipping frame) can be pointed at.
    let hovered = pointer.is_some_and(|p| r.contains(p) && painter.clip_rect().contains(p));
    let takes_input = class.is_button()
        || class == ClassKind::TextBox
        || matches!(extra(tree, child, "Active"), Some(&PropertyValue::Bool(true)))
        || playlibre_script::gui_draggable(tree, child);
    if takes_input {
        // Where it shows (nowhere when it's clipped away entirely).
        let shows = r.intersect(painter.clip_rect());
        boxes.inputs.push((child, class, if shows.is_positive() { shows } else { Rect::NOTHING }));
    }
    crate::gui_pieces::note_point(child, class, r.intersect(painter.clip_rect()), takes_input);
    if hovered {
        boxes.under.push(child);
        *hit = Some((child, class));
        if takes_input {
            boxes.input = Some((child, class));
        }
    }

    let border = tree.get_number(child, Property::BorderSizePixel).unwrap_or(0.0) as f32 * k;
    let (edges, mut outlines) = strokes_of(tree, child, class, r, k);
    let turned = turn.is_some();
    let shadows = shadows_of(tree, child, r, k);
    let mut reach = if turned {
        Rect::from_center_size(r.center(), egui::Vec2::splat(r.size().length()))
    } else {
        r.expand(border.max(0.0) + edges.iter().map(|e| e.out).fold(0.0, f32::max) + 2.0)
    };
    for shadow in &shadows {
        reach = reach.union(shadow.rect.expand(shadow.blur));
    }
    if class == ClassKind::TextBox {
        boxes.found.push((child, r));
    }
    reaches = reaches.union(reach);
    if reach.intersects(painter.clip_rect()) {
        add(None, &mut reaches);
        let round = rounding(tree, child, r, k);
        let gradient = gradient_of(tree, child);
        let alpha = 1.0 - tree.get_number(child, Property::BackgroundTransparency).unwrap_or(0.0) as f32;
        // A solid frame over the whole screen hides the 3D view (see `COVER`).
        if alpha >= 0.999
            && group.is_none_or(|(_, fade)| fade >= 0.999)
            && gradient.as_ref().is_none_or(Gradient::solid)
            && r.expand(1.0).contains_rect(COVER.get().0)
            && painter.clip_rect().expand(1.0).contains_rect(COVER.get().0)
        {
            cover();
        }
        let mut background = tree.get_color(child, Property::BackgroundColor).unwrap_or(Color3::WHITE);
        if class.is_button() && hovered && auto_colour(tree, child) {
            background = background.lerp(Color3::new(0.0, 0.0, 0.0), 0.15);
        }
        for shadow in shadows.iter().filter(|s| s.shape && !s.inset) {
            shadow.draw_behind(painter, r, round.most());
        }
        if alpha > 0.0 {
            let start = gradient.as_ref().map(|_| next_shape(painter));
            painter.rect_filled(r, round, color(background, alpha));
            if let Some((g, start)) = gradient.as_ref().zip(start) {
                gradient_since(painter, start, r, g);
            }
        }
        if border > 0.0 && alpha > 0.0 {
            let c = tree.get_color(child, Property::BorderColor).unwrap_or(Color3::new(0.1, 0.16, 0.2));
            let side = stroke_side(extra_enum(tree, child, "BorderMode"));
            painter.rect_stroke(r, round, Stroke::new(border, color(c, alpha)), side);
        }
        for shadow in shadows.iter().filter(|s| s.shape && s.inset) {
            shadow.draw_inside(painter, r, round);
        }
        for edge in &edges {
            edge.draw(painter, r, round);
        }
        if class == ClassKind::Frame && crate::viewport_frame::is_viewport(tree, child) {
            crate::viewport_frame::draw(painter, tree, child, r);
        }
        if class == ClassKind::Frame && crate::video_frame::is_video(tree, child) {
            crate::gui_pieces::note_moving();
            crate::video_frame::draw(painter, tree, child, r);
        }
        let action_image = class == ClassKind::TextLabel && action_image(tree, child).is_some();
        if matches!(class, ClassKind::ImageLabel | ClassKind::ImageButton) || action_image {
            let start = next_shape(painter);
            draw_image(
                painter,
                tree,
                child,
                padded(tree, child, r, k),
                round,
                class == ClassKind::ImageButton && hovered,
                k,
            );
            if let Some(g) = &gradient {
                gradient_since(painter, start, r, g);
            }
        }
        let size = tree.get_number(child, Property::TextSize).unwrap_or(14.0).max(1.0) as f32 * k;
        let mut text_color =
            tree.get_color(child, Property::TextColor).unwrap_or(Color3::new(0.1, 0.16, 0.2));
        let mut text = tree.get_string(child, Property::Text).unwrap_or_default().to_owned();
        let mut text_alpha = 1.0 - tree.get_number(child, Property::TextTransparency).unwrap_or(0.0) as f32;
        if class == ClassKind::TextBox {
            if boxes.typing == Some(child) {
                text.clear();
            } else if text.is_empty() {
                text = tree.get_string(child, Property::PlaceholderText).unwrap_or_default().to_owned();
                match extra_color(tree, child, "PlaceholderColor3") {
                    Some(c) => text_color = c,
                    None => text_alpha *= 0.45,
                }
            }
        }
        let inner = padded(tree, child, r, k);
        if outlines.is_empty()
            && is_text(class)
            && let Some((colour, width)) = text_stroke(tree, child, text_alpha)
        {
            outlines.push(Outline { colour, width: width * k, scaled: false, square: false, gradient: None });
        }
        if !text.is_empty() && (text_alpha > 0.0 || !outlines.is_empty()) && !action_image {
            for shadow in shadows.iter().filter(|s| !s.shape) {
                // A text shadow is the text again, moved and in the shadow's colour.
                let [cr, cg, cb, ca] = shadow.colour.to_srgba_unmultiplied();
                let faded = (ca as f32 / 255.0) * text_alpha;
                let colour = Color32::from_rgba_unmultiplied(cr, cg, cb, (faded * 255.0).round() as u8);
                draw_text(
                    painter,
                    r.translate(shadow.offset),
                    tree,
                    child,
                    inner.translate(shadow.offset),
                    text.clone(),
                    size,
                    colour,
                    None,
                    &[],
                    k,
                );
            }
            let colour = color(text_color, text_alpha);
            draw_text(painter, r, tree, child, inner, text, size, colour, gradient.as_ref(), &outlines, k);
        }
        if boxes.navigated == Some(child) {
            // A light ring with a dark edge, seen on any background.
            let ring = r.expand(2.0 * k.max(0.5));
            painter.rect_stroke(
                ring,
                round.most() + 2.0,
                Stroke::new(4.0, Color32::from_rgb(20, 24, 32)),
                StrokeKind::Outside,
            );
            painter.rect_stroke(
                ring,
                round.most() + 2.0,
                Stroke::new(2.5, Color32::WHITE),
                StrokeKind::Outside,
            );
        }
        if selected == Some(child) {
            painter.rect_stroke(
                r,
                round,
                Stroke::new(2.0, Color32::from_rgb(80, 170, 255)),
                StrokeKind::Outside,
            );
        }
    }
    if class == ClassKind::ScrollingFrame {
        // The children sit on a canvas that can be bigger than the frame, moved by scrolling.
        let canvas = canvas_size(tree, child, r, k);
        let max = canvas - r.size();
        let at = vec2(tree, child, Property::CanvasPosition);
        let at = egui::vec2(at.x.clamp(0.0, max.x), at.y.clamp(0.0, max.y));
        let (sideways, upright) = scroll_axes(tree, child);
        if sideways || upright {
            crate::gui_pieces::note_scroll(child, r.intersect(painter.clip_rect()), max);
            if hovered {
                boxes.scroll = Some((child, max));
            }
        }
        let bar = tree.get_number(child, Property::ScrollBarThickness).unwrap_or(12.0) as f32 * k;
        let left_bar = extra_enum(tree, child, "VerticalScrollBarPosition") == Some(1);
        let inset = |name: &str, showing: bool| match extra_enum(tree, child, name) {
            Some(2) => bar,
            Some(1) if showing => bar,
            _ => 0.0,
        };
        let inset_x = inset("VerticalScrollBarInset", max.y > 0.5 && upright);
        let inset_y = inset("HorizontalScrollBarInset", max.x > 0.5 && sideways);
        let view = Rect::from_min_max(
            Pos2::new(r.min.x + if left_bar { inset_x } else { 0.0 }, r.min.y),
            Pos2::new(r.max.x - if left_bar { 0.0 } else { inset_x }, r.max.y - inset_y),
        );
        let clip = painter.with_clip_rect(view.intersect(painter.clip_rect()));
        let canvas_area = egui::vec2(canvas.x - inset_x, canvas.y - inset_y).max(view.size());
        let area = Rect::from_min_size(view.min - at, canvas_area);
        let inside = crate::gui_pieces::paused(altered, || {
            draw_children(&clip, tree, child, area, k, pointer, selected, hit, boxes)
        });
        add(inside, &mut reaches);
        // The thumbs take ScrollBarImageColor3 and its transparency.
        let thumb_colour = {
            let c = extra_color(tree, child, "ScrollBarImageColor3").unwrap_or(Color3::new(0.0, 0.0, 0.0));
            let t = extra_number(tree, child, "ScrollBarImageTransparency").unwrap_or(0.53);
            color(c, 1.0 - t)
        };
        if max.y > 0.5 && bar > 0.0 && upright {
            let track = if left_bar {
                Rect::from_min_max(r.min, Pos2::new(r.min.x + bar, r.max.y))
            } else {
                Rect::from_min_max(Pos2::new(r.max.x - bar, r.min.y), r.max)
            };
            let thumb_h = (r.height() * r.height() / canvas.y).max(bar);
            let thumb_y = track.min.y + (track.height() - thumb_h) * (at.y / max.y);
            let thumb = Rect::from_min_size(Pos2::new(track.min.x, thumb_y), egui::vec2(bar, thumb_h));
            painter.rect_filled(thumb.shrink(2.0), bar / 2.0, thumb_colour);
        }
        if max.x > 0.5 && bar > 0.0 && sideways {
            let track = Rect::from_min_max(Pos2::new(r.min.x, r.max.y - bar), r.max);
            let thumb_w = (r.width() * r.width() / canvas.x).max(bar);
            let thumb_x = track.min.x + (track.width() - thumb_w) * (at.x / max.x);
            let thumb = Rect::from_min_size(Pos2::new(thumb_x, track.min.y), egui::vec2(thumb_w, bar));
            painter.rect_filled(thumb.shrink(2.0), bar / 2.0, thumb_colour);
        }
        if let (Some((tint, _)), Some(start)) = (group, first_shape) {
            tint_since(painter, start, tint);
        }
        if let Some((start, clip)) = turn {
            turn_since(painter, start, rotation, r.center(), clip);
            add(None, &mut reaches);
        }
        return unseen.then_some(reaches);
    }
    let inside = crate::gui_pieces::paused(altered, || {
        if tree.get_bool(child, Property::ClipsDescendants) == Some(true) {
            let clip = painter.with_clip_rect(r.intersect(painter.clip_rect()));
            draw_children(&clip, tree, child, r, k, pointer, selected, hit, boxes)
        } else {
            draw_children(painter, tree, child, r, k, pointer, selected, hit, boxes)
        }
    });
    add(inside, &mut reaches);
    if let (Some((tint, _)), Some(start)) = (group, first_shape) {
        tint_since(painter, start, tint);
    }
    if let Some((start, clip)) = turn {
        turn_since(painter, start, rotation, r.center(), clip);
        add(None, &mut reaches);
    }
    unseen.then_some(reaches)
}

/// While playing, the text field over the text box `id` being typed into,
/// drawn at `rect` (where the box was drawn). Typing writes straight into
/// the box's Text. A MultiLine box takes Enter as a new line and lets go
/// only when the player clicks away or presses Escape; a box whose
/// TextEditable is off can be focused but not changed. Returns whether
/// Enter was pressed once the box lets go of the keyboard.
pub fn text_box_field(
    ui: &mut egui::Ui,
    tree: &mut InstanceTree,
    id: InstanceId,
    rect: Rect,
    focus: bool,
) -> Option<bool> {
    use playlibre_instance::{EnumValue, TextXAlignment, TextYAlignment};
    let mut text = tree.get_string(id, Property::Text).unwrap_or_default().to_owned();
    let size = tree.get_number(id, Property::TextSize).unwrap_or(14.0).max(1.0) as f32;
    let c = tree.get_color(id, Property::TextColor).unwrap_or(Color3::new(0.1, 0.16, 0.2));
    let hint = tree.get_string(id, Property::PlaceholderText).unwrap_or_default().to_owned();
    let multi_line = extra_bool(tree, id, "MultiLine", false);
    let editable = extra_bool(tree, id, "TextEditable", true);
    let wrapped = tree.get_bool(id, Property::TextWrapped) == Some(true);
    let halign = match tree.get_enum(id, Property::TextXAlignment) {
        Some(EnumValue::TextXAlignment(TextXAlignment::Left)) => egui::Align::LEFT,
        Some(EnumValue::TextXAlignment(TextXAlignment::Right)) => egui::Align::RIGHT,
        _ => egui::Align::Center,
    };
    let valign = match tree.get_enum(id, Property::TextYAlignment) {
        Some(EnumValue::TextYAlignment(TextYAlignment::Top)) => egui::Align::TOP,
        Some(EnumValue::TextYAlignment(TextYAlignment::Bottom)) => egui::Align::BOTTOM,
        _ => egui::Align::Center,
    };
    let face = face_of(tree, id);
    let colour = color(c, 1.0);
    // Lines wrap at the box's edge only when its TextWrapped is on.
    let mut layouter = |ui: &egui::Ui, text: &dyn egui::TextBuffer, width: f32| {
        let width = if wrapped { width } else { f32::INFINITY };
        let mut job = crate::rich_text::plain_job(text.as_str(), size, face, colour, width);
        job.halign = halign;
        ui.ctx().fonts_mut(|f| f.layout_job(job))
    };
    let field = if multi_line {
        egui::TextEdit::multiline(&mut text).desired_rows(1).layouter(&mut layouter)
    } else {
        egui::TextEdit::singleline(&mut text)
    };
    let field = field
        .frame(egui::Frame::NONE)
        .font(crate::rich_text::face_font(size, face))
        .text_color(colour)
        .hint_text(hint)
        .desired_width(rect.width())
        .margin(egui::Margin::ZERO)
        .horizontal_align(halign)
        .vertical_align(valign);
    let response = ui.put(rect, field);
    if focus {
        response.request_focus();
    }
    if response.changed() && editable {
        // A one-line box never holds a new line, even pasted.
        if !multi_line && text.contains(['\n', '\r']) {
            text = text.replace(['\r', '\n'], " ");
        }
        let _ = tree.set(id, Property::Text, PropertyValue::String(text));
    }
    response.lost_focus().then(|| !multi_line && ui.input(|i| i.key_pressed(egui::Key::Enter)))
}

/// A canvas group's tint (GroupColor3) and how much of it shows
/// (1 - GroupTransparency), or `None` for anything else.
pub fn canvas_group(tree: &InstanceTree, id: InstanceId) -> Option<(Color3, f32)> {
    if tree.extra_text(id, playlibre_script::names::STAND_IN) != Some("CanvasGroup") {
        return None;
    }
    let tint = extra_color(tree, id, "GroupColor3").unwrap_or(Color3::WHITE);
    let fade = 1.0 - extra_number(tree, id, "GroupTransparency").unwrap_or(0.0).clamp(0.0, 1.0);
    Some((tint, fade))
}

/// Multiplies the colour of everything drawn on `painter`'s layer since
/// `start` by `tint`.
fn tint_since(painter: &egui::Painter, start: egui::layers::ShapeIdx, tint: Color3) {
    if tint == Color3::WHITE {
        return;
    }
    let [r, g, b] = [tint.r, tint.g, tint.b].map(|v| v.clamp(0.0, 1.0));
    let tinted = move |c: &mut Color32| {
        let by = |v: u8, k: f32| (v as f32 * k).round() as u8;
        *c = Color32::from_rgba_premultiplied(by(c.r(), r), by(c.g(), g), by(c.b(), b), c.a());
    };
    painter.ctx().graphics_mut(|layers| {
        let list = layers.entry(painter.layer_id());
        for i in start.0..list.next_idx().0 {
            list.mutate_shape(egui::layers::ShapeIdx(i), |s| {
                egui::epaint::shape_transform::adjust_colors(&mut s.shape, tinted);
            });
        }
    });
}

fn turn_since(
    painter: &egui::Painter,
    start: egui::layers::ShapeIdx,
    degrees: f32,
    centre: Pos2,
    clip: Rect,
) {
    let ctx = painter.ctx();
    let font_size = ctx.fonts(|f| f.font_image_size());
    let mut tess = egui::epaint::Tessellator::new(
        ctx.pixels_per_point(),
        ctx.tessellation_options(|o| *o),
        font_size,
        Vec::new(),
    );
    let rot = egui::emath::Rot2::from_angle(degrees.to_radians());
    ctx.graphics_mut(|layers| {
        let list = layers.entry(painter.layer_id());
        for i in start.0..list.next_idx().0 {
            list.mutate_shape(egui::layers::ShapeIdx(i), |s| {
                if matches!(s.shape, egui::Shape::Callback(_)) {
                    return;
                }
                let mut mesh = egui::Mesh::default();
                tess.tessellate_shape(std::mem::replace(&mut s.shape, egui::Shape::Noop), &mut mesh);
                mesh.rotate(rot, centre);
                s.shape = egui::Shape::mesh(mesh);
                s.clip_rect = clip;
            });
        }
    });
}

/// A UIShadow inside a GUI object, worked out for where it was drawn.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Shadow {
    /// Shape mode (the object's box); otherwise Text mode (its text).
    shape: bool,
    /// Drawn on top of and inside the object rather than behind it.
    inset: bool,
    /// Where the shadow's box is (moved by Offset, grown by Spread). For an
    /// inset shadow, the edge it falls inwards from.
    rect: Rect,
    offset: egui::Vec2,
    blur: f32,
    colour: Color32,
    /// Off: the part right behind the object is left out.
    behind: bool,
}

/// The enabled UIShadows inside `id` (drawn at `r`, under UI scale `k`),
/// lowest ZIndex first.
fn shadows_of(tree: &InstanceTree, id: InstanceId, r: Rect, k: f32) -> Vec<Shadow> {
    let mut found: Vec<(f32, Shadow)> = Vec::new();
    for s in others_named(tree, id, "UIShadow") {
        if !extra_bool(tree, s, "Enabled", true) {
            continue;
        }
        let udim2_of = |name: &str| match tree.get_extra(s, name) {
            Ok(Some(PropertyValue::UDim2(u))) => u,
            _ => UDim2::default(),
        };
        let size = Vec2::new(r.width(), r.height());
        let offset = res2(udim2_of("Offset"), size, k);
        let spread = res2(udim2_of("Spread"), size, k);
        let blur = match tree.get_extra(s, "BlurRadius") {
            Ok(Some(PropertyValue::UDim(u))) => res1(u, r.width().min(r.height()), k).max(0.0),
            _ => 0.0,
        };
        let c = extra_color(tree, s, "Color").unwrap_or(Color3::new(0.0, 0.0, 0.0));
        let alpha = 1.0 - extra_number(tree, s, "Transparency").unwrap_or(0.0).clamp(0.0, 1.0);
        if alpha <= 0.0 {
            continue;
        }
        let inset = extra_bool(tree, s, "Inset", false);
        let moved = r.translate(egui::vec2(offset.x, offset.y));
        let spread = egui::vec2(spread.x, spread.y);
        let rect = if inset { moved.shrink2(spread) } else { moved.expand2(spread) };
        let shadow = Shadow {
            shape: extra_enum(tree, s, "Mode").unwrap_or(0) == 0,
            inset,
            rect,
            offset: egui::vec2(offset.x, offset.y),
            blur,
            colour: color(c, alpha),
            behind: extra_bool(tree, s, "ShowBehindParent", true),
        };
        found.push((extra_number(tree, s, "ZIndex").unwrap_or(-1.0), shadow));
    }
    found.sort_by(|a, b| a.0.total_cmp(&b.0));
    found.into_iter().map(|(_, s)| s).collect()
}

impl Shadow {
    /// Under an object drawn at `r` with corners `round`: a soft-edged
    /// copy of its box.
    fn draw_behind(&self, painter: &egui::Painter, r: Rect, round: f32) {
        let grown = round + (self.rect.width() - r.width()).max(0.0) / 2.0;
        let shape = egui::epaint::RectShape::filled(self.rect, grown.max(0.0), self.colour)
            .with_blur_width(self.blur);
        if self.behind {
            painter.add(shape);
            return;
        }
        // Left out right behind the object: drawn in the four strips round it.
        let clip = painter.clip_rect();
        let outer = self.rect.expand(self.blur).union(r);
        let strips = [
            Rect::from_min_max(outer.min, Pos2::new(outer.max.x, r.min.y)),
            Rect::from_min_max(Pos2::new(outer.min.x, r.max.y), outer.max),
            Rect::from_min_max(Pos2::new(outer.min.x, r.min.y), Pos2::new(r.min.x, r.max.y)),
            Rect::from_min_max(Pos2::new(r.max.x, r.min.y), Pos2::new(outer.max.x, r.max.y)),
        ];
        for strip in strips {
            let cut = strip.intersect(clip);
            if cut.is_positive() {
                painter.with_clip_rect(cut).add(shape.clone());
            }
        }
    }

    /// On top of an object drawn at `r`: shade falling inwards from its
    /// edges. The edge (moved by Offset, pulled in by Spread) is fully
    /// shaded, and so is any strip Offset leaves between it and the
    /// object's side; from the edge inwards the shade fades over BlurRadius.
    /// Drawn as rings of a mesh, so it stays inside rounded corners.
    fn draw_inside(&self, painter: &egui::Painter, r: Rect, round: Round) {
        let [cr, cg, cb, ca] = self.colour.to_srgba_unmultiplied();
        let shade = |k: f32| Color32::from_rgba_unmultiplied(cr, cg, cb, (ca as f32 * k).round() as u8);
        let mut rings = vec![(rounded_outline(r, round), shade(1.0))];
        let steps = if self.blur > 0.0 { (self.blur / 2.0).ceil().clamp(2.0, 24.0) as usize } else { 0 };
        let most = self.rect.width().min(self.rect.height()) / 2.0;
        for i in 0..=steps {
            let t = if steps == 0 { 0.0 } else { i as f32 / steps as f32 };
            let d = (self.blur * t).min(most.max(0.0));
            let ring = self.rect.shrink(d);
            let left = (1.0 - t) * (1.0 - t);
            rings.push((rounded_outline(ring, round.shrunk(d)), shade(if steps == 0 { 1.0 } else { left })));
        }
        if steps == 0 {
            // A hard edge: nothing inside it.
            rings.push((rings[1].0.clone(), Color32::TRANSPARENT));
        }
        let mut mesh = egui::Mesh::default();
        let n = rings[0].0.len() as u32;
        for (points, colour) in &rings {
            for p in points {
                mesh.colored_vertex(*p, *colour);
            }
        }
        for ring in 0..rings.len() as u32 - 1 {
            let (a, b) = (ring * n, (ring + 1) * n);
            for j in 0..n {
                let k = (j + 1) % n;
                mesh.add_triangle(a + j, a + k, b + k);
                mesh.add_triangle(a + j, b + k, b + j);
            }
        }
        painter.with_clip_rect(r.intersect(painter.clip_rect())).add(egui::Shape::mesh(mesh));
    }
}

/// Draws a game's own mouse pointer picture (`icon`, an image name as
/// MouseIcon holds it) centred on `at`, at the picture's own size in game
/// pixels (at most 128). Returns whether it was drawn: a picture that
/// can't be loaded leaves the system pointer.
pub fn draw_cursor(ctx: &egui::Context, icon: &str, at: Pos2) -> bool {
    let Some(crate::images::Found { size: picture, .. }) = crate::images::texture(ctx, icon) else {
        return false;
    };
    let px = gui_px(ctx);
    let longest = picture.x.max(picture.y).max(1.0);
    let size = picture * (128.0 / longest).min(1.0) * px;
    let times = crate::images::halvings(picture, size * ctx.pixels_per_point());
    let Some(found) = crate::images::texture_smaller(ctx, icon, times) else { return false };
    let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::new("game-cursor")));
    painter.image(found.texture, Rect::from_center_size(at, size), found.uv, Color32::WHITE);
    true
}

/// Points round a rectangle with corners rounded by `radius`, clockwise
/// from the top right corner, always the same number of them.
fn rounded_outline(rect: Rect, radius: Round) -> Vec<Pos2> {
    const STEPS: usize = 8;
    let [nw, ne, se, sw] = radius.0.map(|r| r.min(rect.width() / 2.0).min(rect.height() / 2.0).max(0.0));
    let corners = [
        (Pos2::new(rect.max.x - ne, rect.min.y + ne), -90.0_f32, ne),
        (Pos2::new(rect.max.x - se, rect.max.y - se), 0.0, se),
        (Pos2::new(rect.min.x + sw, rect.max.y - sw), 90.0, sw),
        (Pos2::new(rect.min.x + nw, rect.min.y + nw), 180.0, nw),
    ];
    let mut out = Vec::with_capacity(4 * (STEPS + 1));
    for (centre, start, r) in corners {
        for i in 0..=STEPS {
            let a = (start + 90.0 * i as f32 / STEPS as f32).to_radians();
            out.push(centre + egui::vec2(a.cos(), a.sin()) * r);
        }
    }
    out
}

/// A gradient over a GUI object: its colours and transparencies from start
/// to end, which way it runs (degrees clockwise), its shift and how much of
/// the object it spans.
#[derive(Debug, Clone, PartialEq)]
pub struct Gradient {
    pub colours: Vec<(f32, Color3)>,
    pub transparency: Vec<(f32, f32)>,
    pub rotation: f32,
    pub offset: Vec2,
    pub scale: f32,
}

/// The enabled UIGradient inside `id`, if there is one.
pub fn gradient_of(tree: &InstanceTree, id: InstanceId) -> Option<Gradient> {
    let g = child_of_class(tree, id, ClassKind::UIGradient)?;
    if tree.get_bool(g, Property::Enabled) == Some(false) {
        return None;
    }
    let c = |p| tree.get_color(g, p).unwrap_or(Color3::WHITE);
    let n = |p| tree.get_number(g, p).unwrap_or(0.0) as f32;
    Some(Gradient {
        colours: curves::colour_sequence(tree, g, "Color")
            .unwrap_or_else(|| vec![(0.0, c(Property::GradientColor0)), (1.0, c(Property::GradientColor1))]),
        transparency: curves::number_sequence(tree, g, "Transparency").unwrap_or_else(|| {
            vec![(0.0, n(Property::GradientTransparency0)), (1.0, n(Property::GradientTransparency1))]
        }),
        rotation: n(Property::GradientRotation),
        offset: vec2(tree, g, Property::GradientOffset),
        scale: extra_number(tree, g, "Scale").unwrap_or(1.0).max(0.001),
    })
}

impl Gradient {
    /// Whether nothing of it is see-through.
    fn solid(&self) -> bool {
        self.transparency.iter().all(|t| t.1 < 0.001)
    }

    /// How far along the gradient (0 at its start, 1 at its end) a point
    /// in `rect` is. Turned, it still runs corner to corner.
    pub fn along(&self, rect: Rect, at: Pos2) -> f32 {
        let (s, c) = self.rotation.to_radians().sin_cos();
        let dir = egui::vec2(c, s);
        let centre = rect.center() + egui::vec2(self.offset.x * rect.width(), self.offset.y * rect.height());
        let half = (rect.width() * c.abs() + rect.height() * s.abs()) / 2.0;
        if half <= 0.0 {
            return 0.0;
        }
        ((at - centre).dot(dir) / (half * self.scale) + 1.0) / 2.0
    }

    /// Where along it the colour or transparency turns a corner.
    fn corners(&self) -> Vec<f32> {
        let mut all: Vec<f32> =
            self.colours.iter().map(|c| c.0).chain(self.transparency.iter().map(|t| t.0)).collect();
        all.sort_by(f32::total_cmp);
        all.dedup_by(|a, b| (*a - *b).abs() < 1e-5);
        all
    }

    /// The colour multiplier and opacity at `t` along it.
    pub fn at(&self, t: f32) -> (Color3, f32) {
        let transparency = curves::number_at(&self.transparency, t);
        (curves::colour_at(&self.colours, t), (1.0 - transparency).clamp(0.0, 1.0))
    }
}

/// Where the next thing drawn on `painter`'s layer goes.
fn next_shape(painter: &egui::Painter) -> egui::layers::ShapeIdx {
    painter.ctx().graphics_mut(|g| g.entry(painter.layer_id()).next_idx())
}

/// Tints everything drawn on `painter`'s layer since `start` by a gradient
/// over `rect`.
fn gradient_since(painter: &egui::Painter, start: egui::layers::ShapeIdx, rect: Rect, g: &Gradient) {
    let ctx = painter.ctx();
    let font_size = ctx.fonts(|f| f.font_image_size());
    let mut tess = egui::epaint::Tessellator::new(
        ctx.pixels_per_point(),
        ctx.tessellation_options(|o| *o),
        font_size,
        Vec::new(),
    );
    let corners = g.corners();
    ctx.graphics_mut(|layers| {
        let list = layers.entry(painter.layer_id());
        for i in start.0..list.next_idx().0 {
            list.mutate_shape(egui::layers::ShapeIdx(i), |s| {
                if matches!(s.shape, egui::Shape::Callback(_) | egui::Shape::Noop) {
                    return;
                }
                let mut mesh = egui::Mesh::default();
                tess.tessellate_shape(std::mem::replace(&mut s.shape, egui::Shape::Noop), &mut mesh);
                for t in &corners {
                    split_mesh(&mut mesh, |p| g.along(rect, p) - t);
                }
                for v in &mut mesh.vertices {
                    let (tint, opacity) = g.at(g.along(rect, v.pos));
                    let by = |c: u8, k: f32| (f32::from(c) * k.clamp(0.0, 1.0) * opacity).round() as u8;
                    let c = v.color;
                    v.color = Color32::from_rgba_premultiplied(
                        by(c.r(), tint.r),
                        by(c.g(), tint.g),
                        by(c.b(), tint.b),
                        by(c.a(), 1.0),
                    );
                }
                s.shape = egui::Shape::mesh(mesh);
            });
        }
    });
}

/// Cuts the triangles that `side` is zero across in two along that line.
fn split_mesh(mesh: &mut egui::Mesh, side: impl Fn(Pos2) -> f32) {
    let sides: Vec<f32> = mesh.vertices.iter().map(|v| side(v.pos)).collect();
    let crosses = |a: f32, b: f32| a.min(b) < -1e-4 && a.max(b) > 1e-4;
    let whole = std::mem::take(&mut mesh.indices);
    let mut indices = Vec::with_capacity(whole.len());
    for t in whole.as_chunks::<3>().0 {
        let s = [0, 1, 2].map(|i| sides[t[i] as usize]);
        if !(crosses(s[0], s[1]) || crosses(s[1], s[2]) || crosses(s[2], s[0])) {
            indices.extend_from_slice(t);
            continue;
        }
        let mut parts: [Vec<u32>; 2] = [Vec::new(), Vec::new()];
        for i in 0..3 {
            let (a, b) = (i, (i + 1) % 3);
            if s[a] <= 1e-4 {
                parts[0].push(t[a]);
            }
            if s[a] >= -1e-4 {
                parts[1].push(t[a]);
            }
            if crosses(s[a], s[b]) {
                let k = s[a] / (s[a] - s[b]);
                let (p, q) = (mesh.vertices[t[a] as usize], mesh.vertices[t[b] as usize]);
                let mix = |x: u8, y: u8| (f32::from(x) + (f32::from(y) - f32::from(x)) * k).round() as u8;
                let (c, d) = (p.color, q.color);
                let color = Color32::from_rgba_premultiplied(
                    mix(c.r(), d.r()),
                    mix(c.g(), d.g()),
                    mix(c.b(), d.b()),
                    mix(c.a(), d.a()),
                );
                let new = mesh.vertices.len() as u32;
                mesh.vertices.push(egui::epaint::Vertex {
                    pos: p.pos.lerp(q.pos, k),
                    uv: p.uv.lerp(q.uv, k),
                    color,
                });
                parts[0].push(new);
                parts[1].push(new);
            }
        }
        for part in parts {
            for i in 2..part.len() {
                indices.extend([part[0], part[i - 1], part[i]]);
            }
        }
    }
    mesh.indices = indices;
}

/// Draws a proximity prompt bubble centred at `at`: the key to press, what
/// it does and what it's on, and a bar while the key is held. Returns its
/// rectangle, which can be clicked to use the prompt.
pub fn draw_prompt(
    ui: &egui::Ui,
    tree: &InstanceTree,
    prompt: InstanceId,
    key: &str,
    progress: f32,
    at: Pos2,
) -> Rect {
    use crate::theme;
    let action = tree.get_string(prompt, Property::ActionText).unwrap_or_default();
    let object = tree.get_string(prompt, Property::ObjectText).unwrap_or_default();
    let rect = Rect::from_center_size(at, egui::vec2(210.0, 56.0));
    let painter = ui.painter();
    let dark = theme::dark();
    let key_box = Rect::from_center_size(rect.left_center() + egui::vec2(30.0, 0.0), egui::vec2(34.0, 32.0));
    if dark {
        painter.rect_filled(rect, 8.0, theme::see_through(25, 27, 29, 200));
        painter.rect_filled(key_box, 6.0, Color32::WHITE);
        painter.text(
            key_box.center(),
            Align2::CENTER_CENTER,
            key,
            theme::display_bold(17.0),
            theme::CORE_PANEL,
        );
    } else {
        theme::soft_shadow(painter, rect, 8.0, 90);
        theme::glass(painter, rect, 8.0, Color32::from_rgba_unmultiplied(236, 246, 255, 225));
        theme::glass(painter, key_box, 7.0, Color32::from_rgba_unmultiplied(40, 140, 230, 255));
        painter.text(key_box.center(), Align2::CENTER_CENTER, key, theme::display_bold(17.0), Color32::WHITE);
    }
    if progress > 0.0 && progress < 1.0 {
        // A bar along the bottom of the bubble fills up while the key is held.
        let bar = Rect::from_min_size(
            rect.left_bottom() + egui::vec2(0.0, -4.0),
            egui::vec2(rect.width() * progress, 4.0),
        );
        painter.rect_filled(bar, 0.0, if dark { Color32::WHITE } else { theme::AMBER });
    }
    let text_x = key_box.right() + 12.0;
    let width = rect.right() - text_x - 8.0;
    if !object.is_empty() {
        theme::text_line(
            painter,
            egui::pos2(text_x, rect.center().y - 17.0),
            &object.to_uppercase(),
            theme::display(11.0),
            theme::game_muted(),
            width,
        );
    }
    let action_y = if object.is_empty() { -9.0 } else { -2.0 };
    theme::text_line(
        painter,
        egui::pos2(text_x, rect.center().y + action_y),
        &action,
        theme::display(17.0),
        theme::game_text(),
        width,
    );
    rect
}

/// Draws every enabled billboard in the world at its part, facing the
/// camera, and returns the topmost GUI object under the pointer.
/// How long a billboard's "is something in front of it" answer is kept, in
/// milliseconds: each answer is a ray through the world, and a game with a
/// hundred boards (health bars over every building) spent milliseconds a
/// frame on them. A board shows or hides at most this late.
const BLOCKED_FOR: u64 = 100;

fn millis(ctx: &egui::Context) -> u64 {
    (ctx.input(|i| i.time) * 1000.0) as u64
}

thread_local! {
    /// Each billboard's last answer, and when it was found.
    static BLOCKED: std::cell::RefCell<std::collections::HashMap<InstanceId, (u64, bool)>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
}

/// Whether something stands in front of a billboard or surface GUI, as
/// `cast` finds it, kept for [`BLOCKED_FOR`].
fn blocked_kept(now: u64, board: InstanceId, cast: impl FnOnce() -> bool) -> bool {
    if let Some((then, blocked)) = BLOCKED.with_borrow(|b| b.get(&board).copied())
        && now.wrapping_sub(then) < BLOCKED_FOR
    {
        return blocked;
    }
    let blocked = cast();
    BLOCKED.with_borrow_mut(|b| {
        // Boards long gone are let go now and then.
        if b.len() > 4096 {
            b.retain(|_, (then, _)| now.wrapping_sub(*then) < BLOCKED_FOR);
        }
        b.insert(board, (now, blocked));
    });
    blocked
}

/// Whether something solid stands between the eye and a billboard at `at`
/// on `part` (the part's own model doesn't count).
fn board_blocked(
    now: u64,
    tree: &InstanceTree,
    board: InstanceId,
    part: InstanceId,
    at: Vec3,
    eye: bevy::prelude::Vec3,
) -> bool {
    blocked_kept(now, board, || {
        let model = tree.parent(part).ok().flatten().filter(|m| tree.class(*m) == Ok(ClassKind::Model));
        let own =
            |p: InstanceId| p == part || model.is_some_and(|m| tree.is_descendant_of(p, m).unwrap_or(false));
        let eye = Vec3::new(eye.x, eye.y, eye.z);
        let solid = |p: InstanceId| tree.get_number(p, Property::Transparency).unwrap_or(0.0) < 0.01;
        // (`solid` first: `own` may walk up the tree.)
        playlibre_instance::geometry::blocked(tree, eye, (at - eye) * 0.98, |p| solid(p) && !own(p))
    })
}

type BoardsKey = Option<(usize, InstanceId, u64)>;

fn player_boards(tree: &InstanceTree, root: InstanceId) -> Vec<InstanceId> {
    thread_local! {
        static FOUND: std::cell::RefCell<(BoardsKey, Vec<InstanceId>)> =
            const { std::cell::RefCell::new((None, Vec::new())) };
    }
    let key = Some((tree as *const InstanceTree as usize, root, tree.watch_descendants(root)));
    FOUND.with_borrow_mut(|found| {
        if found.0 != key {
            // From the whole game's class index, not a walk: a player's
            // screens can hold thousands of objects and few billboards.
            let all = tree.descendants_of_class(tree.root(), ClassKind::BillboardGui);
            let mine = all.into_iter().filter(|b| tree.is_descendant_of(*b, root).unwrap_or(false));
            *found = (key, mine.collect());
        }
        found.1.clone()
    })
}

pub fn billboards(
    ui: &egui::Ui,
    tree: &InstanceTree,
    camera: (&bevy::prelude::Camera, &bevy::prelude::GlobalTransform),
    player_gui: Option<InstanceId>,
    selected: Option<InstanceId>,
    boxes: &mut TextBoxes,
) -> GuiHit {
    use bevy::prelude::Vec3 as BVec3;
    let (cam, gt) = camera;
    let area = ui.max_rect();
    let pointer = ui.ctx().input(pointer_pos).filter(|p| area.contains(*p));
    let painter = ui.painter().with_clip_rect(area);
    let eye = gt.translation();
    let right = gt.right().as_vec3();
    let mut hit = None;
    let now = millis(ui.ctx());
    sizes_on(tree);
    crate::gui_pieces::begin_hanging(ui.ctx());
    let player = player_gui.and_then(|g| tree.parent(g).ok().flatten()).map(|p| PropertyValue::Ref(Some(p)));
    let mut boards = tree.descendants_of_class(tree.workspace(), ClassKind::BillboardGui);
    if let Some(root) = player_gui {
        boards.extend(player_boards(tree, root));
    }
    for board in boards {
        if tree.get_bool(board, Property::Enabled) == Some(false) {
            continue;
        }
        let Some(part) = tree.get_ref(board, Property::Adornee).or_else(|| tree.parent(board).ok().flatten())
        else {
            continue;
        };
        let Some(pos) = anchor_position(tree, part) else { continue };
        let part = match tree.class(part) {
            Ok(ClassKind::Attachment) => tree.parent(part).ok().flatten().unwrap_or(part),
            _ => part,
        };
        let world_offset = match extra(tree, board, "StudsOffsetWorldSpace") {
            Some(&PropertyValue::Vec3(v)) => v,
            _ => Vec3::default(),
        };
        if player.is_some() && tree.get_extra(board, "PlayerToHideFrom").ok().flatten() == player {
            continue;
        }
        let kept = |name| match extra(tree, board, name) {
            Some(&PropertyValue::Vec3(v)) if v != Vec3::ZERO => Some(v),
            _ => None,
        };
        let axes = [gt.right(), gt.up(), gt.back()].map(|d| Vec3::new(d.x, d.y, d.z));
        let mut offset = tree.get_vec3(board, Property::StudsOffset).unwrap_or_default();
        let mut world_offset = world_offset;
        if let Some(by) = kept("ExtentsOffset") {
            let half = axes.map(|axis| extent_along(tree, part, axis));
            offset = offset + Vec3::new(by.x * half[0], by.y * half[1], by.z * half[2]);
        }
        if let Some(by) = kept("ExtentsOffsetWorldSpace") {
            let half = UNITS.map(|axis| extent_along(tree, part, axis));
            world_offset = world_offset + Vec3::new(by.x * half[0], by.y * half[1], by.z * half[2]);
        }
        let at = pos + axes[0] * offset.x + axes[1] * offset.y + axes[2] * offset.z + world_offset;
        let hangs = BVec3::new(at.x, at.y, at.z);
        let world = hangs + crate::kept_gui::lag(part);
        let distance = (world - eye).length();
        if distance > tree.get_number(board, Property::MaxDistance).unwrap_or(100.0) as f32 {
            continue;
        }
        let (Some(centre), Some(beside)) =
            (to_screen(ui.ctx(), (cam, gt), world), to_screen(ui.ctx(), (cam, gt), world + right))
        else {
            continue;
        };
        // Past these distances it's drawn as if it were no nearer or farther.
        let limit = |name| extra_number(tree, board, name).filter(|n| *n > 0.0);
        let counted = distance
            .min(limit("DistanceUpperLimit").unwrap_or(f32::INFINITY))
            .max(limit("DistanceLowerLimit").unwrap_or(0.0));
        let per_stud = (beside - centre).length() * distance / counted.max(1e-3);
        let px = gui_px(ui.ctx());
        let size = udim2(tree, board, Property::GuiSize);
        let size = egui::vec2(
            size.x_scale * per_stud + size.x_offset * px,
            size.y_scale * per_stud + size.y_offset * px,
        );
        let shift = match extra(tree, board, "SizeOffset") {
            Some(&PropertyValue::Vec2(v)) => egui::vec2(v.x * size.x, -v.y * size.y),
            _ => egui::Vec2::ZERO,
        };
        let ppp = ui.ctx().pixels_per_point();
        let corner = centre + shift - size / 2.0;
        let size = (size * ppp).round() / ppp;
        let rect = Rect::from_min_size(crate::kept_gui::whole_pixels(corner, ppp), size);
        if !rect.intersects(area) {
            continue;
        }
        // Hidden behind other parts unless it's always on top.
        if tree.get_bool(board, Property::AlwaysOnTop) != Some(true)
            && board_blocked(now, tree, board, part, at, eye)
        {
            continue;
        }
        boxes.rects.push((board, rect));
        if selected == Some(board) {
            painter.rect_stroke(
                rect,
                0.0,
                Stroke::new(1.0, Color32::from_rgb(80, 170, 255)),
                StrokeKind::Outside,
            );
        }
        print_tree(tree, board);
        let scale = own_scale(tree, board) * px;
        let print = hash(&(
            (print_of(board), FONTS.get(), boxes.typing, boxes.navigated, selected),
            [size.x, size.y, scale, ppp].map(f32::to_bits),
        ));
        crate::kept_gui::hanging(ui, Some(part), hangs, centre, corner, || {
            crate::gui_pieces::hanging(
                &painter,
                board,
                print,
                rect.min,
                pointer,
                &mut hit,
                boxes,
                |painter, hit, boxes| {
                    draw_children(painter, tree, board, rect, scale, pointer, selected, hit, boxes);
                },
            );
        });
    }
    sizes_off();
    hit
}

const UNITS: [Vec3; 3] = [Vec3::new(1.0, 0.0, 0.0), Vec3::new(0.0, 1.0, 0.0), Vec3::new(0.0, 0.0, 1.0)];

/// How far `part`, or the parts in a model, reach from the middle along `axis`.
fn extent_along(tree: &InstanceTree, part: InstanceId, axis: Vec3) -> f32 {
    let reach = |p: InstanceId| {
        let half = tree.get_vec3(p, Property::Size)? * 0.5;
        let turn = playlibre_instance::Rotation::from_orientation(tree.get_vec3(p, Property::Orientation)?);
        let along = turn.transpose().apply(axis);
        Some((along.x * half.x).abs() + (along.y * half.y).abs() + (along.z * half.z).abs())
    };
    if let Some(one) = reach(part) {
        return one;
    }
    let mut span: Option<(f32, f32)> = None;
    for p in tree.descendants(part).unwrap_or_default() {
        if let (Some(half), Some(at)) = (reach(p), tree.get_vec3(p, Property::Position)) {
            let at = at.dot(axis);
            let (lo, hi) = span.unwrap_or((f32::INFINITY, f32::NEG_INFINITY));
            span = Some((lo.min(at - half), hi.max(at + half)));
        }
    }
    span.map_or(0.0, |(lo, hi)| (hi - lo) / 2.0)
}

/// Where a billboard on `anchor` sits: a part's position, or the middle of
/// a model's parts.
fn anchor_position(tree: &InstanceTree, anchor: InstanceId) -> Option<Vec3> {
    if let Some((pos, _)) = playlibre_engine::movers::attachment_world(tree, anchor) {
        return Some(pos);
    }
    if let Some(pos) = tree.get_vec3(anchor, Property::Position) {
        return Some(pos);
    }
    if tree.class(anchor).ok()? != ClassKind::Model {
        return None;
    }
    if let Some(pos) =
        tree.get_ref(anchor, Property::PrimaryPart).and_then(|p| tree.get_vec3(p, Property::Position))
    {
        return Some(pos);
    }
    let mut bounds: Option<(Vec3, Vec3)> = None;
    for part in tree.descendants(anchor).unwrap_or_default() {
        let (Some(p), Some(size)) =
            (tree.get_vec3(part, Property::Position), tree.get_vec3(part, Property::Size))
        else {
            continue;
        };
        let half = size * 0.5;
        let (lo, hi) = (p - half, p + half);
        bounds = Some(match bounds {
            Some((a, b)) => (
                Vec3::new(a.x.min(lo.x), a.y.min(lo.y), a.z.min(lo.z)),
                Vec3::new(b.x.max(hi.x), b.y.max(hi.y), b.z.max(hi.z)),
            ),
            None => (lo, hi),
        });
    }
    bounds.map(|(lo, hi)| (lo + hi) * 0.5)
}

/// Where a surface GUI is drawn: the face it covers (a unit square facing
/// +Z, stretched over the side) and its canvas size in GUI pixels.
pub fn surface_canvas(
    tree: &InstanceTree,
    board: InstanceId,
) -> Option<(bevy::prelude::Transform, egui::Vec2)> {
    use playlibre_instance::{EnumValue, NormalId};
    if tree.get_bool(board, Property::Enabled) == Some(false) {
        return None;
    }
    let part = tree.get_ref(board, Property::Adornee).or_else(|| tree.parent(board).ok().flatten())?;
    if !tree.class(part).is_ok_and(|c| c.is_physical()) {
        return None;
    }
    let pos = tree.get_vec3(part, Property::Position)?;
    let size = tree.get_vec3(part, Property::Size)?;
    let orientation = tree.get_vec3(part, Property::Orientation).unwrap_or_default();
    let face = match tree.get_enum(board, Property::Face) {
        Some(EnumValue::NormalId(face)) => face,
        _ => NormalId::Front,
    };
    let (transform, studs) = playlibre_engine::view::decal_transform(pos, size, orientation, face);
    let per_stud = (tree.get_number(board, Property::PixelsPerStud).unwrap_or(50.0) as f32).clamp(1.0, 400.0);
    Some((transform, egui::vec2(studs.x * per_stud, studs.y * per_stud)))
}

thread_local! {
    /// How big each surface GUI's canvas was last drawn (see [`canvas_detail`]).
    static DETAILS: std::cell::RefCell<foldhash::HashMap<InstanceId, f32>> = Default::default();
}

/// How many times bigger or smaller than its own size a surface GUI's canvas
/// is drawn before it is bent onto its face, so its letters, pictures and
/// edges are made for the size they show at: a sign up close is as sharp as
/// the screen, and one far off isn't jagged. `corners` are where the
/// canvas's corners show, clockwise from its top left, and `was` what it was
/// drawn at last. Doubles and halves only: letters come out the same shape
/// at each, and the font picture holds few sizes.
fn canvas_detail(canvas: egui::Vec2, corners: &[Pos2], was: Option<f32>) -> f32 {
    let &[a, b, c, d] = corners else { return 1.0 };
    let across = (b - a).length().max((c - d).length()) / canvas.x.max(1.0);
    let down = (d - a).length().max((c - b).length()) / canvas.y.max(1.0);
    // Seen from the side it is squeezed one way: between the two, but
    // nearer the sharper.
    let want = (across * down).sqrt().max(across.max(down) * 0.6);
    if !want.is_finite() || want <= 0.0 {
        return 1.0;
    }
    let step = want.log2();
    // Walking to and fro at the edge between two doesn't flip each time.
    if let Some(was) = was
        && (-0.9..=0.4).contains(&(step - was.log2()))
    {
        return was;
    }
    // At most 4 times, and no canvas bigger than a big screen.
    let most = (4096.0 / canvas.max_elem().max(1.0)).log2().floor().clamp(0.0, 2.0);
    (step - 0.25).ceil().clamp(-3.0, most).exp2()
}

/// A point on a surface GUI's canvas (pixels from its top left) in the world.
pub fn canvas_to_world(face: &bevy::prelude::Transform, canvas: egui::Vec2, at: Pos2) -> bevy::prelude::Vec3 {
    let local = bevy::prelude::Vec3::new(at.x / canvas.x - 0.5, 0.5 - at.y / canvas.y, 0.0);
    face.transform_point(local)
}

/// A surface GUI bent onto its face, and what from.
struct Bent {
    flat: Vec<std::sync::Arc<egui::Mesh>>,
    place: (bevy::prelude::Mat4, bevy::math::Rect, f32),
    used: u64,
    /// `None` when some of it is behind the camera.
    meshes: Option<Vec<std::sync::Arc<egui::Mesh>>>,
}

thread_local! {
    static BENT: std::cell::RefCell<foldhash::HashMap<InstanceId, Bent>> = std::cell::RefCell::default();
}

/// `flat` on `canvas` as seen on `face`, kept until either changes.
fn bend(
    projector: &Projector,
    pass: u64,
    board: InstanceId,
    face: &bevy::prelude::Transform,
    canvas: egui::Vec2,
    flat: Vec<std::sync::Arc<egui::Mesh>>,
) -> Option<Vec<std::sync::Arc<egui::Mesh>>> {
    use bevy::prelude::{Mat4, Vec3 as BVec3};
    let on_canvas = Mat4::from_translation(BVec3::new(-0.5, 0.5, 0.0))
        * Mat4::from_scale(BVec3::new(1.0 / canvas.x, -1.0 / canvas.y, 1.0));
    let seen = Projector {
        clip_from_world: projector.clip_from_world * face.to_matrix() * on_canvas,
        viewport: projector.viewport,
        zoom: projector.zoom,
    };
    let place = (seen.clip_from_world, seen.viewport, seen.zoom);
    use std::sync::Arc;
    BENT.with_borrow_mut(|kept| {
        if let Some(bent) = kept.get_mut(&board)
            && bent.place == place
            && bent.flat.len() == flat.len()
            && bent.flat.iter().zip(&flat).all(|(a, b)| Arc::ptr_eq(a, b))
        {
            bent.used = pass;
            return bent.meshes.clone();
        }
        let meshes: Option<Vec<_>> = flat
            .iter()
            .map(|mesh| {
                let mut mesh = egui::Mesh::clone(mesh);
                let on_face = |at: Pos2| {
                    let (x, y) = (at.x.clamp(0.0, canvas.x), at.y.clamp(0.0, canvas.y));
                    seen.to_screen(BVec3::new(x, y, 0.0))
                };
                bend_mesh(&mut mesh, on_face).then(|| Arc::new(mesh))
            })
            .collect();
        kept.retain(|_, bent| pass.wrapping_sub(bent.used) < 120);
        kept.insert(board, Bent { flat, place, used: pass, meshes: meshes.clone() });
        meshes
    })
}

/// Moves a mesh's points to where `bend` puts them (`false` when one has
/// nowhere to go). A triangle is filled as if it were flat to the screen,
/// so a picture or gradient on a face seen from the side came out kinked
/// along the middle: big triangles are cut into smaller ones until that is
/// too small to see.
fn bend_mesh(mesh: &mut egui::Mesh, bend: impl Fn(Pos2) -> Option<Pos2>) -> bool {
    /// How far off, in points, the middle of an edge may be filled.
    const OFF: f32 = 0.75;
    /// How many times a triangle is cut in four at most.
    const CUTS: u32 = 4;
    let mut bent = Vec::with_capacity(mesh.vertices.len());
    for v in &mesh.vertices {
        let Some(p) = bend(v.pos) else { return false };
        bent.push(p);
    }
    let mut out = Vec::with_capacity(mesh.indices.len());
    let mut todo: Vec<([u32; 3], u32)> = Vec::new();
    let mut middles: foldhash::HashMap<(u32, u32), u32> = Default::default();
    for tri in mesh.indices.as_chunks::<3>().0 {
        todo.push((*tri, 0));
        while let Some((tri, cuts)) = todo.pop() {
            let [a, b, c] = tri;
            let look = |i: u32| (mesh.vertices[i as usize].uv, mesh.vertices[i as usize].color);
            // One colour all over: nothing in it can be out of place.
            let plain = look(a) == look(b) && look(b) == look(c);
            let edges = [(a, b), (b, c), (c, a)];
            let cut = !plain
                && cuts < CUTS
                && edges.iter().any(|&(i, j)| {
                    let middle = mesh.vertices[i as usize].pos.lerp(mesh.vertices[j as usize].pos, 0.5);
                    let flat = bent[i as usize].lerp(bent[j as usize], 0.5);
                    // Too short to be off by that much.
                    bent[i as usize].distance_sq(bent[j as usize]) > 64.0
                        && bend(middle).is_some_and(|m| m.distance_sq(flat) > OFF * OFF)
                });
            if !cut {
                out.extend(tri);
                continue;
            }
            let [ab, bc, ca] = edges.map(|(i, j)| {
                *middles.entry((i.min(j), i.max(j))).or_insert_with(|| {
                    let (v, w) = (mesh.vertices[i as usize], mesh.vertices[j as usize]);
                    let pos = v.pos.lerp(w.pos, 0.5);
                    let color = v.color.lerp_to_gamma(w.color, 0.5);
                    mesh.vertices.push(egui::epaint::Vertex { pos, uv: v.uv.lerp(w.uv, 0.5), color });
                    bent.push(bend(pos).unwrap_or(bent[i as usize].lerp(bent[j as usize], 0.5)));
                    mesh.vertices.len() as u32 - 1
                })
            });
            todo.extend([[a, ab, ca], [ab, b, bc], [ca, bc, c], [ab, bc, ca]].map(|t| (t, cuts + 1)));
        }
    }
    mesh.indices = out;
    for (v, p) in mesh.vertices.iter_mut().zip(bent) {
        v.pos = p;
    }
    true
}

/// Draws every surface GUI in the world on its part's face, and returns
/// the topmost GUI object under the pointer.
pub fn surfaces(
    ui: &egui::Ui,
    tree: &InstanceTree,
    camera: (&bevy::prelude::Camera, &bevy::prelude::GlobalTransform),
    selected: Option<InstanceId>,
) -> GuiHit {
    let (cam, gt) = camera;
    let ctx = ui.ctx();
    let area = ui.max_rect();
    let pointer = ctx.input(pointer_pos).filter(|p| area.contains(*p));
    let screen = ui.painter().with_clip_rect(area);
    let eye = gt.translation();
    let mut hit = None;
    let projector = Projector::new(ctx, (cam, gt))?;
    let now = millis(ctx);
    sizes_on(tree);
    crate::gui_pieces::begin_hanging(ctx);
    for board in tree.descendants_of_class(tree.workspace(), ClassKind::SurfaceGui) {
        let Some((face, canvas)) = surface_canvas(tree, board) else { continue };
        let centre = face.translation;
        let normal = face.rotation * bevy::prelude::Vec3::Z;
        // Only its front shows.
        if (eye - centre).dot(normal) <= 0.0 {
            continue;
        }
        // Not on screen at all (or partly behind the camera, which isn't
        // drawn either), or too small to see: skip it before the costly
        // check for something in front of it.
        let corners: Option<Vec<Pos2>> = [(0.0, 0.0), (canvas.x, 0.0), (canvas.x, canvas.y), (0.0, canvas.y)]
            .iter()
            .map(|(x, y)| projector.to_screen(canvas_to_world(&face, canvas, Pos2::new(*x, *y))))
            .collect();
        let Some(corners) = corners else { continue };
        let on_screen = Rect::from_points(&corners);
        if !on_screen.intersects(area) || on_screen.width() * on_screen.height() < 1.0 {
            continue;
        }
        if tree.get_bool(board, Property::AlwaysOnTop) != Some(true) {
            let part = tree.get_ref(board, Property::Adornee).or_else(|| tree.parent(board).ok().flatten());
            let from = Vec3::new(eye.x, eye.y, eye.z);
            let toward = Vec3::new(centre.x, centre.y, centre.z) - from;
            if blocked_kept(now, board, || {
                playlibre_instance::geometry::blocked(tree, from, toward * 0.98, |p| Some(p) != part)
            }) {
                continue;
            }
        }
        let detail = DETAILS.with_borrow_mut(|d| {
            if d.len() > 4096 {
                d.clear();
            }
            let detail = canvas_detail(canvas, &corners, d.get(&board).copied());
            d.insert(board, detail);
            detail
        });
        let canvas = canvas * detail;
        // Where the pointer falls on the canvas: along its ray to the face.
        let on_canvas = pointer.and_then(|p| {
            let ray = ray_at(ctx, (cam, gt), p)?;
            let along = ray.direction.dot(normal);
            if along.abs() < 1e-5 {
                return None;
            }
            let t = (centre - ray.origin).dot(normal) / along;
            let local = face.compute_affine().inverse().transform_point3(ray.origin + ray.direction * t);
            (t > 0.0 && local.x.abs() <= 0.5 && local.y.abs() <= 0.5)
                .then(|| Pos2::new((local.x + 0.5) * canvas.x, (0.5 - local.y) * canvas.y))
        });
        // Draw it flat on a hidden layer, then bend each triangle onto the face.
        let layer = egui::LayerId::new(egui::Order::Background, egui::Id::new(("surface gui", board)));
        let rect = Rect::from_min_size(Pos2::ZERO, canvas);
        let flat = egui::Painter::new(ctx.clone(), layer, rect);
        let mut scratch = TextBoxes::default();
        print_tree(tree, board);
        let scale = own_scale(tree, board) * detail;
        let print = hash(&(
            (print_of(board), FONTS.get(), selected),
            [canvas.x, canvas.y, scale, detail, ctx.pixels_per_point()].map(f32::to_bits),
        ));
        crate::rich_text::set_detail(detail);
        crate::gui_pieces::hanging(
            &flat,
            board,
            print,
            Pos2::ZERO,
            on_canvas,
            &mut hit,
            &mut scratch,
            |flat, hit, boxes| {
                draw_children(flat, tree, board, rect, scale, on_canvas, selected, hit, boxes);
            },
        );
        crate::rich_text::set_detail(1.0);
        let shapes: Vec<egui::epaint::ClippedShape> = ctx.graphics_mut(|g| {
            let list = g.entry(layer);
            let shapes = list.all_entries().cloned().collect();
            for i in 0..list.next_idx().0 {
                list.reset_shape(egui::layers::ShapeIdx(i));
            }
            shapes
        });
        let made = bevy_egui::output::paint_jobs(ctx, shapes, ctx.pixels_per_point());
        let meshes = made.into_iter().filter_map(|job| match job.primitive {
            bevy_egui::EguiPrimitive::Mesh(placed) => Some(placed.mesh),
            bevy_egui::EguiPrimitive::Callback(_) => None,
        });
        let Some(meshes) = bend(&projector, ctx.cumulative_pass_nr(), board, &face, canvas, meshes.collect())
        else {
            continue;
        };
        let part = tree.get_ref(board, Property::Adornee).or_else(|| tree.parent(board).ok().flatten());
        if let Some(drawn) = to_screen(ctx, (cam, gt), centre) {
            crate::kept_gui::hanging(ui, part, centre, drawn, drawn, || {
                screen.extend(meshes.into_iter().map(egui::Shape::Mesh));
            });
        }
        if selected == Some(board) {
            let corners = [(0.0, 0.0), (canvas.x, 0.0), (canvas.x, canvas.y), (0.0, canvas.y), (0.0, 0.0)];
            let outline: Option<Vec<Pos2>> = corners
                .iter()
                .map(|(x, y)| to_screen(ctx, (cam, gt), canvas_to_world(&face, canvas, Pos2::new(*x, *y))))
                .collect();
            if let Some(points) = outline {
                screen.add(egui::Shape::line(points, Stroke::new(1.0, Color32::from_rgb(80, 170, 255))));
            }
        }
    }
    sizes_off();
    hit
}

/// Draws the player's tool slots along the bottom of the view. Returns each
/// slot's rectangle, so clicks can pick a tool.
pub fn hotbar(ui: &egui::Ui, tree: &InstanceTree, tools: &[(InstanceId, bool)]) -> Vec<(usize, Rect)> {
    use crate::theme;
    let area = ui.max_rect();
    let (slot, gap) = (64.0, 6.0);
    let count = tools.len().min(9);
    let width = count as f32 * slot + count.saturating_sub(1) as f32 * gap;
    let mut x = area.center().x - width / 2.0;
    let y = area.bottom() - slot - 22.0;
    let painter = ui.painter();
    let dark = theme::dark();
    let mut rects = Vec::new();
    for (i, (_, held)) in tools.iter().take(9).enumerate() {
        let rect = Rect::from_min_size(Pos2::new(x, y), egui::vec2(slot, slot));
        x += slot + gap;
        rects.push((i, if *held && !dark { rect.translate(egui::vec2(0.0, -6.0)) } else { rect }));
    }
    let names: Vec<(&str, bool)> =
        tools.iter().take(9).map(|(t, held)| (tree.name(*t).unwrap_or("?"), *held)).collect();
    let print = (&names, dark, [area.min.x, area.min.y, area.max.x, area.max.y].map(f32::to_bits));
    let took = rects.iter().fold(Rect::NOTHING, |all, (_, r)| all.union(r.expand(20.0)));
    let id = egui::Id::new("hotbar");
    crate::gui_pieces::same_on(ui.ctx(), ui.layer_id(), id, print, area.min, || {
        for (&(i, face), &(name, held)) in rects.iter().zip(&names) {
            hotbar_slot(painter, i, face, name, held, dark, slot);
        }
        took
    });
    rects
}

fn hotbar_slot(painter: &egui::Painter, i: usize, face: Rect, name: &str, held: bool, dark: bool, slot: f32) {
    use crate::theme;
    if dark {
        painter.rect_filled(face, 6.0, theme::see_through(25, 27, 29, 170));
        if held {
            painter.rect_stroke(face, 6, Stroke::new(2.0, Color32::WHITE), StrokeKind::Inside);
        }
        painter.text(
            face.left_top() + egui::vec2(8.0, 8.0),
            Align2::CENTER_CENTER,
            (i + 1).to_string(),
            theme::display_bold(11.0),
            Color32::WHITE,
        );
    } else {
        theme::soft_shadow(painter, face, 7.0, 80);
        if held {
            let glow = egui::Shadow {
                offset: [0, 0],
                blur: 16,
                spread: 2,
                color: theme::see_through(90, 190, 255, 200),
            };
            painter.add(glow.as_shape(face, 7));
        }
        let tint = if held {
            Color32::from_rgba_unmultiplied(214, 238, 255, 240)
        } else {
            Color32::from_rgba_unmultiplied(236, 244, 252, 205)
        };
        theme::glass(painter, face, 7.0, tint);
        if held {
            painter.rect_stroke(face, 7, Stroke::new(1.5, theme::ACCENT), StrokeKind::Inside);
        }
        let tab = face.left_top() + egui::vec2(10.0, 10.0);
        theme::orb(painter, tab, 7.0, if held { theme::ACCENT } else { Color32::from_rgb(150, 170, 192) });
        painter.text(
            tab,
            Align2::CENTER_CENTER,
            (i + 1).to_string(),
            theme::display_bold(10.0),
            Color32::WHITE,
        );
    }
    let ink = theme::game_text();
    let galley = painter.layout(name.to_owned(), theme::display(12.5), ink, slot - 8.0);
    painter.with_clip_rect(face.shrink(3.0)).galley(
        face.center() + egui::vec2(-galley.size().x / 2.0, 6.0 - galley.size().y / 2.0),
        galley,
        ink,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The next game's screens are drawn anew, though its objects have the
    /// numbers the last one's had and more happened in it already.
    #[test]
    fn nothing_of_the_last_game_stays_on_screen() {
        let game = |say: &str, more: usize| {
            let mut t = InstanceTree::new();
            let screen = t.create(ClassKind::ScreenGui, "Screen").unwrap();
            t.set_parent(screen, Some(t.workspace())).unwrap();
            let label = t.create(ClassKind::TextLabel, "Label").unwrap();
            let size = PropertyValue::UDim2(UDim2::new(0.5, 0.0, 0.5, 0.0));
            t.set(label, Property::GuiSize, size).unwrap();
            t.set(label, Property::Text, PropertyValue::String(say.into())).unwrap();
            t.set_parent(label, Some(screen)).unwrap();
            for _ in 0..more {
                let part = t.create(ClassKind::Part, "Part").unwrap();
                t.set_parent(part, Some(t.workspace())).unwrap();
            }
            t
        };
        let ctx = egui::Context::default();
        let run = |tree: &InstanceTree| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(800.0, 600.0))),
                ..Default::default()
            };
            let out = ctx.run_ui(input, |ui| {
                draw(ui, tree, tree.workspace(), ui.max_rect(), None, &mut TextBoxes::default());
                crate::gui_pieces::check_fonts(ui.ctx());
            });
            crate::gui_pieces::merged(ctx.tessellate(out.shapes, out.pixels_per_point))
        };
        let mut tree = game("The game before", 0);
        for _ in 0..5 {
            run(&tree);
        }
        tree = game("Another", 50);
        let shown = run(&tree);
        MEMO.with_borrow_mut(|m| *m = Memo::default());
        crate::gui_pieces::forget();
        let fresh = run(&tree);
        let corners = |made: &[(Rect, egui::Mesh)]| made.iter().map(|m| m.1.vertices.len()).sum::<usize>();
        assert_eq!(corners(&shown), corners(&fresh));
    }

    /// A label that only moves is put back where it went, as it would be drawn there.
    #[test]
    fn a_moved_label_comes_out_as_a_fresh_one() {
        let mut t = InstanceTree::new();
        let screen = t.create(ClassKind::ScreenGui, "Screen").unwrap();
        t.set_parent(screen, Some(t.workspace())).unwrap();
        let label = t.create(ClassKind::TextLabel, "Label").unwrap();
        t.set(label, Property::GuiSize, PropertyValue::UDim2(UDim2::new(0.0, 120.0, 0.0, 30.0))).unwrap();
        t.set(label, Property::Text, PropertyValue::String("North".into())).unwrap();
        t.set_parent(label, Some(screen)).unwrap();
        let ctx = egui::Context::default();
        let run = |tree: &InstanceTree| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(800.0, 600.0))),
                ..Default::default()
            };
            let mut boxes = TextBoxes::default();
            let out = ctx.run_ui(input, |ui| {
                draw(ui, tree, tree.workspace(), ui.max_rect(), None, &mut boxes);
                crate::gui_pieces::check_fonts(ui.ctx());
            });
            let jobs = bevy_egui::output::paint_jobs(&ctx, out.shapes, out.pixels_per_point);
            let made = jobs.iter().fold(Rect::NOTHING, |r, job| match &job.primitive {
                bevy_egui::EguiPrimitive::Mesh(m) => r.union(m.mesh.calc_bounds().translate(m.at)),
                _ => r,
            });
            let at = boxes.rects.iter().find(|(id, _)| *id == label).unwrap().1;
            (made, at)
        };
        let place = |t: &mut InstanceTree, i: usize| {
            let at = UDim2::new(0.0, 40.0 + 7.3 * i as f32, 0.0, 50.0 + 2.0 * i as f32);
            t.set(label, Property::GuiPosition, PropertyValue::UDim2(at)).unwrap();
        };
        let mut shown = Vec::new();
        for i in 0..8 {
            place(&mut t, i);
            shown.push(run(&t));
        }
        for (i, (made, rect)) in shown.into_iter().enumerate() {
            place(&mut t, i);
            MEMO.with_borrow_mut(|m| *m = Memo::default());
            crate::gui_pieces::forget();
            let (fresh, fresh_rect) = run(&t);
            assert_eq!(rect, fresh_rect);
            let near = |a: egui::Vec2, b: egui::Vec2| (a - b).abs().max_elem() <= 1.0;
            assert!(near(made.min.to_vec2(), fresh.min.to_vec2()) && near(made.size(), fresh.size()));
        }
    }

    #[test]
    fn sliced_and_tiled_pictures() {
        let rect = Rect::from_min_size(Pos2::ZERO, egui::vec2(100.0, 40.0));
        let whole = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
        let quads = sliced(rect, whole, egui::vec2(32.0, 32.0), Some(&[8.0, 8.0, 24.0, 24.0]), 1.0);
        assert_eq!(quads.len(), 9);
        assert_eq!(quads[0].0, Rect::from_min_size(Pos2::ZERO, egui::vec2(8.0, 8.0)));
        assert_eq!(quads[0].1, Rect::from_min_max(Pos2::ZERO, Pos2::new(0.25, 0.25)));
        assert_eq!(quads[4].0, Rect::from_min_max(Pos2::new(8.0, 8.0), Pos2::new(92.0, 32.0)));
        let small = Rect::from_min_size(Pos2::ZERO, egui::vec2(8.0, 8.0));
        let quads = sliced(small, whole, egui::vec2(32.0, 32.0), Some(&[8.0, 8.0, 24.0, 24.0]), 1.0);
        assert_eq!(quads[0].0, Rect::from_min_size(Pos2::ZERO, egui::vec2(4.0, 4.0)));
        assert_eq!(sliced(rect, whole, egui::vec2(32.0, 32.0), None, 1.0), vec![(rect, whole)]);
        let tiles = tiled(rect, whole, egui::vec2(30.0, 30.0));
        assert_eq!(tiles.len(), 8);
        let last = tiles.last().unwrap();
        assert_eq!(last.0, Rect::from_min_max(Pos2::new(90.0, 30.0), Pos2::new(100.0, 40.0)));
        assert!((last.1.max.x - 1.0 / 3.0).abs() < 1e-5);
    }

    #[test]
    fn fonts_pick_the_nearest_cut() {
        use crate::rich_text::{Face, Weight};
        assert_eq!(face_from_name("GothamBold").weight, Weight::Bold);
        assert_eq!(face_from_name("SourceSansLight").weight, Weight::Light);
        assert_eq!(face_from_name("FredokaOne").weight, Weight::Bold);
        assert!(face_from_name("Code").mono);
        assert!(face_from_name("SourceSansItalic").italic);
        assert_eq!(face_from_name("Gotham"), Face::default());
        let f = face_from_text("SemiBold Normal rbxasset://fonts/families/GothamSSm.json").unwrap();
        assert_eq!(f.weight, Weight::Semibold);
        assert!(face_from_text("Regular Normal rbxasset://fonts/families/RobotoMono.json").unwrap().mono);
        assert_eq!(
            face_from_text("Regular Normal rbxasset://fonts/families/LuckiestGuy.json").unwrap().weight,
            Weight::Bold
        );
    }

    #[test]
    fn aspect_ratios_can_follow_one_side() {
        let mut tree = InstanceTree::new();
        let root = tree.root();
        let screen = gui(&mut tree, ClassKind::ScreenGui, root, "S");
        let frame = gui(&mut tree, ClassKind::Frame, screen, "F");
        let aspect = tree.create(ClassKind::UIAspectRatioConstraint, "A").unwrap();
        tree.set_parent(aspect, Some(frame)).unwrap();
        set(&mut tree, aspect, Property::AspectRatio, PropertyValue::Number(2.0));
        assert_eq!(
            constrained_now(&tree, frame, Vec2::new(200.0, 50.0), Vec2::new(400.0, 400.0), 1.0),
            Vec2::new(100.0, 50.0)
        );
        tree.set_extra(aspect, "AspectType", Some(PropertyValue::Number(1.0))).unwrap();
        assert_eq!(
            constrained_now(&tree, frame, Vec2::new(200.0, 50.0), Vec2::new(400.0, 400.0), 1.0),
            Vec2::new(200.0, 100.0)
        );
        tree.set_extra(aspect, "DominantAxis", Some(PropertyValue::Number(1.0))).unwrap();
        assert_eq!(
            constrained_now(&tree, frame, Vec2::new(200.0, 50.0), Vec2::new(400.0, 400.0), 1.0),
            Vec2::new(100.0, 50.0)
        );
    }

    #[test]
    fn typewriter_text_and_text_cut_short() {
        // Markup is kept and not counted; an entity is one letter.
        assert_eq!(first_letters("<b>Hi</b> &lt;3", 4, true, ""), "<b>Hi</b> &lt;");
        assert_eq!(first_letters("<b>Hi</b> there", 1, true, "..."), "<b>H...</b>");
        let fits = |t: &str| t.chars().count() <= 10;
        assert_eq!(truncated("short", Truncate::AtEnd, false, fits), "short");
        assert_eq!(truncated("a long sentence here", Truncate::SplitWord, false, fits), "a long...");
        assert_eq!(truncated("a longer sentence", Truncate::SplitWord, false, fits), "a longe...");
        assert_eq!(truncated("a longer sentence", Truncate::AtEnd, false, fits), "a...");
        assert_eq!(truncated("unbelievable", Truncate::AtEnd, false, fits), "unbelie...", "no word fits");
        assert_eq!(truncated("a longer sentence", Truncate::No, false, fits), "a longer sentence");
        let fits = |t: &str| crate::rich_text::plain(t).chars().count() <= 10;
        assert_eq!(truncated("<b>a longer</b> one", Truncate::SplitWord, true, fits), "<b>a longe...</b>");
        // Letters still to come are there, unseen.
        let mut job = crate::rich_text::plain_job("Hello", 14.0, Default::default(), Color32::WHITE, 100.0);
        let mut tags = vec![None];
        assert_eq!(crate::rich_text::split_after(&mut job, &mut tags, 3), 1);
        assert_eq!((job.sections.len(), tags.len(), job.text.as_str()), (2, 2, "Hello"));
    }

    #[test]
    fn a_guess_finds_the_same_size_in_fewer_tries() {
        for best in 2..=100 {
            let tries = std::cell::Cell::new(0);
            let fits = |s: f32| {
                tries.set(tries.get() + 1);
                s <= best as f32
            };
            let cold = biggest_fit(1.0, 101.0, None, fits);
            assert_eq!(cold, best as f32);
            for guess in [
                None,
                Some(0.0),
                Some(1.0),
                Some(50.0),
                Some(best as f32),
                Some(best as f32 - 3.0),
                Some(200.0),
            ] {
                assert_eq!(biggest_fit(1.0, 101.0, guess, fits), cold, "{best} {guess:?}");
            }
            tries.set(0);
            biggest_fit(1.0, 101.0, Some(best as f32), fits);
            assert!(tries.get() <= 2, "{best}: {}", tries.get());
        }
    }

    fn gui(tree: &mut InstanceTree, class: ClassKind, parent: InstanceId, name: &str) -> InstanceId {
        let id = tree.create(class, name).unwrap();
        tree.set_parent(id, Some(parent)).unwrap();
        id
    }

    fn set(tree: &mut InstanceTree, id: InstanceId, p: Property, v: PropertyValue) {
        tree.set(id, p, v).unwrap();
    }

    #[test]
    fn billboards_sit_on_their_adornee() {
        let mut tree = InstanceTree::new();
        let ws = tree.workspace();
        let model = gui(&mut tree, ClassKind::Model, ws, "Tower");
        for (name, x) in [("A", 0.0), ("B", 10.0)] {
            let p = gui(&mut tree, ClassKind::Part, model, name);
            set(&mut tree, p, Property::Position, PropertyValue::Vec3(Vec3::new(x, 2.0, 0.0)));
            set(&mut tree, p, Property::Size, PropertyValue::Vec3(Vec3::new(2.0, 4.0, 2.0)));
        }
        let at = anchor_position(&tree, model).unwrap();
        assert_eq!((at.x, at.y, at.z), (5.0, 2.0, 0.0));
        let a = tree.find_first_child(model, "A").unwrap().unwrap();
        set(&mut tree, model, Property::PrimaryPart, PropertyValue::Ref(Some(a)));
        assert_eq!(anchor_position(&tree, model).unwrap().x, 0.0);
        let spot = gui(&mut tree, ClassKind::Attachment, a, "Spot");
        set(&mut tree, spot, Property::Position, PropertyValue::Vec3(Vec3::new(0.0, 3.0, 0.0)));
        let at = anchor_position(&tree, spot).unwrap();
        assert_eq!((at.x, at.y, at.z), (0.0, 5.0, 0.0));
    }

    #[test]
    fn aspect_ratios_fill_the_parent_or_keep_to_the_size() {
        let mut tree = InstanceTree::new();
        let root = tree.root();
        let screen = gui(&mut tree, ClassKind::ScreenGui, root, "Screen");
        let frame = gui(&mut tree, ClassKind::Frame, screen, "Frame");
        let aspect = gui(&mut tree, ClassKind::UIAspectRatioConstraint, frame, "Aspect");
        set(&mut tree, aspect, Property::AspectRatio, PropertyValue::Number(2.0));
        let (size, parent) = (Vec2::new(100.0, 100.0), Vec2::new(300.0, 300.0));
        let now = |tree: &InstanceTree| {
            let s = at_ratio(tree, frame, size, parent);
            (s.x, s.y)
        };
        assert_eq!(now(&tree), (100.0, 50.0));
        tree.set_extra(aspect, "AspectType", Some(PropertyValue::Number(1.0))).unwrap();
        assert_eq!(now(&tree), (100.0, 50.0));
        tree.set_extra(aspect, "DominantAxis", Some(PropertyValue::Number(1.0))).unwrap();
        assert_eq!(now(&tree), (200.0, 100.0));
    }

    #[test]
    fn meshes_split_along_a_line() {
        let mut mesh = egui::Mesh::default();
        mesh.add_colored_rect(Rect::from_min_max(Pos2::ZERO, Pos2::new(10.0, 10.0)), egui::Color32::WHITE);
        split_mesh(&mut mesh, |p| p.x - 4.0);
        for t in mesh.indices.as_chunks::<3>().0 {
            let xs = [0, 1, 2].map(|i| mesh.vertices[t[i] as usize].pos.x);
            assert!(xs.iter().all(|x| *x <= 4.001) || xs.iter().all(|x| *x >= 3.999), "{xs:?}");
        }
        let area: f32 = mesh
            .indices
            .as_chunks::<3>()
            .0
            .iter()
            .map(|t| {
                let [a, b, c] = [0, 1, 2].map(|i| mesh.vertices[t[i] as usize].pos);
                ((b - a).x * (c - a).y - (b - a).y * (c - a).x).abs() / 2.0
            })
            .sum();
        assert!((area - 100.0).abs() < 0.01, "{area}");
    }

    #[test]
    fn turned_parts_reach_as_far_as_their_corners() {
        let mut tree = InstanceTree::new();
        let ws = tree.workspace();
        let part = gui(&mut tree, ClassKind::Part, ws, "Part");
        set(&mut tree, part, Property::Size, PropertyValue::Vec3(Vec3::new(2.0, 4.0, 6.0)));
        assert!((extent_along(&tree, part, Vec3::new(0.0, 1.0, 0.0)) - 2.0).abs() < 1e-3);
        set(&mut tree, part, Property::Orientation, PropertyValue::Vec3(Vec3::new(0.0, 0.0, 90.0)));
        assert!((extent_along(&tree, part, Vec3::new(1.0, 0.0, 0.0)) - 2.0).abs() < 1e-3);
    }

    #[test]
    fn sprite_sheets_scrolling_directions_and_growing_canvases() {
        let mut tree = InstanceTree::new();
        let root = tree.root();
        let screen = gui(&mut tree, ClassKind::ScreenGui, root, "Screen");
        let icon = gui(&mut tree, ClassKind::ImageLabel, screen, "Icon");
        let picture = egui::vec2(256.0, 128.0);
        assert_eq!(image_rect(&tree, icon, picture).1, picture, "no rect: the whole picture");
        tree.set_extra(icon, "ImageRectOffset", Some(PropertyValue::Vec2(Vec2::new(64.0, 32.0)))).unwrap();
        tree.set_extra(icon, "ImageRectSize", Some(PropertyValue::Vec2(Vec2::new(64.0, 64.0)))).unwrap();
        let (shown, size) = image_rect(&tree, icon, picture);
        assert_eq!(size, egui::vec2(64.0, 64.0));
        assert_eq!(shown, Rect::from_min_max(Pos2::new(0.25, 0.25), Pos2::new(0.5, 0.75)));

        let list = gui(&mut tree, ClassKind::ScrollingFrame, screen, "List");
        assert_eq!(scroll_axes(&tree, list), (true, true));
        tree.set_extra(list, "ScrollingDirection", Some(PropertyValue::Number(2.0))).unwrap();
        assert_eq!(scroll_axes(&tree, list), (false, true));
        tree.set_extra(list, "ScrollingEnabled", Some(PropertyValue::Bool(false))).unwrap();
        assert_eq!(scroll_axes(&tree, list), (false, false));

        set(&mut tree, list, Property::CanvasSize, PropertyValue::UDim2(UDim2::new(0.0, 0.0, 0.0, 0.0)));
        gui(&mut tree, ClassKind::UIListLayout, list, "Layout");
        for i in 0..10 {
            let row = gui(&mut tree, ClassKind::Frame, list, &format!("Row{i}"));
            set(&mut tree, row, Property::GuiSize, PropertyValue::UDim2(UDim2::new(1.0, 0.0, 0.0, 50.0)));
        }
        let frame = Rect::from_min_size(Pos2::ZERO, egui::vec2(200.0, 100.0));
        assert_eq!(canvas_size(&tree, list, frame, 1.0), egui::vec2(200.0, 100.0), "fixed: the frame's size");
        tree.set_extra(list, "AutomaticCanvasSize", Some(PropertyValue::Number(2.0))).unwrap();
        assert_eq!(canvas_size(&tree, list, frame, 1.0), egui::vec2(200.0, 500.0), "grows to hold ten rows");
    }

    #[test]
    fn a_turned_frame_turns_what_is_in_it() {
        let mut tree = InstanceTree::new();
        let root = tree.root();
        let screen = gui(&mut tree, ClassKind::ScreenGui, root, "Screen");
        let u2 = |a, b, c, d| PropertyValue::UDim2(UDim2::new(a, b, c, d));
        let hammer = gui(&mut tree, ClassKind::Frame, screen, "Hammer");
        set(&mut tree, hammer, Property::GuiSize, u2(0.0, 12.0, 0.0, 128.0));
        set(&mut tree, hammer, Property::GuiPosition, u2(0.0, 200.0, 0.0, 200.0));
        set(&mut tree, hammer, Property::BackgroundTransparency, PropertyValue::Number(1.0));
        let head = gui(&mut tree, ClassKind::Frame, hammer, "Head");
        set(&mut tree, head, Property::GuiSize, u2(1.0, 0.0, 0.0, 16.0));
        set(&mut tree, head, Property::GuiPosition, u2(0.0, 0.0, 1.0, -16.0));
        set(&mut tree, head, Property::BackgroundColor, PropertyValue::Color3(Color3::new(1.0, 0.0, 0.0)));
        set(&mut tree, head, Property::BackgroundTransparency, PropertyValue::Number(0.0));
        let ctx = egui::Context::default();
        let head_at = |tree: &InstanceTree| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1280.0, 720.0))),
                ..Default::default()
            };
            let mut boxes = TextBoxes::default();
            let out = ctx.run_ui(input, |ui| {
                draw(ui, tree, root, ui.max_rect(), None, &mut boxes);
            });
            let mut found = Rect::NOTHING;
            for clipped in ctx.tessellate(out.shapes, out.pixels_per_point) {
                if let egui::epaint::Primitive::Mesh(mesh) = clipped.primitive {
                    for v in mesh
                        .vertices
                        .iter()
                        .filter(|v| v.color.r() > 200 && v.color.g() < 50 && v.color.a() == 255)
                    {
                        found.extend_with(v.pos);
                    }
                }
            }
            found.center()
        };
        let straight = head_at(&tree);
        tree.set_extra(hammer, "Rotation", Some(PropertyValue::Number(90.0))).unwrap();
        let moved = head_at(&tree) - straight;
        assert!((moved - egui::vec2(-56.0, -56.0)).length() < 1.0, "{moved:?}");
    }

    #[test]
    fn grids_padding_aspect_and_z_order() {
        let mut tree = InstanceTree::new();
        let root = tree.root();
        let screen = gui(&mut tree, ClassKind::ScreenGui, root, "Screen");
        let frame = gui(&mut tree, ClassKind::Frame, screen, "Frame");
        let pad = gui(&mut tree, ClassKind::UIPadding, frame, "UIPadding");
        set(&mut tree, pad, Property::PaddingLeft, PropertyValue::UDim(UDim::new(0.0, 10.0)));
        set(&mut tree, pad, Property::PaddingTop, PropertyValue::UDim(UDim::new(0.1, 0.0)));
        let grid = gui(&mut tree, ClassKind::UIGridLayout, frame, "UIGridLayout");
        set(&mut tree, grid, Property::CellSize, PropertyValue::UDim2(UDim2::new(0.0, 40.0, 0.0, 30.0)));
        let cells: Vec<_> =
            (0..5).map(|i| gui(&mut tree, ClassKind::Frame, frame, &format!("Cell{i}"))).collect();
        // Put the last one first.
        set(&mut tree, cells[4], Property::LayoutOrder, PropertyValue::Number(-1.0));
        let area = Rect::from_min_size(Pos2::ZERO, egui::vec2(140.0, 200.0));
        let placed = arrange(&tree, frame, area);
        let at = |id| placed.iter().find(|(c, _, _)| *c == id).unwrap().2;
        // 130 wide after padding: 40 + 5 + 40 + 5 + 40 fits three to a row.
        assert_eq!(at(cells[4]).min, Pos2::new(10.0, 20.0));
        assert_eq!(at(cells[0]).min, Pos2::new(55.0, 20.0));
        assert_eq!(at(cells[2]).min, Pos2::new(10.0, 55.0));
        assert_eq!(at(cells[2]).size(), egui::vec2(40.0, 30.0));

        let square = gui(&mut tree, ClassKind::Frame, screen, "Square");
        set(&mut tree, square, Property::GuiSize, PropertyValue::UDim2(UDim2::new(0.0, 300.0, 0.0, 100.0)));
        gui(&mut tree, ClassKind::UIAspectRatioConstraint, square, "Aspect");
        let big = gui(&mut tree, ClassKind::Frame, screen, "Big");
        set(&mut tree, big, Property::ZIndex, PropertyValue::Number(5.0));
        let scale = gui(&mut tree, ClassKind::UIScale, big, "UIScale");
        set(&mut tree, scale, Property::Scale, PropertyValue::Number(2.0));
        let placed = arrange(&tree, screen, Rect::from_min_size(Pos2::ZERO, egui::vec2(800.0, 600.0)));
        let names: Vec<_> = placed.iter().map(|(c, _, _)| tree.name(*c).unwrap().to_owned()).collect();
        assert_eq!(names.last().unwrap(), "Big", "highest ZIndex is drawn last");
        let rect = |name: &str| placed.iter().find(|(c, _, _)| tree.name(*c) == Ok(name)).unwrap().2;
        assert_eq!(rect("Square").size(), egui::vec2(100.0, 100.0));
        assert_eq!(rect("Big").size(), egui::vec2(200.0, 200.0));
    }

    #[test]
    fn grids_sort_by_name_start_in_a_corner_and_cap_rows() {
        let mut tree = InstanceTree::new();
        let root = tree.root();
        let screen = gui(&mut tree, ClassKind::ScreenGui, root, "Screen");
        let frame = gui(&mut tree, ClassKind::Frame, screen, "Frame");
        let grid = gui(&mut tree, ClassKind::UIGridLayout, frame, "UIGridLayout");
        set(&mut tree, grid, Property::CellSize, PropertyValue::UDim2(UDim2::new(0.0, 10.0, 0.0, 10.0)));
        set(&mut tree, grid, Property::CellPadding, PropertyValue::UDim2(UDim2::new(0.0, 0.0, 0.0, 0.0)));
        let b = gui(&mut tree, ClassKind::Frame, frame, "B");
        let a = gui(&mut tree, ClassKind::Frame, frame, "A");
        let c = gui(&mut tree, ClassKind::Frame, frame, "C");
        tree.set_extra(grid, "SortOrder", Some(PropertyValue::Number(0.0))).unwrap();
        tree.set_extra(grid, "FillDirectionMaxCells", Some(PropertyValue::Number(2.0))).unwrap();
        let area = Rect::from_min_size(Pos2::ZERO, egui::vec2(100.0, 100.0));
        let at = |tree: &InstanceTree, id| {
            arrange(tree, frame, area).iter().find(|(x, _, _)| *x == id).unwrap().2.min
        };
        assert_eq!(at(&tree, a), Pos2::new(0.0, 0.0));
        assert_eq!(at(&tree, b), Pos2::new(10.0, 0.0));
        assert_eq!(at(&tree, c), Pos2::new(0.0, 10.0), "two to a row");
        tree.set_extra(grid, "StartCorner", Some(PropertyValue::Number(3.0))).unwrap();
        assert_eq!(at(&tree, a), Pos2::new(10.0, 10.0));
        assert_eq!(at(&tree, c), Pos2::new(10.0, 0.0));
        tree.set_extra(grid, "StartCorner", None).unwrap();
        tree.set_extra(grid, "HorizontalAlignment", Some(PropertyValue::Number(2.0))).unwrap();
        assert_eq!(at(&tree, a), Pos2::new(80.0, 0.0), "the block sits on the right");
    }

    #[test]
    fn automatic_size_and_list_alignment_work_like_the_docs() {
        let mut tree = InstanceTree::new();
        let root = tree.root();
        let screen = gui(&mut tree, ClassKind::ScreenGui, root, "Screen");
        // A stack that grows to fit its rows, centred on the screen.
        let stack = gui(&mut tree, ClassKind::Frame, screen, "Stack");
        set(&mut tree, stack, Property::GuiSize, PropertyValue::UDim2(UDim2::new(0.0, 200.0, 0.0, 0.0)));
        set(&mut tree, stack, Property::GuiPosition, PropertyValue::UDim2(UDim2::new(0.5, 0.0, 0.5, 0.0)));
        set(&mut tree, stack, Property::AnchorPoint, PropertyValue::Vec2(Vec2::new(0.5, 0.5)));
        tree.set_extra(stack, "AutomaticSize", Some(PropertyValue::Number(2.0))).unwrap();
        let list = gui(&mut tree, ClassKind::UIListLayout, stack, "UIListLayout");
        tree.set_extra(list, "HorizontalAlignment", Some(PropertyValue::Number(0.0))).unwrap();
        let rows: Vec<_> =
            (0..3).map(|i| gui(&mut tree, ClassKind::Frame, stack, &format!("Row{i}"))).collect();
        for r in &rows {
            set(&mut tree, *r, Property::GuiSize, PropertyValue::UDim2(UDim2::new(0.0, 100.0, 0.0, 50.0)));
        }
        let area = Rect::from_min_size(Pos2::ZERO, egui::vec2(800.0, 600.0));
        let placed = arrange(&tree, screen, area);
        let stack_rect = placed.iter().find(|(c, _, _)| *c == stack).unwrap().2;
        assert_eq!(stack_rect, Rect::from_min_size(Pos2::new(300.0, 225.0), egui::vec2(200.0, 150.0)));
        let inside = arrange(&tree, stack, stack_rect);
        let at = |id| inside.iter().find(|(c, _, _)| *c == id).unwrap().2;
        assert_eq!(at(rows[0]).min, Pos2::new(350.0, 225.0));
        assert_eq!(at(rows[2]).min, Pos2::new(350.0, 325.0));
    }

    #[test]
    fn game_gui_is_in_real_screen_pixels_on_computers() {
        // A computer at 150% display scaling: one point is 1.5 pixels, so a
        // 100 pixel frame takes 66.7 points, and the game sees the screen as
        // 1.5 times as many pixels as the app has points.
        let px = points_per_gui_pixel(1.5);
        if cfg!(any(target_os = "macos", target_os = "ios", target_os = "android", target_arch = "wasm32")) {
            assert_eq!(px, 1.0);
        } else {
            assert!((px - 1.0 / 1.5).abs() < 1e-6);
        }
        assert_eq!(points_per_gui_pixel(1.0), 1.0);
        let mut tree = InstanceTree::new();
        let root = tree.root();
        let screen = gui(&mut tree, ClassKind::ScreenGui, root, "Screen");
        let frame = gui(&mut tree, ClassKind::Frame, screen, "Frame");
        set(&mut tree, frame, Property::GuiSize, PropertyValue::UDim2(UDim2::new(0.5, 0.0, 0.0, 150.0)));
        let area = Rect::from_min_size(Pos2::ZERO, egui::vec2(1280.0, 720.0));
        let r = arrange_scaled(&tree, screen, area, 1.0 / 1.5).iter().next().unwrap().2;
        // Scale is a share of the screen whatever its pixels; offsets are pixels.
        assert_eq!(r.width(), 640.0);
        assert!((r.height() - 100.0).abs() < 1e-3);
    }

    #[test]
    fn several_ui_scales_in_one_object_all_count() {
        let mut tree = InstanceTree::new();
        let root = tree.root();
        let screen = gui(&mut tree, ClassKind::ScreenGui, root, "Screen");
        let panel = gui(&mut tree, ClassKind::Frame, screen, "Panel");
        set(&mut tree, panel, Property::GuiSize, PropertyValue::UDim2(UDim2::new(0.0, 400.0, 0.0, 300.0)));
        // A pop-open animation's scale (at rest) and, added later, a fit-to-screen one.
        let pop = gui(&mut tree, ClassKind::UIScale, panel, "PolishScale");
        set(&mut tree, pop, Property::Scale, PropertyValue::Number(1.0));
        let fit = gui(&mut tree, ClassKind::UIScale, panel, "FitScale");
        set(&mut tree, fit, Property::Scale, PropertyValue::Number(0.5));
        let area = Rect::from_min_size(Pos2::ZERO, egui::vec2(800.0, 600.0));
        let placed = arrange(&tree, screen, area);
        assert_eq!(placed[0].2.size(), egui::vec2(200.0, 150.0));
    }

    #[test]
    fn a_centred_list_measures_its_whole_width_and_wraps_at_its_limit() {
        let mut tree = InstanceTree::new();
        let root = tree.root();
        let screen = gui(&mut tree, ClassKind::ScreenGui, root, "Screen");
        // An unlock banner: a box that grows to fit a centred column, under it
        // a row of icons that wraps at 300 wide.
        let banner = gui(&mut tree, ClassKind::Frame, screen, "Banner");
        set(&mut tree, banner, Property::GuiSize, PropertyValue::UDim2(UDim2::new(0.0, 0.0, 0.0, 0.0)));
        tree.set_extra(banner, "AutomaticSize", Some(PropertyValue::Number(3.0))).unwrap();
        let column = gui(&mut tree, ClassKind::UIListLayout, banner, "Column");
        tree.set_extra(column, "HorizontalAlignment", Some(PropertyValue::Number(0.0))).unwrap();
        let row = gui(&mut tree, ClassKind::Frame, banner, "Row");
        set(&mut tree, row, Property::GuiSize, PropertyValue::UDim2(UDim2::new(0.0, 0.0, 0.0, 0.0)));
        tree.set_extra(row, "AutomaticSize", Some(PropertyValue::Number(3.0))).unwrap();
        let line = gui(&mut tree, ClassKind::UIListLayout, row, "Line");
        set(
            &mut tree,
            line,
            Property::FillDirection,
            PropertyValue::Enum(playlibre_instance::EnumValue::FillDirection(
                playlibre_instance::FillDirection::Horizontal,
            )),
        );
        set(&mut tree, line, Property::Padding, PropertyValue::UDim(UDim::new(0.0, 10.0)));
        let cells: Vec<_> = (0..5)
            .map(|i| {
                let c = gui(&mut tree, ClassKind::Frame, row, &format!("Cell{i}"));
                set(&mut tree, c, Property::GuiSize, PropertyValue::UDim2(UDim2::new(0.0, 80.0, 0.0, 70.0)));
                c
            })
            .collect();
        let area = Rect::from_min_size(Pos2::ZERO, egui::vec2(1000.0, 600.0));
        let rect_of = |tree: &InstanceTree, parent, area, id| {
            arrange(tree, parent, area).iter().find(|(c, _, _)| *c == id).unwrap().2
        };
        // No wrapping: one line of five, and the centred banner is all of it.
        let whole = rect_of(&tree, screen, area, banner);
        assert_eq!(whole.size(), egui::vec2(5.0 * 80.0 + 4.0 * 10.0, 70.0));
        let r = rect_of(&tree, banner, whole, row);
        assert_eq!(r.min, whole.min, "the row starts at the banner's edge, not left of it");

        // Wrapping at 300: three fit on a line (260), then two.
        tree.set_extra(line, "Wraps", Some(PropertyValue::Bool(true))).unwrap();
        let most = gui(&mut tree, ClassKind::UISizeConstraint, row, "Most");
        set(&mut tree, most, Property::MaxSize, PropertyValue::Vec2(Vec2::new(300.0, 1.0e6)));
        let whole = rect_of(&tree, screen, area, banner);
        assert_eq!(whole.size(), egui::vec2(260.0, 150.0));
        let r = rect_of(&tree, banner, whole, row);
        let placed = arrange(&tree, row, r);
        let at = |id| placed.iter().find(|(c, _, _)| *c == id).unwrap().2.min - r.min;
        assert_eq!(at(cells[2]), egui::vec2(180.0, 0.0));
        assert_eq!(at(cells[3]), egui::vec2(0.0, 80.0));
        assert_eq!(at(cells[4]), egui::vec2(90.0, 80.0));
    }

    #[test]
    fn an_automatic_box_keeps_its_padding_and_grows_for_wrapped_text() {
        let mut tree = InstanceTree::new();
        let root = tree.root();
        let screen = gui(&mut tree, ClassKind::ScreenGui, root, "Screen");
        let boxed = gui(&mut tree, ClassKind::Frame, screen, "Box");
        set(&mut tree, boxed, Property::GuiSize, PropertyValue::UDim2(UDim2::new(0.0, 100.0, 0.0, 0.0)));
        tree.set_extra(boxed, "AutomaticSize", Some(PropertyValue::Number(2.0))).unwrap();
        let pad = gui(&mut tree, ClassKind::UIPadding, boxed, "UIPadding");
        set(&mut tree, pad, Property::PaddingTop, PropertyValue::UDim(UDim::new(0.0, 10.0)));
        set(&mut tree, pad, Property::PaddingBottom, PropertyValue::UDim(UDim::new(0.0, 10.0)));
        let row = gui(&mut tree, ClassKind::Frame, boxed, "Row");
        set(&mut tree, row, Property::GuiSize, PropertyValue::UDim2(UDim2::new(1.0, 0.0, 0.0, 30.0)));
        let area = Rect::from_min_size(Pos2::ZERO, egui::vec2(800.0, 600.0));
        let at =
            |tree: &InstanceTree| arrange(tree, screen, area).iter().find(|(c, _, _)| *c == boxed).unwrap().2;
        // Padding above and below the row, not just above it.
        assert_eq!(at(&tree).height(), 50.0);
        // Long wrapped text grows taller than one line.
        let label = gui(&mut tree, ClassKind::TextLabel, screen, "Label");
        set(&mut tree, label, Property::GuiSize, PropertyValue::UDim2(UDim2::new(0.0, 100.0, 0.0, 0.0)));
        tree.set_extra(label, "AutomaticSize", Some(PropertyValue::Number(2.0))).unwrap();
        set(&mut tree, label, Property::TextWrapped, PropertyValue::Bool(true));
        set(&mut tree, label, Property::TextSize, PropertyValue::Number(10.0));
        set(&mut tree, label, Property::Text, PropertyValue::String("word ".repeat(20)));
        let placed = arrange(&tree, screen, area);
        let tall = placed.iter().find(|(c, _, _)| *c == label).unwrap().2.height();
        assert!(tall > 30.0, "wrapped text is {tall} tall");
    }

    #[test]
    fn a_gradient_runs_from_its_start_colour_to_its_end_colour() {
        let g = Gradient {
            colours: vec![(0.0, Color3::new(1.0, 0.0, 0.0)), (1.0, Color3::new(0.0, 0.0, 1.0))],
            transparency: vec![(0.0, 0.0), (1.0, 1.0)],
            rotation: 0.0,
            offset: Vec2::ZERO,
            scale: 1.0,
        };
        let r = Rect::from_min_size(Pos2::ZERO, egui::vec2(200.0, 100.0));
        assert_eq!(g.along(r, Pos2::new(0.0, 50.0)), 0.0);
        assert_eq!(g.along(r, Pos2::new(200.0, 0.0)), 1.0);
        assert_eq!(g.at(0.5), (Color3::new(0.5, 0.0, 0.5), 0.5));
        // Turned a quarter, it runs top to bottom.
        let down = Gradient { rotation: 90.0, ..g };
        assert!((down.along(r, Pos2::new(0.0, 100.0)) - 1.0).abs() < 1e-5);
        assert!(down.along(r, Pos2::new(200.0, 0.0)).abs() < 1e-5);
    }

    #[test]
    fn a_picture_is_cut_to_its_rounded_box() {
        let whole = Rect::from_min_size(Pos2::ZERO, egui::vec2(40.0, 40.0));
        let outline = rounded_outline(whole, Round([10.0, 0.0, 10.0, 10.0]));
        let corner = cut_to(&outline, Rect::from_min_size(Pos2::ZERO, egui::vec2(10.0, 10.0)));
        assert!(corner.len() > 4 && corner.iter().all(|p| p.x + p.y > 5.0), "{corner:?}");
        // The top right corner isn't round.
        assert!(outline.iter().any(|p| p.distance(Pos2::new(40.0, 0.0)) < 1e-3));
        assert!(cut_to(&outline, whole.translate(egui::vec2(50.0, 0.0))).is_empty());
    }

    #[test]
    fn a_surface_gui_covers_its_face_at_pixels_per_stud() {
        use playlibre_instance::{EnumValue, NormalId};
        let mut tree = InstanceTree::new();
        let part = tree.create(ClassKind::Part, "Sign").unwrap();
        tree.set(part, Property::Position, PropertyValue::Vec3(Vec3::new(0.0, 5.0, 0.0))).unwrap();
        tree.set(part, Property::Size, PropertyValue::Vec3(Vec3::new(8.0, 4.0, 1.0))).unwrap();
        tree.set_parent(part, Some(tree.workspace())).unwrap();
        let board = tree.create(ClassKind::SurfaceGui, "Screen").unwrap();
        tree.set_parent(board, Some(part)).unwrap();
        let (face, canvas) = surface_canvas(&tree, board).unwrap();
        assert_eq!(canvas, egui::vec2(400.0, 200.0));
        // The canvas's top left is the front's top left, seen from the front.
        let corner = canvas_to_world(&face, canvas, Pos2::ZERO);
        assert!((corner - bevy::prelude::Vec3::new(4.0, 7.0, -0.51)).length() < 1e-3, "{corner}");
        let middle = canvas_to_world(&face, canvas, Pos2::new(200.0, 100.0));
        assert!((middle - bevy::prelude::Vec3::new(0.0, 5.0, -0.51)).length() < 1e-3, "{middle}");
        tree.set(board, Property::Face, PropertyValue::Enum(EnumValue::NormalId(NormalId::Top))).unwrap();
        tree.set(board, Property::PixelsPerStud, PropertyValue::Number(10.0)).unwrap();
        assert_eq!(surface_canvas(&tree, board).unwrap().1, egui::vec2(80.0, 10.0));
        tree.set(board, Property::Enabled, PropertyValue::Bool(false)).unwrap();
        assert!(surface_canvas(&tree, board).is_none());
    }

    #[test]
    fn a_picture_seen_from_the_side_is_not_kinked() {
        // A face going away to the right: x is squeezed towards 200.
        let bend = |p: Pos2| Some(Pos2::new(p.x * 2.0 / (1.0 + p.x / 100.0), p.y / (1.0 + p.x / 100.0)));
        let square = Rect::from_min_size(Pos2::ZERO, egui::vec2(100.0, 100.0));
        let whole = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
        let mut mesh = egui::Mesh::default();
        mesh.add_rect_with_uv(square, whole, Color32::WHITE);
        assert!(bend_mesh(&mut mesh, bend));
        // Every triangle's edges are filled where the picture belongs.
        assert!(mesh.is_valid() && mesh.indices.len() > 6);
        for tri in mesh.indices.chunks(3) {
            for (i, j) in [(0, 1), (1, 2), (2, 0)] {
                let (a, b) = (mesh.vertices[tri[i] as usize], mesh.vertices[tri[j] as usize]);
                let uv = a.uv.lerp(b.uv, 0.5);
                let belongs = bend(Pos2::new(uv.x * 100.0, uv.y * 100.0)).unwrap();
                assert!(belongs.distance(a.pos.lerp(b.pos, 0.5)) < 1.0, "{belongs:?}");
            }
        }
        // One colour all over, or facing the screen, it stays two triangles.
        let mut plain = egui::Mesh::default();
        plain.add_colored_rect(square, Color32::RED);
        assert!(bend_mesh(&mut plain, bend) && plain.indices.len() == 6);
        let mut flat = egui::Mesh::default();
        flat.add_rect_with_uv(square, whole, Color32::WHITE);
        assert!(bend_mesh(&mut flat, |p| Some(p + egui::vec2(5.0, 5.0))) && flat.indices.len() == 6);
        assert!(!bend_mesh(&mut flat, |_| None), "behind the camera");
    }

    #[test]
    fn a_sign_is_drawn_for_the_size_it_shows_at() {
        let canvas = egui::vec2(400.0, 200.0);
        let at = |w: f32, h: f32, was| {
            let r = Rect::from_min_size(Pos2::new(50.0, 50.0), egui::vec2(w, h));
            canvas_detail(canvas, &[r.left_top(), r.right_top(), r.right_bottom(), r.left_bottom()], was)
        };
        assert_eq!(at(400.0, 200.0, None), 1.0);
        assert_eq!(at(800.0, 400.0, None), 2.0);
        assert_eq!(at(100.0, 50.0, None), 0.25);
        // Never past 4 times, however close, nor below an eighth.
        assert_eq!(at(9000.0, 4500.0, None), 4.0);
        assert_eq!(at(4.0, 2.0, None), 0.125);
        // Between two sizes it keeps the one it had.
        assert_eq!((at(500.0, 250.0, Some(1.0)), at(500.0, 250.0, Some(2.0))), (1.0, 2.0));
        assert_eq!(at(0.0, 0.0, None), 1.0);
    }

    /// Text on a sign breaks into the same lines however near it is, or it
    /// would jump about as the player walks up to it.
    #[test]
    fn a_signs_text_wraps_the_same_at_every_size() {
        let ctx = egui::Context::default();
        let words = "Makes every <b>machine twice</b> as fast for as long as\nyou own the <i>factory</i>. \
                     Donaudampfschifffahrtsgesellschaft — buy it once.";
        let _ = ctx.run_ui(egui::RawInput::default(), |ui| {
            for size in [9.0, 14.0, 15.0, 18.4, 31.0] {
                for width in [90.0, 163.0, 210.0, 333.0] {
                    let job = |detail: f32, width: f32| {
                        crate::rich_text::set_detail(detail);
                        let job = crate::rich_text::job(
                            words,
                            size * detail,
                            crate::rich_text::Face::default(),
                            Color32::WHITE,
                            width,
                            detail,
                        );
                        crate::rich_text::set_detail(1.0);
                        job
                    };
                    let lines = |g: &egui::Galley| {
                        let row =
                            |r: &egui::epaint::text::PlacedRow| r.row.glyphs.iter().map(|g| g.chr).collect();
                        g.rows.iter().map(row).map(|l: String| l.trim_end().to_owned()).collect::<Vec<_>>()
                    };
                    let own = ui.painter().layout_job(job(1.0, width));
                    for detail in [0.5, 2.0, 4.0] {
                        let mut big = job(detail, f32::INFINITY);
                        crate::rich_text::keep_lines(&mut big, &own);
                        let big = ui.painter().layout_job(big);
                        assert_eq!(lines(&big), lines(&own), "size {size}, {width} wide, {detail} times");
                    }
                }
            }
        });
    }

    #[test]
    fn size_constraints_keep_objects_within_limits() {
        let mut tree = InstanceTree::new();
        let root = tree.root();
        let screen = gui(&mut tree, ClassKind::ScreenGui, root, "Screen");
        let wide = gui(&mut tree, ClassKind::Frame, screen, "Wide");
        set(&mut tree, wide, Property::GuiSize, PropertyValue::UDim2(UDim2::new(1.0, 0.0, 0.0, 10.0)));
        let limits = gui(&mut tree, ClassKind::UISizeConstraint, wide, "Limits");
        set(
            &mut tree,
            limits,
            Property::MinSize,
            PropertyValue::Vec2(playlibre_instance::Vec2::new(0.0, 40.0)),
        );
        set(
            &mut tree,
            limits,
            Property::MaxSize,
            PropertyValue::Vec2(playlibre_instance::Vec2::new(300.0, 500.0)),
        );
        let placed = arrange(&tree, screen, Rect::from_min_size(Pos2::ZERO, egui::vec2(800.0, 600.0)));
        let rect = placed.iter().find(|(c, _, _)| *c == wide).unwrap().2;
        assert_eq!(rect.size(), egui::vec2(300.0, 40.0));
    }

    /// A tap on a touch screen lets go and loses the pointer in one frame:
    /// the button it pressed must still be under it then, or the tap never
    /// clicks (phones showed the press every time but rarely the click).
    #[test]
    fn a_tap_lets_go_over_the_button_it_pressed() {
        let mut tree = InstanceTree::new();
        let root = tree.root();
        let screen = gui(&mut tree, ClassKind::ScreenGui, root, "Screen");
        let button = gui(&mut tree, ClassKind::TextButton, screen, "Play");
        set(
            &mut tree,
            button,
            Property::GuiPosition,
            PropertyValue::UDim2(UDim2::new(0.0, 100.0, 0.0, 100.0)),
        );
        set(&mut tree, button, Property::GuiSize, PropertyValue::UDim2(UDim2::new(0.0, 200.0, 0.0, 80.0)));
        let area = Rect::from_min_size(Pos2::ZERO, egui::vec2(1280.0, 720.0));
        let ctx = egui::Context::default();
        // (Below the top bar the GUI starts under.)
        let at = Pos2::new(150.0, 100.0 + GUI_INSET + 30.0);
        let press = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        // What the windowing layer sends for a finger: down, then up and gone.
        let frames = [
            vec![egui::Event::PointerMoved(at), press(true)],
            vec![press(false), egui::Event::PointerGone],
            vec![],
        ];
        let mut under = Vec::new();
        for events in frames {
            let input = egui::RawInput { screen_rect: Some(area), events, ..Default::default() };
            let mut boxes = TextBoxes::default();
            let _ = ctx.run_ui(input, |ui| {
                draw(ui, &tree, root, area, None, &mut boxes);
            });
            under.push((boxes.input.map(|(id, _)| id), boxes.button_at(at)));
        }
        assert_eq!(under[0], (Some(button), Some(button)), "pressed on the button");
        assert_eq!(under[1], (Some(button), Some(button)), "still on it as the finger lifts");
        assert_eq!(under[2].0, None, "and gone the frame after");
    }

    #[test]
    fn narrow_screens_shrink_to_fit() {
        let mut tree = InstanceTree::new();
        let root = tree.root();
        let screen = gui(&mut tree, ClassKind::ScreenGui, root, "Screen");
        let button = gui(&mut tree, ClassKind::TextButton, screen, "Play");
        set(&mut tree, button, Property::GuiSize, PropertyValue::UDim2(UDim2::new(0.0, 200.0, 0.0, 80.0)));
        let ctx = egui::Context::default();
        let drawn = |w: f32, h: f32| {
            let area = Rect::from_min_size(Pos2::ZERO, egui::vec2(w, h));
            let input = egui::RawInput { screen_rect: Some(area), ..Default::default() };
            let mut boxes = TextBoxes::default();
            let mut px = 0.0;
            let _ = ctx.run_ui(input, |ui| {
                draw(ui, &tree, root, area, None, &mut boxes);
                px = screen_px(ui.ctx(), area) / gui_px(ui.ctx());
            });
            let size = boxes.rects.iter().find(|(id, _)| *id == button).unwrap().1.size();
            (px, size)
        };
        assert_eq!(drawn(1280.0, 720.0), (1.0, egui::vec2(200.0, 80.0)));
        assert_eq!(drawn(1024.0, 768.0), (0.75, egui::vec2(200.0, 80.0)));
        assert_eq!(drawn(400.0, 800.0).0, 0.75);
    }

    /// A class PlayLibre keeps by name (UIFlexItem, UIShadow) inside `parent`.
    fn other(tree: &mut InstanceTree, parent: InstanceId, class: &str) -> InstanceId {
        let id = gui(tree, ClassKind::Other, parent, class);
        set(tree, id, Property::OtherClass, PropertyValue::String(class.into()));
        id
    }

    /// A row 400 wide and 100 tall holding three 50 by 20 boxes in a
    /// horizontal list; returns the tree, the row, the list and the boxes.
    fn flex_row() -> (InstanceTree, InstanceId, InstanceId, Vec<InstanceId>) {
        let mut tree = InstanceTree::new();
        let root = tree.root();
        let row = gui(&mut tree, ClassKind::Frame, root, "Row");
        set(&mut tree, row, Property::GuiSize, PropertyValue::UDim2(UDim2::new(0.0, 400.0, 0.0, 100.0)));
        let list = gui(&mut tree, ClassKind::UIListLayout, row, "List");
        set(
            &mut tree,
            list,
            Property::FillDirection,
            PropertyValue::Enum(playlibre_instance::EnumValue::FillDirection(
                playlibre_instance::FillDirection::Horizontal,
            )),
        );
        let boxes: Vec<_> = (0..3)
            .map(|i| {
                let b = gui(&mut tree, ClassKind::Frame, row, &format!("B{i}"));
                set(&mut tree, b, Property::GuiSize, PropertyValue::UDim2(UDim2::new(0.0, 50.0, 0.0, 20.0)));
                b
            })
            .collect();
        (tree, row, list, boxes)
    }

    fn rects_of(tree: &InstanceTree, row: InstanceId, boxes: &[InstanceId]) -> Vec<Rect> {
        let area = Rect::from_min_size(Pos2::ZERO, egui::vec2(400.0, 100.0));
        let placed = arrange(tree, row, area);
        boxes.iter().map(|b| placed.iter().find(|(c, _, _)| c == b).unwrap().2).collect()
    }

    #[test]
    fn flex_lists_share_out_spare_room() {
        let (mut tree, row, list, boxes) = flex_row();
        let n = |v: f64| Some(PropertyValue::Number(v));
        // No flex: packed at the left, as before.
        let r = rects_of(&tree, row, &boxes);
        assert_eq!([r[0].min.x, r[1].min.x, r[2].min.x], [0.0, 50.0, 100.0]);
        // SpaceBetween: ends on the edges, equal gaps (250 spare / 2).
        tree.set_extra(list, "HorizontalFlex", n(3.0)).unwrap();
        let r = rects_of(&tree, row, &boxes);
        assert_eq!([r[0].min.x, r[1].min.x, r[2].min.x], [0.0, 175.0, 350.0]);
        // SpaceEvenly: four equal spaces of 62.5.
        tree.set_extra(list, "HorizontalFlex", n(4.0)).unwrap();
        let r = rects_of(&tree, row, &boxes);
        assert_eq!([r[0].min.x, r[1].min.x, r[2].min.x], [62.5, 175.0, 287.5]);
        // SpaceAround: half spaces at the ends.
        tree.set_extra(list, "HorizontalFlex", n(2.0)).unwrap();
        let r = rects_of(&tree, row, &boxes);
        assert!((r[0].min.x - 250.0 / 6.0).abs() < 1e-3);
        // Fill: all three grow alike to fill the row.
        tree.set_extra(list, "HorizontalFlex", n(1.0)).unwrap();
        let r = rects_of(&tree, row, &boxes);
        assert!(r.iter().all(|r| (r.width() - 400.0 / 3.0).abs() < 1e-3));
        assert!((r[2].max.x - 400.0).abs() < 1e-3);
        // Across (VerticalFlex Fill): stretched to the row's height.
        tree.set_extra(list, "VerticalFlex", n(1.0)).unwrap();
        assert!(rects_of(&tree, row, &boxes).iter().all(|r| r.height() == 100.0));
    }

    #[test]
    fn flex_items_grow_shrink_and_align_themselves() {
        let (mut tree, row, _list, boxes) = flex_row();
        let n = |v: f64| Some(PropertyValue::Number(v));
        // The middle box grows twice as fast as the last; the first doesn't.
        let a = other(&mut tree, boxes[1], "UIFlexItem");
        tree.set_extra(a, "FlexMode", n(4.0)).unwrap();
        tree.set_extra(a, "GrowRatio", n(2.0)).unwrap();
        let b = other(&mut tree, boxes[2], "UIFlexItem");
        tree.set_extra(b, "FlexMode", n(1.0)).unwrap();
        // ...and sits in the middle of the row's height, stretched.
        tree.set_extra(b, "ItemLineAlignment", n(2.0)).unwrap();
        let r = rects_of(&tree, row, &boxes);
        assert_eq!(r[0].width(), 50.0);
        assert!((r[1].width() - (50.0 + 250.0 * 2.0 / 3.0)).abs() < 1e-3);
        assert!((r[2].width() - (50.0 + 250.0 / 3.0)).abs() < 1e-3);
        assert_eq!(r[2].min.y, 40.0, "centred across the line");
        assert_eq!(r[0].min.y, 0.0, "the others at the top");
        // Too long a row: only shrinkable boxes give way.
        for b in &boxes {
            set(&mut tree, *b, Property::GuiSize, PropertyValue::UDim2(UDim2::new(0.0, 200.0, 0.0, 20.0)));
        }
        tree.set_extra(b, "FlexMode", n(2.0)).unwrap();
        tree.set_extra(a, "FlexMode", n(0.0)).unwrap();
        let r = rects_of(&tree, row, &boxes);
        assert_eq!([r[0].width(), r[1].width(), r[2].width()], [200.0, 200.0, 0.0]);
    }

    #[test]
    fn flexed_text_boxes_wrap_and_size_constraints_hold() {
        let (mut tree, row, _list, boxes) = flex_row();
        let n = |v: f64| Some(PropertyValue::Number(v));
        for b in &boxes {
            let f = other(&mut tree, *b, "UIFlexItem");
            tree.set_extra(f, "FlexMode", n(1.0)).unwrap();
        }
        // The first stops at 80 and the others share what it leaves.
        let c = gui(&mut tree, ClassKind::UISizeConstraint, boxes[0], "Limit");
        set(&mut tree, c, Property::MaxSize, PropertyValue::Vec2(Vec2::new(80.0, 500.0)));
        let r = rects_of(&tree, row, &boxes);
        assert_eq!([r[0].width(), r[1].width(), r[2].width()], [80.0, 160.0, 160.0]);
        assert!((r[2].max.x - 400.0).abs() < 1e-3);

        // A row as tall as its text, which wraps at the width it is given.
        let text = gui(&mut tree, ClassKind::TextLabel, row, "Text");
        set(&mut tree, text, Property::GuiSize, PropertyValue::UDim2(UDim2::new(1.0, 0.0, 0.0, 0.0)));
        set(&mut tree, text, Property::TextWrapped, PropertyValue::Bool(true));
        set(&mut tree, text, Property::Text, PropertyValue::String("word ".repeat(30)));
        tree.set_extra(text, "AutomaticSize", n(2.0)).unwrap();
        let whole = rects_of(&tree, row, &[text])[0].height();
        let f = other(&mut tree, text, "UIFlexItem");
        tree.set_extra(f, "FlexMode", n(2.0)).unwrap();
        let squeezed = rects_of(&tree, row, &[text])[0];
        assert!(squeezed.width() < 260.0 && squeezed.height() > whole, "{squeezed:?} {whole}");
        tree.set_extra(row, "AutomaticSize", n(2.0)).unwrap();
        set(&mut tree, row, Property::GuiSize, PropertyValue::UDim2(UDim2::new(0.0, 400.0, 0.0, 0.0)));
        let area = Rect::from_min_size(Pos2::ZERO, egui::vec2(800.0, 600.0));
        assert_eq!(layout(&tree, row, area, 1.0).height(), squeezed.height());
    }

    #[test]
    fn cells_keep_their_constraints_and_boxes_grow_to_hold_a_grid() {
        let mut tree = InstanceTree::new();
        let root = tree.root();
        let screen = gui(&mut tree, ClassKind::ScreenGui, root, "Screen");
        let n = |v: f64| Some(PropertyValue::Number(v));
        let frame = gui(&mut tree, ClassKind::Frame, screen, "Frame");
        set(&mut tree, frame, Property::GuiSize, PropertyValue::UDim2(UDim2::new(0.0, 300.0, 0.0, 0.0)));
        tree.set_extra(frame, "AutomaticSize", n(2.0)).unwrap();
        let grid = gui(&mut tree, ClassKind::UIGridLayout, frame, "Grid");
        set(&mut tree, grid, Property::CellSize, PropertyValue::UDim2(UDim2::new(1.0 / 3.0, 0.0, 0.0, 40.0)));
        set(&mut tree, grid, Property::CellPadding, PropertyValue::UDim2(UDim2::default()));
        tree.set_extra(grid, "VerticalAlignment", n(0.0)).unwrap();
        let cells: Vec<_> =
            (0..7).map(|i| gui(&mut tree, ClassKind::Frame, frame, &format!("C{i}"))).collect();
        gui(&mut tree, ClassKind::UIAspectRatioConstraint, cells[1], "Square");
        let area = Rect::from_min_size(Pos2::ZERO, egui::vec2(800.0, 600.0));
        let r = layout(&tree, frame, area, 1.0);
        assert_eq!(r.height(), 120.0, "three to a row, three rows");
        let placed = arrange(&tree, frame, r);
        assert_eq!(placed[1].2.size(), egui::vec2(40.0, 40.0));
        assert_eq!(placed[6].2.min, Pos2::new(0.0, 80.0));
    }

    #[test]
    fn long_text_wraps_at_the_most_its_box_may_grow() {
        let mut tree = InstanceTree::new();
        let root = tree.root();
        let screen = gui(&mut tree, ClassKind::ScreenGui, root, "Screen");
        let tip = gui(&mut tree, ClassKind::TextLabel, screen, "Tip");
        set(&mut tree, tip, Property::GuiSize, PropertyValue::UDim2(UDim2::default()));
        tree.set_extra(tip, "AutomaticSize", Some(PropertyValue::Number(3.0))).unwrap();
        set(&mut tree, tip, Property::TextWrapped, PropertyValue::Bool(true));
        set(&mut tree, tip, Property::Text, PropertyValue::String("word ".repeat(60)));
        let area = Rect::from_min_size(Pos2::ZERO, egui::vec2(800.0, 600.0));
        let line = measure_text("word", 14.0, f32::INFINITY, None).1;
        let r = layout(&tree, tip, area, 1.0);
        assert!(r.width() <= 800.0 && r.height() > line, "no wider than the screen: {r:?}");
        let limit = gui(&mut tree, ClassKind::UISizeConstraint, tip, "Limit");
        set(&mut tree, limit, Property::MaxSize, PropertyValue::Vec2(Vec2::new(200.0, 1000.0)));
        let narrow = layout(&tree, tip, area, 1.0);
        assert!(narrow.width() <= 200.0 && narrow.height() > r.height() * 2.0, "{narrow:?}");
    }

    #[test]
    fn tables_line_up_their_cells() {
        let mut tree = InstanceTree::new();
        let root = tree.root();
        let screen = gui(&mut tree, ClassKind::ScreenGui, root, "Screen");
        let frame = gui(&mut tree, ClassKind::Frame, screen, "Frame");
        let table = gui(&mut tree, ClassKind::UIListLayout, frame, "Table");
        tree.set_extra(table, "ClassName", Some(PropertyValue::String("UITableLayout".into()))).unwrap();
        let gap = PropertyValue::UDim2(UDim2::new(0.0, 10.0, 0.0, 5.0));
        tree.set_extra(table, "Padding", Some(gap)).unwrap();
        let mut cells = Vec::new();
        let rows: Vec<_> = (0..2)
            .map(|i| {
                let row = gui(&mut tree, ClassKind::Frame, frame, &format!("Row{i}"));
                for j in 0..2 {
                    let cell = gui(&mut tree, ClassKind::Frame, row, &format!("Cell{j}"));
                    let size = UDim2::new(0.0, (50 + 30 * i * j) as f32, 0.0, (20 + 10 * i) as f32);
                    set(&mut tree, cell, Property::GuiSize, PropertyValue::UDim2(size));
                    cells.push(cell);
                }
                row
            })
            .collect();
        let area = Rect::from_min_size(Pos2::ZERO, egui::vec2(400.0, 300.0));
        let at = |tree: &InstanceTree| {
            let placed = arrange(tree, frame, area);
            let inside: Vec<Rect> =
                placed.iter().flat_map(|(row, _, r)| arrange(tree, *row, *r)).map(|(_, _, r)| r).collect();
            (placed, inside)
        };
        let (placed, inside) = at(&tree);
        assert_eq!(placed[1].0, rows[1]);
        assert_eq!(placed[1].2, Rect::from_min_size(Pos2::new(0.0, 25.0), egui::vec2(140.0, 30.0)));
        assert_eq!(inside[1], Rect::from_min_size(Pos2::new(60.0, 0.0), egui::vec2(80.0, 20.0)));
        assert_eq!(inside[2], Rect::from_min_size(Pos2::new(0.0, 25.0), egui::vec2(50.0, 30.0)));
        tree.set_extra(table, "FillEmptySpaceColumns", Some(PropertyValue::Bool(true))).unwrap();
        assert_eq!(at(&tree).1[3].x_range(), egui::Rangef::new(205.0, 400.0));
    }

    #[test]
    fn a_centred_list_scrolls_over_all_of_it() {
        let mut tree = InstanceTree::new();
        let root = tree.root();
        let screen = gui(&mut tree, ClassKind::ScreenGui, root, "Screen");
        let scroll = gui(&mut tree, ClassKind::ScrollingFrame, screen, "Scroll");
        set(&mut tree, scroll, Property::CanvasSize, PropertyValue::UDim2(UDim2::default()));
        tree.set_extra(scroll, "AutomaticCanvasSize", Some(PropertyValue::Number(2.0))).unwrap();
        let list = gui(&mut tree, ClassKind::UIListLayout, scroll, "List");
        tree.set_extra(list, "VerticalAlignment", Some(PropertyValue::Number(0.0))).unwrap();
        for i in 0..6 {
            let row = gui(&mut tree, ClassKind::Frame, scroll, &format!("Row{i}"));
            set(&mut tree, row, Property::GuiSize, PropertyValue::UDim2(UDim2::new(1.0, 0.0, 0.0, 100.0)));
        }
        let frame = Rect::from_min_size(Pos2::ZERO, egui::vec2(200.0, 200.0));
        assert_eq!(canvas_size(&tree, scroll, frame, 1.0), egui::vec2(200.0, 600.0));
    }

    #[test]
    fn shadows_follow_their_settings() {
        let mut tree = InstanceTree::new();
        let root = tree.root();
        let card = gui(&mut tree, ClassKind::Frame, root, "Card");
        let s = other(&mut tree, card, "UIShadow");
        tree.set_extra(s, "Offset", Some(PropertyValue::UDim2(UDim2::new(0.0, 4.0, 0.1, 0.0)))).unwrap();
        tree.set_extra(s, "Spread", Some(PropertyValue::UDim2(UDim2::new(0.0, 2.0, 0.0, 2.0)))).unwrap();
        tree.set_extra(s, "BlurRadius", Some(PropertyValue::UDim(UDim::new(0.5, 0.0)))).unwrap();
        tree.set_extra(s, "Transparency", Some(PropertyValue::Number(0.5))).unwrap();
        let r = Rect::from_min_size(Pos2::new(10.0, 10.0), egui::vec2(100.0, 50.0));
        let found = shadows_of(&tree, card, r, 1.0);
        assert_eq!(found.len(), 1);
        let sh = found[0];
        assert!(sh.shape && !sh.inset && sh.behind);
        assert_eq!(sh.rect, Rect::from_min_max(Pos2::new(12.0, 13.0), Pos2::new(116.0, 67.0)));
        assert_eq!(sh.blur, 25.0, "half the shorter side");
        assert_eq!(sh.colour.a(), 128);
        // Off, or fully see-through: nothing.
        tree.set_extra(s, "Enabled", Some(PropertyValue::Bool(false))).unwrap();
        assert!(shadows_of(&tree, card, r, 1.0).is_empty());
    }

    #[test]
    fn a_text_box_over_a_button_keeps_the_finger() {
        let mut boxes = TextBoxes::default();
        let mut tree = InstanceTree::new();
        let root = tree.root();
        let (b, t) =
            (gui(&mut tree, ClassKind::TextButton, root, "B"), gui(&mut tree, ClassKind::TextBox, root, "T"));
        let r = |x: f32| Rect::from_min_size(Pos2::new(x, 0.0), egui::vec2(100.0, 50.0));
        boxes.inputs = vec![(b, ClassKind::TextButton, r(0.0)), (t, ClassKind::TextBox, r(50.0))];
        assert_eq!(boxes.button_at(Pos2::new(20.0, 10.0)), Some(b));
        assert_eq!(boxes.button_at(Pos2::new(80.0, 10.0)), None, "the text box is on top");
        assert_eq!(boxes.button_at(Pos2::new(300.0, 10.0)), None);
    }

    /// A shop screen: a scrolling list of 300 rows (each with a title,
    /// wrapped description, rich-text price, icon and three buttons) and
    /// 60 HUD labels. Gives back the tree, its root, the first row's title
    /// (a clock to change every frame) and the list.
    fn shop_scene() -> (InstanceTree, InstanceId, InstanceId, InstanceId) {
        let mut tree = InstanceTree::new();
        let root = tree.root();
        let screen = gui(&mut tree, ClassKind::ScreenGui, root, "Screen");
        let u2 = |a, b, c, d| PropertyValue::UDim2(UDim2::new(a, b, c, d));
        let main = gui(&mut tree, ClassKind::Frame, screen, "Main");
        set(&mut tree, main, Property::GuiSize, u2(0.6, 0.0, 0.8, 0.0));
        set(&mut tree, main, Property::GuiPosition, u2(0.2, 0.0, 0.1, 0.0));
        let list = gui(&mut tree, ClassKind::ScrollingFrame, main, "List");
        set(&mut tree, list, Property::GuiSize, u2(1.0, 0.0, 1.0, 0.0));
        tree.set_extra(list, "AutomaticCanvasSize", Some(PropertyValue::Number(2.0))).unwrap();
        gui(&mut tree, ClassKind::UIListLayout, list, "Layout");
        let mut clock = None;
        for i in 0..300 {
            let row = gui(&mut tree, ClassKind::Frame, list, &format!("Row{i}"));
            set(&mut tree, row, Property::GuiSize, u2(1.0, -10.0, 0.0, 40.0));
            tree.set_extra(row, "AutomaticSize", Some(PropertyValue::Number(2.0))).unwrap();
            gui(&mut tree, ClassKind::UIListLayout, row, "Layout");
            gui(&mut tree, ClassKind::UICorner, row, "Corner");
            gui(&mut tree, ClassKind::UIStroke, row, "Stroke");
            let pad = gui(&mut tree, ClassKind::UIPadding, row, "Pad");
            set(&mut tree, pad, Property::PaddingLeft, PropertyValue::UDim(UDim::new(0.0, 6.0)));
            let title = gui(&mut tree, ClassKind::TextLabel, row, "Title");
            set(&mut tree, title, Property::GuiSize, u2(1.0, 0.0, 0.0, 30.0));
            set(&mut tree, title, Property::TextScaled, PropertyValue::Bool(true));
            set(&mut tree, title, Property::Text, PropertyValue::String(format!("Item number {i}")));
            let desc = gui(&mut tree, ClassKind::TextLabel, row, "Desc");
            set(&mut tree, desc, Property::GuiSize, u2(1.0, 0.0, 0.0, 0.0));
            set(&mut tree, desc, Property::TextWrapped, PropertyValue::Bool(true));
            tree.set_extra(desc, "AutomaticSize", Some(PropertyValue::Number(2.0))).unwrap();
            set(
                &mut tree,
                desc,
                Property::Text,
                PropertyValue::String(format!(
                    "A long description of item {i} that has to wrap over a few lines in the shop."
                )),
            );
            let price = gui(&mut tree, ClassKind::TextLabel, row, "Price");
            set(&mut tree, price, Property::GuiSize, u2(0.0, 0.0, 0.0, 20.0));
            tree.set_extra(price, "AutomaticSize", Some(PropertyValue::Number(1.0))).unwrap();
            tree.set_extra(price, "RichText", Some(PropertyValue::Bool(true))).unwrap();
            tree.set_extra(price, "TextStrokeTransparency", Some(PropertyValue::Number(0.0))).unwrap();
            set(&mut tree, price, Property::Text, PropertyValue::String(format!("<b>{}</b> coins", i * 10)));
            let icon = gui(&mut tree, ClassKind::ImageLabel, row, "Icon");
            set(&mut tree, icon, Property::GuiSize, u2(0.0, 30.0, 0.0, 30.0));
            let buttons = gui(&mut tree, ClassKind::Frame, row, "Buttons");
            tree.set_extra(buttons, "AutomaticSize", Some(PropertyValue::Number(3.0))).unwrap();
            let bl = gui(&mut tree, ClassKind::UIListLayout, buttons, "Layout");
            set(
                &mut tree,
                bl,
                Property::FillDirection,
                PropertyValue::Enum(playlibre_instance::EnumValue::FillDirection(
                    playlibre_instance::FillDirection::Horizontal,
                )),
            );
            for name in ["Buy", "Gift", "Info"] {
                let b = gui(&mut tree, ClassKind::TextButton, buttons, name);
                set(&mut tree, b, Property::GuiSize, u2(0.0, 0.0, 0.0, 24.0));
                tree.set_extra(b, "AutomaticSize", Some(PropertyValue::Number(1.0))).unwrap();
                set(&mut tree, b, Property::Text, PropertyValue::String(name.to_owned()));
            }
            if i == 0 {
                clock = Some(title);
            }
        }
        for i in 0..60 {
            let l = gui(&mut tree, ClassKind::TextLabel, screen, &format!("Hud{i}"));
            set(&mut tree, l, Property::GuiSize, u2(0.0, 120.0, 0.0, 20.0));
            set(
                &mut tree,
                l,
                Property::GuiPosition,
                u2(0.0, 10.0 + (i % 10) as f32 * 130.0, 0.0, (i / 10) as f32 * 22.0),
            );
            set(&mut tree, l, Property::TextScaled, PropertyValue::Bool(true));
            set(&mut tree, l, Property::Text, PropertyValue::String(format!("Stat {i}: {}", i * 7)));
        }
        (tree, root, clock.unwrap(), list)
    }

    #[test]
    fn the_projector_puts_points_where_to_screen_does() {
        use bevy::prelude::*;
        let mut cam = Camera::default();
        let lens = PerspectiveProjection { fov: 70f32.to_radians(), aspect_ratio: 16.0 / 9.0, ..default() };
        cam.computed.clip_from_view = bevy::camera::CameraProjection::get_clip_from_view(&lens);
        cam.computed.target_info =
            Some(bevy::camera::RenderTargetInfo { physical_size: UVec2::new(1920, 1080), scale_factor: 1.5 });
        let gt = GlobalTransform::from(
            Transform::from_xyz(3.0, 20.0, 40.0).looking_at(Vec3::new(-5.0, 2.0, 0.0), Vec3::Y),
        );
        let ctx = egui::Context::default();
        ctx.set_zoom_factor(1.25);
        let projector = Projector::new(&ctx, (&cam, &gt)).unwrap();
        let mut checked = 0;
        for i in 0..2000 {
            let f = i as f32;
            let p = Vec3::new((f * 7.3).sin() * 60.0, (f * 3.1).cos() * 30.0, (f * 1.7).sin() * 80.0);
            let (a, b) = (to_screen(&ctx, (&cam, &gt), p), projector.to_screen(p));
            assert_eq!(a.is_some(), b.is_some(), "{p}");
            if let (Some(a), Some(b)) = (a, b) {
                assert!((a - b).length() < 0.01, "{p}: {a:?} vs {b:?}");
                checked += 1;
            }
        }
        assert!(checked > 500, "most points are in front of the camera: {checked}");
    }

    /// Billboards, name tags and surface GUIs kept while the camera turns
    /// come out as if they were drawn anew.
    #[test]
    fn what_hangs_in_the_world_is_kept_as_it_moves() {
        use bevy::prelude::{Camera, GlobalTransform, PerspectiveProjection, Transform, UVec2, default};
        let mut tree = InstanceTree::new();
        let workspace = tree.workspace();
        let root = tree.root();
        let mut labels = Vec::new();
        for i in 0..12 {
            let part = gui(&mut tree, ClassKind::Part, workspace, "Part");
            let at = Vec3::new(i as f32 * 5.0 - 30.0, (i % 3) as f32 * 4.0, 0.0);
            set(&mut tree, part, Property::Position, PropertyValue::Vec3(at));
            set(&mut tree, part, Property::Size, PropertyValue::Vec3(Vec3::new(4.0, 4.0, 1.0)));
            if i % 4 == 3 {
                let face = gui(&mut tree, ClassKind::SurfaceGui, part, "Face");
                set(&mut tree, face, Property::AlwaysOnTop, PropertyValue::Bool(true));
                let text = gui(&mut tree, ClassKind::TextLabel, face, "Text");
                set(&mut tree, text, Property::Text, PropertyValue::String(format!("Face {i}")));
                let size = UDim2::new(1.0, 0.0, 1.0, 0.0);
                set(&mut tree, text, Property::GuiSize, PropertyValue::UDim2(size));
                continue;
            }
            labels.push(playlibre_engine::labels::Label {
                humanoid: part,
                head: part,
                at,
                name: Some(format!("Player {i}")),
                health: Some(0.5),
            });
            let board = gui(&mut tree, ClassKind::BillboardGui, part, "Board");
            set(&mut tree, board, Property::AlwaysOnTop, PropertyValue::Bool(true));
            set(&mut tree, board, Property::MaxDistance, PropertyValue::Number(1000.0));
            let size = UDim2::new(0.0, 121.0, 0.0, 41.0);
            set(&mut tree, board, Property::GuiSize, PropertyValue::UDim2(size));
            let holder = gui(&mut tree, ClassKind::Frame, board, "Holder");
            set(&mut tree, holder, Property::ClipsDescendants, PropertyValue::Bool(true));
            let half = UDim2::new(0.5, 0.0, 1.0, 0.0);
            set(&mut tree, holder, Property::GuiSize, PropertyValue::UDim2(half));
            let text = gui(&mut tree, ClassKind::TextButton, holder, "Text");
            set(&mut tree, text, Property::Text, PropertyValue::String(format!("Tower number {i}")));
            let wide = UDim2::new(2.0, 0.0, 1.0, 0.0);
            set(&mut tree, text, Property::GuiSize, PropertyValue::UDim2(wide));
        }
        let ctx = egui::Context::default();
        let draw_at = |turn: f32| {
            let mut cam = Camera::default();
            let lens =
                PerspectiveProjection { fov: 70f32.to_radians(), aspect_ratio: 16.0 / 9.0, ..default() };
            cam.computed.clip_from_view = bevy::camera::CameraProjection::get_clip_from_view(&lens);
            cam.computed.target_info = Some(bevy::camera::RenderTargetInfo {
                physical_size: UVec2::new(1600, 900),
                scale_factor: 1.0,
            });
            let eye = Transform::from_xyz(0.0, 6.0, -30.0)
                .looking_at(bevy::prelude::Vec3::new(turn, 2.0, 0.0), bevy::prelude::Vec3::Y);
            let gt = GlobalTransform::from(eye);
            let area = Rect::from_min_size(Pos2::ZERO, egui::vec2(1600.0, 900.0));
            let input = egui::RawInput { screen_rect: Some(area), ..Default::default() };
            let mut boxes = TextBoxes::default();
            let out = ctx.run_ui(input, |ui| {
                boxes = TextBoxes::default();
                surfaces(ui, &tree, (&cam, &gt), None);
                billboards(ui, &tree, (&cam, &gt), Some(root), None, &mut boxes);
                overhead_labels(ui, (&cam, &gt), &labels);
            });
            let mut drawn: Vec<(Rect, Vec<egui::epaint::Vertex>)> = Vec::new();
            for job in bevy_egui::output::paint_jobs(&ctx, out.shapes, out.pixels_per_point) {
                let bevy_egui::EguiPrimitive::Mesh(placed) = job.primitive else { panic!("not a mesh") };
                let corners: Vec<_> = placed
                    .mesh
                    .indices
                    .iter()
                    .map(|i| {
                        let v = placed.mesh.vertices[*i as usize];
                        egui::epaint::Vertex { pos: v.pos + placed.at, ..v }
                    })
                    .collect();
                // Only what shows.
                let shown = corners.chunks(3).filter(|t| {
                    let around = Rect::from_points(&[t[0].pos, t[1].pos, t[2].pos]);
                    around.intersect(job.clip_rect).size().min_elem() > 0.02
                });
                let corners: Vec<_> = shown.flatten().copied().collect();
                match drawn.last_mut() {
                    _ if corners.is_empty() => {}
                    Some((clip, all)) if *clip == job.clip_rect => all.extend(corners),
                    _ => drawn.push((job.clip_rect, corners)),
                }
            }
            (drawn, boxes.rects, boxes.inputs)
        };
        let near = |a: Rect, b: Rect| (a.min - b.min).length() < 0.02 && (a.max - b.max).length() < 0.02;
        for turn in [0.0, 0.0, 0.0, 0.4, 3.0, 11.0, -14.0, -14.0, 25.0] {
            let kept = draw_at(turn);
            crate::gui_pieces::forget();
            BENT.with_borrow_mut(|b| b.clear());
            let fresh = draw_at(turn);
            assert!(kept.1.len() > 5);
            assert_eq!(kept.0.len(), fresh.0.len(), "at {turn}");
            for ((clip, a), (fresh_clip, b)) in kept.0.iter().zip(&fresh.0) {
                assert!(near(*clip, *fresh_clip), "{clip:?} {fresh_clip:?}");
                assert_eq!(a.len(), b.len(), "at {turn}");
                for (a, b) in a.iter().zip(b) {
                    assert!((a.pos - b.pos).length() < 0.02 && a.uv == b.uv && a.color == b.color);
                }
            }
            for (a, b) in kept.1.iter().zip(&fresh.1) {
                assert!(a.0 == b.0 && near(a.1, b.1));
            }
            for (a, b) in kept.2.iter().zip(&fresh.2) {
                assert!(a.0 == b.0 && (near(a.2, b.2) || a.2 == b.2), "{a:?} {b:?}");
            }
            // Kept for the next turn.
            draw_at(turn);
        }
    }

    /// A camera behind and above the first character in the world, looking
    /// at it, as the player's view would be.
    fn eye_view(
        tree: &InstanceTree,
        root: &mut Option<InstanceId>,
    ) -> Option<(bevy::prelude::Camera, bevy::prelude::GlobalTransform)> {
        use bevy::prelude::*;
        if root.is_none_or(|r| tree.parent(r).ok().flatten().is_none()) {
            *root = tree
                .descendants(tree.workspace())
                .ok()?
                .into_iter()
                .find(|p| tree.name(*p) == Ok("HumanoidRootPart"));
        }
        let root = (*root)?;
        let at = tree.get_vec3(root, Property::Position)?;
        let at = Vec3::new(at.x, at.y, at.z);
        let eye = Transform::from_translation(at + Vec3::new(0.0, 8.0, 16.0)).looking_at(at, Vec3::Y);
        let mut cam = Camera::default();
        let lens = PerspectiveProjection { fov: 70f32.to_radians(), aspect_ratio: 16.0 / 9.0, ..default() };
        cam.computed.clip_from_view = bevy::camera::CameraProjection::get_clip_from_view(&lens);
        cam.computed.target_info =
            Some(bevy::camera::RenderTargetInfo { physical_size: UVec2::new(1920, 1080), scale_factor: 1.0 });
        Some((cam, GlobalTransform::from(eye)))
    }

    /// A real game's screens: `GUI_PLACE=<place file>` is played (scripts,
    /// no drawing) for `GUI_WARM` frames (default 600), then its players'
    /// screens are drawn `GUI_FRAMES` times (default 300) while the game
    /// keeps playing. `GUI_EDITS` changes its scripts first, as the place
    /// probe's `PP_EDITS` does.
    #[test]
    #[ignore]
    fn place_gui_frame_time() {
        let Some(path) = std::env::var_os("GUI_PLACE") else {
            eprintln!("set GUI_PLACE to a place file");
            return;
        };
        let env = |name: &str, or: usize| std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(or);
        let mut tree = playlibre_rbx::open(std::path::Path::new(&path)).expect("the place opens").0;
        if let Some(file) = std::env::var_os("GUI_EDITS") {
            let edits = std::fs::read_to_string(file).expect("GUI_EDITS is a file");
            let edits: Vec<(String, String)> = edits
                .lines()
                .filter_map(|l| l.split_once(" ==> "))
                .map(|(old, new)| (old.replace("\\n", "\n"), new.replace("\\n", "\n")))
                .collect();
            for id in tree.descendants(tree.root()).unwrap() {
                let Some(source) = tree.get_string(id, Property::Source) else { continue };
                let changed = edits.iter().fold(source.clone(), |s, (old, new)| s.replace(old.as_str(), new));
                if changed != source {
                    tree.set(id, Property::Source, PropertyValue::String(changed)).unwrap();
                }
            }
        }
        // As if the 3D view were on screen (games wait for it before showing
        // their screens).
        playlibre_script::RENDERING_3D.store(true, std::sync::atomic::Ordering::Relaxed);
        let shared = std::rc::Rc::new(std::cell::RefCell::new(tree));
        let mut session =
            playlibre_engine::PlaySession::start(shared.clone(), true).expect("the game starts");
        session.load_characters_now();
        let dt = 1.0 / 60.0;
        for _ in 0..env("GUI_WARM", 600) {
            session.step(dt, playlibre_engine::CharacterInput::default());
        }
        let root = session.player_gui().expect("a player's screens");
        // GUI_ALL=1 turns every screen on, as if every menu were open.
        if std::env::var_os("GUI_ALL").is_some() {
            let mut t = shared.borrow_mut();
            for c in t.children(root).unwrap().to_vec() {
                if t.class(c) == Ok(ClassKind::ScreenGui) {
                    t.set(c, Property::Enabled, PropertyValue::Bool(true)).unwrap();
                }
            }
        }
        let ctx = egui::Context::default();
        let input = || egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1920.0, 1080.0))),
            ..Default::default()
        };
        let mut boxes = TextBoxes::default();
        let frames = env("GUI_FRAMES", 300);
        let shown = |boxes: &TextBoxes| boxes.rects.len();
        let mut most = 0;
        let (mut gui_s, mut tess_s, mut step_s, mut worst) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
        let mut boards_s = 0.0f64;
        let mut eye_root = None;
        let mut kept = bevy_egui::output::KeptShapes::default();
        let mut draws = 0;
        for _ in 0..frames {
            let t = std::time::Instant::now();
            session.step(dt, playlibre_engine::CharacterInput::default());
            let t1 = std::time::Instant::now();
            let view = eye_view(&shared.borrow(), &mut eye_root)
                .filter(|_| std::env::var_os("GUI_NO_WORLD").is_none());
            let mut world_s = 0.0;
            let out = ctx.run_ui(input(), |ui| {
                boxes = TextBoxes::default();
                if let Some((cam, gt)) = &view {
                    let w = std::time::Instant::now();
                    let t = shared.borrow();
                    surfaces(ui, &t, (cam, gt), None);
                    billboards(ui, &t, (cam, gt), Some(root), None, &mut boxes);
                    world_s = w.elapsed().as_secs_f64();
                }
                draw(ui, &shared.borrow(), root, ui.max_rect(), None, &mut boxes);
            });
            boards_s += world_s;
            let t2 = std::time::Instant::now();
            let jobs = kept.paint_jobs(&ctx, out.shapes, out.pixels_per_point);
            step_s += (t1 - t).as_secs_f64();
            gui_s += (t2 - t1).as_secs_f64();
            worst = worst.max((t2 - t1).as_secs_f64());
            most = most.max(shown(&boxes));
            tess_s += t2.elapsed().as_secs_f64();
            draws += bevy_egui::render::systems::draws(&jobs, bevy::math::UVec2::new(1920, 1080), 1.0);
        }
        let per = |s: f64| s * 1000.0 / frames as f64;
        println!(
            "place gui {:.2} ms a frame (billboards + surface GUIs {:.2}, slowest {:.1}), tessellate {:.2} ms, {} draws, game step {:.2} ms; {} instances, {} rects (up to {most})",
            per(gui_s),
            per(boards_s),
            worst * 1000.0,
            per(tess_s),
            draws / frames,
            per(step_s),
            shared.borrow().len(),
            boxes.rects.len()
        );
    }

    #[test]
    #[ignore]
    fn gui_frame_time() {
        // GUI_SCROLL=1 also scrolls the list every frame (nothing kept fits).
        let scrolling = std::env::var_os("GUI_SCROLL").is_some();
        // GUI_HUD=1 also changes all 60 HUD labels' text every frame.
        let hud_ticks = std::env::var_os("GUI_HUD").is_some();
        // GUI_CHURN=1 also makes and destroys a part in the world every
        // frame, as a game firing bullets does.
        let churn = std::env::var_os("GUI_CHURN").is_some();
        let prices = std::env::var_os("GUI_PRICES").is_some();
        let titles = std::env::var_os("GUI_TITLES").is_some();
        let moving = std::env::var_os("GUI_MOVE").is_some();
        let growing = std::env::var_os("GUI_GROW").is_some();
        let cold = std::env::var_os("GUI_COLD").is_some();
        let (mut tree, root, clock, list) = shop_scene();
        let rows: Vec<InstanceId> = tree.children(list).unwrap().iter().copied().skip(1).collect();
        let price_labels: Vec<InstanceId> =
            rows.iter().map(|r| tree.find_first_child(*r, "Price").unwrap().unwrap()).collect();
        let title_labels: Vec<InstanceId> =
            rows.iter().map(|r| tree.find_first_child(*r, "Title").unwrap().unwrap()).collect();
        let screen = tree.children(root).unwrap()[0];
        let huds: Vec<InstanceId> = tree
            .children(screen)
            .unwrap()
            .iter()
            .copied()
            .filter(|c| tree.name(*c).unwrap().starts_with("Hud"))
            .collect();
        let ctx = egui::Context::default();
        let input = || egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1600.0, 900.0))),
            ..Default::default()
        };
        let mut boxes = TextBoxes::default();
        let mut sum = 0.0f64;
        let mut draw_s = 0.0f64;
        let mut tess_s = 0.0f64;
        let mut frame = |tree: &InstanceTree, boxes: &mut TextBoxes| {
            let t = std::time::Instant::now();
            let out = ctx.run_ui(input(), |ui| {
                *boxes = TextBoxes::default();
                draw(ui, tree, root, ui.max_rect(), None, boxes);
            });
            let t2 = std::time::Instant::now();
            draw_s += (t2 - t).as_secs_f64();
            let n = ctx.tessellate(out.shapes, out.pixels_per_point).len();
            tess_s += t2.elapsed().as_secs_f64();
            n
        };
        for _ in 0..5 {
            frame(&tree, &mut boxes);
        }
        // Best of several rounds: the machine is shared and noisy.
        let n = 40;
        let mut best = f64::INFINITY;
        let mut prims = 0;
        for round in 0..6 {
            let start = std::time::Instant::now();
            for f in 0..n {
                let text = format!("Time {}", round * n + f);
                tree.set(clock, Property::Text, PropertyValue::String(text)).unwrap();
                if churn {
                    let ws = tree.workspace();
                    let bullet = gui(&mut tree, ClassKind::Part, ws, "Bullet");
                    tree.destroy(bullet).unwrap();
                }
                if hud_ticks {
                    for (i, h) in huds.iter().enumerate() {
                        let text = format!("Stat {i}: {}", round * n + f + i);
                        tree.set(*h, Property::Text, PropertyValue::String(text)).unwrap();
                    }
                }
                if prices {
                    for (i, p) in price_labels.iter().enumerate() {
                        let text = format!("<b>{}</b> coins", i * 10 + (round * n + f) % 7);
                        tree.set(*p, Property::Text, PropertyValue::String(text)).unwrap();
                    }
                }
                if titles {
                    for (i, t) in title_labels.iter().enumerate() {
                        let text = format!("Item {i} ({})", (round * n + f) % 7);
                        tree.set(*t, Property::Text, PropertyValue::String(text)).unwrap();
                    }
                }
                if moving {
                    for (i, h) in huds.iter().enumerate() {
                        let x = 10.0 + (i % 10) as f32 * 130.0 + ((round * n + f) % 20) as f32;
                        let at = UDim2::new(0.0, x, 0.0, (i / 10) as f32 * 22.0);
                        tree.set(*h, Property::GuiPosition, PropertyValue::UDim2(at)).unwrap();
                    }
                }
                if cold {
                    MEMO.with_borrow_mut(|m| *m = Memo::default());
                    crate::gui_pieces::forget();
                }
                if growing {
                    let at = UDim2::new(1.0, -10.0, 0.0, 40.0 + ((round * n + f) % 9) as f32);
                    tree.set(rows[3], Property::GuiSize, PropertyValue::UDim2(at)).unwrap();
                }
                if scrolling {
                    let at = playlibre_instance::Vec2::new(0.0, ((round * n + f) * 7 % 900) as f32);
                    tree.set(list, Property::CanvasPosition, PropertyValue::Vec2(at)).unwrap();
                }
                prims = frame(&tree, &mut boxes);
            }
            best = best.min(start.elapsed().as_secs_f64());
        }
        let ms = best * 1000.0 / n as f64;
        for (_, r) in &boxes.rects {
            sum += (r.min.x + 3.0 * r.min.y + 5.0 * r.max.x + 7.0 * r.max.y) as f64;
        }
        println!(
            "gui frame {ms:.2} ms (gui {:.2} ms, tessellate {:.2} ms), {} rects, {prims} prims, check {sum:.1}",
            draw_s * 1000.0 / (6 * n + 5) as f64,
            tess_s * 1000.0 / (6 * n + 5) as f64,
            boxes.rects.len()
        );
    }

    /// Plays a place file with no window for `GUI_SECONDS` (default 40) and
    /// saves its player's screen GUI, drawn as the app draws it, as raw
    /// RGBA (1280x720) to `GUI_SHOT`. `GUI_EDITS` changes the game's
    /// scripts first, as `PP_EDITS` does for the place probe. Shows whether a
    /// game's own GUI comes out, without a graphics card.
    #[test]
    #[ignore = "plays a whole place; run by hand"]
    fn place_gui_picture() {
        let (Some(place), Some(out)) = (std::env::var_os("GUI_PLACE"), std::env::var_os("GUI_SHOT")) else {
            return;
        };
        let mut tree = crate::open::open(std::path::Path::new(&place)).expect("the place opens").tree;
        let edits =
            std::env::var_os("GUI_EDITS").map(|f| std::fs::read_to_string(f).unwrap()).unwrap_or_default();
        for (old, new) in edits.lines().filter_map(|l| l.split_once(" ==> ")) {
            let (old, new) = (old.replace("\\n", "\n"), new.replace("\\n", "\n"));
            for id in tree.descendants(tree.root()).unwrap() {
                let Some(source) = tree.get_string(id, Property::Source) else { continue };
                if source.contains(old.as_str()) {
                    let changed = source.replace(old.as_str(), &new);
                    tree.set(id, Property::Source, PropertyValue::String(changed)).unwrap();
                }
            }
        }
        let seconds: f32 = std::env::var("GUI_SECONDS").ok().and_then(|s| s.parse().ok()).unwrap_or(40.0);
        let dt = 1.0 / 60.0;
        // With GUI_JOIN, a host plays the place and the picture is of a
        // second computer that joined it.
        let shared = std::rc::Rc::new(std::cell::RefCell::new(tree));
        let (mut host, mut session) = if std::env::var_os("GUI_JOIN").is_some() {
            let host =
                playlibre_engine::PlaySession::host(shared, 0, None, true).expect("the place is hosted");
            let address = format!("127.0.0.1:{}", host.host_address().unwrap().port());
            let empty = std::rc::Rc::new(std::cell::RefCell::new(InstanceTree::new()));
            let guest = playlibre_engine::PlaySession::join(empty, &address, "Guest").expect("it joins");
            (Some(host), guest)
        } else {
            let mut solo = playlibre_engine::PlaySession::start(shared, true).expect("the place starts");
            solo.load_characters_now();
            (None, solo)
        };
        let began = std::time::Instant::now();
        for i in 0..(seconds / dt) as usize {
            if let Some(wait) = std::time::Duration::from_secs_f32(i as f32 * dt).checked_sub(began.elapsed())
            {
                std::thread::sleep(wait);
            }
            if let Some(host) = host.as_mut() {
                host.step(dt, Default::default());
                host.take_log();
            }
            session.step(dt, Default::default());
            for line in session.take_log() {
                println!("{}", line.text);
            }
        }
        let shared = session.runtime().tree().clone();
        let tree = shared.borrow();
        let root = session.player_gui().expect("a player GUI");
        let ctx = egui::Context::default();
        let (w, h) = (1280usize, 720usize);
        let mut textures = std::collections::HashMap::new();
        let mut last = Vec::new();
        for _ in 0..3 {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(w as f32, h as f32))),
                ..Default::default()
            };
            let out = ctx.run_ui(input, |ui| {
                let mut boxes = TextBoxes::default();
                draw(ui, &tree, root, ui.max_rect(), None, &mut boxes);
                println!("{} GUI objects drawn", boxes.rects.len());
            });
            for (id, deltas) in &out.textures_delta.set {
                for delta in deltas {
                    let egui::ImageData::Color(img) = &delta.image;
                    match delta.pos {
                        None => {
                            textures.insert(*id, (**img).clone());
                        }
                        Some([x, y]) => {
                            let t: &mut egui::ColorImage = textures.get_mut(id).unwrap();
                            for row in 0..img.size[1] {
                                for col in 0..img.size[0] {
                                    t.pixels[(y + row) * t.size[0] + x + col] =
                                        img.pixels[row * img.size[0] + col];
                                }
                            }
                        }
                    }
                }
            }
            last = ctx.tessellate(out.shapes, out.pixels_per_point);
        }
        let px = paint(&last, &textures, w, h);
        let bytes: Vec<u8> =
            px.iter().flat_map(|p| p.map(|c| (c.clamp(0.0, 1.0) * 255.0).round() as u8)).collect();
        std::fs::write(out, bytes).unwrap();
    }

    /// Paints egui's triangles into an RGBA picture on the processor, so a
    /// GUI can be compared pixel for pixel without a graphics card.
    fn paint(
        prims: &[egui::ClippedPrimitive],
        textures: &std::collections::HashMap<egui::TextureId, egui::ColorImage>,
        w: usize,
        h: usize,
    ) -> Vec<[f32; 4]> {
        let mut px = vec![[0.18f32, 0.2, 0.24, 1.0]; w * h];
        for p in prims {
            let egui::epaint::Primitive::Mesh(mesh) = &p.primitive else { continue };
            let tex = textures.get(&mesh.texture_id);
            let clip = p.clip_rect;
            for tri in mesh.indices.chunks(3) {
                let v = [
                    &mesh.vertices[tri[0] as usize],
                    &mesh.vertices[tri[1] as usize],
                    &mesh.vertices[tri[2] as usize],
                ];
                let (x0, x1) = (
                    v.iter().map(|v| v.pos.x).fold(f32::MAX, f32::min),
                    v.iter().map(|v| v.pos.x).fold(f32::MIN, f32::max),
                );
                let (y0, y1) = (
                    v.iter().map(|v| v.pos.y).fold(f32::MAX, f32::min),
                    v.iter().map(|v| v.pos.y).fold(f32::MIN, f32::max),
                );
                let xa = x0.max(clip.min.x).max(0.0).floor() as usize;
                let xb = (x1.min(clip.max.x).min(w as f32).ceil() as usize).min(w);
                let ya = y0.max(clip.min.y).max(0.0).floor() as usize;
                let yb = (y1.min(clip.max.y).min(h as f32).ceil() as usize).min(h);
                let area = (v[1].pos - v[0].pos).x * (v[2].pos - v[0].pos).y
                    - (v[1].pos - v[0].pos).y * (v[2].pos - v[0].pos).x;
                if area.abs() < 1e-9 {
                    continue;
                }
                for y in ya..yb {
                    for x in xa..xb {
                        let c = Pos2::new(x as f32 + 0.5, y as f32 + 0.5);
                        if !clip.contains(c) {
                            continue;
                        }
                        let e = |a: Pos2, b: Pos2| (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x);
                        let (w0, w1, w2) = (
                            e(v[1].pos, v[2].pos) / area,
                            e(v[2].pos, v[0].pos) / area,
                            e(v[0].pos, v[1].pos) / area,
                        );
                        if w0 < 0.0 || w1 < 0.0 || w2 < 0.0 {
                            continue;
                        }
                        let mix = |f: &dyn Fn(&egui::epaint::Vertex) -> f32| {
                            w0 * f(v[0]) + w1 * f(v[1]) + w2 * f(v[2])
                        };
                        let mut src = [0.0f32; 4];
                        for (i, s) in src.iter_mut().enumerate() {
                            *s = mix(&|vv| vv.color.to_array()[i] as f32 / 255.0);
                        }
                        if let Some(t) = tex {
                            let (u, vv) = (mix(&|vv| vv.uv.x), mix(&|vv| vv.uv.y));
                            // The four pixels round it, as a graphics card does.
                            let (tx, ty) = (u * t.size[0] as f32 - 0.5, vv * t.size[1] as f32 - 0.5);
                            let (fx, fy) = (tx - tx.floor(), ty - ty.floor());
                            let at = |x: f32, y: f32, i: usize| {
                                let x = (x.max(0.0) as usize).min(t.size[0] - 1);
                                let y = (y.max(0.0) as usize).min(t.size[1] - 1);
                                t.pixels[y * t.size[0] + x].to_array()[i] as f32 / 255.0
                            };
                            let (tx, ty) = (tx.floor(), ty.floor());
                            for (i, s) in src.iter_mut().enumerate() {
                                let top = at(tx, ty, i) * (1.0 - fx) + at(tx + 1.0, ty, i) * fx;
                                let low = at(tx, ty + 1.0, i) * (1.0 - fx) + at(tx + 1.0, ty + 1.0, i) * fx;
                                *s *= top * (1.0 - fy) + low * fy;
                            }
                        }
                        let d = &mut px[y * w + x];
                        for i in 0..4 {
                            d[i] = src[i] + d[i] * (1.0 - src[3]);
                        }
                    }
                }
            }
        }
        px
    }

    /// Puts the pictures egui made or changed this frame into `textures`.
    fn take_textures(
        delta: &egui::TexturesDelta,
        textures: &mut std::collections::HashMap<egui::TextureId, egui::ColorImage>,
    ) {
        for (id, deltas) in &delta.set {
            for change in deltas {
                let egui::ImageData::Color(img) = &change.image;
                match change.pos {
                    None => {
                        textures.insert(*id, (**img).clone());
                    }
                    Some([x, y]) => {
                        let t: &mut egui::ColorImage = textures.get_mut(id).unwrap();
                        for row in 0..img.size[1] {
                            for col in 0..img.size[0] {
                                t.pixels[(y + row) * t.size[0] + x + col] =
                                    img.pixels[row * img.size[0] + col];
                            }
                        }
                    }
                }
            }
        }
    }

    /// Draws a menu made by a script (sliced and tiled pictures, gradients
    /// with three colours over a box, text and strokes, corners of their
    /// own) and saves it as raw RGBA (900x560) to MENU_SHOT.
    #[test]
    #[ignore]
    fn menu_picture() {
        use bevy::image::Image;
        use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};
        let Some(out) = std::env::var_os("MENU_SHOT") else { return };
        let dir = std::env::temp_dir().join(format!("playlibre-menu-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let picture = |name: &str, side: usize, pixel: &dyn Fn(i32, i32) -> [u8; 4]| {
            let pixels: Vec<u8> =
                (0..side * side).flat_map(|i| pixel((i % side) as i32, (i / side) as i32)).collect();
            let image = Image::new(
                Extent3d { width: side as u32, height: side as u32, depth_or_array_layers: 1 },
                TextureDimension::D2,
                pixels,
                TextureFormat::Rgba8UnormSrgb,
                bevy::asset::RenderAssetUsages::MAIN_WORLD,
            );
            image.try_into_dynamic().unwrap().save(dir.join(name)).unwrap();
        };
        // A panel with round, bordered corners; a chequered tile; a face of 8 by 8 pixels.
        picture("panel.png", 48, &|x, y| {
            let far = |v: i32| (12 - v).max(v - 35).max(0) as f32;
            match far(x).hypot(far(y)) {
                d if d > 12.0 => [0; 4],
                d if d > 8.0 => [255, 196, 60, 255],
                _ => [44, 52, 84, 255],
            }
        });
        picture("tile.png", 16, &|x, y| {
            if (x / 8 + y / 8) % 2 == 0 { [70, 84, 130, 255] } else { [54, 64, 102, 255] }
        });
        picture("face.png", 8, &|x, y| match (x, y) {
            (2, 2) | (5, 2) | (1, 5) | (6, 5) | (2..=5, 6) => [30, 30, 30, 255],
            _ => [255, 220, 70, 255],
        });
        playlibre_engine::pictures::set_folders(vec![dir.clone()]);
        let rt = playlibre_script::ScriptRuntime::new_with_tree(InstanceTree::new()).unwrap();
        rt.run("menu", include_str!("menu_picture.luau")).unwrap();
        let tree = rt.tree().borrow();
        let root = tree.find_first_child(tree.workspace(), "Screens").unwrap().unwrap();
        let ctx = egui::Context::default();
        let (w, h) = (900usize, 560usize);
        let mut textures = std::collections::HashMap::new();
        let mut last = Vec::new();
        for _ in 0..3 {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(w as f32, h as f32))),
                ..Default::default()
            };
            let out = ctx.run_ui(input, |ui| {
                let mut boxes = TextBoxes::default();
                draw(ui, &tree, root, ui.max_rect(), None, &mut boxes);
            });
            for (id, deltas) in &out.textures_delta.set {
                for delta in deltas {
                    let egui::ImageData::Color(img) = &delta.image;
                    if delta.pos.is_none() {
                        textures.insert(*id, (**img).clone());
                    }
                }
            }
            last = ctx.tessellate(out.shapes, out.pixels_per_point);
        }
        let px = paint(&last, &textures, w, h);
        let bytes: Vec<u8> =
            px.iter().flat_map(|p| p.map(|c| (c.clamp(0.0, 1.0) * 255.0).round() as u8)).collect();
        std::fs::write(out, bytes).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Draws the shop through a few frames of scrolling, a ticking clock
    /// and the pointer over a button, and saves the last frame as raw
    /// RGBA (1600x900) to GUI_SHOT, to compare the drawing before and
    /// after a change pixel for pixel.
    #[test]
    #[ignore]
    fn gui_picture() {
        let Some(out) = std::env::var_os("GUI_SHOT") else { return };
        let (mut tree, root, clock, list) = shop_scene();
        let ctx = egui::Context::default();
        let (w, h) = (1600usize, 900usize);
        let mut textures = std::collections::HashMap::new();
        let mut last = Vec::new();
        let scrolls = [0.0, 0.0, 600.0, 600.0, 250.0, 250.0, 250.0];
        for (f, at) in scrolls.into_iter().enumerate() {
            tree.set(clock, Property::Text, PropertyValue::String(format!("Time {f}"))).unwrap();
            tree.set(
                list,
                Property::CanvasPosition,
                PropertyValue::Vec2(playlibre_instance::Vec2::new(0.0, at)),
            )
            .unwrap();
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(w as f32, h as f32))),
                events: vec![egui::Event::PointerMoved(Pos2::new(1000.0, 200.0))],
                ..Default::default()
            };
            let out = ctx.run_ui(input, |ui| {
                let mut boxes = TextBoxes::default();
                draw(ui, &tree, root, ui.max_rect(), None, &mut boxes);
            });
            take_textures(&out.textures_delta, &mut textures);
            last = ctx.tessellate(out.shapes, out.pixels_per_point);
        }
        let px = paint(&last, &textures, w, h);
        let bytes: Vec<u8> =
            px.iter().flat_map(|p| p.map(|c| (c.clamp(0.0, 1.0) * 255.0).round() as u8)).collect();
        std::fs::write(out, bytes).unwrap();
        println!("{} batches", last.len());
    }

    /// Pictures of a sign (a surface GUI) up close, a little way off, far
    /// off and from the side, one above the other, as raw RGBA (640x1440) in
    /// SIGN_SHOT, to see how sharp its letters and pictures come out.
    #[test]
    #[ignore]
    fn sign_picture() {
        use bevy::prelude::{
            Camera, GlobalTransform, PerspectiveProjection, Transform, UVec2, Vec3 as V3, default,
        };
        let Some(out) = std::env::var_os("SIGN_SHOT") else { return };
        if let Some(folder) = std::env::var_os("SIGN_PICTURES") {
            crate::images::set_folders(vec![folder.into()]);
        }
        let mut tree = InstanceTree::new();
        let part = tree.create(ClassKind::Part, "Sign").unwrap();
        tree.set(part, Property::Size, PropertyValue::Vec3(Vec3::new(8.0, 4.0, 0.2))).unwrap();
        tree.set_parent(part, Some(tree.workspace())).unwrap();
        let board = gui(&mut tree, ClassKind::SurfaceGui, part, "Screen");
        let u2 = |a, b, c, d| PropertyValue::UDim2(UDim2::new(a, b, c, d));
        let back = gui(&mut tree, ClassKind::Frame, board, "Back");
        set(&mut tree, back, Property::GuiSize, u2(1.0, 0.0, 1.0, 0.0));
        set(&mut tree, back, Property::BackgroundColor, PropertyValue::Color3(Color3::new(0.1, 0.13, 0.2)));
        let lines =
            [(0.0, 34.0, "Upgrade shop"), (40.0, 18.0, "Level 12 of 50"), (64.0, 14.0, "Costs 1,250")];
        for (y, size, text) in lines {
            let label = gui(&mut tree, ClassKind::TextLabel, back, text);
            set(&mut tree, label, Property::GuiPosition, u2(0.0, 10.0, 0.0, 10.0 + y));
            set(&mut tree, label, Property::GuiSize, u2(0.6, 0.0, 0.0, size + 6.0));
            set(&mut tree, label, Property::BackgroundTransparency, PropertyValue::Number(1.0));
            set(&mut tree, label, Property::TextColor, PropertyValue::Color3(Color3::WHITE));
            set(&mut tree, label, Property::TextSize, PropertyValue::Number(size.into()));
            set(&mut tree, label, Property::Text, PropertyValue::String(text.into()));
        }
        let story = gui(&mut tree, ClassKind::TextLabel, back, "Story");
        let words =
            "Makes every machine twice as fast for as long as you own the factory. Buy it once and keep it.";
        set(&mut tree, story, Property::GuiPosition, u2(0.0, 10.0, 0.0, 110.0));
        set(&mut tree, story, Property::GuiSize, u2(0.5, 0.0, 0.0, 80.0));
        set(&mut tree, story, Property::TextWrapped, PropertyValue::Bool(true));
        set(&mut tree, story, Property::Text, PropertyValue::String(words.into()));
        let coin = gui(&mut tree, ClassKind::ImageLabel, back, "Coin");
        set(&mut tree, coin, Property::GuiPosition, u2(1.0, -150.0, 0.0, 30.0));
        set(&mut tree, coin, Property::GuiSize, u2(0.0, 130.0, 0.0, 130.0));
        set(&mut tree, coin, Property::BackgroundTransparency, PropertyValue::Number(1.0));
        set(&mut tree, coin, Property::Image, PropertyValue::String("coin25.png".into()));

        let (w, h) = (640usize, 360usize);
        let lens = PerspectiveProjection { fov: 70f32.to_radians(), aspect_ratio: 16.0 / 9.0, ..default() };
        let mut cam = Camera::default();
        cam.computed.clip_from_view = bevy::camera::CameraProjection::get_clip_from_view(&lens);
        let physical_size = UVec2::new(w as u32, h as u32);
        cam.computed.target_info = Some(bevy::camera::RenderTargetInfo { physical_size, scale_factor: 1.0 });
        let mut bytes = Vec::new();
        let ctx = egui::Context::default();
        let mut textures = std::collections::HashMap::new();
        // The sign's front looks towards -Z.
        for eye in [(0.6, 0.6, -2.2), (0.0, 0.0, -5.0), (0.0, 0.0, -16.0), (-7.0, 1.0, -3.5)] {
            let from = V3::new(eye.0, eye.1, eye.2);
            let to = if eye.2 > -3.0 { V3::new(eye.0, eye.1, 0.0) } else { V3::ZERO };
            let gt = GlobalTransform::from(Transform::from_translation(from).looking_at(to, V3::Y));
            let mut last = Vec::new();
            for _ in 0..12 {
                let input = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(w as f32, h as f32))),
                    ..Default::default()
                };
                let out = ctx.run_ui(input, |ui| {
                    surfaces(ui, &tree, (&cam, &gt), None);
                });
                take_textures(&out.textures_delta, &mut textures);
                last = ctx.tessellate(out.shapes, out.pixels_per_point);
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            let px = paint(&last, &textures, w, h);
            bytes.extend(px.iter().flat_map(|p| p.map(|c| (c.clamp(0.0, 1.0) * 255.0).round() as u8)));
        }
        std::fs::write(out, bytes).unwrap();
    }

    /// Layout and drawing kept from earlier frames must come out the same
    /// as working everything out afresh, whatever changes in between.
    #[test]
    fn kept_layout_matches_a_fresh_one() {
        let (mut tree, root, clock, list) = shop_scene();
        let ctx = egui::Context::default();
        let rows: Vec<InstanceId> = tree.children(list).unwrap().iter().copied().skip(1).collect();
        let layout = tree.find_first_child_of_class(list, ClassKind::UIListLayout).unwrap().unwrap();
        #[derive(Default)]
        struct Seen {
            boxes: TextBoxes,
            hit: GuiHit,
            covers: bool,
            /// How many shapes were drawn: few when they were kept.
            shapes: usize,
            made: Vec<(Rect, egui::Mesh)>,
        }
        let run = |tree: &InstanceTree, fresh: bool, pointer: Option<Pos2>| -> Seen {
            if fresh {
                MEMO.with_borrow_mut(|m| *m = Memo::default());
                crate::gui_pieces::forget();
            }
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1200.0, 800.0))),
                events: vec![pointer.map_or(egui::Event::PointerGone, egui::Event::PointerMoved)],
                ..Default::default()
            };
            let mut seen = Seen::default();
            let out = ctx.run_ui(input, |ui| {
                seen = Seen::default();
                seen.hit = draw(ui, tree, root, ui.max_rect(), None, &mut seen.boxes);
                seen.covers = take_cover();
                crate::gui_pieces::check_fonts(ui.ctx());
            });
            seen.shapes = out.shapes.len();
            seen.made = crate::gui_pieces::merged(ctx.tessellate(out.shapes, out.pixels_per_point));
            seen
        };
        let u2 = |a, b, c, d| PropertyValue::UDim2(UDim2::new(a, b, c, d));
        type Step<'a> = Box<dyn Fn(&mut InstanceTree) + 'a>;
        let steps: Vec<Step> = vec![
            Box::new(|_| {}),
            Box::new(|t| {
                t.set(clock, Property::Text, PropertyValue::String("a much longer title ".repeat(8))).unwrap()
            }),
            Box::new(|t| t.set(rows[5], Property::GuiSize, u2(1.0, -10.0, 0.0, 300.0)).unwrap()),
            Box::new(|t| {
                let desc = t.find_first_child(rows[3], "Desc").unwrap().unwrap();
                t.set(desc, Property::Text, PropertyValue::String("words that wrap ".repeat(20))).unwrap();
            }),
            Box::new(|t| {
                let price = t.find_first_child(rows[0], "Price").unwrap().unwrap();
                t.set(price, Property::Text, PropertyValue::String("<b>1234567</b> coins".into())).unwrap();
            }),
            Box::new(|t| {
                let title = t.find_first_child(rows[2], "Title").unwrap().unwrap();
                t.set(title, Property::TextSize, PropertyValue::Number(40.0)).unwrap();
                t.set(title, Property::Text, PropertyValue::String("A new title".into())).unwrap();
            }),
            Box::new(|t| {
                let title = t.find_first_child(rows[2], "Title").unwrap().unwrap();
                t.set_extra(title, "AutomaticSize", Some(PropertyValue::Number(2.0))).unwrap();
            }),
            Box::new(|t| {
                t.set(list, Property::CanvasPosition, PropertyValue::Vec2(Vec2::new(0.0, 900.0))).unwrap()
            }),
            Box::new(|t| {
                t.set(list, Property::CanvasPosition, PropertyValue::Vec2(Vec2::new(0.0, 0.0))).unwrap()
            }),
            Box::new(|t| t.set(rows[2], Property::Visible, PropertyValue::Bool(false)).unwrap()),
            Box::new(|t| t.set_extra(layout, "SortOrder", Some(PropertyValue::Number(0.0))).unwrap()),
            Box::new(|t| t.set_name(rows[0], "Zzz").unwrap()),
            Box::new(|t| t.set_name(rows[7], "A first").unwrap()),
            Box::new(|t| {
                let pad = t.find_first_child_of_class(rows[1], ClassKind::UIPadding).unwrap().unwrap();
                t.set(pad, Property::PaddingLeft, PropertyValue::UDim(UDim::new(0.0, 40.0))).unwrap();
            }),
            Box::new(|t| {
                let s = t.create(ClassKind::UIScale, "Scale").unwrap();
                t.set(s, Property::Scale, PropertyValue::Number(1.5)).unwrap();
                t.set_parent(s, Some(rows[3])).unwrap();
            }),
            Box::new(|t| t.set_parent(rows[4], None).unwrap()),
            Box::new(|t| t.set_parent(rows[4], Some(list)).unwrap()),
            Box::new(|t| t.destroy(rows[6]).unwrap()),
            Box::new(|t| {
                let b = t.find_first_child_of_class(rows[8], ClassKind::Frame).unwrap().unwrap();
                let first = t.children(b).unwrap()[1];
                t.set(first, Property::Text, PropertyValue::String("Buy it now".into())).unwrap();
            }),
            Box::new(|t| t.set_extra(rows[1], "Rotation", Some(PropertyValue::Number(20.0))).unwrap()),
            Box::new(|t| {
                t.set(rows[9], Property::BackgroundColor, PropertyValue::Color3(Color3::new(1.0, 0.0, 0.0)))
                    .unwrap();
            }),
            Box::new(|t| {
                let group = t.create(ClassKind::Frame, "Group").unwrap();
                let stands_in = Some(PropertyValue::String("CanvasGroup".into()));
                t.set_extra(group, playlibre_script::names::STAND_IN, stands_in).unwrap();
                t.set(group, Property::GuiSize, u2(1.0, 0.0, 0.0, 200.0)).unwrap();
                t.set_extra(group, "GroupTransparency", Some(PropertyValue::Number(0.5))).unwrap();
                t.set_extra(group, "GroupColor3", Some(PropertyValue::Color3(Color3::new(0.0, 1.0, 0.5))))
                    .unwrap();
                t.set_parent(group, Some(list)).unwrap();
                t.set_parent(rows[0], Some(group)).unwrap();
            }),
            Box::new(|t| {
                let all = t.create(ClassKind::Frame, "All of it").unwrap();
                t.set(all, Property::GuiSize, u2(1.0, 200.0, 1.0, 200.0)).unwrap();
                t.set(all, Property::GuiPosition, u2(0.0, -100.0, 0.0, -100.0)).unwrap();
                let screen = t.find_first_child_of_class(root, ClassKind::ScreenGui).unwrap();
                t.set_parent(all, screen).unwrap();
            }),
        ];
        // Kept rectangles are moved to where their parent is now, so they
        // can be off by a rounding step from ones worked out in place.
        let near = |a: Rect, b: Rect| {
            a == b
                || [a.min.x - b.min.x, a.min.y - b.min.y, a.max.x - b.max.x, a.max.y - b.max.y]
                    .iter()
                    .all(|d| d.abs() < 1e-3)
        };
        let corners = |a: &egui::Mesh, b: &egui::Mesh| {
            a.texture_id == b.texture_id
                && a.indices == b.indices
                && a.vertices.len() == b.vertices.len()
                && a.vertices.iter().zip(&b.vertices).all(|(x, y)| {
                    (x.pos - y.pos).length() < 0.01 && (x.uv - y.uv).length() < 1e-4 && x.color == y.color
                })
        };
        let same = |a: &Seen, b: &Seen| {
            let (x, y) = (&a.boxes, &b.boxes);
            assert_eq!((x.rects.len(), x.inputs.len()), (y.rects.len(), y.inputs.len()));
            assert_eq!((a.hit, &x.under, x.input), (b.hit, &y.under, y.input), "under the pointer");
            assert_eq!((a.covers, x.scroll), (b.covers, y.scroll));
            assert_eq!(x.found.len(), y.found.len());
            assert!(x.rects.iter().zip(&y.rects).all(|(x, y)| x.0 == y.0 && near(x.1, y.1)));
            assert!(x.inputs.iter().zip(&y.inputs).all(|(x, y)| x.0 == y.0 && x.1 == y.1 && near(x.2, y.2)));
            assert!(x.found.iter().zip(&y.found).all(|(x, y)| x.0 == y.0 && near(x.1, y.1)));
            assert_eq!(a.made.len(), b.made.len(), "batches");
            for (i, (x, y)) in a.made.iter().zip(&b.made).enumerate() {
                assert!(near(x.0, y.0), "batch {i} is cut elsewhere");
                assert!(corners(&x.1, &y.1), "batch {i} looks different");
            }
        };
        run(&tree, true, None);
        let (mut buttons, mut covered) = (0, false);
        for (i, step) in steps.iter().enumerate() {
            step(&mut tree);
            let shown = run(&tree, true, None).boxes.inputs;
            let button = shown.iter().filter(|b| b.1.is_button() && b.2.is_positive()).nth(4);
            for at in [None, Some(Pos2::new(600.0, 300.0)), button.map(|b| b.2.center()), None] {
                println!("step {i}, pointer {at:?}");
                // (egui still says where the pointer was in the frame it leaves.)
                run(&tree, false, at);
                let kept: Vec<Seen> = (0..4).map(|_| run(&tree, false, at)).collect();
                let fresh = run(&tree, true, at);
                for kept in &kept {
                    same(kept, &fresh);
                }
                // (Down to the button that is pointed at takes a few frames more.)
                if !fresh.hit.is_some_and(|h| h.1.is_button()) {
                    assert!(kept[3].shapes * 2 < fresh.shapes, "drawn again: {}", kept[3].shapes);
                }
                covered |= fresh.covers;
                buttons += usize::from(fresh.hit.is_some_and(|h| h.1.is_button()));
            }
        }
        assert!(buttons > 0 && covered, "nothing to compare: {buttons} {covered}");
    }

    /// Screens on parts must look the same drawn from kept pieces as drawn
    /// afresh, wherever the camera is and whatever changes on them.
    #[test]
    fn kept_faces_match_fresh_ones() {
        use bevy::prelude::{Quat, Transform, Vec3};
        let mut tree = InstanceTree::new();
        let workspace = tree.workspace();
        let u2 = |a, b, c, d| PropertyValue::UDim2(UDim2::new(a, b, c, d));
        let mut labels = Vec::new();
        for n in 0..3 {
            let part = tree.create(ClassKind::Part, "HumanoidRootPart").unwrap();
            let at = playlibre_instance::Vec3::new(n as f32 * 7.0 - 7.0, 3.0, 0.0);
            tree.set(part, Property::Position, PropertyValue::Vec3(at)).unwrap();
            let size = playlibre_instance::Vec3::new(6.0, 4.0, 1.0);
            tree.set(part, Property::Size, PropertyValue::Vec3(size)).unwrap();
            let turned = playlibre_instance::Vec3::new(10.0 * n as f32, 180.0 + 15.0 * n as f32, 0.0);
            tree.set(part, Property::Orientation, PropertyValue::Vec3(turned)).unwrap();
            tree.set_parent(part, Some(workspace)).unwrap();
            let board = tree.create(ClassKind::SurfaceGui, "Board").unwrap();
            tree.set_parent(board, Some(part)).unwrap();
            for (class, y) in
                [(ClassKind::Frame, 0.0), (ClassKind::TextLabel, 0.1), (ClassKind::TextButton, 0.6)]
            {
                let object = tree.create(class, "Object").unwrap();
                tree.set(object, Property::GuiSize, u2(0.9, 0.0, 0.3, 0.0)).unwrap();
                tree.set(object, Property::GuiPosition, u2(0.05, 0.0, y, 0.0)).unwrap();
                if class != ClassKind::Frame {
                    let words = PropertyValue::String(format!("Board {n}"));
                    tree.set(object, Property::Text, words).unwrap();
                    labels.push(object);
                }
                tree.set_parent(object, Some(board)).unwrap();
            }
        }
        let ctx = egui::Context::default();
        let (cam, _) = eye_view(&tree, &mut None).unwrap();
        let run = |tree: &InstanceTree, eye: &Transform, fresh: bool, pointer: Option<Pos2>| {
            if fresh {
                MEMO.with_borrow_mut(|m| *m = Memo::default());
                crate::gui_pieces::forget();
            }
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1920.0, 1080.0))),
                events: vec![pointer.map_or(egui::Event::PointerGone, egui::Event::PointerMoved)],
                ..Default::default()
            };
            let mut hit = None;
            let out = ctx.run_ui(input, |ui| {
                hit = surfaces(ui, tree, (&cam, &(*eye).into()), None);
                crate::gui_pieces::check_fonts(ui.ctx());
            });
            (hit, crate::gui_pieces::merged(ctx.tessellate(out.shapes, out.pixels_per_point)))
        };
        let mut hits = 0;
        for step in 0..12 {
            let changed = labels[step % labels.len()];
            match step % 4 {
                1 => {
                    let words = PropertyValue::String(format!("Now {step}, and longer"));
                    tree.set(changed, Property::Text, words).unwrap();
                }
                2 => tree.set(changed, Property::Visible, PropertyValue::Bool(false)).unwrap(),
                3 => tree.set(changed, Property::GuiSize, u2(0.5, 0.0, 0.25, 0.0)).unwrap(),
                _ => {}
            }
            let side = step as f32 * 0.4 - 2.0;
            let eye =
                Transform::from_xyz(side * 3.0, 4.0, 14.0 - side.abs()).looking_at(Vec3::Y * 3.0, Vec3::Y);
            for pointer in [None, Some(Pos2::new(960.0, 560.0)), Some(Pos2::new(700.0, 600.0))] {
                for _ in 0..4 {
                    // (As pieces are kept while the camera goes by.)
                    let past = eye.with_rotation(eye.rotation * Quat::from_rotation_y(0.01));
                    run(&tree, &past, false, pointer);
                }
                let kept = run(&tree, &eye, false, pointer);
                run(&tree, &eye, true, pointer);
                let fresh = run(&tree, &eye, true, pointer);
                assert_eq!(kept.0, fresh.0, "under the pointer at step {step}");
                assert_eq!(kept.1.len(), fresh.1.len(), "batches at step {step}");
                assert!(!fresh.1.is_empty(), "nothing in view at step {step}");
                for (a, b) in kept.1.iter().zip(&fresh.1) {
                    assert_eq!(a.0, b.0);
                    assert_eq!(a.1.indices.len(), b.1.indices.len(), "step {step}");
                    // Triangle by triangle: where a mesh ends decides where
                    // the corners `bend_mesh` adds are in the list.
                    let corners = |mesh: &egui::Mesh| -> Vec<_> {
                        mesh.indices.iter().map(|&i| mesh.vertices[i as usize]).collect()
                    };
                    let near = |x: &egui::epaint::Vertex, y: &egui::epaint::Vertex| {
                        (x.pos - y.pos).length() < 0.02 && (x.uv - y.uv).length() < 1e-4 && x.color == y.color
                    };
                    assert!(corners(&a.1).iter().zip(&corners(&b.1)).all(|(x, y)| near(x, y)), "step {step}");
                }
                hits += usize::from(fresh.0.is_some());
            }
        }
        assert!(hits > 0, "nothing was pointed at");
    }
}
