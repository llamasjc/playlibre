//! Where GUI objects are and how big, for `AbsoluteSize` and
//! `AbsolutePosition`: where the screen last drew one, or else worked out
//! from its own size and place and its parents'.

use std::collections::HashMap;

use playlibre_instance::{ClassKind, InstanceId, InstanceTree, Property, PropertyValue, UDim2, Vec2};

use crate::bindings::Host;
use crate::names;

/// The top bar's height: screen GUIs start below it unless they ignore the inset.
const GUI_INSET: f32 = 58.0;
/// The screen's size while the game has no camera.
const NO_CAMERA: Vec2 = Vec2::new(1280.0, 720.0);

#[derive(Default, Clone, Copy)]
struct Worked {
    size: Option<Vec2>,
    place: Option<Vec2>,
    scale: Option<f64>,
}

/// Sizes and places worked out so far, kept until something they could
/// depend on changes: a game that asks for many each frame has each parent
/// worked out once.
#[derive(Default)]
pub(crate) struct Kept {
    worked: HashMap<InstanceId, Worked, foldhash::fast::RandomState>,
    epoch: u64,
    touched: usize,
    structure: Option<u64>,
    camera: bool,
    viewport: Vec2,
}

impl Kept {
    /// Works everything out again when next asked.
    pub(crate) fn forget(&mut self) {
        self.worked.clear();
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Object,
    Billboard,
    Layer,
    Neither,
}

fn kind(tree: &InstanceTree, id: InstanceId) -> Kind {
    let Ok(class) = tree.class(id) else { return Kind::Neither };
    if class == ClassKind::Other {
        let Ok(PropertyValue::String(name)) = tree.get(id, Property::OtherClass) else {
            return Kind::Neither;
        };
        let is = |family| crate::reflection::class_is_a(&name, family);
        return if is("GuiObject") {
            Kind::Object
        } else if is("LayerCollector") {
            Kind::Layer
        } else {
            Kind::Neither
        };
    }
    if class.is_gui_object() {
        Kind::Object
    } else if class == ClassKind::BillboardGui {
        Kind::Billboard
    } else if names::is_a_family(class, "LayerCollector") == Some(true) {
        Kind::Layer
    } else {
        Kind::Neither
    }
}

/// Whether changing this instance can change where a GUI object is.
fn matters(tree: &InstanceTree, id: InstanceId) -> bool {
    tree.class(id).is_ok_and(|c| c == ClassKind::UIScale) || kind(tree, id) != Kind::Neither
}

fn udim2(tree: &InstanceTree, id: InstanceId, property: Property, name: &str) -> Option<UDim2> {
    match tree.get(id, property).ok().or_else(|| tree.get_extra(id, name).ok().flatten()) {
        Some(PropertyValue::UDim2(u)) => Some(u),
        _ => None,
    }
}

/// `u` in `within`, its offsets times `k`.
fn resolve(u: UDim2, within: Vec2, k: f64) -> Vec2 {
    let axis = |scale: f32, offset: f32, span: f32| {
        (f64::from(scale) * f64::from(span) + f64::from(offset) * k) as f32
    };
    Vec2::new(axis(u.x_scale, u.x_offset, within.x), axis(u.y_scale, u.y_offset, within.y))
}

/// Works out sizes and places, with what was worked out before.
struct Layout<'a> {
    tree: &'a InstanceTree,
    drawn: &'a dyn Fn(InstanceId) -> Option<[f32; 4]>,
    kept: &'a mut Kept,
}

