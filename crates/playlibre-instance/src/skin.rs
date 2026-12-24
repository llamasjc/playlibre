use crate::{CFrame, ClassKind, InstanceId, InstanceTree, Property, PropertyValue, Rotation, Vec3};

pub const BONE: &str = "Bone";
pub const WRAP_LAYER: &str = "WrapLayer";
const CLASS_NAME: &str = "ClassName";
const TRANSFORM_POSITION: &str = crate::tree::TRANSFORM[0];
const TRANSFORM_ORIENTATION: &str = crate::tree::TRANSFORM[1];

pub const LAYER_GAP: f32 = 0.03;

pub fn is_bone(tree: &InstanceTree, id: InstanceId) -> bool {
    match tree.class(id) {
        Ok(ClassKind::Attachment) => {
            matches!(tree.get_extra(id, CLASS_NAME), Ok(Some(PropertyValue::String(c))) if c == BONE)
        }
        Ok(ClassKind::Other) => tree.get_str(id, Property::OtherClass) == Some(BONE),
        _ => false,
    }
}

fn is_kept(tree: &InstanceTree, id: InstanceId, class: &str) -> bool {
    tree.class(id) == Ok(ClassKind::Other) && tree.get_str(id, Property::OtherClass) == Some(class)
}

pub fn bone_cframe(tree: &InstanceTree, id: InstanceId) -> CFrame {
    if tree.class(id) == Ok(ClassKind::Other) {
        return tree
            .get_extra(id, "CFrame")
            .ok()
            .flatten()
            .and_then(|v| crate::rich_cframe(&v))
            .unwrap_or_default();
    }
    CFrame::new(
        tree.get_vec3(id, Property::Position).unwrap_or_default(),
        Rotation::from_orientation(tree.get_vec3(id, Property::Orientation).unwrap_or_default()),
    )
}

pub fn bone_transform(tree: &InstanceTree, id: InstanceId) -> CFrame {
    match (tree.get_extra(id, TRANSFORM_POSITION), tree.get_extra(id, TRANSFORM_ORIENTATION)) {
        (Ok(Some(PropertyValue::Vec3(p))), Ok(Some(PropertyValue::Vec3(o)))) => {
            CFrame::new(p, Rotation::from_orientation(o))
        }
        _ => CFrame::IDENTITY,
    }
}

pub fn set_bone_transform(tree: &mut InstanceTree, id: InstanceId, cf: CFrame) {
    let _ = tree.set_extra(id, TRANSFORM_POSITION, Some(PropertyValue::Vec3(cf.pos)));
    let _ = tree.set_extra(id, TRANSFORM_ORIENTATION, Some(PropertyValue::Vec3(cf.rot.to_orientation())));
}

fn part_cframe(tree: &InstanceTree, part: InstanceId) -> Option<CFrame> {
    Some(CFrame::new(
        tree.get_vec3(part, Property::Position)?,
        Rotation::from_orientation(tree.get_vec3(part, Property::Orientation).unwrap_or_default()),
    ))
}

pub fn bone_world_with(
    tree: &InstanceTree,
    id: InstanceId,
    transformed: bool,
    part_at: &dyn Fn(InstanceId) -> Option<CFrame>,
) -> CFrame {
    let mut chain = Vec::new();
    let mut at = Some(id);
    let mut base = CFrame::IDENTITY;
    while let Some(b) = at {
        if !is_bone(tree, b) || chain.len() > 256 {
            break;
        }
        chain.push(b);
        at = tree.parent(b).ok().flatten();
        if let Some(p) = at
            && tree.class(p).is_ok_and(|c| c.is_physical())
        {
            base = part_at(p).unwrap_or(CFrame::IDENTITY);
            break;
        }
    }
    chain.iter().rev().fold(base, |cf, b| {
        let local = bone_cframe(tree, *b);
        if transformed { cf * local * bone_transform(tree, *b) } else { cf * local }
    })
}

