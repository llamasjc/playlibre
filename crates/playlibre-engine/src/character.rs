//! The player's character: a model in the workspace that scripts can see,
//! moved by input instead of by physics forces.

use playlibre_instance::{
    CFrame, ClassKind, Color3, EnumValue, InstanceId, InstanceTree, Material, Property, PropertyValue,
    Rotation, Vec3,
};
use playlibre_script::names::character as names;

use crate::physics::Physics;
pub use playlibre_avatar::{
    ARM_SIZE, ARM_TOP, Avatar, BodyColors, Clothing, CustomHat, EYE_AT, EYE_SIZE, HEAD_AT, HEAD_SIZE, HIP,
    Hat, HatPart, HatPiece, LEG_SIZE, Look, NECK, SHOULDER, TORSO_AT, TORSO_SIZE, Worn, avatar, color,
    look_of,
};

/// The size of the character's collision box.
pub const BODY_SIZE: Vec3 = Vec3::new(2.0, 4.0, 1.5);
const DEFAULT_SPAWN: Vec3 = Vec3::new(0.0, 10.0, 0.0);

/// What the player is asking the character to do this frame.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct CharacterInput {
    /// Desired direction in world space; length is clamped to 1. Y is how
    /// far the camera looks up (1) or down (-1) along that way, for
    /// swimming; walking ignores it.
    pub move_dir: Vec3,
    pub jump: bool,
    /// The forward (1) and back (-1) keys, for driving a vehicle seat.
    pub throttle: f32,
    /// The right (1) and left (-1) keys, for driving a vehicle seat.
    pub steer: f32,
    /// The way to face (yaw, in degrees), in first person.
    pub face: Option<f32>,
}

/// The player's newest input, for a step already running.
#[derive(Clone, Default)]
pub(crate) struct Newest(std::sync::Arc<std::sync::Mutex<CharacterInput>>);

impl Newest {
    pub fn get(&self) -> CharacterInput {
        *self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    #[cfg(feature = "view")]
    pub fn set(&self, input: CharacterInput) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = input;
    }
}

/// The instances that make up a character.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Character {
    pub model: InstanceId,
    pub root: InstanceId,
    pub head: InstanceId,
    pub humanoid: InstanceId,
    pub limbs: Limbs,
}

// ---------------------------------------------------------------------------
// The body: a blocky figure drawn around the (invisible) root part.
// ---------------------------------------------------------------------------

/// The parts of a character's body other than its root and head. They are
/// anchored and don't collide; [`pose_rig`] puts them in place every frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limbs {
    pub torso: InstanceId,
    pub left_arm: InstanceId,
    pub right_arm: InstanceId,
    pub left_leg: InstanceId,
    pub right_leg: InstanceId,
    pub left_eye: InstanceId,
    pub right_eye: InstanceId,
}

/// Part names, which scripts can find with `FindFirstChild`.
pub mod part_names {
    pub const HEAD: &str = "Head";
    pub const TORSO: &str = "Torso";
    pub const LEFT_ARM: &str = "Left Arm";
    pub const RIGHT_ARM: &str = "Right Arm";
    pub const LEFT_LEG: &str = "Left Leg";
    pub const RIGHT_LEG: &str = "Right Leg";
    pub const LEFT_EYE: &str = "LeftEye";
    pub const RIGHT_EYE: &str = "RightEye";
}

/// Puts `hat` on the character `model` as an accessory, coloured `color`.
pub fn wear_hat(tree: &mut InstanceTree, model: InstanceId, hat: Hat, color: Color3) -> Option<InstanceId> {
    if hat == Hat::None {
        return None;
    }
    let accessory = tree.create(ClassKind::Accessory, hat.name()).ok()?;
    tree.set_parent(accessory, Some(model)).ok()?;
    for part in hat.parts() {
        let id = tree.create(ClassKind::Part, part.name.as_str()).expect("parts can be created");
        tree.set_parent(id, Some(accessory)).expect("fresh parts can be parented");
        let [x, y, z] = part.size;
        set(tree, id, Property::Size, PropertyValue::Vec3(Vec3::new(x, y, z)));
        let color = if part.tinted { color } else { self::color(avatar().dark) };
        set(tree, id, Property::Color, PropertyValue::Color3(color));
        set(tree, id, Property::Anchored, PropertyValue::Bool(true));
        set(tree, id, Property::CanCollide, PropertyValue::Bool(false));
        set(tree, id, Property::Shape, PropertyValue::Enum(EnumValue::Shape(part.shape)));
        if part.glow {
            set(tree, id, Property::Material, PropertyValue::Enum(EnumValue::Material(Material::Neon)));
        }
        let [x, y, z] = part.at;
        let _ = tree.set_attribute(id, names::HEAD_OFFSET, Some(PropertyValue::Vec3(Vec3::new(x, y, z))));
        if part.turn != 0.0 {
            let turn = Vec3::new(0.0, 0.0, part.turn);
            let _ = tree.set_attribute(id, names::HEAD_ORIENTATION, Some(PropertyValue::Vec3(turn)));
        }
    }
    Some(accessory)
}

/// Puts what `look` wears on the character `model`: its catalog hat if it
/// has one, else its hat.
pub fn wear(tree: &mut InstanceTree, model: InstanceId, look: &Look) -> Option<InstanceId> {
    match &look.item {
        Some(item) => wear_custom_hat(tree, model, item),
        None => wear_hat(tree, model, look.hat, look.hat_color),
    }
}

/// Puts a catalog hat on the character `model` as an accessory.
pub fn wear_custom_hat(tree: &mut InstanceTree, model: InstanceId, hat: &CustomHat) -> Option<InstanceId> {
    let accessory = tree.create(ClassKind::Accessory, hat.name.as_str()).ok()?;
    tree.set_parent(accessory, Some(model)).ok()?;
    for (n, part) in hat.parts.iter().enumerate() {
        let id = tree.create(ClassKind::Part, format!("Part{}", n + 1)).expect("parts can be created");
        tree.set_parent(id, Some(accessory)).expect("fresh parts can be parented");
        set(tree, id, Property::Size, PropertyValue::Vec3(part.size));
        set(tree, id, Property::Color, PropertyValue::Color3(part.color));
        set(tree, id, Property::Anchored, PropertyValue::Bool(true));
        set(tree, id, Property::CanCollide, PropertyValue::Bool(false));
        set(tree, id, Property::Shape, PropertyValue::Enum(EnumValue::Shape(part.shape)));
        if part.neon {
            set(tree, id, Property::Material, PropertyValue::Enum(EnumValue::Material(Material::Neon)));
        }
        if part.transparency > 0.0 {
            set(tree, id, Property::Transparency, PropertyValue::Number(part.transparency as f64));
        }
        let _ = tree.set_attribute(id, names::HEAD_OFFSET, Some(PropertyValue::Vec3(part.offset)));
        if part.turn != Vec3::ZERO {
            let _ = tree.set_attribute(id, names::HEAD_ORIENTATION, Some(PropertyValue::Vec3(part.turn)));
        }
    }
    Some(accessory)
}

/// Gives `model` a body colours object holding `look`'s colours with its
/// clothes on, and a `Shirt` and `Pants` for the catalog clothes it wears
/// (which scripts look for).
fn add_body_colors(tree: &mut InstanceTree, model: InstanceId, look: &Look) {
    let colors = look.worn();
    let Ok(id) = tree.create(ClassKind::BodyColors, names::BODY_COLORS) else { return };
    let _ = tree.set_parent(id, Some(model));
    for (property, color) in [
        (Property::HeadColor, colors.skin),
        (Property::LeftArmColor, colors.arms),
        (Property::RightArmColor, colors.arms),
        (Property::TorsoColor, colors.torso),
        (Property::LeftLegColor, colors.legs),
        (Property::RightLegColor, colors.legs),
    ] {
        set(tree, id, property, PropertyValue::Color3(color));
    }
    for (class, name, worn) in
        [(ClassKind::Shirt, "Shirt", &look.shirt), (ClassKind::Pants, "Pants", &look.pants)]
    {
        if worn.is_some()
            && let Ok(clothes) = tree.create(class, name)
        {
            let _ = tree.set_parent(clothes, Some(model));
        }
    }
}

fn on_head(tree: &InstanceTree, part: InstanceId) -> Option<(Vec3, Rotation)> {
    let attribute = |name| match tree.get_attribute(part, name) {
        Ok(Some(PropertyValue::Vec3(v))) => Some(v),
        _ => None,
    };
    let offset = attribute(names::HEAD_OFFSET)?;
    let tilt = attribute(names::HEAD_ORIENTATION).unwrap_or_default();
    Some((offset, Rotation::from_orientation(tilt)))
}

pub(crate) fn sits_on_head(tree: &InstanceTree, part: InstanceId) -> bool {
    tree.parent(part).ok().flatten().is_some_and(|p| tree.class(p) == Ok(ClassKind::Accessory))
        && matches!(tree.get_attribute(part, names::HEAD_OFFSET), Ok(Some(PropertyValue::Vec3(_))))
}

