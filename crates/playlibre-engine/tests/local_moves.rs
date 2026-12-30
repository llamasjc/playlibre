use playlibre_engine::session::start_on;
use playlibre_engine::{CharacterInput, LogLevel};
use playlibre_instance::{ClassKind, InstanceTree, Property, PropertyValue, Vec3};

const SERVER: &str = r#"
local RS = game:GetService("ReplicatedStorage")
local remote = Instance.new("RemoteEvent")
remote.Name = "Snap"
remote.Parent = RS
local root = workspace:WaitForChild("Noob"):WaitForChild("HumanoidRootPart")
local spot, wrote = root.CFrame, root.CFrame
local since, sent = 0, 0
game:GetService("RunService").Heartbeat:Connect(function(dt)
	if root.CFrame ~= wrote then spot = root.CFrame end
	spot += Vector3.new(8 * dt, 0, 0)
	since += dt
	if since >= 0.5 then since = 0; root.CFrame = spot; wrote = root.CFrame end
	sent += dt
	if sent >= 1 / 15 then
		sent = 0
		for _, p in game.Players:GetPlayers() do remote:FireClient(p, spot) end
	end
	workspace:SetAttribute("Spot", spot.Position.X)
end)
"#;

const CLIENT: &str = r#"
local remote = game:GetService("ReplicatedStorage"):WaitForChild("Snap")
local root = workspace:WaitForChild("Noob"):WaitForChild("HumanoidRootPart")
local s
remote.OnClientEvent:Connect(function(cf)
	local now = os.clock()
	if not s then s = { a = root.CFrame, ta = now - 1 / 15, b = cf, tb = now } return end
	local rt = now - 0.1
	local al = math.clamp((rt - s.ta) / (s.tb - s.ta), 0, 1)
	s.a, s.ta = s.a:Lerp(s.b, al), math.min(rt, now - 1 / 30)
	s.b, s.tb = cf, now
end)
game:GetService("RunService").RenderStepped:Connect(function()
	if not s then return end
	local al = math.clamp((os.clock() - 0.1 - s.ta) / (s.tb - s.ta), 0, 1)
	root.CFrame = s.a:Lerp(s.b, al)
end)
"#;

fn add(
    tree: &mut InstanceTree,
    class: ClassKind,
    parent: Option<playlibre_instance::InstanceId>,
    name: &str,
) -> playlibre_instance::InstanceId {
    let id = tree.create(class, name).unwrap();
    tree.set_parent(id, parent).unwrap();
    id
}

#[test]
fn the_server_keeps_its_own_spot_for_a_part_a_local_script_moves() {
    let mut tree = InstanceTree::new();
    let ws = Some(tree.workspace());
    let floor = add(&mut tree, ClassKind::Part, ws, "Floor");
    tree.set(floor, Property::Position, PropertyValue::Vec3(Vec3::new(0.0, -0.5, 0.0))).unwrap();
    tree.set(floor, Property::Size, PropertyValue::Vec3(Vec3::new(200.0, 1.0, 200.0))).unwrap();
    tree.set(floor, Property::Anchored, PropertyValue::Bool(true)).unwrap();
    let noob = add(&mut tree, ClassKind::Model, ws, "Noob");
    let root = add(&mut tree, ClassKind::Part, Some(noob), "HumanoidRootPart");
    tree.set(root, Property::Position, PropertyValue::Vec3(Vec3::new(-40.0, 3.0, 20.0))).unwrap();
    tree.set(root, Property::Anchored, PropertyValue::Bool(true)).unwrap();
    add(&mut tree, ClassKind::Humanoid, Some(noob), "Humanoid");
    let scripts = tree.service(ClassKind::ServerScriptService);
    let server = add(&mut tree, ClassKind::Script, scripts, "Walk");
    tree.set(server, Property::Source, PropertyValue::String(SERVER.into())).unwrap();
    let folder = tree.starter_scripts(ClassKind::StarterPlayerScripts);
    let client = add(&mut tree, ClassKind::LocalScript, folder, "Draw");
    tree.set(client, Property::Source, PropertyValue::String(CLIENT.into())).unwrap();

    let mut session = start_on(tree, true).unwrap();
    let mut xs = Vec::new();
    for _ in 0..240 {
        session.step(1.0 / 60.0, CharacterInput::default());
        std::thread::sleep(std::time::Duration::from_secs_f64(1.0 / 60.0));
        xs.push(session.runtime().tree().borrow().get_vec3(root, Property::Position).unwrap().x);
    }
    let log = session.take_log();
    assert!(log.iter().all(|l| l.level != LogLevel::Error), "{log:?}");
    let tree = session.runtime().tree().borrow();
    let spot = match tree.get_attribute(tree.workspace(), "Spot") {
        Ok(Some(PropertyValue::Number(x))) => x,
        other => panic!("{other:?}"),
    };
    assert!(spot > -40.0 + 8.0 * 3.5, "the server walked it at its speed: {spot}");
    let drawn = xs[xs.len() - 1] as f64;
    assert!((spot - drawn).abs() < 3.0, "drawn a little behind: {drawn} vs {spot}");
    let jump = xs[60..].windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max);
    assert!(jump < 1.0, "no jumps: {jump}");
}

#[test]
fn the_server_does_not_see_a_local_script_anchor_its_character() {
    let mut tree = InstanceTree::new();
    let ws = Some(tree.workspace());
    let floor = add(&mut tree, ClassKind::Part, ws, "Floor");
    tree.set(floor, Property::Position, PropertyValue::Vec3(Vec3::new(0.0, -0.5, 0.0))).unwrap();
    tree.set(floor, Property::Size, PropertyValue::Vec3(Vec3::new(200.0, 1.0, 200.0))).unwrap();
    tree.set(floor, Property::Anchored, PropertyValue::Bool(true)).unwrap();
    let scripts = tree.service(ClassKind::ServerScriptService);
    let server = add(&mut tree, ClassKind::Script, scripts, "Guard");
    let source = r#"
local player = game.Players.PlayerAdded:Wait()
local char = player.Character or player.CharacterAdded:Wait()
local root = char:WaitForChild("HumanoidRootPart")
while not workspace:GetAttribute("Held") do task.wait() end
workspace:SetAttribute("ServerSaw", root.Anchored)
if root.Anchored then root.Anchored = false end
root.Anchored = false
"#;
    tree.set(server, Property::Source, PropertyValue::String(source.into())).unwrap();
    let folder = tree.starter_scripts(ClassKind::StarterPlayerScripts);
    let client = add(&mut tree, ClassKind::LocalScript, folder, "Hold");
    let source = r#"
local player = game.Players.LocalPlayer
local char = player.Character or player.CharacterAdded:Wait()
local root = char:WaitForChild("HumanoidRootPart")
root.Anchored = true
workspace:SetAttribute("Held", true)
"#;
    tree.set(client, Property::Source, PropertyValue::String(source.into())).unwrap();

    let mut session = start_on(tree, true).unwrap();
    for _ in 0..120 {
        session.step(1.0 / 60.0, CharacterInput::default());
    }
    let log = session.take_log();
    assert!(log.iter().all(|l| l.level != LogLevel::Error), "{log:?}");
    let root = session.character().unwrap().root;
    let tree = session.runtime().tree().borrow();
    assert_eq!(tree.get_attribute(tree.workspace(), "ServerSaw").unwrap(), Some(PropertyValue::Bool(false)));
    assert_eq!(tree.get_bool(root, Property::Anchored), Some(true), "still held on this screen");
}
