//! Stacks, chains, fast parts and characters staying steady.

use playlibre_engine::CharacterInput;
use playlibre_engine::session::{PlaySession, start_on};
use playlibre_instance::{ClassKind, InstanceId, InstanceTree, Property, PropertyValue, Vec3};

const DT: f32 = 1.0 / 60.0;

fn part(tree: &mut InstanceTree, name: &str, pos: Vec3, size: Vec3, anchored: bool) -> InstanceId {
    let id = tree.create(ClassKind::Part, name).unwrap();
    tree.set_parent(id, Some(tree.workspace())).unwrap();
    tree.set(id, Property::Position, PropertyValue::Vec3(pos)).unwrap();
    tree.set(id, Property::Size, PropertyValue::Vec3(size)).unwrap();
    tree.set(id, Property::Anchored, PropertyValue::Bool(anchored)).unwrap();
    id
}

fn attach(tree: &mut InstanceTree, part: InstanceId, offset: Vec3) -> InstanceId {
    let a = tree.create(ClassKind::Attachment, "Attachment").unwrap();
    tree.set(a, Property::Position, PropertyValue::Vec3(offset)).unwrap();
    tree.set_parent(a, Some(part)).unwrap();
    a
}

fn constraint(tree: &mut InstanceTree, class: ClassKind, a0: InstanceId, a1: InstanceId) -> InstanceId {
    let id = tree.create(class, "Constraint").unwrap();
    tree.set(id, Property::Attachment0, PropertyValue::Ref(Some(a0))).unwrap();
    tree.set(id, Property::Attachment1, PropertyValue::Ref(Some(a1))).unwrap();
    tree.set_parent(id, Some(tree.workspace())).unwrap();
    id
}

fn floor() -> InstanceTree {
    let mut tree = InstanceTree::new();
    part(&mut tree, "Floor", Vec3::new(0.0, -0.5, 0.0), Vec3::new(400.0, 1.0, 400.0), true);
    tree
}

fn spawn_world() -> InstanceTree {
    let mut tree = floor();
    let spawn = tree.create(ClassKind::SpawnLocation, "Spawn").unwrap();
    tree.set_parent(spawn, Some(tree.workspace())).unwrap();
    tree.set(spawn, Property::Position, PropertyValue::Vec3(Vec3::new(0.0, 0.5, 0.0))).unwrap();
    tree.set(spawn, Property::Size, PropertyValue::Vec3(Vec3::new(6.0, 1.0, 6.0))).unwrap();
    tree.set(spawn, Property::Anchored, PropertyValue::Bool(true)).unwrap();
    tree.set(spawn, Property::SpawnShield, PropertyValue::Number(0.0)).unwrap();
    tree
}

fn pos(session: &PlaySession, id: InstanceId) -> Vec3 {
    session.runtime().tree().borrow().get_vec3(id, Property::Position).unwrap()
}

fn steps(session: &mut PlaySession, n: usize, input: CharacterInput) {
    for _ in 0..n {
        session.step(DT, input);
    }
}

#[test]
fn a_tall_stack_of_crates_stays_standing() {
    let mut tree = floor();
    let crates: Vec<_> = (0..12)
        .map(|i| {
            part(
                &mut tree,
                "Crate",
                Vec3::new(0.0, 1.0 + 2.0 * i as f32, 0.0),
                Vec3::new(2.0, 2.0, 2.0),
                false,
            )
        })
        .collect();
    let mut session = start_on(tree, false).unwrap();
    steps(&mut session, 600, CharacterInput::default());
    for (i, c) in crates.iter().enumerate() {
        let at = pos(&session, *c);
        let y = 1.0 + 2.0 * i as f32;
        assert!((at.y - y).abs() < 0.15 && at.x.hypot(at.z) < 0.3, "crate {i}: {at:?}");
    }
}

#[test]
fn a_hanging_chain_keeps_its_links_together() {
    let mut tree = floor();
    let hook = part(&mut tree, "Hook", Vec3::new(0.0, 40.0, 0.0), Vec3::ONE, true);
    let mut prev = (hook, Vec3::new(-1.0, 40.0, 0.0));
    let mut links = Vec::new();
    for i in 1..=10 {
        let at = Vec3::new(2.0 * i as f32 - 1.0, 40.0, 0.0);
        let link = part(&mut tree, "Link", at, Vec3::new(1.0, 0.5, 0.5), false);
        let a0 =
            attach(&mut tree, prev.0, if prev.0 == hook { Vec3::ZERO } else { Vec3::new(1.0, 0.0, 0.0) });
        let a1 = attach(&mut tree, link, Vec3::new(-1.0, 0.0, 0.0));
        constraint(&mut tree, ClassKind::BallSocketConstraint, a0, a1);
        links.push(link);
        prev = (link, at);
    }
    let weight = part(&mut tree, "Weight", Vec3::new(21.0, 40.0, 0.0), Vec3::new(4.0, 4.0, 4.0), false);
    let a0 = attach(&mut tree, prev.0, Vec3::new(1.0, 0.0, 0.0));
    let a1 = attach(&mut tree, weight, Vec3::new(-2.0, 0.0, 0.0));
    constraint(&mut tree, ClassKind::BallSocketConstraint, a0, a1);
    let mut session = start_on(tree, false).unwrap();
    let mut worst: f32 = 0.0;
    for _ in 0..240 {
        session.step(DT, CharacterInput::default());
        let mut last = Vec3::new(-1.0, 40.0, 0.0);
        for l in &links {
            let at = pos(&session, *l);
            worst = worst.max((at - last).length() - 2.0);
            last = at;
        }
        worst = worst.max((pos(&session, weight) - last).length() - 3.0);
    }
    assert!(worst < 0.5, "links pulled {worst} studs apart");
}

