//! Welds: a `WeldConstraint` in the workspace holds its `Part0` and `Part1`
//! together. Parts joined by welds (directly or through other parts) make
//! an assembly that moves as one: one part, the root, is simulated, and the
//! others are carried along at the same offset from it.
//!
//! The root is the assembly's `HumanoidRootPart` if it has one, else an
//! anchored part, else the biggest. Carried parts stand still during the
//! physics step (things bump into them) and are placed afterwards. A script
//! that moves a carried part on its own changes where it sits on the root.

// A fast fixed hash: these maps are read thousands of times a step.
use bevy::platform::collections::{HashMap, HashSet};

use playlibre_instance::{
    CFrame, ClassKind, InstanceId, InstanceTree, Property, PropertyValue, Rotation, Vec3,
};

use std::rc::Rc;

use crate::physics::Physics;

/// Where a carried part sits on its root, and where it was last put.
#[derive(Debug, Clone, Copy)]
struct Carry {
    root: InstanceId,
    offset: CFrame,
    /// How it is turned on its root (`offset`'s rotation).
    turn: bevy::math::Quat,
    placed: (Vec3, Vec3),
    /// Where the root was when it was placed.
    root_at: Option<(Vec3, Vec3)>,
    /// How the host last said it sits on its root, on a joined computer.
    told: Option<CFrame>,
}

impl Carry {
    /// A part now at `now` on a root at `root_pose`.
    fn new(root: InstanceId, root_pose: (Vec3, Vec3), now: (Vec3, Vec3)) -> Self {
        let offset = cframe(root_pose).inverse() * cframe(now);
        let turn = crate::physics::orientation_quat(offset.rot.to_orientation());
        Carry { root, offset, turn, placed: now, root_at: None, told: None }
    }

    /// Puts `part` at its place on its root, which is at `root`.
    fn put(&mut self, tree: &mut InstanceTree, part: InstanceId, root: (Vec3, Vec3)) {
        if self.root_at != Some(root) {
            let cf = cframe(root) * self.offset;
            self.placed = (cf.pos, cf.rot.to_orientation());
            self.root_at = Some(root);
        }
        if pose(tree, part) != Some(self.placed) {
            let _ = tree.set_pose(part, self.placed.0, self.placed.1);
        }
    }

    /// Takes the host's word on where it sits, when that is new.
    fn hear(&mut self, said: CFrame) {
        let differs = |old: &CFrame| {
            let by = old.inverse() * said;
            let turned = by.rot.to_orientation();
            by.pos.length() > 0.05 || turned.x.abs().max(turned.y.abs()).max(turned.z.abs()) > 2.0
        };
        if self.told.as_ref().is_some_and(|old| !differs(old)) {
            return;
        }
        self.told = Some(said);
        if differs(&self.offset) {
            self.offset = said;
            self.turn = crate::physics::orientation_quat(said.rot.to_orientation());
            self.root_at = None;
        }
    }
}

/// The engine's view of every weld.
#[derive(Debug, Default)]
pub struct Welds {
    carried: HashMap<InstanceId, Carry>,
    joints: Option<Joints>,
    /// The joints inside one model: our own character's, on a joined computer.
    inside: Option<(InstanceId, Joints)>,
    /// The assemblies [`carry_within`](Self::carry_within) last saw.
    within: Option<Rc<[Vec<InstanceId>]>>,
    known: Option<Known>,
    roots_changed: bool,
    /// Parts outside our own character's model that it carries, on a joined computer.
    pub(crate) along: Vec<InstanceId>,
    /// Roots the host gave a joined computer to move, with what they carry.
    given: HashSet<InstanceId>,
}

/// A part's place as the host said it, and the step it was there.
pub(crate) type Heard = (u64, (Vec3, Vec3));

/// The assemblies `carried` was worked out from, kept while they hold.
#[derive(Debug)]
struct Known {
    groups: Rc<[Vec<InstanceId>]>,
    group_of: HashMap<InstanceId, usize>,
    roots: Vec<InstanceId>,
    /// Those with a part that changed since they were last put in place.
    changed: Vec<usize>,
    touched: (u64, usize),
}

impl Known {
    /// Adds the assemblies with a part that changed since the last look.
    /// False if the tree no longer knows.
    fn look(&mut self, tree: &InstanceTree) -> bool {
        let (epoch, touched) = tree.touched_since(self.touched.1);
        if epoch != self.touched.0 {
            return false;
        }
        self.changed.extend(touched.iter().filter_map(|id| self.group_of.get(id)));
        self.changed.sort_unstable();
        self.changed.dedup();
        self.touched.1 = tree.touched_len();
        true
    }
}

fn group_map(groups: &[Vec<InstanceId>]) -> HashMap<InstanceId, usize> {
    groups.iter().enumerate().flat_map(|(i, parts)| parts.iter().map(move |p| (*p, i))).collect()
}

fn pose(tree: &InstanceTree, part: InstanceId) -> Option<(Vec3, Vec3)> {
    Some((
        tree.get_vec3(part, Property::Position)?,
        tree.get_vec3(part, Property::Orientation).unwrap_or_default(),
    ))
}

fn cframe(pose: (Vec3, Vec3)) -> CFrame {
    CFrame::new(pose.0, Rotation::from_orientation(pose.1))
}

