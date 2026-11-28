//! The player's character: a model in the workspace that scripts can see,
//! moved by input instead of by physics forces.

use playlibre_instance::{
    CFrame, ClassKind, Color3, EnumValue, InstanceId, InstanceTree, Material, Property, PropertyValue,
    Rotation, Vec3,
};
use playlibre_script::names::character as names;

use crate::physics::Physics;
pub use playlibre_avatar::{
    ARM_SIZE, ARM_TOP, Avatar, Body, BodyColors, Clothing, CustomHat, EYE_AT, EYE_SIZE, HEAD_AT, HEAD_SIZE,
    HIP, Hat, HatPart, HatPiece, LEG_SIZE, Limb, Look, NECK, SHOULDER, TORSO_AT, TORSO_SIZE, Worn, avatar,
    color,
};

/// The size of the character's collision box.
pub const BODY_SIZE: Vec3 = Vec3::new(2.0, 4.0, 1.5);
const DEFAULT_SPAWN: Vec3 = Vec3::new(0.0, 10.0, 0.0);

/// What the player is asking the character to do this frame.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct CharacterInput {
    /// Desired direction in world space. Y is ignored; length is clamped to 1.
    pub move_dir: Vec3,
    pub jump: bool,
    /// The forward (1) and back (-1) keys, for driving a vehicle seat.
    pub throttle: f32,
    /// The right (1) and left (-1) keys, for driving a vehicle seat.
    pub steer: f32,
    /// The way to face (yaw, in degrees), in first person.
    pub face: Option<f32>,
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