impl Layout<'_> {
    fn refresh(&mut self, viewport: Vec2) {
        let kept = &mut *self.kept;
        let (epoch, touched) = self.tree.touched_since(kept.touched);
        let structure = Some(self.tree.game_structure());
        if structure != kept.structure {
            let camera = self.tree.find_first_child_of_class(self.tree.workspace(), ClassKind::Camera);
            kept.camera = matches!(camera, Ok(Some(_)));
        }
        let viewport = if kept.camera { viewport } else { NO_CAMERA };
        let same = epoch == kept.epoch && structure == kept.structure && viewport == kept.viewport;
        if !kept.worked.is_empty() && (!same || touched.iter().any(|id| matters(self.tree, *id))) {
            kept.worked.clear();
        }
        kept.epoch = self.tree.touched_epoch();
        kept.touched = self.tree.touched_len();
        kept.structure = structure;
        kept.viewport = viewport;
    }

    fn parent(&self, id: InstanceId) -> Option<InstanceId> {
        self.tree.parent(id).ok().flatten()
    }

    fn layer_of(&self, id: InstanceId) -> Option<InstanceId> {
        let mut at = Some(id);
        while let Some(id) = at {
            if matches!(kind(self.tree, id), Kind::Layer | Kind::Billboard) {
                break;
            }
            at = self.parent(id);
        }
        at
    }

    /// Where a screen GUI's area starts (measured from below the top bar)
    /// and how big it is.
    fn screen(&self, layer: Option<InstanceId>) -> (Vec2, Vec2) {
        let vp = self.kept.viewport;
        let extras = layer.and_then(|l| self.tree.extras(l).ok());
        let ignores = extras.is_some_and(|e| {
            matches!(e.get("IgnoreGuiInset"), Some(PropertyValue::Bool(true)))
                || match e.get("ScreenInsets") {
                    // None, or DeviceSafeInsets.
                    Some(PropertyValue::Number(n)) => matches!(*n as i64, 0 | 1),
                    Some(PropertyValue::String(s)) => s == "None" || s == "DeviceSafeInsets",
                    _ => false,
                }
        });
        if ignores {
            (Vec2::new(0.0, -GUI_INSET), vp)
        } else {
            (Vec2::ZERO, Vec2::new(vp.x, (vp.y - GUI_INSET).max(0.0)))
        }
    }

    /// Every UI scale in the object and its parents up to its screen GUI,
    /// multiplied (a game can add one to fit a panel on screen beside
    /// another that animates it).
    fn scale(&mut self, id: InstanceId) -> f64 {
        if let Some(k) = self.kept.worked.get(&id).and_then(|w| w.scale) {
            return k;
        }
        let mut k = 1.0;
        for &child in self.tree.children(id).unwrap_or_default() {
            if self.tree.class(child) == Ok(ClassKind::UIScale) {
                k *= self.tree.get_number(child, Property::Scale).unwrap_or(1.0).max(0.0);
            }
        }
        if !matches!(kind(self.tree, id), Kind::Layer | Kind::Billboard)
            && let Some(parent) = self.parent(id)
        {
            k *= self.scale(parent);
        }
        self.kept.worked.entry(id).or_default().scale = Some(k);
        k
    }

    fn board_size(&self, id: InstanceId) -> Vec2 {
        if let Some([_, _, w, h]) = (self.drawn)(id) {
            return Vec2::new(w, h);
        }
        let size = udim2(self.tree, id, Property::GuiSize, "Size").unwrap_or_default();
        Vec2::new(size.x_offset, size.y_offset)
    }

    fn size(&mut self, id: InstanceId) -> Vec2 {
        if let Some(size) = self.kept.worked.get(&id).and_then(|w| w.size) {
            return size;
        }
        let parent = self.parent(id);
        let within = match parent.map(|p| (p, kind(self.tree, p))) {
            Some((p, Kind::Object)) => self.size(p),
            Some((p, Kind::Billboard)) => self.board_size(p),
            _ => self.screen(self.layer_of(id)).1,
        };
        let size = match udim2(self.tree, id, Property::GuiSize, "Size") {
            Some(size) => {
                let k = self.scale(id);
                resolve(size, within, k)
            }
            None => within,
        };
        self.kept.worked.entry(id).or_default().size = Some(size);
        size
    }

    fn place(&mut self, id: InstanceId) -> Vec2 {
        if let Some(place) = self.kept.worked.get(&id).and_then(|w| w.place) {
            return place;
        }
        let parent = self.parent(id);
        let (origin, within) = match parent {
            Some(p) if kind(self.tree, p) == Kind::Object => (self.place(p), self.size(p)),
            _ => self.screen(self.layer_of(id)),
        };
        let at = udim2(self.tree, id, Property::GuiPosition, "Position").unwrap_or_default();
        let anchor = match self.tree.get(id, Property::AnchorPoint) {
            Ok(PropertyValue::Vec2(a)) => a,
            _ => Vec2::ZERO,
        };
        let size = self.size(id);
        let k = parent.map_or(1.0, |p| self.scale(p));
        let offset = resolve(at, within, k);
        let place =
            Vec2::new(origin.x + offset.x - anchor.x * size.x, origin.y + offset.y - anchor.y * size.y);
        self.kept.worked.entry(id).or_default().place = Some(place);
        place
    }
}

/// What a script asks about a GUI object.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Ask {
    /// `AbsoluteSize`: as drawn, if it was.
    Size,
    /// `AbsolutePosition`: as drawn, if it was.
    Place,
    /// The size worked out, drawn or not.
    WorkedSize,
}

fn with<R>(host: &Host, tree: &InstanceTree, ask: impl FnOnce(&mut Layout) -> R) -> Option<R> {
    let world = host.world.borrow();
    let mut kept = host.gui_layout.try_borrow_mut().ok()?;
    let mut layout = Layout { tree, drawn: &|id| world.gui_rects.get(&id).copied(), kept: &mut kept };
    layout.refresh(world.viewport);
    Some(ask(&mut layout))
}

/// The answer for `id`, or None when it is no GUI object or screen GUI, or
/// in parallel code (which may not read where things were drawn).
pub(crate) fn absolute(host: &Host, tree: &InstanceTree, id: InstanceId, ask: Ask) -> Option<Vec2> {
    let kind = kind(tree, id);
    if kind == Kind::Neither || crate::parallel::active() {
        return None;
    }
    if ask != Ask::WorkedSize
        && (kind != Kind::Layer || ask == Ask::Place)
        && let Some([x, y, w, h]) = host.world.borrow().gui_rects.get(&id).copied()
    {
        return Some(if ask == Ask::Place { Vec2::new(x, y) } else { Vec2::new(w, h) });
    }
    with(host, tree, |layout| match (kind, ask) {
        (Kind::Object, Ask::Place) => layout.place(id),
        (Kind::Object, _) => layout.size(id),
        (Kind::Billboard, Ask::Size) => layout.board_size(id),
        (_, Ask::Place) => layout.screen(Some(id)).0,
        _ => layout.screen(Some(id)).1,
    })
}

/// The UI scales around `id`, multiplied.
pub(crate) fn scale(host: &Host, tree: &InstanceTree, id: InstanceId) -> f64 {
    with(host, tree, |layout| layout.scale(id)).unwrap_or(1.0)
}
