//! Physics as scripts written for the reference platform expect it: masses,
//! impulses, conveyors, friction, movers, jumps and touches, each checked
//! against its documented numbers.

use playlibre_engine::CharacterInput;
use playlibre_engine::session::{PlaySession, start_on};
use playlibre_instance::InstanceTree;

const DT: f32 = 1.0 / 60.0;

const PRELUDE: &str = r#"
_G.fails = _G.fails or {}
_G.at = _G.at or {}
local G = _G.at
local function part(name, pos, size, anchored)
    local p = Instance.new("Part")
    p.Name = name
    p.Size = size or Vector3.new(2, 2, 2)
    p.Position = pos
    p.Anchored = anchored == true
    p.Parent = workspace
    G[name] = p
    return p
end
local function floor()
    return part("Floor", Vector3.new(0, -2, 0), Vector3.new(400, 4, 400), true)
end
local function weld(a, b)
    local w = Instance.new("WeldConstraint")
    w.Part0, w.Part1 = a, b
    w.Parent = a
    return w
end
local function attach(p, at)
    local a = Instance.new("Attachment")
    a.Position = at or Vector3.zero
    a.Parent = p
    return a
end
local function make(class, props, parent)
    local c = Instance.new(class)
    for k, v in props do
        c[k] = v
    end
    c.Parent = parent
    return c
end
local function near(what, got, want, by)
    local off = typeof(got) == "Vector3" and (got - want).Magnitude or math.abs(got - want)
    if not (off <= by) then
        table.insert(_G.fails, `{what}: got {got}, want {want}`)
    end
end
local function same(what, got, want)
    if got ~= want then
        table.insert(_G.fails, `{what}: got {got}, want {want}`)
    end
end
local X, Y, Z = Vector3.xAxis, Vector3.yAxis, Vector3.zAxis
local g = workspace.Gravity
"#;

fn run(session: &PlaySession, body: &str) {
    session.runtime().run("rules", &format!("{PRELUDE}\n{body}")).expect("script runs");
}

fn step(session: &mut PlaySession, n: usize, input: CharacterInput) {
    for _ in 0..n {
        session.step(DT, input);
    }
}

/// Runs each script and then the steps that go with it, and fails with
/// everything `near` and `same` found wrong.
fn play(character: bool, input: CharacterInput, scenes: &[(&str, usize)]) {
    let mut session = start_on(InstanceTree::new(), character).unwrap();
    for (body, steps) in scenes {
        run(&session, body);
        step(&mut session, *steps, input);
    }
    run(&session, "for _, f in _G.fails do print('FAIL ' .. f) end");
    step(&mut session, 1, CharacterInput::default());
    let log: Vec<String> = session.take_log().into_iter().map(|l| l.text).collect();
    let bad: Vec<&String> =
        log.iter().filter(|l| l.contains("FAIL") || l.to_lowercase().contains("error")).collect();
    assert!(bad.is_empty(), "{bad:#?}");
}

fn world(scenes: &[(&str, usize)]) {
    play(false, CharacterInput::default(), scenes);
}

fn person(input: CharacterInput, scenes: &[(&str, usize)]) {
    play(true, input, scenes);
}

const HERO: &str = r#"
local hero = game:GetService("Players"):GetPlayers()[1].Character
local hum, root = hero:FindFirstChildOfClass("Humanoid"), hero.HumanoidRootPart
"#;

fn hero(body: &str) -> String {
    format!("{HERO}\n{body}")
}

#[test]
fn a_part_weighs_what_its_shape_holds() {
    world(&[(
        r#"
        local ball = part("Ball", Vector3.new(0, 50, 0), Vector3.one * 4, true)
        ball.Shape = Enum.PartType.Ball
        near("ball", ball.Mass, 4 / 3 * math.pi * 8 * 0.7, 0.05)
        local tube = part("Tube", Vector3.new(0, 50, 0), Vector3.new(6, 2, 2), true)
        tube.Shape = Enum.PartType.Cylinder
        near("cylinder", tube.Mass, math.pi * 6 * 0.7, 0.05)
        local wedge = make("WedgePart", { Size = Vector3.new(2, 4, 6), Anchored = true }, workspace)
        near("wedge", wedge.Mass, 24 * 0.7, 0.05)
        "#,
        1,
    )]);
}