/// The classes that join two parts into one assembly.
pub const JOINT_CLASSES: &[ClassKind] = &[ClassKind::WeldConstraint, ClassKind::Weld, ClassKind::Motor6D];

/// A joint's C0 or C1 (`second`) as a CFrame.
pub fn joint_offset(tree: &InstanceTree, joint: InstanceId, second: bool) -> CFrame {
    let (p, o) = if second {
        (Property::C1Position, Property::C1Orientation)
    } else {
        (Property::C0Position, Property::C0Orientation)
    };
    cframe((tree.get_vec3(joint, p).unwrap_or_default(), tree.get_vec3(joint, o).unwrap_or_default()))
}

/// Sets a weld's or motor's C0 so its parts stay where they are now (and
/// C1 to nothing). Does nothing unless both parts are set.
pub fn keep_in_place(tree: &mut InstanceTree, joint: InstanceId) {
    if !tree.class(joint).is_ok_and(|c| c.has_property(Property::C0Position)) {
        return;
    }
    let (Some(a), Some(b)) = (tree.get_ref(joint, Property::Part0), tree.get_ref(joint, Property::Part1))
    else {
        return;
    };
    let (Some(pa), Some(pb)) = (pose(tree, a), pose(tree, b)) else { return };
    let c0 = cframe(pa).inverse() * cframe(pb);
    let _ = tree.set(joint, Property::C0Position, PropertyValue::Vec3(c0.pos));
    let _ = tree.set(joint, Property::C0Orientation, PropertyValue::Vec3(c0.rot.to_orientation()));
    let _ = tree.set(joint, Property::C1Position, PropertyValue::Vec3(Vec3::ZERO));
    let _ = tree.set(joint, Property::C1Orientation, PropertyValue::Vec3(Vec3::ZERO));
}

/// Whether it is on, its parts, its name's kind, and the model whose body it might be in.
type JointKey = (bool, Option<InstanceId>, Option<InstanceId>, u8, Option<InstanceId>);

fn joint_key(tree: &InstanceTree, joint: InstanceId) -> JointKey {
    let name = match tree.name(joint) {
        Ok(n) if n == crate::character::joints::NECK => 2,
        Ok(n) if crate::character::joints::ALL.contains(&n) => 1,
        _ => 0,
    };
    (
        tree.get_bool(joint, Property::Enabled) == Some(true),
        tree.get_ref(joint, Property::Part0),
        tree.get_ref(joint, Property::Part1),
        name,
        tree.parent(joint)
            .ok()
            .flatten()
            .filter(|_| name > 0)
            .and_then(|holder| tree.parent(holder).ok().flatten()),
    )
}

fn in_world(tree: &InstanceTree, id: InstanceId) -> bool {
    !tree.is_destroyed(id).unwrap_or(true) && tree.is_descendant_of(id, tree.workspace()).unwrap_or(false)
}

#[derive(Debug, Default)]
struct Joints {
    turning: Vec<InstanceId>,
    /// Each part's joints with C0 and C1: (joint, other part, this is Part0).
    links: HashMap<InstanceId, Vec<(InstanceId, InstanceId, bool)>>,
    /// Parts a `WeldConstraint` holds together, both ways.
    rigid: HashMap<InstanceId, Vec<InstanceId>>,
    bodies: Vec<InstanceId>,
    groups: Rc<[Vec<InstanceId>]>,
    keys: HashMap<InstanceId, JointKey>,
    /// Every part a joint names, and whether it is in the workspace.
    ends: HashMap<InstanceId, bool>,
    rigs: HashMap<InstanceId, bool>,
    rig_keys: HashMap<InstanceId, u64>,
    structure: u64,
    moved: (u64, usize),
    touched: (u64, usize),
    /// Which group each part and joint in `groups` is in.
    group_of: HashMap<InstanceId, usize>,
    /// What posing each group found, kept until something in it changes.
    posed: Vec<Option<Posed>>,
}

/// A group whose parts are where its joints put them.
#[derive(Debug, Clone)]
struct Posed {
    /// Which of its parts were ours to place, in order.
    ours: Vec<bool>,
    held: Vec<InstanceId>,
}

