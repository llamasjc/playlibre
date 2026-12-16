//! Constraints that were only kept before: planes, universal joints,
//! torsion springs, sliding balls, cylinders, slider motors and line
//! forces now move parts.

use playlibre_engine::CharacterInput;
use playlibre_engine::session::start_on;
use playlibre_instance::{ClassKind, InstanceTree, Property, PropertyValue, Vec3};

/// Runs `source` in a world with a floor and an anchored crate at (0, 5, 0),
/// steps `frames` frames, and returns what it printed. Fails on any script
/// error.
fn run_for(source: &str, frames: usize) -> Vec<String> {
    run_in(InstanceTree::new(), source, frames)
}

fn run_in(mut tree: InstanceTree, source: &str, frames: usize) -> Vec<String> {
    let ws = tree.workspace();
    for (name, pos, size) in [
        ("Floor", Vec3::new(0.0, -0.5, 0.0), Vec3::new(200.0, 1.0, 200.0)),
        ("Crate", Vec3::new(0.0, 5.0, 0.0), Vec3::new(2.0, 2.0, 2.0)),
    ] {
        let p = tree.create(ClassKind::Part, name).unwrap();
        tree.set(p, Property::Position, PropertyValue::Vec3(pos)).unwrap();
        tree.set(p, Property::Size, PropertyValue::Vec3(size)).unwrap();
        tree.set(p, Property::Anchored, PropertyValue::Bool(true)).unwrap();
        tree.set_parent(p, Some(ws)).unwrap();
    }
    let script = tree.create(ClassKind::Script, "Test").unwrap();
    tree.set(script, Property::Source, PropertyValue::String(source.into())).unwrap();
    tree.set_parent(script, Some(ws)).unwrap();
    let mut session = start_on(tree, false).unwrap();
    for _ in 0..frames {
        session.step(1.0 / 60.0, CharacterInput::default());
    }
    let log = session.take_log();
    assert!(log.iter().all(|l| l.level != playlibre_engine::LogLevel::Error), "{log:?}");
    log.into_iter().map(|l| l.text).collect()
}

/// A loose ball beside the crate, and an attachment on each.
const BALL: &str = r#"
    local hub = workspace.Crate
    local function ball(at, size)
        local b = Instance.new("Part")
        b.Shape = Enum.PartType.Ball
        b.Size = Vector3.new(size or 1, size or 1, size or 1)
        b.Anchored = false
        b.CanCollide = false
        b.Position = at
        b.Parent = workspace
        return b, Instance.new("Attachment", b)
    end
    local function f(n) return string.format("%.1f", n) end
"#;

#[test]
fn a_plane_keeps_its_part_on_the_plane_but_lets_it_slide() {
    let printed = run_for(
        &format!(
            "{BALL}{}",
            r#"
            local b, a1 = ball(Vector3.new(0, 9, 0))
            local a0 = Instance.new("Attachment", hub)
            a0.Position = Vector3.new(0, 4, 0)
            -- The plane's normal is Attachment0's X axis, here world X:
            -- the ball may fall (Y) and drift (Z) but never leave x = 0.
            local plane = Instance.new("PlaneConstraint")
            plane.Attachment0 = a0
            plane.Attachment1 = a1
            plane.Parent = hub
            b.AssemblyLinearVelocity = Vector3.new(30, 0, 10)
            task.wait(1)
            print(math.abs(b.Position.X) < 0.2, b.Position.Z > 2, b.Position.Y < 8)
        "#
        ),
        70,
    );
    assert_eq!(printed, vec!["true true true"]);
}

#[test]
fn a_universal_joint_bends_but_does_not_twist() {
    let printed = run_for(
        &format!(
            "{BALL}{}",
            r#"
            local arm = Instance.new("Part")
            arm.Size = Vector3.new(4, 1, 1)
            arm.Anchored = false
            arm.CanCollide = false
            arm.Position = Vector3.new(3, 5, 0)
            arm.Parent = workspace
            local a0 = Instance.new("Attachment", hub)
            a0.Position = Vector3.new(1, 0, 0)
            local a1 = Instance.new("Attachment", arm)
            a1.Position = Vector3.new(-2, 0, 0)
            local u = Instance.new("UniversalConstraint")
            u.Attachment0 = a0
            u.Attachment1 = a1
            u.Parent = hub
            -- Spun about its own length: the joint holds that back.
            arm.AssemblyAngularVelocity = Vector3.new(20, 0, 0)
            local lowest = arm.Position.Y
            game:GetService("RunService").Heartbeat:Connect(function()
                lowest = math.min(lowest, arm.Position.Y)
            end)
            task.wait(1)
            -- It swings down from the joint (bent), still held to it, with
            -- (almost) no twist about its length.
            local tip = arm.CFrame * Vector3.new(-2, 0, 0)
            print((tip - a0.WorldPosition).Magnitude < 0.2, lowest < 3.5)
            print(math.abs(arm.AssemblyAngularVelocity:Dot(arm.CFrame.RightVector)) < 2)
        "#
        ),
        70,
    );
    assert_eq!(printed, vec!["true true", "true"]);
}

