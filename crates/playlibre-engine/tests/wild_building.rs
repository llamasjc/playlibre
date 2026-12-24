//! Games that build strange things: huge, far away, and at random.

use playlibre_engine::CharacterInput;
use playlibre_engine::session::{PlaySession, start_on};
use playlibre_instance::{ClassKind, InstanceTree, Property, PropertyValue, Vec3};

fn game(source: &str) -> InstanceTree {
    let mut tree = InstanceTree::new();
    let floor = tree.create(ClassKind::Part, "Floor").unwrap();
    tree.set_parent(floor, Some(tree.workspace())).unwrap();
    tree.set(floor, Property::Position, PropertyValue::Vec3(Vec3::new(0.0, -0.5, 0.0))).unwrap();
    tree.set(floor, Property::Size, PropertyValue::Vec3(Vec3::new(400.0, 1.0, 400.0))).unwrap();
    tree.set(floor, Property::Anchored, PropertyValue::Bool(true)).unwrap();
    let script = tree.create(ClassKind::Script, "Build").unwrap();
    tree.set_parent(script, tree.service(ClassKind::ServerScriptService)).unwrap();
    tree.set(script, Property::Source, PropertyValue::String(source.into())).unwrap();
    tree
}

fn play(source: &str, steps: usize) -> PlaySession {
    let mut session = start_on(game(source), false).unwrap();
    for _ in 0..steps {
        session.step(1.0 / 60.0, CharacterInput::default());
    }
    session
}

#[test]
fn a_part_of_any_length_can_lie_on_terrain() {
    let started = std::time::Instant::now();
    play(
        r#"
        workspace.Terrain:FillBall(Vector3.new(0, 0, 0), 20, Enum.Material.Rock)
        workspace.Terrain:FillBall(Vector3.new(60, 0, 0), 20, Enum.Material.Water)
        for _, long in {5e4, 1e6, 1e9} do
            local part = Instance.new("Part")
            part.Size = Vector3.new(long, 2, 2)
            part.CFrame = CFrame.new(0, 30, 0) * CFrame.Angles(0.3, 0.4, 0.5)
            part.Parent = workspace
        end
        "#,
        60,
    );
    assert!(started.elapsed().as_secs() < 30, "{:?}", started.elapsed());
}

#[test]
fn terrain_edits_reach_a_very_long_part() {
    let session = play(
        r#"
        local terrain = workspace.Terrain
        terrain:FillBall(Vector3.new(0, 20, 300), 10, Enum.Material.Rock)
        local part = Instance.new("Part")
        part.Name = "Long"
        part.Size = Vector3.new(3000, 2, 2)
        part.Position = Vector3.new(0, 60, 0)
        part.Parent = workspace
        task.wait(0.1)
        for x = -1200, 1200, 400 do
            terrain:FillBlock(CFrame.new(x, 20, 0), Vector3.new(40, 40, 40), Enum.Material.Rock)
        end
        "#,
        400,
    );
    let tree = session.runtime().tree().borrow();
    let long = tree.workspace_descendants().into_iter().find(|id| tree.name(*id) == Ok("Long")).unwrap();
    let at = tree.get_vec3(long, Property::Position).unwrap();
    assert!((at.y - 41.0).abs() < 2.0, "{at:?}");
}

#[test]
fn building_at_random_never_crashes() {
    std::thread::scope(|scope| {
        for seed in 1..=4 {
            scope.spawn(move || {
                let source = format!("math.randomseed({seed})\n{}", include_str!("wild_building.luau"));
                play(&source, 900);
            });
        }
    });
}