/// Colours the head and limbs from the model's body colours, and puts
/// its accessories' parts on the head, turned the way it is.
fn dress(
    tree: &InstanceTree,
    hats: &mut Vec<HatRead>,
    colored: &mut Option<u64>,
    model: InstanceId,
    head: InstanceId,
    limbs: &Limbs,
    out: &mut Plan,
) {
    let mut hat = 0;
    for &child in tree.children(model).unwrap_or(&[]) {
        match tree.class(child) {
            Ok(ClassKind::BodyColors) => {
                let parts = [
                    child,
                    head,
                    limbs.torso,
                    limbs.left_arm,
                    limbs.right_arm,
                    limbs.left_leg,
                    limbs.right_leg,
                ];
                let key = parts.iter().fold(0u64, |h, id| {
                    let n = id.to_bits() ^ tree.still_revision(*id).unwrap_or(0).rotate_left(17);
                    (h.rotate_left(5) ^ n).wrapping_mul(0x9e37_79b9_7f4a_7c15)
                });
                if *colored == Some(key) {
                    continue;
                }
                let before = out.0.len();
                for (property, part) in [
                    (Property::HeadColor, head),
                    (Property::TorsoColor, limbs.torso),
                    (Property::LeftArmColor, limbs.left_arm),
                    (Property::RightArmColor, limbs.right_arm),
                    (Property::LeftLegColor, limbs.left_leg),
                    (Property::RightLegColor, limbs.right_leg),
                ] {
                    if let Some(color) = tree.get_color(child, property)
                        && out.color(tree, part) != Some(color)
                    {
                        out.0.push(Write::Color(part, color));
                    }
                }
                *colored = (out.0.len() == before).then_some(key);
            }
            Ok(ClassKind::Accessory) => {
                let Some((at, facing)) = out.pose(tree, head) else { continue };
                let k = rig_scale(tree, head);
                let turn = Rotation::from_orientation(facing);
                for &part in tree.children(child).unwrap_or(&[]) {
                    let still = tree.still_revision(part).unwrap_or(0);
                    if hats.get(hat).is_none_or(|h| (h.part, h.still) != (part, still)) {
                        hats.truncate(hat);
                        hats.push(HatRead { part, still, on: on_head(tree, part) });
                    }
                    let on = hats[hat].on;
                    hat += 1;
                    let Some((offset, tilt)) = on else { continue };
                    let pos = at + turn.apply(offset * k);
                    let level = tilt == Rotation::IDENTITY;
                    let orientation = if level { facing } else { (turn * tilt).to_orientation() };
                    out.0.push(Write::Pose(part, pos, orientation));
                }
            }
            _ => {}
        }
    }
}

/// Where a held tool's handle goes, relative to the shoulder, with the arm
/// hanging straight down (it is turned with the arm).
const GRIP: Vec3 = Vec3::new(0.0, -2.3, 0.1);

/// Sounds every character has in its root part: its name, file and volume.
/// The session plays `Jumping` on a jump and `Splash` on falling into water.
pub const CHARACTER_SOUNDS: &[(&str, &str, f64)] =
    &[("Jumping", "playlibre://jump", 0.15), ("Splash", "playlibre://splash", 0.5)];

/// How long swinging a tool takes, in seconds.
pub const SLASH_TIME: f32 = 0.35;

/// How far a tool swing has the arm from pointing forward, in radians,
/// `left` seconds before the swing ends: up, down hard, then back.
pub fn slash_angle(left: f32) -> f32 {
    let p = (1.0 - left / SLASH_TIME).clamp(0.0, 1.0);
    let degrees = if p < 0.3 {
        55.0 * p / 0.3
    } else if p < 0.55 {
        55.0 - 110.0 * (p - 0.3) / 0.25
    } else {
        -55.0 * (1.0 - (p - 0.55) / 0.45)
    };
    degrees.to_radians()
}

/// Where a held tool's handle goes, relative to the root, and how far it
/// tips forward (radians about the character's sideways axis), with the arm
/// pointing forward and turned `slash` further up.
pub fn hand_offset(slash: f32) -> (Vec3, f32) {
    (SHOULDER + Rotation::about_x(90f32.to_radians() + slash).apply(GRIP), slash)
}

/// Where a tool's handle goes for a hand at `at`, turned `orientation`:
/// moved by the tool's Grip, as the handle is the hand times Grip's inverse.
pub fn gripped(tree: &InstanceTree, tool: InstanceId, at: Vec3, orientation: Vec3) -> (Vec3, Vec3) {
    let Some(grip) =
        tree.get_extra(tool, "Grip").ok().flatten().and_then(|g| playlibre_instance::rich_cframe(&g))
    else {
        return (at, orientation);
    };
    let hand = CFrame::new(at, Rotation::from_orientation(orientation));
    let handle = hand * grip.inverse();
    (handle.pos, handle.rot.to_orientation())
}

/// How the body is held this frame.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Pose {
    /// How far arms and legs swing from straight down, in radians.
    pub swing: f32,
    pub sitting: bool,
    /// The right arm points forward, holding a tool.
    pub holding: bool,
    /// While holding a tool: how much further up the arm is, in radians
    /// (see [`slash_angle`]).
    pub slash: f32,
    /// The whole pose, walk and animations together. Without one the body walks by `swing`.
    pub anim: Option<playlibre_instance::animation::Pose>,
    /// Only keeps the body on the root: scripts' joint Transforms stay for
    /// the frame's real pose.
    pub settle: bool,
}

/// Adds a head and limbs to `model`, coloured `colors`. Returns the head
/// and the limbs; place them with [`pose_rig`].
pub fn build_rig(tree: &mut InstanceTree, model: InstanceId, colors: Worn) -> (InstanceId, Limbs) {
    use part_names::*;
    let mut make = |name: &str, size: Vec3, color: Color3| {
        let id = tree.create(ClassKind::Part, name).expect("parts can be created");
        tree.set_parent(id, Some(model)).expect("fresh parts can be parented");
        set(tree, id, Property::Size, PropertyValue::Vec3(size));
        set(tree, id, Property::Color, PropertyValue::Color3(color));
        set(tree, id, Property::Anchored, PropertyValue::Bool(true));
        set(tree, id, Property::CanCollide, PropertyValue::Bool(false));
        id
    };
    let head = make(HEAD, HEAD_SIZE, colors.skin);
    let dark = color(playlibre_avatar::EYE_COLOR);
    let limbs = Limbs {
        torso: make(TORSO, TORSO_SIZE, colors.torso),
        left_arm: make(LEFT_ARM, ARM_SIZE, colors.arms),
        right_arm: make(RIGHT_ARM, ARM_SIZE, colors.arms),
        left_leg: make(LEFT_LEG, LEG_SIZE, colors.legs),
        right_leg: make(RIGHT_LEG, LEG_SIZE, colors.legs),
        left_eye: make(LEFT_EYE, EYE_SIZE, dark),
        right_eye: make(RIGHT_EYE, EYE_SIZE, dark),
    };
    (head, limbs)
}

/// The joints that hold a body together, named as scripts expect (R6).
pub mod joints {
    pub const ROOT: &str = "RootJoint";
    pub const NECK: &str = "Neck";
    pub const LEFT_SHOULDER: &str = "Left Shoulder";
    pub const RIGHT_SHOULDER: &str = "Right Shoulder";
    pub const LEFT_HIP: &str = "Left Hip";
    pub const RIGHT_HIP: &str = "Right Hip";
    pub const ALL: [&str; 6] = [ROOT, NECK, LEFT_SHOULDER, RIGHT_SHOULDER, LEFT_HIP, RIGHT_HIP];
}

/// How a joint of the body sits at rest: its name, its C0 (on Part0) and C1
/// (on Part1). The turns are the ones R6 bodies use, so a script's
/// `CFrame.Angles` on a C0 turns a limb the way it would there (a right
/// shoulder's Z turn lifts the arm forward).
fn joint_rest(name: &str) -> Option<(CFrame, CFrame)> {
    let flip = |v: Vec3| Vec3::new(-v.x, v.y, v.z);
    let quarter = std::f32::consts::FRAC_PI_2;
    let right = Rotation::about_y(quarter);
    let left = Rotation::about_y(-quarter);
    // Turned so the joint's Z is up: the root's and the neck's.
    let upright =
        Rotation { x: Vec3::new(-1.0, 0.0, 0.0), y: Vec3::new(0.0, 0.0, 1.0), z: Vec3::new(0.0, 1.0, 0.0) };
    let arm_top = Vec3::new(0.0, ARM_SIZE.y * 0.5 - ARM_TOP, 0.0);
    let leg_top = Vec3::new(0.0, LEG_SIZE.y * 0.5, 0.0);
    let cf = CFrame::new;
    Some(match name {
        joints::ROOT => (cf(TORSO_AT, upright), cf(Vec3::ZERO, upright)),
        joints::NECK => (cf(NECK - TORSO_AT, upright), cf(NECK - HEAD_AT, upright)),
        joints::RIGHT_SHOULDER => (cf(SHOULDER - TORSO_AT, right), cf(arm_top, right)),
        joints::LEFT_SHOULDER => (cf(flip(SHOULDER) - TORSO_AT, left), cf(arm_top, left)),
        joints::RIGHT_HIP => (cf(HIP - TORSO_AT, right), cf(leg_top, right)),
        joints::LEFT_HIP => (cf(flip(HIP) - TORSO_AT, left), cf(leg_top, left)),
        _ => return None,
    })
}

/// Gives a body [`build_rig`] made its joints: `RootJoint` in the root part
/// and `Neck`, the shoulders and the hips in the torso, all `Motor6D`s, as
/// on an R6 character.
pub fn add_joints(tree: &mut InstanceTree, root: InstanceId, head: InstanceId, limbs: &Limbs) {
    let list = [
        (joints::ROOT, root, root, limbs.torso),
        (joints::NECK, limbs.torso, limbs.torso, head),
        (joints::LEFT_SHOULDER, limbs.torso, limbs.torso, limbs.left_arm),
        (joints::RIGHT_SHOULDER, limbs.torso, limbs.torso, limbs.right_arm),
        (joints::LEFT_HIP, limbs.torso, limbs.torso, limbs.left_leg),
        (joints::RIGHT_HIP, limbs.torso, limbs.torso, limbs.right_leg),
    ];
    for (name, holder, part0, part1) in list {
        let Some((c0, c1)) = joint_rest(name) else { continue };
        let Ok(motor) = tree.create(ClassKind::Motor6D, name) else { continue };
        set(tree, motor, Property::Part0, PropertyValue::Ref(Some(part0)));
        set(tree, motor, Property::Part1, PropertyValue::Ref(Some(part1)));
        set(tree, motor, Property::C0Position, PropertyValue::Vec3(c0.pos));
        set(tree, motor, Property::C0Orientation, PropertyValue::Vec3(c0.rot.to_orientation()));
        set(tree, motor, Property::C1Position, PropertyValue::Vec3(c1.pos));
        set(tree, motor, Property::C1Orientation, PropertyValue::Vec3(c1.rot.to_orientation()));
        set(tree, motor, Property::MaxVelocity, PropertyValue::Number(0.1));
        let _ = tree.set_parent(motor, Some(holder));
    }
}

