//! Humanoids other than the player's character: any model in the workspace
//! with a `Humanoid` and an unanchored `HumanoidRootPart` walks where
//! scripts send it with `MoveTo`, jumps when its `Jump` is set, and carries
//! the rest of its parts along with its root.

// A fast fixed hash: these maps are read thousands of times a step.
use bevy::platform::collections::{HashMap, HashSet};
use bevy::tasks::{ComputeTaskPool, ParallelSliceMut};

use playlibre_instance::{ClassKind, InstanceId, InstanceTree, Property, PropertyValue, Rotation, Vec3};
use playlibre_script::{MoveRequest, names};

use crate::character::{Body, CharacterInput, Limbs, drive};
use crate::physics::Physics;

/// How long a walk may take before it gives up, in seconds.
pub const MOVE_TIMEOUT: f32 = 8.0;
/// How close (across the ground) counts as there.
const ARRIVED: f32 = 1.0;

#[derive(Debug, Clone, Copy)]
struct Walk {
    target: Vec3,
    elapsed: f32,
}

/// A walking model as it was before physics moved it.
#[derive(Debug, Clone, Copy)]
pub struct Pose {
    humanoid: InstanceId,
    model: InstanceId,
    root: InstanceId,
    pos: Vec3,
    yaw: f32,
    dir: Vec3,
}

#[derive(Debug, Default)]
struct Walker {
    stride: f32,
    body: Body,
    made: Option<Made>,
    anim: Option<Option<playlibre_instance::animation::Pose>>,
}

#[derive(Debug)]
struct Made {
    state: (u64, u64),
    model: InstanceId,
    rig: Option<(InstanceId, Limbs)>,
    others: Vec<InstanceId>,
}

impl Made {
    fn state(tree: &InstanceTree, model: InstanceId) -> (u64, u64) {
        let children = tree.children(model).unwrap_or(&[]);
        let newest = children.iter().filter_map(|c| tree.still_revision(*c).ok()).max();
        (tree.watch_descendants(model), newest.unwrap_or(0))
    }

    fn find(tree: &InstanceTree, model: InstanceId, root: InstanceId, state: (u64, u64)) -> Self {
        let rig = crate::character::find_rig(tree, model);
        let mut others = Vec::new();
        let _ = tree.visit_descendants(model, |part| {
            let posed = part == root
                || rig.is_some_and(|(head, limbs)| {
                    part == head
                        || limbs.parts().contains(&part)
                        || crate::character::sits_on_head(tree, part)
                });
            if tree.class(part).is_ok_and(|c| c.is_a(ClassKind::Part))
                && !posed
                && !in_tool(tree, part, model)
            {
                others.push(part);
            }
        });
        Self { state, model, rig, others }
    }
}

struct Move<'a> {
    pose: &'a Pose,
    new_pos: Vec3,
    new_yaw: f32,
    yaw: (Option<Vec3>, f32),
    rig: Option<(InstanceId, Limbs, crate::character::Pose)>,
    body: Body,
}

const SHARED_RIGS: usize = 16;
const BODY_EVERY: u64 = 3;

fn plan_rigs(tree: &InstanceTree, mut moves: &mut [Move]) -> Vec<Option<crate::character::Plan>> {
    let plan = |m: &mut Move| {
        let (head, limbs, pose) = m.rig.as_ref()?;
        crate::character::plan_body(tree, &mut m.body, m.pose.root, m.yaw.1, *head, limbs, *pose)
    };
    match ComputeTaskPool::try_get() {
        Some(pool) if moves.len() >= SHARED_RIGS && pool.thread_num() > 1 => {
            let size = moves.len().div_ceil(pool.thread_num() * 4).max(2);
            moves
                .par_chunk_map_mut(pool, size, |_, part| part.iter_mut().map(plan).collect::<Vec<_>>())
                .into_iter()
                .flatten()
                .collect()
        }
        _ => moves.iter_mut().map(plan).collect(),
    }
}

/// Where every humanoid is walking to, and which have died.
#[derive(Debug, Default)]
pub struct Npcs {
    walks: HashMap<InstanceId, Walk>,
    /// The way scripts keep humanoids going (`Move`).
    ways: HashMap<InstanceId, Vec3>,
    dead: HashSet<InstanceId>,
    bodies: HashMap<InstanceId, Walker>,
    pub(crate) eye: Option<crate::thin::Eye>,
    frame: u64,
}