#[test]
fn a_torsion_spring_swings_its_part_back_in_line() {
    let printed = run_for(
        &format!(
            "{BALL}{}",
            r#"
            local arm = Instance.new("Part")
            arm.Size = Vector3.new(4, 0.4, 0.4)
            arm.Anchored = false
            arm.CanCollide = false
            arm.Position = Vector3.new(3, 5, 0)
            arm.Parent = workspace
            local a0 = Instance.new("Attachment", hub)
            a0.Position = Vector3.new(1, 0, 0)
            local a1 = Instance.new("Attachment", arm)
            a1.Position = Vector3.new(-2, 0, 0)
            local spring = Instance.new("TorsionSpringConstraint")
            spring.Attachment0 = a0
            spring.Attachment1 = a1
            spring.Stiffness = 20000
            spring.Damping = 400
            spring.Parent = hub
            task.wait(1.5)
            -- Held out level against gravity, not hanging down.
            print(arm.Position.Y > 4, spring.CurrentAngle < 20)
            spring.Enabled = false
            task.wait(1.5)
            print(arm.Position.Y < 4)
        "#
        ),
        200,
    );
    assert_eq!(printed, vec!["true true", "true"]);
}

#[test]
fn cylinders_and_sliders_run_their_motors_and_servos() {
    let printed = run_for(
        &format!(
            "{BALL}{}",
            r#"
            local wheel, a1 = ball(Vector3.new(0, 10, 0), 2)
            local a0 = Instance.new("Attachment", hub)
            a0.Position = Vector3.new(0, 5, 0)
            a0.Orientation = Vector3.new(0, 0, 90) -- X axis points up
            local c = Instance.new("CylindricalConstraint")
            c.Attachment0 = a0
            c.Attachment1 = a1
            c.LimitsEnabled = true
            c.LowerLimit = 0
            c.UpperLimit = 10
            c.ActuatorType = Enum.ActuatorType.Servo
            c.TargetPosition = 8
            c.Speed = 20
            c.ServoMaxForce = 1e6
            c.AngularActuatorType = Enum.ActuatorType.Motor
            c.AngularVelocity = 6
            c.MotorMaxTorque = 1e6
            c.Parent = hub
            local slider_ball, b1 = ball(Vector3.new(6, 5, 0))
            local b0 = Instance.new("Attachment", hub)
            local p = Instance.new("PrismaticConstraint")
            p.Attachment0 = b0
            p.Attachment1 = b1
            p.ActuatorType = Enum.ActuatorType.Motor
            p.Velocity = 4
            p.MotorMaxForce = 1e6
            p.Parent = hub
            task.wait(1)
            print(f(c.CurrentPosition), math.abs(wheel.AssemblyAngularVelocity.Y) > 5)
            print(slider_ball.Position.X > 8.5, math.abs(slider_ball.Position.Y - 5) < 0.2)
        "#
        ),
        70,
    );
    assert_eq!(printed, vec!["8.0 true", "true true"]);
}

#[test]
fn a_line_force_pulls_towards_its_other_attachment() {
    let printed = run_for(
        &format!(
            "{BALL}{}",
            r#"
            workspace.Gravity = 0
            local b, a1 = ball(Vector3.new(20, 5, 0))
            local a0 = Instance.new("Attachment", hub)
            local push = Instance.new("LineForce")
            push.Attachment0 = a1
            push.Attachment1 = a0
            push.ApplyAtCenterOfMass = true
            push.Magnitude = 200
            push.Parent = b
            task.wait(0.5)
            print(b.Position.X < 18, b.AssemblyLinearVelocity.X < -5)
            b.Position = Vector3.new(20, 5, 0)
            b.AssemblyLinearVelocity = Vector3.zero
            push.Magnitude = -2e5
            push.InverseSquareLaw = true
            push.MaxForce = 50
            task.wait(0.5)
            print(b.AssemblyLinearVelocity.X > 20)
        "#
        ),
        70,
    );
    assert_eq!(printed, vec!["true true", "true"]);
}

#[test]
fn water_floats_light_parts_and_buoyancy_sensors_say_so() {
    let printed = run_for(
        r#"
        workspace.Terrain:FillBlock(CFrame.new(60, 10, 0), Vector3.new(16, 20, 16), Enum.Material.Water)
        local function drop(name, at, material)
            local p = Instance.new("Part")
            p.Name = name
            p.Size = Vector3.new(2, 2, 2)
            p.Material = material
            p.Anchored = false
            p.Position = at
            p.Parent = workspace
            return p, Instance.new("BuoyancySensor", p)
        end
        local cork, floating = drop("Cork", Vector3.new(60, 26, 0), Enum.Material.Plastic)
        local rock, sunk = drop("Rock", Vector3.new(64, 15, 4), Enum.Material.Metal)
        task.wait(4)
        print(cork.Position.Y > 18 and cork.Position.Y < 21, floating.TouchingSurface, floating.FullySubmerged)
        print(rock.Position.Y < 3, sunk.FullySubmerged)
    "#,
        260,
    );
    assert_eq!(printed, vec!["true true false", "true true"]);
}

#[test]
fn with_fluid_forces_on_air_slows_a_falling_plate() {
    // Switched on in the editor (scripts may only read it), as a place keeps it.
    let mut tree = InstanceTree::new();
    let ws = tree.workspace();
    tree.set_extra(ws, "FluidForces", Some(PropertyValue::Number(1.0))).unwrap();
    let printed = run_in(
        tree,
        r#"
        local function plate(x, fluid)
            local p = Instance.new("Part")
            p.Size = Vector3.new(8, 0.2, 8)
            p.Anchored = false
            p.CanCollide = false
            p.EnableFluidForces = fluid
            p.Position = Vector3.new(x, 200, 0)
            p.Parent = workspace
            return p
        end
        local slow = plate(-60, true)
        local fast = plate(-80, false)
        local sensor = Instance.new("FluidForceSensor", slow)
        task.wait(0.8)
        print(slow.Position.Y > fast.Position.Y + 20, sensor.Force.Y > 0)
        local f = sensor:Evaluate(Vector3.new(0, -50, 0), Vector3.zero, CFrame.new())
        print(f.Y > 0)
    "#,
        60,
    );
    assert_eq!(printed, vec!["true true", "true"]);
}