#[test]
fn an_impulse_moves_the_whole_assembly() {
    world(&[
        (
            r#"
        workspace.Gravity = 0
        local a = part("A", Vector3.new(0, 50, 0), Vector3.new(4, 4, 4))
        local b = part("B", Vector3.new(4, 50, 0), Vector3.new(4, 4, 4))
        weld(a, b)
        local c = part("C", Vector3.new(0, 90, 0), Vector3.new(4, 4, 4))
        local d = part("D", Vector3.new(3, 90, 0), Vector3.new(2, 4, 4))
        weld(c, d)
        "#,
            2,
        ),
        (
            r#"
        near("mass", G.A.AssemblyMass, 128 * 0.7, 0.01)
        G.A:ApplyImpulse(Z * G.A.AssemblyMass * 10)
        G.D:ApplyImpulse(Z * G.D.AssemblyMass * 10)
        near("at once", G.D.AssemblyLinearVelocity, Z * 10, 0.05)
        "#,
            5,
        ),
        (
            r#"
        near("root", G.A.AssemblyLinearVelocity, Z * 10, 0.05)
        near("root's rider", G.B.AssemblyLinearVelocity, Z * 10, 0.05)
        near("pushed rider", G.D.AssemblyLinearVelocity, Z * 10, 0.05)
        near("its root", G.C.AssemblyLinearVelocity, Z * 10, 0.05)
        near("no spin", G.C.AssemblyAngularVelocity, Vector3.zero, 0.01)
        "#,
            1,
        ),
    ]);
}

