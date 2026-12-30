use playlibre_engine::CharacterInput;
use playlibre_engine::session::start_on;
use playlibre_instance::{ClassKind, InstanceTree, Property, PropertyValue, Vec3};

const DT: f32 = 1.0 / 60.0;

fn world() -> InstanceTree {
    let mut tree = InstanceTree::new();
    let ws = tree.workspace();
    let floor = tree.create(ClassKind::Part, "Floor").unwrap();
    tree.set_parent(floor, Some(ws)).unwrap();
    tree.set(floor, Property::Position, PropertyValue::Vec3(Vec3::new(0.0, -0.5, 0.0))).unwrap();
    tree.set(floor, Property::Size, PropertyValue::Vec3(Vec3::new(400.0, 1.0, 400.0))).unwrap();
    tree.set(floor, Property::Anchored, PropertyValue::Bool(true)).unwrap();
    let folder = tree.create(ClassKind::Folder, "Map").unwrap();
    tree.set_parent(folder, Some(ws)).unwrap();
    for i in 0..4000 {
        let p = tree.create(ClassKind::Part, "P").unwrap();
        tree.set_parent(p, Some(folder)).unwrap();
        let at = Vec3::new((i % 60) as f32 * 6.0 - 180.0, 40.0 + (i / 60) as f32, 150.0);
        tree.set(p, Property::Position, PropertyValue::Vec3(at)).unwrap();
        tree.set(p, Property::Anchored, PropertyValue::Bool(true)).unwrap();
    }
    tree
}

const NPCS: &str = r#"
    local Players = game:GetService("Players")
    local provider = game:GetService("KeyframeSequenceProvider")
    local function sequence(limb, n, speed)
        local s = Instance.new("KeyframeSequence")
        s.Loop = true
        for i = 0, n do
            local frame = Instance.new("Keyframe")
            frame.Time = i / n * 2
            local root = Instance.new("Pose")
            root.Name = "HumanoidRootPart"
            root.Parent = frame
            local torso = Instance.new("Pose")
            torso.Name = "Torso"
            torso.Parent = root
            for _, name in { limb, "Head", "Left Leg" } do
                local p = Instance.new("Pose")
                p.Name = name
                p.CFrame = CFrame.Angles(math.sin(i * speed), 0, math.cos(i * speed))
                p.Parent = torso
            end
            frame.Parent = s
        end
        local a = Instance.new("Animation")
        a.AnimationId = provider:RegisterKeyframeSequence(s)
        return a
    end
    local idle = sequence("Right Arm", 60, 0.3)
    local wave = sequence("Left Arm", 90, 0.5)
    local character = Players.LocalPlayer.Character or Players.LocalPlayer.CharacterAdded:Wait()
    local hum = character:WaitForChild("Humanoid")
    local count = tonumber(_G.NPC_COUNT) or 80
    local began = os.clock()
    local models = {}
    for i = 1, count do
        local model = Players:CreateHumanoidModelFromDescription(hum:GetAppliedDescription(), hum.RigType)
        model.Name = "Npc" .. i
        model.Parent = workspace
        model.HumanoidRootPart.CFrame = CFrame.new((i % 10) * 8 - 40, 3, math.floor(i / 10) * 8 - 40)
        models[i] = model
    end
    print(string.format("built %d in %.1f ms", count, (os.clock() - began) * 1000))
    for i, model in if STILL then {} else models do
        local animator = model.Humanoid:FindFirstChildOfClass("Animator") or Instance.new("Animator", model.Humanoid)
        animator:LoadAnimation(idle):Play()
        local w = animator:LoadAnimation(wave)
        w.Priority = Enum.AnimationPriority.Action
        w:Play()
        model.Humanoid:MoveTo(Vector3.new(-(i % 10) * 8 + 40, 0, 40))
        if WATCH then
            -- What a character's animate script listens to.
            local h = model.Humanoid
            local walk = animator:LoadAnimation(wave)
            local state = "Standing"
            h.Running:Connect(function(speed)
                if speed > 0.5 then
                    if not walk.IsPlaying then walk:Play() end
                elseif walk.IsPlaying then
                    walk:Stop()
                end
            end)
            h.StateChanged:Connect(function(_, new) state = new.Name end)
            h.Jumping:Connect(function() state = "Jumping" end)
            h.FreeFalling:Connect(function() state = "Falling" end)
            h.Climbing:Connect(function() end)
            h.Died:Connect(function() end)
        end
    end
    if CHURN then
        game:GetService("RunService").Heartbeat:Connect(function()
            local p = Instance.new("Part")
            p.Anchored = true
            p.Parent = workspace
            task.defer(p.Destroy, p)
        end)
    end
    print("ready")
"#;

#[test]
#[ignore]
fn animation_cost() {
    let mut tree = world();
    let starter = tree.starter_scripts(ClassKind::StarterPlayerScripts).unwrap();
    let id = tree.create(ClassKind::LocalScript, "Npcs").unwrap();
    tree.set_parent(id, Some(starter)).unwrap();
    let count = std::env::var("NPCS").ok().and_then(|s| s.parse::<u32>().ok()).unwrap_or(80);
    let watch = std::env::var("WATCH").is_ok_and(|w| w == "1");
    let still = std::env::var("STILL").is_ok_and(|w| w == "1");
    let churn = std::env::var("CHURN").is_ok_and(|w| w == "1");
    let source = NPCS
        .replace("or 80", &format!("or {count}"))
        .replace("if WATCH then", &format!("if {watch} then"))
        .replace("if STILL then", &format!("if {still} then"))
        .replace("if CHURN then", &format!("if {churn} then"));
    tree.set(id, Property::Source, PropertyValue::String(source)).unwrap();
    let mut session = start_on(tree, true).unwrap();
    for _ in 0..10 {
        session.step(DT, CharacterInput::default());
    }
    let log: Vec<String> = session.take_log().into_iter().map(|l| l.text).collect();
    eprintln!("{log:?}");
    assert!(log.iter().any(|l| l == "ready"), "{log:?}");
    let frames = std::env::var("FRAMES").ok().and_then(|s| s.parse().ok()).unwrap_or(600);
    session.take_frame_times();
    let began = std::time::Instant::now();
    for _ in 0..frames {
        session.step(DT, CharacterInput::default());
    }
    let took = began.elapsed().as_secs_f64() * 1000.0 / frames as f64;
    eprintln!("frame {took:.3} ms");
    let t = session.take_frame_times();
    let per = |s: f64| s * 1000.0 / frames as f64;
    eprintln!(
        "events {:.3} ms, scripts {:.3} ms, physics {:.3} ms, other {:.3} ms",
        per(t.change_events),
        per(t.scripts),
        per(t.physics),
        per(t.other)
    );
    let log: Vec<String> = session.take_log().into_iter().map(|l| l.text).filter(|l| !l.is_empty()).collect();
    eprintln!("{:?}", &log[..log.len().min(5)]);
}