impl Joints {
    fn find(tree: &InstanceTree, within: InstanceId) -> Self {
        let mut links: HashMap<InstanceId, Vec<(InstanceId, InstanceId, bool)>> = HashMap::new();
        let mut bodies: HashSet<InstanceId> = HashSet::new();
        let mut rigs = HashMap::new();
        let mut keys = HashMap::new();
        for class in [ClassKind::Weld, ClassKind::Motor6D] {
            for joint in tree.descendants_of_class(within, class) {
                keys.insert(joint, joint_key(tree, joint));
                // A character's own joints: the engine poses its body itself.
                if tree.get_bool(joint, Property::Enabled) != Some(true)
                    || crate::character::is_body_joint_with(tree, joint, &mut rigs)
                {
                    continue;
                }
                if tree.name(joint).is_ok_and(|n| n == crate::character::joints::NECK)
                    && let Some(model) =
                        tree.parent(joint).ok().flatten().and_then(|h| tree.parent(h).ok().flatten())
                {
                    bodies.insert(model);
                }
                let (Some(a), Some(b)) =
                    (tree.get_ref(joint, Property::Part0), tree.get_ref(joint, Property::Part1))
                else {
                    continue;
                };
                if a == b {
                    continue;
                }
                links.entry(a).or_default().push((joint, b, true));
                links.entry(b).or_default().push((joint, a, false));
            }
        }
        let mut rigid: HashMap<InstanceId, Vec<InstanceId>> = HashMap::new();
        for joint in tree.descendants_of_class(within, ClassKind::WeldConstraint) {
            keys.insert(joint, joint_key(tree, joint));
            if links.is_empty() || tree.get_bool(joint, Property::Enabled) != Some(true) {
                continue;
            }
            let (Some(a), Some(b)) =
                (tree.get_ref(joint, Property::Part0), tree.get_ref(joint, Property::Part1))
            else {
                continue;
            };
            if a != b {
                rigid.entry(a).or_default().push(b);
                rigid.entry(b).or_default().push(a);
            }
        }
        let groups: Rc<[Vec<InstanceId>]> = assemblies_with(tree, within, &mut rigs).into();
        let mut group_of = HashMap::new();
        for (i, parts) in groups.iter().enumerate() {
            for part in parts {
                group_of.insert(*part, i);
                group_of.extend(links.get(part).into_iter().flatten().map(|(joint, ..)| (*joint, i)));
            }
        }
        let posed = vec![None; groups.len()];
        let ends = keys
            .values()
            .flat_map(|k: &JointKey| [k.1, k.2])
            .flatten()
            .map(|p| (p, in_world(tree, p)))
            .collect();
        let mut bodies: Vec<InstanceId> = bodies.into_iter().collect();
        bodies.sort();
        Self {
            turning: tree.descendants_of_class(within, ClassKind::Motor6D),
            links,
            rigid,
            bodies,
            groups,
            keys,
            ends,
            rigs,
            rig_keys: HashMap::new(),
            structure: tree.workspace_structure(),
            moved: (tree.moved_epoch(), tree.moved_len()),
            touched: (tree.touched_epoch(), tree.touched_len()),
            group_of,
            posed,
        }
    }

    fn holds(&mut self, tree: &InstanceTree) -> bool {
        if self.structure != tree.workspace_structure() {
            if !self.same_after_moves(tree) {
                return false;
            }
            self.structure = tree.workspace_structure();
        }
        self.moved.1 = tree.moved_len();
        let (epoch, touched) = tree.touched_since(self.touched.1);
        if epoch != self.touched.0 {
            return false;
        }
        for id in touched {
            if let Some(k) = self.keys.get(id) {
                if *k != joint_key(tree, *id) {
                    return false;
                }
                self.turning.push(*id);
            }
            if let Some(group) = self.group_of.get(id) {
                self.posed[*group] = None;
            }
        }
        self.touched.1 = tree.touched_len();
        let keys = &mut self.rig_keys;
        self.rigs.iter().all(|(model, body)| {
            let key = crate::character::body_key(tree, *model);
            if key.is_some() && keys.get(model) == key.as_ref() {
                return true;
            }
            if crate::character::is_body(tree, *model) != *body {
                return false;
            }
            match key.filter(|_| crate::character::body_decided_by_model(tree, *model)) {
                Some(key) => keys.insert(*model, key),
                None => keys.remove(model),
            };
            true
        })
    }

    /// Whether what came, went or was put elsewhere in the workspace leaves
    /// every joint and what it holds as they were.
    fn same_after_moves(&self, tree: &InstanceTree) -> bool {
        let (epoch, moved) = tree.moved_since(self.moved.1);
        if epoch != self.moved.0 {
            return false;
        }
        let same = |id: InstanceId| {
            let key = self.keys.get(&id);
            if key.is_some() || tree.class(id).is_ok_and(|c| JOINT_CLASSES.contains(&c)) {
                return key.copied() == in_world(tree, id).then(|| joint_key(tree, id));
            }
            self.ends.get(&id).is_none_or(|was| *was == in_world(tree, id))
        };
        moved.iter().all(|&id| {
            if !same(id) {
                return false;
            }
            let mut all = true;
            if tree.children(id).is_ok_and(|c| !c.is_empty()) {
                let _ = tree.visit_descendants(id, |d| all = all && same(d));
            }
            all
        })
    }

