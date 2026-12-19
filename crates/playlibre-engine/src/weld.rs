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
use playlibre_script::names;

use crate::physics::Physics;

/// Where a carried part sits on its root, and where it was last put.
#[derive(Debug, Clone, Copy)]
struct Carry {
    root: InstanceId,
    offset: CFrame,
    placed: (Vec3, Vec3),
}

/// The engine's view of every weld.
#[derive(Debug, Default)]
pub struct Welds {
    carried: HashMap<InstanceId, Carry>,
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

/// Turns each motor towards its DesiredAngle and puts the parts that welds
/// and motors hold at the place their C0 and C1 give, working out from
/// each assembly's root (which physics moves) so the root itself stays put.
/// Returns the eyes and hats it then put back on those bodies' heads.
pub fn pose_joints(tree: &mut InstanceTree, dt: f32) -> Vec<InstanceId> {
    pose_joints_of(tree, dt, &|_| true).1
}

/// [`pose_joints`], also giving back the [`assemblies`] it worked out
/// (posing moves parts but never changes which are welded together, so
/// the rest of the step can use them rather than look again).
pub fn pose_joints_and_assemblies(
    tree: &mut InstanceTree,
    dt: f32,
) -> (Vec<InstanceId>, Vec<Vec<InstanceId>>) {
    let ws = tree.workspace();
    let (_, on_heads, groups) = pose_joints_with(tree, dt, &|_| true, ws);
    (on_heads, groups)
}

/// [`pose_joints`] for the parts `ours` says this computer moves. Returns
/// the parts of ours that joints hold (to a part of ours or of someone
/// else's): those go where the joint puts them, not where physics would.
/// Then, as [`pose_joints`] does, the eyes and hats put on heads.
pub fn pose_joints_of(
    tree: &mut InstanceTree,
    dt: f32,
    ours: &dyn Fn(InstanceId) -> bool,
) -> (Vec<InstanceId>, Vec<InstanceId>) {
    let ws = tree.workspace();
    let (held, on_heads, _) = pose_joints_with(tree, dt, ours, ws);
    (held, on_heads)
}

/// Puts the parts of ours that joints inside `model` hold back where those
/// joints say, after the body in `model` was posed again.
pub fn pose_joints_within(tree: &mut InstanceTree, model: InstanceId, ours: &dyn Fn(InstanceId) -> bool) {
    pose_joints_with(tree, 0.0, ours, model);
}

fn pose_joints_with(
    tree: &mut InstanceTree,
    dt: f32,
    ours: &dyn Fn(InstanceId) -> bool,
    within: InstanceId,
) -> (Vec<InstanceId>, Vec<InstanceId>, Vec<Vec<InstanceId>>) {
    let mut held = Vec::new();
    let mut on_heads = Vec::new();
    let motors = tree.descendants_of_class(within, ClassKind::Motor6D);
    for motor in motors.into_iter().filter(|m| ours(*m)) {
        let now = tree.get_number(motor, Property::CurrentAngle).unwrap_or(0.0);
        let want = tree.get_number(motor, Property::DesiredAngle).unwrap_or(0.0);
        let step = tree.get_number(motor, Property::MaxVelocity).unwrap_or(0.0).abs() * f64::from(dt) * 60.0;
        let next = now + crate::clamp_lenient(want - now, -step, step);
        if next != now {
            let _ = tree.set(motor, Property::CurrentAngle, PropertyValue::Number(next));
        }
    }
    // Each part's joints with C0 and C1: (joint, other part, this is Part0).
    let mut links: HashMap<InstanceId, Vec<(InstanceId, InstanceId, bool)>> = HashMap::new();
    let mut bodies: HashSet<InstanceId> = HashSet::new();
    let mut rigs = HashMap::new();
    for class in [ClassKind::Weld, ClassKind::Motor6D] {
        for joint in tree.descendants_of_class(within, class) {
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
    if links.is_empty() {
        return (held, on_heads, assemblies_with(tree, within, &mut rigs));
    }
    // Parts a `WeldConstraint` holds together, both ways: one a weld or
    // motor moves takes the others along, as they sit now (a pickaxe welded
    // into a hand by its handle brings its head with it).
    let mut rigid: HashMap<InstanceId, Vec<InstanceId>> = HashMap::new();
    for joint in tree.descendants_of_class(within, ClassKind::WeldConstraint) {
        if tree.get_bool(joint, Property::Enabled) != Some(true) {
            continue;
        }
        let (Some(a), Some(b)) = (tree.get_ref(joint, Property::Part0), tree.get_ref(joint, Property::Part1))
        else {
            continue;
        };
        if a != b {
            rigid.entry(a).or_default().push(b);
            rigid.entry(b).or_default().push(a);
        }
    }
    let groups = assemblies_with(tree, within, &mut rigs);
    for parts in &groups {
        let parts = parts.as_slice();
        let root = root_of(tree, parts);
        // Only our own parts are placed: a joined computer places what its
        // scripts made (a tool welded into a player's hand), never what the
        // host sends, but works out from the host's parts all the same.
        if !parts.iter().any(|p| ours(*p)) {
            continue;
        }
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
    }
    for model in bodies.into_iter().filter(|m| ours(*m)) {
        on_heads.extend(crate::character::stick_to_head(tree, model));
    }
    (held, on_heads, groups)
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
    let volume = |p: InstanceId| {
        let s = tree.get_vec3(p, Property::Size).unwrap_or_default();
        s.x * s.y * s.z
    };
    let rank = |p: InstanceId| {
        let named_root = tree.name(p) == Ok(names::character::ROOT_PART);
        let anchored = tree.get_bool(p, Property::Anchored) == Some(true);
        (named_root, anchored)
    };
    let mut best = parts[0];
    for &p in &parts[1..] {
        let (rp, rb) = (rank(p), rank(best));
        if rp > rb || (rp == rb && volume(p) > volume(best)) {
            best = p;
        }
    }
    best
}

impl Welds {
    /// Works out the assemblies, notes where each carried part sits on its
    /// root, and tells physics which parts to hold still and which pairs
    /// to let pass through each other.
    pub fn before_physics(&mut self, tree: &InstanceTree, physics: &mut Physics) {
        self.before_physics_with(tree, physics, &assemblies(tree));
    }

    /// [`before_physics`](Self::before_physics) with the assemblies already worked out.
    pub fn before_physics_with(
        &mut self,
        tree: &InstanceTree,
        physics: &mut Physics,
        groups: &[Vec<InstanceId>],
    ) {
        let mut carried = HashMap::new();
        let mut together = Vec::new();
        for parts in groups {
            let root = root_of(tree, parts);
            let Some(root_pose) = pose(tree, root) else { continue };
            for &part in parts {
                if part == root {
                    continue;
                }
                let Some(now) = pose(tree, part) else { continue };
                // A new carry, a new root, or the part was moved by hand:
                // it stays where it is now, relative to the root.
                let carry = match self.carried.get(&part) {
                    Some(c) if c.root == root && c.placed == now => *c,
                    _ => Carry { root, offset: cframe(root_pose).inverse() * cframe(now), placed: now },
                };
                carried.insert(part, carry);
            }
            for (i, &a) in parts.iter().enumerate() {
                for &b in &parts[i + 1..] {
                    together.push((a, b));
                }
            }
        }
        self.carried = carried;
        let welded = self
            .carried
            .iter()
            .map(|(&part, c)| {
                let q = crate::physics::orientation_quat(c.offset.rot.to_orientation());
                (part, (c.root, (c.offset.pos, q)))
            })
            .collect();
        physics.set_welds(welded);
        physics.set_assemblies(self.carried.keys().copied().collect::<HashSet<_>>(), together);
    }

    /// Puts every carried part back at its place on its root.
    pub fn after_physics(&mut self, tree: &mut InstanceTree) {
        for carry in self.carried.values_mut() {
            let Some(root_pose) = pose(tree, carry.root) else { continue };
            let cf = cframe(root_pose) * carry.offset;
            carry.placed = (cf.pos, cf.rot.to_orientation());
        }
        for (&part, carry) in &self.carried {
            if pose(tree, part) == Some(carry.placed) {
                continue;
            }
            let _ = tree.set_pose(part, carry.placed.0, carry.placed.1);
        }
    }

    /// On a joined computer: puts what is welded to our own character on it.
    pub fn carry_within(&mut self, tree: &mut InstanceTree, model: InstanceId) {
        let inside = |p: InstanceId| tree.is_descendant_of(p, model).unwrap_or(false);
        let mut carried = HashMap::new();
        for parts in assemblies(tree) {
            let root = root_of(tree, &parts);
            if !inside(root) {
                continue;
            }
            let Some(root_pose) = pose(tree, root) else { continue };
            for &part in &parts {
                if part == root || !inside(part) {
                    continue;
                }
                let Some(now) = pose(tree, part) else { continue };
                let carry = match self.carried.get(&part) {
                    Some(c) if c.root == root && c.placed == now => *c,
                    _ => Carry { root, offset: cframe(root_pose).inverse() * cframe(now), placed: now },
                };
                carried.insert(part, carry);
            }
        }
        self.carried = carried;
        self.after_physics(tree);
    }

    /// The part physics moves for `part`: its assembly's root, or itself.
    pub fn root_for(&self, part: InstanceId) -> InstanceId {
        self.carried.get(&part).map_or(part, |c| c.root)
    }

    /// Every part `root` carries, not counting itself.
    pub fn carried_by(&self, root: InstanceId) -> impl Iterator<Item = InstanceId> + '_ {
        self.carried.iter().filter(move |(_, c)| c.root == root).map(|(p, _)| *p)
    }

    pub fn roots(&self) -> HashSet<InstanceId> {
        self.carried.values().map(|c| c.root).collect()
    }

    /// Whether `part` is carried by a weld rather than moving on its own.
    pub fn is_carried(&self, part: InstanceId) -> bool {
        self.carried.contains_key(&part)
    }
}
