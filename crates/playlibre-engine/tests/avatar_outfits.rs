//! Outfits and morphs: descriptions applied to characters, accessories
//! and clothes put on by scripts.

use playlibre_engine::CharacterInput;
use playlibre_engine::session::{PlaySession, start_on};
use playlibre_instance::{ClassKind, InstanceId, InstanceTree, Property, PropertyValue, Vec3};

const DT: f32 = 1.0 / 60.0;

fn part(tree: &mut InstanceTree, class: ClassKind, name: &str, pos: Vec3, size: Vec3) -> InstanceId {
    let id = tree.create(class, name).unwrap();
    tree.set_parent(id, Some(tree.workspace())).unwrap();
    tree.set(id, Property::Position, PropertyValue::Vec3(pos)).unwrap();
    tree.set(id, Property::Size, PropertyValue::Vec3(size)).unwrap();
    tree.set(id, Property::Anchored, PropertyValue::Bool(true)).unwrap();
    id
}

fn session() -> PlaySession {
    let mut tree = InstanceTree::new();
    part(&mut tree, ClassKind::Part, "Floor", Vec3::new(0.0, -0.5, 0.0), Vec3::new(200.0, 1.0, 200.0));
    let spawn = part(
        &mut tree,
        ClassKind::SpawnLocation,
        "Spawn",
        Vec3::new(0.0, 0.5, 0.0),
        Vec3::new(6.0, 1.0, 6.0),
    );
    tree.set(spawn, Property::SpawnShield, PropertyValue::Number(0.0)).unwrap();
    let mut session = start_on(tree, true).unwrap();
    for _ in 0..30 {
        session.step(DT, CharacterInput::default());
    }
    session
}

fn run(session: &mut PlaySession, src: &str, frames: usize) -> Vec<String> {
    let src = format!(
        "local player = game:GetService('Players'):GetPlayers()[1]\nlocal character = player.Character\nlocal h = character:FindFirstChildOfClass('Humanoid')\n{src}"
    );
    session.runtime().run("test", &src).expect("script runs");
    for _ in 0..frames {
        session.step(DT, CharacterInput::default());
    }
    session.take_log().into_iter().map(|l| l.text).collect()
}

fn has(log: &[String], line: &str) {
    assert!(log.iter().any(|l| l == line), "{line:?} not in {log:?}");
}

const HAT: &str = r#"
    local function hat(name)
        local acc = Instance.new("Accessory")
        acc.Name = name
        local handle = Instance.new("Part")
        handle.Name = "Handle"
        handle.Size = Vector3.new(2, 1, 2)
        handle.Parent = acc
        local a = Instance.new("Attachment")
        a.Name = "HatAttachment"
        a.Position = Vector3.new(0, -0.5, 0)
        a.Parent = handle
        return acc, handle
    end
    local function on_head(handle)
        local head = character.Head
        local top = head.Position.Y + head.Size.Y / 2
        return string.format("%.1f %.1f", handle.Position.Y - top, ((handle.Position - head.Position) * Vector3.new(1, 0, 1)).Magnitude)
    end
"#;

/// A hat given with AddAccessory sits on the head and stays there as the
/// character walks, instead of dropping to the floor.
#[test]
fn an_added_accessory_sits_on_the_head() {
    let mut s = session();
    let log = run(
        &mut s,
        &format!(
            r#"{HAT}
            local acc, handle = hat("Cap")
            h:AddAccessory(acc)
            task.wait(0.5)
            print("on head", on_head(handle))
            print("parent", acc.Parent == character)
            "#
        ),
        60,
    );
    has(&log, "on head 0.5 0.0");
    has(&log, "parent true");
    let forward = CharacterInput { move_dir: Vec3::new(1.0, 0.0, 0.0), ..Default::default() };
    for _ in 0..60 {
        s.step(DT, forward);
    }
    for _ in 0..30 {
        s.step(DT, CharacterInput::default());
    }
    let log = run(&mut s, &format!("{HAT}\nprint('after walk', on_head(character.Cap.Handle))"), 1);
    has(&log, "after walk 0.5 0.0");
}

/// Morph scripts clone accessories straight into the character: those go
/// on the head too.
#[test]
fn an_accessory_cloned_into_the_character_goes_on() {
    let mut s = session();
    let log = run(
        &mut s,
        &format!(
            r#"{HAT}
            local acc, handle = hat("Crown")
            acc.Parent = character
            task.wait(0.5)
            print("on head", on_head(handle))
            "#
        ),
        60,
    );
    has(&log, "on head 0.5 0.0");
}