    fn pose(
        &mut self,
        tree: &mut InstanceTree,
        dt: f32,
        ours: &dyn Fn(InstanceId) -> bool,
    ) -> (Vec<InstanceId>, Vec<InstanceId>) {
        let mut held = Vec::new();
        let mut on_heads = Vec::new();
        let mut turning = std::mem::take(&mut self.turning);
        turning.sort_unstable();
        turning.dedup();
        for motor in turning {
            if !ours(motor) {
                self.turning.push(motor);
                continue;
            }
            let now = tree.get_number(motor, Property::CurrentAngle).unwrap_or(0.0);
            let want = tree.get_number(motor, Property::DesiredAngle).unwrap_or(0.0);
            if want == now {
                continue;
            }
            let step =
                tree.get_number(motor, Property::MaxVelocity).unwrap_or(0.0).abs() * f64::from(dt) * 60.0;
            let next = now + crate::clamp_lenient(want - now, -step, step);
            if next != want {
                self.turning.push(motor);
            }
            if next != now {
                let _ = tree.set(motor, Property::CurrentAngle, PropertyValue::Number(next));
                if let Some(group) = self.group_of.get(&motor) {
                    self.posed[*group] = None;
                }
            }
        }
        if self.links.is_empty() {
            return (held, on_heads);
        }
        let (links, rigid) = (&self.links, &self.rigid);
        for (parts, posed) in self.groups.iter().zip(&mut self.posed) {
            let parts = parts.as_slice();
            // Nothing in it changed since it was last posed.
            if let Some(kept) = posed
                && parts.iter().map(|p| ours(*p)).eq(kept.ours.iter().copied())
            {
                held.extend(&kept.held);
                continue;
            }
            let held_before = held.len();
            // Only our own parts are placed: a joined computer places what its
            // scripts made (a tool welded into a player's hand), never what the
            // host sends, but works out from the host's parts all the same.
            if !parts.iter().any(|p| ours(*p)) {
                continue;
            }
            let root = root_of(tree, parts);
            if !ours(root) {
                held.extend(parts.iter().copied().filter(|p| ours(*p)));
            }
            let mut done: HashSet<InstanceId> = HashSet::from([root]);
            let mut queue = std::collections::VecDeque::from([root]);
            while let Some(at) = queue.pop_front() {
                let Some(here) = pose(tree, at).map(cframe) else { continue };
                for &(joint, other, at_is_part0) in links.get(&at).map(Vec::as_slice).unwrap_or(&[]) {
                    if !done.insert(other) {
                        continue;
                    }
                    let c0 = joint_offset(tree, joint, false);
                    let c1 = joint_offset(tree, joint, true);
                    let angle = if tree.class(joint) == Ok(ClassKind::Motor6D) {
                        tree.get_number(joint, Property::CurrentAngle).unwrap_or(0.0) as f32
                    } else {
                        0.0
                    };
                    let mut turn = CFrame::new(Vec3::ZERO, Rotation::about_z(angle));
                    // A script's (or animation's) Transform sits between C0 and C1.
                    if let (Ok(Some(PropertyValue::Vec3(p))), Ok(Some(PropertyValue::Vec3(o)))) = (
                        tree.get_extra(joint, "TransformPosition"),
                        tree.get_extra(joint, "TransformOrientation"),
                    ) {
                        turn = turn * CFrame::new(p, Rotation::from_orientation(o));
                    }
                    // Part1 = Part0 * C0 * turn * C1⁻¹, and the other way round.
                    let there = if at_is_part0 {
                        here * c0 * turn * c1.inverse()
                    } else {
                        here * c1 * turn.inverse() * c0.inverse()
                    };
                    let placed = (there.pos, there.rot.to_orientation());
                    let was = pose(tree, other);
                    if ours(other) && was != Some(placed) {
                        let _ = tree.set_pose(other, placed.0, placed.1);
                    }
                    queue.push_back(other);
                    // What `other` is weld-constrained to moves the same way.
                    let moved = was.filter(|_| ours(other)).map(|w| there * cframe(w).inverse());
                    let mut stack = vec![other];
                    while let Some(from) = stack.pop() {
                        for &part in rigid.get(&from).map(Vec::as_slice).unwrap_or(&[]) {
                            if !done.insert(part) {
                                continue;
                            }
                            if let (Some(moved), Some(now), true) = (moved, pose(tree, part), ours(part)) {
                                let cf = moved * cframe(now);
                                let to = (cf.pos, cf.rot.to_orientation());
                                if to != now {
                                    let _ = tree.set_pose(part, to.0, to.1);
                                }
                            }
                            stack.push(part);
                            queue.push_back(part);
                        }
                    }
                }
            }
            if ours(root) {
                held.extend(done.into_iter().filter(|p| *p != root && ours(*p)));
            }
            *posed = Some(Posed {
                ours: parts.iter().map(|p| ours(*p)).collect(),
                held: held[held_before..].to_vec(),
            });
        }
        for &model in self.bodies.iter().filter(|m| ours(**m)) {
            on_heads.extend(crate::character::stick_to_head(tree, model));
        }
        (held, on_heads)
    }
}

/// The groups of parts that enabled welds in the workspace join, each with
/// two or more parts.
pub fn assemblies(tree: &InstanceTree) -> Vec<Vec<InstanceId>> {
    assemblies_with(tree, tree.workspace(), &mut HashMap::new())
}

/// [`assemblies`], remembering in `rigs` which models are bodies (see
/// [`crate::character::is_body_joint_with`]).
fn assemblies_with(
    tree: &InstanceTree,
    within: InstanceId,
    rigs: &mut HashMap<InstanceId, bool>,
) -> Vec<Vec<InstanceId>> {
    let ws = tree.workspace();
    let in_world = |p: InstanceId| {
        tree.class(p).is_ok_and(|c| c.is_physical())
            && !tree.is_destroyed(p).unwrap_or(true)
            && tree.is_descendant_of(p, ws).unwrap_or(false)
    };
    // Union-find over the welded parts.
    let mut parent: HashMap<InstanceId, InstanceId> = HashMap::new();
    fn find(parent: &mut HashMap<InstanceId, InstanceId>, x: InstanceId) -> InstanceId {
        let p = *parent.entry(x).or_insert(x);
        if p == x {
            return x;
        }
        let r = find(parent, p);
        parent.insert(x, r);
        r
    }
    let welds = JOINT_CLASSES.iter().flat_map(|&c| tree.descendants_of_class(within, c));
    for weld in welds {
        if tree.get_bool(weld, Property::Enabled) != Some(true)
            || crate::character::is_body_joint_with(tree, weld, rigs)
        {
            continue;
        }
        let (Some(a), Some(b)) = (tree.get_ref(weld, Property::Part0), tree.get_ref(weld, Property::Part1))
        else {
            continue;
        };
        if a == b || !in_world(a) || !in_world(b) {
            continue;
        }
        let (ra, rb) = (find(&mut parent, a), find(&mut parent, b));
        if ra != rb {
            parent.insert(ra, rb);
        }
    }
    let mut groups: HashMap<InstanceId, Vec<InstanceId>> = HashMap::new();
    let mut parts: Vec<InstanceId> = parent.keys().copied().collect();
    parts.sort();
    for p in parts {
        let r = find(&mut parent, p);
        groups.entry(r).or_default().push(p);
    }
    let mut out: Vec<Vec<InstanceId>> = groups.into_values().collect();
    out.sort();
    out
}

