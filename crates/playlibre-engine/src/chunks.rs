use bevy::platform::collections::{HashMap, HashSet};
use playlibre_instance::{
    ClassKind, EnumValue, InstanceId, InstanceTree, ModelStreamingMode, Property, Vec3,
};

pub(crate) const CHUNK: f32 = 64.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Role {
    Plain,
    Part,
    Whole,
    Inside,
}

#[derive(Debug, Default)]
pub(crate) struct Chunks {
    built: bool,
    moved: (u64, usize),
    touched: (u64, usize),
    always: HashSet<InstanceId>,
    roles: HashMap<InstanceId, Role>,
    pub(crate) plain: HashSet<InstanceId>,
    pub(crate) whole: HashSet<InstanceId>,
    cells: HashMap<(i32, i32), Vec<InstanceId>>,
    placed: HashMap<InstanceId, Option<(i32, i32)>>,
    big: HashSet<InstanceId>,
}

fn cell(at: Vec3) -> (i32, i32) {
    let c = |x: f32| (x / CHUNK).floor().clamp(-1.0e9, 1.0e9) as i32;
    (c(at.x), c(at.z))
}

fn mode(tree: &InstanceTree, id: InstanceId) -> ModelStreamingMode {
    match tree.get_enum(id, Property::ModelStreamingMode) {
        Some(EnumValue::ModelStreamingMode(m)) => m,
        _ => ModelStreamingMode::Default,
    }
}

impl Chunks {
    pub(crate) fn role(&self, id: InstanceId) -> Option<Role> {
        self.roles.get(&id).copied()
    }

    /// The part or model that `id` goes with.
    pub(crate) fn whole_of(&self, tree: &InstanceTree, id: InstanceId) -> Option<InstanceId> {
        std::iter::successors(Some(id), |id| tree.parent(*id).ok().flatten())
            .find(|id| matches!(self.role(*id), Some(Role::Part | Role::Whole)))
    }

    pub(crate) fn per_player(&self, tree: &InstanceTree, id: InstanceId) -> bool {
        self.role(id) == Some(Role::Plain)
            && tree.class(id) == Ok(ClassKind::Model)
            && mode(tree, id) == ModelStreamingMode::PersistentPerPlayer
    }

    pub(crate) fn refresh(&mut self, tree: &InstanceTree, always: &HashSet<InstanceId>) {
        let (moved_epoch, moved) = tree.moved_since(self.moved.1);
        let (touched_epoch, touched) = tree.touched_since(self.touched.1);
        if !self.built || moved_epoch != self.moved.0 || touched_epoch != self.touched.0 {
            self.rebuild(tree, always);
            return;
        }
        let mut look: Vec<InstanceId> = moved.to_vec();
        look.extend(touched.iter().copied().filter(|id| tree.class(*id) == Ok(ClassKind::Model)));
        look.extend(always.symmetric_difference(&self.always).copied());
        self.always.clone_from(always);
        self.moved = (tree.moved_epoch(), tree.moved_len());
        self.touched = (tree.touched_epoch(), tree.touched_len());
        let mut seen = HashSet::new();
        for id in look {
            if seen.insert(id) {
                self.update(tree, id, &mut seen);
            }
        }
    }

    fn rebuild(&mut self, tree: &InstanceTree, always: &HashSet<InstanceId>) {
        *self = Self { built: true, always: always.clone(), ..Self::default() };
        self.moved = (tree.moved_epoch(), tree.moved_len());
        self.touched = (tree.touched_epoch(), tree.touched_len());
        let ws = tree.workspace();
        let mut stack: Vec<(InstanceId, bool)> =
            tree.children(ws).unwrap_or_default().iter().map(|c| (*c, false)).collect();
        while let Some((id, inside)) = stack.pop() {
            let role = if inside { Role::Inside } else { self.own_role(tree, id) };
            self.set(tree, id, None, Some(role));
            let inside = role != Role::Plain;
            stack.extend(tree.children(id).unwrap_or_default().iter().map(|c| (*c, inside)));
        }
    }

    fn own_role(&self, tree: &InstanceTree, id: InstanceId) -> Role {
        let Ok(class) = tree.class(id) else { return Role::Plain };
        if class.is_physical() {
            Role::Part
        } else if class == ClassKind::Terrain
            || self.always.contains(&id)
            || class == ClassKind::Model
                && matches!(mode(tree, id), ModelStreamingMode::Persistent | ModelStreamingMode::Atomic)
        {
            Role::Whole
        } else {
            Role::Plain
        }
    }