/// Whether `joint` is one of the joints [`add_joints`] gives a body, still
/// in its body (the engine poses those itself, not as welds). Remembers in
/// `bodies` what it found for each model.
pub fn is_body_joint_with(
    tree: &InstanceTree,
    joint: InstanceId,
    bodies: &mut bevy::platform::collections::HashMap<InstanceId, bool>,
) -> bool {
    let Ok(name) = tree.name(joint) else { return false };
    if !joints::ALL.contains(&name) {
        return false;
    }
    let model = tree.parent(joint).ok().flatten().and_then(|holder| tree.parent(holder).ok().flatten());
    let Some(model) = model else { return false };
    *bodies.entry(model).or_insert_with(|| is_body(tree, model))
}

pub(crate) fn is_body(tree: &InstanceTree, model: InstanceId) -> bool {
    if find_rig(tree, model).is_none() {
        return false;
    }
    let walks = tree
        .find_first_child(model, names::ROOT_PART)
        .ok()
        .flatten()
        .is_some_and(|root| tree.get_bool(root, Property::Anchored) == Some(false));
    walks
        || tree.service(ClassKind::Players).is_some_and(|players| {
            tree.children(players)
                .unwrap_or(&[])
                .iter()
                .any(|p| tree.get_ref(*p, Property::Character) == Some(model))
        })
}

/// A number that stays the same while [`is_body`] does for `model`, when
/// the model alone decides it.
pub(crate) fn body_key(tree: &InstanceTree, model: InstanceId) -> Option<u64> {
    let mut h = 0u64;
    for &id in tree.children(model).ok()? {
        let n = id.to_bits() ^ tree.still_revision(id).unwrap_or(0).rotate_left(17);
        h = (h.rotate_left(5) ^ n).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    }
    Some(h)
}

pub(crate) fn body_decided_by_model(tree: &InstanceTree, model: InstanceId) -> bool {
    find_rig(tree, model).is_none()
        || tree
            .find_first_child(model, names::ROOT_PART)
            .ok()
            .flatten()
            .is_some_and(|root| tree.get_bool(root, Property::Anchored) == Some(false))
}

/// The root part that moves `part`, when it is a limb or the head of a body.
pub fn body_root(tree: &InstanceTree, part: InstanceId) -> Option<InstanceId> {
    use part_names::*;
    let limb = [HEAD, TORSO, LEFT_ARM, RIGHT_ARM, LEFT_LEG, RIGHT_LEG];
    if !limb.contains(&tree.name(part).ok()?) {
        return None;
    }
    let model = tree.parent(part).ok()??;
    find_rig(tree, model)?;
    let root = tree.find_first_child(model, names::ROOT_PART).ok()??;
    (tree.get_bool(root, Property::Anchored) == Some(false)).then_some(root)
}

/// The head and limbs that move with `root`, when it is the root of a body.
pub fn body_parts(tree: &InstanceTree, root: InstanceId) -> Option<[InstanceId; 6]> {
    if tree.name(root) != Ok(names::ROOT_PART) {
        return None;
    }
    let (head, limbs) = find_rig(tree, tree.parent(root).ok()??)?;
    Some([head, limbs.torso, limbs.left_arm, limbs.right_arm, limbs.left_leg, limbs.right_leg])
}

fn place_at(out: &mut Plan, id: InstanceId, cf: CFrame) {
    out.0.push(Write::Pose(id, cf.pos, cf.rot.to_orientation()));
}

#[derive(Debug)]
enum Write {
    Pose(InstanceId, Vec3, Vec3),
    Unset(InstanceId),
    Color(InstanceId, Color3),
}

#[derive(Debug, Default)]
pub struct Plan(Vec<Write>, bool);

impl Plan {
    fn pose(&self, tree: &InstanceTree, id: InstanceId) -> Option<(Vec3, Vec3)> {
        let pos = tree.get_vec3(id, Property::Position)?;
        for write in self.0.iter().rev() {
            if let Write::Pose(at, pos, orientation) = write
                && *at == id
            {
                return Some((*pos, *orientation));
            }
        }
        Some((pos, tree.get_vec3(id, Property::Orientation).unwrap_or_default()))
    }

    fn color(&self, tree: &InstanceTree, id: InstanceId) -> Option<Color3> {
        for write in self.0.iter().rev() {
            if let Write::Color(at, color) = write
                && *at == id
            {
                return Some(*color);
            }
        }
        tree.get_color(id, Property::Color)
    }

    pub fn apply(self, tree: &mut InstanceTree) -> bool {
        for write in self.0 {
            match write {
                Write::Pose(id, pos, orientation) => {
                    let _ = tree.set_pose(id, pos, orientation);
                }
                Write::Unset(joint) => {
                    let _ = tree.set_extra(joint, "TransformPosition", None);
                    let _ = tree.set_extra(joint, "TransformOrientation", None);
                }
                Write::Color(id, color) => {
                    let _ = tree.set(id, Property::Color, PropertyValue::Color3(color));
                }
            }
        }
        self.1
    }
}

#[derive(Debug, Clone, Copy)]
struct JointRead {
    joint: InstanceId,
    still: u64,
    part1: Option<InstanceId>,
    before: CFrame,
    after: CFrame,
    scripted: bool,
}

