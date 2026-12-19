use std::collections::{HashSet, VecDeque};

use playlibre_instance::{Change, ClassKind, InstanceId, InstanceTree, Property, PropertyValue, Vec3};

pub const MOST_BACK: f64 = 0.5;
const KEEP: f64 = 0.6;

#[derive(Debug, Clone, Copy, PartialEq)]
struct Pose {
    model: InstanceId,
    part: InstanceId,
    pos: Vec3,
    turn: Vec3,
}

#[derive(Debug)]
struct Frame {
    at: f64,
    poses: Vec<Pose>,
}

#[derive(Debug, Default)]
pub(crate) struct Rewind {
    frames: VecDeque<Frame>,
}

type Place = (Vec3, Vec3);

#[derive(Debug, Default)]
pub(crate) struct Undo {
    moved: Vec<(InstanceId, Place, Place)>,
}

fn place(tree: &InstanceTree, part: InstanceId) -> Option<Place> {
    tree.get_vec3(part, Property::Position).zip(tree.get_vec3(part, Property::Orientation))
}

fn put(tree: &mut InstanceTree, part: InstanceId, (pos, turn): Place) {
    let _ = tree.set(part, Property::Position, PropertyValue::Vec3(pos));
    let _ = tree.set(part, Property::Orientation, PropertyValue::Vec3(turn));
}

impl Rewind {
    /// When the newest poses were recorded.
    pub(crate) fn newest(&self) -> Option<f64> {
        self.frames.back().map(|f| f.at)
    }

    pub(crate) fn record(&mut self, tree: &InstanceTree, at: f64) {
        let mut poses = Vec::new();
        for humanoid in tree.descendants_of_class(tree.workspace(), ClassKind::Humanoid) {
            let Some(model) = tree.parent(humanoid).ok().flatten() else { continue };
            if tree.class(model) != Ok(ClassKind::Model) {
                continue;
            }
            for part in tree.descendants(model).unwrap_or_default() {
                if !tree.class(part).is_ok_and(|c| c.is_physical()) {
                    continue;
                }
                if let Some((pos, turn)) = place(tree, part) {
                    poses.push(Pose { model, part, pos, turn });
                }
            }
        }
        if self.frames.back().is_some_and(|f| f.at >= at) {
            self.frames.pop_back();
        }
        self.frames.push_back(Frame { at, poses });
        while self.frames.front().is_some_and(|f| at - f.at > KEEP) {
            self.frames.pop_front();
        }
    }

    pub(crate) fn clear(&mut self) {
        self.frames.clear();
    }

    fn around(&self, moment: f64) -> Option<(&Frame, &Frame, f32)> {
        let newest = self.frames.back()?;
        if moment >= newest.at {
            return None;
        }
        let after = self.frames.iter().position(|f| f.at > moment)?;
        if after == 0 {
            let first = &self.frames[0];
            return Some((first, first, 0.0));
        }
        let (a, b) = (&self.frames[after - 1], &self.frames[after]);
        let span = b.at - a.at;
        let k = if span > 0.0 { ((moment - a.at) / span) as f32 } else { 1.0 };
        Some((a, b, k.clamp(0.0, 1.0)))
    }

    pub(crate) fn back_to(
        &self,
        tree: &mut InstanceTree,
        moment: f64,
        now: f64,
        skip: Option<InstanceId>,
    ) -> Undo {
        let mut undo = Undo::default();
        if !moment.is_finite() {
            return undo;
        }
        let moment = moment.clamp(now - MOST_BACK, now);
        let Some((a, b, k)) = self.around(moment) else { return undo };
        for pose in &a.poses {
            if Some(pose.model) == skip || !tree.exists(pose.part) {
                continue;
            }
            let then = match b.poses.iter().find(|p| p.part == pose.part) {
                Some(next) => {
                    (pose.pos + (next.pos - pose.pos) * k, if k < 0.5 { pose.turn } else { next.turn })
                }
                None => (pose.pos, pose.turn),
            };
            let Some(was) = place(tree, pose.part) else { continue };
            if was == then {
                continue;
            }
            put(tree, pose.part, then);
            if let Some(set) = place(tree, pose.part) {
                undo.moved.push((pose.part, was, set));
            }
        }
        undo
    }

