//! A hosted game and a computer joining it, over a real connection on this
//! machine.

use std::cell::RefCell;
use std::rc::Rc;

use playlibre_engine::{CharacterInput, PlaySession};
use playlibre_instance::{
    CFrame, ClassKind, EnumValue, InstanceId, InstanceTree, ModelStreamingMode, Property, PropertyValue,
    Rotation, StreamOutBehavior, Vec3,
};

mod common;

use common::{DT, add, code};

const AXES: [Vec3; 3] = [Vec3::new(1.0, 0.0, 0.0), Vec3::new(0.0, 1.0, 0.0), Vec3::new(0.0, 0.0, 1.0)];

fn block(tree: &mut InstanceTree, name: &str, pos: Vec3, size: Vec3) -> InstanceId {
    let ws = tree.workspace();
    let id = add(tree, ClassKind::Part, ws, name);
    tree.set(id, Property::Position, PropertyValue::Vec3(pos)).unwrap();
    tree.set(id, Property::Size, PropertyValue::Vec3(size)).unwrap();
    tree.set(id, Property::Anchored, PropertyValue::Bool(true)).unwrap();
    id
}

/// A floor, a spawn, a remote event, a game script and a GUI with a local script.
fn game() -> InstanceTree {
    let mut tree = InstanceTree::new();
    block(&mut tree, "Floor", Vec3::new(0.0, -0.5, 0.0), Vec3::new(200.0, 1.0, 200.0));
    let ws = tree.workspace();
    let spawn = add(&mut tree, ClassKind::SpawnLocation, ws, "Spawn");
    tree.set(spawn, Property::Size, PropertyValue::Vec3(Vec3::new(6.0, 1.0, 6.0))).unwrap();
    tree.set(spawn, Property::Position, PropertyValue::Vec3(Vec3::new(0.0, 0.5, 0.0))).unwrap();
    let lamp = block(&mut tree, "Lamp", Vec3::new(10.0, 2.0, 0.0), Vec3::new(1.0, 1.0, 1.0));
    tree.set_attribute(lamp, "Lit", Some(PropertyValue::Bool(false))).unwrap();
    let storage = tree.service(ClassKind::ReplicatedStorage).unwrap();
    add(&mut tree, ClassKind::RemoteEvent, storage, "Wave");
    let sss = tree.service(ClassKind::ServerScriptService).unwrap();
    code(
        &mut tree,
        ClassKind::Script,
        sss,
        "Game",
        r#"
        local wave = game.ReplicatedStorage.Wave
        game.Players.PlayerAdded:Connect(function(player)
            print("hello " .. player.Name)
        end)
        game.Players.PlayerRemoving:Connect(function(player)
            print("bye " .. player.Name)
        end)
        wave.OnServerEvent:Connect(function(player, how)
            print(player.Name .. " waves " .. how)
            workspace.Lamp.Color = Color3.new(1, 0, 0)
            workspace.Lamp:SetAttribute("Lit", true)
            local ball = Instance.new("Part")
            ball.Name = "Ball"
            ball.Position = Vector3.new(0, 20, 0)
            ball.Parent = workspace
            wave:FireClient(player, "back at you", ball)
        end)
        "#,
    );
    let starter = tree.service(ClassKind::StarterGui).unwrap();
    let screen = add(&mut tree, ClassKind::ScreenGui, starter, "Hud");
    code(
        &mut tree,
        ClassKind::LocalScript,
        screen,
        "Waver",
        r#"
        local wave = game.ReplicatedStorage.Wave
        print("local script runs for " .. game.Players.LocalPlayer.Name)
        wave.OnClientEvent:Connect(function(text, ball)
            print(text .. " " .. ball.Name)
        end)
        wave:FireServer("hi")
        "#,
    );
    tree
}

fn printed(session: &mut PlaySession) -> Vec<String> {
    session.take_log().into_iter().map(|l| l.text).collect()
}

