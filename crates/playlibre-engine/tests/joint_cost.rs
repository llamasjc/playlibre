//! What joints and tweens cost a frame: welded models resting and falling,
//! doors tweened on welded frames, Motor6D rigs turned by scripts, motor
//! hinges, springs and ropes.
//!
//! `cargo test --release -p playlibre-engine --test joint_cost -- --ignored --nocapture`
//!
//! `JOINTS=200` sets how many of each, `JOINT_FRAMES=300` how many frames.

use std::time::Instant;

use playlibre_engine::CharacterInput;
use playlibre_engine::session::start_on;
use playlibre_instance::{ClassKind, InstanceTree, Property, PropertyValue, Vec3};

mod common;

use common::env;

const SCENE: &str = r#"
    local N = ...
    local TweenService = game:GetService("TweenService")
    local RunService = game:GetService("RunService")
    local function part(at, size, anchored, parent)
        local p = Instance.new("Part")
        p.Size = size
        p.Position = at
        p.Anchored = anchored
        p.Parent = parent or workspace
        return p
    end
    local function weld(a, b)
        local w = Instance.new("WeldConstraint")
        w.Part0, w.Part1 = a, b
        w.Parent = a
    end
    local side = math.ceil(math.sqrt(N))
    local function spot(i, y)
        return Vector3.new((i % side) * 12 - side * 6, y, (i // side) * 12 - side * 6)
    end
    for i = 0, N - 1 do
        local m = Instance.new("Model")
        m.Parent = workspace
        local base = part(spot(i, 1), Vector3.new(4, 1, 4), false, m)
        for k = 1, 6 do
            weld(base, part(spot(i, 1 + k * 0.5), Vector3.new(1, 0.5, 1), false, m))
        end
    end
    local info = TweenInfo.new(2, Enum.EasingStyle.Sine, Enum.EasingDirection.InOut, -1, true)
    for i = 0, N - 1 do
        local m = Instance.new("Model")
        m.Parent = workspace
        local door = part(spot(i, 40), Vector3.new(4, 7, 0.5), true, m)
        for k = 1, 3 do
            weld(door, part(spot(i, 40 + k), Vector3.new(0.5, 0.5, 0.5), false, m))
        end
        TweenService:Create(door, info, { CFrame = door.CFrame * CFrame.Angles(0, 1.5, 0) }):Play()
        local light = part(spot(i, 50), Vector3.new(1, 1, 1), true)
        TweenService:Create(light, info, { Color = Color3.new(1, 0, 0), Transparency = 0.5 }):Play()
    end
    local motors = {}
    for i = 0, N - 1 do
        local hub = part(spot(i, 70), Vector3.new(2, 2, 2), true)
        local arm = part(spot(i, 72), Vector3.new(1, 3, 1), false)
        local m = Instance.new("Motor6D")
        m.Part0, m.Part1 = hub, arm
        m.C0 = CFrame.new(0, 2, 0)
        m.Parent = hub
        motors[#motors + 1] = m
    end
    RunService.Heartbeat:Connect(function()
        local t = os.clock()
        for i, m in motors do
            m.Transform = CFrame.Angles(0, t + i, 0)
        end
    end)
    for i = 0, N - 1 do
        local hub = part(spot(i, 90), Vector3.new(2, 2, 2), true)
        local wheel = part(spot(i, 90) + Vector3.new(2, 0, 0), Vector3.new(1, 2, 2), false)
        local a0, a1 = Instance.new("Attachment", hub), Instance.new("Attachment", wheel)
        a0.Position = Vector3.new(1, 0, 0)
        a1.Position = Vector3.new(-1, 0, 0)
        local h = Instance.new("HingeConstraint")
        h.Attachment0, h.Attachment1 = a0, a1
        h.ActuatorType = Enum.ActuatorType.Motor
        h.AngularVelocity = 3
        h.MotorMaxTorque = 1e6
        h.Parent = hub
        local bob = part(spot(i, 85), Vector3.new(1, 1, 1), false)
        local b0, b1 = Instance.new("Attachment", hub), Instance.new("Attachment", bob)
        local s = Instance.new("SpringConstraint")
        s.Attachment0, s.Attachment1 = b0, b1
        s.Stiffness, s.FreeLength = 200, 4
        s.Parent = hub
        local r = Instance.new("RopeConstraint")
        r.Attachment0, r.Attachment1 = b0, b1
        r.Length = 6
        r.Parent = hub
    end
    for i = 1, N * 10 do
        local x = Instance.new("PathfindingModifier")
        x.Parent = workspace
    end
"#;

#[test]
#[ignore = "timing; run by hand"]
fn joints_and_tweens_cost_little() {
    let n: usize = env("JOINTS", 200);
    let frames: usize = env("JOINT_FRAMES", 300);
    let mut tree = InstanceTree::new();
    let ws = tree.workspace();
    let floor = tree.create(ClassKind::Part, "Floor").unwrap();
    tree.set(floor, Property::Position, PropertyValue::Vec3(Vec3::new(0.0, -0.5, 0.0))).unwrap();
    tree.set(floor, Property::Size, PropertyValue::Vec3(Vec3::new(2048.0, 1.0, 2048.0))).unwrap();
    tree.set(floor, Property::Anchored, PropertyValue::Bool(true)).unwrap();
    tree.set_parent(floor, Some(ws)).unwrap();
    let script = tree.create(ClassKind::Script, "Scene").unwrap();
    let source = SCENE.replace("local N = ...", &format!("local N = {n}"));
    tree.set(script, Property::Source, PropertyValue::String(source)).unwrap();
    tree.set_parent(script, Some(ws)).unwrap();
    let mut session = start_on(tree, false).unwrap();
    for _ in 0..30 {
        session.step(1.0 / 60.0, CharacterInput::default());
    }
    let t = Instant::now();
    let mut worst = 0.0f64;
    for _ in 0..frames {
        let f = Instant::now();
        session.step(1.0 / 60.0, CharacterInput::default());
        worst = worst.max(f.elapsed().as_secs_f64() * 1e3);
    }
    let each = t.elapsed().as_secs_f64() * 1e3 / frames as f64;
    let log = session.take_log();
    assert!(log.iter().all(|l| l.level != playlibre_engine::LogLevel::Error), "{log:?}");
    println!("joints cost: {n} of each, {each:.2} ms a frame, worst {worst:.2} ms");
}