/// ApplyDescription changes body colours, clothes, the face and the body
/// size, and GetAppliedDescription reports what was applied.
#[test]
fn apply_description_dresses_the_character() {
    let mut s = session();
    let log = run(
        &mut s,
        r#"
        local finished = 0
        h.ApplyDescriptionFinished:Connect(function() finished += 1 end)
        local height = character.Torso.Size.Y
        local d = h:GetAppliedDescription()
        d.TorsoColor = Color3.new(1, 0, 0)
        d.LeftLegColor = Color3.new(0, 0, 1)
        d.Shirt = 111
        d.Pants = 222
        d.GraphicTShirt = 333
        d.Face = 444
        d.HeightScale = 1.5
        h:ApplyDescription(d)
        task.wait()
        print("torso", tostring(character.Torso.Color), tostring(character.BodyColors.TorsoColor3))
        print("leg", tostring(character["Left Leg"].Color))
        print("shirt", character:FindFirstChildOfClass("Shirt").ShirtTemplate)
        print("pants", character:FindFirstChildOfClass("Pants").PantsTemplate)
        print("tshirt", character:FindFirstChildOfClass("ShirtGraphic").Graphic)
        print("face", character.Head.face.Texture, character.LeftEye.Transparency)
        print(string.format("taller %.2f", character.Torso.Size.Y / height))
        local back = h:GetAppliedDescription()
        print("applied", back.Shirt, back.Pants, back.GraphicTShirt, back.Face, back.HeightScale, tostring(back.TorsoColor))
        print("finished", finished)
        -- Taking the shirt and face off again.
        back.Shirt = 0
        back.Face = 0
        h:ApplyDescription(back)
        print("shirt off", character:FindFirstChildOfClass("Shirt") == nil, character.Head:FindFirstChild("face") == nil,
            character.LeftEye.Transparency)
        print("pants kept", character:FindFirstChildOfClass("Pants") ~= nil)
        "#,
        10,
    );
    has(&log, "torso 1, 0, 0 1, 0, 0");
    has(&log, "leg 0, 0, 1");
    has(&log, "shirt rbxassetid://111");
    has(&log, "pants rbxassetid://222");
    has(&log, "tshirt rbxassetid://333");
    has(&log, "face rbxassetid://444 1");
    has(&log, "taller 1.50");
    has(&log, "applied 111 222 333 444 1.5 1, 0, 0");
    has(&log, "finished 1");
    has(&log, "shirt off true true 0");
    has(&log, "pants kept true");
}

/// A copy made from a player's description wears that description, and a
/// copy made from a changed description wears the change.
#[test]
fn models_made_from_a_description_wear_it() {
    let mut s = session();
    let log = run(
        &mut s,
        r#"
        local Players = game:GetService("Players")
        local d = Players:GetHumanoidDescriptionFromUserId(player.UserId)
        d.Shirt = 55
        d.HeadColor = Color3.new(0, 1, 0)
        local m = Players:CreateHumanoidModelFromDescription(d, Enum.HumanoidRigType.R6)
        print("copy shirt", m:FindFirstChildOfClass("Shirt").ShirtTemplate)
        print("copy head", tostring(m.Head.Color))
        print("player untouched", character:FindFirstChildOfClass("Shirt") == nil)
        Instance.new("ForceField", character)
        local shielded = Players:CreateHumanoidModelFromDescription(h:GetAppliedDescription(), h.RigType)
        print("copy shield", shielded:FindFirstChildOfClass("ForceField"))
        "#,
        2,
    );
    has(&log, "copy shirt rbxassetid://55");
    has(&log, "copy head 0, 1, 0");
    has(&log, "player untouched true");
    has(&log, "copy shield nil");
}

/// ApplyDescriptionReset takes off accessories the description doesn't
/// list; ApplyDescription leaves them.
#[test]
fn reset_takes_off_other_accessories() {
    let mut s = session();
    let log = run(
        &mut s,
        &format!(
            r#"{HAT}
            local acc = hat("Cap")
            h:AddAccessory(acc)
            local d = Instance.new("HumanoidDescription")
            h:ApplyDescription(d)
            print("kept", acc.Parent == character)
            h:ApplyDescriptionReset(d)
            print("gone", acc.Parent == nil)
            "#
        ),
        2,
    );
    has(&log, "kept true");
    has(&log, "gone true");
}

fn labels(s: &PlaySession, eye: Vec3) -> Vec<playlibre_engine::labels::Label> {
    let tree = s.runtime().tree().borrow();
    let own = s.character().map(|c| c.model);
    playlibre_engine::labels::labels(&tree, eye, s.local_player(), own)
}