#[test]
fn turning_impulses_use_the_real_shape() {
    world(&[
        (
            r#"
        workspace.Gravity = 0
        local rod = part("Rod", Vector3.new(0, 50, 0), Vector3.new(8, 1, 1))
        local m = rod.Mass
        rod:ApplyAngularImpulse(Y * m * 65 / 12 * 2)
        near("spin about Y", rod.AssemblyAngularVelocity, Y * 2, 0.02)
        local roll = part("Roll", Vector3.new(0, 70, 0), Vector3.new(8, 1, 1))
        roll:ApplyAngularImpulse(X * m * 2 / 12 * 2)
        near("spin about X", roll.AssemblyAngularVelocity, X * 2, 0.02)
        local box = part("Box", Vector3.new(0, 90, 0), Vector3.new(8, 1, 1))
        box:ApplyImpulseAtPosition(Z * m * 3, Vector3.new(4, 90, 0))
        near("push", box.AssemblyLinearVelocity, Z * 3, 0.02)
        near("push turns", box.AssemblyAngularVelocity, Y * (-4 * 3 * 12 / 65), 0.02)
        "#,
            3,
        ),
        (r#"near("still turning", G.Rod.AssemblyAngularVelocity, Y * 2, 0.05)"#, 1),
    ]);
}

#[test]
fn a_welded_part_set_moving_takes_its_assembly_along() {
    world(&[
        (
            r#"
        workspace.Gravity = 0
        weld(part("A", Vector3.new(0, 50, 0), Vector3.new(4, 4, 4)), part("B", Vector3.new(3, 50, 0)))
        "#,
            2,
        ),
        ("G.B.AssemblyLinearVelocity = Vector3.new(0, 0, 12)", 3),
        (
            r#"
        near("root", G.A.AssemblyLinearVelocity, Z * 12, 0.05)
        near("rider", G.B.AssemblyLinearVelocity, Z * 12, 0.05)
        G.B.AssemblyAngularVelocity = Y * 3
        "#,
            3,
        ),
        (
            r#"
        near("root spin", G.A.AssemblyAngularVelocity, Y * 3, 0.1)
        near("rider spin", G.B.AssemblyAngularVelocity, Y * 3, 0.1)
        "#,
            1,
        ),
    ]);
}

#[test]
fn massless_parts_weigh_nothing_in_an_assembly() {
    world(&[
        (
            r#"
        workspace.Gravity = 0
        local a = part("A", Vector3.new(0, 50, 0), Vector3.new(2, 2, 2))
        local b = part("B", Vector3.new(6, 50, 0), Vector3.new(10, 10, 10))
        b.Massless = true
        weld(a, b)
        "#,
            2,
        ),
        (
            r#"
        near("mass", G.B.AssemblyMass, 5.6, 0.01)
        same("root", G.B.AssemblyRootPart, G.A)
        near("middle", G.A.AssemblyCenterOfMass, G.A.Position, 0.01)
        make("VectorForce", { Attachment0 = attach(G.A), Force = Z * 56 }, G.A)
        "#,
            60,
        ),
        (
            r#"
        near("speeds up as A alone", G.A.AssemblyLinearVelocity, Z * 10, 0.3)
        near("straight", G.A.AssemblyAngularVelocity, Vector3.zero, 0.02)
        "#,
            1,
        ),
    ]);
}

#[test]
fn root_priority_picks_the_root() {
    world(&[
        (
            r#"
        local a = part("A", Vector3.new(0, 50, 0), Vector3.new(6, 6, 6))
        local b = part("B", Vector3.new(4, 50, 0))
        b.RootPriority = 5
        weld(a, b)
        "#,
            3,
        ),
        (r#"same("root", G.A.AssemblyRootPart, G.B)"#, 1),
    ]);
}

#[test]
fn an_anchored_assembly_is_endlessly_heavy() {
    world(&[(
        r#"
        local a = part("A", Vector3.new(0, 50, 0), nil, true)
        weld(a, part("B", Vector3.new(2, 50, 0)))
        same("mass", G.B.AssemblyMass, math.huge)
        "#,
        1,
    )]);
}

#[test]
fn anchored_parts_with_a_velocity_are_conveyors() {
    world(&[
        (
            r#"
        local belt = part("Belt", Vector3.new(0, -1, 0), Vector3.new(200, 2, 20), true)
        belt.AssemblyLinearVelocity = X * 10
        part("Box", Vector3.new(0, 1, 0))
        "#,
            120,
        ),
        (
            r#"
        near("belt stays", G.Belt.Position, Vector3.new(0, -1, 0), 0)
        near("belt says", G.Belt.AssemblyLinearVelocity, X * 10, 0)
        near("box rides", G.Box.AssemblyLinearVelocity, X * 10, 0.3)
        G.Belt.AssemblyLinearVelocity = Vector3.zero
        "#,
            120,
        ),
        (r#"near("box stops", G.Box.AssemblyLinearVelocity, Vector3.zero, 0.1)"#, 1),
    ]);
}

#[test]
fn a_sleeping_box_starts_with_its_conveyor() {
    world(&[
        (
            r#"
        part("Belt", Vector3.new(0, -1, 0), Vector3.new(200, 2, 20), true)
        part("Box", Vector3.new(0, 1, 0))
        "#,
            300,
        ),
        ("G.Belt.Velocity = X * 10", 120),
        (r#"near("box rides", G.Box.AssemblyLinearVelocity, X * 10, 0.3)"#, 1),
    ]);
}

#[test]
fn conveyors_carry_people() {
    person(
        CharacterInput::default(),
        &[
            (
                r#"
            local belt = part("Belt", Vector3.new(0, 50, 0), Vector3.new(400, 2, 40), true)
            belt.AssemblyLinearVelocity = X * 10
            "#,
                2,
            ),
            (&hero("hero:PivotTo(CFrame.new(0, 54, 0))"), 90),
            (&hero("G.x = root.Position.X"), 60),
            (
                &hero(
                    r#"
            near("carried", root.Position.X - G.x, 10, 0.5)
            same("not walking", hum.MoveDirection, Vector3.zero)
            "#,
                ),
                1,
            ),
        ],
    );
}

#[test]
fn friction_is_the_weighted_mean_of_both_parts() {
    // Slides v^2 / (2 * mu * g) before it stops.
    world(&[
        (
            r#"
        floor()
        local function slider(name, z, f, w)
            local p = part(name, Vector3.new(0, 0.5, z), Vector3.new(4, 1, 4))
            if f then
                p.CustomPhysicalProperties = PhysicalProperties.new(0.7, f, 0, w, 1)
            end
            return p
        end
        slider("Plain", 0)
        slider("Grippy", 20, 0.9, 1)
        slider("Heavy", 40, 0.9, 5)
        slider("Ice", 60).Material = Enum.Material.Ice
        "#,
            30,
        ),
        (
            r#"
        for _, n in { "Plain", "Grippy", "Heavy", "Ice" } do
            G[n].AssemblyLinearVelocity = X * 40
        end
        "#,
            400,
        ),
        (
            r#"
        local function slid(name, mu)
            local want = 40 * 40 / (2 * mu * g)
            near(name, G[name].Position.X, want, want * 0.12)
        end
        slid("Plain", 0.3)
        slid("Grippy", 0.6)
        slid("Heavy", (0.9 * 5 + 0.3) / 6)
        slid("Ice", (0.02 * 3 + 0.3) / 4)
        "#,
            1,
        ),
    ]);
}

#[test]
fn a_vector_force_pushes_where_and_how_it_is_told() {
    world(&[
        (
            r#"
        workspace.Gravity = 0
        local function box(name, y)
            local p = part(name, Vector3.new(0, y, 0), Vector3.new(4, 1, 4))
            p.CFrame = CFrame.new(0, y, 0) * CFrame.Angles(0, math.rad(90), 0)
            return p
        end
        local a = box("Local", 50)
        local m = a.Mass
        make("VectorForce", { Attachment0 = attach(a), Force = X * m * 10 }, a)
        local b = box("World", 70)
        make("VectorForce", { Attachment0 = attach(b), Force = X * m * 10, RelativeTo = Enum.ActuatorRelativeTo.World }, b)
        local c = box("Edge", 90)
        make("VectorForce", { Attachment0 = attach(c, Vector3.new(2, 0, 0)), Force = Y * m, RelativeTo = Enum.ActuatorRelativeTo.World }, c)
        local d = box("Middle", 110)
        make("VectorForce", {
            Attachment0 = attach(d, Vector3.new(2, 0, 0)), Force = Y * m,
            RelativeTo = Enum.ActuatorRelativeTo.World, ApplyAtCenterOfMass = true,
        }, d)
        "#,
            12,
        ),
        (
            r#"
        near("along its attachment", G.Local.AssemblyLinearVelocity, Z * -2, 0.2)
        near("along the world", G.World.AssemblyLinearVelocity, X * 2, 0.2)
        near("off the middle turns", G.Edge.AssemblyAngularVelocity.Magnitude, 0.2 * 2 * 12 / 17, 0.05)
        near("at the middle doesn't", G.Middle.AssemblyAngularVelocity, Vector3.zero, 0.001)
        "#,
            1,
        ),
    ]);
}

#[test]
fn align_position_holds_its_attachment_and_can_push_back() {
    world(&[
        (
            r#"
        workspace.Gravity = 0
        local a = part("A", Vector3.new(0, 50, 0))
        local b = part("B", Vector3.new(20, 50, 0))
        make("AlignPosition", {
            Attachment0 = attach(a), Attachment1 = attach(b), ReactionForceEnabled = true,
            MaxForce = 1000, Responsiveness = 20,
        }, a)
        local c = part("C", Vector3.new(0, 90, 0), Vector3.new(8, 1, 1))
        make("AlignPosition", {
            Attachment0 = attach(c, Vector3.new(4, 0, 0)), Mode = Enum.PositionAlignmentMode.OneAttachment,
            Position = Vector3.new(4, 90, 6), MaxForce = 1e5, Responsiveness = 20,
        }, c)
        local d = part("D", Vector3.new(0, 130, 0))
        make("AlignPosition", {
            Attachment0 = attach(d), Mode = Enum.PositionAlignmentMode.OneAttachment,
            Position = Vector3.new(0, 130, 100), RigidityEnabled = true, MaxVelocity = 1,
        }, d)
        "#,
            5,
        ),
        (r#"near("off the middle turns", math.sign(G.C.AssemblyAngularVelocity.Y), -1, 0)"#, 235),
        (
            r#"
        near("meet half way", G.A.Position, Vector3.new(10, 50, 0), 2.2)
        near("both came", G.A.Position.X + G.B.Position.X, 20, 0.5)
        near("grip arrives", G.C.CFrame * Vector3.new(4, 0, 0), Vector3.new(4, 90, 6), 0.5)
        near("rigid ignores MaxVelocity", G.D.Position.Z, 100, 0.5)
        "#,
            1,
        ),
    ]);
}

#[test]
fn align_orientation_can_keep_to_its_first_axis() {
    world(&[
        (
            r#"
        workspace.Gravity = 0
        local a = part("A", Vector3.new(0, 50, 0))
        a.CFrame = CFrame.new(0, 50, 0) * CFrame.Angles(math.rad(70), 0, math.rad(40))
        make("AlignOrientation", {
            Attachment0 = attach(a), Mode = Enum.OrientationAlignmentMode.OneAttachment, CFrame = CFrame.new(),
            PrimaryAxisOnly = true, MaxTorque = 1e6, Responsiveness = 30,
        }, a)
        "#,
            180,
        ),
        (
            r#"
        near("first axis lines up", G.A.CFrame.XVector, X, 0.03)
        near("the turn about it stays", math.abs(G.A.CFrame.YVector.Y) < 0.8 and 1 or 0, 1, 0)
        "#,
            1,
        ),
    ]);
}

#[test]
fn a_mover_relative_to_a_moving_part_moves_with_it() {
    world(&[
        (
            r#"
        workspace.Gravity = 0
        local a = part("A", Vector3.new(0, 50, 0))
        local b = part("B", Vector3.new(0, 80, 0), Vector3.one * 20)
        b.AssemblyLinearVelocity = X * 10
        make("LinearVelocity", {
            Attachment0 = attach(a), Attachment1 = attach(b), VectorVelocity = Z * 5, MaxForce = 1e6,
            RelativeTo = Enum.ActuatorRelativeTo.Attachment1, ReactionForceEnabled = false,
        }, a)
        "#,
            30,
        ),
        (r#"near("velocity", G.A.AssemblyLinearVelocity, Vector3.new(10, 0, 5), 0.2)"#, 1),
    ]);
}

#[test]
fn springs_swing_in_time_and_keep_to_their_most_force() {
    // m = 5.6, k = 5.6 * (2 pi)^2: once a second.
    world(&[
        (
            r#"
        workspace.Gravity = 0
        local post = part("Post", Vector3.new(0, 50, 0), Vector3.one, true)
        local a = part("A", Vector3.new(0, 38, 0))
        make("SpringConstraint", {
            Attachment0 = attach(post), Attachment1 = attach(a), FreeLength = 10, Damping = 0,
            Stiffness = 5.6 * (2 * math.pi) ^ 2,
        }, post)
        local b = part("B", Vector3.new(30, 50, 0))
        local c = part("C", Vector3.new(30, 0, 0), Vector3.one, true)
        make("SpringConstraint", {
            Attachment0 = attach(b), Attachment1 = attach(c), FreeLength = 1, Damping = 0, Stiffness = 1e4, MaxForce = 56,
        }, b)
        "#,
            30,
        ),
        (
            r#"
        near("half a swing", G.A.Position.Y, 42, 0.3)
        near("held to 56", G.B.AssemblyLinearVelocity, Y * -5, 0.3)
        "#,
            30,
        ),
        (r#"near("a whole swing", G.A.Position.Y, 38, 0.4)"#, 1),
    ]);
}

#[test]
fn a_hinge_motor_speeds_up_no_faster_than_told() {
    world(&[
        (
            r#"
        workspace.Gravity = 0
        local function wheel(name, y, accel)
            local base = part(name .. "Base", Vector3.new(0, y, 0), Vector3.one, true)
            local w = part(name, Vector3.new(2, y, 0))
            local h = make("HingeConstraint", {
                Attachment0 = attach(base), Attachment1 = attach(w, Vector3.new(-2, 0, 0)),
                ActuatorType = Enum.ActuatorType.Motor, AngularVelocity = 20, MotorMaxTorque = 1e7,
            }, base)
            if accel then h.MotorMaxAcceleration = accel end
        end
        wheel("Fast", 50)
        wheel("Slow", 70, 10)
        "#,
            30,
        ),
        (
            r#"
        near("fast", G.Fast.AssemblyAngularVelocity.Magnitude, 20, 0.5)
        near("slow", G.Slow.AssemblyAngularVelocity.Magnitude, 5, 0.6)
        "#,
            1,
        ),
    ]);
}

#[test]
fn jumps_reach_their_height() {
    let jump = |setup: &str, want: &str| {
        person(
            CharacterInput::default(),
            &[
                ("floor()", 1),
                (&hero("hero:PivotTo(CFrame.new(0, 4, 0))"), 60),
                (
                    &hero(&format!(
                        "{setup}\nG.y, G.top = root.Position.Y, 0\ngame:GetService('RunService').Heartbeat:Connect(function() G.top = math.max(G.top, root.Position.Y - G.y) end)\nhum.Jump = true"
                    )),
                    50,
                ),
                (&format!("near('jump', G.top, {want}, 0.12)"), 1),
            ],
        );
    };
    jump("hum.UseJumpPower = true hum.JumpPower = 50", "50 * 50 / (2 * g)");
    jump("hum.UseJumpPower = false hum.JumpHeight = 7.2", "7.2");
    jump("hum.UseJumpPower = false hum.JumpHeight = 20 workspace.Gravity = 100", "20");
}

#[test]
fn people_climb_steep_slopes_unless_told_not_to() {
    let climb = |setup: &str, check: &str| {
        person(
            CharacterInput { move_dir: playlibre_instance::Vec3::new(1.0, 0.0, 0.0), ..Default::default() },
            &[
                (
                    r#"
                floor()
                local ramp = part("Ramp", Vector3.new(0, 0, 0), Vector3.new(80, 2, 40), true)
                ramp.CFrame = CFrame.new(25, 0, 0) * CFrame.Angles(0, 0, math.rad(60))
                "#,
                    1,
                ),
                (&hero(&format!("{setup}\nhero:PivotTo(CFrame.new(10, 3, 0) - Vector3.new(4, 0, 0))")), 150),
                (&hero(check), 1),
            ],
        );
    };
    climb("same('default', hum.MaxSlopeAngle, 89)", "near('up', root.Position.Y > 8 and 1 or 0, 1, 0)");
    climb("hum.MaxSlopeAngle = 45", "near('stays down', root.Position.Y < 6 and 1 or 0, 1, 0)");
}

#[test]
fn a_force_equal_to_its_weight_holds_a_person_up() {
    person(
        CharacterInput::default(),
        &[
            (
                &hero(
                    r#"
            hero:PivotTo(CFrame.new(0, 100, 0))
            root.AssemblyLinearVelocity = Vector3.zero
            make("VectorForce", {
                Attachment0 = attach(root), Force = Y * root.AssemblyMass * g, RelativeTo = Enum.ActuatorRelativeTo.World,
            }, root)
            G.y = 100
            "#,
                ),
                10,
            ),
            (&hero("G.v = root.AssemblyLinearVelocity.Y"), 60),
            (&hero(r#"near("no speeding up", root.AssemblyLinearVelocity.Y, G.v, 0.5)"#), 1),
        ],
    );
}

#[test]
fn an_impulse_moves_a_person_by_their_whole_mass() {
    person(
        CharacterInput::default(),
        &[
            (&hero("hero:PivotTo(CFrame.new(0, 100, 0))"), 1),
            (
                &hero(
                    "root.AssemblyLinearVelocity = Vector3.zero\nroot:ApplyImpulse(Y * root.AssemblyMass * 50)",
                ),
                1,
            ),
            (&hero(r#"near("up", root.AssemblyLinearVelocity.Y, 50 - g / 60, 0.5)"#), 1),
        ],
    );
}

#[test]
fn touches_are_heard_as_documented() {
    world(&[
        (
            r#"
        floor()
        workspace:RegisterCollisionGroup("Ghost")
        workspace:CollisionGroupSetCollidable("Ghost", "Default", false)
        G.heard = {}
        local function listen(p)
            G.heard[p.Name] = 0
            p.Touched:Connect(function() G.heard[p.Name] += 1 end)
        end
        local ghost = part("Ghost", Vector3.new(0, 6, 0))
        ghost.CollisionGroup = "Ghost"
        listen(ghost)
        local deaf = part("Deaf", Vector3.new(10, 3, 0))
        listen(deaf)
        deaf.CanTouch = false
        local top = part("Top", Vector3.new(20, 6, 0))
        local foot = part("Foot", Vector3.new(20, 4, 0))
        weld(top, foot)
        listen(foot)
        listen(top)
        local a = part("StillA", Vector3.new(30, 6, 0), nil, true)
        listen(a)
        part("StillB", Vector3.new(31, 6, 0), nil, true)
        "#,
            60,
        ),
        (
            r#"
        same("another group, still felt", G.heard.Ghost, 1)
        same("CanTouch off", G.heard.Deaf, 0)
        same("a welded part", G.heard.Foot, 1)
        same("not its own assembly", G.heard.Top, 0)
        same("both anchored", G.heard.StillA, 0)
        "#,
            1,
        ),
    ]);
}

#[test]
fn network_ownership_says_what_is_wrong() {
    person(
        CharacterInput::default(),
        &[(
            &hero(
                r#"
            local me = game:GetService("Players"):GetPlayers()[1]
            local still = part("Still", Vector3.new(0, 50, 0), nil, true)
            local ok, why = pcall(function() still:SetNetworkOwner(me) end)
            same("anchored", ok, false)
            same("why", tostring(why):find("Network Ownership API cannot be called on Anchored parts or parts welded to Anchored parts") ~= nil, true)
            same("can't", (still:CanSetNetworkOwnership()), false)
            local loose = part("Loose", Vector3.new(0, 60, 0))
            loose:SetNetworkOwner(me)
            same("mine", loose:GetNetworkOwner(), me)
            local rider = part("Rider", Vector3.new(2, 60, 0))
            weld(loose, rider)
            same("the assembly's", rider:GetNetworkOwner(), me)
            loose:SetNetworkOwner(nil)
            same("the server's", loose:GetNetworkOwner(), nil)
            "#,
            ),
            1,
        )],
    );
}

#[test]
fn the_last_part_to_fall_takes_its_model_along() {
    world(&[
        (
            r#"
        same("height", workspace.FallenPartsDestroyHeight, -500)
        local m = Instance.new("Model")
        m.Name = "Crate"
        m.Parent = workspace
        local p = part("Box", Vector3.new(0, -495, 0))
        p.Parent = m
        "#,
            60,
        ),
        (r#"same("gone", workspace:FindFirstChild("Crate"), nil)"#, 1),
    ]);
}

#[test]
fn scripts_can_ask_where_the_middle_and_the_root_are() {
    person(
        CharacterInput::default(),
        &[(
            &hero(
                r#"
            local wedge = part("Wedge", Vector3.new(0, 50, 0), Vector3.new(6, 6, 6), true)
            near("a box's middle", wedge.CenterOfMass, Vector3.zero, 1e-3)
            wedge.Shape = Enum.PartType.Wedge
            near("a wedge's", wedge.CenterOfMass, Vector3.new(0, -1, 1), 1e-3)
            wedge.CFrame *= CFrame.Angles(0, math.pi / 2, 0)
            near("turned", wedge.AssemblyCenterOfMass, Vector3.new(1, 49, 0), 1e-3)
            local still = part("Still", Vector3.new(0, 80, 0), nil, true)
            local held = part("Held", Vector3.new(4, 80, 0))
            weld(still, held)
            near("anchored", held.AssemblyCenterOfMass, still.Position, 1e-3)
            same("a head's root", hero.Head.AssemblyRootPart, root)
            same("and by its method", hero.Head:GetRootPart(), root)
            local loose = part("Loose", Vector3.new(0, 60, 0))
            same("nobody chose an owner", loose:GetNetworkOwnershipAuto(), true)
            loose:SetNetworkOwner(nil)
            same("a script did", loose:GetNetworkOwnershipAuto(), false)
            loose:SetNetworkOwnershipAuto()
            same("nobody again", loose:GetNetworkOwnershipAuto(), true)
            local spring = make("SpringConstraint", { Attachment0 = attach(still), Attachment1 = attach(loose) }, still)
            near("a spring's length", spring.CurrentLength, 20, 1e-3)
            local rope = make("RopeConstraint", { Attachment0 = attach(still), Attachment1 = attach(loose), Length = 30 }, still)
            near("a rope's", rope.CurrentDistance, 20, 1e-3)
            "#,
            ),
            1,
        )],
    );
}

#[test]
fn a_part_of_full_elasticity_comes_all_the_way_back() {
    world(&[
        (
            r#"
        floor()
        local ball = part("Ball", Vector3.new(0, 21, 0))
        ball.CustomPhysicalProperties = PhysicalProperties.new(0.7, 0.3, 1, 1, 100)
        G.top, G.start = 0, ball.Position.Y
        task.spawn(function()
            local last = 0
            while true do
                task.wait()
                local y, v = ball.Position.Y, ball.AssemblyLinearVelocity.Y
                if last > 0 and v <= 0 then G.top = math.max(G.top, y) end
                last = v
            end
        end)
        "#,
            90,
        ),
        ("near('back up', G.top, G.start, 2)", 1),
    ]);
}

#[test]
fn hip_height_raises_a_person() {
    person(
        CharacterInput::default(),
        &[
            (&hero("floor()\nhero:PivotTo(CFrame.new(0, 4, 0))"), 60),
            (&hero("G.y = root.Position.Y\nhum.HipHeight += 2"), 60),
            (&hero("near('higher', root.Position.Y - G.y, 2, 0.05)"), 1),
        ],
    );
}

#[test]
fn people_get_up_a_steep_slope_no_faster_than_they_walk() {
    for degrees in [50, 60] {
        let ramp = format!(
            r#"
            floor()
            local ramp = part("Ramp", Vector3.new(0, 0, 0), Vector3.new(160, 2, 40), true)
            ramp.CFrame = CFrame.new(5, 0, 0) * CFrame.Angles(0, 0, math.rad({degrees})) * CFrame.new(80, -1, 0)
            "#
        );
        person(
            CharacterInput { move_dir: playlibre_instance::Vec3::new(1.0, 0.0, 0.0), ..Default::default() },
            &[
                (&ramp, 1),
                (&hero("hero:PivotTo(CFrame.new(0, 3, 0))"), 60),
                (&hero("G.y = root.Position.Y"), 60),
                (&hero("near('a second up', root.Position.Y - G.y, hum.WalkSpeed, 5)"), 1),
            ],
        );
    }
}

#[test]
fn people_stay_standing_on_a_platform_going_down() {
    person(
        CharacterInput::default(),
        &[
            (
                r#"
            local lift = part("Lift", Vector3.new(0, 200, 0), Vector3.new(20, 2, 20), true)
            G.move = make("LinearVelocity", { Attachment0 = attach(lift), MaxForce = math.huge }, lift)
            G.turn = make("AngularVelocity", { Attachment0 = attach(lift), MaxTorque = math.huge }, lift)
            "#,
                2,
            ),
            (&hero("hero:PivotTo(CFrame.new(0, 204, 0))"), 60),
            (
                &hero(
                    r#"
            G.Lift.Anchored = false
            G.move.VectorVelocity = Y * -15
            task.wait(0.5)
            local gap = root.Position.Y - G.Lift.Position.Y
            for _ = 1, 60 do
                task.wait()
                near("height", root.Position.Y - G.Lift.Position.Y, gap, 0.1)
                same("floor", hum.FloorMaterial, G.Lift.Material)
            end
            G.done = true
            "#,
                ),
                120,
            ),
            ("same('done', G.done, true)", 1),
        ],
    );
}