fn shoot(speed: f32, wall: f32) -> Vec3 {
    let mut tree = floor();
    part(&mut tree, "Wall", Vec3::new(30.0, 10.0, 0.0), Vec3::new(wall, 20.0, 20.0), true);
    let ball = part(&mut tree, "Ball", Vec3::new(0.0, 10.0, 0.0), Vec3::new(1.0, 1.0, 1.0), false);
    let mut session = start_on(tree, false).unwrap();
    session.physics_mut().set_velocity(ball, Vec3::new(speed, 0.0, 0.0));
    steps(&mut session, 60, CharacterInput::default());
    pos(&session, ball)
}

#[test]
fn fast_parts_do_not_pass_through_thin_walls() {
    for speed in [300.0, 800.0, 2000.0] {
        for wall in [0.2, 1.0] {
            let at = shoot(speed, wall);
            assert!(at.x < 30.0, "{speed} studs/s through a {wall} wall: {at:?}");
        }
    }
}

#[test]
fn a_crate_on_a_gentle_slope_stays_put() {
    let mut tree = floor();
    let ramp = part(&mut tree, "Ramp", Vec3::new(0.0, 5.0, 0.0), Vec3::new(40.0, 1.0, 20.0), true);
    tree.set(ramp, Property::Orientation, PropertyValue::Vec3(Vec3::new(0.0, 0.0, 10.0))).unwrap();
    let c = part(&mut tree, "Crate", Vec3::new(0.0, 7.6, 0.0), Vec3::new(2.0, 2.0, 2.0), false);
    tree.set(c, Property::Orientation, PropertyValue::Vec3(Vec3::new(0.0, 0.0, 10.0))).unwrap();
    let mut session = start_on(tree, false).unwrap();
    steps(&mut session, 60, CharacterInput::default());
    let a = pos(&session, c);
    steps(&mut session, 300, CharacterInput::default());
    let b = pos(&session, c);
    assert!((b - a).length() < 0.05, "crept from {a:?} to {b:?}");
}

#[test]
fn a_pendulum_does_not_gain_energy() {
    let mut tree = floor();
    let hook = part(&mut tree, "Hook", Vec3::new(0.0, 30.0, 0.0), Vec3::ONE, true);
    let bob = part(&mut tree, "Bob", Vec3::new(8.0, 30.0, 0.0), Vec3::ONE, false);
    let a0 = attach(&mut tree, hook, Vec3::ZERO);
    let a1 = attach(&mut tree, bob, Vec3::new(-8.0, 0.0, 0.0));
    constraint(&mut tree, ClassKind::BallSocketConstraint, a0, a1);
    let mut session = start_on(tree, false).unwrap();
    let mut highest_late: f32 = f32::MIN;
    for i in 0..600 {
        session.step(DT, CharacterInput::default());
        if i > 300 {
            highest_late = highest_late.max(pos(&session, bob).y);
        }
    }
    assert!(highest_late < 30.05, "swung up to {highest_late}");
    assert!(highest_late > 29.0, "lost too much swing: {highest_late}");
}

#[test]
fn walking_into_a_wall_stays_still_against_it() {
    let mut tree = spawn_world();
    part(&mut tree, "Wall", Vec3::new(10.0, 10.0, 0.0), Vec3::new(1.0, 20.0, 40.0), true);
    let mut session = start_on(tree, true).unwrap();
    let ch = session.character().unwrap();
    steps(&mut session, 30, CharacterInput::default());
    let push = CharacterInput { move_dir: Vec3::new(1.0, 0.0, 0.0), ..Default::default() };
    steps(&mut session, 90, push);
    let (mut lo, mut hi) = (f32::MAX, f32::MIN);
    let (mut ylo, mut yhi) = (f32::MAX, f32::MIN);
    for _ in 0..120 {
        session.step(DT, push);
        let p = pos(&session, ch.root);
        lo = lo.min(p.x);
        hi = hi.max(p.x);
        ylo = ylo.min(p.y);
        yhi = yhi.max(p.y);
    }
    assert!(hi < 9.5 - 0.5, "into the wall: {hi}");
    assert!(hi - lo < 0.02 && yhi - ylo < 0.02, "jitters: x {lo}..{hi} y {ylo}..{yhi}");
}