/// How the animations playing on a humanoid turn its limbs, if any play.
pub type AnimationPose<'a> = dyn Fn(InstanceId, playlibre_instance::animation::Pose) -> Option<playlibre_instance::animation::Pose>
    + 'a;

/// The direction across the ground from `from` to `to`, and how far.
fn toward(from: Vec3, to: Vec3) -> (Vec3, f32) {
    let flat = Vec3::new(to.x - from.x, 0.0, to.z - from.z);
    (flat.normalize_or_zero(), flat.length())
}

impl Npcs {
    /// Starts (or with `None`, stops) a walk. Returns the humanoid if a walk
    /// it was already on was cut short, so its finish event can fire.
    pub fn request(&mut self, humanoid: InstanceId, target: Option<Vec3>) -> Option<InstanceId> {
        self.ways.remove(&humanoid);
        let replaced = match target {
            Some(target) => self.walks.insert(humanoid, Walk { target, elapsed: 0.0 }),
            None => self.walks.remove(&humanoid),
        };
        replaced.map(|_| humanoid)
    }

    /// What a script asked `humanoid` to do. Returns it if that cut a walk
    /// short.
    pub fn ask(&mut self, humanoid: InstanceId, asked: MoveRequest) -> Option<InstanceId> {
        match asked {
            MoveRequest::To(at) => self.request(humanoid, Some(at)),
            MoveRequest::Along(way) => {
                let cut = self.request(humanoid, None);
                self.ways.insert(humanoid, way);
                cut
            }
        }
    }

    /// Points a player's `input` where scripts have its character go. The
    /// controls take over from a `Move` in the next step, if they are `on`,
    /// and from a `MoveTo` when they steer. `asked`: scripts called `Move`
    /// in this step. Returns the humanoid if that cut a walk short.
    pub fn steer(
        &mut self,
        humanoid: InstanceId,
        pos: Option<Vec3>,
        input: &mut CharacterInput,
        (asked, on): (bool, bool),
    ) -> Option<InstanceId> {
        let steering = input.move_dir.x != 0.0 || input.move_dir.z != 0.0;
        if asked && let Some(&way) = self.ways.get(&humanoid) {
            input.move_dir = way;
            if on {
                self.ways.remove(&humanoid);
            }
            return None;
        }
        if steering {
            return self.request(humanoid, None);
        }
        if let Some(pos) = pos {
            input.move_dir = self.input_for(humanoid, pos).move_dir;
        }
        None
    }

    /// Moves the end of each walk started with `MoveTo(point, part)` to
    /// where that point on the part is now, so the walk follows the part.
    pub fn follow_parts(&mut self, tree: &InstanceTree) {
        use names::character::{WALK_OFFSET, WALK_TO_PART};
        for (&humanoid, walk) in self.walks.iter_mut() {
            let Ok(Some(PropertyValue::Ref(Some(part)))) = tree.get_extra(humanoid, WALK_TO_PART) else {
                continue;
            };
            let Ok(Some(PropertyValue::Vec3(local))) = tree.get_extra(humanoid, WALK_OFFSET) else {
                continue;
            };
            if tree.is_destroyed(part).unwrap_or(true) {
                continue;
            }
            let Some(pos) = tree.get_vec3(part, Property::Position) else { continue };
            let turn = tree.turn(part);
            walk.target = pos + turn.apply(local);
        }
    }

    /// Whether `humanoid` is walking somewhere.
    pub fn is_walking(&self, humanoid: InstanceId) -> bool {
        self.walks.contains_key(&humanoid)
    }

    /// Input that walks `humanoid` (whose root is at `pos`) toward its target.
    pub fn input_for(&self, humanoid: InstanceId, pos: Vec3) -> CharacterInput {
        if let Some(&move_dir) = self.ways.get(&humanoid) {
            return CharacterInput { move_dir, ..Default::default() };
        }
        match self.walks.get(&humanoid) {
            Some(walk) => {
                CharacterInput { move_dir: toward(pos, walk.target).0, jump: false, ..Default::default() }
            }
            None => CharacterInput::default(),
        }
    }

