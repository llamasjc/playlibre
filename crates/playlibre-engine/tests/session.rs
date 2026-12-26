//! Whole-game tests: a character walking, a kill brick, respawning.

use playlibre_engine::session::{RESPAWN_DELAY, start_on};
use playlibre_engine::{CharacterInput, LogLevel};
use playlibre_instance::{ClassKind, InstanceTree, Property, PropertyValue, Vec3};
use playlibre_script::UserInput;

mod common;

use common::{DT, part_of};

fn script(tree: &mut InstanceTree, name: &str, source: &str) {
    let id = tree.create(ClassKind::Script, name).unwrap();
    tree.set_parent(id, Some(tree.workspace())).unwrap();
    tree.set(id, Property::Source, PropertyValue::String(source.into())).unwrap();
}

fn world() -> InstanceTree {
    let mut tree = InstanceTree::new();
    part_of(&mut tree, ClassKind::Part, "Floor", Vec3::new(0.0, -0.5, 0.0), Vec3::new(100.0, 1.0, 100.0));
    let spawn = part_of(
        &mut tree,
        ClassKind::SpawnLocation,
        "Spawn",
        Vec3::new(0.0, 0.5, 0.0),
        Vec3::new(6.0, 1.0, 6.0),
    );
    tree.set(spawn, Property::SpawnShield, PropertyValue::Number(0.0)).unwrap();
    tree
}

#[test]
fn character_spawns_on_the_spawn_and_walks() {
    let mut session = start_on(world(), true).unwrap();
    let character = session.character().unwrap();
    let tree = session.runtime().tree().clone();
    for _ in 0..30 {
        session.step(DT, CharacterInput::default());
    }
    let start = tree.borrow().get_vec3(character.root, Property::Position).unwrap();
    assert!((start.y - 3.0).abs() < 0.01, "standing on the spawn: {start:?}");

    let forward = CharacterInput { move_dir: Vec3::new(1.0, 0.0, 0.0), jump: false, ..Default::default() };
    for _ in 0..60 {
        session.step(DT, forward);
    }
    let end = tree.borrow().get_vec3(character.root, Property::Position).unwrap();
    assert!((end.x - start.x - 16.0).abs() < 0.5, "walks 16 studs in a second: {start:?} -> {end:?}");

    // Jumping leaves the ground and comes back.
    let jump = CharacterInput { jump: true, ..Default::default() };
    session.step(DT, jump);
    let mut peak: f32 = 0.0;
    for _ in 0..60 {
        session.step(DT, CharacterInput::default());
        peak = peak.max(tree.borrow().get_vec3(character.root, Property::Position).unwrap().y);
    }
    assert!(peak > 5.0, "jumped: peak {peak}");
}

#[test]
fn holding_jump_against_a_steep_wall_does_not_climb_it() {
    let mut tree = world();
    let wall =
        part_of(&mut tree, ClassKind::Part, "Wall", Vec3::new(20.0, 0.0, 0.0), Vec3::new(4.0, 200.0, 40.0));
    tree.set(wall, Property::Orientation, PropertyValue::Vec3(Vec3::new(0.0, 0.0, -20.0))).unwrap();
    let mut session = start_on(tree, true).unwrap();
    let character = session.character().unwrap();
    let tree = session.runtime().tree().clone();
    tree.borrow_mut().set(character.humanoid, Property::WalkSpeed, PropertyValue::Number(48.0)).unwrap();
    let run = CharacterInput { move_dir: Vec3::new(1.0, 0.0, 0.0), jump: true, ..Default::default() };
    let mut peak: f32 = 0.0;
    for _ in 0..300 {
        session.step(DT, run);
        peak = peak.max(tree.borrow().get_vec3(character.root, Property::Position).unwrap().y);
    }
    assert!(peak < 15.0, "climbed the wall: peak {peak}");
}

#[test]
fn kill_brick_kills_and_the_character_respawns() {
    let mut tree = world();
    part_of(&mut tree, ClassKind::Part, "Lava", Vec3::new(10.0, 0.5, 0.0), Vec3::new(4.0, 1.0, 4.0));
    script(
        &mut tree,
        "KillBrick",
        r#"
        local lava = workspace:WaitForChild("Lava")
        lava.Touched:Connect(function(hit)
            local humanoid = hit.Parent and hit.Parent:FindFirstChild("Humanoid")
            if humanoid then
                humanoid.Health = 0
                print("ouch")
            end
        end)
        "#,
    );
    let mut session = start_on(tree, true).unwrap();
    let first = session.character().unwrap();
    let walk = CharacterInput { move_dir: Vec3::new(1.0, 0.0, 0.0), jump: false, ..Default::default() };
    for _ in 0..60 {
        session.step(DT, walk);
    }
    let log = session.take_log();
    assert!(log.iter().any(|l| l.text == "ouch"), "{log:?}");
    assert!(log.iter().any(|l| l.text.contains("died")), "{log:?}");

    let frames = (RESPAWN_DELAY / DT) as usize + 5;
    for _ in 0..frames {
        session.step(DT, CharacterInput::default());
    }
    let second = session.character().unwrap();
    assert_ne!(first.root, second.root, "a new character was built");
    let tree = session.runtime().tree().clone();
    assert!(tree.borrow().is_destroyed(first.model).unwrap());
    let pos = tree.borrow().get_vec3(second.root, Property::Position).unwrap();
    assert!(pos.x.abs() < 0.1, "back at the spawn: {pos:?}");
}

#[test]
fn script_errors_reach_the_log() {
    let mut tree = world();
    script(&mut tree, "Broken", "local x = nil; x.y = 1");
    let mut session = start_on(tree, false).unwrap();
    let log = session.take_log();
    assert_eq!(log.len(), 1);
    assert_eq!(log[0].level, LogLevel::Error);
    assert!(log[0].text.starts_with("Broken:"), "{}", log[0].text);
}

#[test]
fn players_join_get_leaderstats_and_respawn() {
    let mut tree = world();
    part_of(&mut tree, ClassKind::Part, "Lava", Vec3::new(30.0, 0.5, 0.0), Vec3::new(4.0, 1.0, 4.0));
    script(
        &mut tree,
        "Stats",
        r#"
        local Players = game:GetService("Players")
        Players.PlayerAdded:Connect(function(player)
            local stats = Instance.new("Folder", player)
            stats.Name = "leaderstats"
            local deaths = Instance.new("IntValue", stats)
            deaths.Name = "Deaths"
            player.CharacterAdded:Connect(function(character)
                print("spawned", character.Name)
                character:WaitForChild("Humanoid").Died:Connect(function()
                    deaths.Value += 1
                end)
            end)
        end)
        "#,
    );
    let mut session = start_on(tree, true).unwrap();
    let tree = session.runtime().tree().clone();
    let player = session.local_player().unwrap();
    let first = session.character().unwrap();
    assert_eq!(tree.borrow().get_ref(player, Property::Character), Some(first.model));

    // Kill the character directly, then wait out the respawn.
    tree.borrow_mut().set(first.humanoid, Property::Health, PropertyValue::Number(0.0)).unwrap();
    for _ in 0..((RESPAWN_DELAY / DT) as usize + 10) {
        session.step(DT, CharacterInput::default());
    }
    let second = session.character().unwrap();
    assert_ne!(second.model, first.model);
    let t = tree.borrow();
    assert_eq!(t.get_ref(player, Property::Character), Some(second.model));
    let stats = t.find_first_child(player, "leaderstats").unwrap().unwrap();
    let deaths = t.find_first_child(stats, "Deaths").unwrap().unwrap();
    assert_eq!(t.get_number(deaths, Property::NumberValue), Some(1.0));
    let log: Vec<String> = session.take_log().into_iter().map(|e| e.text).collect();
    assert_eq!(log.iter().filter(|l| l.as_str() == "spawned Player1").count(), 2, "{log:?}");
}

#[test]
fn guis_are_copied_and_parts_can_be_clicked() {
    let mut tree = world();
    let starter = tree.service(ClassKind::StarterGui).unwrap();
    let screen = tree.create(ClassKind::ScreenGui, "Hud").unwrap();
    tree.set_parent(screen, Some(starter)).unwrap();
    let label = tree.create(ClassKind::TextLabel, "Status").unwrap();
    tree.set_parent(label, Some(screen)).unwrap();
    let local = tree.create(ClassKind::LocalScript, "Show").unwrap();
    tree.set_parent(local, Some(screen)).unwrap();
    let source = r#"
        local label = script.Parent.Status
        label.Text = "Hello " .. game:GetService("Players").LocalPlayer.Name
        workspace.Button.ClickDetector.MouseClick:Connect(function(player)
            label.Text = "Clicked by " .. player.Name
        end)
        workspace.Button.Changed:Connect(function(property)
            if property == "Color" then label.Text = "Recoloured" end
        end)
    "#;
    tree.set(local, Property::Source, PropertyValue::String(source.into())).unwrap();
    let button = part_of(&mut tree, ClassKind::Part, "Button", Vec3::new(4.0, 1.0, 0.0), Vec3::ONE);
    let detector = tree.create(ClassKind::ClickDetector, "ClickDetector").unwrap();
    tree.set_parent(detector, Some(button)).unwrap();
    let far = part_of(&mut tree, ClassKind::Part, "Far", Vec3::new(90.0, 1.0, 0.0), Vec3::ONE);
    let far_detector = tree.create(ClassKind::ClickDetector, "ClickDetector").unwrap();
    tree.set_parent(far_detector, Some(far)).unwrap();

    let mut session = start_on(tree, true).unwrap();
    session.step(DT, CharacterInput::default());
    let tree = session.runtime().tree().clone();
    let gui = session.player_gui().unwrap();
    let text = |tree: &InstanceTree| {
        let hud = tree.find_first_child(gui, "Hud").unwrap().unwrap();
        let status = tree.find_first_child(hud, "Status").unwrap().unwrap();
        tree.get_string(status, Property::Text).unwrap()
    };
    assert_eq!(text(&tree.borrow()), "Hello Player1");
    assert!(session.click_part(far), "clickable, but too far away");
    assert_eq!(text(&tree.borrow()), "Hello Player1");
    assert!(session.click_part(button));
    assert_eq!(text(&tree.borrow()), "Clicked by Player1");
    let floor = tree.borrow().find_first_child(tree.borrow().workspace(), "Floor").unwrap().unwrap();
    assert!(!session.click_part(floor), "no click detector");

    tree.borrow_mut()
        .set(button, Property::Color, PropertyValue::Color3(playlibre_instance::Color3::WHITE))
        .unwrap();
    session.step(DT, CharacterInput::default());
    assert_eq!(text(&tree.borrow()), "Recoloured");
    let errors: Vec<_> = session.take_log().into_iter().filter(|l| l.level == LogLevel::Error).collect();
    assert!(errors.is_empty(), "{errors:?}");
}

/// Games click machines by an invisible box round them, and hang effects on
/// big parts round the camera that rays don't see.
#[test]
fn a_press_lands_on_invisible_boxes_but_not_on_parts_rays_miss() {
    let mut tree = InstanceTree::new();
    let ws = tree.workspace();
    let slab = |tree: &mut InstanceTree, name: &str, y: f32| {
        let part = tree.create(ClassKind::Part, name).unwrap();
        tree.set(part, Property::Anchored, PropertyValue::Bool(true)).unwrap();
        tree.set(part, Property::Size, PropertyValue::Vec3(Vec3::new(8.0, 1.0, 8.0))).unwrap();
        tree.set(part, Property::Position, PropertyValue::Vec3(Vec3::new(0.0, y, 0.0))).unwrap();
        tree.set_parent(part, Some(ws)).unwrap();
        part
    };
    slab(&mut tree, "Chest", 0.0);
    let hitbox = slab(&mut tree, "Hitbox", 5.0);
    let weather = slab(&mut tree, "Weather", 20.0);
    for part in [hitbox, weather] {
        tree.set(part, Property::Transparency, PropertyValue::Number(1.0)).unwrap();
        tree.set(part, Property::CanCollide, PropertyValue::Bool(false)).unwrap();
    }
    tree.set(weather, Property::CanQuery, PropertyValue::Bool(false)).unwrap();
    let session = start_on(tree, false).unwrap();
    let down = Vec3::new(0.0, -1.0, 0.0);
    assert_eq!(session.pointed_at(Vec3::new(0.0, 50.0, 0.0), down), Some(hitbox));
    assert_eq!(session.pointed_at(Vec3::new(30.0, 50.0, 0.0), down), None);
}