/// The part of an assembly that physics moves.
pub fn root_of(tree: &InstanceTree, parts: &[InstanceId]) -> InstanceId {
    playlibre_script::assembly_root(tree, parts)
}

impl Welds {
    pub fn pose_joints(
        &mut self,
        tree: &mut InstanceTree,
        dt: f32,
        ours: &dyn Fn(InstanceId) -> bool,
    ) -> (Vec<InstanceId>, Vec<InstanceId>, Rc<[Vec<InstanceId>]>) {
        let ws = tree.workspace();
        if !self.joints.as_mut().is_some_and(|j| j.holds(tree)) {
            self.joints = Some(Joints::find(tree, ws));
        }
        let joints = self.joints.as_mut().expect("just found");
        let (held, on_heads) = joints.pose(tree, dt, ours);
        (held, on_heads, joints.groups.clone())
    }

    /// Puts the parts of ours that joints inside `model` hold back where
    /// those joints say, after the body in `model` was posed again.
    pub fn pose_joints_within(
        &mut self,
        tree: &mut InstanceTree,
        model: InstanceId,
        ours: &dyn Fn(InstanceId) -> bool,
    ) {
        if !self.inside.as_mut().is_some_and(|(m, j)| *m == model && j.holds(tree)) {
            self.inside = Some((model, Joints::find(tree, model)));
        }
        let (_, joints) = self.inside.as_mut().expect("just found");
        joints.pose(tree, 0.0, ours);
    }

    /// Notes where newly welded parts sit on their roots, before a player's
    /// move takes a root elsewhere.
    pub fn note_new(&mut self, tree: &InstanceTree) {
        if self.joints.as_mut().is_none_or(|j| j.holds(tree)) {
            return;
        }
        let joints = Joints::find(tree, tree.workspace());
        for parts in joints.groups.iter() {
            let root = root_of(tree, parts);
            let Some(root_pose) = pose(tree, root) else { continue };
            for &part in parts {
                if part != root
                    && self.carried.get(&part).is_none_or(|c| c.root != root)
                    && let Some(now) = pose(tree, part)
                {
                    self.carried.insert(part, Carry::new(root, root_pose, now));
                }
            }
        }
        self.joints = Some(joints);
    }

    /// The root of the assembly `part` is in, as of the last [`pose_joints`](Self::pose_joints).
    pub(crate) fn assembly_root(&self, tree: &InstanceTree, part: InstanceId) -> InstanceId {
        let group = self.joints.as_ref().and_then(|j| Some(&j.groups[*j.group_of.get(&part)?]));
        group.map_or(part, |parts| root_of(tree, parts))
    }

    /// Works out the assemblies, notes where each carried part sits on its
    /// root, and tells physics which parts to hold still and which pairs
    /// to let pass through each other.
    pub fn before_physics_with(
        &mut self,
        tree: &InstanceTree,
        physics: &mut Physics,
        groups: &Rc<[Vec<InstanceId>]>,
    ) {
        let kept = self.known.as_mut().is_some_and(|k| Rc::ptr_eq(&k.groups, groups) && k.look(tree));
        let mut known = match self.known.take() {
            Some(known) if kept => known,
            _ => Known {
                groups: groups.clone(),
                group_of: group_map(groups),
                roots: groups.iter().map(|parts| parts[0]).collect(),
                changed: (0..groups.len()).collect(),
                touched: (tree.touched_epoch(), tree.touched_len()),
            },
        };
        let old = if kept { None } else { Some(std::mem::take(&mut self.carried)) };
        let mut regrouped = !kept;
        let mut moved = Vec::new();
        for &i in &known.changed {
            let parts = &groups[i];
            let root = root_of(tree, parts);
            known.roots[i] = root;
            let root_pose = pose(tree, root);
            for &part in parts {
                let was = match &old {
                    Some(old) => old.get(&part).copied(),
                    None => self.carried.get(&part).copied(),
                };
                let carry = root_pose.filter(|_| part != root).and_then(|root_pose| {
                    let now = pose(tree, part)?;
                    // A new carry, a new root, or the part was moved by hand:
                    // it stays where it is now, relative to the root.
                    Some(match was {
                        Some(c) if c.root == root && c.placed == now => c,
                        _ => Carry::new(root, root_pose, now),
                    })
                });
                if was.map(|c| (c.root, c.offset)) != carry.map(|c| (c.root, c.offset)) {
                    match (was, carry) {
                        (Some(w), Some(c)) if w.root == c.root => {
                            moved.push((part, (c.root, (c.offset.pos, c.turn))))
                        }
                        _ => regrouped = true,
                    }
                }
                match carry {
                    Some(carry) => self.carried.insert(part, carry),
                    None => self.carried.remove(&part),
                };
            }
        }
        self.known = Some(known);
        if !regrouped {
            physics.move_welds(moved);
            physics.keep_assemblies();
            return;
        }
        self.roots_changed = true;
        let welded = self.carried.iter().map(|(&part, c)| (part, (c.root, (c.offset.pos, c.turn)))).collect();
        physics.set_welds(welded);
        let together = groups.iter().flat_map(|parts| {
            parts.iter().enumerate().flat_map(|(i, &a)| parts[i + 1..].iter().map(move |&b| (a, b)))
        });
        physics.set_assemblies(self.carried.keys().copied(), together);
    }

