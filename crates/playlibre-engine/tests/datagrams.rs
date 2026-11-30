//! The datagram lane beside a game's connection: moves and unreliable
//! events, over a real connection on this machine.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use playlibre_engine::{CharacterInput, PlaySession};
use playlibre_instance::{ClassKind, InstanceId, InstanceTree, Property, PropertyValue, Vec3};

const DT: f32 = 1.0 / 60.0;

fn add(tree: &mut InstanceTree, class: ClassKind, parent: InstanceId, name: &str) -> InstanceId {
    let id = tree.create(class, name).unwrap();
    tree.set_parent(id, Some(parent)).unwrap();
    id
}

fn code(tree: &mut InstanceTree, class: ClassKind, parent: InstanceId, name: &str, source: &str) {
    let id = add(tree, class, parent, name);
    tree.set(id, Property::Source, PropertyValue::String(source.into())).unwrap();
}

/// A floor, a spawn, a part a script slides along for two seconds, and an
/// `UnreliableRemoteEvent` the server answers.
fn game() -> InstanceTree {
    let mut tree = InstanceTree::new();
    let ws = tree.workspace();
    let floor = add(&mut tree, ClassKind::Part, ws, "Floor");
    tree.set(floor, Property::Position, PropertyValue::Vec3(Vec3::new(0.0, -0.5, 0.0))).unwrap();
    tree.set(floor, Property::Size, PropertyValue::Vec3(Vec3::new(200.0, 1.0, 200.0))).unwrap();
    tree.set(floor, Property::Anchored, PropertyValue::Bool(true)).unwrap();
    let spawn = add(&mut tree, ClassKind::SpawnLocation, ws, "Spawn");
    tree.set(spawn, Property::Position, PropertyValue::Vec3(Vec3::new(0.0, 0.5, 0.0))).unwrap();
    let slider = add(&mut tree, ClassKind::Part, ws, "Slider");
    tree.set(slider, Property::Position, PropertyValue::Vec3(Vec3::new(-20.0, 5.0, 10.0))).unwrap();
    tree.set(slider, Property::Anchored, PropertyValue::Bool(true)).unwrap();
    let sss = tree.service(ClassKind::ServerScriptService).unwrap();
    code(
        &mut tree,
        ClassKind::Script,
        sss,
        "Game",
        r#"
        local ping = Instance.new("UnreliableRemoteEvent")
        ping.Name = "Ping"
        ping.Parent = game.ReplicatedStorage
        ping.OnServerEvent:Connect(function(player, n)
            print("ping " .. tostring(n))
            ping:FireAllClients(n)
        end)
        game.ReplicatedStorage.ChildAdded:Wait()
        local slider = workspace.Slider
        for i = 1, 120 do
            slider.Position = slider.Position + Vector3.new(0.25, 0, 0)
            task.wait()
        end
        print("slider stopped at " .. slider.Position.X)
        "#,
    );
    let starter = tree.service(ClassKind::StarterGui).unwrap();
    let screen = add(&mut tree, ClassKind::ScreenGui, starter, "Hud");
    code(
        &mut tree,
        ClassKind::LocalScript,
        screen,
        "Pinger",
        r#"
        local ping = game.ReplicatedStorage:WaitForChild("Ping")
        ping.OnClientEvent:Connect(function(n)
            print("pong " .. tostring(n))
        end)
        ping:FireServer(string.rep("x", 2000))
        for i = 1, 600 do
            ping:FireServer(i)
            task.wait()
        end
        "#,
    );
    tree
}

fn printed(session: &mut PlaySession, into: &mut Vec<String>) {
    into.extend(session.take_log().into_iter().map(|l| l.text));
}

#[test]
fn moves_and_unreliable_events_take_the_datagram_lane() {
    let mut host = PlaySession::host(Rc::new(RefCell::new(game())), 0, None, false).unwrap();
    let port = host.host_address().unwrap().port();
    let mut guest =
        PlaySession::join(Rc::new(RefCell::new(InstanceTree::new())), &format!("127.0.0.1:{port}"), "Bea")
            .unwrap();
    let (mut host_log, mut guest_log) = (Vec::new(), Vec::new());
    let walk = CharacterInput { move_dir: Vec3::new(0.0, 0.0, 1.0), ..Default::default() };
    let start = Instant::now();
    let mut lane_seen = false;
    let mut walked_from = None;
    loop {
        assert!(start.elapsed() < Duration::from_secs(30), "gave up: host {host_log:?}\nguest {guest_log:?}");
        host.step(DT, CharacterInput::default());
        let input = if guest.character().is_some() { walk } else { CharacterInput::default() };
        guest.step(DT, input);
        printed(&mut host, &mut host_log);
        printed(&mut guest, &mut guest_log);
        lane_seen |= host.fast_lane() && guest.fast_lane();
        if walked_from.is_none()
            && let Some(at) = host_sees_guest(&host)
        {
            walked_from = Some(at);
        }
        let stopped = host_log.iter().any(|l| l.starts_with("slider stopped"));
        let pongs = guest_log.iter().filter(|l| l.starts_with("pong")).count();
        if lane_seen && stopped && pongs > 50 {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    // The payload over the limit was dropped, with a warning, and never reached the server.
    assert!(guest_log.iter().any(|l| l.contains("over the 1000-byte limit")), "{guest_log:?}");
    assert!(!host_log.iter().any(|l| l.starts_with("ping xx")), "{host_log:?}");
    // Moves of our character came by datagram, and the host followed them.
    let walked_to = host_sees_guest(&host).unwrap();
    assert!(walked_to.z > walked_from.unwrap().z + 3.0, "{walked_from:?} -> {walked_to:?}");

    // The slider's last move reaches the joined computer, however its
    // moves travelled, and it ends where the host has it.
    let end = Instant::now();
    loop {
        host.step(DT, CharacterInput::default());
        guest.step(DT, CharacterInput::default());
        let there = |s: &PlaySession| {
            let t = s.runtime().tree().borrow();
            let slider = t.find_first_child(t.workspace(), "Slider").ok().flatten()?;
            t.get_vec3(slider, Property::Position)
        };
        let (h, g) = (there(&host).unwrap(), there(&guest));
        if g.is_some_and(|g| (g - h).length() < 1e-3) {
            assert!((h.x - 10.0).abs() < 1e-3, "{h:?}");
            break;
        }
        assert!(end.elapsed() < Duration::from_secs(5), "host {h:?}, guest {g:?}");
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn host_sees_guest(host: &PlaySession) -> Option<Vec3> {
    let t = host.runtime().tree().borrow();
    let players = t.service(ClassKind::Players)?;
    let player = t.find_first_child(players, "Bea").ok()??;
    let model = t.get_ref(player, Property::Character)?;
    let root = t.find_first_child(model, "HumanoidRootPart").ok()??;
    t.get_vec3(root, Property::Position)
}