    pub(crate) fn undo(tree: &mut InstanceTree, undo: Undo, changes: &mut Vec<Change>) {
        if undo.moved.is_empty() {
            return;
        }
        let mut quiet = HashSet::new();
        for (part, was, set) in undo.moved {
            if place(tree, part) == Some(set) {
                put(tree, part, was);
                quiet.insert(part);
            }
        }
        let mut fresh = Vec::new();
        tree.take_changes(&mut fresh);
        fresh.retain(|c| {
            !matches!(c, Change::PropertyChanged { id, property: Property::Position | Property::Orientation }
                if quiet.contains(id))
        });
        changes.extend(fresh);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body(tree: &mut InstanceTree) -> (InstanceId, InstanceId) {
        let ws = tree.workspace();
        let model = tree.create(ClassKind::Model, "Bob").unwrap();
        tree.set_parent(model, Some(ws)).unwrap();
        let humanoid = tree.create(ClassKind::Humanoid, "Humanoid").unwrap();
        tree.set_parent(humanoid, Some(model)).unwrap();
        let root = tree.create(ClassKind::Part, "HumanoidRootPart").unwrap();
        tree.set_parent(root, Some(model)).unwrap();
        (model, root)
    }

    fn at(tree: &mut InstanceTree, part: InstanceId, x: f32) {
        tree.set(part, Property::Position, PropertyValue::Vec3(Vec3::new(x, 3.0, 0.0))).unwrap();
    }

    fn x(tree: &InstanceTree, part: InstanceId) -> f32 {
        tree.get_vec3(part, Property::Position).unwrap().x
    }

    #[test]
    fn bodies_go_back_to_where_they_were_and_return() {
        let mut tree = InstanceTree::new();
        let (_, root) = body(&mut tree);
        let mut rewind = Rewind::default();
        for step in 0..30 {
            at(&mut tree, root, step as f32);
            rewind.record(&tree, step as f64 / 60.0);
        }
        let now = 29.0 / 60.0;
        let mut changes = Vec::new();
        tree.take_changes(&mut changes);
        changes.clear();
        let undo = rewind.back_to(&mut tree, 10.5 / 60.0, now, None);
        assert!((x(&tree, root) - 10.5).abs() < 1e-3);
        Rewind::undo(&mut tree, undo, &mut changes);
        assert_eq!(x(&tree, root), 29.0);
        assert!(changes.is_empty());
    }

    #[test]
    fn the_one_acting_stays_put_and_far_back_is_cut_short() {
        let mut tree = InstanceTree::new();
        let (me, mine) = body(&mut tree);
        let (_, theirs) = body(&mut tree);
        let mut rewind = Rewind::default();
        for step in 0..60 {
            at(&mut tree, mine, step as f32);
            at(&mut tree, theirs, step as f32);
            rewind.record(&tree, step as f64 / 60.0);
        }
        let now = 59.0 / 60.0;
        let undo = rewind.back_to(&mut tree, 0.0, now, Some(me));
        assert_eq!(x(&tree, mine), 59.0);
        assert!((x(&tree, theirs) - (59.0 - MOST_BACK as f32 * 60.0)).abs() < 1e-2);
        let mut changes = Vec::new();
        Rewind::undo(&mut tree, undo, &mut changes);
        assert_eq!(x(&tree, theirs), 59.0);
    }

    #[test]
    fn a_body_a_script_moved_meanwhile_is_left_there() {
        let mut tree = InstanceTree::new();
        let (_, root) = body(&mut tree);
        let mut rewind = Rewind::default();
        for step in 0..10 {
            at(&mut tree, root, step as f32);
            rewind.record(&tree, step as f64 / 60.0);
        }
        let undo = rewind.back_to(&mut tree, 2.0 / 60.0, 9.0 / 60.0, None);
        at(&mut tree, root, 100.0);
        let mut changes = Vec::new();
        Rewind::undo(&mut tree, undo, &mut changes);
        assert_eq!(x(&tree, root), 100.0);
    }

    #[test]
    fn now_or_ahead_moves_nothing() {
        let mut tree = InstanceTree::new();
        let (_, root) = body(&mut tree);
        let mut rewind = Rewind::default();
        at(&mut tree, root, 1.0);
        rewind.record(&tree, 1.0);
        let undo = rewind.back_to(&mut tree, 2.0, 1.0, None);
        assert!(undo.moved.is_empty());
        assert_eq!(x(&tree, root), 1.0);
    }
}