    /// Puts every carried part back at its place on its root.
    pub fn after_physics(&mut self, tree: &mut InstanceTree) {
        if let Some(known) = &mut self.known
            && known.look(tree)
        {
            for i in known.changed.drain(..) {
                let Some(root) = pose(tree, known.roots[i]) else { continue };
                for part in &known.groups[i] {
                    if let Some(carry) = self.carried.get_mut(part) {
                        carry.put(tree, *part, root);
                    }
                }
            }
            return;
        }
        self.known = None;
        for (part, carry) in &mut self.carried {
            let Some(root) = pose(tree, carry.root) else { continue };
            carry.put(tree, *part, root);
        }
    }

    /// On a joined computer: puts what is welded to our own character on it.
    pub(crate) fn carry_within(
        &mut self,
        tree: &mut InstanceTree,
        model: InstanceId,
        heard: &dyn Fn(InstanceId) -> Option<Heard>,
    ) {
        let inside = |p: InstanceId| tree.is_descendant_of(p, model).unwrap_or(false);
        let mut carried = HashMap::new();
        let mut along = Vec::new();
        let kept = self.joints.as_mut().is_some_and(|j| j.holds(tree));
        let groups: Vec<Vec<InstanceId>> = match &self.joints {
            Some(joints) if kept => {
                let mut found: Vec<usize> = Vec::new();
                let _ = tree.visit_descendants(model, |id| found.extend(joints.group_of.get(&id)));
                found.sort_unstable();
                found.dedup();
                found.into_iter().map(|i| joints.groups[i].clone()).collect()
            }
            _ => assemblies(tree),
        };
        for parts in &groups {
            let (ours, others): (Vec<_>, Vec<_>) = parts.iter().partition(|p| inside(**p));
            if ours.is_empty() {
                continue;
            }
            let free = !others.iter().any(|p| {
                tree.get_bool(*p, Property::Anchored) == Some(true) || crate::net::in_body(tree, *p)
            });
            let root = if free { root_of(tree, &ours) } else { root_of(tree, parts) };
            if !inside(root) {
                continue;
            }
            let Some(root_pose) = pose(tree, root) else { continue };
            let root_heard = heard(root);
            let others = others.into_iter().filter(|_| free);
            for part in ours.into_iter().filter(|p| *p != root).chain(others.clone()) {
                let Some(now) = pose(tree, part) else { continue };
                let mut carry = match self.carried.get(&part).filter(|c| c.root == root) {
                    Some(c) if c.placed == now => *c,
                    was => Carry { told: was.and_then(|c| c.told), ..Carry::new(root, root_pose, now) },
                };
                if let (Some((step, root)), Some((same, part))) = (root_heard, heard(part))
                    && step == same
                {
                    carry.hear(cframe(root).inverse() * cframe(part));
                }
                carried.insert(part, carry);
            }
            along.extend(others);
        }
        self.along = along;
        let given = &self.given;
        carried.extend(self.carried.drain().filter(|(_, c)| given.contains(&c.root)));
        self.carried = carried;
        self.roots_changed = true;
        self.known = None;
        self.within = self.joints.as_ref().map(|j| j.groups.clone());
        self.after_physics(tree);
    }

    /// Whether assemblies changed since [`carry_within`](Self::carry_within).
    pub fn changed_within(&self) -> bool {
        match (&self.within, &self.joints) {
            (Some(seen), Some(joints)) => !Rc::ptr_eq(seen, &joints.groups),
            _ => true,
        }
    }

    /// On a joined computer: `root` is ours to move from here on, and
    /// carries `parts` where the host says they sit on it.
    pub(crate) fn take_on(&mut self, root: InstanceId, parts: &[(InstanceId, CFrame)]) {
        self.let_go(root);
        self.given.insert(root);
        for (part, offset) in parts {
            let turn = crate::physics::orientation_quat(offset.rot.to_orientation());
            let placed = (Vec3::ZERO, Vec3::ZERO);
            let carry = Carry { root, offset: *offset, turn, placed, root_at: None, told: None };
            self.carried.insert(*part, carry);
        }
        self.known = None;
        self.roots_changed = true;
    }

