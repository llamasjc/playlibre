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

fn pieces(session: &PlaySession) -> usize {
    let tree = session.runtime().tree().borrow();
    tree.descendants_of_class(tree.workspace(), ClassKind::Part)
        .into_iter()
        .filter(|p| tree.name(*p).is_ok_and(|n| n == "Piece"))
        .count()
}

fn world(wall_breakable: bool) -> (PlaySession, InstanceId) {
    let mut tree = InstanceTree::new();
    part(&mut tree, "Floor", Vec3::new(0.0, -0.5, 0.0), Vec3::new(200.0, 1.0, 200.0), true);
    let wall = part(&mut tree, "Wall", Vec3::new(30.0, 3.0, 0.0), Vec3::new(1.0, 6.0, 6.0), true);
    tree.set(wall, Property::Breakable, PropertyValue::Bool(wall_breakable)).unwrap();
    tree.set(wall, Property::Color, PropertyValue::Color3(playlibre_instance::Color3::new(1.0, 0.0, 0.0)))
        .unwrap();
    let session = start_on(tree, false).unwrap();
    (session, wall)
}

fn steps(session: &mut PlaySession, n: usize) {
    for _ in 0..n {
        session.step(DT, CharacterInput::default());
    }
}

#[test]
fn an_explosion_shatters_a_breakable_part_and_the_pieces_go() {
    let (mut session, wall) = world(true);
    steps(&mut session, 2);
    session
        .runtime()
        .run(
            "boom",
            "local e = Instance.new('Explosion')\ne.Position = Vector3.new(28, 3, 0)\ne.Parent = workspace",
        )
        .unwrap();
    steps(&mut session, 2);
    let tree = session.runtime().tree().clone();
    assert!(tree.borrow().is_destroyed(wall).unwrap_or(true));
    let n = pieces(&session);
    assert!(n > 4, "{n} pieces");
    {
        let t = tree.borrow();
        let piece = t
            .descendants_of_class(t.workspace(), ClassKind::Part)
            .into_iter()
            .find(|p| t.name(*p).is_ok_and(|n| n == "Piece"))
            .unwrap();
        assert_eq!(t.get_bool(piece, Property::Anchored), Some(false));
        assert!(matches!(t.get(piece, Property::Color), Ok(PropertyValue::Color3(c)) if c.r == 1.0));
    }
    steps(&mut session, 60 * 7);
    assert_eq!(pieces(&session), 0);
}

#[test]
fn a_part_that_is_not_breakable_stays_whole() {
    let (mut session, wall) = world(false);
    steps(&mut session, 2);
    session
        .runtime()
        .run(
            "boom",
            "local e = Instance.new('Explosion')\ne.Position = Vector3.new(28, 3, 0)\ne.Parent = workspace",
        )
        .unwrap();
    steps(&mut session, 2);
    assert!(!session.runtime().tree().borrow().is_destroyed(wall).unwrap_or(true));
    assert_eq!(pieces(&session), 0);
}

#[test]
fn a_fast_hit_breaks_it_and_a_slow_one_does_not() {
    let (mut session, wall) = world(true);
    session
        .runtime()
        .run(
            "throw",
            "local slow = Instance.new('Part')\nslow.Size = Vector3.new(1, 1, 1)\nslow.Position = Vector3.new(26, 3, 0)\nslow.Parent = workspace\nslow.AssemblyLinearVelocity = Vector3.new(10, 0, 0)",
        )
        .unwrap();
    steps(&mut session, 60);
    assert!(!session.runtime().tree().borrow().is_destroyed(wall).unwrap_or(true));
    session
        .runtime()
        .run(
            "throw",
            "local fast = Instance.new('Part')\nfast.Size = Vector3.new(1, 1, 1)\nfast.Position = Vector3.new(20, 3, 0)\nfast.Parent = workspace\nfast.AssemblyLinearVelocity = Vector3.new(150, 0, 0)",
        )
        .unwrap();
    steps(&mut session, 60);
    assert!(session.runtime().tree().borrow().is_destroyed(wall).unwrap_or(true));
}

#[test]
fn scripts_can_break_a_part() {
    let (mut session, wall) = world(false);
    session.runtime().run("break", "workspace.Wall:Break()").unwrap();
    steps(&mut session, 1);
    assert!(session.runtime().tree().borrow().is_destroyed(wall).unwrap_or(true));
    assert!(pieces(&session) > 4);
}