/// Colours the head and limbs from the model's body colours, and puts
/// its accessories' parts on the head, turned the way it is.
fn dress(tree: &mut InstanceTree, model: InstanceId, head: InstanceId, limbs: &Limbs) {
    let Ok(children) = tree.children(model).map(<[InstanceId]>::to_vec) else { return };
    for child in children {
        match tree.class(child) {
            Ok(ClassKind::BodyColors) => {
                for (property, part) in [
                    (Property::HeadColor, head),
                    (Property::TorsoColor, limbs.torso),
                    (Property::LeftArmColor, limbs.left_arm),
                    (Property::RightArmColor, limbs.right_arm),
                    (Property::LeftLegColor, limbs.left_leg),
                    (Property::RightLegColor, limbs.right_leg),
                ] {
                    if let Some(color) = tree.get_color(child, property)
                        && tree.get_color(part, Property::Color) != Some(color)
                    {
                        let _ = tree.set(part, Property::Color, PropertyValue::Color3(color));
                    }
                }
            }
            Ok(ClassKind::Accessory) => {
                let Some(at) = tree.get_vec3(head, Property::Position) else { continue };
                let turn = Rotation::from_orientation(
                    tree.get_vec3(head, Property::Orientation).unwrap_or_default(),
                );
                let parts = tree.children(child).map(<[InstanceId]>::to_vec).unwrap_or_default();
                for part in parts {
                    let attribute = |name| match tree.get_attribute(part, name) {
                        Ok(Some(PropertyValue::Vec3(v))) => Some(v),
                        _ => None,
                    };
                    let Some(offset) = attribute(names::HEAD_OFFSET) else { continue };
                    let tilt = attribute(names::HEAD_ORIENTATION).unwrap_or_default();
                    let pos = at + turn.apply(offset);
                    let orientation = (turn * Rotation::from_orientation(tilt)).to_orientation();
                    if tree.get_vec3(part, Property::Position) != Some(pos) {
                        let _ = tree.set(part, Property::Position, PropertyValue::Vec3(pos));
                    }
                    if tree.get_vec3(part, Property::Orientation) != Some(orientation) {
                        let _ = tree.set(part, Property::Orientation, PropertyValue::Vec3(orientation));
                    }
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
    /// What the animations playing on it say, and whether they move the
    /// legs too (if not, the legs walk as usual).
    pub anim: Option<(playlibre_instance::animation::Pose, bool)>,
}

/// Adds a head and limbs to `model`, coloured `colors`. Returns the head
/// and the limbs; place them with [`pose_rig`].
pub fn build_rig(tree: &mut InstanceTree, model: InstanceId, colors: Worn) -> (InstanceId, Limbs) {
    build_body(tree, model, colors, Body::Classic)
}

/// Like [`build_rig`], shaped as `body`.
pub fn build_body(
    tree: &mut InstanceTree,
    model: InstanceId,
    colors: Worn,
    body: Body,
) -> (InstanceId, Limbs) {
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
    if body != Body::Classic {
        shape_body(tree, head, &limbs, body);
    }
    (head, limbs)
}

const LIMB_OFFSET: &str = "LimbOffset";
const LIMB_ORIENTATION: &str = "LimbOrientation";
const TINT: &str = "Tint";

fn limb_part(head: InstanceId, limbs: &Limbs, limb: Limb) -> InstanceId {
    match limb {
        Limb::Head => head,
        Limb::Torso => limbs.torso,
        Limb::LeftArm => limbs.left_arm,
        Limb::RightArm => limbs.right_arm,
        Limb::LeftLeg => limbs.left_leg,
        Limb::RightLeg => limbs.right_leg,
    }
}

fn limb_name(limb: Limb) -> &'static str {
    use part_names::*;
    match limb {
        Limb::Head => HEAD,
        Limb::Torso => TORSO,
        Limb::LeftArm => LEFT_ARM,
        Limb::RightArm => RIGHT_ARM,
        Limb::LeftLeg => LEFT_LEG,
        Limb::RightLeg => RIGHT_LEG,
    }
}

/// The parts on `part` that move with it.
fn details_on(tree: &InstanceTree, part: InstanceId) -> Vec<InstanceId> {
    let Ok(children) = tree.children(part) else { return Vec::new() };
    children
        .iter()
        .copied()
        .filter(|c| matches!(tree.get_attribute(*c, LIMB_OFFSET), Ok(Some(PropertyValue::Vec3(_)))))
        .collect()
}

/// Which body a rig is shaped as.
pub fn body_of(tree: &InstanceTree, limbs: &Limbs) -> Body {
    if details_on(tree, limbs.torso).is_empty() { Body::Classic } else { Body::Brick }
}

/// Reshapes a rig as `body`: its parts' sizes, and the parts that ride on them.
pub fn shape_body(tree: &mut InstanceTree, head: InstanceId, limbs: &Limbs, body: Body) {
    let frame = body.frame();
    for limb in Limb::ALL {
        let part = limb_part(head, limbs, limb);
        for old in details_on(tree, part) {
            let _ = tree.destroy(old);
        }
    }
    for (part, size) in [
        (head, frame.head),
        (limbs.torso, frame.torso),
        (limbs.left_arm, frame.arm),
        (limbs.right_arm, frame.arm),
        (limbs.left_leg, frame.leg),
        (limbs.right_leg, frame.leg),
        (limbs.left_eye, frame.eye),
        (limbs.right_eye, frame.eye),
    ] {
        set(tree, part, Property::Size, PropertyValue::Vec3(size));
    }
    let eye = (body != Body::Classic).then(|| frame.eye_at - HEAD_AT);
    let flip = |v: Vec3| Vec3::new(-v.x, v.y, v.z);
    let _ = tree.set_attribute(limbs.right_eye, names::HEAD_OFFSET, eye.map(PropertyValue::Vec3));
    let _ = tree.set_attribute(limbs.left_eye, names::HEAD_OFFSET, eye.map(|e| PropertyValue::Vec3(flip(e))));
    for d in frame.details {
        let on = limb_part(head, limbs, d.on);
        let Ok(id) = tree.create(ClassKind::Part, d.name) else { continue };
        set(tree, id, Property::Size, PropertyValue::Vec3(d.size));
        set(tree, id, Property::Shape, PropertyValue::Enum(EnumValue::Shape(d.shape)));
        if let Some(c) = tree.get_color(limb_part(head, limbs, d.tint), Property::Color) {
            set(tree, id, Property::Color, PropertyValue::Color3(c));
        }
        set(tree, id, Property::Anchored, PropertyValue::Bool(true));
        set(tree, id, Property::CanCollide, PropertyValue::Bool(false));
        let _ = tree.set_attribute(id, LIMB_OFFSET, Some(PropertyValue::Vec3(d.at)));
        if d.rot != Rotation::IDENTITY {
            let turn = d.rot.to_orientation();
            let _ = tree.set_attribute(id, LIMB_ORIENTATION, Some(PropertyValue::Vec3(turn)));
        }
        let _ = tree.set_attribute(id, TINT, Some(PropertyValue::String(limb_name(d.tint).into())));
        let _ = tree.set_parent(id, Some(on));
    }
    place_details(tree, head, limbs);
}

/// Puts the parts that ride on the head and limbs in place, in their colours.
fn place_details(tree: &mut InstanceTree, head: InstanceId, limbs: &Limbs) {
    for limb in Limb::ALL {
        let part = limb_part(head, limbs, limb);
        let details = details_on(tree, part);
        if details.is_empty() {
            continue;
        }
        let Some(cf) = part_cframe(tree, part) else { continue };
        for id in details {
            let attribute = |name| match tree.get_attribute(id, name) {
                Ok(Some(PropertyValue::Vec3(v))) => Some(v),
                _ => None,
            };
            let at = attribute(LIMB_OFFSET).unwrap_or_default();
            let turn = Rotation::from_orientation(attribute(LIMB_ORIENTATION).unwrap_or_default());
            place_at(tree, id, cf * CFrame::new(at, turn));
            let tint = match tree.get_attribute(id, TINT) {
                Ok(Some(PropertyValue::String(name))) => {
                    Limb::ALL.into_iter().find(|l| limb_name(*l) == name).map(|l| limb_part(head, limbs, l))
                }
                _ => None,
            };
            if let Some(color) = tint.and_then(|t| tree.get_color(t, Property::Color))
                && tree.get_color(id, Property::Color) != Some(color)
            {
                let _ = tree.set(id, Property::Color, PropertyValue::Color3(color));
            }
        }
    }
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
/// in its body (the engine poses those itself, not as welds).
pub fn is_body_joint(tree: &InstanceTree, joint: InstanceId) -> bool {
    let Ok(name) = tree.name(joint) else { return false };
    if !joints::ALL.contains(&name) {
        return false;
    }
    let model = tree.parent(joint).ok().flatten().and_then(|holder| tree.parent(holder).ok().flatten());
    let Some(model) = model.filter(|m| find_rig(tree, *m).is_some()) else { return false };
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

fn part_cframe(tree: &InstanceTree, part: InstanceId) -> Option<CFrame> {
    Some(CFrame::new(
        tree.get_vec3(part, Property::Position)?,
        Rotation::from_orientation(tree.get_vec3(part, Property::Orientation).unwrap_or_default()),
    ))
}

fn place_at(tree: &mut InstanceTree, id: InstanceId, cf: CFrame) {
    let orientation = cf.rot.to_orientation();
    if tree.get_vec3(id, Property::Position) != Some(cf.pos) {
        let _ = tree.set(id, Property::Position, PropertyValue::Vec3(cf.pos));
    }
    if tree.get_vec3(id, Property::Orientation) != Some(orientation) {
        let _ = tree.set(id, Property::Orientation, PropertyValue::Vec3(orientation));
    }
}

/// Puts `part1` where the joint `name` in `holder` holds it on a part at
/// `part0`, with the body turned by `r` about the joint (in the body's
/// own axes). Returns where it went, or nothing if the joint is gone or
/// switched off, or holds something else.
fn joint_place(
    tree: &mut InstanceTree,
    holder: InstanceId,
    name: &str,
    part1: InstanceId,
    part0: CFrame,
    r: Rotation,
) -> Option<CFrame> {
    let joint = tree.find_first_child(holder, name).ok().flatten()?;
    if tree.class(joint) != Ok(ClassKind::Motor6D)
        || tree.get_ref(joint, Property::Part1) != Some(part1)
        || tree.get_bool(joint, Property::Enabled) == Some(false)
    {
        return None;
    }
    let c0 = crate::weld::joint_offset(tree, joint, false);
    let c1 = crate::weld::joint_offset(tree, joint, true);
    // The turn in the joint's own axes (those it has at rest), so it stays
    // the same whatever a script does to C0.
    let rest = joint_rest(name).map_or(Rotation::IDENTITY, |(c0, _)| c0.rot);
    let script =
        match (tree.get_extra(joint, "TransformPosition"), tree.get_extra(joint, "TransformOrientation")) {
            (Ok(Some(PropertyValue::Vec3(p))), Ok(Some(PropertyValue::Vec3(o)))) => {
                Some(CFrame::new(p, Rotation::from_orientation(o)))
            }
            _ => None,
        };
    // As on the reference platform, a script's Transform holds for the frame it was set in:
    // scripts that pose a joint set it every frame.
    if script.is_some() {
        let _ = tree.set_extra(joint, "TransformPosition", None);
        let _ = tree.set_extra(joint, "TransformOrientation", None);
    }
    // A Transform a script set takes over from the walk and animations.
    let transform = script.unwrap_or_else(|| CFrame::new(Vec3::ZERO, rest.transpose() * r * rest));
    let angle = tree.get_number(joint, Property::CurrentAngle).unwrap_or(0.0) as f32;
    let turn = CFrame::new(Vec3::ZERO, Rotation::about_z(angle)) * transform;
    let cf = part0 * c0 * turn * c1.inverse();
    place_at(tree, part1, cf);
    Some(cf)
}

/// Finds the head and limbs [`build_rig`] made in `model`, if they are all there.
pub fn find_rig(tree: &InstanceTree, model: InstanceId) -> Option<(InstanceId, Limbs)> {
    use part_names::*;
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
    let Some(at) = tree.get_vec3(root, Property::Position) else { return };
    let yaw = tree.get_vec3(root, Property::Orientation).unwrap_or_default().y;
    let turn = Rotation::about_y(yaw.to_radians());
    let (anim, anim_legs) = match pose.anim {
        Some((a, legs)) => (Some(a), legs),
        None => (None, false),
    };
    // Walking, the hips drop as the legs spread, so both feet stay down.
    let walking = !pose.sitting && !anim_legs;
    let drop = if walking { LEG_SIZE.y * (1.0 - pose.swing.cos()) } else { 0.0 };
    let at = at + Vec3::new(0.0, anim.map_or(0.0, |a| a.bob) - drop, 0.0);
    // A limb swung forward by `tilt` and out to the side by `roll` (radians).
    let limb = |tilt: f32, roll: f32| Rotation::about_x(tilt) * Rotation::about_z(roll);
    let (legs, arms) =
        if pose.sitting { (90f32.to_radians(), 20f32.to_radians()) } else { (pose.swing, pose.swing * 0.7) };
    let (left_leg, right_leg) = if pose.sitting { (legs, legs) } else { (legs, -legs) };
    let (left_arm, right_arm) = if pose.sitting { (arms, arms) } else { (-arms, arms) };
    let mut left_arm = limb(left_arm, 0.0);
    let mut right_arm = limb(right_arm, 0.0);
    let mut left_leg = limb(left_leg, 0.0);
    let mut right_leg = limb(right_leg, 0.0);
    let mut neck = Rotation::IDENTITY;
    if let Some(a) = anim {
        let deg = f32::to_radians;
        // Out to the side is +Z turn for the right side, -Z for the left.
        left_arm = limb(deg(a.left_arm.swing), -deg(a.left_arm.out));
        right_arm = limb(deg(a.right_arm.swing), deg(a.right_arm.out));
        if anim_legs && !pose.sitting {
            left_leg = limb(deg(a.left_leg.swing), -deg(a.left_leg.out));
            right_leg = limb(deg(a.right_leg.swing), deg(a.right_leg.out));
        }
        // A nod tips the head forward, which is back about X for a part above its pivot.
        neck = Rotation::about_y(deg(a.turn)) * Rotation::about_x(-deg(a.nod));
    }
    if pose.holding {
        right_arm = limb(90f32.to_radians() + pose.slash, 0.0);
    }
    // The torso hangs on the root by its RootJoint, the head and limbs on
    // the torso by their joints: Part1 = Part0 * C0 * Transform * C1⁻¹, with
    // the walk and animations as the Transform, so a script that turns a
    // joint's C0 (or its angle) turns the limb on top of them. A joint a
    // script took out leaves its part where it is.
    let root_cf = CFrame::new(at, turn);
    let torso = joint_place(tree, root, joints::ROOT, limbs.torso, root_cf, Rotation::IDENTITY);
    let torso_cf = torso.or_else(|| part_cframe(tree, limbs.torso));
    let mut head_cf = None;
    if let Some(torso_cf) = torso_cf {
        let t = limbs.torso;
        head_cf = joint_place(tree, t, joints::NECK, head, torso_cf, neck);
        joint_place(tree, t, joints::LEFT_SHOULDER, limbs.left_arm, torso_cf, left_arm);
        joint_place(tree, t, joints::RIGHT_SHOULDER, limbs.right_arm, torso_cf, right_arm);
        joint_place(tree, t, joints::LEFT_HIP, limbs.left_leg, torso_cf, left_leg);
        joint_place(tree, t, joints::RIGHT_HIP, limbs.right_leg, torso_cf, right_leg);
    }
    if let Some(head_cf) = head_cf.or_else(|| part_cframe(tree, head)) {
        place_eyes(tree, head_cf, limbs);
    }
    if let Ok(Some(model)) = tree.parent(root) {
        dress(tree, model, head, limbs);
    }
    place_details(tree, head, limbs);
}

fn place_eyes(tree: &mut InstanceTree, head_cf: CFrame, limbs: &Limbs) {
    let flip = |v: Vec3| Vec3::new(-v.x, v.y, v.z);
    for (eye, usual) in [(limbs.left_eye, flip(EYE_AT) - HEAD_AT), (limbs.right_eye, EYE_AT - HEAD_AT)] {
        let at = match tree.get_attribute(eye, names::HEAD_OFFSET) {
            Ok(Some(PropertyValue::Vec3(v))) => v,
            _ => usual,
        };
        place_at(tree, eye, head_cf * CFrame::new(at, Rotation::IDENTITY));
    }
}

pub fn stick_to_head(tree: &mut InstanceTree, model: InstanceId) {
    let Some((head, limbs)) = find_rig(tree, model) else { return };
    let Some(head_cf) = part_cframe(tree, head) else { return };
    place_eyes(tree, head_cf, &limbs);
    dress(tree, model, head, &limbs);
    place_details(tree, head, &limbs);
}

/// Radians of stride per stud walked.
pub const STRIDE_PER_STUD: f32 = 0.9;

/// How far the legs swing from straight down, `phase` radians into a stride.
pub fn swing_for(phase: f32) -> f32 {
    phase.sin() * 0.6
}

/// The stride after moving `moved` studs in `dt` seconds: on while
/// walking, and easing back to standing still once stopped.
pub fn stride_after(stride: f32, moved: f32, dt: f32) -> f32 {
    use std::f32::consts::{PI, TAU};
    if moved > 0.5 * dt {
        return (stride + moved * STRIDE_PER_STUD) % TAU;
    }
    let rest = (stride / PI).round() * PI;
    let eased = stride + (rest - stride) * (1.0 - (-12.0 * dt).exp());
    if (rest - eased).abs() < 1e-3 { rest % TAU } else { eased }
}

/// Where a new character should appear: on top of the first spawn location.
pub fn spawn_point(tree: &InstanceTree) -> Vec3 {
    spawn_point_for(tree, None)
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
        let (head, limbs) = build_body(tree, model, colors, look.body);
        add_joints(tree, root, head, &limbs);
        // The sounds a character makes by itself.
        for (name, sound, volume) in CHARACTER_SOUNDS {
            let id = make(tree, ClassKind::Sound, name, root);
            set(tree, id, Property::SoundId, PropertyValue::String((*sound).into()));
            set(tree, id, Property::Volume, PropertyValue::Number(*volume));
        }
        let humanoid = make(tree, ClassKind::Humanoid, names::HUMANOID, model);
        make(tree, ClassKind::Animator, playlibre_script::names::animation::ANIMATOR, humanoid);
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
        if body_of(tree, &self.limbs) != look.body {
            shape_body(tree, self.head, &self.limbs, look.body);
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
        let now = match tree.get_extra(self.humanoid, names::MOVING) {
            Ok(Some(PropertyValue::String(s))) => Some(s),
            _ => None,
        };
        if now.as_deref() != moving {
            let _ = tree.set_extra(
                self.humanoid,
                names::MOVING,
                moving.map(|m| PropertyValue::String(m.to_owned())),
            );
        }
    }

    /// Keeps the body on the root, standing straight. Call after
    /// [`Physics::step`]; the session poses it properly later in the frame.
    pub fn follow(&self, tree: &mut InstanceTree) {
        self.pose(tree, Pose::default());
    }
}

/// How fast swimmers rise holding Space, and drift up otherwise (studs a second).
const SWIM_UP: f32 = 10.0;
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

/// A humanoid setting playlibre keeps by its script name (one scripts set,
/// or one from a file), or `default` when it hasn't been set.
fn kept_bool(tree: &InstanceTree, humanoid: InstanceId, name: &str, default: bool) -> bool {
    match tree.get_extra(humanoid, name) {
        Ok(Some(PropertyValue::Bool(b))) => b,
        _ => default,
    }
}

fn kept_number(tree: &InstanceTree, humanoid: InstanceId, name: &str) -> Option<f32> {
    match tree.get_extra(humanoid, name) {
        Ok(Some(PropertyValue::Number(n))) => Some(n as f32),
        _ => None,
    }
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
    {
        let walk = tree.get_number(humanoid, Property::WalkSpeed).unwrap_or(16.0) as f32;
        let jump = jump_speed(tree, humanoid);
        let mut dir = Vec3::new(input.move_dir.x, 0.0, input.move_dir.z);
        if dir.length() > 1.0 {
            dir = dir.normalize_or_zero();
        }
        let mut v = physics.velocity(root);
        if physics.is_in_water(root) {
            // Swimming: a little slower. Swimmers drift up to the top and
            // tread water there; Space swims up faster, and at the top
            // leaps out (onto a bank, say).
            v.x = dir.x * walk * 0.75;
            v.z = dir.z * walk * 0.75;
            let head = tree.get_vec3(root, Property::Position).map(|p| p + Vec3::new(0.0, 1.5, 0.0));
            let surfacing = head.is_some_and(|h| {
                let wet = tree.terrain().and_then(|t| tree.voxels(t).ok()).is_some_and(|w| w.water_at(h));
                !wet
            });
            v.y = match (input.jump, surfacing) {
                (true, true) => jump * 0.8,
                (true, false) => SWIM_UP,
                (false, true) => 0.0,
                (false, false) => FLOAT_UP,
            };
            physics.set_velocity(root, v);
            return;
        }
        if climb(tree, physics, root, dir, input.jump, walk, &mut v) {
            physics.set_velocity(root, v);
            return;
        }
        let (want_x, want_z) = (dir.x * walk, dir.z * walk);
        let flung = (v.x * v.x + v.z * v.z).sqrt() > walk + 1.0;
        if flung && !physics.is_grounded(root) {
            // Thrown by something (a launch pad, an explosion): keep the
            // momentum in the air, steering only a little.
            v.x += (want_x - v.x) * 0.03;
            v.z += (want_z - v.z) * 0.03;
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
    if matches!(tree.get_extra(humanoid, names::REQUIRES_NECK), Ok(Some(PropertyValue::Bool(false)))) {
        return None;
    }
    tree.get_number(humanoid, Property::Health).filter(|h| *h > 0.0)?;
    Some(humanoid)
}

/// Whether a dead body stays in one piece: its humanoid's
/// BreakJointsOnDeath was turned off.
fn keeps_joints(tree: &InstanceTree, model: InstanceId) -> bool {
    tree.find_first_child_of_class(model, ClassKind::Humanoid).ok().flatten().is_some_and(|h| {
        matches!(tree.get_extra(h, names::BREAK_JOINTS_ON_DEATH), Ok(Some(PropertyValue::Bool(false))))
    })
}

/// How far a humanoid's CameraOffset moves the camera's focus, turned with
/// the root part (zero when none was set).
pub fn camera_offset(tree: &InstanceTree, humanoid: InstanceId, root: InstanceId) -> Vec3 {
    match tree.get_extra(humanoid, names::CAMERA_OFFSET) {
        Ok(Some(PropertyValue::Vec3(v))) if v.x.is_finite() && v.y.is_finite() && v.z.is_finite() => {
            let turn =
                Rotation::from_orientation(tree.get_vec3(root, Property::Orientation).unwrap_or_default());
            turn.apply(v)
        }
        _ => Vec3::ZERO,
    }
}

/// Breaks a dead character (or any rigged model) apart, the classic way:
/// its head, body and limbs become loose pieces that tumble to the ground,
/// with a little push outwards from the middle. Eyes and hats stay stuck
/// to the head. The root part is held still and stops colliding, so the
/// pieces fall freely. With BreakJointsOnDeath off, the body stays in one
/// piece and topples over as a whole. Returns the pieces.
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
    let middle = tree.get_vec3(limbs.torso, Property::Position).unwrap_or_default();
    // What stays on the head: the eyes, and every accessory's parts.
    let mut stuck = vec![limbs.left_eye, limbs.right_eye];
    for accessory in tree.children(model).map(|c| c.to_vec()).unwrap_or_default() {
        if tree.class(accessory) == Ok(ClassKind::Accessory) {
            stuck.extend(tree.descendants_of_class(accessory, ClassKind::Part));
        }
    }
    let together = keeps_joints(tree, model);
    // The body comes apart: its joints go, as they do on R6 bodies.
    let holders = if together { [None, None] } else { [Some(limbs.torso), root] };
    for holder in holders.into_iter().flatten() {
        for name in joints::ALL {
            if let Ok(Some(joint)) = tree.find_first_child(holder, name)
                && tree.class(joint) == Ok(ClassKind::Motor6D)
            {
                let _ = tree.destroy(joint);
            }
        }
    }
    let pieces = [head, limbs.torso, limbs.left_arm, limbs.right_arm, limbs.left_leg, limbs.right_leg];
    let riding: Vec<(InstanceId, Vec<InstanceId>)> =
        pieces.iter().map(|&p| (p, details_on(tree, p))).filter(|(_, d)| !d.is_empty()).collect();
    for (piece, details) in &riding {
        stick(tree, *piece, details);
    }
    // It topples the way it was going, or backwards: the higher a piece, the harder it goes,
    // and everything spreads out a little and tumbles.
    let facing = tree.get_vec3(limbs.torso, Property::Orientation).unwrap_or_default();
    let turn = Rotation::from_orientation(facing);
    let moving = Vec3::new(carried.x, 0.0, carried.z);
    let back =
        if moving.length() > 1.0 { moving.normalize_or_zero() } else { turn.apply(Vec3::new(0.0, 0.0, 1.0)) };
    let side = Vec3::new(0.0, 1.0, 0.0).cross(back);
    let floor = middle.y - 3.0;
    if together {
        // Held to the torso, the body falls back as one.
        for &piece in &pieces[..] {
            set(tree, piece, Property::Anchored, PropertyValue::Bool(false));
            set(tree, piece, Property::CanCollide, PropertyValue::Bool(true));
            if piece != limbs.torso {
                weld(tree, limbs.torso, piece, "Together");
            }
        }
        physics.set_velocity(limbs.torso, carried + back * 2.0);
        physics.set_angular_velocity(limbs.torso, side * 2.5);
        stick(tree, head, &stuck);
        return pieces.to_vec();
    }
    for (i, &piece) in pieces.iter().enumerate() {
        set(tree, piece, Property::Anchored, PropertyValue::Bool(false));
        set(tree, piece, Property::CanCollide, PropertyValue::Bool(true));
        let at = tree.get_vec3(piece, Property::Position).unwrap_or(middle);
        let out = Vec3::new(at.x - middle.x, 0.0, at.z - middle.z).normalize_or_zero();
        let height = (at.y - floor).max(0.0);
        let push = out * 5.0 + back * (2.0 * height) + Vec3::new(0.0, 3.0, 0.0);
        physics.set_velocity(piece, carried + push);
        let wobble = if i % 2 == 0 { 1.0 } else { -1.0 };
        physics.set_angular_velocity(piece, side * 4.0 + back * (2.0 * wobble));
    }
    stick(tree, head, &stuck);
    pieces.to_vec()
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
    fn pictures_draw_the_parts_a_character_is_made_of() {
        for body in Body::ALL {
            let mut look = Look::for_player(2);
            look.hat = Hat::Crown;
            look.body = body;
            pictured(look);
        }
    }

    fn pictured(look: Look) {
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
                    && {
                        let r = Rotation::from_orientation(
                            tree.get_vec3(id, Property::Orientation).unwrap_or_default(),
                        );
                        near(r.x, piece.rot.x) && near(r.y, piece.rot.y) && near(r.z, piece.rot.z)
                    }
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