    /// The host moves `root` again. Returns what it carried.
    pub(crate) fn let_go(&mut self, root: InstanceId) -> Vec<(InstanceId, CFrame)> {
        if !self.given.remove(&root) {
            return Vec::new();
        }
        let parts =
            self.carried.iter().filter(|(_, c)| c.root == root).map(|(p, c)| (*p, c.offset)).collect();
        self.carried.retain(|_, c| c.root != root);
        self.known = None;
        self.roots_changed = true;
        parts
    }

    /// Before physics on a joined computer: takes in where scripts and
    /// joints put the parts our roots carry, and tells physics.
    pub(crate) fn hold_given(&mut self, tree: &InstanceTree, physics: &mut Physics) {
        let mut welded = HashMap::new();
        for (part, carry) in self.carried.iter_mut().filter(|(_, c)| self.given.contains(&c.root)) {
            if let (Some(root), Some(now)) = (pose(tree, carry.root), pose(tree, *part))
                && now != carry.placed
            {
                *carry = Carry::new(carry.root, root, now);
            }
            welded.insert(*part, (carry.root, (carry.offset.pos, carry.turn)));
        }
        physics.set_welds(welded);
    }

    /// Puts what the roots given to us carry back in place.
    pub(crate) fn put_given(&mut self, tree: &mut InstanceTree) {
        for (part, carry) in self.carried.iter_mut().filter(|(_, c)| self.given.contains(&c.root)) {
            let Some(root) = pose(tree, carry.root) else { continue };
            carry.put(tree, *part, root);
        }
    }

    /// Puts what `root` carries back on it now, after something moved it.
    pub(crate) fn put_on(&mut self, tree: &mut InstanceTree, root: InstanceId) {
        let Some(at) = pose(tree, root) else { return };
        let parts: Vec<InstanceId> = self.carried_by(root).collect();
        for part in parts {
            if let Some(carry) = self.carried.get_mut(&part) {
                carry.put(tree, part, at);
            }
        }
    }

    pub(crate) fn offset_of(&self, part: InstanceId) -> Option<CFrame> {
        self.carried.get(&part).map(|c| c.offset)
    }

    /// The root of each carried part, if any changed since last asked.
    pub(crate) fn changed_roots(
        &mut self,
    ) -> Option<std::sync::Arc<std::collections::HashMap<InstanceId, InstanceId>>> {
        std::mem::take(&mut self.roots_changed)
            .then(|| std::sync::Arc::new(self.carried.iter().map(|(&part, c)| (part, c.root)).collect()))
    }

    /// The part physics moves for `part`: its assembly's root, or itself.
    pub fn root_for(&self, part: InstanceId) -> InstanceId {
        self.carried.get(&part).map_or(part, |c| c.root)
    }

