//! DragDetectors: pressing on a part with one, moving the cursor and
//! letting go fires its events and moves the part, by its drag style and
//! response style.

use playlibre_engine::CharacterInput;
use playlibre_engine::session::{PlaySession, start_on};
use playlibre_instance::{ClassKind, InstanceTree, Property, PropertyValue, Vec3};

/// A world with a floor, and `source` run as a script in it.
fn world(source: &str) -> PlaySession {
    let mut tree = InstanceTree::new();
    let ws = tree.workspace();
    let floor = tree.create(ClassKind::Part, "Floor").unwrap();
    tree.set(floor, Property::Position, PropertyValue::Vec3(Vec3::new(0.0, -0.5, 0.0))).unwrap();
    tree.set(floor, Property::Size, PropertyValue::Vec3(Vec3::new(200.0, 1.0, 200.0))).unwrap();
    tree.set(floor, Property::Anchored, PropertyValue::Bool(true)).unwrap();
    tree.set_parent(floor, Some(ws)).unwrap();
    let script = tree.create(ClassKind::Script, "Test").unwrap();
    tree.set(script, Property::Source, PropertyValue::String(source.into())).unwrap();
    tree.set_parent(script, Some(ws)).unwrap();
    let mut session = start_on(tree, false).unwrap();
    step(&mut session, 2);
    session
}

fn step(session: &mut PlaySession, frames: usize) {
    for _ in 0..frames {
        session.step(1.0 / 60.0, CharacterInput::default());
    }
}

fn part(session: &PlaySession, name: &str) -> playlibre_instance::InstanceId {
    let t = session.runtime().tree().borrow();
    t.find_first_child(t.workspace(), name).unwrap().unwrap()
}

fn position(session: &PlaySession, name: &str) -> Vec3 {
    let id = part(session, name);
    session.runtime().tree().borrow().get_vec3(id, Property::Position).unwrap()
}

/// A cursor ray from high above, straight down onto (x, z).
fn down_at(x: f32, z: f32) -> (Vec3, Vec3) {
    (Vec3::new(x, 100.0, z), Vec3::new(0.0, -1.0, 0.0))
}

fn printed(session: &mut PlaySession) -> Vec<String> {
    let log = session.take_log();
    assert!(log.iter().all(|l| l.level != playlibre_engine::LogLevel::Error), "{log:?}");
    log.into_iter().map(|l| l.text).collect()
}

#[test]
fn an_anchored_part_follows_the_cursor_over_the_ground_plane() {
    let mut session = world(
        r#"
        local p = Instance.new("Part")
        p.Name = "Box"
        p.Anchored = true
        p.Size = Vector3.new(4, 2, 4)
        p.Position = Vector3.new(0, 1, 0)
        p.Parent = workspace
        local d = Instance.new("DragDetector", p)
        d.DragStart:Connect(function(player, ray, view, hit, clicked)
            print("start", typeof(ray), clicked.Name, math.floor(hit.Position.Y + 0.5))
        end)
        d.DragContinue:Connect(function(player, ray) print("continue", typeof(ray)) end)
        d.DragEnd:Connect(function() print("end") end)
    "#,
    );
    let boxed = part(&session, "Box");
    assert!(session.draggable(boxed));
    assert!(!session.draggable(part(&session, "Floor")));
    let (o, d) = down_at(1.0, 1.0);
    assert!(session.drag_start(boxed, o, d, false));
    let (o, d) = down_at(11.0, -4.0);
    session.drag_move(o, d, false);
    step(&mut session, 1);
    session.drag_end();
    step(&mut session, 1);
    let p = position(&session, "Box");
    assert!((p - Vec3::new(10.0, 1.0, -5.0)).length() < 1e-3, "box at {p:?}");
    assert_eq!(printed(&mut session), vec!["start Ray Box 2", "continue Ray", "end"]);
}