/// Names and health bars over characters follow their humanoids'
/// settings, and the player's own character has none.
#[test]
fn name_and_health_labels_follow_the_settings() {
    let mut s = session();
    run(
        &mut s,
        r#"
        local function npc(name, x)
            local m = character:Clone()
            m.Name = name
            for _, d in m:GetDescendants() do if d:IsA("BasePart") then d.Anchored = true end end
            m.Parent = workspace
            m:PivotTo(CFrame.new(x, 3, 30))
            return m.Humanoid
        end
        npc("Guard", 0)
        local hurt = npc("Hurt", 6); hurt.Health = 40
        local hidden = npc("Hidden", -6); hidden.DisplayDistanceType = Enum.HumanoidDisplayDistanceType.None
        local short = npc("Short", 12); short.DisplayDistanceType = Enum.HumanoidDisplayDistanceType.Subject
        short.NameDisplayDistance = 5
        local always = npc("Always", -12); always.HealthDisplayType = Enum.HumanoidHealthDisplayType.AlwaysOn
        always.DisplayName = "Captain"
        local never = npc("Never", 18); never.Health = 10
        never.HealthDisplayType = Enum.HumanoidHealthDisplayType.AlwaysOff
        "#,
        3,
    );
    let eye = Vec3::new(0.0, 5.0, 0.0);
    let got = labels(&s, eye);
    let tree = s.runtime().tree().clone();
    let shown: Vec<(String, Option<String>, Option<f32>)> = got
        .iter()
        .map(|l| {
            let model = tree.borrow().parent(l.humanoid).unwrap().unwrap();
            (tree.borrow().name(model).unwrap().to_owned(), l.name.clone(), l.health)
        })
        .collect();
    let find = |n: &str| shown.iter().find(|(m, _, _)| m == n).cloned();
    assert_eq!(find("Guard"), Some(("Guard".into(), Some("Guard".into()), None)), "{shown:?}");
    assert_eq!(find("Hurt"), Some(("Hurt".into(), Some("Hurt".into()), Some(0.4))), "{shown:?}");
    assert_eq!(find("Hidden"), None, "{shown:?}");
    assert_eq!(find("Short"), None, "too far for its own 5 studs: {shown:?}");
    assert_eq!(find("Always"), Some(("Always".into(), Some("Captain".into()), Some(1.0))), "{shown:?}");
    assert_eq!(find("Never").map(|f| f.2), Some(None), "{shown:?}");
    assert!(shown.iter().all(|(m, _, _)| m != "Player1"), "no label on your own character: {shown:?}");

    // The viewer's own name distance shortens everyone else's labels.
    run(&mut s, "player.NameDisplayDistance = 10", 1);
    let got = labels(&s, eye);
    assert!(got.iter().all(|l| l.name.is_none()), "{got:?}");

    // A wall hides labels behind it.
    run(
        &mut s,
        r#"player.NameDisplayDistance = 100
        local wall = Instance.new("Part")
        wall.Anchored = true
        wall.Size = Vector3.new(100, 30, 1)
        wall.Position = Vector3.new(0, 5, 15)
        wall.Parent = workspace"#,
        1,
    );
    assert!(labels(&s, eye).is_empty(), "behind the wall");
}

/// A game set to click-to-move walks the character to where the player
/// clicks; Scriptable hands the keys over to the game's scripts.
#[test]
fn click_to_move_walks_there() {
    let mut s = session();
    assert_eq!(s.movement_modes(), Default::default());
    run(
        &mut s,
        "game:GetService('StarterPlayer').DevComputerMovementMode = Enum.DevComputerMovementMode.ClickToMove",
        1,
    );
    assert!(s.movement_modes().click_to_move);
    run(&mut s, "player.DevTouchMovementMode = Enum.DevTouchMovementMode.ClickToMove", 1);
    assert!(s.movement_modes().tap_to_move);
    let root = s.character().unwrap().root;
    s.walk_to(Vec3::new(15.0, 0.0, 10.0));
    for _ in 0..240 {
        s.step(DT, CharacterInput::default());
    }
    let at = s.runtime().tree().borrow().get_vec3(root, Property::Position).unwrap();
    assert!((at.x - 15.0).abs() < 1.5 && (at.z - 10.0).abs() < 1.5, "walked there: {at:?}");
    run(&mut s, "player.DevComputerMovementMode = Enum.DevComputerMovementMode.Scriptable", 1);
    assert!(s.movement_modes().keys_off && !s.movement_modes().click_to_move);
}

/// A game that locks the camera in first person keeps it there.
#[test]
fn games_can_force_first_person() {
    let mut s = session();
    run(&mut s, "game:GetService('StarterPlayer').CameraMode = Enum.CameraMode.LockFirstPerson", 1);
    assert!(s.runtime().camera_settings().0);
    run(
        &mut s,
        "game:GetService('StarterPlayer').CameraMode = Enum.CameraMode.Classic; player.CameraMode = Enum.CameraMode.LockFirstPerson",
        1,
    );
    assert!(s.runtime().camera_settings().0);
}
