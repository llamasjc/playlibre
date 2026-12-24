use playlibre_engine::CharacterInput;
use playlibre_engine::character::{Character, Look, wear};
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
fn an_anchored_character_stands_with_its_arms_down() {
    let mut session = session();
    let rest = arm_lift(&session);
    let root = session.character().unwrap().root;
    let lift_at = |session: &mut PlaySession, up: f32| {
        {
            let mut t = session.runtime().tree().borrow_mut();
            t.set(root, Property::Anchored, PropertyValue::Bool(true)).unwrap();
            t.set(root, Property::Position, PropertyValue::Vec3(Vec3::new(0.0, up, 0.0))).unwrap();
        }
        for _ in 0..60 {
            session.step(DT, CharacterInput::default());
        }
        arm_lift(session)
    };
    for up in [2.0, 4.0] {
        let lift = lift_at(&mut session, up);
        assert!((lift - rest).abs() < 0.2, "{up}: {rest} {lift}");
    }
    let lift = lift_at(&mut session, 20.0);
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

#[test]
fn an_animation_that_is_not_there_plays_the_usual_one() {
    let mut session = session();
    session
        .runtime()
        .run(
            "t",
            r#"game:GetService("Players"):GetPlayers()[1].Character.Animate.jump.JumpAnim.AnimationId = "rbxassetid://99""#,
        )
        .unwrap();
    let rest = arm_lift(&session);
    let lift = jump_lift(&mut session);
    assert!(lift > rest + 1.0, "{rest} {lift}");
}

fn npc(session: &mut PlaySession) -> Character {
    session
        .runtime()
        .run(
            "npc",
            r#"
            local me = game:GetService("Players"):GetPlayers()[1].Character
            me.Archivable = true
            local npc = me:Clone()
            npc.Name = "Npc"
            npc:PivotTo(CFrame.new(20, 3, 20))
            npc.Parent = workspace
            "#,
        )
        .unwrap();
    let model = {
        let tree = session.runtime().tree().borrow();
        tree.find_first_child(tree.workspace(), "Npc").unwrap().unwrap()
    };
    let mut tree = session.runtime().tree().borrow_mut();
    let hat = Look { hat: playlibre_engine::character::Hat::Crown, ..Look::for_player(1) };
    wear(&mut tree, model, &hat);
    Character::from_model(&tree, model).unwrap()
}

#[test]
fn standing_bodies_are_left_alone_until_something_changes() {
    let mut session = session();
    let npc = npc(&mut session);
    let step = |session: &mut PlaySession, n: usize| {
        for _ in 0..n {
            session.step(DT, CharacterInput::default());
        }
    };
    step(&mut session, 60);
    let revisions = |session: &PlaySession| -> Vec<u64> {
        let tree = session.runtime().tree().borrow();
        npc.limbs.parts().iter().map(|p| tree.revision(*p).unwrap()).collect()
    };
    let before = revisions(&session);
    step(&mut session, 10);
    assert_eq!(before, revisions(&session));

    let height = |session: &PlaySession, id| {
        session.runtime().tree().borrow().get_vec3(id, Property::Position).unwrap().y
    };
    let rest = height(&session, npc.limbs.right_arm);
    let lift = |angle: f32| {
        format!(r#"workspace.Npc.Torso["Right Shoulder"].Transform = CFrame.Angles(0, 0, {angle})"#)
    };
    session.runtime().run("t", &lift(1.5)).unwrap();
    step(&mut session, 1);
    assert!(height(&session, npc.limbs.right_arm) > rest + 0.4);
    step(&mut session, 2);
    assert!((height(&session, npc.limbs.right_arm) - rest).abs() < 0.01);

    let set = r#"workspace.Npc["Left Arm"].Position += Vector3.new(0, 5, 0)"#;
    let left = height(&session, npc.limbs.left_arm);
    session.runtime().run("t", set).unwrap();
    step(&mut session, 1);
    assert!((height(&session, npc.limbs.left_arm) - left).abs() < 0.01);
}

#[test]
fn hats_stay_on_walking_heads() {
    let mut session = session();
    let npc = npc(&mut session);
    let gap = |session: &PlaySession| {
        let tree = session.runtime().tree().borrow();
        let at = |id| tree.get_vec3(id, Property::Position).unwrap();
        let crown = tree.find_first_child_of_class(npc.model, ClassKind::Accessory).unwrap().unwrap();
        (at(tree.children(crown).unwrap()[0]) - at(npc.head)).length()
    };
    for _ in 0..30 {
        session.step(DT, CharacterInput::default());
    }
    let still = gap(&session);
    session.runtime().run("t", "workspace.Npc.Humanoid:MoveTo(Vector3.new(20, 0, -40))").unwrap();
    for _ in 0..30 {
        session.step(DT, CharacterInput::default());
    }
    assert!((gap(&session) - still).abs() < 0.01, "{still} {}", gap(&session));
}