    fn role_now(&self, tree: &InstanceTree, id: InstanceId) -> Option<Role> {
        if !tree.exists(id) || tree.is_destroyed(id).unwrap_or(true) {
            return None;
        }
        let ws = tree.workspace();
        let mut path = vec![id];
        let mut at = id;
        loop {
            match tree.parent(at) {
                Ok(Some(p)) if p == ws => break,
                Ok(Some(p)) => {
                    path.push(p);
                    at = p;
                }
                _ => return None,
            }
        }
        let mut role = Role::Plain;
        for &each in path.iter().rev() {
            role = if role == Role::Plain { self.own_role(tree, each) } else { Role::Inside };
        }
        Some(role)
    }

    fn update(&mut self, tree: &InstanceTree, id: InstanceId, seen: &mut HashSet<InstanceId>) {
        let old = self.role(id);
        let new = self.role_now(tree, id);
        if old == new {
            if new == Some(Role::Part) {
                self.place(tree, id);
            }
            return;
        }
        self.set(tree, id, old, new);
        for d in tree.descendants(id).unwrap_or_default() {
            if seen.insert(d) {
                let (old, new) = (self.role(d), self.role_now(tree, d));
                if old != new {
                    self.set(tree, d, old, new);
                }
            }
        }
    }

    fn set(&mut self, tree: &InstanceTree, id: InstanceId, old: Option<Role>, new: Option<Role>) {
        match old {
            Some(Role::Plain) => {
                self.plain.remove(&id);
            }
            Some(Role::Whole) => {
                self.whole.remove(&id);
            }
            Some(Role::Part) => self.unplace(id),
            _ => {}
        }
        match new {
            Some(role) => {
                self.roles.insert(id, role);
            }
            None => {
                self.roles.remove(&id);
            }
        }
        match new {
            Some(Role::Plain) => {
                self.plain.insert(id);
            }
            Some(Role::Whole) => {
                self.whole.insert(id);
            }
            Some(Role::Part) => self.place(tree, id),
            _ => {}
        }
    }

    fn place(&mut self, tree: &InstanceTree, part: InstanceId) {
        let at = tree.get_vec3(part, Property::Position).unwrap_or_default();
        let half = tree.get_vec3(part, Property::Size).unwrap_or_default().length() * 0.5;
        let fits = half <= CHUNK && at.x.is_finite() && at.z.is_finite();
        let to = fits.then(|| cell(at));
        if self.placed.get(&part) == Some(&to) {
            return;
        }
        self.unplace(part);
        self.placed.insert(part, to);
        match to {
            Some(c) => self.cells.entry(c).or_default().push(part),
            None => {
                self.big.insert(part);
            }
        }
    }

    fn unplace(&mut self, part: InstanceId) {
        match self.placed.remove(&part) {
            Some(Some(c)) => {
                if let Some(list) = self.cells.get_mut(&c) {
                    list.retain(|p| *p != part);
                    if list.is_empty() {
                        self.cells.remove(&c);
                    }
                }
            }
            Some(None) => {
                self.big.remove(&part);
            }
            None => {}
        }
    }

    pub(crate) fn near(&self, points: &[Vec3], reach: f32, out: &mut HashSet<InstanceId>) {
        out.extend(self.big.iter().copied());
        let span = reach + CHUNK;
        let across = |p: &Vec3| {
            let (a, b) = (cell(*p - Vec3::new(span, span, span)), cell(*p + Vec3::new(span, span, span)));
            (i64::from(b.0) - i64::from(a.0) + 1) * (i64::from(b.1) - i64::from(a.1) + 1)
        };
        let looks: i64 = points.iter().map(across).sum();
        if !span.is_finite() || looks >= self.cells.len() as i64 {
            out.extend(self.placed.keys().copied());
            return;
        }
        for p in points {
            let (a, b) = (cell(*p - Vec3::new(span, span, span)), cell(*p + Vec3::new(span, span, span)));
            for x in a.0..=b.0 {
                for z in a.1..=b.1 {
                    if let Some(list) = self.cells.get(&(x, z)) {
                        out.extend(list.iter().copied());
                    }
                }
            }
        }
    }
}