pub fn bone_world(tree: &InstanceTree, id: InstanceId, transformed: bool) -> CFrame {
    bone_world_with(tree, id, transformed, &|p| part_cframe(tree, p))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Follow {
    Bone(InstanceId),
    Part(InstanceId),
    Rest,
}

pub fn wearer(tree: &InstanceTree, part: InstanceId) -> Option<InstanceId> {
    let mut at = tree.parent(part).ok().flatten();
    while let Some(p) = at {
        match tree.class(p) {
            Ok(ClassKind::Model) => return Some(p),
            Ok(ClassKind::Accessory) => {
                return tree.parent(p).ok().flatten().filter(|m| tree.class(*m) == Ok(ClassKind::Model));
            }
            Ok(c) if c.is_physical() || c == ClassKind::Folder || is_bone(tree, p) => {}
            _ => return None,
        }
        at = tree.parent(p).ok().flatten();
    }
    None
}

pub fn bind(tree: &InstanceTree, part: InstanceId, names: &[String]) -> Vec<Follow> {
    let bones_in = |root: InstanceId| -> Vec<(String, InstanceId)> {
        tree.descendants(root)
            .unwrap_or_default()
            .into_iter()
            .filter(|d| is_bone(tree, *d))
            .filter_map(|d| Some((tree.name(d).ok()?.to_owned(), d)))
            .collect()
    };
    let own = bones_in(part);
    let model = wearer(tree, part);
    let worn = model.map(bones_in).unwrap_or_default();
    names
        .iter()
        .map(|name| {
            let find =
                |list: &[(String, InstanceId)]| list.iter().find(|(n, _)| n == name).map(|(_, id)| *id);
            if let Some(b) = find(&own).or_else(|| find(&worn)) {
                return Follow::Bone(b);
            }
            let named = model
                .and_then(|m| tree.find_first_child(m, name).ok().flatten())
                .filter(|p| *p != part && tree.class(*p).is_ok_and(|c| c.is_physical()));
            named.map_or(Follow::Rest, Follow::Part)
        })
        .collect()
}

pub fn pose(
    tree: &InstanceTree,
    part: CFrame,
    rest: &[CFrame],
    follows: &[Follow],
    part_at: &dyn Fn(InstanceId) -> Option<CFrame>,
) -> Vec<CFrame> {
    rest.iter()
        .zip(follows)
        .map(|(rest, follow)| match follow {
            Follow::Bone(b) => bone_world_with(tree, *b, true, part_at),
            Follow::Part(p) => part_at(*p).unwrap_or(part * *rest),
            Follow::Rest => part * *rest,
        })
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Source {
    Bone(usize),
    Part(usize),
    Rest,
}

#[derive(Debug, Clone)]
struct RigBone {
    id: InstanceId,
    parent: Option<usize>,
    base: Option<usize>,
    revision: Option<u64>,
    local: CFrame,
}

#[derive(Debug, Clone, Default)]
pub struct Rig {
    bones: Vec<RigBone>,
    parts: Vec<InstanceId>,
    joints: Vec<Source>,
    last: Option<(CFrame, Vec<Option<CFrame>>)>,
    world: Vec<CFrame>,
}

impl Rig {
    pub fn new(tree: &InstanceTree, follows: &[Follow]) -> Rig {
        let mut rig = Rig::default();
        rig.joints = follows
            .iter()
            .map(|f| match f {
                Follow::Bone(b) => Source::Bone(rig.bone(tree, *b, 0)),
                Follow::Part(p) => Source::Part(rig.part(*p)),
                Follow::Rest => Source::Rest,
            })
            .collect();
        rig
    }

    pub fn forget(&mut self) {
        self.last = None;
    }

    pub fn same_as(&self, other: &Rig) -> bool {
        self.joints == other.joints
            && self.parts == other.parts
            && self.bones.len() == other.bones.len()
            && self
                .bones
                .iter()
                .zip(&other.bones)
                .all(|(a, b)| (a.id, a.parent, a.base) == (b.id, b.parent, b.base))
    }

    fn part(&mut self, id: InstanceId) -> usize {
        self.parts.iter().position(|p| *p == id).unwrap_or_else(|| {
            self.parts.push(id);
            self.parts.len() - 1
        })
    }

    fn bone(&mut self, tree: &InstanceTree, id: InstanceId, depth: usize) -> usize {
        if let Some(i) = self.bones.iter().position(|b| b.id == id) {
            return i;
        }
        let (mut parent, mut base) = (None, None);
        if let Some(p) = tree.parent(id).ok().flatten() {
            if tree.class(p).is_ok_and(|c| c.is_physical()) {
                base = Some(self.part(p));
            } else if is_bone(tree, p) && depth < 256 {
                parent = Some(self.bone(tree, p, depth + 1));
            }
        }
        self.bones.push(RigBone { id, parent, base, revision: None, local: CFrame::IDENTITY });
        self.bones.len() - 1
    }

    pub fn pose(
        &mut self,
        tree: &InstanceTree,
        part: CFrame,
        rest: &[CFrame],
        part_at: &dyn Fn(InstanceId) -> Option<CFrame>,
        out: &mut Vec<CFrame>,
    ) -> bool {
        let mut same = true;
        for bone in &mut self.bones {
            let revision = tree.revision(bone.id).ok();
            if bone.revision != revision || revision.is_none() {
                bone.revision = revision;
                bone.local = bone_cframe(tree, bone.id) * bone_transform(tree, bone.id);
                same = false;
            }
        }
        let known = self.last.is_some();
        let (was, mut parts) = self.last.take().unwrap_or_default();
        same &= known && was == part;
        parts.resize(self.parts.len(), None);
        for (at, id) in parts.iter_mut().zip(&self.parts) {
            let now = part_at(*id);
            same &= *at == now;
            *at = now;
        }
        if !same {
            self.world.clear();
            for bone in &self.bones {
                let on = match (bone.parent, bone.base) {
                    (Some(parent), _) => self.world[parent],
                    (None, Some(base)) => parts[base].unwrap_or(CFrame::IDENTITY),
                    (None, None) => CFrame::IDENTITY,
                };
                self.world.push(on * bone.local);
            }
            out.clear();
            out.extend(rest.iter().zip(&self.joints).map(|(rest, source)| match source {
                Source::Bone(b) => self.world[*b],
                Source::Part(p) => parts[*p].unwrap_or(part * *rest),
                Source::Rest => part * *rest,
            }));
        }
        self.last = Some((part, parts));
        !same
    }
}

pub fn wrap_layer(tree: &InstanceTree, part: InstanceId) -> Option<InstanceId> {
    tree.children(part).ok()?.iter().copied().find(|c| is_kept(tree, *c, WRAP_LAYER))
}

pub fn layer_lift(tree: &InstanceTree, part: InstanceId) -> Option<f32> {
    let layer = wrap_layer(tree, part)?;
    let number = |name: &str| match tree.get_extra(layer, name) {
        Ok(Some(PropertyValue::Number(n))) if n.is_finite() => Some(n as f32),
        _ => None,
    };
    if matches!(tree.get_extra(layer, "Enabled"), Ok(Some(PropertyValue::Bool(false)))) {
        return None;
    }
    let order = number("Order").unwrap_or(1.0).clamp(0.0, 100.0);
    let puff = number("Puffiness").unwrap_or(1.0).clamp(0.0, 4.0);
    Some((order + 1.0) * LAYER_GAP * puff.max(0.25))
}

pub fn add_wrap_layer(tree: &mut InstanceTree, part: InstanceId, order: f32) -> Option<InstanceId> {
    let layer = tree.create(ClassKind::Other, WRAP_LAYER).ok()?;
    tree.set(layer, Property::OtherClass, PropertyValue::String(WRAP_LAYER.into())).ok()?;
    let _ = tree.set_extra(layer, "Order", Some(PropertyValue::Number(f64::from(order))));
    tree.set_parent(layer, Some(part)).ok()?;
    Some(layer)
}

pub fn add_bone(tree: &mut InstanceTree, parent: InstanceId, name: &str, at: CFrame) -> Option<InstanceId> {
    let bone = tree.create(ClassKind::Attachment, name).ok()?;
    let _ = tree.set_extra(bone, CLASS_NAME, Some(PropertyValue::String(BONE.into())));
    tree.set(bone, Property::Position, PropertyValue::Vec3(at.pos)).ok()?;
    tree.set(bone, Property::Orientation, PropertyValue::Vec3(at.rot.to_orientation())).ok()?;
    tree.set_parent(bone, Some(parent)).ok()?;
    Some(bone)
}

pub fn skin_point(p: Vec3, joints: [u16; 4], weights: [f32; 4], rest: &[CFrame], now: &[CFrame]) -> Vec3 {
    let mut out = Vec3::ZERO;
    let mut total = 0.0;
    for (j, w) in joints.iter().zip(weights) {
        let j = *j as usize;
        if w <= 0.0 || j >= rest.len() || j >= now.len() {
            continue;
        }
        out = out + (now[j] * rest[j].inverse()).point_to_world(p) * w;
        total += w;
    }
    if total > 0.0 { out / total } else { p }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(tree: &mut InstanceTree, name: &str, parent: InstanceId, at: Vec3) -> InstanceId {
        let id = tree.create(ClassKind::Part, name).unwrap();
        tree.set(id, Property::Position, PropertyValue::Vec3(at)).unwrap();
        tree.set_parent(id, Some(parent)).unwrap();
        id
    }

    fn close(a: Vec3, b: Vec3) -> bool {
        (a - b).length() < 1e-4
    }

    #[test]
    fn bones_chain_their_transforms() {
        let mut tree = InstanceTree::new();
        let ws = tree.workspace();
        let p = part(&mut tree, "Tail", ws, Vec3::new(10.0, 0.0, 0.0));
        let a =
            add_bone(&mut tree, p, "A", CFrame::new(Vec3::new(0.0, 1.0, 0.0), Rotation::IDENTITY)).unwrap();
        let b =
            add_bone(&mut tree, a, "B", CFrame::new(Vec3::new(0.0, 1.0, 0.0), Rotation::IDENTITY)).unwrap();
        assert!(is_bone(&tree, b));
        assert!(close(bone_world(&tree, b, true).pos, Vec3::new(10.0, 2.0, 0.0)));
        set_bone_transform(
            &mut tree,
            a,
            CFrame::new(Vec3::ZERO, Rotation::about_z(std::f32::consts::FRAC_PI_2)),
        );
        assert!(close(bone_world(&tree, b, true).pos, Vec3::new(9.0, 1.0, 0.0)));
        assert!(close(bone_world(&tree, b, false).pos, Vec3::new(10.0, 2.0, 0.0)));
    }

    #[test]
    fn bones_follow_bones_then_parts_then_stay() {
        let mut tree = InstanceTree::new();
        let model = tree.create(ClassKind::Model, "Guy").unwrap();
        tree.set_parent(model, Some(tree.workspace())).unwrap();
        let arm = part(&mut tree, "Left Arm", model, Vec3::new(-1.5, 1.0, 0.0));
        let body = part(&mut tree, "Body", model, Vec3::ZERO);
        let neck = add_bone(&mut tree, body, "Neck", CFrame::IDENTITY).unwrap();
        let accessory = tree.create(ClassKind::Accessory, "Shirt").unwrap();
        tree.set_parent(accessory, Some(model)).unwrap();
        let shirt = part(&mut tree, "Handle", accessory, Vec3::ZERO);
        add_wrap_layer(&mut tree, shirt, 2.0);
        let names: Vec<String> = ["Neck", "Left Arm", "Tail"].map(String::from).to_vec();
        let follows = bind(&tree, shirt, &names);
        assert_eq!(follows, vec![Follow::Bone(neck), Follow::Part(arm), Follow::Rest]);
        assert_eq!(wearer(&tree, shirt), Some(model));
        let at = |tree: &InstanceTree, p| part_cframe(tree, p);
        let rest = [CFrame::IDENTITY; 3];
        let on = CFrame::new(Vec3::new(4.0, 5.0, 6.0), Rotation::about_y(0.4));
        let mut rig = Rig::new(&tree, &follows);
        let mut out = Vec::new();
        assert!(rig.pose(&tree, on, &rest, &|p| at(&tree, p), &mut out));
        assert_eq!(out, pose(&tree, on, &rest, &follows, &|p| at(&tree, p)));
        assert!(!rig.pose(&tree, on, &rest, &|p| at(&tree, p), &mut out));
        set_bone_transform(&mut tree, neck, CFrame::new(Vec3::ONE, Rotation::about_x(0.3)));
        assert!(rig.pose(&tree, on, &rest, &|p| at(&tree, p), &mut out));
        assert_eq!(out, pose(&tree, on, &rest, &follows, &|p| at(&tree, p)));
        tree.set(arm, Property::Position, PropertyValue::Vec3(Vec3::new(9.0, 9.0, 9.0))).unwrap();
        assert!(rig.pose(&tree, on, &rest, &|p| at(&tree, p), &mut out));
        assert_eq!(out, pose(&tree, on, &rest, &follows, &|p| at(&tree, p)));
        assert!(layer_lift(&tree, shirt).unwrap() > layer_lift(&tree, body).unwrap_or(0.0));
    }

    #[test]
    fn points_move_with_their_bones() {
        let rest = [CFrame::IDENTITY, CFrame::new(Vec3::new(0.0, 2.0, 0.0), Rotation::IDENTITY)];
        let now = [CFrame::IDENTITY, CFrame::new(Vec3::new(1.0, 2.0, 0.0), Rotation::IDENTITY)];
        let p = Vec3::new(0.0, 2.0, 0.0);
        assert!(close(
            skin_point(p, [1, 0, 0, 0], [1.0, 0.0, 0.0, 0.0], &rest, &now),
            Vec3::new(1.0, 2.0, 0.0)
        ));
        assert!(close(
            skin_point(p, [0, 1, 0, 0], [0.5, 0.5, 0.0, 0.0], &rest, &now),
            Vec3::new(0.5, 2.0, 0.0)
        ));
    }
}
