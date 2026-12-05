//! Touches are only looked for where a script listens, and still fire the
//! same way there.

use playlibre_engine::CharacterInput;
use playlibre_engine::session::start_on;
use playlibre_instance::{ClassKind, InstanceTree, Property, PropertyValue, Vec3};

fn play(parts: &[(&str, Vec3, Vec3, bool)], source: &str, frames: usize) -> Vec<String> {
    let mut tree = InstanceTree::new();
    let ws = tree.workspace();
    for &(name, pos, size, anchored) in parts {
        let p = tree.create(ClassKind::Part, name).unwrap();
        tree.set(p, Property::Position, PropertyValue::Vec3(pos)).unwrap();
        tree.set(p, Property::Size, PropertyValue::Vec3(size)).unwrap();
        tree.set(p, Property::Anchored, PropertyValue::Bool(anchored)).unwrap();
        tree.set_parent(p, Some(ws)).unwrap();
    }
    let script = tree.create(ClassKind::Script, "Test").unwrap();
    tree.set(script, Property::Source, PropertyValue::String(source.into())).unwrap();
    tree.set_parent(script, Some(ws)).unwrap();
    let mut session = start_on(tree, false).unwrap();
    for _ in 0..frames {
        session.step(1.0 / 60.0, CharacterInput::default());
    }
    session.take_log().into_iter().map(|l| l.text).collect()
}

const FLOOR: (&str, Vec3, Vec3, bool) =
    ("Floor", Vec3::new(0.0, -0.5, 0.0), Vec3::new(100.0, 1.0, 100.0), true);

fn crate_at(name: &'static str, x: f32, y: f32) -> (&'static str, Vec3, Vec3, bool) {
    (name, Vec3::new(x, y, 0.0), Vec3::new(2.0, 2.0, 2.0), false)
}

#[test]
fn an_anchored_part_hears_loose_parts_land() {
    let printed = play(
        &[FLOOR, crate_at("A", 0.0, 4.0), crate_at("B", 8.0, 6.0)],
        r#"
        local seen = {}
        workspace.Floor.Touched:Connect(function(other)
            if not seen[other.Name] then
                seen[other.Name] = true
                print(other.Name)
            end
        end)
        "#,
        90,
    );
    assert_eq!(printed, ["A", "B"]);
}

#[test]
fn a_loose_part_hears_another_land_on_it() {
    let printed = play(
        &[FLOOR, crate_at("Bottom", 0.0, 1.0), crate_at("Top", 0.0, 5.0)],
        r#"
        workspace.Bottom.Touched:Connect(function(other)
            if other.Name == "Top" then print("hit") end
        end)
        "#,
        90,
    );
    assert_eq!(printed, ["hit"]);
}

#[test]
fn listening_late_skips_what_already_touches() {
    let printed = play(
        &[FLOOR, crate_at("Sliding", 0.0, 1.0)],
        r#"
        game:GetService("RunService").Heartbeat:Connect(function()
            workspace.Sliding.AssemblyLinearVelocity = Vector3.new(2, 0, 0)
        end)
        task.wait(1)
        workspace.Floor.Touched:Connect(function(other)
            print(other.Name)
        end)
        task.wait(0.2)
        local p = Instance.new("Part")
        p.Name = "Dropped"
        p.Size = Vector3.new(2, 2, 2)
        p.Position = Vector3.new(10, 4, 0)
        p.Parent = workspace
        "#,
        150,
    );
    assert_eq!(printed, ["Dropped"]);
}

#[test]
fn touch_ended_alone_is_heard() {
    let printed = play(
        &[FLOOR, crate_at("Box", 0.0, 1.0)],
        r#"
        workspace.Box.TouchEnded:Connect(function(other)
            print("left " .. other.Name)
        end)
        task.wait(0.5)
        workspace.Box.Anchored = true
        workspace.Box.Position = Vector3.new(0, 20, 0)
        "#,
        60,
    );
    assert_eq!(printed, ["left Floor"]);
}