    /// Sets every model's walk going. `players` are the players' character
    /// models, which the session drives itself. Returns where each one was,
    /// for [`after_physics`](Self::after_physics).
    pub fn before_physics(
        &mut self,
        tree: &mut InstanceTree,
        physics: &mut Physics,
        players: &[InstanceId],
        dt: f32,
    ) -> Vec<Pose> {
        let mut poses = Vec::new();
        for humanoid in tree.descendants_of_class(tree.workspace(), ClassKind::Humanoid) {
            let Some(model) = tree.parent(humanoid).ok().flatten() else { continue };
            if players.contains(&model) || tree.class(model) != Ok(ClassKind::Model) {
                continue;
            }
            let Some(root) = tree.find_first_child(model, names::character::ROOT_PART).ok().flatten() else {
                continue;
            };
            if !tree.class(root).is_ok_and(|c| c.is_physical())
                || tree.get_bool(root, Property::Anchored) != Some(false)
            {
                continue;
            }
            let Some(pos) = tree.get_vec3(root, Property::Position) else { continue };
            let yaw = tree.get_vec3(root, Property::Orientation).unwrap_or_default().y;
            let alive = tree.get_number(humanoid, Property::Health).is_some_and(|h| h > 0.0);
            let mut input = if alive { self.input_for(humanoid, pos) } else { CharacterInput::default() };
            if alive && tree.get_bool(humanoid, Property::Jump) == Some(true) {
                input.jump = true;
                let _ = tree.set(humanoid, Property::Jump, PropertyValue::Bool(false));
            }
            drive(tree, physics, root, humanoid, input, dt);
            poses.push(Pose { humanoid, model, root, pos, yaw, dir: input.move_dir });
        }
        poses
    }

    /// Carries each model's other parts along with its root, turns it to
    /// face where it walks, and ends walks that arrived or took too long.
    /// Returns the walks that ended (with whether they arrived) and the
    /// humanoids that just died.
    pub fn after_physics(
        &mut self,
        tree: &mut InstanceTree,
        poses: &[Pose],
        dt: f32,
        anim: &AnimationPose<'_>,
    ) -> (Vec<(InstanceId, bool)>, Vec<InstanceId>) {
        let mut moves = Vec::with_capacity(poses.len());
        self.frame = self.frame.wrapping_add(1);
        for pose in poses {
            let Some(new_pos) = tree.get_vec3(pose.root, Property::Position) else { continue };
            let every = self.eye.map_or(1, |e| e.every(new_pos, 3.0));
            let due = crate::thin::due(self.frame, pose.humanoid.to_bits(), every);
            let new_yaw = if (pose.dir.x != 0.0 || pose.dir.z != 0.0)
                && crate::character::auto_rotates(tree, pose.humanoid)
            {
                crate::character::turn_toward(pose.yaw, crate::character::yaw_of(pose.dir), dt)
            } else {
                pose.yaw
            };
            let yaw = if new_yaw != pose.yaw {
                let o = tree.get_vec3(pose.root, Property::Orientation).unwrap_or_default();
                (Some(Vec3::new(o.x, new_yaw, o.z)), new_yaw)
            } else {
                (None, tree.get_vec3(pose.root, Property::Orientation).unwrap_or_default().y)
            };
            // A model with a body walks properly: limbs swing as it goes.
            let walker = self.bodies.entry(pose.humanoid).or_default();
            let state = Made::state(tree, pose.model);
            let made = match &mut walker.made {
                Some(made) if made.state == state && made.model == pose.model => made,
                made => made.insert(Made::find(tree, pose.model, pose.root, state)),
            };
            let rig = made.rig.map(|(head, limbs)| {
                let moved = Vec3::new(new_pos.x - pose.pos.x, 0.0, new_pos.z - pose.pos.z).length();
                walker.stride = crate::character::stride_after(walker.stride, moved, dt);
                let swing = crate::character::swing_for(walker.stride);
                let walk = crate::character::walk_pose(swing, false);
                let posed = match walker.anim {
                    Some(posed) if !due => posed,
                    _ => *walker.anim.insert(anim(pose.humanoid, walk)),
                };
                let body = crate::character::Pose { swing, anim: posed, ..Default::default() };
                (head, limbs, body)
            });
            let rig = rig.filter(|_| due || every < BODY_EVERY || !walker.body.posed(pose.root));
            let body = std::mem::take(&mut walker.body);
            moves.push(Move { pose, new_pos, new_yaw, yaw, rig, body });
        }
        let plans = plan_rigs(tree, &mut moves);
        for (m, plan) in moves.into_iter().zip(plans) {
            let (pose, new_pos, new_yaw) = (m.pose, m.new_pos, m.new_yaw);
            let turn = Rotation::about_y((new_yaw - pose.yaw).to_radians());
            if let Some(o) = m.yaw.0 {
                let _ = tree.set(pose.root, Property::Orientation, PropertyValue::Vec3(o));
            }
            let Some(walker) = self.bodies.get_mut(&pose.humanoid) else { continue };
            walker.body = m.body;
            if let (Some(plan), Some((_, limbs, _))) = (plan, m.rig) {
                crate::character::apply_body(tree, &mut walker.body, pose.root, &limbs, plan);
            }
            let Some(made) = &walker.made else { continue };
            let still = new_pos == pose.pos && new_yaw == pose.yaw;
            for &part in &made.others {
                let Some(p) = tree.get_vec3(part, Property::Position) else { continue };
                let _ = tree.set(part, Property::Anchored, PropertyValue::Bool(true));
                let _ = tree.set(part, Property::CanCollide, PropertyValue::Bool(false));
                if still {
                    continue;
                }
                let moved = new_pos + turn.apply(p - pose.pos);
                let _ = tree.set(part, Property::Position, PropertyValue::Vec3(moved));
                if new_yaw != pose.yaw {
                    let o = tree.get_vec3(part, Property::Orientation).unwrap_or_default();
                    let turned = Vec3::new(o.x, o.y + new_yaw - pose.yaw, o.z);
                    let _ = tree.set(part, Property::Orientation, PropertyValue::Vec3(turned));
                }
            }
        }
        let roots: HashMap<InstanceId, InstanceId> = poses.iter().map(|p| (p.humanoid, p.root)).collect();
        if self.bodies.len() > roots.len() {
            self.bodies.retain(|h, _| roots.contains_key(h));
        }

        let mut finished = Vec::new();
        let mut died = Vec::new();
        for pose in poses {
            let dead = tree.get_number(pose.humanoid, Property::Health).is_none_or(|h| h <= 0.0);
            if dead && self.dead.insert(pose.humanoid) {
                died.push(pose.humanoid);
                if self.walks.remove(&pose.humanoid).is_some() {
                    finished.push((pose.humanoid, false));
                }
            }
        }
        finished.extend(self.finish_walks(tree, dt, |h| roots.get(&h).copied()));
        (finished, died)
    }