#[test]
fn fast_characters_do_not_run_through_thin_walls() {
    let mut tree = spawn_world();
    part(&mut tree, "Wall", Vec3::new(20.0, 10.0, 0.0), Vec3::new(0.2, 20.0, 40.0), true);
    let mut session = start_on(tree, true).unwrap();
    let ch = session.character().unwrap();
    session
        .runtime()
        .tree()
        .borrow_mut()
        .set(ch.humanoid, Property::WalkSpeed, PropertyValue::Number(500.0))
        .unwrap();
    steps(&mut session, 30, CharacterInput::default());
    let push = CharacterInput { move_dir: Vec3::new(1.0, 0.0, 0.0), ..Default::default() };
    steps(&mut session, 120, push);
    assert!(pos(&session, ch.root).x < 20.0, "{:?}", pos(&session, ch.root));
}

#[test]
fn falling_fast_onto_a_thin_floor_lands_on_it() {
    let mut tree = spawn_world();
    part(&mut tree, "Plate", Vec3::new(40.0, 0.0, 0.0), Vec3::new(20.0, 0.2, 20.0), true);
    let mut session = start_on(tree, true).unwrap();
    let ch = session.character().unwrap();
    steps(&mut session, 30, CharacterInput::default());
    session
        .runtime()
        .tree()
        .borrow_mut()
        .set(ch.root, Property::Position, PropertyValue::Vec3(Vec3::new(40.0, 900.0, 0.0)))
        .unwrap();
    session.physics_mut().set_velocity(ch.root, Vec3::new(0.0, -600.0, 0.0));
    steps(&mut session, 300, CharacterInput::default());
    let at = pos(&session, ch.root);
    assert!(at.y > 0.0 && at.y < 5.0, "{at:?}");
}

#[test]
fn standing_on_a_slope_does_not_slide() {
    let mut tree = spawn_world();
    let ramp = part(&mut tree, "Ramp", Vec3::new(30.0, 5.0, 0.0), Vec3::new(30.0, 1.0, 30.0), true);
    tree.set(ramp, Property::Orientation, PropertyValue::Vec3(Vec3::new(0.0, 0.0, 30.0))).unwrap();
    let mut session = start_on(tree, true).unwrap();
    let ch = session.character().unwrap();
    steps(&mut session, 10, CharacterInput::default());
    session
        .runtime()
        .tree()
        .borrow_mut()
        .set(ch.root, Property::Position, PropertyValue::Vec3(Vec3::new(30.0, 12.0, 0.0)))
        .unwrap();
    steps(&mut session, 60, CharacterInput::default());
    let a = pos(&session, ch.root);
    steps(&mut session, 180, CharacterInput::default());
    let b = pos(&session, ch.root);
    assert!((b - a).length() < 0.05, "slid from {a:?} to {b:?}");
}

#[test]
fn walking_down_a_slope_stays_on_it() {
    let mut tree = spawn_world();
    let ramp = part(&mut tree, "Ramp", Vec3::new(30.0, 10.0, 0.0), Vec3::new(60.0, 1.0, 30.0), true);
    tree.set(ramp, Property::Orientation, PropertyValue::Vec3(Vec3::new(0.0, 0.0, -35.0))).unwrap();
    let mut session = start_on(tree, true).unwrap();
    let ch = session.character().unwrap();
    steps(&mut session, 10, CharacterInput::default());
    session
        .runtime()
        .tree()
        .borrow_mut()
        .set(ch.root, Property::Position, PropertyValue::Vec3(Vec3::new(14.0, 25.0, 0.0)))
        .unwrap();
    steps(&mut session, 60, CharacterInput::default());
    let walk = CharacterInput { move_dir: Vec3::new(1.0, 0.0, 0.0), ..Default::default() };
    let mut airborne = 0;
    for _ in 0..60 {
        session.step(DT, walk);
        if !session.physics_mut().is_grounded(ch.root) {
            airborne += 1;
        }
    }
    assert!(airborne < 3, "in the air {airborne} of 60 steps");
}

#[test]
fn walking_up_steps_climbs_them() {
    let mut tree = spawn_world();
    for i in 0..10 {
        part(
            &mut tree,
            "Step",
            Vec3::new(10.0 + 2.0 * i as f32, (1.0 + i as f32) * 0.5, 0.0),
            Vec3::new(2.0, 1.0 + i as f32, 10.0),
            true,
        );
    }
    let mut session = start_on(tree, true).unwrap();
    let ch = session.character().unwrap();
    steps(&mut session, 30, CharacterInput::default());
    let walk = CharacterInput { move_dir: Vec3::new(1.0, 0.0, 0.0), ..Default::default() };
    let mut top: f32 = 0.0;
    for _ in 0..120 {
        session.step(DT, walk);
        top = top.max(pos(&session, ch.root).y);
    }
    assert!(top > 11.5, "{top}");
}