impl JointRead {
    fn new(tree: &InstanceTree, joint: InstanceId, still: u64, rest: Rotation) -> Self {
        let on = tree.class(joint) == Ok(ClassKind::Motor6D)
            && tree.get_bool(joint, Property::Enabled) != Some(false);
        let script =
            match (tree.get_extra(joint, "TransformPosition"), tree.get_extra(joint, "TransformOrientation"))
            {
                (Ok(Some(PropertyValue::Vec3(p))), Ok(Some(PropertyValue::Vec3(o)))) => {
                    Some(CFrame::new(p, Rotation::from_orientation(o)))
                }
                _ => None,
            };
        let angle = tree.get_number(joint, Property::CurrentAngle).unwrap_or(0.0) as f32;
        let turn = CFrame::new(Vec3::ZERO, Rotation::about_z(angle));
        let before = crate::weld::joint_offset(tree, joint, false) * turn;
        let after = crate::weld::joint_offset(tree, joint, true).inverse();
        let (before, after) = match script {
            Some(script) => (before * script, after),
            None => {
                (before * CFrame::new(Vec3::ZERO, rest.transpose()), CFrame::new(Vec3::ZERO, rest) * after)
            }
        };
        Self {
            joint,
            still,
            part1: tree.get_ref(joint, Property::Part1).filter(|_| on),
            before,
            after,
            scripted: script.is_some(),
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct HatRead {
    part: InstanceId,
    still: u64,
    on: Option<(Vec3, Rotation)>,
}

#[derive(Debug, Clone, Default)]
pub struct Body {
    root: Option<InstanceId>,
    joints: [Option<JointRead>; 6],
    hats: Vec<HatRead>,
    colored: Option<u64>,
    last: Option<(Vec3, f32, Pose)>,
    scripted: bool,
    seen: Option<u64>,
}

impl Body {
    pub fn posed(&self, root: InstanceId) -> bool {
        self.root == Some(root) && self.last.is_some()
    }

    fn pose(&self, root: InstanceId) -> Pose {
        self.last.filter(|_| self.root == Some(root)).map_or(Pose::default(), |l| l.2)
    }
}

fn body_state(tree: &InstanceTree, model: InstanceId, root: InstanceId, limbs: &Limbs) -> u64 {
    let mut h = 0u64;
    let mut add = |id: InstanceId, revision: Result<u64, playlibre_instance::TreeError>| {
        let n = id.to_bits() ^ revision.unwrap_or(0).rotate_left(17);
        h = (h.rotate_left(5) ^ n).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    };
    let children = |id: InstanceId| tree.children(id).unwrap_or(&[]);
    for holder in [root, limbs.torso] {
        for &id in children(holder) {
            add(id, tree.still_revision(id));
        }
    }
    for &id in children(model) {
        match tree.class(id) {
            Ok(ClassKind::Humanoid) => {}
            Ok(ClassKind::Accessory) => {
                add(id, tree.still_revision(id));
                for &part in children(id) {
                    add(part, tree.revision(part));
                }
            }
            Ok(c) if c.is_physical() && id != root => add(id, tree.revision(id)),
            _ => add(id, tree.still_revision(id)),
        }
    }
    h
}

#[derive(Clone, Copy)]
struct Hold {
    slot: usize,
    joint: Option<InstanceId>,
    part1: InstanceId,
}

fn rest_turns() -> &'static [Rotation; 6] {
    static RESTS: std::sync::OnceLock<[Rotation; 6]> = std::sync::OnceLock::new();
    RESTS.get_or_init(|| joints::ALL.map(|n| joint_rest(n).map_or(Rotation::IDENTITY, |(c0, _)| c0.rot)))
}

fn joint_place(
    tree: &InstanceTree,
    out: &mut Plan,
    body: &mut Body,
    hold: Hold,
    part0: CFrame,
    r: Rotation,
    settle: bool,
) -> Option<CFrame> {
    let joint = hold.joint?;
    let still = tree.still_revision(joint).ok()?;
    let read = match &body.joints[hold.slot] {
        Some(read) if read.joint == joint && read.still == still => *read,
        _ => *body.joints[hold.slot].insert(JointRead::new(tree, joint, still, rest_turns()[hold.slot])),
    };
    if read.part1 != Some(hold.part1) {
        return None;
    }
    // As on the reference platform, a script's Transform holds for the frame it was set in:
    // scripts that pose a joint set it every frame.
    if read.scripted {
        body.scripted = true;
        if !settle {
            out.0.push(Write::Unset(joint));
        }
    }
    let r = if read.scripted { Rotation::IDENTITY } else { r };
    let cf = part0 * read.before * CFrame::new(Vec3::ZERO, r) * read.after;
    place_at(out, hold.part1, cf);
    Some(cf)
}

/// Finds the head and limbs [`build_rig`] made in `model`, if they are all there.
pub fn find_rig(tree: &InstanceTree, model: InstanceId) -> Option<(InstanceId, Limbs)> {
    use part_names::*;
    let children = tree.children(model).ok()?;
    if children.len() < 32 {
        let mut found = [None; 8];
        for &child in children {
            let slot = match tree.name(child) {
                Ok(HEAD) => 0,
                Ok(TORSO) => 1,
                Ok(LEFT_ARM) => 2,
                Ok(RIGHT_ARM) => 3,
                Ok(LEFT_LEG) => 4,
                Ok(RIGHT_LEG) => 5,
                Ok(LEFT_EYE) => 6,
                Ok(RIGHT_EYE) => 7,
                _ => continue,
            };
            found[slot].get_or_insert(child);
        }
        return Some((
            found[0]?,
            Limbs {
                torso: found[1]?,
                left_arm: found[2]?,
                right_arm: found[3]?,
                left_leg: found[4]?,
                right_leg: found[5]?,
                left_eye: found[6]?,
                right_eye: found[7]?,
            },
        ));
    }
    let find = |name: &str| tree.find_first_child(model, name).ok().flatten();
    Some((
        find(HEAD)?,
        Limbs {
            torso: find(TORSO)?,
            left_arm: find(LEFT_ARM)?,
            right_arm: find(RIGHT_ARM)?,
            left_leg: find(LEFT_LEG)?,
            right_leg: find(RIGHT_LEG)?,
            left_eye: find(LEFT_EYE)?,
            right_eye: find(RIGHT_EYE)?,
        },
    ))
}

impl Limbs {
    /// Every limb part.
    pub fn parts(&self) -> [InstanceId; 7] {
        [
            self.torso,
            self.left_arm,
            self.right_arm,
            self.left_leg,
            self.right_leg,
            self.left_eye,
            self.right_eye,
        ]
    }
}

/// Puts the head and limbs around `root` (facing its yaw) in `pose`.
pub fn pose_rig(tree: &mut InstanceTree, root: InstanceId, head: InstanceId, limbs: &Limbs, pose: Pose) {
    pose_body(tree, &mut Body::default(), root, head, limbs, pose);
}

pub fn pose_body(
    tree: &mut InstanceTree,
    body: &mut Body,
    root: InstanceId,
    head: InstanceId,
    limbs: &Limbs,
    pose: Pose,
) {
    let yaw = upright_yaw(tree.get_vec3(root, Property::Orientation).unwrap_or_default());
    if let Some(plan) = plan_body(tree, body, root, yaw, head, limbs, pose) {
        apply_body(tree, body, root, limbs, plan);
    }
}

pub fn apply_body(tree: &mut InstanceTree, body: &mut Body, root: InstanceId, limbs: &Limbs, plan: Plan) {
    if plan.apply(tree)
        && let Some(model) = tree.parent(root).ok().flatten()
    {
        body.seen = Some(body_state(tree, model, root, limbs));
    }
}

#[allow(clippy::too_many_arguments)]
pub fn plan_body(
    tree: &InstanceTree,
    body: &mut Body,
    root: InstanceId,
    yaw: f32,
    head: InstanceId,
    limbs: &Limbs,
    pose: Pose,
) -> Option<Plan> {
    let at = tree.get_vec3(root, Property::Position)?;
    if body.root != Some(root) {
        *body = Body { root: Some(root), ..Body::default() };
    }
    let model = tree.parent(root).ok().flatten();
    let now = (at, yaw, Pose { settle: false, ..pose });
    let again = body.last == Some(now);
    if again
        && let Some(model) = model
        && body.seen.is_some_and(|seen| seen == body_state(tree, model, root, limbs))
    {
        return None;
    }
    let mut out = Plan::default();
    body.last = Some(now);
    body.seen = None;
    body.scripted = false;
    let turn = Rotation::about_y(yaw.to_radians());
    let anim = pose.anim;
    let legs_of = |a: &playlibre_instance::animation::Pose| {
        let (l, r) = (a.left_leg.swing.to_radians(), a.right_leg.swing.to_radians());
        if l * r < 0.0 { l.abs().min(r.abs()) } else { 0.0 }
    };
    // Walking, the hips drop as the legs spread, so both feet stay down.
    let spread = match &anim {
        _ if pose.sitting => 0.0,
        Some(a) => legs_of(a),
        None => pose.swing,
    };
    let drop = LEG_SIZE.y * (1.0 - spread.cos());
    let at = at + Vec3::new(0.0, anim.map_or(0.0, |a| a.bob) - drop, 0.0);
    // A limb swung forward by `tilt` and out to the side by `roll` (radians).
    let limb = |tilt: f32, roll: f32| Rotation::about_x(tilt) * Rotation::about_z(roll);
    let a = anim.unwrap_or_else(|| walk_pose(pose.swing, pose.sitting));
    let deg = f32::to_radians;
    // Out to the side is +Z turn for the right side, -Z for the left.
    let left_arm = limb(deg(a.left_arm.swing), -deg(a.left_arm.out));
    let mut right_arm = limb(deg(a.right_arm.swing), deg(a.right_arm.out));
    let left_leg = limb(deg(a.left_leg.swing), -deg(a.left_leg.out));
    let right_leg = limb(deg(a.right_leg.swing), deg(a.right_leg.out));
    // A nod tips the head forward, which is back about X for a part above its pivot.
    let neck = Rotation::about_y(deg(a.turn)) * Rotation::about_x(-deg(a.nod));
    if pose.holding && (anim.is_none() || pose.slash > 0.0) {
        right_arm = limb(90f32.to_radians() + pose.slash, 0.0);
    }
    // The torso hangs on the root by its RootJoint, the head and limbs on
    // the torso by their joints: Part1 = Part0 * C0 * Transform * C1⁻¹, with
    // the walk and animations as the Transform, so a script that turns a
    // joint's C0 (or its angle) turns the limb on top of them. A joint a
    // script took out leaves its part where it is.
    let root_cf = CFrame::new(at, turn);
    let settle = pose.settle;
    let hold = |slot, joint, part1| Hold { slot, joint, part1 };
    let root_joint = tree.find_first_child(root, joints::ROOT).ok().flatten();
    let torso = joint_place(
        tree,
        &mut out,
        body,
        hold(0, root_joint, limbs.torso),
        root_cf,
        Rotation::IDENTITY,
        settle,
    );
    let torso_cf = torso.or_else(|| tree.part_cframe(limbs.torso));
    let mut head_cf = None;
    if let Some(torso_cf) = torso_cf {
        let [neck_joint, left_shoulder, right_shoulder, left_hip, right_hip] =
            torso_joints(tree, limbs.torso);
        head_cf = joint_place(tree, &mut out, body, hold(1, neck_joint, head), torso_cf, neck, settle);
        joint_place(tree, &mut out, body, hold(2, left_shoulder, limbs.left_arm), torso_cf, left_arm, settle);
        joint_place(
            tree,
            &mut out,
            body,
            hold(3, right_shoulder, limbs.right_arm),
            torso_cf,
            right_arm,
            settle,
        );
        joint_place(tree, &mut out, body, hold(4, left_hip, limbs.left_leg), torso_cf, left_leg, settle);
        joint_place(tree, &mut out, body, hold(5, right_hip, limbs.right_leg), torso_cf, right_leg, settle);
    }
    if let Some(head_cf) = head_cf.or_else(|| tree.part_cframe(head)) {
        place_eyes(tree, &mut out, head, head_cf, limbs);
    }
    if let Some(model) = model {
        dress(tree, &mut body.hats, &mut body.colored, model, head, limbs, &mut out);
        out.1 = again && !body.scripted;
    }
    Some(out)
}

fn torso_joints(tree: &InstanceTree, torso: InstanceId) -> [Option<InstanceId>; 5] {
    use joints::*;
    let names = [NECK, LEFT_SHOULDER, RIGHT_SHOULDER, LEFT_HIP, RIGHT_HIP];
    let children = tree.children(torso).unwrap_or(&[]);
    if children.len() >= 32 {
        return names.map(|name| tree.find_first_child(torso, name).ok().flatten());
    }
    let mut found = [None; 5];
    for &child in children {
        let slot = match tree.name(child) {
            Ok(NECK) => 0,
            Ok(LEFT_SHOULDER) => 1,
            Ok(RIGHT_SHOULDER) => 2,
            Ok(LEFT_HIP) => 3,
            Ok(RIGHT_HIP) => 4,
            _ => continue,
        };
        found[slot].get_or_insert(child);
    }
    found
}

fn place_eyes(tree: &InstanceTree, out: &mut Plan, head: InstanceId, head_cf: CFrame, limbs: &Limbs) {
    let k = rig_scale(tree, head);
    let turn = out.pose(tree, head).map_or_else(|| head_cf.rot.to_orientation(), |p| p.1);
    let flip = |v: Vec3| Vec3::new(-v.x, v.y, v.z);
    for (eye, at) in [(limbs.left_eye, flip(EYE_AT)), (limbs.right_eye, EYE_AT)] {
        let pos = head_cf.pos + head_cf.rot.apply((at - HEAD_AT) * k);
        out.0.push(Write::Pose(eye, pos, turn));
    }
}

/// How much bigger than usual a body is, by its head: a script can scale a
/// copy of a character (`Model:ScaleTo`), and its eyes and hats then sit
/// that much further from the middle of the head.
fn rig_scale(tree: &InstanceTree, head: InstanceId) -> f32 {
    let k = tree.get_vec3(head, Property::Size).map_or(1.0, |s| s.y / HEAD_SIZE.y);
    if k.is_finite() && k > 0.0 { k } else { 1.0 }
}

pub fn put_on_head(tree: &mut InstanceTree, model: InstanceId) -> Option<Limbs> {
    let (head, limbs) = find_rig(tree, model)?;
    let head_cf = tree.part_cframe(head)?;
    let mut plan = Plan::default();
    place_eyes(tree, &mut plan, head, head_cf, &limbs);
    dress(tree, &mut Vec::new(), &mut None, model, head, &limbs, &mut plan);
    plan.apply(tree);
    Some(limbs)
}

/// Puts the eyes and hats of the body `model` back on its head, and
/// returns them.
pub fn stick_to_head(tree: &mut InstanceTree, model: InstanceId) -> Vec<InstanceId> {
    let Some(limbs) = put_on_head(tree, model) else { return Vec::new() };
    let mut on_head = vec![limbs.left_eye, limbs.right_eye];
    for &accessory in tree.children(model).unwrap_or(&[]) {
        if tree.class(accessory) != Ok(ClassKind::Accessory) {
            continue;
        }
        for &part in tree.children(accessory).unwrap_or(&[]) {
            if matches!(tree.get_attribute(part, names::HEAD_OFFSET), Ok(Some(PropertyValue::Vec3(_)))) {
                on_head.push(part);
            }
        }
    }
    on_head
}

/// The walk (or sitting) as an animation pose, `swing` radians into a stride.
pub fn walk_pose(swing: f32, sitting: bool) -> playlibre_instance::animation::Pose {
    use playlibre_instance::animation::{Limb, Pose};
    let limb = |swing: f32, out: f32| Limb { swing: swing.to_degrees(), out: out.to_degrees() };
    if sitting {
        let (legs, arms) = (90f32.to_radians(), 20f32.to_radians());
        return Pose {
            left_arm: limb(arms, 0.0),
            right_arm: limb(arms, 0.0),
            left_leg: limb(legs, 0.0),
            right_leg: limb(legs, 0.0),
            ..Pose::default()
        };
    }
    let arms = swing * 0.7;
    Pose {
        left_arm: limb(-arms, 0.0),
        right_arm: limb(arms, 0.0),
        left_leg: limb(swing, 0.0),
        right_leg: limb(-swing, 0.0),
        ..Pose::default()
    }
}

/// Radians of stride per stud walked.
pub const STRIDE_PER_STUD: f32 = 0.9;
/// The most radians of stride a second: faster, the legs flicker.
const MOST_STRIDE_RATE: f32 = 30.0;
const MOST_STRIDE_STEP: f32 = 0.7;

/// How far the legs swing from straight down, `phase` radians into a stride.
pub fn swing_for(phase: f32) -> f32 {
    phase.sin() * 0.6
}

/// The stride after moving `moved` studs in `dt` seconds: on while
/// walking, and easing back to standing still once stopped.
pub fn stride_after(stride: f32, moved: f32, dt: f32) -> f32 {
    use std::f32::consts::{PI, TAU};
    if moved > 0.5 * dt {
        return (stride + (moved * STRIDE_PER_STUD).min(MOST_STRIDE_RATE * dt).min(MOST_STRIDE_STEP)) % TAU;
    }
    let rest = (stride / PI).round() * PI;
    let eased = stride + (rest - stride) * (1.0 - (-12.0 * dt).exp());
    if (rest - eased).abs() < 1e-3 { rest % TAU } else { eased }
}

fn same_color(a: Color3, b: Color3) -> bool {
    (a.r - b.r).abs() < 0.01 && (a.g - b.g).abs() < 0.01 && (a.b - b.b).abs() < 0.01
}

/// Where a character on a team of colour `team` should appear: the first
/// spawn location for that team, else the first neutral one, else any.
pub fn spawn_point_for(tree: &InstanceTree, team: Option<Color3>) -> Vec3 {
    spawn_location_for(tree, team)
        .and_then(|id| {
            let pos = tree.get_vec3(id, Property::Position)?;
            let size = tree.get_vec3(id, Property::Size)?;
            Some(pos + Vec3::new(0.0, size.y / 2.0 + BODY_SIZE.y / 2.0 + 0.1, 0.0))
        })
        .unwrap_or(DEFAULT_SPAWN)
}

/// The spawn location a character on a team of colour `team` appears on,
/// if the world has any (see [`spawn_point_for`]).
pub fn spawn_location_for(tree: &InstanceTree, team: Option<Color3>) -> Option<InstanceId> {
    let spawns = tree.descendants_of_class(tree.workspace(), ClassKind::SpawnLocation);
    let neutral = |id: InstanceId| tree.get_bool(id, Property::Neutral) != Some(false);
    let for_team = |id: InstanceId| {
        !neutral(id)
            && team.zip(tree.get_color(id, Property::TeamColor)).is_some_and(|(t, c)| same_color(t, c))
    };
    spawns
        .iter()
        .copied()
        .find(|s| for_team(*s))
        .or_else(|| spawns.iter().copied().find(|s| neutral(*s)))
        .or_else(|| spawns.first().copied())
}

fn set(tree: &mut InstanceTree, id: InstanceId, property: Property, value: PropertyValue) {
    tree.set(id, property, value).expect("character properties are valid");
}

impl Character {
    /// Builds a character in the workspace at the spawn point.
    pub fn spawn(tree: &mut InstanceTree) -> Character {
        Self::spawn_named(tree, names::MODEL)
    }

    /// Like [`spawn`](Self::spawn), with the model called `name` (usually the player's name).
    pub fn spawn_named(tree: &mut InstanceTree, name: &str) -> Character {
        Self::spawn_for_team(tree, name, None)
    }

    /// Like [`spawn_named`](Self::spawn_named), at a spawn for the team with colour `team`.
    pub fn spawn_for_team(tree: &mut InstanceTree, name: &str, team: Option<Color3>) -> Character {
        Self::spawn_dressed(tree, name, team, BodyColors::for_player(0))
    }

    /// Like [`spawn_for_team`](Self::spawn_for_team), with the body coloured `colors`.
    pub fn spawn_dressed(
        tree: &mut InstanceTree,
        name: &str,
        team: Option<Color3>,
        colors: BodyColors,
    ) -> Character {
        let look = Look { colors, ..Look::for_player(0) };
        Self::spawn_wearing(tree, name, team, look)
    }

    /// Like [`spawn_dressed`](Self::spawn_dressed), looking like `look`:
    /// coloured by a body colours object, wearing its hat.
    pub fn spawn_wearing(tree: &mut InstanceTree, name: &str, team: Option<Color3>, look: Look) -> Character {
        let colors = look.worn();
        let at = spawn_point_for(tree, team);
        let ws = tree.workspace();
        let make = |tree: &mut InstanceTree, class, name: &str, parent| {
            let id = tree.create(class, name).expect("character classes are creatable");
            tree.set_parent(id, Some(parent)).expect("fresh instances can be parented");
            id
        };
        let model = make(tree, ClassKind::Model, name, ws);
        let root = make(tree, ClassKind::Part, names::ROOT_PART, model);
        set(tree, root, Property::Size, PropertyValue::Vec3(BODY_SIZE));
        set(tree, root, Property::Position, PropertyValue::Vec3(at));
        // The root is the collision box; the body drawn around it is the rig.
        set(tree, root, Property::Transparency, PropertyValue::Number(1.0));
        set(tree, model, Property::PrimaryPart, PropertyValue::Ref(Some(root)));
        let (head, limbs) = build_rig(tree, model, colors);
        add_joints(tree, root, head, &limbs);
        // The sounds a character makes by itself.
        for (name, sound, volume) in CHARACTER_SOUNDS {
            let id = make(tree, ClassKind::Sound, name, root);
            set(tree, id, Property::SoundId, PropertyValue::String((*sound).into()));
            set(tree, id, Property::Volume, PropertyValue::Number(*volume));
        }
        let humanoid = make(tree, ClassKind::Humanoid, names::HUMANOID, model);
        make(tree, ClassKind::Animator, playlibre_script::names::animation::ANIMATOR, humanoid);
        crate::animate::add_script(tree, model);
        // The body is an R6 one (scripts check this to know which joints to look for).
        let _ = tree.set_extra(humanoid, "RigType", Some(PropertyValue::Number(0.0)));
        // New characters start with the starter player's walk speed and jump power.
        if let Some(starter) = tree.service(ClassKind::StarterPlayer) {
            for (from, to) in [
                (Property::CharacterWalkSpeed, Property::WalkSpeed),
                (Property::CharacterJumpPower, Property::JumpPower),
            ] {
                if let Some(n) = tree.get_number(starter, from) {
                    set(tree, humanoid, to, PropertyValue::Number(n));
                }
            }
            for (from, to) in [
                ("CharacterJumpHeight", "JumpHeight"),
                ("CharacterMaxSlopeAngle", "MaxSlopeAngle"),
                ("CharacterUseJumpPower", "UseJumpPower"),
                ("CharacterBreakJointsOnDeath", "BreakJointsOnDeath"),
                ("AutoJumpEnabled", "AutoJumpEnabled"),
            ] {
                if let Ok(Some(v)) = tree.get_extra(starter, from) {
                    let _ = tree.set_extra(humanoid, to, Some(v));
                }
            }
        }
        add_body_colors(tree, model, &look);
        wear(tree, model, &look);
        let character = Character { model, root, head, humanoid, limbs };
        character.pose(tree, Pose::default());
        character
    }

    /// Changes how the character looks: its body colours and its hat.
    pub fn restyle(&self, tree: &mut InstanceTree, look: Look) {
        let children = tree.children(self.model).map(<[InstanceId]>::to_vec).unwrap_or_default();
        for child in children {
            if matches!(
                tree.class(child),
                Ok(ClassKind::BodyColors | ClassKind::Accessory | ClassKind::Shirt | ClassKind::Pants)
            ) {
                let _ = tree.destroy(child);
            }
        }
        add_body_colors(tree, self.model, &look);
        wear(tree, self.model, &look);
        self.pose(tree, Pose::default());
    }

    /// The character a model made by [`spawn_dressed`](Self::spawn_dressed)
    /// is, found by its parts' names (as on a computer that was sent it).
    pub fn from_model(tree: &InstanceTree, model: InstanceId) -> Option<Character> {
        let root = tree.find_first_child(model, names::ROOT_PART).ok().flatten()?;
        let humanoid = tree.find_first_child_of_class(model, ClassKind::Humanoid).ok().flatten()?;
        let (head, limbs) = find_rig(tree, model)?;
        Some(Character { model, root, head, humanoid, limbs })
    }

    /// Puts the body around the root in `pose`.
    pub fn pose(&self, tree: &mut InstanceTree, pose: Pose) {
        pose_rig(tree, self.root, self.head, &self.limbs, pose);
    }

    pub fn pose_with(&self, tree: &mut InstanceTree, body: &mut Body, pose: Pose) {
        pose_body(tree, body, self.root, self.head, &self.limbs, pose);
    }

    /// Whether the character has died: no health left, or a script took it apart.
    pub fn is_dead(&self, tree: &InstanceTree) -> bool {
        let gone = |id| !tree.exists(id) || tree.is_destroyed(id).unwrap_or(true);
        let detached = |id| !tree.is_descendant_of(id, tree.workspace()).unwrap_or(false);
        gone(self.root)
            || detached(self.root)
            || gone(self.humanoid)
            || tree.get_number(self.humanoid, Property::Health).is_some_and(|h| h <= 0.0)
            || tree
                .get_vec3(self.root, Property::Position)
                .is_some_and(|p| p.y < crate::physics::fallen_parts_height(tree))
    }

    /// Turns input into velocity. Call before [`Physics::step`].
    pub fn drive(&self, tree: &InstanceTree, physics: &mut Physics, input: CharacterInput, dt: f32) {
        drive(tree, physics, self.root, self.humanoid, input, dt);
    }

    /// Whether it has something under its feet. Physics doesn't move an
    /// anchored character, so what it stands on is looked for.
    pub(crate) fn stands(&self, tree: &InstanceTree, physics: &Physics) -> bool {
        physics.is_grounded(self.root)
            || tree.get_bool(self.root, Property::Anchored) == Some(true)
                && floor_material(tree, physics, self.model, self.root).is_some()
    }

    /// Tells scripts whether the character is climbing or swimming (for
    /// its humanoid's state and events). Call after [`Character::drive`].
    pub fn share_moving(&self, tree: &mut InstanceTree, physics: &Physics) {
        let moving = if physics.is_climbing(self.root) {
            Some(names::CLIMBING)
        } else if physics.is_in_water(self.root) {
            Some(names::SWIMMING)
        } else {
            None
        };
        let now = tree.extra_text(self.humanoid, names::MOVING).map(str::to_owned);
        if now.as_deref() != moving {
            let _ = tree.set_extra(
                self.humanoid,
                names::MOVING,
                moving.map(|m| PropertyValue::String(m.to_owned())),
            );
        }
        let floor = if physics.is_in_water(self.root) {
            Material::Water
        } else if self.stands(tree, physics) {
            physics.floor_of(self.root, || {
                floor_material(tree, physics, self.model, self.root).unwrap_or(Material::Air)
            })
        } else {
            Material::Air
        };
        let floor = Some(PropertyValue::Enum(EnumValue::Material(floor)));
        if tree.get_extra(self.humanoid, "FloorMaterial").ok().flatten() != floor {
            let _ = tree.set_extra(self.humanoid, "FloorMaterial", floor);
        }
    }

    /// Keeps the body on the root, as it was last posed. Call after
    /// [`Physics::step`]; the session poses it properly later in the frame.
    pub fn follow(&self, tree: &mut InstanceTree, body: &mut Body) {
        self.stand_up(tree);
        let pose = Pose { settle: true, ..body.pose(self.root) };
        self.pose_with(tree, body, pose);
    }

    /// Turns a tipped root (a script's CFrame, say) back upright, facing
    /// the way it faced, unless the humanoid stands on its platform.
    pub fn stand_up(&self, tree: &mut InstanceTree) {
        let Some(o) = tree.get_vec3(self.root, Property::Orientation) else { return };
        if (o.x == 0.0 && o.z == 0.0) || platform_standing(tree, self.humanoid) {
            return;
        }
        let _ = tree.set(
            self.root,
            Property::Orientation,
            PropertyValue::Vec3(Vec3::new(0.0, upright_yaw(o), 0.0)),
        );
    }
}

/// What the character stands on: the material of the part or terrain
/// right under its root.
fn floor_material(
    tree: &InstanceTree,
    physics: &Physics,
    model: InstanceId,
    root: InstanceId,
) -> Option<Material> {
    let pos = tree.get_vec3(root, Property::Position)?;
    let reach = tree.get_vec3(root, Property::Size).map_or(1.0, |s| s.y * 0.5) + 4.0;
    let hit = physics.raycast(tree, pos, Vec3::new(0.0, -reach, 0.0), |id| {
        id != model && !tree.is_descendant_of(id, model).unwrap_or(false)
    })?;
    if Some(hit.part) == tree.terrain() {
        let (x, y, z) = playlibre_instance::voxels::cell_at(hit.position - hit.normal * 0.5);
        return tree.voxels(hit.part).ok()?.get(x, y, z);
    }
    match tree.get_enum(hit.part, Property::Material) {
        Some(EnumValue::Material(m)) => Some(m),
        _ => Some(Material::Plastic),
    }
}

/// How fast swimmers rise holding Space, and drift up otherwise (studs a second).
const SWIM_UP: f32 = 10.0;
/// How fast swimmers go, for each stud a second they walk.
const SWIM_SPEED: f32 = 0.75;
const FLOAT_UP: f32 = 2.0;

/// How quickly a walker speeds up, slows down or changes direction, on the
/// ground and in the air (studs a second, each second): from standing to
/// full walking speed in a few hundredths of a second, so it feels snappy
/// without starting and stopping with a jolt.
const GROUND_GRIP: f32 = 320.0;
const AIR_GRIP: f32 = 160.0;

/// How quickly characters turn to face where they walk (per second).
pub const TURN_RATE: f32 = 14.0;

/// A yaw (in degrees) turned part of the way from `from` towards `to`,
/// the short way round: most of a half turn takes about a fifth of a
/// second, like turning on the spot.
pub fn turn_toward(from: f32, to: f32, dt: f32) -> f32 {
    let diff = (to - from + 180.0).rem_euclid(360.0) - 180.0;
    if diff.abs() < 0.5 {
        return to;
    }
    let step = diff * (1.0 - (-TURN_RATE * dt).exp());
    let turned = from + step;
    // Keep it in -180..180 so it never grows without end.
    (turned + 180.0).rem_euclid(360.0) - 180.0
}

/// The yaw (in degrees) that faces along `dir`.
pub fn yaw_of(dir: Vec3) -> f32 {
    (-dir.x).atan2(-dir.z).to_degrees()
}

/// The way something turned to `orientation` faces along the ground, even
/// tipped over or looking straight up or down.
pub fn upright_yaw(orientation: Vec3) -> f32 {
    if orientation.x == 0.0 && orientation.z == 0.0 {
        return orientation.y;
    }
    let turn = Rotation::from_orientation(orientation);
    let look = turn.apply(Vec3::new(0.0, 0.0, -1.0));
    if look.x * look.x + look.z * look.z > 1e-4 {
        return yaw_of(look);
    }
    let up = turn.apply(Vec3::new(0.0, 1.0, 0.0));
    yaw_of(if look.y > 0.0 { Vec3::new(-up.x, 0.0, -up.z) } else { up })
}

/// A humanoid setting playlibre keeps by its script name (one scripts set,
/// or one from a file), or `default` when it hasn't been set.
fn kept_bool(tree: &InstanceTree, humanoid: InstanceId, name: &str, default: bool) -> bool {
    tree.extra_bool(humanoid, name).unwrap_or(default)
}

fn kept_number(tree: &InstanceTree, humanoid: InstanceId, name: &str) -> Option<f32> {
    tree.extra_number(humanoid, name).map(|n| n as f32)
}

/// Whether a humanoid turns to face the way it walks (`AutoRotate`, on
/// unless a script turns it off, as shift-lock and vehicle scripts do).
pub fn auto_rotates(tree: &InstanceTree, humanoid: InstanceId) -> bool {
    kept_bool(tree, humanoid, "AutoRotate", true)
}

/// Whether a humanoid stands on its platform (`PlatformStand`): it neither
/// walks nor jumps by itself, so a vehicle or a ragdoll script moves it.
pub fn platform_standing(tree: &InstanceTree, humanoid: InstanceId) -> bool {
    kept_bool(tree, humanoid, "PlatformStand", false)
}

/// How fast a humanoid leaves the ground when it jumps: its JumpPower, or,
/// once a script turns UseJumpPower off, fast enough to rise JumpHeight
/// studs under the workspace's gravity.
pub fn jump_speed(tree: &InstanceTree, humanoid: InstanceId) -> f32 {
    let power = tree.get_number(humanoid, Property::JumpPower).unwrap_or(50.0) as f32;
    if kept_bool(tree, humanoid, "UseJumpPower", true) {
        return power;
    }
    let height = kept_number(tree, humanoid, "JumpHeight").unwrap_or(7.2).max(0.0);
    let gravity = tree
        .get_number(tree.workspace(), Property::Gravity)
        .map_or(crate::physics::GRAVITY, |g| g as f32)
        .max(0.0);
    (2.0 * gravity * height).sqrt()
}

/// How fast characters climb, as a share of their walk speed.
const CLIMB_SHARE: f32 = 0.7;

/// Climbing a truss: a character walking into one goes up it, hangs on when
/// the keys are let go, and leaps off backwards with Space. The top of the
/// truss lets go once the feet are above it, and the walk carries the
/// character on over the top. True while climbing (`v` is then its new
/// velocity).
fn climb(
    tree: &InstanceTree,
    physics: &mut Physics,
    root: InstanceId,
    dir: Vec3,
    jump: bool,
    walk: f32,
    v: &mut Vec3,
) -> bool {
    let Some(pos) = tree.get_vec3(root, Property::Position) else { return false };
    let reach = Vec3::new(1.5, 2.5, 1.5);
    let truss = physics
        .climbable_near(tree, pos - reach, pos + reach)
        // Only while some of it is still above the feet.
        .filter(|(_, hi)| hi.y > pos.y - 2.5);
    let Some((lo, hi)) = truss else {
        physics.set_climbing(root, false);
        return false;
    };
    let nearest =
        Vec3::new(crate::clamp_lenient(pos.x, lo.x, hi.x), pos.y, crate::clamp_lenient(pos.z, lo.z, hi.z));
    let toward = Vec3::new(nearest.x - pos.x, 0.0, nearest.z - pos.z).normalize_or_zero();
    let pressing = dir.length() > 0.1 && (toward == Vec3::ZERO || dir.normalize_or_zero().dot(toward) > 0.3);
    let holding = physics.is_climbing(root);
    if jump && holding {
        // Leap off, away from the truss.
        *v = Vec3::new(-toward.x * walk, walk * 1.5, -toward.z * walk);
        physics.set_climbing(root, false);
        return true;
    }
    let away = dir.length() > 0.1 && dir.normalize_or_zero().dot(toward) < -0.3;
    if !(pressing || holding && !away) {
        physics.set_climbing(root, false);
        return false;
    }
    physics.set_climbing(root, true);
    let up = if pressing { walk * CLIMB_SHARE } else { 0.0 };
    *v = Vec3::new(dir.x * walk * 0.5, up, dir.z * walk * 0.5);
    true
}

/// Moves any humanoid's root part: walking at its walk speed in the input's
/// direction, and jumping when on the ground.
pub fn drive(
    tree: &InstanceTree,
    physics: &mut Physics,
    root: InstanceId,
    humanoid: InstanceId,
    mut input: CharacterInput,
    dt: f32,
) {
    if platform_standing(tree, humanoid) {
        input.move_dir = Vec3::ZERO;
        input.jump = false;
    }
    if kept_bool(tree, humanoid, "playlibre.no_jump", false) {
        input.jump = false;
    }
    {
        let walk = tree.get_number(humanoid, Property::WalkSpeed).unwrap_or(16.0) as f32;
        let jump = jump_speed(tree, humanoid);
        let mut dir = Vec3::new(input.move_dir.x, 0.0, input.move_dir.z);
        if dir.length() > 1.0 {
            dir = dir.normalize_or_zero();
        }
        let mut v = physics.velocity(root);
        if physics.is_in_water(root) && !kept_bool(tree, humanoid, "playlibre.no_swim", false) {
            // Swimming: a little slower, and where the camera looks, so
            // looking down while swimming forward dives. Swimmers left
            // alone drift up to the top and tread water there; Space swims
            // up faster, and at the top leaps out (onto a bank, say).
            let swim = walk * SWIM_SPEED;
            let moving = dir.length();
            let tilt = input.move_dir.y.clamp(-1.0, 1.0) * moving.min(1.0);
            let level = (1.0 - tilt * tilt).max(0.0).sqrt();
            v.x = dir.x * swim * level;
            v.z = dir.z * swim * level;
            let head = tree.get_vec3(root, Property::Position).map(|p| p + Vec3::new(0.0, 1.5, 0.0));
            let surfacing = head.is_some_and(|h| !physics.water_at(tree, h));
            v.y = match (input.jump, surfacing) {
                (true, true) => jump * 0.8,
                (true, false) => SWIM_UP,
                // At the top, swimming up stays at the top.
                (false, true) => (tilt * swim).min(0.0),
                (false, false) if tilt.abs() > 0.05 => tilt * swim,
                (false, false) => FLOAT_UP,
            };
            physics.set_velocity(root, v);
            return;
        }
        if !kept_bool(tree, humanoid, "playlibre.no_climb", false)
            && climb(tree, physics, root, dir, input.jump, walk, &mut v)
        {
            physics.set_velocity(root, v);
            return;
        }
        let ground = physics.ground_velocity(root);
        let (want_x, want_z) = (dir.x * walk + ground.x, dir.z * walk + ground.z);
        let flung = (v.x * v.x + v.z * v.z).sqrt() > walk + 1.0;
        if flung && !physics.is_grounded(root) {
            // Thrown by something (a launch pad, an explosion): keep the
            // momentum in the air, steering only a little.
            // (The same amount a second at any frame rate.)
            let k = 1.0 - 0.97f32.powf(dt.max(0.0) * 60.0);
            v.x += (want_x - v.x) * k;
            v.z += (want_z - v.z) * k;
        } else {
            let grip = if physics.is_grounded(root) { GROUND_GRIP } else { AIR_GRIP };
            let (dx, dz) = (want_x - v.x, want_z - v.z);
            let gap = (dx * dx + dz * dz).sqrt();
            let most = if dt > 0.0 { grip * dt } else { f32::INFINITY };
            let k = if gap > most { most / gap } else { 1.0 };
            v.x += dx * k;
            v.z += dz * k;
        }
        if input.jump && physics.is_grounded(root) {
            v.y = jump;
        }
        physics.set_velocity(root, v);
    }
}

/// The humanoid whose neck a move broke, if it did: `id` (a Neck joint, or
/// a head) left the body it was in (`old_parent` held it), and that body's
/// humanoid needs its neck (RequiresNeck, on unless a script or the place
/// turned it off) and still lives.
pub fn neck_broken_by(tree: &InstanceTree, id: InstanceId, old_parent: InstanceId) -> Option<InstanceId> {
    let class = tree.class(id).ok()?;
    let model = match tree.name(id).ok()? {
        n if n == names::NECK && class == ClassKind::Motor6D => tree.parent(old_parent).ok().flatten()?,
        n if n == names::HEAD && class.is_physical() => old_parent,
        _ => return None,
    };
    // Moved about inside the body, it still holds.
    if !tree.is_destroyed(id).unwrap_or(true) && tree.is_descendant_of(id, model).unwrap_or(false) {
        return None;
    }
    let humanoid = tree.find_first_child_of_class(model, ClassKind::Humanoid).ok().flatten()?;
    if tree.extra_bool(humanoid, names::REQUIRES_NECK) == Some(false) {
        return None;
    }
    tree.get_number(humanoid, Property::Health).filter(|h| *h > 0.0)?;
    Some(humanoid)
}

/// Whether a dead body stays in one piece: its humanoid's
/// BreakJointsOnDeath was turned off.
fn keeps_joints(tree: &InstanceTree, model: InstanceId) -> bool {
    tree.find_first_child_of_class(model, ClassKind::Humanoid)
        .ok()
        .flatten()
        .is_some_and(|h| tree.extra_bool(h, names::BREAK_JOINTS_ON_DEATH) == Some(false))
}

/// How far a humanoid's CameraOffset moves the camera's focus, turned with
/// the root part (zero when none was set).
pub fn camera_offset(tree: &InstanceTree, humanoid: InstanceId, root: InstanceId) -> Vec3 {
    match tree.get_extra(humanoid, names::CAMERA_OFFSET) {
        Ok(Some(PropertyValue::Vec3(v))) if v.x.is_finite() && v.y.is_finite() && v.z.is_finite() => {
            let turn = tree.turn(root);
            turn.apply(v)
        }
        _ => Vec3::ZERO,
    }
}

/// Turns a dead character (or any rigged model) into a ragdoll: each joint
/// of its body becomes a ball socket that only bends so far, and the body
/// slumps to the ground under its own weight, the way it was going or
/// backwards. Eyes and hats stay stuck to the head. The root part is held
/// still and stops colliding, so the body falls freely. With
/// BreakJointsOnDeath off, the body stays stiff and topples over as a
/// whole. Returns the pieces.
pub fn fall_apart(
    tree: &mut InstanceTree,
    physics: &mut crate::physics::Physics,
    model: InstanceId,
) -> Vec<InstanceId> {
    let Some((head, limbs)) = find_rig(tree, model) else { return Vec::new() };
    let root = tree.find_first_child(model, names::ROOT_PART).ok().flatten();
    let carried = root.map(|r| physics.velocity(r)).unwrap_or_default();
    if let Some(root) = root {
        set(tree, root, Property::Anchored, PropertyValue::Bool(true));
        set(tree, root, Property::CanCollide, PropertyValue::Bool(false));
    }
    // What stays on the head: the eyes, and every accessory's parts.
    let mut stuck = vec![limbs.left_eye, limbs.right_eye];
    for child in tree.children(model).map(|c| c.to_vec()).unwrap_or_default() {
        if tree.class(child) == Ok(ClassKind::Accessory) {
            stuck.extend(tree.descendants_of_class(child, ClassKind::Part));
        }
    }
    let together = keeps_joints(tree, model);
    let pieces = [head, limbs.torso, limbs.left_arm, limbs.right_arm, limbs.left_leg, limbs.right_leg];
    let facing = tree.get_vec3(limbs.torso, Property::Orientation).unwrap_or_default();
    let turn = Rotation::from_orientation(facing);
    let moving = Vec3::new(carried.x, 0.0, carried.z);
    let back =
        if moving.length() > 1.0 { moving.normalize_or_zero() } else { turn.apply(Vec3::new(0.0, 0.0, 1.0)) };
    let side = Vec3::new(0.0, 1.0, 0.0).cross(back);
    for &piece in &pieces {
        set(tree, piece, Property::Anchored, PropertyValue::Bool(false));
        set(tree, piece, Property::CanCollide, PropertyValue::Bool(true));
    }
    if together {
        for &piece in &pieces {
            if piece != limbs.torso {
                weld(tree, limbs.torso, piece, "Together");
            }
        }
    } else {
        if let Some(root) = root
            && let Ok(Some(joint)) = tree.find_first_child(root, joints::ROOT)
            && tree.class(joint) == Ok(ClassKind::Motor6D)
        {
            let _ = tree.destroy(joint);
        }
        for name in joints::ALL {
            if let Ok(Some(joint)) = tree.find_first_child(limbs.torso, name)
                && tree.class(joint) == Ok(ClassKind::Motor6D)
            {
                socket(tree, joint, name);
                let _ = tree.destroy(joint);
            }
        }
    }
    for &piece in &pieces {
        physics.set_velocity(piece, carried);
    }
    physics.set_velocity(limbs.torso, carried + back * 2.0);
    physics.set_angular_velocity(limbs.torso, side * 2.5);
    stick(tree, head, &stuck);
    pieces.to_vec()
}

/// Puts a ball socket where a body joint was, bending as far as that joint
/// would: (cone, twist) in degrees.
fn socket(tree: &mut InstanceTree, joint: InstanceId, name: &str) {
    use playlibre_script::names::constraint as c;
    let (cone, twist) = match name {
        joints::NECK => (35.0, 50.0),
        joints::LEFT_SHOULDER | joints::RIGHT_SHOULDER => (90.0, 40.0),
        joints::LEFT_HIP | joints::RIGHT_HIP => (60.0, 15.0),
        _ => return,
    };
    let (Some(part0), Some(part1)) =
        (tree.get_ref(joint, Property::Part0), tree.get_ref(joint, Property::Part1))
    else {
        return;
    };
    let at0 = tree.get_vec3(joint, Property::C0Position).unwrap_or_default();
    let at1 = tree.get_vec3(joint, Property::C1Position).unwrap_or_default();
    let up = if name == joints::NECK { 1.0 } else { -1.0 };
    let along =
        Rotation { x: Vec3::new(0.0, up, 0.0), y: Vec3::new(-up, 0.0, 0.0), z: Vec3::new(0.0, 0.0, 1.0) };
    let attach = |tree: &mut InstanceTree, part: InstanceId, at: Vec3| {
        let a = tree.create(ClassKind::Attachment, format!("{name}Attachment")).ok()?;
        set(tree, a, Property::Position, PropertyValue::Vec3(at));
        set(tree, a, Property::Orientation, PropertyValue::Vec3(along.to_orientation()));
        tree.set_parent(a, Some(part)).ok()?;
        Some(a)
    };
    let (Some(a0), Some(a1)) = (attach(tree, part0, at0), attach(tree, part1, at1)) else { return };
    let Ok(ball) = tree.create(ClassKind::BallSocketConstraint, format!("{name}Socket")) else { return };
    set(tree, ball, Property::Attachment0, PropertyValue::Ref(Some(a0)));
    set(tree, ball, Property::Attachment1, PropertyValue::Ref(Some(a1)));
    for (key, value) in [
        (c::LIMITS_ENABLED, PropertyValue::Bool(true)),
        (c::UPPER_ANGLE, PropertyValue::Number(cone)),
        (c::TWIST_LIMITS_ENABLED, PropertyValue::Bool(true)),
        (c::TWIST_LOWER_ANGLE, PropertyValue::Number(-twist)),
        (c::TWIST_UPPER_ANGLE, PropertyValue::Number(twist)),
    ] {
        let _ = tree.set_extra(ball, key, Some(value));
    }
    let _ = tree.set_parent(ball, Some(part0));
}

/// Welds `part` to `to` (the weld kept in `to`).
fn weld(tree: &mut InstanceTree, to: InstanceId, part: InstanceId, name: &str) {
    if let Ok(weld) = tree.create(ClassKind::WeldConstraint, name) {
        set(tree, weld, Property::Part0, PropertyValue::Ref(Some(to)));
        set(tree, weld, Property::Part1, PropertyValue::Ref(Some(part)));
        let _ = tree.set_parent(weld, Some(to));
    }
}

/// Keeps the eyes and hats on a falling head.
fn stick(tree: &mut InstanceTree, head: InstanceId, stuck: &[InstanceId]) {
    for &part in stuck {
        set(tree, part, Property::Anchored, PropertyValue::Bool(false));
        set(tree, part, Property::CanCollide, PropertyValue::Bool(false));
        weld(tree, head, part, "Stuck");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use playlibre_instance::PartShape;

    #[test]
    fn a_tipped_root_still_faces_its_way_and_stands_up() {
        for yaw in [-170.0f32, -90.0, 0.0, 45.0, 135.0, 180.0] {
            for tilt in [0.0f32, 30.0, 89.999, 90.0, -90.0, -89.99, 170.0] {
                let o = Rotation::about_y(yaw.to_radians()) * Rotation::about_x(tilt.to_radians());
                let got = upright_yaw(o.to_orientation());
                let off = (got - yaw + 180.0).rem_euclid(360.0) - 180.0;
                let off = if tilt.abs() > 90.0 { (off.abs() - 180.0).abs() } else { off.abs() };
                assert!(off < 0.5, "yaw {yaw} tilt {tilt}: {got}");
            }
        }
        let mut tree = InstanceTree::new();
        let c = Character::spawn_wearing(&mut tree, "P", None, Look::for_player(1));
        let tipped = Rotation::about_y(0.5) * Rotation::about_x(90f32.to_radians()) * Rotation::about_z(1.0);
        tree.set(c.root, Property::Orientation, PropertyValue::Vec3(tipped.to_orientation())).unwrap();
        c.follow(&mut tree, &mut Body::default());
        let o = tree.get_vec3(c.root, Property::Orientation).unwrap();
        assert!(o.x == 0.0 && o.z == 0.0, "{o:?}");
    }

    #[test]
    fn legs_never_swing_faster_than_they_can_be_seen() {
        let fast = stride_after(0.0, 200.0 / 30.0, 1.0 / 30.0);
        assert!(fast <= MOST_STRIDE_RATE / 30.0 + 1e-4, "{fast}");
        let walk = stride_after(0.0, 16.0 / 60.0, 1.0 / 60.0);
        assert!((walk - 16.0 / 60.0 * STRIDE_PER_STUD).abs() < 1e-4);
        let slow = stride_after(0.0, 26.0 / 15.0, 1.0 / 15.0);
        assert!(slow <= MOST_STRIDE_STEP + 1e-4, "{slow}");
    }

    #[test]
    fn a_thrown_character_keeps_as_much_speed_at_any_frame_rate() {
        let speed_after = |fps: u32| {
            let mut tree = InstanceTree::new();
            let c = Character::spawn(&mut tree);
            let mut physics = Physics::default();
            physics.set_velocity(c.root, Vec3::new(200.0, 0.0, 0.0));
            for _ in 0..fps / 2 {
                c.drive(&tree, &mut physics, CharacterInput::default(), 1.0 / fps as f32);
            }
            physics.velocity(c.root).x
        };
        let slow = speed_after(60);
        assert!((speed_after(480) - slow).abs() < 0.5 && slow > 50.0, "{slow} {}", speed_after(480));
    }

    #[test]
    fn pictures_draw_the_parts_a_character_is_made_of() {
        let mut look = Look::for_player(2);
        look.hat = Hat::Crown;
        let mut tree = InstanceTree::new();
        let c = Character::spawn_wearing(&mut tree, "P", None, look.clone());
        let hips = tree.get_vec3(c.root, Property::Position).unwrap();
        let mut parts: Vec<_> = tree
            .descendants(c.model)
            .unwrap()
            .into_iter()
            .filter(|&id| id != c.root && tree.class(id) == Ok(ClassKind::Part))
            .collect();
        parts.retain(|&id| tree.get_number(id, Property::Transparency).unwrap_or(0.0) < 1.0);
        let pieces = playlibre_avatar::pieces(&look);
        assert_eq!(parts.len(), pieces.len());
        let near = |a: Vec3, b: Vec3| (a - b).length() < 1e-3;
        for piece in &pieces {
            let found = parts.iter().any(|&id| {
                near(tree.get_vec3(id, Property::Position).unwrap() - hips, piece.pos)
                    && near(tree.get_vec3(id, Property::Size).unwrap(), piece.size)
                    && near(
                        tree.get_vec3(id, Property::Orientation).unwrap_or_default(),
                        piece.rot.to_orientation(),
                    )
                    && tree.get_color(id, Property::Color) == Some(piece.color)
            });
            assert!(found, "{piece:?}");
        }
    }

    #[test]
    fn the_avatar_file_has_every_hat() {
        let a = avatar();
        assert_eq!(a.skins.len(), 8);
        assert_eq!(a.clothes.len(), 16);
        assert_eq!(Hat::Cap.parts()[1].name, "Brim");
        assert_eq!(Hat::Antenna.parts()[1].shape, PartShape::Ball);
        assert!(Hat::None.parts().is_empty());
    }

    #[test]
    fn turning_goes_the_short_way_and_takes_a_moment() {
        // From facing 170 degrees to -170: twenty degrees, through 180, not 340 back.
        let one = turn_toward(170.0, -170.0, 1.0 / 60.0);
        assert!(!(-170.0..=170.0).contains(&one), "{one}");
        // A half turn is mostly done in a fifth of a second, and done in half a second.
        let mut yaw = 0.0;
        for _ in 0..12 {
            yaw = turn_toward(yaw, 179.0, 1.0 / 60.0);
        }
        assert!(yaw > 120.0 && yaw < 179.0, "{yaw}");
        for _ in 0..30 {
            yaw = turn_toward(yaw, 179.0, 1.0 / 60.0);
        }
        assert_eq!(yaw, 179.0);
        assert_eq!(yaw_of(Vec3::new(0.0, 0.0, -1.0)), 0.0);
    }
}