    pub fn dead_len(&self) -> usize {
        self.dead.len()
    }

    pub fn forget(&mut self, humanoid: InstanceId) {
        self.dead.remove(&humanoid);
    }

    /// Ends the walks of humanoids (whose roots `root_of` finds) that got
    /// there or ran out of time. Walks whose humanoid is gone end too.
    pub fn finish_walks(
        &mut self,
        tree: &InstanceTree,
        dt: f32,
        root_of: impl Fn(InstanceId) -> Option<InstanceId>,
    ) -> Vec<(InstanceId, bool)> {
        let mut done = Vec::new();
        for (&humanoid, walk) in self.walks.iter_mut() {
            let Some(root) = root_of(humanoid) else { continue };
            let Some(pos) = tree.get_vec3(root, Property::Position) else { continue };
            walk.elapsed += dt;
            if toward(pos, walk.target).1 <= ARRIVED {
                done.push((humanoid, true));
            } else if walk.elapsed >= MOVE_TIMEOUT {
                done.push((humanoid, false));
            }
        }
        for (humanoid, _) in &done {
            self.walks.remove(humanoid);
        }
        // Humanoids that were destroyed never finish.
        self.walks.retain(|h, _| tree.exists(*h) && !tree.is_destroyed(*h).unwrap_or(true));
        self.ways.retain(|h, _| tree.exists(*h) && !tree.is_destroyed(*h).unwrap_or(true));
        done
    }
}

fn in_tool(tree: &InstanceTree, part: InstanceId, model: InstanceId) -> bool {
    let mut current = tree.parent(part).ok().flatten();
    while let Some(id) = current {
        if id == model {
            return false;
        }
        if tree.class(id) == Ok(ClassKind::Tool) {
            return true;
        }
        current = tree.parent(id).ok().flatten();
    }
    false
}