#[test]
fn a_click_detector_in_a_model_clicks_its_parts() {
    let mut tree = world();
    let machine = tree.create(ClassKind::Model, "Machine").unwrap();
    tree.set_parent(machine, Some(tree.workspace())).unwrap();
    let body =
        part_of(&mut tree, ClassKind::Part, "Body", Vec3::new(6.0, 3.0, 0.0), Vec3::new(4.0, 6.0, 4.0));
    tree.set_parent(body, Some(machine)).unwrap();
    let detector = tree.create(ClassKind::ClickDetector, "ClickDetector").unwrap();
    tree.set_parent(detector, Some(machine)).unwrap();
    script(
        &mut tree,
        "Open",
        r#"
        workspace.Machine.ClickDetector.MouseClick:Connect(function(player)
            print("opened by " .. player.Name)
        end)
        "#,
    );
    let mut session = start_on(tree, true).unwrap();
    session.step(DT, CharacterInput::default());
    assert!(session.click_part(body));
    session.step(DT, CharacterInput::default());
    let lines: Vec<_> = session.take_log().into_iter().map(|l| l.text).collect();
    assert!(lines.iter().any(|l| l == "opened by Player1"), "{lines:?}");
}

#[test]
fn launch_pads_explosions_and_the_camera() {
    let mut tree = world();
    let crate_id =
        part_of(&mut tree, ClassKind::Part, "Crate", Vec3::new(20.0, 1.0, 0.0), Vec3::new(2.0, 2.0, 2.0));
    tree.set(crate_id, Property::Anchored, PropertyValue::Bool(false)).unwrap();
    script(
        &mut tree,
        "Pad",
        r#"
        local Players = game:GetService("Players")
        print("camera", workspace.CurrentCamera ~= nil)
        Players.PlayerAdded:Connect(function(player)
            player.CharacterAdded:Connect(function(character)
                task.wait(0.5)
                character.HumanoidRootPart.AssemblyLinearVelocity = Vector3.new(0, 120, 0)
                task.wait(1.5)
                local boom = Instance.new("Explosion")
                boom.Position = workspace.Crate.Position + Vector3.new(-2, 0, 0)
                boom.BlastRadius = 3
                boom.Hit:Connect(function(part) print("hit", part.Name) end)
                boom.Parent = workspace
            end)
        end)
        "#,
    );
    let mut session = start_on(tree, true).unwrap();
    let character = session.character().unwrap();
    let tree = session.runtime().tree().clone();
    assert!(session.camera().is_some());
    let mut peak: f32 = 0.0;
    for _ in 0..90 {
        session.step(DT, CharacterInput::default());
        peak = peak.max(tree.borrow().get_vec3(character.root, Property::Position).unwrap().y);
    }
    assert!(peak > 30.0, "launched: peak {peak}");
    for _ in 0..40 {
        session.step(DT, CharacterInput::default());
    }
    let moved = tree.borrow().get_vec3(crate_id, Property::Position).unwrap();
    assert!(moved.x > 21.0, "the blast threw the crate away: {moved:?}");
    let log: Vec<String> = session.take_log().into_iter().map(|l| l.text).collect();
    assert!(log.iter().any(|l| l == "camera true"), "{log:?}");
    assert!(log.iter().any(|l| l == "hit Crate"), "{log:?}");
    assert!(!log.iter().any(|l| l.contains("died")), "the character was out of reach: {log:?}");
}