    /// Every part `root` carries, not counting itself.
    pub fn carried_by(&self, root: InstanceId) -> impl Iterator<Item = InstanceId> + '_ {
        let group = self.known.as_ref().map(|k| k.group_of.get(&root).map_or(&[][..], |i| &k.groups[*i]));
        let all = self.carried.keys().filter(move |_| group.is_none());
        let parts = group.into_iter().flatten().chain(all).copied();
        parts.filter(move |p| self.carried.get(p).is_some_and(|c| c.root == root))
    }

    /// Every part that is carried, but for those on roots given to us.
    pub fn all_carried(&self) -> impl Iterator<Item = InstanceId> + '_ {
        self.carried.iter().filter(|(_, c)| !self.given.contains(&c.root)).map(|(id, _)| *id)
    }

    pub fn roots(&self) -> HashSet<InstanceId> {
        self.carried.values().map(|c| c.root).collect()
    }

    /// Whether `part` is carried by a weld rather than moving on its own.
    pub fn is_carried(&self, part: InstanceId) -> bool {
        self.carried.contains_key(&part)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_jointed_group_is_posed_again_when_anything_in_it_changes() {
        let mut tree = InstanceTree::new();
        let ws = tree.workspace();
        let mut part = |x: f32| {
            let p = tree.create(ClassKind::Part, "P").unwrap();
            tree.set(p, Property::Anchored, PropertyValue::Bool(true)).unwrap();
            tree.set_pose(p, Vec3::new(x, 0.0, 0.0), Vec3::ZERO).unwrap();
            tree.set_parent(p, Some(ws)).unwrap();
            p
        };
        let (a, b) = (part(0.0), part(9.0));
        let motor = tree.create(ClassKind::Motor6D, "Arm").unwrap();
        tree.set(motor, Property::Part0, PropertyValue::Ref(Some(a))).unwrap();
        tree.set(motor, Property::Part1, PropertyValue::Ref(Some(b))).unwrap();
        tree.set_parent(motor, Some(a)).unwrap();
        let mut welds = Welds::default();
        let mut pose_now = |tree: &mut InstanceTree| {
            let (held, ..) = welds.pose_joints(tree, 1.0 / 60.0, &|_| true);
            (held, tree.pose(b).unwrap())
        };
        let (held, at) = pose_now(&mut tree);
        assert_eq!((held.as_slice(), at.0), (&[b][..], Vec3::ZERO));
        // Nothing changed: the same parts are held where they were.
        for _ in 0..3 {
            assert_eq!(pose_now(&mut tree), (held.clone(), at));
        }
        // The other part, then the held one, moved.
        tree.set_pose(a, Vec3::new(5.0, 0.0, 0.0), Vec3::ZERO).unwrap();
        assert_eq!(pose_now(&mut tree).1.0, Vec3::new(5.0, 0.0, 0.0));
        tree.set_pose(b, Vec3::new(1.0, 1.0, 1.0), Vec3::ZERO).unwrap();
        assert_eq!(pose_now(&mut tree).1.0, Vec3::new(5.0, 0.0, 0.0));
        // The joint turned by a script, then by its own motor.
        let up = PropertyValue::Vec3(Vec3::new(0.0, 2.0, 0.0));
        tree.set_extra(motor, "TransformPosition", Some(up)).unwrap();
        tree.set_extra(motor, "TransformOrientation", Some(PropertyValue::Vec3(Vec3::ZERO))).unwrap();
        assert_eq!(pose_now(&mut tree).1.0, Vec3::new(5.0, 2.0, 0.0));
        pose_now(&mut tree);
        tree.set(motor, Property::MaxVelocity, PropertyValue::Number(0.1)).unwrap();
        tree.set(motor, Property::DesiredAngle, PropertyValue::Number(1.0)).unwrap();
        let turns: Vec<f32> = (0..3).map(|_| pose_now(&mut tree).1.1.z).collect();
        assert!(turns[0] > 1.0 && turns[1] > turns[0] && turns[2] > turns[1], "{turns:?}");
    }

    #[test]
    fn assemblies_kept_between_frames_match_ones_found_afresh() {
        let mut tree = InstanceTree::new();
        let ws = tree.workspace();
        let mut seed = 7u32;
        let mut pick = |n: usize| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed >> 8) as usize % n
        };
        let store = tree.create(ClassKind::Folder, "Store").unwrap();
        let (mut models, mut parts, mut welds) = (Vec::new(), Vec::new(), Vec::new());
        for i in 0..12 {
            let model = tree.create(ClassKind::Model, "M").unwrap();
            for k in 0..4 {
                let p = tree.create(ClassKind::Part, "P").unwrap();
                let at = Vec3::new(i as f32 * 10.0, k as f32 * 2.0, 0.0);
                tree.set(p, Property::Position, PropertyValue::Vec3(at)).unwrap();
                tree.set_parent(p, Some(model)).unwrap();
                parts.push(p);
            }
            tree.set_parent(model, Some(ws)).unwrap();
            models.push(model);
        }
        let mut kept = Welds::default();
        let mut physics = Physics::default();
        for step in 0..2000 {
            match pick(9) {
                0 | 1 => {
                    let class = JOINT_CLASSES[pick(3)];
                    let weld = tree.create(class, "W").unwrap();
                    for end in [Property::Part0, Property::Part1] {
                        let p = parts[pick(parts.len())];
                        let _ = tree.set(weld, end, PropertyValue::Ref(Some(p)));
                    }
                    let holder = if pick(2) == 0 { ws } else { parts[pick(parts.len())] };
                    let _ = tree.set_parent(weld, Some(holder));
                    welds.push(weld);
                }
                2 if !welds.is_empty() => {
                    let weld = welds.swap_remove(pick(welds.len()));
                    let _ = tree.destroy(weld);
                }
                3 if !welds.is_empty() => {
                    let on = PropertyValue::Bool(pick(2) == 0);
                    let _ = tree.set(welds[pick(welds.len())], Property::Enabled, on);
                }
                4 => {
                    let to = if pick(3) == 0 { store } else { ws };
                    let _ = tree.set_parent(models[pick(models.len())], Some(to));
                }
                5 if parts.len() > 24 && pick(4) == 0 => {
                    let p = parts.swap_remove(pick(parts.len()));
                    let _ = tree.destroy(p);
                }
                6 => {
                    let at = Vec3::new(pick(100) as f32, pick(100) as f32, 0.0);
                    let _ = tree.set(parts[pick(parts.len())], Property::Position, PropertyValue::Vec3(at));
                }
                7 => {
                    let fixed = PropertyValue::Bool(pick(2) == 0);
                    let _ = tree.set(parts[pick(parts.len())], Property::Anchored, fixed);
                }
                _ => {
                    let p = tree.create(ClassKind::Part, "Loose").unwrap();
                    tree.set_parent(p, Some(ws)).unwrap();
                }
            }
            let (_, _, groups) = kept.pose_joints(&mut tree, 0.0, &|_| true);
            assert_eq!(groups.to_vec(), assemblies(&tree), "step {step}");
            kept.before_physics_with(&tree, &mut physics, &groups);
            let mut fresh = Welds::default();
            fresh.before_physics_with(&tree, &mut Physics::default(), &assemblies(&tree).into());
            let roots = |w: &Welds| {
                let mut all: Vec<_> = w.carried.iter().map(|(p, c)| (*p, c.root)).collect();
                all.sort();
                all
            };
            assert_eq!(roots(&kept), roots(&fresh), "step {step}");
            for (part, carry) in &kept.carried {
                assert_eq!(physics.welded_to().find(|(p, _)| p == part), Some((*part, carry.root)));
                assert!(physics.is_carried(*part));
            }
            kept.after_physics(&mut tree);
            for (part, carry) in &kept.carried {
                let root = cframe(pose(&tree, carry.root).unwrap());
                let want = (root * carry.offset).pos;
                assert!((pose(&tree, *part).unwrap().0 - want).length() < 1e-3, "step {step}");
            }
        }
        assert!(!welds.is_empty());
    }
}
