use playlibre_engine::CharacterInput;
use playlibre_engine::session::{PlaySession, start_on};
use playlibre_instance::{ClassKind, InstanceTree, Property, PropertyValue, Vec3};

const DT: f32 = 1.0 / 60.0;

fn session() -> PlaySession {
    let mut tree = InstanceTree::new();
    let floor = tree.create(ClassKind::Part, "Floor").unwrap();
    tree.set_parent(floor, Some(tree.workspace())).unwrap();
    tree.set(floor, Property::Position, PropertyValue::Vec3(Vec3::new(0.0, -0.5, 0.0))).unwrap();
    tree.set(floor, Property::Size, PropertyValue::Vec3(Vec3::new(200.0, 1.0, 200.0))).unwrap();
    tree.set(floor, Property::Anchored, PropertyValue::Bool(true)).unwrap();
    let mut session = start_on(tree, true).unwrap();
    for _ in 0..60 {
        session.step(DT, CharacterInput::default());
    }
    session
}

fn arm_lift(session: &PlaySession) -> f32 {
    let c = session.character().unwrap();
    let tree = session.runtime().tree().borrow();
    let y = |id| tree.get_vec3(id, Property::Position).unwrap().y;
    y(c.limbs.right_arm) - y(c.limbs.torso)
}

fn jump_lift(session: &mut PlaySession) -> f32 {
    session.step(DT, CharacterInput { jump: true, ..Default::default() });
    let mut most = f32::MIN;
    for _ in 0..15 {
        session.step(DT, CharacterInput::default());
        most = most.max(arm_lift(session));
    }
    most
}

#[test]
fn characters_have_an_animate_script() {
    let mut session = session();
    session
        .runtime()
        .run(
            "t",
            r#"
            local c = game:GetService("Players"):GetPlayers()[1].Character
            local a = c:WaitForChild("Animate")
            print(a.ClassName, a.walk.WalkAnim.ClassName, a.jump.JumpAnim.AnimationId)
            "#,
        )
        .unwrap();
    session.step(DT, CharacterInput::default());
    let out: Vec<String> = session.take_log().into_iter().map(|l| l.text).collect();
    assert!(out.iter().any(|l| l == "LocalScript Animation playlibre://jump"), "{out:?}");
}

#[test]
fn jumping_throws_the_arms_up() {
    let mut session = session();
    let rest = arm_lift(&session);
    let lift = jump_lift(&mut session);
    assert!(lift > rest + 1.0, "{rest} {lift}");
}

#[test]
fn a_disabled_animate_script_stops_them() {
    let mut session = session();
    session
        .runtime()
        .run("t", r#"game:GetService("Players"):GetPlayers()[1].Character.Animate.Disabled = true"#)
        .unwrap();
    let rest = arm_lift(&session);
    let lift = jump_lift(&mut session);
    assert!(lift < rest + 0.2, "{rest} {lift}");
}

#[test]
fn walking_speed_reads_the_same_at_a_low_frame_rate() {
    for fps in [60.0, 15.0] {
        let mut session = session();
        let walk = CharacterInput { move_dir: Vec3::new(0.0, 0.0, -1.0), ..Default::default() };
        for _ in 0..(fps as usize) {
            session.step(1.0 / fps, walk);
        }
        let root = session.character().unwrap().root;
        let v = session.physics().velocity(root);
        let speed = (v.x * v.x + v.z * v.z).sqrt();
        assert!((speed - 16.0).abs() < 0.5, "{fps} fps: {speed}");
    }
}