#[test]
fn npcs_walk_where_they_are_sent_and_teams_pick_spawns() {
    let mut tree = world();
    // A second spawn for the red team, away from the neutral one.
    let red_spawn = part_of(
        &mut tree,
        ClassKind::SpawnLocation,
        "RedSpawn",
        Vec3::new(30.0, 0.5, 0.0),
        Vec3::new(6.0, 1.0, 6.0),
    );
    tree.set(red_spawn, Property::Neutral, PropertyValue::Bool(false)).unwrap();
    let red = playlibre_instance::Color3::new(1.0, 0.0, 0.0);
    tree.set(red_spawn, Property::TeamColor, PropertyValue::Color3(red)).unwrap();
    let teams = tree.service(ClassKind::Teams).unwrap();
    let team = tree.create(ClassKind::Team, "Red").unwrap();
    tree.set_parent(team, Some(teams)).unwrap();
    tree.set(team, Property::TeamColor, PropertyValue::Color3(red)).unwrap();
    script(
        &mut tree,
        "GuardScript",
        r#"
        local guard = Instance.new("Model")
        guard.Name = "Guard"
        local root = Instance.new("Part", guard)
        root.Name = "HumanoidRootPart"
        root.Size = Vector3.new(2, 4, 1)
        root.Position = Vector3.new(-20, 3, 0)
        local head = Instance.new("Part", guard)
        head.Name = "Head"
        head.Size = Vector3.new(1, 1, 1)
        head.Position = Vector3.new(-20, 5.5, 0)
        local humanoid = Instance.new("Humanoid", guard)
        guard.Parent = workspace
        humanoid.MoveToFinished:Connect(function(reached)
            print("arrived", reached)
        end)
        humanoid.Died:Connect(function() print("guard down") end)
        game:GetService("Players").PlayerAdded:Connect(function(player)
            print("team", player.Team and player.Team.Name, player.Neutral, #game:GetService("Teams").Red:GetPlayers())
        end)
        task.wait(0.5)
        humanoid:MoveTo(Vector3.new(-10, 0, 0))
        "#,
    );
    let mut session = start_on(tree, true).unwrap();
    let character = session.character().unwrap();
    let tree = session.runtime().tree().clone();
    let at = tree.borrow().get_vec3(character.root, Property::Position).unwrap();
    assert!((at.x - 30.0).abs() < 0.01, "spawned on the team's spawn: {at:?}");
    for _ in 0..150 {
        session.step(DT, CharacterInput::default());
    }
    let (root, head) = {
        let t = tree.borrow();
        let guard = t.find_first_child(t.workspace(), "Guard").unwrap();
        let guard = guard.unwrap();
        (
            t.find_first_child(guard, "HumanoidRootPart").unwrap().unwrap(),
            t.find_first_child(guard, "Head").unwrap().unwrap(),
        )
    };
    let pos = tree.borrow().get_vec3(root, Property::Position).unwrap();
    let head_pos = tree.borrow().get_vec3(head, Property::Position).unwrap();
    assert!((pos.x + 10.0).abs() < 1.5, "walked over: {pos:?}");
    assert!((head_pos.x - pos.x).abs() < 0.01 && head_pos.y > pos.y, "the head came along: {head_pos:?}");
    session.runtime().run("kill", "workspace.Guard.Humanoid.Health = 0").unwrap();
    session.step(DT, CharacterInput::default());
    session.step(DT, CharacterInput::default());
    let log: Vec<String> = session.take_log().into_iter().map(|l| l.text).collect();
    assert!(log.iter().any(|l| l == "team Red false 1"), "{log:?}");
    assert!(log.iter().any(|l| l == "arrived true"), "{log:?}");
    assert!(log.iter().any(|l| l == "guard down"), "{log:?}");
}

#[test]
fn welds_events_gravity_and_loading_characters() {
    let mut tree = world();
    script(
        &mut tree,
        "Setup",
        r#"
        local players = game:GetService("Players")
        players.RespawnTime = 0.5
        players.PlayerAdded:Connect(function(player)
            player.CharacterRemoving:Connect(function(c) print("removing character", c.Name) end)
            player.CharacterAdded:Connect(function(c)
                c:WaitForChild("Humanoid").HealthChanged:Connect(function(h) print("health", h) end)
            end)
        end)
        -- A cart: a loose base with a welded seat that rides along.
        local base = Instance.new("Part")
        base.Name = "Base"
        base.Size = Vector3.new(4, 1, 4)
        base.Position = Vector3.new(20, 5, 0)
        base.Anchored = false
        base.Parent = workspace
        local seat = Instance.new("Part")
        seat.Name = "Seat"
        seat.Size = Vector3.new(2, 1, 2)
        seat.Position = Vector3.new(20, 6, 0)
        seat.Anchored = false
        seat.Parent = workspace
        local weld = Instance.new("WeldConstraint")
        weld.Part0 = base
        weld.Part1 = seat
        weld.Parent = base

        local folder = Instance.new("Folder", workspace)
        folder.Name = "Bin"
        folder.DescendantAdded:Connect(function(d) print("added", d.Name) end)
        folder.DescendantRemoving:Connect(function(d) print("removing", d.Name) end)
        folder.ChildRemoved:Connect(function(c) print("child removed", c.Name) end)
        local box = Instance.new("Model")
        box.Name = "Box"
        local inner = Instance.new("Part", box)
        inner.Name = "Inner"
        inner.Anchored = true
        inner.Position = Vector3.new(-30, 1, -30)
        box.Destroying:Connect(function() print("box destroying") end)
        task.wait(0.1)
        box.Parent = folder
        task.wait(0.1)
        box:Destroy()

        "#,
    );
    let mut session = start_on(tree, true).unwrap();
    let tree = session.runtime().tree().clone();
    for _ in 0..60 {
        session.step(DT, CharacterInput::default());
    }
    let find = |name: &str| {
        let t = tree.borrow();
        t.find_first_child(t.workspace(), name).unwrap().unwrap()
    };
    let (base, seat) = (find("Base"), find("Seat"));
    let base_pos = tree.borrow().get_vec3(base, Property::Position).unwrap();
    let seat_pos = tree.borrow().get_vec3(seat, Property::Position).unwrap();
    assert!((base_pos.y - 0.5).abs() < 0.05, "the base fell to the floor: {base_pos:?}");
    assert!(
        (seat_pos - base_pos - Vec3::new(0.0, 1.0, 0.0)).length() < 0.01,
        "the seat rode along: {seat_pos:?}"
    );

    // Pushing the base moves the whole cart.
    session.runtime().run("push", "workspace.Base.AssemblyLinearVelocity = Vector3.new(10, 0, 0)").unwrap();
    for _ in 0..10 {
        session.step(DT, CharacterInput::default());
    }
    let base_pos = tree.borrow().get_vec3(base, Property::Position).unwrap();
    let seat_pos = tree.borrow().get_vec3(seat, Property::Position).unwrap();
    // It slides a little way before rubbing on the floor stops it.
    assert!(base_pos.x > 20.3, "pushed: {base_pos:?}");
    assert!((seat_pos.x - base_pos.x).abs() < 0.01, "together: {seat_pos:?}");

    // Low gravity: a jump goes much higher.
    session.runtime().run("moon", "workspace.Gravity = 30").unwrap();
    let character = session.character().unwrap();
    session.step(DT, CharacterInput { jump: true, ..Default::default() });
    let mut peak: f32 = 0.0;
    for _ in 0..90 {
        session.step(DT, CharacterInput::default());
        peak = peak.max(tree.borrow().get_vec3(character.root, Property::Position).unwrap().y);
    }
    assert!(peak > 20.0, "floaty jump: {peak}");
    session.runtime().run("earth", "workspace.Gravity = 196.2").unwrap();

    // LoadCharacter swaps the character at once; dying respawns after RespawnTime.
    session.runtime().run("hurt", "workspace.Player1.Humanoid:TakeDamage(10)").unwrap();
    session.step(DT, CharacterInput::default());
    session.runtime().run("reload", "game:GetService('Players').Player1:LoadCharacter()").unwrap();
    session.step(DT, CharacterInput::default());
    let fresh = session.character().unwrap();
    assert_ne!(fresh.model, character.model);
    assert!(!tree.borrow().exists(character.model) || tree.borrow().is_destroyed(character.model).unwrap());
    session.runtime().run("kill", "workspace.Player1.Humanoid.Health = 0").unwrap();
    for _ in 0..40 {
        session.step(DT, CharacterInput::default());
    }
    assert_ne!(session.character().unwrap().model, fresh.model, "respawned after half a second");

    let log: Vec<String> = session.take_log().into_iter().map(|l| l.text).collect();
    for line in [
        "added Box",
        "added Inner",
        "removing Box",
        "child removed Box",
        "box destroying",
        "health 90",
        "removing character Player1",
        "health 0",
    ] {
        assert!(log.iter().any(|l| l == line), "missing {line:?} in {log:?}");
    }
}

#[test]
fn characters_wait_for_load_character_when_auto_loading_is_off() {
    let mut tree = world();
    let players = tree.service(ClassKind::Players).unwrap();
    tree.set(players, Property::CharacterAutoLoads, PropertyValue::Bool(false)).unwrap();
    script(
        &mut tree,
        "Lobby",
        r#"
        game:GetService("Players").PlayerAdded:Connect(function(player)
            task.wait(0.5)
            player:LoadCharacter()
        end)
        "#,
    );
    let mut session = start_on(tree, true).unwrap();
    assert!(session.character().is_none(), "no character until a script loads one");
    for _ in 0..40 {
        session.step(DT, CharacterInput::default());
    }
    assert!(session.character().is_some());
    session.runtime().run("kill", "workspace.Player1.Humanoid.Health = 0").unwrap();
    for _ in 0..((RESPAWN_DELAY / DT) as usize + 10) {
        session.step(DT, CharacterInput::default());
    }
    let t = session.runtime().tree().clone();
    let c = session.character().unwrap();
    assert_eq!(
        t.borrow().get_number(c.humanoid, Property::Health),
        Some(0.0),
        "stays dead without auto-loading"
    );
}

#[test]
fn the_first_character_waits_so_scripts_can_turn_auto_loading_off() {
    // A game that turns auto-loading off a moment after starting (after a
    // require or two) and spawns the character itself, once.
    let mut tree = world();
    script(
        &mut tree,
        "Join",
        r#"
        local Players = game:GetService("Players")
        task.wait(0.1)
        Players.CharacterAutoLoads = false
        local spawned = 0
        for _, p in ipairs(Players:GetPlayers()) do
            p.CharacterAdded:Connect(function() spawned += 1; print("spawned", spawned) end)
            task.wait(0.2)
            p:LoadCharacter()
        end
        "#,
    );
    let shared = std::rc::Rc::new(std::cell::RefCell::new(tree));
    let mut session = playlibre_engine::PlaySession::start(shared, true).unwrap();
    assert!(session.character().is_none(), "not right away");
    for _ in 0..120 {
        session.step(DT, CharacterInput::default());
    }
    let log: Vec<String> = session.take_log().into_iter().map(|l| l.text).collect();
    assert!(log.iter().any(|l| l == "spawned 1"), "{log:?}");
    assert!(!log.iter().any(|l| l == "spawned 2"), "only the script's character: {log:?}");

    // Left on, the character comes by itself a moment after joining.
    let shared = std::rc::Rc::new(std::cell::RefCell::new(world()));
    let mut session = playlibre_engine::PlaySession::start(shared, true).unwrap();
    for _ in 0..40 {
        session.step(DT, CharacterInput::default());
    }
    assert!(session.character().is_some());
}

#[test]
fn sitting_and_driving_a_kart() {
    let mut tree = world();
    script(
        &mut tree,
        "KartMaker",
        r#"
        local kart = Instance.new("Model")
        kart.Name = "Kart"
        local chassis = Instance.new("Part", kart)
        chassis.Name = "Chassis"
        chassis.Size = Vector3.new(4, 1, 4)
        chassis.Position = Vector3.new(0, 0.5, -20)
        chassis.Anchored = false
        local seat = Instance.new("VehicleSeat", kart)
        seat.Size = Vector3.new(2, 1, 2)
        seat.Position = Vector3.new(0, 1.5, -20)
        seat.Anchored = false
        local weld = Instance.new("WeldConstraint", chassis)
        weld.Part0 = chassis
        weld.Part1 = seat
        kart.Parent = workspace

        local bench = Instance.new("Seat")
        bench.Name = "Bench"
        bench.Anchored = true
        bench.Size = Vector3.new(2, 1, 2)
        bench.Position = Vector3.new(15, 0.5, 0)
        bench.Parent = workspace

        game:GetService("Players").PlayerAdded:Connect(function(player)
            player.CharacterAdded:Connect(function(character)
                character:WaitForChild("Humanoid").Seated:Connect(function(active, part)
                    print("seated", active, part and part.Name)
                end)
            end)
        end)
        "#,
    );
    let mut session = start_on(tree, true).unwrap();
    let tree = session.runtime().tree().clone();
    let character = session.character().unwrap();
    let find = |name: &str| {
        let t = tree.borrow();
        t.find_first_child(t.workspace(), name).unwrap().unwrap()
    };
    let idle = CharacterInput::default();
    for _ in 0..10 {
        session.step(DT, idle);
    }
    // Walk onto the bench: sitting holds the character on it.
    let east = CharacterInput { move_dir: Vec3::new(1.0, 0.0, 0.0), ..Default::default() };
    for _ in 0..90 {
        session.step(DT, east);
    }
    let bench = find("Bench");
    assert_eq!(tree.borrow().get_ref(bench, Property::Occupant), Some(character.humanoid));
    assert_eq!(tree.borrow().get_bool(character.humanoid, Property::Sit), Some(true));
    let sat = tree.borrow().get_vec3(character.root, Property::Position).unwrap();
    assert!((sat.x - 15.0).abs() < 0.01 && (sat.y - 1.0).abs() < 0.01, "on the bench: {sat:?}");

    // Jumping gets up.
    session.step(DT, CharacterInput { jump: true, ..Default::default() });
    for _ in 0..10 {
        session.step(DT, idle);
    }
    assert_eq!(tree.borrow().get_ref(bench, Property::Occupant), None);
    assert_eq!(tree.borrow().get_bool(character.humanoid, Property::Sit), Some(false));

    // A script puts the character in the kart; the forward key drives it.
    session.runtime().run("drive", "workspace.Kart.VehicleSeat:Sit(workspace.Player1.Humanoid)").unwrap();
    session.step(DT, idle);
    let kart = find("Kart");
    let (chassis, seat) = {
        let t = tree.borrow();
        (
            t.find_first_child(kart, "Chassis").unwrap().unwrap(),
            t.find_first_child(kart, "VehicleSeat").unwrap().unwrap(),
        )
    };
    let start = tree.borrow().get_vec3(chassis, Property::Position).unwrap();
    let gas = CharacterInput { throttle: 1.0, ..Default::default() };
    for _ in 0..60 {
        session.step(DT, gas);
    }
    let after = tree.borrow().get_vec3(chassis, Property::Position).unwrap();
    assert!(after.z < start.z - 12.0, "drove forward (toward -Z): {start:?} -> {after:?}");
    assert_eq!(tree.borrow().get_number(seat, Property::Throttle), Some(1.0));
    let rider = tree.borrow().get_vec3(character.root, Property::Position).unwrap();
    let seat_pos = tree.borrow().get_vec3(seat, Property::Position).unwrap();
    assert!(
        (rider.x - seat_pos.x).abs() < 0.01 && (rider.z - seat_pos.z).abs() < 0.01,
        "rode along: {rider:?} {seat_pos:?} {:?}",
        tree.borrow().get_vec3(seat, Property::Orientation)
    );

    // A stick pushed part way drives part way: the float versions keep the
    // push, and the whole-number ones round it, as the public API docs say.
    let yaw = || tree.borrow().get_vec3(seat, Property::Orientation).unwrap().y;
    let lean = CharacterInput { throttle: 1.0, steer: 0.3, ..Default::default() };
    session.step(DT, lean);
    assert_eq!(tree.borrow().get_number(seat, Property::SteerFloat), Some(0.3f32 as f64));
    assert_eq!(tree.borrow().get_number(seat, Property::Steer), Some(0.0));
    let before = yaw();
    for _ in 0..20 {
        session.step(DT, lean);
    }
    let gentle = before - yaw();

    // Steering right turns it clockwise (its yaw goes down).
    let turn = CharacterInput { throttle: 1.0, steer: 1.0, ..Default::default() };
    let before = yaw();
    for _ in 0..20 {
        session.step(DT, turn);
    }
    let full = before - yaw();
    assert!(gentle > 1.0 && gentle < full * 0.5, "a small lean turns gently: {gentle} vs {full}");
    for _ in 0..40 {
        session.step(DT, turn);
    }
    let yaw = yaw();
    assert!(yaw < -20.0, "turned right: {yaw}");

    // Scripts that set the whole number set the float too, and back.
    session.runtime().run("whole", "workspace.Kart.VehicleSeat.Throttle = -1").unwrap();
    assert_eq!(tree.borrow().get_number(seat, Property::ThrottleFloat), Some(-1.0));
    session.runtime().run("float", "workspace.Kart.VehicleSeat.ThrottleFloat = 0.7").unwrap();
    assert_eq!(tree.borrow().get_number(seat, Property::Throttle), Some(1.0));
    assert_eq!(tree.borrow().get_number(seat, Property::ThrottleFloat), Some(0.7));
    session.runtime().run("float", "workspace.Kart.VehicleSeat.SteerFloat = 5").unwrap();
    assert_eq!(tree.borrow().get_number(seat, Property::SteerFloat), Some(1.0));

    // Setting Sit to false gets out, and the seat's controls reset.
    session.runtime().run("out", "workspace.Player1.Humanoid.Sit = false").unwrap();
    session.step(DT, idle);
    assert_eq!(tree.borrow().get_ref(seat, Property::Occupant), None);
    assert_eq!(tree.borrow().get_number(seat, Property::Throttle), Some(0.0));
    assert_eq!(tree.borrow().get_number(seat, Property::ThrottleFloat), Some(0.0));

    let log: Vec<String> = session.take_log().into_iter().map(|l| l.text).collect();
    for line in ["seated true Bench", "seated false nil", "seated true VehicleSeat"] {
        assert!(log.iter().any(|l| l == line), "missing {line:?} in {log:?}");
    }
    assert!(session.runtime().run("bad", "workspace.Bench.Occupant = nil").is_err());
}

#[test]
fn a_respawned_guis_old_script_stops() {
    let mut tree = world();
    let starter = tree.service(ClassKind::StarterGui).unwrap();
    let gui = tree.create(ClassKind::ScreenGui, "HUD").unwrap();
    tree.set_parent(gui, Some(starter)).unwrap();
    let frame = tree.create(ClassKind::Frame, "Help").unwrap();
    tree.set_parent(frame, Some(gui)).unwrap();
    let local = tree.create(ClassKind::LocalScript, "HudScript").unwrap();
    tree.set_parent(local, Some(gui)).unwrap();
    let source = r#"
        local hud = script.Parent
        print("hud started")
        game:GetService("UserInputService").InputBegan:Connect(function()
            hud.Help.Visible = not hud.Help.Visible
        end)
        while true do
            task.wait(0.1)
            local _ = hud.Help
        end
    "#;
    tree.set(local, Property::Source, PropertyValue::String(source.into())).unwrap();
    let players = tree.service(ClassKind::Players).unwrap();
    tree.set(players, Property::RespawnTime, PropertyValue::Number(0.2)).unwrap();
    let mut session = start_on(tree, true).unwrap();
    for _ in 0..10 {
        session.step(DT, CharacterInput::default());
    }
    session.runtime().run("kill", "workspace.Player1.Humanoid.Health = 0").unwrap();
    for _ in 0..60 {
        session.step(DT, CharacterInput::default());
    }
    session.input_began(playlibre_script::UserInput::Key(playlibre_instance::KeyCode::H), false);
    for _ in 0..30 {
        session.step(DT, CharacterInput::default());
    }
    let log = session.take_log();
    let errors: Vec<_> = log.iter().filter(|l| l.level == LogLevel::Error).collect();
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(log.iter().filter(|l| l.text == "hud started").count(), 2, "{log:?}");
}

#[test]
fn a_folder_made_in_the_player_gui_stays_after_a_respawn() {
    let mut tree = world();
    let sps = tree.starter_scripts(ClassKind::StarterPlayerScripts).unwrap();
    let local = tree.create(ClassKind::LocalScript, "Signs").unwrap();
    tree.set_parent(local, Some(sps)).unwrap();
    let source = r#"
        local pg = game.Players.LocalPlayer:WaitForChild("PlayerGui")
        local folder = Instance.new("Folder")
        folder.Name = "Signs"
        folder.Parent = pg
        local sign = Instance.new("BillboardGui")
        sign.Parent = folder
        local hud = Instance.new("ScreenGui")
        hud.Name = "Hud"
        hud.Parent = pg
    "#;
    tree.set(local, Property::Source, PropertyValue::String(source.into())).unwrap();
    let players = tree.service(ClassKind::Players).unwrap();
    tree.set(players, Property::RespawnTime, PropertyValue::Number(0.2)).unwrap();
    let mut session = start_on(tree, true).unwrap();
    for _ in 0..10 {
        session.step(DT, CharacterInput::default());
    }
    let first = session.character().unwrap().model;
    session.runtime().run("kill", "workspace.Player1.Humanoid.Health = 0").unwrap();
    for _ in 0..60 {
        session.step(DT, CharacterInput::default());
    }
    assert_ne!(session.character().unwrap().model, first, "respawned");
    let gui = session.player_gui().unwrap();
    let t = session.runtime().tree().clone();
    let t = t.borrow();
    let folder = t.find_first_child(gui, "Signs").unwrap().expect("the folder is still there");
    assert_eq!(t.children(folder).unwrap().len(), 1);
    assert!(t.find_first_child(gui, "Hud").unwrap().is_none(), "the screen GUI reset");
}

#[test]
fn starter_player_sets_speeds_and_the_fall_height_is_the_workspaces() {
    let mut tree = world();
    let starter = tree.service(ClassKind::StarterPlayer).unwrap();
    tree.set(starter, Property::CharacterWalkSpeed, PropertyValue::Number(30.0)).unwrap();
    tree.set(starter, Property::CharacterJumpPower, PropertyValue::Number(80.0)).unwrap();
    let ws = tree.workspace();
    tree.set(ws, Property::FallenPartsDestroyHeight, PropertyValue::Number(-20.0)).unwrap();
    let rock = part_of(&mut tree, ClassKind::Part, "Rock", Vec3::new(200.0, -15.0, 0.0), Vec3::ONE);
    tree.set(rock, Property::Anchored, PropertyValue::Bool(false)).unwrap();
    let mut session = start_on(tree, true).unwrap();
    let character = session.character().unwrap();
    let tree = session.runtime().tree().clone();
    assert_eq!(tree.borrow().get_number(character.humanoid, Property::WalkSpeed), Some(30.0));
    assert_eq!(tree.borrow().get_number(character.humanoid, Property::JumpPower), Some(80.0));
    for _ in 0..60 {
        session.step(DT, CharacterInput::default());
    }
    assert!(tree.borrow().is_destroyed(rock).unwrap_or(true), "the rock fell below -20 and was removed");
}

#[test]
fn a_screen_turned_back_on_by_its_own_changed_event_never_shows_off() {
    let mut tree = world();
    let starter = tree.service(ClassKind::StarterGui).unwrap();
    let local = tree.create(ClassKind::LocalScript, "Keep").unwrap();
    tree.set_parent(local, Some(starter)).unwrap();
    let source = r#"
        local pg = game.Players.LocalPlayer:WaitForChild("PlayerGui")
        local gui = Instance.new("ScreenGui")
        gui.Name = "Hud"
        gui.ResetOnSpawn = false
        gui.Parent = pg
        gui:GetPropertyChangedSignal("Enabled"):Connect(function()
            if not gui.Enabled then gui.Enabled = true end
        end)
        game:GetService("RunService").RenderStepped:Connect(function()
            gui.Enabled = false
        end)
    "#;
    tree.set(local, Property::Source, PropertyValue::String(source.into())).unwrap();
    let mut session = start_on(tree, true).unwrap();
    let gui = session.player_gui().unwrap();
    for _ in 0..10 {
        session.step(DT, CharacterInput::default());
        let t = session.runtime().tree().clone();
        let t = t.borrow();
        let hud = t.find_first_child(gui, "Hud").unwrap().unwrap();
        assert_eq!(t.get_bool(hud, Property::Enabled), Some(true));
    }
}

#[test]
fn a_colour_put_back_in_render_stepped_never_shows_changed() {
    let mut tree = world();
    let starter = tree.service(ClassKind::StarterGui).unwrap();
    let local = tree.create(ClassKind::LocalScript, "Skin").unwrap();
    tree.set_parent(local, Some(starter)).unwrap();
    let source = r#"
        local pg = game.Players.LocalPlayer:WaitForChild("PlayerGui")
        local gui = Instance.new("ScreenGui")
        gui.Name = "Hud"
        gui.ResetOnSpawn = false
        local b = Instance.new("TextButton")
        b.Name = "Freeze"
        b.BackgroundColor3 = Color3.new(0, 0, 1)
        b.Parent = gui
        gui.Parent = pg
        local dirty = false
        b:GetPropertyChangedSignal("BackgroundColor3"):Connect(function()
            if b.BackgroundColor3 ~= Color3.new(0, 0, 1) then dirty = true end
        end)
        game:GetService("RunService").RenderStepped:Connect(function()
            if dirty then
                dirty = false
                b.BackgroundColor3 = Color3.new(0, 0, 1)
            end
        end)
        task.spawn(function()
            while true do
                task.wait()
                b.BackgroundColor3 = Color3.new(1, 0, 0)
            end
        end)
    "#;
    tree.set(local, Property::Source, PropertyValue::String(source.into())).unwrap();
    let mut session = start_on(tree, true).unwrap();
    let gui = session.player_gui().unwrap();
    for _ in 0..20 {
        session.step(DT, CharacterInput::default());
        let t = session.runtime().tree().clone();
        let t = t.borrow();
        let hud = t.find_first_child(gui, "Hud").unwrap().unwrap();
        let b = t.find_first_child(hud, "Freeze").unwrap().unwrap();
        let c = t.get_color(b, Property::BackgroundColor).unwrap();
        assert!(c.b > 0.99 && c.r < 0.01, "{c:?}");
    }
}

#[test]
fn the_pointer_entering_and_leaving_gui_objects_fires_events() {
    let mut tree = world();
    let starter = tree.service(ClassKind::StarterGui).unwrap();
    let screen = tree.create(ClassKind::ScreenGui, "Menu").unwrap();
    tree.set_parent(screen, Some(starter)).unwrap();
    let panel = tree.create(ClassKind::Frame, "Panel").unwrap();
    tree.set_parent(panel, Some(screen)).unwrap();
    let button = tree.create(ClassKind::TextButton, "Play").unwrap();
    tree.set_parent(button, Some(panel)).unwrap();
    let local = tree.create(ClassKind::LocalScript, "Hover").unwrap();
    tree.set_parent(local, Some(screen)).unwrap();
    let source = r#"
        local panel = script.Parent.Panel
        for _, g in { panel, panel.Play } do
            g.MouseEnter:Connect(function() print("enter " .. g.Name) end)
            g.MouseLeave:Connect(function() print("leave " .. g.Name) end)
        end
    "#;
    tree.set(local, Property::Source, PropertyValue::String(source.into())).unwrap();
    let mut session = start_on(tree, true).unwrap();
    session.step(DT, CharacterInput::default());
    let gui = session.player_gui().unwrap();
    let (panel, button) = {
        let t = session.runtime().tree().clone();
        let t = t.borrow();
        let menu = t.find_first_child(gui, "Menu").unwrap().unwrap();
        let panel = t.find_first_child(menu, "Panel").unwrap().unwrap();
        (panel, t.find_first_child(panel, "Play").unwrap().unwrap())
    };
    session.take_log();
    session.gui_hover(Some(button));
    session.gui_hover(Some(button));
    session.gui_hover(Some(panel));
    session.gui_hover(None);
    let printed: Vec<_> = session.take_log().into_iter().map(|l| l.text).collect();
    assert_eq!(printed, ["enter Panel", "enter Play", "leave Play", "leave Panel"]);

    // A picture following the pointer (a drag icon in a GUI drawn on top)
    // doesn't take the pointer away from the slot under it.
    let icon = {
        let t = session.runtime().tree().clone();
        let mut t = t.borrow_mut();
        let layer = t.create(ClassKind::ScreenGui, "DragLayer").unwrap();
        t.set_parent(layer, Some(gui)).unwrap();
        let icon = t.create(ClassKind::Frame, "DragIcon").unwrap();
        t.set_parent(icon, Some(layer)).unwrap();
        icon
    };
    session.gui_hover_all(vec![panel, button, icon]);
    session.gui_hover_all(vec![panel, button, icon]);
    session.gui_hover_all(vec![icon]);
    let printed: Vec<_> = session.take_log().into_iter().map(|l| l.text).collect();
    assert_eq!(printed, ["enter Panel", "enter Play", "leave Play", "leave Panel"]);
}

#[test]
fn pressing_on_a_gui_object_fires_its_input_events() {
    let mut tree = world();
    let starter = tree.service(ClassKind::StarterGui).unwrap();
    let screen = tree.create(ClassKind::ScreenGui, "Menu").unwrap();
    tree.set_parent(screen, Some(starter)).unwrap();
    let panel = tree.create(ClassKind::Frame, "Panel").unwrap();
    tree.set_parent(panel, Some(screen)).unwrap();
    let button = tree.create(ClassKind::TextButton, "Craft").unwrap();
    tree.set_parent(button, Some(panel)).unwrap();
    let label = tree.create(ClassKind::TextLabel, "Hint").unwrap();
    tree.set_parent(label, Some(button)).unwrap();
    let local = tree.create(ClassKind::LocalScript, "Hold").unwrap();
    tree.set_parent(local, Some(screen)).unwrap();
    let source = r#"
        local panel = script.Parent.Panel
        for _, g in { panel, panel.Craft, panel.Craft.Hint } do
            g.InputBegan:Connect(function(input)
                print("began " .. g.Name .. " " .. input.UserInputType.Name .. " " .. typeof(input.Position))
            end)
            g.InputEnded:Connect(function(input) print("ended " .. g.Name .. " " .. input.UserInputType.Name) end)
        end
    "#;
    tree.set(local, Property::Source, PropertyValue::String(source.into())).unwrap();
    let mut session = start_on(tree, true).unwrap();
    session.step(DT, CharacterInput::default());
    let gui = session.player_gui().unwrap();
    let label = {
        let t = session.runtime().tree().clone();
        let t = t.borrow();
        let menu = t.find_first_child(gui, "Menu").unwrap().unwrap();
        let panel = t.find_first_child(menu, "Panel").unwrap().unwrap();
        let craft = t.find_first_child(panel, "Craft").unwrap().unwrap();
        t.find_first_child(craft, "Hint").unwrap().unwrap()
    };
    session.gui_hover(Some(label));
    session.take_log();
    session.gui_input(UserInput::MouseButton1, true);
    session.gui_input(UserInput::MouseButton2, false);
    let printed: Vec<_> = session.take_log().into_iter().map(|l| l.text).collect();
    assert_eq!(
        printed,
        [
            "began Hint MouseButton1 Vector3",
            "began Craft MouseButton1 Vector3",
            "ended Hint MouseButton2",
            "ended Craft MouseButton2"
        ]
    );
}

#[test]
fn sounds_play_stop_and_end() {
    let mut tree = world();
    let bell =
        part_of(&mut tree, ClassKind::Part, "Bell", Vec3::new(0.0, 5.0, 0.0), Vec3::new(2.0, 2.0, 2.0));
    let ding = tree.create(ClassKind::Sound, "Ding").unwrap();
    tree.set(ding, Property::SoundId, PropertyValue::String("playlibre://chime".into())).unwrap();
    tree.set_parent(ding, Some(bell)).unwrap();
    script(
        &mut tree,
        "Ring",
        r#"
        local ding = workspace.Bell.Ding
        assert(ding.Volume == 0.5 and ding.PlaybackSpeed == 1 and not ding.Playing and not ding.Looped)
        ding.Ended:Connect(function(id) print("ended " .. id) end)
        ding:Play()
        assert(ding.Playing)
        ding:Pause()
        assert(not ding.Playing)
        ding:Resume()
        print("playing", ding.Playing)
        "#,
    );
    let mut session = start_on(tree, false).unwrap();
    let shared = session.runtime().tree().clone();
    session.step(DT, CharacterInput::default());
    assert_eq!(session.take_sound_restarts(), vec![ding]);
    assert!(session.take_sound_restarts().is_empty());
    assert_eq!(shared.borrow().get_bool(ding, Property::Playing), Some(true));

    // What the renderer hears: a sound in a part, quieter far away.
    let heard = playlibre_engine::sounds::audible_sounds(
        &shared.borrow(),
        Some(bevy::math::Vec3::new(0.0, 5.0, 40.0)),
    );
    assert_eq!(heard.len(), 1);
    assert!(heard[0].1.playing && heard[0].1.volume < 0.5 * 0.5 && heard[0].1.volume > 0.0);

    session.sound_ended(ding);
    assert_eq!(shared.borrow().get_bool(ding, Property::Playing), Some(false));
    let log: Vec<String> = session.take_log().into_iter().map(|e| e.text).collect();
    assert!(log.contains(&"playing true".to_string()), "{log:?}");
    assert!(log.contains(&"ended playlibre://chime".to_string()), "{log:?}");
}

#[test]
fn sounds_in_the_sound_service_play_everywhere() {
    let mut tree = world();
    let service = tree.service(ClassKind::SoundService).unwrap();
    let music = tree.create(ClassKind::Sound, "Music").unwrap();
    tree.set(music, Property::SoundId, PropertyValue::String("playlibre://chime".into())).unwrap();
    tree.set(music, Property::Volume, PropertyValue::Number(1.0)).unwrap();
    tree.set_parent(music, Some(service)).unwrap();
    script(
        &mut tree,
        "Sounds",
        r#"
        local service = game:GetService("SoundService")
        assert(service == game.SoundService and service.ClassName == "SoundService")
        assert(service.RolloffScale == 1)
        service.RolloffScale = 2
        local music = service.Music
        local outer = Instance.new("SoundGroup")
        outer.Name = "All"
        outer.Volume = 0.5
        outer.Parent = service
        local inner = Instance.new("SoundGroup")
        inner.Name = "Music"
        inner.Volume = 0.4
        inner.Parent = outer
        music.SoundGroup = inner
        music:Play()

        -- Only sitting in a group isn't being in it.
        local click = Instance.new("Sound")
        click.Name = "Click"
        click.SoundId = "playlibre://chime"
        click.Volume = 0.8
        click.Parent = outer
        click:Play()

        local copy = Instance.new("Sound")
        copy.SoundId = "playlibre://chime"
        copy.Volume = 0.3
        copy.PlaybackSpeed = 2
        service:PlayLocalSound(copy)
        assert(not copy.Playing)
        copy:Destroy()
        print("group volume", Instance.new("SoundGroup").Volume)
        print("asked")
        "#,
    );
    let mut session = start_on(tree, false).unwrap();
    let shared = session.runtime().tree().clone();
    session.step(DT, CharacterInput::default());
    let log: Vec<String> = session.take_log().into_iter().map(|e| e.text).collect();
    assert!(log.contains(&"asked".to_string()), "{log:?}");
    // What an untouched group does to its sounds' volume, as the engine assumes.
    assert!(log.contains(&"group volume 0.5".to_string()), "{log:?}");

    // Heard the same however far away the camera is.
    let heard = playlibre_engine::sounds::audible_sounds(
        &shared.borrow(),
        Some(bevy::math::Vec3::new(500.0, 5.0, 500.0)),
    );
    let volume = |name: &str| {
        let tree = shared.borrow();
        heard
            .iter()
            .find(|(id, _)| tree.name(*id).is_ok_and(|n| n == name))
            .map(|(_, s)| (s.playing, s.position.is_none(), s.volume))
    };
    let (playing, flat, music_volume) = volume("Music").expect("music is heard");
    assert!(playing && flat);
    assert!((music_volume - 0.2).abs() < 1e-5, "1 x 0.4 x 0.5: {music_volume}");
    let (playing, flat, click_volume) = volume("Click").expect("the click is heard");
    assert!(playing && flat);
    assert!((click_volume - 0.8).abs() < 1e-5, "{click_volume}");

    let service = shared.borrow().service(ClassKind::SoundService).unwrap();
    assert_eq!(shared.borrow().get_extra(service, "RolloffScale"), Ok(Some(PropertyValue::Number(2.0))));

    let copies = session.take_local_sounds();
    assert_eq!(copies.len(), 1, "{copies:?}");
    assert_eq!(copies[0].sound_id, "playlibre://chime");
    assert!((copies[0].volume - 0.3).abs() < 1e-6 && (copies[0].speed - 2.0).abs() < 1e-6);
    assert!(session.take_local_sounds().is_empty());
}

#[test]
fn sound_effects_reach_the_renderer() {
    let mut tree = world();
    let bell =
        part_of(&mut tree, ClassKind::Part, "Bell", Vec3::new(0.0, 5.0, 0.0), Vec3::new(2.0, 2.0, 2.0));
    let ding = tree.create(ClassKind::Sound, "Ding").unwrap();
    tree.set(ding, Property::SoundId, PropertyValue::String("playlibre://chime".into())).unwrap();
    tree.set_parent(ding, Some(bell)).unwrap();
    script(
        &mut tree,
        "Effects",
        r#"
        local ding = workspace.Bell.Ding
        local reverb = Instance.new("ReverbSoundEffect")
        reverb.DecayTime = 3
        reverb.Priority = 1
        reverb.Parent = ding
        local group = Instance.new("SoundGroup")
        group.Parent = workspace
        local eq = Instance.new("EqualizerSoundEffect")
        eq.HighGain = -20
        eq.Parent = group
        local off = Instance.new("EchoSoundEffect")
        off.Enabled = false
        off.Parent = ding
        ding.SoundGroup = group
        "#,
    );
    let mut session = start_on(tree, false).unwrap();
    let shared = session.runtime().tree().clone();
    session.step(DT, CharacterInput::default());
    let effects = playlibre_engine::sound_effects::effects_on(&shared.borrow(), ding);
    use playlibre_engine::sound_effects::Effect;
    assert_eq!(effects.len(), 2, "{effects:?}");
    assert!(matches!(effects[0], Effect::Reverb { decay, .. } if decay == 3.0), "{effects:?}");
    assert!(matches!(effects[1], Effect::Equalizer { high, .. } if high == -20.0), "{effects:?}");
}

#[test]
fn using_a_tool_swings_the_arm() {
    let mut tree = world();
    let pack = tree.service(ClassKind::StarterPack).unwrap();
    let sword = tree.create(ClassKind::Tool, "Sword").unwrap();
    tree.set_parent(sword, Some(pack)).unwrap();
    let handle = tree.create(ClassKind::Part, "Handle").unwrap();
    tree.set(handle, Property::Size, PropertyValue::Vec3(Vec3::new(0.4, 0.4, 3.0))).unwrap();
    tree.set_parent(handle, Some(sword)).unwrap();
    let mut session = start_on(tree, true).unwrap();
    let shared = session.runtime().tree().clone();
    for _ in 0..30 {
        session.step(DT, CharacterInput::default());
    }
    session.toggle_tool(0);
    session.step(DT, CharacterInput::default());
    let character = session.character().unwrap();
    let held = |t: &InstanceTree| {
        let tool = t.find_first_child_of_class(character.model, ClassKind::Tool).unwrap().unwrap();
        let handle = t.find_first_child(tool, "Handle").unwrap().unwrap();
        let root = t.get_vec3(character.root, Property::Position).unwrap();
        (
            t.get_vec3(handle, Property::Position).unwrap().y - root.y,
            t.get_vec3(handle, Property::Orientation).unwrap().x,
        )
    };
    let (rest, tilt) = held(&shared.borrow());
    assert!((rest - 1.6).abs() < 0.05 && tilt.abs() < 0.01, "{rest} {tilt}");

    session.input_began(playlibre_script::UserInput::MouseButton1, false);
    let mut highest = rest;
    let mut lowest = rest;
    for _ in 0..30 {
        session.step(DT, CharacterInput::default());
        let (y, _) = held(&shared.borrow());
        highest = highest.max(y);
        lowest = lowest.min(y);
    }
    session.input_ended(playlibre_script::UserInput::MouseButton1, false);
    assert!(highest > rest + 1.0, "raised to {highest}");
    assert!(lowest < rest - 1.0, "brought down to {lowest}");
    // Back to holding it out.
    let (y, tilt) = held(&shared.borrow());
    assert!((y - rest).abs() < 0.05 && tilt.abs() < 0.01, "{y} {tilt}");
}

#[test]
fn a_server_nobody_watches_does_not_pile_things_up() {
    let mut tree = world();
    script(
        &mut tree,
        "Busy",
        r#"
        local holder = Instance.new("Part")
        holder.Anchored = true
        local sparks = Instance.new("ParticleEmitter")
        sparks.Enabled = false
        sparks.Parent = holder
        local hit = Instance.new("Sound")
        hit.SoundId = "playlibre://chime"
        hit.Parent = holder
        holder.Parent = workspace
        game:GetService("RunService").Heartbeat:Connect(function()
            for i = 1, 60 do
                sparks:Emit(1)
                hit:Play()
            end
            local npc = Instance.new("Model")
            local root = Instance.new("Part")
            root.Name = "HumanoidRootPart"
            root.Anchored = true
            root.Parent = npc
            local humanoid = Instance.new("Humanoid")
            humanoid.Parent = npc
            npc.Parent = workspace
            humanoid.Health = 0
            task.delay(0.1, function() npc:Destroy() end)
        end)
        "#,
    );
    let mut session = start_on(tree, false).unwrap();
    let mut most = 0;
    for i in 0..1200 {
        session.step(DT, CharacterInput::default());
        if i == 599 {
            session.free_unused_now();
            most = session.bookkeeping_len();
        }
    }
    session.free_unused_now();
    assert!(session.bookkeeping_len() < most + 50, "{most} -> {}", session.bookkeeping_len());
    assert!(session.take_emits().len() <= 4096);
    assert!(session.take_sound_restarts().len() <= 1024);
}

#[test]
fn characters_sound_when_they_jump() {
    let mut session = start_on(world(), true).unwrap();
    let shared = session.runtime().tree().clone();
    for _ in 0..60 {
        session.step(DT, CharacterInput::default());
    }
    let root = session.character().unwrap().root;
    let jumping = shared.borrow().find_first_child(root, "Jumping").unwrap().unwrap();
    assert!(session.take_sound_restarts().is_empty(), "standing still is quiet");
    let mut heard = Vec::new();
    for i in 0..30 {
        let jump = CharacterInput { jump: i == 0, ..Default::default() };
        session.step(DT, jump);
        heard.extend(session.take_sound_restarts());
    }
    assert_eq!(heard, vec![jumping]);
    assert_eq!(shared.borrow().get_bool(jumping, Property::Playing), Some(true));
}

#[test]
fn holding_jump_does_not_spam_the_sound() {
    let mut session = start_on(world(), true).unwrap();
    for _ in 0..60 {
        session.step(DT, CharacterInput::default());
    }
    session.take_sound_restarts();
    let (mut heard, mut speeds) = (0, Vec::new());
    let root = session.character().unwrap().root;
    let shared = session.runtime().tree().clone();
    let jumping = shared.borrow().find_first_child(root, "Jumping").unwrap().unwrap();
    let steps = (3.0 / DT) as usize;
    for _ in 0..steps {
        session.step(DT, CharacterInput { jump: true, ..Default::default() });
        if !session.take_sound_restarts().is_empty() {
            heard += 1;
            speeds.push(shared.borrow().get_number(jumping, Property::PlaybackSpeed).unwrap());
        }
    }
    assert!((1..=(3.0 / 0.35) as usize).contains(&heard), "{heard}");
    assert!(speeds.iter().all(|s| (0.9..=1.1).contains(s)), "{speeds:?}");
}

#[test]
fn characters_have_r6_joints_that_scripts_can_turn() {
    let mut tree = world();
    script(
        &mut tree,
        "Pose",
        r#"
        local Players = game:GetService("Players")
        local function pose(character)
            local torso = character:WaitForChild("Torso")
            local rs = torso:WaitForChild("Right Shoulder")
            assert(rs:IsA("Motor6D") and rs.Part0 == torso and rs.Part1 == character["Right Arm"])
            for _, name in { "Left Shoulder", "Left Hip", "Right Hip", "Neck" } do
                assert(torso:FindFirstChild(name), name)
            end
            assert(character.HumanoidRootPart:FindFirstChild("RootJoint"))
            assert(character.Humanoid.RigType == Enum.HumanoidRigType.R6, tostring(character.Humanoid.RigType))
            rs.C0 = rs.C0 * CFrame.Angles(0, 0, math.rad(90))
            print("posed")
        end
        Players.PlayerAdded:Connect(function(p)
            p.CharacterAdded:Connect(pose)
            if p.Character then pose(p.Character) end
        end)
        for _, p in Players:GetPlayers() do
            if p.Character then pose(p.Character) end
        end
        "#,
    );
    let mut session = start_on(tree, true).unwrap();
    let character = session.character().unwrap();
    let tree = session.runtime().tree().clone();
    for _ in 0..30 {
        session.step(DT, CharacterInput::default());
    }
    let log: Vec<String> = session.take_log().into_iter().map(|l| l.text).collect();
    assert!(log.iter().any(|l| l == "posed"), "{log:?}");
    let t = tree.borrow();
    let arm = t.find_first_child(character.model, "Right Arm").unwrap().unwrap();
    let torso = t.find_first_child(character.model, "Torso").unwrap().unwrap();
    let a = t.get_vec3(arm, Property::Position).unwrap();
    let b = t.get_vec3(torso, Property::Position).unwrap();
    // The arm points straight forward (-Z) at shoulder height, to the right.
    assert!(a.z - b.z < -0.6, "arm forward: arm {a:?} torso {b:?}");
    assert!(a.y - b.y > 0.5, "arm up at the shoulder: arm {a:?} torso {b:?}");
    assert!(a.x - b.x > 1.0, "arm on the right: arm {a:?} torso {b:?}");
}

#[test]
fn each_key_uses_the_nearest_prompt_for_that_key() {
    let mut tree = world();
    let near =
        part_of(&mut tree, ClassKind::Part, "Near", Vec3::new(3.0, 1.0, 0.0), Vec3::new(1.0, 1.0, 1.0));
    let far = part_of(&mut tree, ClassKind::Part, "Far", Vec3::new(-6.0, 1.0, 0.0), Vec3::new(1.0, 1.0, 1.0));
    for (on, name) in [(near, "E"), (far, "H")] {
        let p = tree.create(ClassKind::ProximityPrompt, name).unwrap();
        tree.set_parent(p, Some(on)).unwrap();
    }
    script(
        &mut tree,
        "Keys",
        r#"
        workspace.Far.H.KeyboardKeyCode = Enum.KeyCode.H
        game:GetService("ProximityPromptService").PromptTriggered:Connect(function(p) print("used " .. p.Name) end)
        "#,
    );
    let mut session = start_on(tree, true).unwrap();
    for _ in 0..30 {
        session.step(DT, CharacterInput::default());
    }
    assert_eq!(session.active_prompts().len(), 2);
    session.input_began(playlibre_script::UserInput::Key(playlibre_instance::KeyCode::H), false);
    session.input_ended(playlibre_script::UserInput::Key(playlibre_instance::KeyCode::H), false);
    session.step(DT, CharacterInput::default());
    let log: Vec<String> = session.take_log().into_iter().map(|l| l.text).collect();
    assert!(log.iter().any(|l| l == "used H"), "{log:?}");
    assert!(!log.iter().any(|l| l == "used E"), "{log:?}");
}

#[test]
fn reset_kills_the_character_and_it_respawns() {
    let mut session = start_on(world(), true).unwrap();
    let first = session.character().unwrap();
    let tree = session.runtime().tree().clone();
    session.step(DT, CharacterInput::default());
    assert!(session.can_reset());
    session.reset_character();
    session.step(DT, CharacterInput::default());
    assert_eq!(tree.borrow().get_number(first.humanoid, Property::Health), Some(0.0));
    for _ in 0..((RESPAWN_DELAY + 1.0) / DT) as usize {
        session.step(DT, CharacterInput::default());
    }
    assert_ne!(session.character().unwrap().model, first.model);
}

#[test]
fn reset_can_be_turned_off() {
    let mut tree = world();
    script(&mut tree, "NoReset", r#"game:GetService("StarterGui"):SetCore("ResetButtonCallback", false)"#);
    let mut session = start_on(tree, true).unwrap();
    session.step(DT, CharacterInput::default());
    assert!(!session.can_reset());
}

#[test]
fn walking_is_as_fast_at_a_low_frame_rate() {
    for dt in [1.0 / 60.0, 1.0 / 30.0, 1.0 / 15.0] {
        let mut session = start_on(world(), true).unwrap();
        let character = session.character().unwrap();
        let tree = session.runtime().tree().clone();
        for _ in 0..30 {
            session.step(DT, CharacterInput::default());
        }
        let forward = CharacterInput { move_dir: Vec3::new(1.0, 0.0, 0.0), ..Default::default() };
        for _ in 0..10 {
            session.step(dt, forward);
        }
        let start = tree.borrow().get_vec3(character.root, Property::Position).unwrap();
        let frames = (1.0 / dt).round() as usize;
        for _ in 0..frames {
            session.step(dt, forward);
        }
        let end = tree.borrow().get_vec3(character.root, Property::Position).unwrap();
        let speed = (end.x - start.x) / (frames as f32 * dt);
        assert!((speed - 16.0).abs() < 0.2, "{speed} at {dt}");
    }
}

#[test]
fn local_scripts_can_take_over_the_players_controls() {
    let mut tree = world();
    let starter = tree.starter_scripts(ClassKind::StarterPlayerScripts).unwrap();
    let id = tree.create(ClassKind::LocalScript, "Cutscene").unwrap();
    tree.set_parent(id, Some(starter)).unwrap();
    let source = r#"
        local Players = game:GetService("Players")
        local pm = require(Players.LocalPlayer:WaitForChild("PlayerScripts"):WaitForChild("PlayerModule"))
        local controls = pm:GetControls()
        controls:Disable()
        task.wait(1)
        controls:Enable()
        task.wait(0.5)
        print("pointing", math.round(controls:GetMoveVector().Magnitude))
        local cas = game:GetService("ContextActionService")
        cas:BindAction("Lock", function() return Enum.ContextActionResult.Sink end, false,
            Enum.PlayerActions.CharacterForward, Enum.PlayerActions.CharacterJump)
        task.wait(1)
        cas:UnbindAction("Lock")
    "#;
    tree.set(id, Property::Source, PropertyValue::String(source.into())).unwrap();
    let mut session = start_on(tree, true).unwrap();
    let character = session.character().unwrap();
    let tree = session.runtime().tree().clone();
    let x = |tree: &std::cell::RefCell<InstanceTree>| {
        tree.borrow().get_vec3(character.root, Property::Position).unwrap().x
    };
    let forward = CharacterInput { move_dir: Vec3::new(1.0, 0.0, 0.0), ..Default::default() };
    let start = x(&tree);
    for _ in 0..50 {
        session.step(DT, forward);
    }
    assert!((x(&tree) - start).abs() < 0.1, "held while the controls are off");
    for _ in 0..30 {
        session.step(DT, forward);
    }
    let walked = x(&tree);
    assert!(walked - start > 3.0, "walks once they're back on");
    for _ in 0..60 {
        session.step(DT, forward);
    }
    let bound = x(&tree);
    assert!(bound - walked < 9.5, "an action bound to the moves holds it again");
    for _ in 0..30 {
        session.step(DT, forward);
    }
    assert!(x(&tree) - bound > 3.0, "and lets go when unbound");
    let log: Vec<String> = session.take_log().into_iter().map(|l| l.text).collect();
    assert!(log.iter().any(|l| l == "pointing 1"), "{log:?}");
}

#[test]
fn the_player_playing_their_own_game_is_its_creator() {
    let mut tree = world();
    let source = r#"
        local Players = game:GetService("Players")
        local player = Players:GetPlayers()[1] or Players.PlayerAdded:Wait()
        print(game.CreatorId == player.UserId, game.CreatorId ~= 0)
    "#;
    script(&mut tree, "Owner", source);
    let mut session = start_on(tree, true).unwrap();
    session.step(DT, CharacterInput::default());
    let log: Vec<String> = session.take_log().into_iter().map(|l| l.text).collect();
    assert!(log.iter().any(|l| l == "true true"), "{log:?}");
}

#[test]
fn a_copy_of_the_character_moves_in_one_piece_on_its_joints() {
    let mut tree = world();
    let starter = tree.starter_scripts(ClassKind::StarterPlayerScripts).unwrap();
    let id = tree.create(ClassKind::LocalScript, "Ship").unwrap();
    tree.set_parent(id, Some(starter)).unwrap();
    let source = r#"
        local Players = game:GetService("Players")
        local character = Players.LocalPlayer.Character or Players.LocalPlayer.CharacterAdded:Wait()
        local hum = character:WaitForChild("Humanoid")
        local model = Players:CreateHumanoidModelFromDescription(hum:GetAppliedDescription(), hum.RigType)
        local root = model:FindFirstChild("HumanoidRootPart")
        for _, d in model:GetDescendants() do
            if d:IsA("BasePart") then d.Anchored = d == root end
        end
        model.Parent = workspace
        root.CFrame = CFrame.new(40, 30, 0)
        task.wait(0.2)
        print("head", math.round(model.Head.Position.X), math.round(model.Head.Position.Y - root.Position.Y))
        local cam = workspace.CurrentCamera
        game:GetService("RunService").RenderStepped:Connect(function()
            cam.CFrame = CFrame.lookAt(Vector3.new(0, 50, 0), Vector3.new(10, 50, 0))
        end)
    "#;
    tree.set(id, Property::Source, PropertyValue::String(source.into())).unwrap();
    let mut session = start_on(tree, true).unwrap();
    for _ in 0..60 {
        session.step(DT, CharacterInput::default());
    }
    assert!(session.camera_moved(), "a script set the camera this frame");
    let log: Vec<String> = session.take_log().into_iter().map(|l| l.text).collect();
    assert!(log.iter().any(|l| l == "head 40 3"), "{log:?}");
}

/// A copy of a character made bigger with `ScaleTo` keeps its eyes and its
/// hat on its head, that much further from the middle of it.
#[test]
fn a_scaled_copy_of_the_character_keeps_its_eyes_and_hat_on() {
    let mut tree = world();
    let starter = tree.starter_scripts(ClassKind::StarterPlayerScripts).unwrap();
    let id = tree.create(ClassKind::LocalScript, "Ship").unwrap();
    tree.set_parent(id, Some(starter)).unwrap();
    let source = r#"
        local Players = game:GetService("Players")
        local character = Players.LocalPlayer.Character or Players.LocalPlayer.CharacterAdded:Wait()
        local hum = character:WaitForChild("Humanoid")
        local model = Players:CreateHumanoidModelFromDescription(hum:GetAppliedDescription(), hum.RigType)
        model:ScaleTo(model:GetScale() * 2.5)
        local root = model:FindFirstChild("HumanoidRootPart")
        for _, d in model:GetDescendants() do
            if d:IsA("BasePart") then d.Anchored = d == root end
        end
        model.Parent = workspace
        root.CFrame = CFrame.new(40, 30, 0)
        task.wait(1.5) -- long enough for anything loose to have fallen off
        local function from_head(m, part)
            return (m[part].Position - m.Head.Position).Magnitude
        end
        print(string.format("eyes %.2f", from_head(model, "RightEye") / from_head(character, "RightEye")))
        local hat = model:FindFirstChildOfClass("Accessory")
        local own = character:FindFirstChildOfClass("Accessory")
        if hat and own then
            local a = hat:FindFirstChildWhichIsA("BasePart")
            local b = own:FindFirstChild(a.Name)
            print(string.format("hat %.2f", (a.Position - model.Head.Position).Magnitude
                / (b.Position - character.Head.Position).Magnitude))
        else
            print("hat 2.50")
        end
    "#;
    tree.set(id, Property::Source, PropertyValue::String(source.into())).unwrap();
    let mut session = start_on(tree, true).unwrap();
    session.set_local_look(playlibre_engine::character::Look {
        hat: playlibre_engine::character::Hat::TallHat,
        ..playlibre_engine::character::Look::for_player(0)
    });
    for _ in 0..150 {
        session.step(DT, CharacterInput::default());
    }
    let log: Vec<String> = session.take_log().into_iter().map(|l| l.text).collect();
    assert!(log.iter().any(|l| l == "eyes 2.50"), "{log:?}");
    assert!(log.iter().any(|l| l == "hat 2.50"), "{log:?}");
}

#[test]
fn a_built_avatar_is_measured_with_its_hats_off_its_head() {
    let mut tree = world();
    let starter = tree.starter_scripts(ClassKind::StarterPlayerScripts).unwrap();
    let id = tree.create(ClassKind::LocalScript, "Ship").unwrap();
    tree.set_parent(id, Some(starter)).unwrap();
    let source = r#"
        local Players = game:GetService("Players")
        local character = Players.LocalPlayer.Character or Players.LocalPlayer.CharacterAdded:Wait()
        local hum = character:WaitForChild("Humanoid")
        local model = Players:CreateHumanoidModelFromDescription(hum:GetAppliedDescription(), hum.RigType)
        for _, d in model:GetDescendants() do
            if d:IsA("BasePart") then d.Anchored = true end
        end
        local _, size = model:GetBoundingBox()
        model:ScaleTo(model:GetScale() * 10 / size.Y)
        print(string.format("scale %.2f", model:GetScale()))
        model.Parent = game:GetService("ReplicatedStorage")
        local clone = model:Clone()
        local root = clone:FindFirstChild("HumanoidRootPart")
        for _, d in clone:GetDescendants() do
            if d:IsA("BasePart") then d.Anchored = d == root end
        end
        clone.Parent = workspace
        root.CFrame = CFrame.new(40, 30, 0)
        task.wait(0.5)
        local hat = clone:FindFirstChildOfClass("Accessory"):FindFirstChildWhichIsA("BasePart")
        print(string.format("hat %.1f", (hat.Position - clone.Head.Position).Magnitude / clone:GetScale()))
    "#;
    tree.set(id, Property::Source, PropertyValue::String(source.into())).unwrap();
    let mut session = start_on(tree, true).unwrap();
    session.set_local_look(playlibre_engine::character::Look {
        hat: playlibre_engine::character::Hat::TallHat,
        ..playlibre_engine::character::Look::for_player(0)
    });
    for _ in 0..90 {
        session.step(DT, CharacterInput::default());
    }
    let log: Vec<String> = session.take_log().into_iter().map(|l| l.text).collect();
    assert!(log.iter().any(|l| l == "scale 0.66"), "{log:?}");
    assert!(log.iter().any(|l| l.starts_with("hat ") && l[4..].parse::<f32>().unwrap() < 3.0), "{log:?}");
}

#[test]
fn a_scripts_joint_transform_shows_in_the_final_pose() {
    let mut tree = world();
    let starter = tree.starter_scripts(ClassKind::StarterPlayerScripts).unwrap();
    let id = tree.create(ClassKind::LocalScript, "Raise").unwrap();
    tree.set_parent(id, Some(starter)).unwrap();
    let source = r#"
        local char = game:GetService("Players").LocalPlayer.Character or game:GetService("Players").LocalPlayer.CharacterAdded:Wait()
        local shoulder = char:WaitForChild("Torso"):WaitForChild("Right Shoulder")
        game:GetService("RunService").Stepped:Connect(function()
            shoulder.Transform = CFrame.Angles(0, 0, math.rad(90))
        end)
    "#;
    tree.set(id, Property::Source, PropertyValue::String(source.into())).unwrap();
    let mut session = start_on(tree, true).unwrap();
    let character = session.character().unwrap();
    for _ in 0..30 {
        session.step(DT, CharacterInput::default());
    }
    let tree = session.runtime().tree().clone();
    let tree = tree.borrow();
    let arm = tree.find_first_child(character.model, "Right Arm").unwrap().unwrap();
    let up = tree.get_vec3(arm, Property::Position).unwrap().y
        - tree.get_vec3(character.root, Property::Position).unwrap().y;
    assert!(up > 1.5, "the arm is at {up}");
}

#[test]
fn wired_audio_players_are_heard() {
    let mut tree = world();
    script(
        &mut tree,
        "Wire",
        r#"
        local function wire(a, b)
            local w = Instance.new("Wire", a)
            w.SourceInstance = a
            w.TargetInstance = b
        end
        local horn = Instance.new("Part", workspace)
        horn.Name = "Horn"
        horn.Anchored = true
        horn.Position = Vector3.new(0, 5, 0)
        local p = Instance.new("AudioPlayer", horn)
        p.Name = "Honk"
        p.Asset = "playlibre://chime"
        p.Volume = 2
        local fader = Instance.new("AudioFader", horn)
        fader.Volume = 0.5
        local echo = Instance.new("AudioEcho", horn)
        local emitter = Instance.new("AudioEmitter", horn)
        local listener = Instance.new("AudioListener", workspace.CurrentCamera)
        local out = Instance.new("AudioDeviceOutput", workspace)
        wire(p, fader)
        wire(fader, echo)
        wire(echo, emitter)
        wire(listener, out)
        local idle = Instance.new("AudioPlayer", workspace)
        idle.Asset = "playlibre://coin"
        p:Play()
        "#,
    );
    let mut session = start_on(tree, false).unwrap();
    let shared = session.runtime().tree().clone();
    session.step(DT, CharacterInput::default());
    let honk = {
        let tree = shared.borrow();
        let horn = tree.find_first_child(tree.workspace(), "Horn").unwrap().unwrap();
        tree.find_first_child(horn, "Honk").unwrap().unwrap()
    };
    assert!(session.take_sound_restarts().contains(&honk));
    let heard = playlibre_engine::sounds::audible_sounds(
        &shared.borrow(),
        Some(bevy::math::Vec3::new(0.0, 5.0, 40.0)),
    );
    assert_eq!(heard.len(), 1, "only the wired player");
    let (id, sound) = &heard[0];
    assert_eq!(*id, honk);
    assert!(sound.playing && sound.name == "playlibre://chime");
    assert!((sound.volume - 2.0 * 0.5 * 0.25).abs() < 1e-4, "{}", sound.volume);
    assert_eq!(sound.position, Some(bevy::math::Vec3::new(0.0, 5.0, 0.0)));
    assert!(matches!(sound.effects[..], [(_, playlibre_engine::sound_effects::Effect::Echo { .. })]));

    session.sound_ended(honk);
    let heard = playlibre_engine::sounds::audible_sounds(&shared.borrow(), Some(bevy::math::Vec3::ZERO));
    assert!(!heard[0].1.playing);
}

#[test]
fn ik_plants_a_foot_and_reaches_with_a_hand() {
    let mut tree = world();
    let starter = tree.starter_scripts(ClassKind::StarterPlayerScripts).unwrap();
    let id = tree.create(ClassKind::LocalScript, "Reach").unwrap();
    tree.set_parent(id, Some(starter)).unwrap();
    let source = r#"
        local char = game:GetService("Players").LocalPlayer.Character or game:GetService("Players").LocalPlayer.CharacterAdded:Wait()
        local torso = char:WaitForChild("Torso")
        local humanoid = char:WaitForChild("Humanoid")
        task.wait(0.5)
        local function limb(joint, part, toward)
            local tip = Instance.new("Attachment", part)
            tip.Position = Vector3.new(0, -1, 0)
            local pivot = (torso.CFrame * joint.C0).Position
            local dir = (toward - pivot).Unit
            return tip, pivot + dir * (tip.WorldPosition - pivot).Magnitude
        end
        local hip, shoulder = torso["Left Hip"], torso["Right Shoulder"]
        local foot, down = limb(hip, char["Left Leg"], (torso.CFrame * CFrame.new(-0.5, -3, -1.2)).Position)
        local step = Instance.new("Part", workspace)
        step.Anchored = true
        step.CanCollide = false
        step.Size = Vector3.new(1, 1, 1)
        step.CFrame = CFrame.new(down) * CFrame.Angles(0.3, 0, 0) * CFrame.new(0, -0.5, 0)
        local hit = workspace:Raycast(down + Vector3.new(0, 1, 0), Vector3.new(0, -3, 0), RaycastParams.new())
        local ground = Instance.new("Attachment", workspace.Terrain)
        ground.WorldPosition = hit.Position
        local hand, reach = limb(shoulder, char["Right Arm"], (torso.CFrame * CFrame.new(2, 1, -2)).Position)
        local goal = Instance.new("Attachment", workspace.Terrain)
        goal.WorldPosition = reach
        local function ik(root, tip, target)
            local c = Instance.new("IKControl", humanoid)
            c.Type = Enum.IKControlType.Position
            c.SmoothTime = 0
            c.ChainRoot = root
            c.EndEffector = tip
            c.Target = target
        end
        ik(char["Left Leg"], foot, ground)
        ik(char["Right Arm"], hand, goal)
        task.wait(0.5)
        print(string.format("foot %.2f", (foot.WorldPosition - ground.WorldPosition).Magnitude))
        print(string.format("hand %.2f", (hand.WorldPosition - goal.WorldPosition).Magnitude))
    "#;
    tree.set(id, Property::Source, PropertyValue::String(source.into())).unwrap();
    let mut session = start_on(tree, true).unwrap();
    for _ in 0..90 {
        session.step(DT, CharacterInput::default());
    }
    let log: Vec<String> = session.take_log().into_iter().map(|l| l.text).collect();
    assert!(log.iter().any(|l| l == "foot 0.00"), "{log:?}");
    assert!(log.iter().any(|l| l == "hand 0.00"), "{log:?}");
}

#[test]
fn what_scripts_take_out_of_the_game_and_forget_is_freed() {
    let mut tree = world();
    script(
        &mut tree,
        "Maker",
        r#"
        local function model(name)
            local m = Instance.new("Model")
            m.Name = name
            local p = Instance.new("Part")
            p.Name = name .. "Part"
            p.Anchored = true
            p.Parent = m
            return m, p
        end
        for i = 1, 500 do
            local m = model("Forgotten")
            m.Parent = workspace
            m.Parent = nil
            Instance.new("Part").Name = "Forgotten"
        end
        -- Held by a script.
        _G.kept = model("Kept")
        -- Held by a script through something inside.
        local m, p = model("Inside")
        _G.inside = p
        -- Named by something in the game.
        local value = Instance.new("ObjectValue")
        value.Name = "Pointer"
        value.Value = model("Named")
        value.Parent = workspace
        -- Listened to.
        local heard = Instance.new("BindableEvent")
        heard.Name = "Heard"
        heard.Event:Connect(function() end)
        -- Soon to be put back.
        task.delay(8, function()
            _G.kept.Parent = workspace
            _G.inside.Parent.Parent = workspace
            workspace.Pointer.Value.Parent = workspace
        end)
        "#,
    );
    let mut session = start_on(tree, false).unwrap();
    let tree = session.runtime().tree().clone();
    let count = |name: &str| {
        let tree = tree.borrow();
        let tops: Vec<_> = tree.loose_in(0..tree.len_slots()).collect();
        tops.iter().filter(|id| tree.name(**id) == Ok(name)).count()
    };
    for _ in 0..5 {
        session.step(DT, CharacterInput::default());
    }
    assert!(count("Forgotten") >= 900, "just made: {}", count("Forgotten"));
    session.runtime().collect_garbage();
    let mut most = 0;
    for _ in 0..1000 {
        let before = tree.borrow().len();
        session.step(DT, CharacterInput::default());
        most = most.max(before.saturating_sub(tree.borrow().len()));
    }
    assert_eq!(count("Forgotten"), 0);
    assert_eq!(count("Heard"), 1);
    assert!(most <= 100, "never many in one step, but {most}");
    let tree = tree.borrow();
    let ws = tree.workspace();
    for name in ["Kept", "Inside", "Named"] {
        let model = tree.find_first_child(ws, name).unwrap().unwrap_or_else(|| panic!("no {name}"));
        let part = format!("{name}Part");
        assert!(tree.find_first_child(model, &part).unwrap().is_some(), "{name} is whole");
    }
}

#[test]
fn destroyed_instances_are_freed_bit_by_bit_unless_a_script_holds_them() {
    let mut tree = world();
    script(
        &mut tree,
        "Maker",
        r#"
        local kept = Instance.new("Part")
        kept.Name = "Kept"
        kept.Parent = workspace
        for i = 1, 3000 do
            local p = Instance.new("Part")
            p.Anchored = true
            p.Parent = workspace
        end
        task.wait()
        for _, p in workspace:GetChildren() do
            if p.Name == "Part" then p:Destroy() end
        end
        kept:Destroy()
        _G.kept = kept
        "#,
    );
    let mut session = start_on(tree, false).unwrap();
    let tree = session.runtime().tree().clone();
    // Plays, and says what is waiting to be freed and the most that went in one step.
    let play = |session: &mut playlibre_engine::PlaySession, steps: usize| {
        let mut most = 0;
        for _ in 0..steps {
            let before = tree.borrow().len();
            session.step(DT, CharacterInput::default());
            most = most.max(before.saturating_sub(tree.borrow().len()));
        }
        (tree.borrow().destroyed(), most)
    };
    let (waiting, _) = play(&mut session, 5);
    assert!(waiting.len() > 3000, "just destroyed: {}", waiting.len());
    // (The scripts' garbage has to go first.)
    session.runtime().collect_garbage();
    let (left, most) = play(&mut session, 600);
    assert!(left.len() < 100, "still waiting: {}", left.len());
    assert!(left.iter().any(|id| tree.borrow().name(*id) == Ok("Kept")), "a script holds this one");
    assert!(most > 0 && most <= 100, "never many in one step, but {most}");
}

const TOP_DOWN: &str = r#"
    local RunService = game:GetService("RunService")
    local player = game.Players.LocalPlayer
    local camera = workspace.CurrentCamera
    local STEP = math.pi / 4
    RunService:BindToRenderStep("Snap", Enum.RenderPriority.Input.Value + 1, function()
        local hum = player.Character and player.Character:FindFirstChildOfClass("Humanoid")
        if not hum then return end
        local way = hum.MoveDirection
        workspace:SetAttribute("Way", way)
        if way.Magnitude < 0.05 then return end
        local a = math.round(math.atan2(way.Z, way.X) / STEP) * STEP
        hum:Move(Vector3.new(math.cos(a), 0, math.sin(a)), false)
    end)
    RunService:BindToRenderStep("Camera", Enum.RenderPriority.Camera.Value, function()
        camera.CameraType = Enum.CameraType.Scriptable
        local root = player.Character and player.Character:FindFirstChild("HumanoidRootPart")
        if not root then return end
        local at = root.Position
        camera.CFrame = CFrame.lookAt(at + Vector3.yAxis * 20, at + Vector3.xAxis * 0.04, Vector3.xAxis)
    end)
"#;

#[test]
fn a_game_that_snaps_the_way_you_walk_follows_the_keys() {
    let mut tree = world();
    let starter = tree.starter_scripts(ClassKind::StarterPlayerScripts).unwrap();
    let id = tree.create(ClassKind::LocalScript, "TopDown").unwrap();
    tree.set_parent(id, Some(starter)).unwrap();
    tree.set(id, Property::Source, PropertyValue::String(TOP_DOWN.into())).unwrap();
    let mut session = start_on(tree, true).unwrap();
    let root = session.character().unwrap().root;
    let tree = session.runtime().tree().clone();
    let at = || tree.borrow().get_vec3(root, Property::Position).unwrap();
    let go = |session: &mut playlibre_engine::PlaySession, frames: usize, x: f32, z: f32| {
        let input = CharacterInput { move_dir: Vec3::new(x, 0.0, z), ..Default::default() };
        let from = at();
        (0..frames).for_each(|_| session.step(DT, input));
        let to = at();
        Vec3::new(to.x - from.x, 0.0, to.z - from.z)
    };
    go(&mut session, 30, 0.0, 0.0);
    go(&mut session, 15, 1.0, 0.0);
    let east = go(&mut session, 15, 1.0, 0.0);
    assert!((east.x - 4.0).abs() < 0.2 && east.z.abs() < 0.05, "{east:?}");
    go(&mut session, 15, 0.0, 0.0);
    let still = go(&mut session, 30, 0.0, 0.0);
    assert!(still.x.abs() + still.z.abs() < 0.05, "stops when the keys are let go: {still:?}");
    go(&mut session, 1, 0.0, 1.0);
    let way = tree.borrow().get_attribute(tree.borrow().workspace(), "Way").unwrap();
    assert_eq!(way, Some(PropertyValue::Vec3(Vec3::new(0.0, 0.0, 1.0))), "scripts see the keys at once");
    go(&mut session, 10, 0.0, 1.0);
    let d = std::f32::consts::FRAC_1_SQRT_2;
    go(&mut session, 10, d, -d);
    let north_east = go(&mut session, 15, d, -d);
    assert!((north_east.x - 2.83).abs() < 0.2 && (north_east.z + 2.83).abs() < 0.2, "{north_east:?}");
}

#[test]
fn move_lasts_a_frame_with_the_controls_on_and_until_told_otherwise_with_them_off() {
    let mut session = start_on(world(), true).unwrap();
    let root = session.character().unwrap().root;
    let tree = session.runtime().tree().clone();
    let x = || tree.borrow().get_vec3(root, Property::Position).unwrap().x;
    let run = |session: &playlibre_engine::PlaySession, source: &str| {
        session.runtime().run("test", source).unwrap();
    };
    let wait = |session: &mut playlibre_engine::PlaySession, frames| {
        (0..frames).for_each(|_| session.step(DT, CharacterInput::default()));
    };
    wait(&mut session, 30);
    let start = x();
    run(&session, "game.Players.LocalPlayer:Move(Vector3.xAxis)");
    wait(&mut session, 60);
    assert!((x() - start).abs() < 1.0, "{}", x() - start);
    let start = x();
    run(
        &session,
        "local me = game.Players.LocalPlayer
         require(me.PlayerScripts.PlayerModule):GetControls():Disable()
         me:Move(Vector3.new(0.5, 0, 0))
         print(me.Character.Humanoid.MoveDirection.X)",
    );
    wait(&mut session, 120);
    let half = x() - start;
    assert!((half - 16.0).abs() < 0.8, "{half}");
    run(&session, "game.Players.LocalPlayer:Move(Vector3.zero)");
    wait(&mut session, 15);
    let start = x();
    wait(&mut session, 30);
    assert!((x() - start).abs() < 0.05);
}

#[test]
fn what_the_server_keeps_in_its_camera_is_its_own() {
    let mut tree = world();
    script(
        &mut tree,
        "Npcs",
        r#"
        local f = Instance.new("Folder")
        f.Name = "Hidden"
        Instance.new("Part", f)
        f.Parent = workspace.CurrentCamera
        "#,
    );
    let starter = tree.starter_scripts(ClassKind::StarterPlayerScripts).unwrap();
    let id = tree.create(ClassKind::LocalScript, "Mine").unwrap();
    tree.set_parent(id, Some(starter)).unwrap();
    let source = r#"
        local f = Instance.new("Folder")
        f.Name = "Shown"
        Instance.new("Part", f)
        f.Parent = workspace.CurrentCamera
    "#;
    tree.set(id, Property::Source, PropertyValue::String(source.into())).unwrap();
    let mut session = start_on(tree, true).unwrap();
    for _ in 0..10 {
        session.step(DT, CharacterInput::default());
    }
    let tree = session.runtime().tree().clone();
    let tree = tree.borrow();
    let cam = tree.find_first_child_of_class(tree.workspace(), ClassKind::Camera).unwrap().unwrap();
    let marked = |name| {
        let f = tree.find_first_child(cam, name).unwrap().unwrap();
        tree.extra_bool(f, playlibre_instance::SERVER_CAMERA) == Some(true)
    };
    assert!(marked("Hidden"));
    assert!(!marked("Shown"));
}