#[test]
fn styles_limits_and_constraint_functions_shape_the_motion() {
    let mut session = world(
        r#"
        local function make(name, x)
            local p = Instance.new("Part")
            p.Name = name
            p.Anchored = true
            p.Size = Vector3.new(2, 2, 2)
            p.Position = Vector3.new(x, 1, 0)
            p.Parent = workspace
            return p, Instance.new("DragDetector", p)
        end
        -- Only along world X, at most 3 studs either way.
        local _, line = make("Line", 0)
        line.DragStyle = Enum.DragDetectorDragStyle.TranslateLine
        line.Axis = Vector3.new(1, 0, 0)
        line.MinDragTranslation = Vector3.new(-3, 0, 0)
        line.MaxDragTranslation = Vector3.new(3, 0, 0)
        -- Snapped to whole studs by a constraint function.
        local _, snap = make("Snap", 20)
        snap:AddConstraintFunction(1, function(cf)
            local p = cf.Position
            return CFrame.new(math.floor(p.X + 0.5), p.Y, math.floor(p.Z + 0.5))
        end)
        -- Turned about Y.
        local _, spin = make("Spin", 40)
        spin.DragStyle = Enum.DragDetectorDragStyle.RotateAxis
        -- Nobody may drag this one.
        local _, locked = make("Locked", 60)
        locked.PermissionPolicy = Enum.DragDetectorPermissionPolicy.Scriptable
        locked:SetPermissionPolicyFunction(function() return false end)
    "#,
    );
    let drag = |session: &mut PlaySession, name: &str, from: (f32, f32), to: (f32, f32)| {
        let id = part(session, name);
        let (o, d) = down_at(from.0, from.1);
        assert!(session.drag_start(id, o, d, false));
        let (o, d) = down_at(to.0, to.1);
        session.drag_move(o, d, false);
        session.drag_end();
        step(session, 1);
        position(session, name)
    };
    let p = drag(&mut session, "Line", (0.0, 0.0), (10.0, 5.0));
    assert!((p - Vec3::new(3.0, 1.0, 0.0)).length() < 1e-3, "line at {p:?}");
    let p = drag(&mut session, "Snap", (20.0, 0.0), (22.3, 1.6));
    assert!((p - Vec3::new(22.0, 1.0, 2.0)).length() < 1e-3, "snap at {p:?}");
    // From the +X side round to the +Z side: a quarter turn.
    drag(&mut session, "Spin", (40.9, 0.0), (40.0, 0.9));
    let spun = {
        let t = session.runtime().tree().borrow();
        t.get_vec3(part(&session, "Spin"), Property::Orientation).unwrap()
    };
    assert!((spun.y.abs() - 90.0).abs() < 1.0, "spin at {spun:?}");
    let p = drag(&mut session, "Locked", (60.0, 0.0), (70.0, 0.0));
    assert!((p - Vec3::new(60.0, 1.0, 0.0)).length() < 1e-3, "locked at {p:?}");
    printed(&mut session);
}

#[test]
fn a_loose_part_is_pulled_along_by_physics() {
    let mut session = world(
        r#"
        local p = Instance.new("Part")
        p.Name = "Crate"
        p.Anchored = false
        p.Size = Vector3.new(2, 2, 2)
        p.Position = Vector3.new(0, 1, 0)
        p.Parent = workspace
        local d = Instance.new("DragDetector", p)
        d.ApplyAtCenterOfMass = true
    "#,
    );
    step(&mut session, 30);
    let crate_part = part(&session, "Crate");
    let (o, d) = down_at(0.0, 0.0);
    assert!(session.drag_start(crate_part, o, d, false));
    // The plane is through the top of the crate (y = 2): drag 12 studs.
    for i in 1..=60 {
        let (o, d) = down_at(12.0 * i as f32 / 60.0, 0.0);
        session.drag_move(o, d, false);
        step(&mut session, 1);
    }
    step(&mut session, 60);
    let held = position(&session, "Crate");
    assert!((held.x - 12.0).abs() < 0.5 && held.y > 0.5 && held.y < 1.5, "held at {held:?}");
    session.drag_end();
    step(&mut session, 60);
    let after = position(&session, "Crate");
    assert!((after.x - held.x).abs() < 1.0, "it stays where it was let go: {after:?}");
    printed(&mut session);
}