/// Steps both until `done` says so, or gives up.
fn until(
    host: &mut PlaySession,
    guest: &mut PlaySession,
    input: CharacterInput,
    mut done: impl FnMut(&PlaySession, &PlaySession) -> bool,
) {
    for _ in 0..600 {
        host.step(DT, CharacterInput::default());
        guest.step(DT, input);
        if done(host, guest) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    let c = guest.character();
    let gp = c.and_then(|c| guest.runtime().tree().borrow().get_vec3(c.root, Property::Position));
    let hp = host.players().get(1).and_then(|p| {
        let t = host.runtime().tree().borrow();
        let m = t.get_ref(*p, Property::Character)?;
        let r = t.find_first_child(m, "HumanoidRootPart").ok()??;
        t.get_vec3(r, Property::Position)
    });
    panic!("gave up waiting: guest at {gp:?}, host has them at {hp:?}");
}

fn find(
    session: &PlaySession,
    parent: impl Fn(&InstanceTree) -> InstanceId,
    name: &str,
) -> Option<InstanceId> {
    let tree = session.runtime().tree().borrow();
    tree.find_first_child(parent(&tree), name).ok().flatten()
}

#[test]
fn a_joined_player_sees_the_world_and_plays_in_it() {
    let tree = Rc::new(RefCell::new(game()));
    let mut host = PlaySession::host(tree, 0, None, true).unwrap();
    let port = host.host_address().unwrap().port();
    let mut host_log = printed(&mut host);
    // The host plays too: its own GUI's local script runs and waves.
    assert!(host_log.contains(&"hello Player1".to_owned()), "{host_log:?}");
    assert!(host_log.contains(&"Player1 waves hi".to_owned()), "{host_log:?}");

    let mut guest =
        PlaySession::join(Rc::new(RefCell::new(InstanceTree::new())), &format!("127.0.0.1:{port}"), "Bea")
            .unwrap();
    assert!(guest.is_joined());
    // The world arrives, the guest gets a player and a character, and the
    // local script in their GUI runs and waves.
    until(&mut host, &mut guest, CharacterInput::default(), |_, g| g.character().is_some());
    assert_eq!(host.joined_count(), 1);
    assert_eq!(host.players().len(), 2);
    assert!(find(&guest, |t| t.workspace(), "Floor").is_some());
    assert!(find(&guest, |t| t.service(ClassKind::Players).unwrap(), "Player1").is_some());
    // Server code stays on the host.
    assert!(find(&guest, |t| t.service(ClassKind::ServerScriptService).unwrap(), "Game").is_none());
    let guest_player = guest.local_player().unwrap();
    assert_eq!(guest.runtime().tree().borrow().name(guest_player).unwrap(), "Bea");

    until(&mut host, &mut guest, CharacterInput::default(), |h, g| {
        find(g, |t| t.workspace(), "Ball").is_some()
            && h.runtime()
                .tree()
                .borrow()
                .get_vec3(find(h, |t| t.workspace(), "Ball").unwrap(), Property::Position)
                .is_some()
    });
    host_log.extend(printed(&mut host));
    assert!(host_log.contains(&"Bea joined".to_owned()), "{host_log:?}");
    assert!(host_log.contains(&"hello Bea".to_owned()), "{host_log:?}");
    assert!(host_log.contains(&"Bea waves hi".to_owned()), "{host_log:?}");

    // What the host's script changed shows up on the guest.
    until(&mut host, &mut guest, CharacterInput::default(), |_, g| {
        let lamp = find(g, |t| t.workspace(), "Lamp").unwrap();
        let tree = g.runtime().tree().borrow();
        tree.get_attribute(lamp, "Lit").unwrap() == Some(PropertyValue::Bool(true))
    });
    let lamp = find(&guest, |t| t.workspace(), "Lamp").unwrap();
    assert_eq!(
        guest.runtime().tree().borrow().get_color(lamp, Property::Color).map(|c| (c.r, c.g)),
        Some((1.0, 0.0))
    );
    let guest_log = printed(&mut guest);
    assert!(guest_log.contains(&"local script runs for Bea".to_owned()), "{guest_log:?}");
    assert!(guest_log.contains(&"back at you Ball".to_owned()), "{guest_log:?}");

    // The guest walks: their character moves on their computer straight
    // away, without waiting for the host.
    let root_at = |s: &PlaySession, c: playlibre_engine::Character| {
        s.runtime().tree().borrow().get_vec3(c.root, Property::Position).unwrap()
    };
    let mine = guest.character().unwrap();
    // Let them land first.
    for _ in 0..60 {
        host.step(DT, CharacterInput::default());
        guest.step(DT, CharacterInput::default());
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    let start = root_at(&guest, mine);
    let walk = CharacterInput { move_dir: Vec3::new(1.0, 0.0, 0.0), ..Default::default() };
    guest.step(DT, walk);
    guest.step(DT, walk);
    assert!(root_at(&guest, mine).x > start.x + 0.2, "moved before hearing from the host");
    // The host follows where the guest says it is.
    until(&mut host, &mut guest, walk, |h, g| {
        let theirs = h.runtime().tree().borrow().get_ref(h.players()[1], Property::Character).unwrap();
        let on_host = h
            .runtime()
            .tree()
            .borrow()
            .find_first_child(theirs, "HumanoidRootPart")
            .unwrap()
            .and_then(|r| h.runtime().tree().borrow().get_vec3(r, Property::Position))
            .unwrap();
        root_at(g, mine).x > start.x + 5.0 && on_host.x > start.x + 4.0
    });
    // A host script teleporting them wins over where the guest thought it was.
    host.runtime().run("tp", "workspace.Bea.HumanoidRootPart.Position = Vector3.new(-30, 3, 20)").unwrap();
    until(&mut host, &mut guest, CharacterInput::default(), |_, g| {
        let at = root_at(g, mine);
        (at.x + 30.0).abs() < 1.0 && (at.z - 20.0).abs() < 1.0
    });
    for _ in 0..30 {
        host.step(DT, CharacterInput::default());
        guest.step(DT, CharacterInput::default());
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    let at = root_at(&guest, mine);
    assert!((at.x + 30.0).abs() < 1.0 && (at.z - 20.0).abs() < 1.0, "stayed teleported: {at:?}");

    // Leaving takes their player out of the host's game.
    drop(guest);
    let mut log = Vec::new();
    for _ in 0..600 {
        host.step(DT, CharacterInput::default());
        log.extend(printed(&mut host));
        if host.players().len() == 1 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert!(log.contains(&"bye Bea".to_owned()), "{log:?}");
    assert!(log.contains(&"Bea left".to_owned()), "{log:?}");
    assert_eq!(host.joined_count(), 0);
    // Someone else can join with the same name afterwards.
    let mut again =
        PlaySession::join(Rc::new(RefCell::new(InstanceTree::new())), &format!("127.0.0.1:{port}"), "Bea")
            .unwrap();
    until(&mut host, &mut again, CharacterInput::default(), |_, g| g.character().is_some());
    let names: Vec<String> = {
        let tree = host.runtime().tree().borrow();
        host.players().iter().map(|p| tree.name(*p).unwrap().to_owned()).collect()
    };
    assert_eq!(names, ["Player1", "Bea"]);
}

#[test]
fn a_join_says_where_its_time_went() {
    let tree = Rc::new(RefCell::new(game()));
    let mut host = PlaySession::host(tree, 0, None, true).unwrap();
    let port = host.host_address().unwrap().port();
    let mut guest =
        PlaySession::join(Rc::new(RefCell::new(InstanceTree::new())), &format!("127.0.0.1:{port}"), "Bea")
            .unwrap();
    until(&mut host, &mut guest, CharacterInput::default(), |_, g| g.character().is_some());
    let log = printed(&mut guest);
    // Each step of the join, in order, in the Output.
    let steps = [
        "⏱ Join: reached the host",
        "⏱ Join: this computer is",
        "⏱ Join: keys agreed with the host",
        "⏱ Join: the host said hello",
        "⏱ Join: the first instances arrived",
        "⏱ Join: the first batch is in",
        "⏱ Join: so far",
    ];
    let at: Vec<usize> = steps
        .iter()
        .map(|s| log.iter().position(|l| l.starts_with(s)).unwrap_or_else(|| panic!("no {s:?} in {log:?}")))
        .collect();
    assert!(at.is_sorted(), "out of order: {log:?}");
    // And a joined computer's frames are timed, the host's messages too.
    let t = guest.take_frame_times();
    assert!(t.frames > 0);
    assert!(t.ops_applied > 0 && t.bytes_in > 0, "{t:?}");
    assert!(t.apply > 0.0 && t.receive > 0.0, "{t:?}");
}

#[test]
fn everyone_sees_how_a_joined_player_chose_to_look() {
    use playlibre_engine::character::{BodyColors, Hat, Look};
    use playlibre_instance::Color3;
    let tree = Rc::new(RefCell::new(game()));
    let mut host = PlaySession::host(tree, 0, None, true).unwrap();
    let port = host.host_address().unwrap().port();
    let mut guest =
        PlaySession::join(Rc::new(RefCell::new(InstanceTree::new())), &format!("127.0.0.1:{port}"), "Bea")
            .unwrap();
    let green = Color3::from_rgb8(40, 200, 90);
    let look = Look {
        colors: BodyColors { shirt: green, ..BodyColors::for_player(0) },
        hat: Hat::Crown,
        hat_color: Color3::from_rgb8(250, 210, 60),
        item: None,
        shirt: None,
        pants: None,
    };
    guest.set_local_look(look);
    let dressed = |session: &PlaySession| {
        let tree = session.runtime().tree().borrow();
        let ws = tree.workspace();
        let Some(bea) = tree.find_first_child(ws, "Bea").ok().flatten() else { return false };
        let crown = tree.find_first_child(bea, "Crown").ok().flatten();
        let torso = tree.find_first_child(bea, "Torso").ok().flatten();
        crown.is_some_and(|c| tree.class(c).unwrap() == ClassKind::Accessory)
            && torso
                .and_then(|t| tree.get_color(t, Property::Color))
                .is_some_and(|c| (c.g - green.g).abs() < 0.01)
    };
    until(&mut host, &mut guest, CharacterInput::default(), |h, g| dressed(h) && dressed(g));
}

/// The account's look can arrive after the game has started (the app
/// joins before the Hub answers, or it was changed on the website): the
/// character already playing changes, for everyone, hat taken off too.
#[test]
fn a_look_that_arrives_mid_game_dresses_the_character_already_playing() {
    use playlibre_engine::character::{BodyColors, Hat, Look};
    use playlibre_instance::Color3;
    let tree = Rc::new(RefCell::new(game()));
    let mut host = PlaySession::host(tree, 0, None, true).unwrap();
    let port = host.host_address().unwrap().port();
    let mut guest =
        PlaySession::join(Rc::new(RefCell::new(InstanceTree::new())), &format!("127.0.0.1:{port}"), "Cy")
            .unwrap();
    let crowned = Look { hat: Hat::Crown, ..Look::for_player(0) };
    guest.set_local_look(crowned);
    let part = |session: &PlaySession, name: &str| {
        let tree = session.runtime().tree().borrow();
        let ws = tree.workspace();
        let cy = tree.find_first_child(ws, "Cy").ok().flatten()?;
        tree.find_first_child(cy, name).ok().flatten()
    };
    until(&mut host, &mut guest, CharacterInput::default(), |h, g| {
        part(h, "Crown").is_some() && part(g, "Crown").is_some()
    });
    let blue = Color3::from_rgb8(30, 60, 220);
    guest.set_local_look(Look {
        colors: BodyColors { shirt: blue, ..BodyColors::for_player(0) },
        ..Look::for_player(0)
    });
    let blue_shirt = |session: &PlaySession| {
        let torso = part(session, "Torso");
        let tree = session.runtime().tree().borrow();
        torso.and_then(|t| tree.get_color(t, Property::Color)).is_some_and(|c| (c.b - blue.b).abs() < 0.01)
    };
    until(&mut host, &mut guest, CharacterInput::default(), |h, g| {
        blue_shirt(h) && blue_shirt(g) && part(h, "Crown").is_none() && part(g, "Crown").is_none()
    });
}

/// A game that copies each player's character (a ship, a statue) waits
/// for the look they chose, as `HasAppearanceLoaded` and
/// `CharacterAppearanceLoaded` say: a look that comes after the character
/// is still on the copy.
#[test]
fn a_character_waits_for_its_players_look_before_saying_it_has_it() {
    use playlibre_engine::character::{Hat, Look};
    let mut tree = game();
    let sss = tree.service(ClassKind::ServerScriptService).unwrap();
    code(
        &mut tree,
        ClassKind::Script,
        sss,
        "Statue",
        r#"
        game.Players.PlayerAdded:Connect(function(player)
            player.CharacterAdded:Connect(function(character)
                print("appearance at spawn " .. tostring(player:HasAppearanceLoaded()))
                if not player:HasAppearanceLoaded() then
                    player.CharacterAppearanceLoaded:Wait()
                end
                print("appearance now " .. tostring(player:HasAppearanceLoaded()))
                print("statue wears crown " .. tostring(character:FindFirstChild("Crown") ~= nil))
            end)
        end)
        "#,
    );
    let tree = Rc::new(RefCell::new(tree));
    let mut host = PlaySession::host(tree, 0, None, false).unwrap();
    let port = host.host_address().unwrap().port();
    let mut guest =
        PlaySession::join(Rc::new(RefCell::new(InstanceTree::new())), &format!("127.0.0.1:{port}"), "Di")
            .unwrap();
    let mut said = Vec::new();
    let spawned = |h: &PlaySession| find(h, |t| t.workspace(), "Di").is_some();
    until(&mut host, &mut guest, CharacterInput::default(), |h, _| spawned(h));
    said.extend(printed(&mut host));
    // The look comes a moment after the character (the Hub answered late).
    guest.set_local_look(Look { hat: Hat::Crown, ..Look::for_player(0) });
    for _ in 0..60 {
        host.step(DT, CharacterInput::default());
        guest.step(DT, CharacterInput::default());
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    said.extend(printed(&mut host));
    for line in ["appearance at spawn false", "appearance now true", "statue wears crown true"] {
        assert!(said.iter().any(|l| l == line), "{line:?} not in {said:?}");
    }
}

/// Nobody's look comes (a guest with no account): the character stops
/// waiting after a few seconds, in the usual look.
#[test]
fn a_character_whose_look_never_comes_stops_waiting() {
    let mut tree = game();
    let sss = tree.service(ClassKind::ServerScriptService).unwrap();
    code(
        &mut tree,
        ClassKind::Script,
        sss,
        "Statue",
        r#"
        game.Players.PlayerAdded:Connect(function(player)
            player.CharacterAppearanceLoaded:Connect(function(character)
                print("loaded " .. character.Name .. " " .. tostring(player:HasAppearanceLoaded()))
            end)
        end)
        "#,
    );
    let tree = Rc::new(RefCell::new(tree));
    let mut host = PlaySession::host(tree, 0, None, false).unwrap();
    let port = host.host_address().unwrap().port();
    let mut guest =
        PlaySession::join(Rc::new(RefCell::new(InstanceTree::new())), &format!("127.0.0.1:{port}"), "Ed")
            .unwrap();
    let mut said = Vec::new();
    let mut steps = 0;
    while !said.iter().any(|l| l == "loaded Ed true") {
        steps += 1;
        assert!(steps < 600, "never stopped waiting: {said:?}");
        host.step(DT, CharacterInput::default());
        guest.step(DT, CharacterInput::default());
        said.extend(printed(&mut host));
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    // Not before the wait was up.
    assert!(steps as f32 * DT > 3.0, "stopped waiting after only {steps} steps");
}

#[test]
fn the_host_removes_a_player_who_then_cannot_come_back() {
    let tree = Rc::new(RefCell::new(game()));
    let mut host = PlaySession::host(tree, 0, None, true).unwrap();
    let port = host.host_address().unwrap().port();
    let join = || {
        PlaySession::join(Rc::new(RefCell::new(InstanceTree::new())), &format!("127.0.0.1:{port}"), "Griefer")
            .unwrap()
    };
    let mut guest = join();
    until(&mut host, &mut guest, CharacterInput::default(), |h, _| h.joined_players().len() == 1);
    let (player, name) = host.joined_players()[0].clone();
    assert_eq!(name, "Griefer");
    host.kick(player, "no griefing");
    until(&mut host, &mut guest, CharacterInput::default(), |h, g| {
        g.disconnected() && h.joined_players().is_empty()
    });
    let said = printed(&mut guest);
    assert!(said.iter().any(|l| l.contains("The host removed you: no griefing")), "{said:?}");

    // Joining again under the same name is refused.
    let mut again = join();
    until(&mut host, &mut again, CharacterInput::default(), |_, g| g.disconnected());
    assert!(host.joined_players().is_empty());
}

#[test]
fn a_removed_player_with_a_proved_id_cant_come_back_under_another_name() {
    let tree = Rc::new(RefCell::new(game()));
    let mut host = PlaySession::host(tree, 0, None, true).unwrap();
    // Stands in for the tunnel: every connection is the same player's key.
    host.set_guest_lookup(Box::new(|_| Some("griefer-key".to_owned())));
    let port = host.host_address().unwrap().port();
    let join = |name: &str| {
        PlaySession::join(Rc::new(RefCell::new(InstanceTree::new())), &format!("127.0.0.1:{port}"), name)
            .unwrap()
    };
    let mut guest = join("Griefer");
    until(&mut host, &mut guest, CharacterInput::default(), |h, _| h.joined_players().len() == 1);
    let (player, _) = host.joined_players()[0].clone();
    assert_eq!(host.account_of(player).as_deref(), Some("griefer-key"));
    host.kick(player, "no griefing");
    until(&mut host, &mut guest, CharacterInput::default(), |h, g| {
        g.disconnected() && h.joined_players().is_empty()
    });
    let mut again = join("TotallySomeoneElse");
    until(&mut host, &mut again, CharacterInput::default(), |_, g| g.disconnected());
    assert!(host.joined_players().is_empty());
}

#[test]
fn an_account_already_playing_joins_again_as_a_guest() {
    let tree = Rc::new(RefCell::new(game()));
    let mut host = PlaySession::host(tree, 0, None, true).unwrap();
    host.set_guest_lookup(Box::new(|_| Some("same-key".to_owned())));
    let port = host.host_address().unwrap().port();
    let join = |name: &str| {
        PlaySession::join(Rc::new(RefCell::new(InstanceTree::new())), &format!("127.0.0.1:{port}"), name)
            .unwrap()
    };
    let mut first = join("Bea");
    until(&mut host, &mut first, CharacterInput::default(), |h, _| h.joined_players().len() == 1);
    let mut second = join("Bea");
    for _ in 0..600 {
        host.step(DT, CharacterInput::default());
        first.step(DT, CharacterInput::default());
        second.step(DT, CharacterInput::default());
        if host.joined_players().len() == 2 && second.local_player().is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    let players = host.joined_players();
    assert_eq!(players.len(), 2);
    let accounts: Vec<_> = players.iter().map(|(p, _)| host.account_of(*p)).collect();
    assert_eq!(accounts.iter().filter(|a| a.as_deref() == Some("same-key")).count(), 1, "{accounts:?}");
    assert!(accounts.contains(&None));
    assert!(!first.disconnected() && !second.disconnected());
}

#[test]
fn players_wait_for_the_user_id_their_account_keeps() {
    use playlibre_engine::net::KnownUserId;
    let joined_as = |answer: KnownUserId| {
        let mut host = PlaySession::host(Rc::new(RefCell::new(game())), 0, None, true).unwrap();
        host.set_guest_lookup(Box::new(|_| Some("moved-key".to_owned())));
        let asked = std::sync::atomic::AtomicUsize::new(0);
        host.set_user_id_lookup(Box::new(move |account| {
            assert_eq!(account, "moved-key");
            let before = asked.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            if before < 20 { KnownUserId::Asking } else { answer }
        }));
        let port = host.host_address().unwrap().port();
        let mut guest = PlaySession::join(
            Rc::new(RefCell::new(InstanceTree::new())),
            &format!("127.0.0.1:{port}"),
            "Bea",
        )
        .unwrap();
        until(&mut host, &mut guest, CharacterInput::default(), |h, g| {
            h.joined_players().len() == 1 && g.local_player().is_some()
        });
        let (player, name) = host.joined_players()[0].clone();
        assert_eq!(name, "Bea");
        assert_eq!(host.account_of(player).as_deref(), Some("moved-key"));
        host.user_id_of(player).unwrap()
    };
    assert_eq!(joined_as(KnownUserId::Is(1_234_567_890)), 1_234_567_890);
    // A key its account moved away from doesn't get that account's number.
    assert!(joined_as(KnownUserId::Nobody) < 1_000_000_000);
}

#[test]
fn only_players_let_in_see_the_host_log() {
    let log_for = |key: &'static str| {
        let tree = Rc::new(RefCell::new(game()));
        let mut host = PlaySession::host(tree, 0, None, true).unwrap();
        host.set_guest_lookup(Box::new(move |_| Some(key.to_owned())));
        host.set_log_access(Box::new(|account| account == "owner-key"));
        let port = host.host_address().unwrap().port();
        let mut guest = PlaySession::join(
            Rc::new(RefCell::new(InstanceTree::new())),
            &format!("127.0.0.1:{port}"),
            "Bea",
        )
        .unwrap();
        until(&mut host, &mut guest, CharacterInput::default(), |h, _| h.joined_players().len() == 1);
        for _ in 0..60 {
            host.step(DT, CharacterInput::default());
            guest.step(DT, CharacterInput::default());
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        (guest.sees_server_log(), guest.take_server_log().into_iter().map(|l| l.text).collect::<Vec<_>>())
    };
    let (sees, lines) = log_for("owner-key");
    assert!(sees);
    assert!(lines.iter().any(|l| l == "hello Bea"), "{lines:?}");
    let (sees, lines) = log_for("someone-else");
    assert!(!sees);
    assert!(lines.is_empty(), "{lines:?}");
}

#[test]
fn bad_words_are_not_allowed_in_names() {
    let tree = Rc::new(RefCell::new(game()));
    let mut host = PlaySession::host(tree, 0, None, true).unwrap();
    let port = host.host_address().unwrap().port();
    let mut guest = PlaySession::join(
        Rc::new(RefCell::new(InstanceTree::new())),
        &format!("127.0.0.1:{port}"),
        "shithead",
    )
    .unwrap();
    until(&mut host, &mut guest, CharacterInput::default(), |h, _| h.joined_players().len() == 1);
    assert!(host.joined_players()[0].1.starts_with("Player"), "{:?}", host.joined_players());
}

#[test]
fn a_joined_player_in_a_seat_faces_the_seat_way() {
    let mut tree = game();
    let ws = tree.workspace();
    let seat = add(&mut tree, ClassKind::Seat, ws, "Bench");
    tree.set(seat, Property::Position, PropertyValue::Vec3(Vec3::new(-15.0, 0.5, 0.0))).unwrap();
    tree.set(seat, Property::Size, PropertyValue::Vec3(Vec3::new(2.0, 1.0, 2.0))).unwrap();
    tree.set(seat, Property::Anchored, PropertyValue::Bool(true)).unwrap();
    let mut host = PlaySession::host(Rc::new(RefCell::new(tree)), 0, None, true).unwrap();
    let port = host.host_address().unwrap().port();
    let mut guest =
        PlaySession::join(Rc::new(RefCell::new(InstanceTree::new())), &format!("127.0.0.1:{port}"), "Bea")
            .unwrap();
    until(&mut host, &mut guest, CharacterInput::default(), |_, g| g.character().is_some());
    host.runtime().run("sit", "workspace.Bench:Sit(workspace.Bea.Humanoid)").unwrap();
    let seated = |g: &PlaySession| {
        let c = g.character().unwrap();
        g.runtime().tree().borrow().get_ref(c.humanoid, Property::SeatPart).is_some()
    };
    until(&mut host, &mut guest, CharacterInput::default(), |_, g| seated(g));
    let look = CharacterInput { face: Some(90.0), ..Default::default() };
    for _ in 0..30 {
        host.step(DT, CharacterInput::default());
        guest.step(DT, look);
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    let c = guest.character().unwrap();
    let yaw = guest.runtime().tree().borrow().get_vec3(c.root, Property::Orientation).unwrap().y;
    assert!(yaw.abs() < 1.0, "turned in the seat: {yaw}");
}

#[test]
fn eyes_stay_on_the_head_of_someone_turning() {
    use playlibre_instance::Rotation;
    let tree = Rc::new(RefCell::new(game()));
    let mut host = PlaySession::host(tree, 0, None, true).unwrap();
    let port = host.host_address().unwrap().port();
    let mut guest =
        PlaySession::join(Rc::new(RefCell::new(InstanceTree::new())), &format!("127.0.0.1:{port}"), "Bea")
            .unwrap();
    until(&mut host, &mut guest, CharacterInput::default(), |h, g| {
        h.character().is_some() && g.character().is_some()
    });
    let name = {
        let t = host.runtime().tree().borrow();
        t.name(host.character().unwrap().model).unwrap().to_owned()
    };
    let other = |g: &PlaySession| {
        let t = g.runtime().tree().borrow();
        t.find_first_child(t.workspace(), &name).ok().flatten()
    };
    let rigged = |g: &PlaySession| {
        other(g).is_some_and(|m| {
            let t = g.runtime().tree().borrow();
            ["Head", "LeftEye", "RightEye"].iter().all(|n| t.find_first_child(m, n).ok().flatten().is_some())
        })
    };
    until(&mut host, &mut guest, CharacterInput::default(), |_, g| rigged(g));
    let model = other(&guest).unwrap();
    let mut worst = 0.0f32;
    for i in 0..240 {
        let a = i as f32 * 0.15;
        let walk = CharacterInput { move_dir: Vec3::new(a.cos(), 0.0, a.sin()), ..Default::default() };
        host.step(DT, walk);
        guest.step(DT, CharacterInput::default());
        std::thread::sleep(std::time::Duration::from_millis(1));
        let t = guest.runtime().tree().borrow();
        let part = |n: &str| t.find_first_child(model, n).ok().flatten().unwrap();
        let head = part("Head");
        let at = t.get_vec3(head, Property::Position).unwrap();
        let turn = Rotation::from_orientation(t.get_vec3(head, Property::Orientation).unwrap()).transpose();
        for (name, x) in [("LeftEye", -0.35), ("RightEye", 0.35)] {
            let eye = turn.apply(t.get_vec3(part(name), Property::Position).unwrap() - at);
            worst = worst.max((eye - Vec3::new(x, 0.1, -0.71)).length());
        }
    }
    assert!(worst < 0.01, "an eye came off the head by {worst}");
}

/// Where the host has the guest's character.
fn host_sees(host: &PlaySession) -> Option<Vec3> {
    let t = host.runtime().tree().borrow();
    let m = t.get_ref(*host.players().get(1)?, Property::Character)?;
    let r = t.find_first_child(m, "HumanoidRootPart").ok()??;
    t.get_vec3(r, Property::Position)
}

#[test]
fn a_joined_player_keeps_moving_while_the_host_is_stuck_and_is_never_pulled_back() {
    let tree = Rc::new(RefCell::new(game()));
    let mut host = PlaySession::host(tree, 0, None, true).unwrap();
    let port = host.host_address().unwrap().port();
    let mut guest =
        PlaySession::join(Rc::new(RefCell::new(InstanceTree::new())), &format!("127.0.0.1:{port}"), "Bea")
            .unwrap();
    until(&mut host, &mut guest, CharacterInput::default(), |h, g| {
        g.character().is_some() && host_sees(h).is_some()
    });
    for _ in 0..60 {
        host.step(DT, CharacterInput::default());
        guest.step(DT, CharacterInput::default());
    }
    let c = guest.character().unwrap();
    let start = guest.runtime().tree().borrow().get_vec3(c.root, Property::Position).unwrap();
    let humanoid = c.humanoid;
    guest
        .runtime()
        .tree()
        .borrow_mut()
        .set(humanoid, Property::WalkSpeed, PropertyValue::Number(40.0))
        .unwrap();
    let walk = CharacterInput { move_dir: Vec3::new(-1.0, 0.0, 0.0), ..CharacterInput::default() };
    for _ in 0..30 {
        guest.step(DT, walk);
    }
    let moved = guest.runtime().tree().borrow().get_vec3(c.root, Property::Position).unwrap();
    assert!(moved.x < start.x - 10.0, "walked with no word from the host: {moved:?}");
    let mut farthest = moved.x;
    for _ in 0..90 {
        host.step(DT, CharacterInput::default());
        guest.step(DT, walk);
        std::thread::sleep(std::time::Duration::from_millis(1));
        let x = guest.runtime().tree().borrow().get_vec3(c.root, Property::Position).unwrap().x;
        assert!(x <= farthest + 0.5, "pulled back from {farthest} to {x}");
        farthest = farthest.min(x);
    }
    let on_host = host_sees(&host).unwrap();
    assert!(on_host.x < moved.x, "the host took the fast moves: {on_host:?}");
}

#[test]
fn a_local_script_can_move_its_own_character_anywhere() {
    let mut tree = game();
    block(&mut tree, "Far", Vec3::new(3000.0, 49.5, 0.0), Vec3::new(40.0, 1.0, 40.0));
    let scripts = tree.starter_scripts(ClassKind::StarterPlayerScripts).unwrap();
    code(
        &mut tree,
        ClassKind::LocalScript,
        scripts,
        "Cutscene",
        r#"
        local char = game.Players.LocalPlayer.Character or game.Players.LocalPlayer.CharacterAdded:Wait()
        local hrp = char:WaitForChild("HumanoidRootPart")
        task.wait(1)
        char:PivotTo(hrp.CFrame - Vector3.new(0, 120, 0))
        hrp.Anchored = true
        task.wait(0.5)
        char:PivotTo(CFrame.new(3000, 53, 0))
        task.wait(0.2)
        hrp.Anchored = false
        "#,
    );
    let tree = Rc::new(RefCell::new(tree));
    let mut host = PlaySession::host(tree, 0, None, true).unwrap();
    let port = host.host_address().unwrap().port();
    let mut guest =
        PlaySession::join(Rc::new(RefCell::new(InstanceTree::new())), &format!("127.0.0.1:{port}"), "Bea")
            .unwrap();
    until(&mut host, &mut guest, CharacterInput::default(), |h, _| {
        host_sees(h).is_some_and(|p| p.x > 2900.0)
    });
    for _ in 0..120 {
        host.step(DT, CharacterInput::default());
        guest.step(DT, CharacterInput::default());
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    let root = guest.character().unwrap().root;
    let at = guest.runtime().tree().borrow().get_vec3(root, Property::Position).unwrap();
    assert!(at.x > 2900.0 && at.y > 45.0, "stayed where the script put them: {at:?}");
    let on_host = host_sees(&host).unwrap();
    assert!(on_host.x > 2900.0 && on_host.y > 45.0, "the host has them there too: {on_host:?}");
}

#[test]
fn two_players_on_one_spawn_stay_on_the_ground() {
    // Before, the joined player stood on the host's player, the host's
    // player was pushed up out of them, and the two climbed into the sky.
    let tree = Rc::new(RefCell::new(game()));
    let mut host = PlaySession::host(tree, 0, None, true).unwrap();
    let port = host.host_address().unwrap().port();
    let mut guest =
        PlaySession::join(Rc::new(RefCell::new(InstanceTree::new())), &format!("127.0.0.1:{port}"), "Bea")
            .unwrap();
    until(&mut host, &mut guest, CharacterInput::default(), |h, g| {
        g.character().is_some() && host_sees(h).is_some()
    });
    for _ in 0..180 {
        host.step(DT, CharacterInput::default());
        guest.step(DT, CharacterInput::default());
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    let root = guest.character().unwrap().root;
    let guest_at = guest.runtime().tree().borrow().get_vec3(root, Property::Position).unwrap();
    let host_at = host_sees(&host).unwrap();
    assert!(guest_at.y < 12.0, "the joined player stayed down: {guest_at:?}");
    assert!(host_at.y < 12.0, "and the host has them down too: {host_at:?}");
}

/// A streamed world, as a place saved with StreamingEnabled: a floor and
/// spawn at the middle, a part near it, a part far away, a far persistent
/// model, an atomic model with one part near and one far, and a far folder
/// of values.
fn host_streamed(behavior: StreamOutBehavior) -> PlaySession {
    let mut tree = InstanceTree::new();
    let ws = tree.workspace();
    tree.set(ws, Property::StreamingEnabled, PropertyValue::Bool(true)).unwrap();
    tree.set(ws, Property::StreamingTargetRadius, PropertyValue::Number(128.0)).unwrap();
    tree.set(ws, Property::StreamOutBehavior, PropertyValue::Enum(EnumValue::StreamOutBehavior(behavior)))
        .unwrap();
    block(&mut tree, "Floor", Vec3::new(0.0, -0.5, 0.0), Vec3::new(60.0, 1.0, 60.0));
    let spawn = add(&mut tree, ClassKind::SpawnLocation, ws, "Spawn");
    tree.set(spawn, Property::Size, PropertyValue::Vec3(Vec3::new(6.0, 1.0, 6.0))).unwrap();
    tree.set(spawn, Property::Position, PropertyValue::Vec3(Vec3::new(0.0, 0.5, 0.0))).unwrap();
    block(&mut tree, "Near", Vec3::new(20.0, 2.0, 0.0), Vec3::new(2.0, 2.0, 2.0));
    block(&mut tree, "Far", Vec3::new(900.0, 2.0, 0.0), Vec3::new(2.0, 2.0, 2.0));
    let model = |tree: &mut InstanceTree, name: &str, mode: ModelStreamingMode, parts: &[(&str, f32)]| {
        let ws = tree.workspace();
        let m = add(tree, ClassKind::Model, ws, name);
        tree.set(m, Property::ModelStreamingMode, PropertyValue::Enum(EnumValue::ModelStreamingMode(mode)))
            .unwrap();
        for (part, x) in parts {
            let id = block(tree, part, Vec3::new(*x, 2.0, 40.0), Vec3::new(2.0, 1.0, 2.0));
            tree.set_parent(id, Some(m)).unwrap();
        }
    };
    model(&mut tree, "Statue", ModelStreamingMode::Persistent, &[("Stone", -900.0)]);
    model(&mut tree, "Bridge", ModelStreamingMode::Atomic, &[("Plank1", 30.0), ("Plank2", 700.0)]);
    model(&mut tree, "Vault", ModelStreamingMode::PersistentPerPlayer, &[("Gold", -600.0)]);
    let settings = add(&mut tree, ClassKind::Folder, ws, "Settings");
    add(&mut tree, ClassKind::NumberValue, settings, "Speed");
    PlaySession::host(Rc::new(RefCell::new(tree)), 0, None, true).unwrap()
}

fn has(session: &PlaySession, path: &[&str]) -> bool {
    let t = session.runtime().tree().borrow();
    let mut at = t.workspace();
    for name in path {
        match t.find_first_child(at, name).ok().flatten() {
            Some(next) => at = next,
            None => return false,
        }
    }
    true
}

#[test]
fn a_streamed_game_sends_each_player_only_what_is_near_them() {
    let mut host = host_streamed(StreamOutBehavior::Opportunistic);
    let port = host.host_address().unwrap().port();
    let mut guest =
        PlaySession::join(Rc::new(RefCell::new(InstanceTree::new())), &format!("127.0.0.1:{port}"), "Bea")
            .unwrap();
    until(&mut host, &mut guest, CharacterInput::default(), |_, g| {
        g.character().is_some() && has(g, &["Near"])
    });
    assert!(has(&guest, &["Floor"]) && has(&guest, &["Spawn"]));
    assert!(!has(&guest, &["Far"]), "far parts aren't sent");
    // A persistent model always is, however far.
    assert!(has(&guest, &["Statue", "Stone"]));
    // An atomic model with a part near comes whole.
    assert!(has(&guest, &["Bridge", "Plank1"]) && has(&guest, &["Bridge", "Plank2"]));
    // Folders and what isn't in a part always come.
    assert!(has(&guest, &["Settings", "Speed"]));
    // Everything is still on the host.
    assert!(has(&host, &["Far"]));

    // The host moves them across the map: the far part streams in, and with
    // Opportunistic, the near one streams out.
    host.runtime().run("tp", "workspace.Bea.HumanoidRootPart.Position = Vector3.new(890, 5, 0)").unwrap();
    until(&mut host, &mut guest, CharacterInput::default(), |_, g| has(g, &["Far"]) && !has(g, &["Near"]));
    assert!(has(&guest, &["Statue", "Stone"]), "persistent stays");
}

#[test]
fn a_player_who_draws_further_is_sent_further() {
    let mut host = host_streamed(StreamOutBehavior::Opportunistic);
    let port = host.host_address().unwrap().port();
    let mut guest =
        PlaySession::join(Rc::new(RefCell::new(InstanceTree::new())), &format!("127.0.0.1:{port}"), "Bea")
            .unwrap();
    until(&mut host, &mut guest, CharacterInput::default(), |_, g| {
        g.character().is_some() && has(g, &["Near"])
    });
    assert!(!has(&guest, &["Far"]));
    guest.set_view_reach(1000.0);
    until(&mut host, &mut guest, CharacterInput::default(), |_, g| has(g, &["Far"]));
    assert!(has(&guest, &["Near"]));
}

#[test]
fn parts_stay_once_sent_unless_streaming_out_is_opportunistic() {
    let mut host = host_streamed(StreamOutBehavior::Default);
    let port = host.host_address().unwrap().port();
    let mut guest =
        PlaySession::join(Rc::new(RefCell::new(InstanceTree::new())), &format!("127.0.0.1:{port}"), "Bea")
            .unwrap();
    until(&mut host, &mut guest, CharacterInput::default(), |_, g| {
        g.character().is_some() && has(g, &["Near"])
    });
    host.runtime().run("tp", "workspace.Bea.HumanoidRootPart.Position = Vector3.new(890, 5, 0)").unwrap();
    until(&mut host, &mut guest, CharacterInput::default(), |_, g| has(g, &["Far"]));
    assert!(has(&guest, &["Near"]), "with Default, what was sent stays");
}

#[test]
fn far_parts_go_once_a_player_holds_too_many() {
    let mut tree = InstanceTree::new();
    let ws = tree.workspace();
    tree.set(ws, Property::StreamingEnabled, PropertyValue::Bool(true)).unwrap();
    tree.set(ws, Property::StreamingTargetRadius, PropertyValue::Number(64.0)).unwrap();
    let spawn = add(&mut tree, ClassKind::SpawnLocation, ws, "Spawn");
    tree.set(spawn, Property::Position, PropertyValue::Vec3(Vec3::new(0.0, 0.5, 0.0))).unwrap();
    block(&mut tree, "Start", Vec3::new(-5.0, 2.0, 0.0), Vec3::new(1.0, 1.0, 1.0));
    block(&mut tree, "Eye", Vec3::new(0.0, 2.0, 30.0), Vec3::new(1.0, 1.0, 1.0));
    let row = add(&mut tree, ClassKind::Folder, ws, "Row");
    for i in 0..32_000 {
        let at = Vec3::new((i / 40) as f32 * 10.0, 2.0, (i % 40) as f32 * 1.5);
        let id = block(&mut tree, "Rock", at, Vec3::new(1.0, 1.0, 1.0));
        tree.set_parent(id, Some(row)).unwrap();
    }
    let mut host = PlaySession::host(Rc::new(RefCell::new(tree)), 0, None, true).unwrap();
    let port = host.host_address().unwrap().port();
    let mut guest =
        PlaySession::join(Rc::new(RefCell::new(InstanceTree::new())), &format!("127.0.0.1:{port}"), "Bea")
            .unwrap();
    until(&mut host, &mut guest, CharacterInput::default(), |_, g| {
        g.character().is_some() && has(g, &["Start"])
    });
    host.runtime().run("focus", "game.Players.Bea.ReplicationFocus = workspace.Eye").unwrap();
    let rocks = |g: &PlaySession| {
        let t = g.runtime().tree().borrow();
        t.find_first_child(t.workspace(), "Row").ok().flatten().map_or(0, |r| t.children(r).unwrap().len())
    };
    let mut most = 0;
    for step in 0..=80 {
        let x = step as f32 * 100.0;
        host.runtime().run("move", &format!("workspace.Eye.Position = Vector3.new({x}, 2, 30)")).unwrap();
        for _ in 0..8 {
            host.step(DT, CharacterInput::default());
            guest.step(DT, CharacterInput::default());
        }
        most = most.max(rocks(&guest));
    }
    until(&mut host, &mut guest, CharacterInput::default(), |_, g| !has(g, &["Start"]));
    assert!(most > 20_000, "{most}");
    assert!(most < 31_000, "{most}");
}

#[test]
fn a_server_script_can_stream_an_area_or_move_the_focus() {
    let mut host = host_streamed(StreamOutBehavior::Opportunistic);
    let port = host.host_address().unwrap().port();
    let mut guest =
        PlaySession::join(Rc::new(RefCell::new(InstanceTree::new())), &format!("127.0.0.1:{port}"), "Bea")
            .unwrap();
    until(&mut host, &mut guest, CharacterInput::default(), |_, g| {
        g.character().is_some() && has(g, &["Near"])
    });
    assert!(!has(&guest, &["Far"]));
    host.runtime().run("ask", "game.Players.Bea:RequestStreamAroundAsync(Vector3.new(900, 2, 0))").unwrap();
    until(&mut host, &mut guest, CharacterInput::default(), |_, g| has(g, &["Far"]));
    assert!(has(&guest, &["Near"]), "their own surroundings stay too");

    // A ReplicationFocus replaces the character as the centre.
    let mut host = host_streamed(StreamOutBehavior::Opportunistic);
    let port = host.host_address().unwrap().port();
    let mut guest =
        PlaySession::join(Rc::new(RefCell::new(InstanceTree::new())), &format!("127.0.0.1:{port}"), "Bea")
            .unwrap();
    until(&mut host, &mut guest, CharacterInput::default(), |_, g| {
        g.character().is_some() && has(g, &["Near"])
    });
    host.runtime().run("focus", "game.Players.Bea.ReplicationFocus = workspace.Far").unwrap();
    until(&mut host, &mut guest, CharacterInput::default(), |_, g| has(g, &["Far"]) && !has(g, &["Near"]));
}

#[test]
fn a_game_without_streaming_still_sends_everything() {
    let tree = Rc::new(RefCell::new(game()));
    block(&mut tree.borrow_mut(), "Far", Vec3::new(5000.0, 2.0, 0.0), Vec3::new(2.0, 2.0, 2.0));
    let mut host = PlaySession::host(tree, 0, None, true).unwrap();
    let port = host.host_address().unwrap().port();
    let mut guest =
        PlaySession::join(Rc::new(RefCell::new(InstanceTree::new())), &format!("127.0.0.1:{port}"), "Bea")
            .unwrap();
    until(&mut host, &mut guest, CharacterInput::default(), |_, g| {
        g.character().is_some() && has(g, &["Far"])
    });
}

#[test]
fn a_big_map_without_streaming_sends_every_part() {
    let tree = Rc::new(RefCell::new(game()));
    {
        let mut t = tree.borrow_mut();
        let ws = t.workspace();
        let field = add(&mut t, ClassKind::Folder, ws, "Field");
        for i in 0..5_100 {
            let at = Vec3::new(2000.0 + (i % 100) as f32 * 4.0, 2.0, (i / 100) as f32 * 4.0);
            let id = block(&mut t, "Rock", at, Vec3::new(2.0, 2.0, 2.0));
            t.set_parent(id, Some(field)).unwrap();
        }
    }
    let mut host = PlaySession::host(tree, 0, None, true).unwrap();
    let port = host.host_address().unwrap().port();
    let mut guest =
        PlaySession::join(Rc::new(RefCell::new(InstanceTree::new())), &format!("127.0.0.1:{port}"), "Bea")
            .unwrap();
    // Its scripts count on far parts being there, as in the editor.
    until(&mut host, &mut guest, CharacterInput::default(), |_, g| {
        g.character().is_some() && has(g, &["Lamp"]) && has(g, &["Field", "Rock"])
    });
}

#[test]
fn streamed_terrain_comes_only_near_the_player() {
    let mut tree = InstanceTree::new();
    let ws = tree.workspace();
    tree.set(ws, Property::StreamingEnabled, PropertyValue::Bool(true)).unwrap();
    tree.set(ws, Property::StreamingTargetRadius, PropertyValue::Number(128.0)).unwrap();
    tree.set(
        ws,
        Property::StreamOutBehavior,
        PropertyValue::Enum(EnumValue::StreamOutBehavior(StreamOutBehavior::Opportunistic)),
    )
    .unwrap();
    let spawn = add(&mut tree, ClassKind::SpawnLocation, ws, "Spawn");
    tree.set(spawn, Property::Size, PropertyValue::Vec3(Vec3::new(6.0, 1.0, 6.0))).unwrap();
    tree.set(spawn, Property::Position, PropertyValue::Vec3(Vec3::new(0.0, 0.5, 0.0))).unwrap();
    let terrain = tree.terrain_or_make().unwrap();
    tree.edit_voxels(terrain, |v| {
        v.fill_block(
            Vec3::new(0.0, -4.0, 0.0),
            AXES,
            Vec3::new(64.0, 8.0, 64.0),
            Some(playlibre_instance::Material::Grass),
        );
        v.fill_block(
            Vec3::new(900.0, -4.0, 0.0),
            AXES,
            Vec3::new(16.0, 8.0, 16.0),
            Some(playlibre_instance::Material::Rock),
        );
    })
    .unwrap();
    let mut host = PlaySession::host(Rc::new(RefCell::new(tree)), 0, None, true).unwrap();
    let port = host.host_address().unwrap().port();
    let mut guest =
        PlaySession::join(Rc::new(RefCell::new(InstanceTree::new())), &format!("127.0.0.1:{port}"), "Bea")
            .unwrap();
    let cell = |s: &PlaySession, x: i32| {
        let t = s.runtime().tree().borrow();
        t.terrain().and_then(|id| t.voxels(id).ok()?.get(x, -1, 0))
    };
    until(&mut host, &mut guest, CharacterInput::default(), |_, g| {
        g.character().is_some() && cell(g, 0).is_some()
    });
    assert!(cell(&guest, 225).is_none(), "far terrain isn't sent");
    assert!(cell(&host, 225).is_some());
    host.runtime().run("tp", "workspace.Bea.HumanoidRootPart.Position = Vector3.new(900, 10, 0)").unwrap();
    until(&mut host, &mut guest, CharacterInput::default(), |_, g| {
        cell(g, 225).is_some() && cell(g, 0).is_none()
    });
}

#[test]
fn a_per_player_persistent_model_goes_to_the_players_added_to_it() {
    let mut host = host_streamed(StreamOutBehavior::Opportunistic);
    let port = host.host_address().unwrap().port();
    let mut guest =
        PlaySession::join(Rc::new(RefCell::new(InstanceTree::new())), &format!("127.0.0.1:{port}"), "Bea")
            .unwrap();
    until(&mut host, &mut guest, CharacterInput::default(), |_, g| {
        g.character().is_some() && has(g, &["Near"])
    });
    // The model itself comes (as Default), but not its far part.
    assert!(has(&guest, &["Vault"]) && !has(&guest, &["Vault", "Gold"]));
    host.runtime().run("add", "workspace.Vault:AddPersistentPlayer(game.Players.Bea)").unwrap();
    until(&mut host, &mut guest, CharacterInput::default(), |_, g| has(g, &["Vault", "Gold"]));
    host.runtime().run("remove", "workspace.Vault:RemovePersistentPlayer(game.Players.Bea)").unwrap();
    until(&mut host, &mut guest, CharacterInput::default(), |_, g| !has(g, &["Vault", "Gold"]));
    // Only a Model takes players, and only players.
    assert!(host.runtime().run("bad", "workspace.Near:AddPersistentPlayer(game.Players.Bea)").is_err());
    assert!(host.runtime().run("bad", "workspace.Vault:AddPersistentPlayer(workspace.Near)").is_err());
}

#[test]
fn players_hear_each_other() {
    use playlibre_engine::voice::FRAME;
    let tree = Rc::new(RefCell::new(game()));
    let mut host = PlaySession::host(tree, 0, None, true).unwrap();
    let port = host.host_address().unwrap().port();
    let mut guest =
        PlaySession::join(Rc::new(RefCell::new(InstanceTree::new())), &format!("127.0.0.1:{port}"), "Bea")
            .unwrap();
    until(&mut host, &mut guest, CharacterInput::default(), |_, g| g.character().is_some());
    let hum: Vec<i16> = (0..FRAME).map(|i| ((i as f32 * 0.1).sin() * 8000.0) as i16).collect();
    let name = |s: &PlaySession, id: InstanceId| s.runtime().tree().borrow().name(id).unwrap().to_owned();
    let host_name = name(&host, host.players()[0]);
    let (mut host_heard, mut guest_heard) = (Vec::new(), Vec::new());
    for _ in 0..600 {
        host.speak(&hum);
        guest.speak(&hum);
        host.step(DT, CharacterInput::default());
        guest.step(DT, CharacterInput::default());
        host_heard.extend(host.take_heard().into_iter().map(|(id, s)| (name(&host, id), s.len())));
        guest_heard.extend(guest.take_heard().into_iter().map(|(id, s)| (name(&guest, id), s.len())));
        if !host_heard.is_empty() && !guest_heard.is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert_eq!(host_heard.first(), Some(&("Bea".to_owned(), FRAME)));
    assert_eq!(guest_heard.first(), Some(&(host_name, FRAME)));
}

#[test]
fn players_chat_with_bad_words_hidden() {
    let tree = Rc::new(RefCell::new(game()));
    let mut host = PlaySession::host(tree, 0, None, true).unwrap();
    let port = host.host_address().unwrap().port();
    let mut guest =
        PlaySession::join(Rc::new(RefCell::new(InstanceTree::new())), &format!("127.0.0.1:{port}"), "Bea")
            .unwrap();
    until(&mut host, &mut guest, CharacterInput::default(), |_, g| g.character().is_some());
    let name = |s: &PlaySession, id: InstanceId| s.runtime().tree().borrow().name(id).unwrap().to_owned();
    let host_name = name(&host, host.players()[0]);
    assert_eq!(guest.say("gg, what the fuck").as_deref(), Some("gg, what the ####"));
    assert_eq!(host.say("hi Bea").as_deref(), Some("hi Bea"));
    for _ in 0..8 {
        guest.say("spam");
    }
    let (mut host_heard, mut guest_heard) = (Vec::new(), Vec::new());
    for _ in 0..300 {
        host.step(DT, CharacterInput::default());
        guest.step(DT, CharacterInput::default());
        host_heard.extend(host.take_chat().into_iter().map(|(id, s)| (name(&host, id), s)));
        guest_heard.extend(guest.take_chat().into_iter().map(|(id, s)| (name(&guest, id), s)));
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert_eq!(host_heard.first(), Some(&("Bea".to_owned(), "gg, what the ####".to_owned())));
    assert!((5..9).contains(&host_heard.len()));
    assert_eq!(guest_heard, vec![(host_name, "hi Bea".to_owned())]);
}

#[test]
fn muted_players_are_not_heard() {
    let heard = |key: &'static str| {
        let tree = Rc::new(RefCell::new(game()));
        let mut host = PlaySession::host(tree, 0, None, true).unwrap();
        host.set_guest_lookup(Box::new(move |_| Some(key.to_owned())));
        host.set_chat_muted(Box::new(|account| account == "muted-key"));
        let port = host.host_address().unwrap().port();
        let mut guest = PlaySession::join(
            Rc::new(RefCell::new(InstanceTree::new())),
            &format!("127.0.0.1:{port}"),
            "Bea",
        )
        .unwrap();
        until(&mut host, &mut guest, CharacterInput::default(), |_, g| g.character().is_some());
        guest.say("hi");
        let mut heard = Vec::new();
        for _ in 0..120 {
            host.step(DT, CharacterInput::default());
            guest.step(DT, CharacterInput::default());
            heard.extend(host.take_chat().into_iter().map(|(_, s)| s));
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        heard
    };
    assert_eq!(heard("someone-else"), vec!["hi".to_owned()]);
    assert!(heard("muted-key").is_empty());
}

const ADMIN_SCRIPT: &str = r#"
    local Players = game:GetService("Players")
    local admins = { "Bea", "Player1" }
    local function hook(player)
        player.Chatted:Connect(function(msg)
            if table.find(admins, player.Name) and msg:lower():match("^/load") then
                local p = Instance.new("Part")
                p.Name = "LoadedBy" .. player.Name
                p.Parent = workspace
            end
        end)
    end
    Players.PlayerAdded:Connect(hook)
    for _, p in Players:GetPlayers() do hook(p) end
"#;

fn game_with_admin_script() -> InstanceTree {
    let mut world = game();
    let sss = world.service(ClassKind::ServerScriptService).unwrap();
    code(&mut world, ClassKind::Script, sss, "Admin", ADMIN_SCRIPT);
    world
}

#[test]
fn a_joined_players_chat_reaches_the_servers_admin_script() {
    let tree = Rc::new(RefCell::new(game_with_admin_script()));
    let mut host = PlaySession::host(tree, 0, None, true).unwrap();
    let port = host.host_address().unwrap().port();
    let mut guest =
        PlaySession::join(Rc::new(RefCell::new(InstanceTree::new())), &format!("127.0.0.1:{port}"), "Bea")
            .unwrap();
    until(&mut host, &mut guest, CharacterInput::default(), |_, g| g.character().is_some());
    assert_eq!(guest.say("/load").as_deref(), Some("/load"));
    let loaded = |s: &PlaySession| {
        let tree = s.runtime().tree().borrow();
        tree.find_first_child(tree.workspace(), "LoadedByBea").unwrap().is_some()
    };
    for _ in 0..300 {
        host.step(DT, CharacterInput::default());
        guest.step(DT, CharacterInput::default());
        if loaded(&host) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    panic!("the server's admin script never heard /load");
}

#[test]
fn chat_commands_work_in_solo_play() {
    let tree = Rc::new(RefCell::new(game_with_admin_script()));
    let mut solo = PlaySession::start(tree, true).unwrap();
    solo.step(DT, CharacterInput::default());
    let me = solo.runtime().tree().borrow().name(solo.players()[0]).unwrap().to_owned();
    assert_eq!(solo.say("/load").as_deref(), Some("/load"));
    solo.step(DT, CharacterInput::default());
    let tree = solo.runtime().tree().borrow();
    assert!(tree.find_first_child(tree.workspace(), &format!("LoadedBy{me}")).unwrap().is_some());
}

#[test]
fn a_host_that_cannot_agree_keys_is_a_different_version() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let old = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        use std::io::Write;
        let _ = stream.write_all(b"{\"t\":\"refused\",\"why\":\"a different version of PlayLibre\"}\n");
    });
    let mut guest =
        PlaySession::join(Rc::new(RefCell::new(InstanceTree::new())), &format!("127.0.0.1:{port}"), "Bea")
            .unwrap();
    old.join().unwrap();
    for _ in 0..200 {
        guest.step(DT, CharacterInput::default());
        if guest.wrong_version() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    panic!("never saw the version differ");
}

#[test]
fn a_host_that_hangs_up_unheard_is_not_a_different_version() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let gone = std::thread::spawn(move || drop(listener.accept().unwrap()));
    let mut guest =
        PlaySession::join(Rc::new(RefCell::new(InstanceTree::new())), &format!("127.0.0.1:{port}"), "Bea")
            .unwrap();
    gone.join().unwrap();
    for _ in 0..200 {
        guest.step(DT, CharacterInput::default());
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert!(guest.disconnected());
    assert!(!guest.wrong_version());
}

#[test]
fn a_game_that_works_is_not_a_different_version() {
    let tree = Rc::new(RefCell::new(game()));
    let mut host = PlaySession::host(tree, 0, None, true).unwrap();
    let port = host.host_address().unwrap().port();
    let mut guest =
        PlaySession::join(Rc::new(RefCell::new(InstanceTree::new())), &format!("127.0.0.1:{port}"), "Bea")
            .unwrap();
    until(&mut host, &mut guest, CharacterInput::default(), |_, g| g.character().is_some());
    assert!(!guest.wrong_version());
}

#[test]
fn a_joined_player_gets_the_lighting_the_host_has() {
    let mut world = game();
    let lighting = world.service(ClassKind::Lighting).unwrap();
    let bright = playlibre_instance::Color3::new(0.8, 0.8, 0.8);
    world.set_extra(lighting, "OutdoorAmbient", Some(PropertyValue::Color3(bright))).unwrap();
    world.set_extra(lighting, "ExposureCompensation", Some(PropertyValue::Number(0.5))).unwrap();
    let sss = world.service(ClassKind::ServerScriptService).unwrap();
    code(
        &mut world,
        ClassKind::Script,
        sss,
        "Dusk",
        "game.Players.PlayerAdded:Connect(function() task.wait(0.2) game.Lighting.ExposureCompensation = 1 end)",
    );
    let tree = Rc::new(RefCell::new(world));
    let mut host = PlaySession::host(tree, 0, None, true).unwrap();
    let port = host.host_address().unwrap().port();
    let mut guest =
        PlaySession::join(Rc::new(RefCell::new(InstanceTree::new())), &format!("127.0.0.1:{port}"), "Sam")
            .unwrap();
    let extra = |s: &PlaySession, name: &str| {
        let t = s.runtime().tree().borrow();
        t.service(ClassKind::Lighting).and_then(|l| t.get_extra(l, name).ok().flatten())
    };
    until(&mut host, &mut guest, CharacterInput::default(), |_, g| {
        extra(g, "OutdoorAmbient") == Some(PropertyValue::Color3(bright))
    });
    until(&mut host, &mut guest, CharacterInput::default(), |_, g| {
        extra(g, "ExposureCompensation") == Some(PropertyValue::Number(1.0))
    });
}

#[test]
fn values_and_collision_groups_reach_a_joined_player() {
    let mut world = game();
    let sss = world.service(ClassKind::ServerScriptService).unwrap();
    code(
        &mut world,
        ClassKind::Script,
        sss,
        "Packed",
        r#"
        local ps = game:GetService("PhysicsService")
        ps:RegisterCollisionGroup("Leaves")
        ps:CollisionGroupSetCollidable("Leaves", "Default", false)
        local r = Instance.new("RemoteEvent")
        r.Name = "Packed"
        r.Parent = game.ReplicatedStorage
        r.OnServerEvent:Connect(function(_, b, s, n)
            print("back", buffer.tostring(b), #s, n)
        end)
        game.Players.PlayerAdded:Connect(function(p)
            task.wait(0.3)
            r:FireClient(p, buffer.fromstring("abc"), "\255\0", math.huge, NumberRange.new(1, 2), BrickColor.new("Bright red"))
        end)
        "#,
    );
    let starter = world.starter_scripts(ClassKind::StarterPlayerScripts).unwrap();
    code(
        &mut world,
        ClassKind::LocalScript,
        starter,
        "Unpack",
        r#"
        local ps = game:GetService("PhysicsService")
        local r = game.ReplicatedStorage:WaitForChild("Packed")
        r.OnClientEvent:Connect(function(b, s, n, range, colour)
            print("got", buffer.tostring(b), #s, n, range.Max, colour.Name)
            print("groups", ps:IsCollisionGroupRegistered("Leaves"), ps:CollisionGroupsAreCollidable("Leaves", "Default"))
            r:FireServer(b, s, n)
        end)
        "#,
    );
    let mut host = PlaySession::host(Rc::new(RefCell::new(world)), 0, None, false).unwrap();
    let port = host.host_address().unwrap().port();
    let mut guest =
        PlaySession::join(Rc::new(RefCell::new(InstanceTree::new())), &format!("127.0.0.1:{port}"), "Bea")
            .unwrap();
    let (mut seen, mut back) = (Vec::new(), Vec::new());
    for _ in 0..600 {
        host.step(DT, CharacterInput::default());
        guest.step(DT, CharacterInput::default());
        seen.extend(printed(&mut guest));
        back.extend(printed(&mut host));
        if back.iter().any(|l| l.starts_with("back")) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert!(seen.iter().any(|l| l == "got abc 2 inf 2 Bright red"), "{seen:?}");
    assert!(seen.iter().any(|l| l == "groups true false"), "{seen:?}");
    assert!(back.iter().any(|l| l == "back abc 2 inf"), "{back:?}");
}

#[test]
fn parts_a_joined_players_scripts_make_fall_and_get_pushed() {
    let mut tree = InstanceTree::new();
    let starter = tree.starter_scripts(ClassKind::StarterPlayerScripts).unwrap();
    let id = tree.create(ClassKind::LocalScript, "Confetti").unwrap();
    tree.set_parent(id, Some(starter)).unwrap();
    let source = r#"
        local c = Instance.new("Part")
        c.Name = "Paper"
        c.Size = Vector3.new(0.4, 0.05, 0.2)
        c.Position = Vector3.new(0, 100, 0)
        c.Parent = workspace
        local lift = Instance.new("VectorForce")
        lift.Attachment0 = Instance.new("Attachment", c)
        lift.RelativeTo = Enum.ActuatorRelativeTo.World
        lift.Force = Vector3.new(0, c.AssemblyMass * workspace.Gravity * 0.5, 0)
        lift.Parent = c
        c.AssemblyLinearVelocity = Vector3.new(10, 0, 0)
    "#;
    tree.set(id, Property::Source, PropertyValue::String(source.into())).unwrap();
    let mut host = PlaySession::host(Rc::new(RefCell::new(tree)), 0, None, false).unwrap();
    let port = host.host_address().unwrap().port();
    let mut guest =
        PlaySession::join(Rc::new(RefCell::new(InstanceTree::new())), &format!("127.0.0.1:{port}"), "Bea")
            .unwrap();
    until(&mut host, &mut guest, CharacterInput::default(), |_, g| {
        find(g, |t| t.workspace(), "Paper").is_some()
    });
    for _ in 0..60 {
        host.step(DT, CharacterInput::default());
        guest.step(DT, CharacterInput::default());
    }
    let paper = find(&guest, |t| t.workspace(), "Paper").unwrap();
    let at = guest.runtime().tree().borrow().get_vec3(paper, Property::Position).unwrap();
    assert!(at.x > 5.0 && at.y < 99.0, "{at:?}");
}

/// A joined player's script welds a tool it made into the hand of their
/// character (which the host sends): the handle goes to the hand, and the
/// tool's head, weld-constrained to the handle, comes along with it, as a
/// pickaxe swung at a rock should.
#[test]
fn a_tool_a_joined_players_script_welds_into_the_hand_shows_there() {
    let mut tree = InstanceTree::new();
    block(&mut tree, "Floor", Vec3::new(0.0, -0.5, 0.0), Vec3::new(100.0, 1.0, 100.0));
    let starter = tree.starter_scripts(ClassKind::StarterPlayerScripts).unwrap();
    let source = r#"
        local char = game:GetService("Players").LocalPlayer.CharacterAdded:Wait()
        local hand = char:WaitForChild("Right Arm")
        local tool = Instance.new("Model")
        tool.Name = "HeldPickaxe"
        local handle = Instance.new("Part")
        handle.Name = "Handle"
        handle.Size = Vector3.new(0.2, 2.6, 0.2)
        handle.CFrame = CFrame.new(0, 50, 0)
        handle.Parent = tool
        local head = Instance.new("Part")
        head.Name = "PickHead"
        head.Size = Vector3.new(0.4, 0.4, 1.4)
        head.CFrame = CFrame.new(0, 51.3, 0)
        head.Parent = tool
        for _, p in { handle, head } do
            p.CanCollide = false
            p.Massless = true
        end
        local hold = Instance.new("WeldConstraint")
        hold.Part0, hold.Part1 = handle, head
        hold.Parent = head
        local w = Instance.new("Weld")
        w.Part0, w.Part1 = hand, handle
        w.C0 = CFrame.new(0, -hand.Size.Y / 2 + 0.1, 0) * CFrame.Angles(-math.pi / 2, 0, 0)
        w.Parent = handle
        tool.Parent = char
    "#;
    code(&mut tree, ClassKind::LocalScript, starter, "Pickaxe", source);
    let mut host = PlaySession::host(Rc::new(RefCell::new(tree)), 0, None, false).unwrap();
    let port = host.host_address().unwrap().port();
    let mut guest =
        PlaySession::join(Rc::new(RefCell::new(InstanceTree::new())), &format!("127.0.0.1:{port}"), "Bea")
            .unwrap();
    until(&mut host, &mut guest, CharacterInput::default(), |_, g| {
        g.character().is_some_and(|c| find(g, |_| c.model, "HeldPickaxe").is_some())
    });
    for _ in 0..30 {
        host.step(DT, CharacterInput::default());
        guest.step(DT, CharacterInput::default());
    }
    let character = guest.character().unwrap();
    let tree = guest.runtime().tree().borrow();
    let tool = tree.find_first_child(character.model, "HeldPickaxe").unwrap().unwrap();
    let at = |id| tree.get_vec3(id, Property::Position).unwrap();
    let arm = at(tree.find_first_child(character.model, "Right Arm").unwrap().unwrap());
    let handle = at(tree.find_first_child(tool, "Handle").unwrap().unwrap());
    let head = at(tree.find_first_child(tool, "PickHead").unwrap().unwrap());
    assert!((handle - arm).length() < 2.0, "the handle is at {handle:?}, the hand at {arm:?}");
    assert!((head - handle).length() < 1.4, "the head is at {head:?}, the handle at {handle:?}");
}

/// Every computer's own script leans every player: the host's lean isn't
/// added to the joined player's, but what the server sets still arrives.
#[test]
fn local_poses_do_not_add_up_across_computers() {
    let mut tree = InstanceTree::new();
    block(&mut tree, "Floor", Vec3::new(0.0, -0.5, 0.0), Vec3::new(100.0, 1.0, 100.0));
    let starter = tree.starter_scripts(ClassKind::StarterPlayerScripts).unwrap();
    let source = r#"
        local Players, t, base, set = game:GetService("Players"), 0, {}, {}
        game:GetService("RunService").Stepped:Connect(function(_, dt)
            t += dt
            for _, p in Players:GetPlayers() do
                local root = p.Character and p.Character:FindFirstChild("HumanoidRootPart")
                local j = root and root:FindFirstChild("RootJoint")
                if not j then continue end
                local now = j.C0
                if not set[j] or not now:FuzzyEq(set[j], 1e-4) then base[j] = now end
                set[j] = base[j] * CFrame.Angles(math.rad(30 + 5 * math.sin(t * 7)), 0, 0)
                j.C0 = set[j]
            end
        end)
    "#;
    code(&mut tree, ClassKind::LocalScript, starter, "Lean", source);
    let mut host = PlaySession::host(Rc::new(RefCell::new(tree)), 0, None, true).unwrap();
    let port = host.host_address().unwrap().port();
    let mut guest =
        PlaySession::join(Rc::new(RefCell::new(InstanceTree::new())), &format!("127.0.0.1:{port}"), "Bea")
            .unwrap();
    until(&mut host, &mut guest, CharacterInput::default(), |_, g| g.character().is_some());
    let leans = |s: &PlaySession| -> Vec<f32> {
        let tree = s.runtime().tree().borrow();
        let players = tree.service(ClassKind::Players).unwrap();
        tree.children(players)
            .unwrap()
            .iter()
            .filter_map(|p| tree.get_ref(*p, Property::Character))
            .filter_map(|model| tree.find_first_child(model, "Torso").ok().flatten())
            .map(|torso| {
                let turn = tree.get_vec3(torso, Property::Orientation).unwrap();
                playlibre_instance::Rotation::from_orientation(turn).y.y.acos().to_degrees()
            })
            .collect()
    };
    let watch = |host: &mut PlaySession, guest: &mut PlaySession, least: f32, most: f32| {
        for i in 0..120 {
            host.step(DT, CharacterInput::default());
            guest.step(DT, CharacterInput::default());
            std::thread::sleep(std::time::Duration::from_millis(2));
            if i < 60 {
                continue;
            }
            for s in [&*host, &*guest] {
                let leans = leans(s);
                assert_eq!(leans.len(), 2);
                assert!(leans.iter().all(|l| (least..most).contains(l)), "{leans:?}");
            }
        }
    };
    watch(&mut host, &mut guest, 24.0, 36.0);
    let turn = "for _, p in game.Players:GetPlayers() do
        local j = p.Character.HumanoidRootPart.RootJoint
        j.C0 = CFrame.new(j.C0.Position) * CFrame.Angles(math.rad(-70), 0, math.rad(180))
    end";
    host.runtime().run("Server", turn).unwrap();
    watch(&mut host, &mut guest, 0.0, 16.0);
}

/// A joined player's script swings the arm holding a welded pickaxe: the
/// pickaxe stays in the hand on every frame, not a frame behind it.
#[test]
fn a_welded_tool_stays_in_a_swinging_hand() {
    let mut tree = InstanceTree::new();
    block(&mut tree, "Floor", Vec3::new(0.0, -0.5, 0.0), Vec3::new(100.0, 1.0, 100.0));
    let starter = tree.starter_scripts(ClassKind::StarterPlayerScripts).unwrap();
    let source = r#"
        local char = game:GetService("Players").LocalPlayer.CharacterAdded:Wait()
        local hand = char:WaitForChild("Right Arm")
        local shoulder = char:FindFirstChild("Right Shoulder", true)
        local tool = Instance.new("Model")
        tool.Name = "HeldPickaxe"
        local handle = Instance.new("Part")
        handle.Name = "Handle"
        handle.Size = Vector3.new(0.2, 2.6, 0.2)
        handle.CanCollide = false
        handle.Massless = true
        handle.Parent = tool
        local w = Instance.new("Weld")
        w.Part0, w.Part1 = hand, handle
        w.C0 = CFrame.new(0, -hand.Size.Y / 2 + 0.1, 0) * CFrame.Angles(-math.pi / 2, 0, 0)
        w.C1 = CFrame.new(0, -0.95, 0)
        w.Parent = handle
        tool.Parent = char
        local t = 0
        game:GetService("RunService").PreSimulation:Connect(function(dt)
            t += dt
            shoulder.Transform = CFrame.Angles(0, 0, 3 * math.sin(t * 8))
        end)
    "#;
    code(&mut tree, ClassKind::LocalScript, starter, "Pickaxe", source);
    let mut host = PlaySession::host(Rc::new(RefCell::new(tree)), 0, None, false).unwrap();
    let port = host.host_address().unwrap().port();
    let mut guest =
        PlaySession::join(Rc::new(RefCell::new(InstanceTree::new())), &format!("127.0.0.1:{port}"), "Bea")
            .unwrap();
    until(&mut host, &mut guest, CharacterInput::default(), |_, g| {
        g.character().is_some_and(|c| find(g, |_| c.model, "HeldPickaxe").is_some())
    });
    let mut worst = 0.0f32;
    for _ in 0..60 {
        host.step(DT, CharacterInput::default());
        guest.step(DT, CharacterInput::default());
        let character = guest.character().unwrap();
        let tree = guest.runtime().tree().borrow();
        let cf = |id| {
            CFrame::new(
                tree.get_vec3(id, Property::Position).unwrap(),
                Rotation::from_orientation(tree.get_vec3(id, Property::Orientation).unwrap()),
            )
        };
        let arm = tree.find_first_child(character.model, "Right Arm").unwrap().unwrap();
        let tool = tree.find_first_child(character.model, "HeldPickaxe").unwrap().unwrap();
        let handle = tree.find_first_child(tool, "Handle").unwrap().unwrap();
        let weld = tree.find_first_child_of_class(handle, ClassKind::Weld).unwrap().unwrap();
        let want = cf(arm)
            * playlibre_engine::weld::joint_offset(&tree, weld, false)
            * playlibre_engine::weld::joint_offset(&tree, weld, true).inverse();
        worst = worst.max((want.pos - cf(handle).pos).length());
    }
    assert!(worst < 0.05, "the handle was {worst} from the hand");
}

/// The host tells joined computers what its clock reads, so a moment the
/// server times (a swing that starts at `t0`) reads the same on both.
#[test]
fn a_joined_computer_reads_the_hosts_clock() {
    let mut tree = InstanceTree::new();
    let starter = tree.starter_scripts(ClassKind::StarterPlayerScripts).unwrap();
    code(
        &mut tree,
        ClassKind::LocalScript,
        starter,
        "Clock",
        "task.wait(1.5) print('ahead', workspace:GetServerTimeNow() - tick())",
    );
    let mut host = PlaySession::host(Rc::new(RefCell::new(tree)), 0, None, false).unwrap();
    let port = host.host_address().unwrap().port();
    let mut guest =
        PlaySession::join(Rc::new(RefCell::new(InstanceTree::new())), &format!("127.0.0.1:{port}"), "Bea")
            .unwrap();
    let mut said = Vec::new();
    for _ in 0..1200 {
        host.step(DT, CharacterInput::default());
        guest.step(DT, CharacterInput::default());
        said.extend(printed(&mut guest).into_iter().filter(|l| l.starts_with("ahead")));
        if !said.is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    let ahead: f64 = said.first().expect("the script printed").trim_start_matches("ahead ").parse().unwrap();
    // One computer here, so one clock: the readings only lag by the trip.
    assert!(ahead.abs() < 0.25, "{ahead}");
}

/// A game that places things by the shared clock (a boss, bullets) shows
/// them in the same place to everyone, however far each is from the host:
/// the clock makes up for the trip.
#[test]
fn far_and_near_players_see_what_moves_by_the_clock_in_the_same_place() {
    use playlibre_engine::weather::{Proxy, Weather};
    let mut tree = game();
    let boss = tree.create(ClassKind::Part, "Boss").unwrap();
    tree.set(boss, Property::Anchored, PropertyValue::Bool(true)).unwrap();
    let ws = tree.workspace();
    tree.set_parent(boss, Some(ws)).unwrap();
    let scripts = tree.starter_scripts(ClassKind::StarterPlayerScripts).unwrap();
    code(
        &mut tree,
        ClassKind::LocalScript,
        scripts,
        "MoveBoss",
        r#"
        local boss = workspace:WaitForChild("Boss")
        game:GetService("RunService").Heartbeat:Connect(function()
            boss.Position = Vector3.new(workspace:GetServerTimeNow() % 100 * 100, 50, 0)
        end)
        "#,
    );
    let mut host = PlaySession::host(Rc::new(RefCell::new(tree)), 0, None, false).unwrap();
    let port = host.host_address().unwrap().port();
    let mut players: Vec<_> = ["0", "150/20"]
        .into_iter()
        .map(|weather| {
            let proxy = Proxy::start(([127, 0, 0, 1], port).into(), Weather::parse(weather).unwrap(), 7);
            let tree = Rc::new(RefCell::new(InstanceTree::new()));
            (PlaySession::join(tree, &proxy.address(), weather).unwrap(), proxy)
        })
        .collect();
    let x = |s: &PlaySession| {
        let tree = s.runtime().tree().borrow();
        let boss = tree.find_first_child(tree.workspace(), "Boss").ok()??;
        tree.get_vec3(boss, Property::Position).map(|p| p.x)
    };
    let began = std::time::Instant::now();
    let mut apart = Vec::new();
    while began.elapsed().as_secs_f32() < 6.0 {
        host.step(DT, CharacterInput::default());
        for (player, _) in &mut players {
            player.step(DT, CharacterInput::default());
        }
        if began.elapsed().as_secs_f32() > 4.0
            && let (Some(near), Some(far)) = (x(&players[0].0), x(&players[1].0))
        {
            apart.push((near - far).abs());
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    // It moves 100 studs a second: a clock late by the trip had it 15 off.
    // (The middle one: a busy computer can be late now and then.)
    apart.sort_by(f32::total_cmp);
    let usual = apart[apart.len() / 2];
    assert!(usual < 6.0, "the boss is {usual} studs apart");
}

#[test]
fn a_local_copy_held_by_its_joints_stays_up_on_a_joined_computer() {
    let mut tree = game();
    let scripts = tree.starter_scripts(ClassKind::StarterPlayerScripts).unwrap();
    code(
        &mut tree,
        ClassKind::LocalScript,
        scripts,
        "Actor",
        r#"
        local model = Instance.new("Model")
        local root = Instance.new("Part")
        root.Name = "HumanoidRootPart"
        root.Anchored = true
        root.CFrame = CFrame.new(0, 3, 0)
        root.Parent = model
        local torso = Instance.new("Part")
        torso.Name = "Torso"
        torso.CanCollide = false
        torso.Parent = model
        local joint = Instance.new("Motor6D")
        joint.Part0, joint.Part1 = root, torso
        joint.Parent = root
        model.Parent = workspace
        task.wait(1)
        print(("torso at %.1f"):format(torso.Position.Y))
        "#,
    );
    let tree = Rc::new(RefCell::new(tree));
    let mut host = PlaySession::host(tree, 0, None, true).unwrap();
    let port = host.host_address().unwrap().port();
    let mut guest =
        PlaySession::join(Rc::new(RefCell::new(InstanceTree::new())), &format!("127.0.0.1:{port}"), "Bea")
            .unwrap();
    let mut log = Vec::new();
    for _ in 0..600 {
        host.step(DT, CharacterInput::default());
        guest.step(DT, CharacterInput::default());
        log.extend(printed(&mut guest));
        if log.iter().any(|l| l.starts_with("torso at")) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert!(log.contains(&"torso at 3.0".to_owned()), "{log:?}");
}

#[test]
fn a_crown_the_host_welds_to_a_joined_players_head_goes_with_them() {
    let mut tree = game();
    let sss = tree.service(ClassKind::ServerScriptService).unwrap();
    code(
        &mut tree,
        ClassKind::Script,
        sss,
        "Crown",
        r#"
        game.Players.PlayerAdded:Connect(function(player)
            local char = player.Character or player.CharacterAdded:Wait()
            local head = char:WaitForChild("Head")
            task.wait(1)
            local crown = Instance.new("Model")
            crown.Name = "KingCrown"
            local ring = Instance.new("Part")
            ring.Name = "Ring"
            ring.Size = Vector3.new(3, 1, 3)
            ring.Parent = crown
            local jewel = Instance.new("Part")
            jewel.Name = "Jewel"
            jewel.Size = Vector3.new(0.5, 0.5, 0.5)
            jewel.Parent = crown
            crown.PrimaryPart = ring
            crown:PivotTo(head.CFrame * CFrame.new(0, 1, 0))
            jewel.CFrame = ring.CFrame * CFrame.new(0, 0.75, 0)
            for _, p in ipairs({ ring, jewel }) do
                p.CanCollide, p.CanTouch, p.CanQuery = false, false, false
                p.Massless = true
            end
            local w = Instance.new("WeldConstraint")
            w.Part0, w.Part1 = ring, jewel
            w.Parent = jewel
            local w2 = Instance.new("WeldConstraint")
            w2.Part0, w2.Part1 = head, ring
            w2.Parent = ring
            crown.Parent = char
        end)
        "#,
    );
    let tree = Rc::new(RefCell::new(tree));
    let mut host = PlaySession::host(tree, 0, None, true).unwrap();
    let port = host.host_address().unwrap().port();
    let mut guest =
        PlaySession::join(Rc::new(RefCell::new(InstanceTree::new())), &format!("127.0.0.1:{port}"), "Bea")
            .unwrap();
    let crown = |g: &PlaySession| {
        let c = g.character()?;
        let t = g.runtime().tree().borrow();
        let k = t.find_first_child(c.model, "KingCrown").ok()??;
        let ring = t.find_first_child(k, "Ring").ok()??;
        let head = t.find_first_child(c.model, "Head").ok()??;
        Some((t.get_vec3(head, Property::Position)?, t.get_vec3(ring, Property::Position)?))
    };
    until(&mut host, &mut guest, CharacterInput::default(), |_, g| crown(g).is_some());
    let (start, _) = crown(&guest).unwrap();
    let walk = CharacterInput { move_dir: Vec3::new(0.0, 0.0, 1.0), ..CharacterInput::default() };
    until(&mut host, &mut guest, walk, |_, g| crown(g).is_some_and(|(h, _)| h.z > start.z + 15.0));
    let (h, r) = crown(&guest).unwrap();
    let gap = r - h;
    assert!(gap.x.abs() < 0.3 && (gap.y - 1.0).abs() < 0.3 && gap.z.abs() < 0.3, "head {h:?} crown {r:?}");
}

fn ball_game(script: &str) -> InstanceTree {
    let mut tree = InstanceTree::new();
    block(&mut tree, "Floor", Vec3::new(0.0, -0.5, 0.0), Vec3::new(200.0, 1.0, 200.0));
    let ws = tree.workspace();
    let spawn = add(&mut tree, ClassKind::SpawnLocation, ws, "Spawn");
    tree.set(spawn, Property::Size, PropertyValue::Vec3(Vec3::new(6.0, 1.0, 6.0))).unwrap();
    tree.set(spawn, Property::Position, PropertyValue::Vec3(Vec3::new(0.0, 0.5, 0.0))).unwrap();
    let ball = block(&mut tree, "Ball", Vec3::new(8.0, 1.0, 0.0), Vec3::new(2.0, 2.0, 2.0));
    tree.set(ball, Property::Anchored, PropertyValue::Bool(false)).unwrap();
    let sss = tree.service(ClassKind::ServerScriptService).unwrap();
    code(&mut tree, ClassKind::Script, sss, "Owner", script);
    tree
}

fn ball(session: &PlaySession) -> (Vec3, Option<PropertyValue>) {
    let t = session.runtime().tree().borrow();
    let b = t.find_first_child(t.workspace(), "Ball").unwrap().unwrap();
    (t.get_vec3(b, Property::Position).unwrap(), t.get_attribute(b, "Owner").ok().flatten())
}

const WATCH_OWNER: &str = r#"
    while true do
        task.wait(0.1)
        local owner = workspace.Ball:GetNetworkOwner()
        workspace.Ball:SetAttribute("Owner", owner and owner.Name or "server")
    end
"#;

#[test]
fn the_nearest_player_moves_a_loose_part_and_the_host_follows() {
    let tree = Rc::new(RefCell::new(ball_game(WATCH_OWNER)));
    let mut host = PlaySession::host(tree, 0, None, false).unwrap();
    let port = host.host_address().unwrap().port();
    let mut guest =
        PlaySession::join(Rc::new(RefCell::new(InstanceTree::new())), &format!("127.0.0.1:{port}"), "Bea")
            .unwrap();
    until(&mut host, &mut guest, CharacterInput::default(), |h, _| {
        ball(h).1 == Some(PropertyValue::String("Bea".into()))
    });
    let walk = CharacterInput { move_dir: Vec3::new(1.0, 0.0, 0.0), ..CharacterInput::default() };
    until(&mut host, &mut guest, walk, |h, g| ball(g).0.x > 12.0 && ball(h).0.x > 12.0);
    let (on_guest, on_host) = (ball(&guest).0, ball(&host).0);
    assert!((on_guest - on_host).length() < 6.0, "{on_guest:?} {on_host:?}");
}

#[test]
fn a_script_can_keep_a_part_on_the_server() {
    let script = format!("workspace.Ball:SetNetworkOwner(nil)\n{WATCH_OWNER}");
    let tree = Rc::new(RefCell::new(ball_game(&script)));
    let mut host = PlaySession::host(tree, 0, None, false).unwrap();
    let port = host.host_address().unwrap().port();
    let mut guest =
        PlaySession::join(Rc::new(RefCell::new(InstanceTree::new())), &format!("127.0.0.1:{port}"), "Bea")
            .unwrap();
    until(&mut host, &mut guest, CharacterInput::default(), |h, g| {
        g.character().is_some() && ball(h).1.is_some()
    });
    for _ in 0..60 {
        host.step(DT, CharacterInput::default());
        guest.step(DT, CharacterInput::default());
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert_eq!(ball(&host).1, Some(PropertyValue::String("server".into())));
}

#[test]
fn a_part_the_host_moves_once_is_where_the_host_put_it_for_local_scripts() {
    let mut tree = InstanceTree::new();
    block(&mut tree, "Floor", Vec3::new(0.0, -0.5, 0.0), Vec3::new(200.0, 1.0, 200.0));
    let sss = tree.service(ClassKind::ServerScriptService).unwrap();
    code(
        &mut tree,
        ClassKind::Script,
        sss,
        "Build",
        r#"
        game.Players.PlayerAdded:Connect(function(player)
            if player.Name ~= "Bea" then return end
            task.wait(1)
            local arm = Instance.new("Part")
            arm.Name = "Arm"
            arm.Anchored = true
            arm.Position = Vector3.new(20, 5, 0)
            arm.Parent = workspace
            task.wait(1)
            arm.Position = Vector3.new(22, 3, 0)
        end)
        "#,
    );
    let scripts = tree.starter_scripts(ClassKind::StarterPlayerScripts).unwrap();
    code(
        &mut tree,
        ClassKind::LocalScript,
        scripts,
        "Watch",
        r#"
        local arm = workspace:WaitForChild("Arm")
        arm:GetPropertyChangedSignal("Position"):Wait()
        print(("arm at %.2f %.2f"):format(arm.Position.X, arm.Position.Y))
        "#,
    );
    let mut host = PlaySession::host(Rc::new(RefCell::new(tree)), 0, None, true).unwrap();
    let port = host.host_address().unwrap().port();
    let mut guest =
        PlaySession::join(Rc::new(RefCell::new(InstanceTree::new())), &format!("127.0.0.1:{port}"), "Bea")
            .unwrap();
    let mut seen = Vec::new();
    for _ in 0..600 {
        host.step(DT, CharacterInput::default());
        guest.step(DT, CharacterInput::default());
        seen.extend(printed(&mut guest).into_iter().filter(|t| t.starts_with("arm at")));
        if !seen.is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert_eq!(seen, ["arm at 22.00 3.00"]);
}

/// A host that falls behind plays its steps in bursts to catch up: a
/// character it moves still glides on a joined computer, never jumping.
#[test]
fn characters_glide_when_the_host_steps_in_bursts() {
    let mut tree = game();
    let sss = tree.service(ClassKind::ServerScriptService).unwrap();
    code(
        &mut tree,
        ClassKind::Script,
        sss,
        "Walker",
        r#"
        local model = Instance.new("Model")
        model.Name = "Walker"
        local root = Instance.new("Part")
        root.Name = "HumanoidRootPart"
        root.Size = Vector3.new(1, 1, 0.5)
        root.Position = Vector3.new(30, 2, 0)
        root.Parent = model
        local humanoid = Instance.new("Humanoid")
        humanoid.WalkSpeed = 16
        humanoid.Parent = model
        model.PrimaryPart = root
        model.Parent = workspace
        while true do
            humanoid:MoveTo(Vector3.new(30, 1, 40))
            humanoid.MoveToFinished:Wait()
            humanoid:MoveTo(Vector3.new(30, 1, -40))
            humanoid.MoveToFinished:Wait()
        end
        "#,
    );
    let mut host = PlaySession::host(Rc::new(RefCell::new(tree)), 0, None, false).unwrap();
    let port = host.host_address().unwrap().port();
    let mut guest =
        PlaySession::join(Rc::new(RefCell::new(InstanceTree::new())), &format!("127.0.0.1:{port}"), "Bo")
            .unwrap();
    let begin = std::time::Instant::now();
    let mut seen = Vec::new();
    for frame in 0..360u32 {
        let due = begin + std::time::Duration::from_secs_f32(frame as f32 * DT);
        if let Some(wait) = due.checked_duration_since(std::time::Instant::now()) {
            std::thread::sleep(wait);
        }
        if frame % 6 == 0 {
            for _ in 0..6 {
                host.step(DT, CharacterInput::default());
            }
        }
        guest.step(DT, CharacterInput::default());
        let tree = guest.runtime().tree().borrow();
        let root = tree
            .find_first_child(tree.workspace(), "Walker")
            .ok()
            .flatten()
            .and_then(|m| tree.find_first_child(m, "HumanoidRootPart").ok().flatten());
        seen.push(root.and_then(|r| tree.get_vec3(r, Property::Position)));
    }
    let steps: Vec<f32> = seen[120..]
        .windows(2)
        .filter_map(|w| Some(Vec3::new(w[1]?.x - w[0]?.x, 0.0, w[1]?.z - w[0]?.z).length()))
        .collect();
    assert!(steps.len() > 200, "the walker never arrived");
    let most = steps.iter().copied().fold(0.0, f32::max);
    assert!(most < 16.0 * DT * 2.0, "jumped {most} studs in a frame");
}

#[test]
fn a_joined_players_local_script_walks_them_with_move_to() {
    let mut tree = game();
    let scripts = tree.starter_scripts(ClassKind::StarterPlayerScripts).unwrap();
    code(
        &mut tree,
        ClassKind::LocalScript,
        scripts,
        "Walk",
        r#"
        local char = game.Players.LocalPlayer.Character or game.Players.LocalPlayer.CharacterAdded:Wait()
        local hum = char:WaitForChild("Humanoid")
        task.wait(1)
        local root = char.HumanoidRootPart
        hum:MoveTo(root.Position + Vector3.new(0, 0, 12))
        local reached = hum.MoveToFinished:Wait()
        local look = root.CFrame.LookVector
        print(("walked %s %.1f"):format(tostring(reached), look.Z))
        "#,
    );
    let mut host = PlaySession::host(Rc::new(RefCell::new(tree)), 0, None, false).unwrap();
    let port = host.host_address().unwrap().port();
    let mut guest =
        PlaySession::join(Rc::new(RefCell::new(InstanceTree::new())), &format!("127.0.0.1:{port}"), "Bea")
            .unwrap();
    let mut seen = Vec::new();
    for _ in 0..900 {
        host.step(DT, CharacterInput::default());
        guest.step(DT, CharacterInput::default());
        seen.extend(printed(&mut guest).into_iter().filter(|t| t.starts_with("walked")));
        if !seen.is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert_eq!(seen, ["walked true 1.0"]);
}

/// Where `name` sits from the guest's own root, on the guest's computer.
fn from_root(g: &PlaySession, name: &str) -> Option<Vec3> {
    let c = g.character()?;
    let t = g.runtime().tree().borrow();
    let part = t.descendants_of_class(t.workspace(), ClassKind::Part);
    let part = part.into_iter().find(|p| t.name(*p) == Ok(name))?;
    Some(t.get_vec3(part, Property::Position)? - t.get_vec3(c.root, Property::Position)?)
}

#[test]
fn what_the_host_welds_to_a_walking_player_stays_with_them() {
    let mut tree = game();
    let sss = tree.service(ClassKind::ServerScriptService).unwrap();
    code(
        &mut tree,
        ClassKind::Script,
        sss,
        "Welder",
        r#"
        game.Players.PlayerAdded:Connect(function(player)
            if player.Name ~= "Bea" then return end
            local char = player.Character or player.CharacterAdded:Wait()
            local root = char:WaitForChild("HumanoidRootPart")
            local start = root.Position
            repeat task.wait() until (root.Position - start).Magnitude > 3
            local function on(name, parent, offset)
                local p = Instance.new("Part")
                p.Name = name
                p.Size = Vector3.new(1, 1, 1)
                p.CFrame = root.CFrame * offset
                p.Parent = parent
                local w = Instance.new("WeldConstraint")
                w.Part0, w.Part1 = root, p
                w.Parent = p
                return w
            end
            on("Pack", char, CFrame.new(0, 4, 0))
            local w = on("Pet", workspace, CFrame.new(0, 6, 0))
            repeat task.wait() until (root.Position - start).Magnitude > 20
            w:Destroy()
            for _, p in workspace:GetChildren() do
                if p.Name == "Pet" then
                    p.Anchored = true
                    p.Position = Vector3.new(0, 50, 0)
                end
            end
        end)
        "#,
    );
    let mut host = PlaySession::host(Rc::new(RefCell::new(tree)), 0, None, true).unwrap();
    let port = host.host_address().unwrap().port();
    let mut guest =
        PlaySession::join(Rc::new(RefCell::new(InstanceTree::new())), &format!("127.0.0.1:{port}"), "Bea")
            .unwrap();
    until(&mut host, &mut guest, CharacterInput::default(), |_, g| g.character().is_some());
    let walk = CharacterInput { move_dir: Vec3::new(0.0, 0.0, 1.0), ..CharacterInput::default() };
    until(&mut host, &mut guest, walk, |_, g| {
        from_root(g, "Pet").is_some() && from_root(g, "Pack").is_some()
    });
    let mut seen = Vec::new();
    for i in 0..40 {
        host.step(DT, CharacterInput::default());
        guest.step(DT, walk);
        std::thread::sleep(std::time::Duration::from_millis(5));
        if i >= 10 {
            seen.push((from_root(&guest, "Pack").unwrap(), from_root(&guest, "Pet").unwrap()));
        }
    }
    for (pack, pet) in &seen {
        assert!((*pack - Vec3::new(0.0, 4.0, 0.0)).length() < 0.06, "{seen:?}");
        assert!((*pet - Vec3::new(0.0, 6.0, 0.0)).length() < 0.06, "{seen:?}");
    }
    until(&mut host, &mut guest, walk, |_, g| {
        let y = g.character().and_then(|c| g.runtime().tree().borrow().get_vec3(c.root, Property::Position));
        from_root(g, "Pet").zip(y).is_some_and(|(p, at)| (p + at - Vec3::new(0.0, 50.0, 0.0)).length() < 0.1)
    });
}

#[test]
fn a_joined_player_rides_conveyors_and_the_hosts_platforms() {
    for (name, make) in [
        (
            "belt",
            "local b = workspace.Ball b.Anchored = true b.Size = Vector3.new(180, 1, 20)
            b.CFrame = CFrame.new(0, 0.5, 0) b.AssemblyLinearVelocity = Vector3.new(6, 0, 0)",
        ),
        (
            "platform",
            "local b = workspace.Ball b.Size = Vector3.new(20, 1, 20) b.CFrame = CFrame.new(0, 2, 0)
            b.Massless = false b:SetNetworkOwner(nil)
            local a = Instance.new('Attachment', b)
            local v = Instance.new('LinearVelocity') v.Attachment0 = a v.MaxForce = 1e9
            v.VectorVelocity = Vector3.new(0, 0, 0) v.Parent = b
            local o = Instance.new('AlignOrientation') o.Attachment0 = a o.RigidityEnabled = true
            o.Mode = Enum.OrientationAlignmentMode.OneAttachment o.Parent = b
            task.wait(1.5) v.VectorVelocity = Vector3.new(6, 0, 0)",
        ),
    ] {
        let script = format!(
            "game.Players.PlayerAdded:Connect(function(p)
                if p.Name ~= 'Bea' then return end
                p.CharacterAdded:Connect(function(c)
                    {make}
                end)
            end)"
        );
        let mut tree = ball_game(&script);
        let spawn = tree.find_first_child(tree.workspace(), "Spawn").unwrap().unwrap();
        tree.set(spawn, Property::Size, PropertyValue::Vec3(Vec3::new(2.0, 0.2, 2.0))).unwrap();
        tree.set(spawn, Property::Position, PropertyValue::Vec3(Vec3::new(0.0, 6.0, 0.0))).unwrap();
        tree.set(spawn, Property::CanCollide, PropertyValue::Bool(false)).unwrap();
        let mut host = PlaySession::host(Rc::new(RefCell::new(tree)), 0, None, false).unwrap();
        let port = host.host_address().unwrap().port();
        let mut guest = PlaySession::join(
            Rc::new(RefCell::new(InstanceTree::new())),
            &format!("127.0.0.1:{port}"),
            "Bea",
        )
        .unwrap();
        let x = |s: &PlaySession| {
            let c = s.character()?;
            Some(s.runtime().tree().borrow().get_vec3(c.root, Property::Position)?.x)
        };
        until(&mut host, &mut guest, CharacterInput::default(), |_, g| x(g).is_some_and(|x| x > 6.0));
        let from = x(&guest).unwrap();
        for _ in 0..60 {
            host.step(DT, CharacterInput::default());
            guest.step(DT, CharacterInput::default());
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let went = x(&guest).unwrap() - from;
        assert!((4.5..7.5).contains(&went), "{name}: {went}");
        let on_host = {
            let t = host.runtime().tree().borrow();
            let model = t.get_ref(host.players()[0], Property::Character).unwrap();
            let root = t.find_first_child(model, "HumanoidRootPart").unwrap().unwrap();
            t.get_vec3(root, Property::Position).unwrap().x
        };
        assert!((on_host - x(&guest).unwrap()).abs() < 3.0, "{name}: the host has them at {on_host}");
    }
}

/// How far a character's right hand is above its torso, on the host and on
/// the computer of the player it belongs to.
fn hand_heights(host: &PlaySession, guest: &PlaySession) -> [f32; 2] {
    let own = guest.character().unwrap().limbs;
    let guests = {
        let t = guest.runtime().tree().borrow();
        let y = |id| t.get_vec3(id, Property::Position).unwrap().y;
        y(own.right_arm) - y(own.torso)
    };
    let t = host.runtime().tree().borrow();
    let model = t.get_ref(host.players()[1], Property::Character).unwrap();
    let y = |name| {
        let part = t.find_first_child(model, name).unwrap().unwrap();
        t.get_vec3(part, Property::Position).unwrap().y
    };
    [y("Right Arm") - y("Torso"), guests]
}

#[test]
fn a_joined_player_standing_still_has_its_arms_down_for_everyone() {
    let mut host = PlaySession::host(Rc::new(RefCell::new(game())), 0, None, true).unwrap();
    let address = format!("127.0.0.1:{}", host.host_address().unwrap().port());
    let mut guest = PlaySession::join(Rc::new(RefCell::new(InstanceTree::new())), &address, "Bea").unwrap();
    until(&mut host, &mut guest, CharacterInput::default(), |_, guest| guest.character().is_some());
    let steps = |host: &mut PlaySession, guest: &mut PlaySession, n: usize, input: CharacterInput| {
        for _ in 0..n {
            host.step(DT, CharacterInput::default());
            guest.step(DT, input);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    };
    steps(&mut host, &mut guest, 180, CharacterInput::default());
    let [there, here] = hand_heights(&host, &guest);
    assert!(there < 0.5 && (there - here).abs() < 0.2, "standing: {there} on the host, {here} at home");
    host.runtime()
        .run(
            "t",
            r#"
            local h = game.Players.Bea.Character.Humanoid
            print("floor", h.FloorMaterial.Name, h:GetState().Name)
            "#,
        )
        .unwrap();
    steps(&mut host, &mut guest, 1, CharacterInput::default());
    let lines = printed(&mut host);
    assert!(lines.iter().any(|l| l == "floor Plastic Running"), "{lines:?}");

    // A jump still throws them up, and landing brings them down again.
    guest.step(DT, CharacterInput { jump: true, ..Default::default() });
    let mut most = f32::MIN;
    for _ in 0..40 {
        steps(&mut host, &mut guest, 1, CharacterInput::default());
        most = most.max(hand_heights(&host, &guest)[0]);
    }
    assert!(most > there + 1.0, "jumping: {most}, standing: {there}");
    steps(&mut host, &mut guest, 120, CharacterInput::default());
    let landed = hand_heights(&host, &guest)[0];
    assert!((landed - there).abs() < 0.2, "landed: {landed}, standing: {there}");
}

#[test]
fn a_joined_players_click_reaches_its_own_scripts_and_the_hosts() {
    let mut tree = game();
    let ws = tree.workspace();
    let chest = tree.create(ClassKind::Part, "Chest").unwrap();
    tree.set(chest, Property::Anchored, PropertyValue::Bool(true)).unwrap();
    tree.set(chest, Property::Position, PropertyValue::Vec3(Vec3::new(0.0, 4.0, 6.0))).unwrap();
    tree.set_parent(chest, Some(ws)).unwrap();
    let detector = tree.create(ClassKind::ClickDetector, "ClickDetector").unwrap();
    tree.set(detector, Property::MaxActivationDistance, PropertyValue::Number(500.0)).unwrap();
    tree.set_parent(detector, Some(chest)).unwrap();
    let mut host = PlaySession::host(Rc::new(RefCell::new(tree)), 0, None, true).unwrap();
    let address = format!("127.0.0.1:{}", host.host_address().unwrap().port());
    let mut guest = PlaySession::join(Rc::new(RefCell::new(InstanceTree::new())), &address, "Bea").unwrap();
    until(&mut host, &mut guest, CharacterInput::default(), |_, guest| guest.character().is_some());
    for (session, at) in [(&host, "host"), (&guest, "home")] {
        let hear = format!(
            "workspace.Chest.ClickDetector.MouseClick:Connect(function(p) print('{at} heard', p.Name) end)"
        );
        session.runtime().run("t", &hear).unwrap();
    }
    let part = {
        let t = guest.runtime().tree().borrow();
        t.find_first_child(t.workspace(), "Chest").unwrap().unwrap()
    };
    assert!(guest.click_part(part));
    let (mut there, mut here) = (Vec::new(), Vec::new());
    for _ in 0..60 {
        host.step(DT, CharacterInput::default());
        guest.step(DT, CharacterInput::default());
        std::thread::sleep(std::time::Duration::from_millis(1));
        there.extend(printed(&mut host).into_iter().filter(|l| l.contains(" heard ")));
        here.extend(printed(&mut guest).into_iter().filter(|l| l.contains(" heard ")));
    }
    assert_eq!(there, ["host heard Bea"]);
    assert_eq!(here, ["home heard Bea"], "once, by its own scripts");
}

const RAFT: &str = r#"
    local raft = Instance.new("Part")
    raft.Name = "Raft"
    raft.Size = Vector3.new(14, 2, 14)
    raft.Position = Vector3.new(0, 60, 0)
    raft.Anchored = true
    raft.Parent = workspace
    local at = Instance.new("Attachment", raft)
    local move = Instance.new("LinearVelocity")
    move.Attachment0 = at
    move.MaxForce = math.huge
    move.VectorVelocity = Vector3.zero
    move.Parent = raft
    local turn = Instance.new("AngularVelocity")
    turn.Attachment0 = at
    turn.MaxTorque = math.huge
    turn.AngularVelocity = Vector3.zero
    turn.Parent = raft
    game.Players.PlayerAdded:Connect(function(player)
        local char = player.Character or player.CharacterAdded:Wait()
        task.wait(0.3)
        char:PivotTo(CFrame.new(3, 64.5, 0))
        task.wait(0.7)
        raft.Anchored = false
        raft:SetNetworkOwner(nil)
        raft:SetAttribute("Going", true)
        GO
    end)
"#;

/// Rides the raft for `seconds`: where the guest was on it after each step, and how far it went.
fn ride(go: &str, seconds: f32) -> (Vec<Vec3>, Vec3, PlaySession, PlaySession) {
    let mut tree = InstanceTree::new();
    block(&mut tree, "Floor", Vec3::new(0.0, -0.5, 0.0), Vec3::new(200.0, 1.0, 200.0));
    let sss = tree.service(ClassKind::ServerScriptService).unwrap();
    code(&mut tree, ClassKind::Script, sss, "Raft", &RAFT.replace("GO", go));
    let mut host = PlaySession::host(Rc::new(RefCell::new(tree)), 0, None, false).unwrap();
    let port = host.host_address().unwrap().port();
    let mut guest =
        PlaySession::join(Rc::new(RefCell::new(InstanceTree::new())), &format!("127.0.0.1:{port}"), "Bea")
            .unwrap();
    let raft = |s: &PlaySession| {
        let t = s.runtime().tree().borrow();
        let raft = t.find_first_child(t.workspace(), "Raft").ok().flatten()?;
        let going = t.get_attribute(raft, "Going").ok().flatten().is_some();
        let turn = playlibre_instance::Rotation::from_orientation(t.get_vec3(raft, Property::Orientation)?);
        Some((t.get_vec3(raft, Property::Position)?, turn, going))
    };
    until(&mut host, &mut guest, CharacterInput::default(), |_, g| {
        std::thread::sleep(std::time::Duration::from_millis(10));
        raft(g).is_some_and(|r| r.2) && g.character().is_some()
    });
    let began = raft(&guest).unwrap().0;
    let mut spots = Vec::new();
    for _ in 0..(seconds / DT) as usize {
        host.step(DT, CharacterInput::default());
        guest.step(DT, CharacterInput::default());
        std::thread::sleep(std::time::Duration::from_millis(15));
        let (at, turn, _) = raft(&guest).unwrap();
        let c = guest.character().unwrap();
        let root = guest.runtime().tree().borrow().get_vec3(c.root, Property::Position).unwrap();
        spots.push(turn.transpose().apply(root - at));
    }
    let went = raft(&guest).unwrap().0 - began;
    (spots, went, host, guest)
}

fn from_raft(s: &PlaySession) -> Option<Vec3> {
    let t = s.runtime().tree().borrow();
    let raft = t.find_first_child(t.workspace(), "Raft").ok().flatten()?;
    let parts = t.descendants_of_class(t.workspace(), ClassKind::Part);
    let root = parts.into_iter().find(|p| t.name(*p) == Ok("HumanoidRootPart"))?;
    Some(t.get_vec3(root, Property::Position)? - t.get_vec3(raft, Property::Position)?)
}

fn furthest(spots: &[Vec3]) -> f32 {
    // (They slip a little as it sets off.)
    let spots = &spots[30..];
    spots.iter().map(|s| (*s - spots[0]).length()).fold(0.0, f32::max)
}

#[test]
fn a_joined_player_goes_along_with_a_moving_platform() {
    for (velocity, far) in [("30, 0, 0", 90.0), ("0, 12, 0", 36.0), ("8, -12, 0", 40.0)] {
        let (spots, went, host, guest) = ride(&format!("move.VectorVelocity = Vector3.new({velocity})"), 4.0);
        assert!(went.length() > far, "{velocity}: the raft went {went:?}");
        assert!(furthest(&spots) < 0.3, "{velocity}: slid {} {spots:?}", furthest(&spots));
        // The host has them on the same spot, though the guest sees the raft late.
        let [here, there] = [&guest, &host].map(|s| from_raft(s).unwrap());
        assert!((here - there).length() < 0.5, "{velocity}: {here:?} on the host {there:?}");
    }
}

#[test]
fn a_joined_player_goes_round_with_a_turning_platform() {
    let (spots, ..) = ride("turn.AngularVelocity = Vector3.new(0, 2, 0)", 4.0);
    assert!(furthest(&spots) < 0.3, "slid {} {spots:?}", furthest(&spots));
}

#[test]
fn the_host_lets_a_joined_player_ride_a_fast_platform() {
    let (spots, went, host, guest) =
        ride("for v = 1, 240, 2 do move.VectorVelocity = Vector3.new(v, 0, 0) task.wait() end", 6.0);
    assert!(went.x > 600.0, "{went:?}");
    assert!(furthest(&spots) < 0.5, "slid {} {spots:?}", furthest(&spots));
    let [here, there] = [&guest, &host].map(|s| from_raft(s).unwrap());
    assert!((here - there).length() < 0.5, "{here:?} on the host {there:?}");
}

#[test]
fn a_local_script_makes_an_anchored_part_a_conveyor_for_its_player() {
    let mut tree = InstanceTree::new();
    block(&mut tree, "Floor", Vec3::new(0.0, -0.5, 0.0), Vec3::new(400.0, 1.0, 400.0));
    let scripts = tree.starter_scripts(ClassKind::StarterPlayerScripts).unwrap();
    code(
        &mut tree,
        ClassKind::LocalScript,
        scripts,
        "Belt",
        r#"
        local floor = workspace:WaitForChild("Floor")
        local char = game.Players.LocalPlayer.Character or game.Players.LocalPlayer.CharacterAdded:Wait()
        local root = char:WaitForChild("HumanoidRootPart")
        task.wait(1)
        floor.AssemblyLinearVelocity = Vector3.new(10, 0, 0)
        task.wait(0.5)
        local from = root.Position.X
        task.wait(1)
        print(("carried %d at %d"):format(math.round((root.Position.X - from) / 2), floor.AssemblyLinearVelocity.X))
        floor.AssemblyLinearVelocity = Vector3.zero
        task.wait(0.5)
        from = root.Position.X
        task.wait(0.5)
        print(("carried %d"):format(math.round(root.Position.X - from)))
        "#,
    );
    let mut host = PlaySession::host(Rc::new(RefCell::new(tree)), 0, None, false).unwrap();
    let port = host.host_address().unwrap().port();
    let mut guest =
        PlaySession::join(Rc::new(RefCell::new(InstanceTree::new())), &format!("127.0.0.1:{port}"), "Bea")
            .unwrap();
    let mut seen = Vec::new();
    for _ in 0..900 {
        host.step(DT, CharacterInput::default());
        guest.step(DT, CharacterInput::default());
        seen.extend(printed(&mut guest).into_iter().filter(|t| t.starts_with("carried")));
        if seen.len() == 2 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert_eq!(seen, ["carried 5 at 10", "carried 0"]);
}

#[test]
fn a_joined_player_hears_the_hosts_sounds_and_groups() {
    let mut tree = game();
    let sss = tree.service(ClassKind::ServerScriptService).unwrap();
    code(
        &mut tree,
        ClassKind::Script,
        sss,
        "Music",
        r#"
        local group = Instance.new("SoundGroup")
        group.Name = "Quiet"
        group.Volume = 0.25
        group.Parent = game:GetService("SoundService")
        local sound = Instance.new("Sound")
        sound.Name = "Song"
        sound.SoundId = "playlibre://chime"
        sound.Volume = 1
        sound.SoundGroup = group
        sound.Parent = workspace
        workspace.Lamp:GetAttributeChangedSignal("Lit"):Connect(function()
            sound:Play()
            task.wait(0.5)
            sound:Play()
        end)
        "#,
    );
    let mut host = PlaySession::host(Rc::new(RefCell::new(tree)), 0, None, false).unwrap();
    let port = host.host_address().unwrap().port();
    let mut guest =
        PlaySession::join(Rc::new(RefCell::new(InstanceTree::new())), &format!("127.0.0.1:{port}"), "Ann")
            .unwrap();
    let mut starts = 0;
    until(&mut host, &mut guest, CharacterInput::default(), |_, guest| {
        find(guest, |t| t.workspace(), "Song").is_some()
    });
    for _ in 0..600 {
        host.step(DT, CharacterInput::default());
        guest.step(DT, CharacterInput::default());
        starts += guest.take_sound_restarts().len();
        if starts >= 2 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert_eq!(starts, 2);
    let song = find(&guest, |t| t.workspace(), "Song").unwrap();
    let heard = playlibre_engine::sounds::audible_sounds(&guest.runtime().tree().borrow(), None);
    let (_, state) = heard.iter().find(|(id, _)| *id == song).unwrap();
    assert!(state.playing);
    assert!((state.volume - 0.25).abs() < 1e-6, "{}", state.volume);
}

#[test]
fn what_a_guests_event_changes_is_heard_while_others_move() {
    let mut tree = game();
    let sss = tree.service(ClassKind::ServerScriptService).unwrap();
    code(
        &mut tree,
        ClassKind::Script,
        sss,
        "Mine",
        r#"
        local npc = Instance.new("Model")
        npc.Name = "Walker"
        local root = Instance.new("Part")
        root.Name = "HumanoidRootPart"
        root.Anchored = true
        root.Parent = npc
        Instance.new("Humanoid").Parent = npc
        npc.Parent = workspace
        game:GetService("RunService").Heartbeat:Connect(function(dt)
            root.Position += Vector3.new(dt * 5, 0, 0)
        end)
        local lamp = workspace.Lamp
        lamp:SetAttribute("Left", 40)
        lamp:GetAttributeChangedSignal("Left"):Connect(function()
            lamp.Size = Vector3.one * (1 + lamp:GetAttribute("Left"))
            print("heard " .. lamp:GetAttribute("Left"))
        end)
        local mine = Instance.new("RemoteEvent")
        mine.Name = "Mine"
        mine.OnServerEvent:Connect(function()
            lamp:SetAttribute("Left", lamp:GetAttribute("Left") - 1)
        end)
        mine.Parent = game.ReplicatedStorage
        "#,
    );
    let starter = tree.service(ClassKind::StarterGui).unwrap();
    let screen = add(&mut tree, ClassKind::ScreenGui, starter, "Miner");
    code(
        &mut tree,
        ClassKind::LocalScript,
        screen,
        "Miner",
        r#"
        local mine = game.ReplicatedStorage:WaitForChild("Mine")
        for _ = 1, 40 do
            task.wait(0.05)
            mine:FireServer()
        end
        "#,
    );
    let mut host = PlaySession::host(Rc::new(RefCell::new(tree)), 0, None, false).unwrap();
    let port = host.host_address().unwrap().port();
    let mut guest =
        PlaySession::join(Rc::new(RefCell::new(InstanceTree::new())), &format!("127.0.0.1:{port}"), "Miner")
            .unwrap();
    let ws = |t: &InstanceTree| t.workspace();
    until(&mut host, &mut guest, CharacterInput::default(), |h, g| {
        [h, g].into_iter().all(|s| {
            let Some(lamp) = find(s, ws, "Lamp") else { return false };
            let tree = s.runtime().tree().borrow();
            tree.get_attribute(lamp, "Left") == Ok(Some(PropertyValue::Number(0.0)))
                && tree.get_vec3(lamp, Property::Size) == Some(Vec3::new(1.0, 1.0, 1.0))
        })
    });
    let heard = printed(&mut host).iter().filter(|l| l.starts_with("heard ")).count();
    assert_eq!(heard, 40);
}

/// How high the host has the guest's right hand over its shoulder.
fn host_sees_hand(host: &PlaySession) -> Option<f32> {
    use playlibre_instance::Rotation;
    let t = host.runtime().tree().borrow();
    let m = t.get_ref(*host.players().get(1)?, Property::Character)?;
    let arm = t.find_first_child(m, "Right Arm").ok()??;
    let turn = Rotation::from_orientation(t.get_vec3(arm, Property::Orientation)?);
    Some(turn.apply(Vec3::new(0.0, -1.0, 0.0)).y)
}

#[test]
fn a_joined_player_standing_still_has_their_arms_down() {
    let tree = Rc::new(RefCell::new(game()));
    let mut host = PlaySession::host(tree, 0, None, true).unwrap();
    let port = host.host_address().unwrap().port();
    let mut guest =
        PlaySession::join(Rc::new(RefCell::new(InstanceTree::new())), &format!("127.0.0.1:{port}"), "Bea")
            .unwrap();
    let idle = CharacterInput::default();
    until(&mut host, &mut guest, idle, |h, g| g.character().is_some() && host_sees(h).is_some());
    let settle = |host: &mut PlaySession, guest: &mut PlaySession| {
        for _ in 0..90 {
            host.step(DT, idle);
            guest.step(DT, idle);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    };
    settle(&mut host, &mut guest);
    let hand = host_sees_hand(&host).unwrap();
    assert!(hand < -0.9, "{hand}");
    until(&mut host, &mut guest, CharacterInput { jump: true, ..idle }, |h, _| {
        host_sees_hand(h).is_some_and(|y| y > 0.0)
    });
    settle(&mut host, &mut guest);
    let hand = host_sees_hand(&host).unwrap();
    assert!(hand < -0.9, "{hand}");
}
