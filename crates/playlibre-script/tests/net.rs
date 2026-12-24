//! Remote events and functions between a server and a player's computer,
//! passed by hand the way the engine passes them over the network.

use playlibre_instance::{ClassKind, InstanceId, InstanceTree, Property, PropertyValue};
use playlibre_script::{NetMessage, NetRole, ScriptRuntime, map_instances};

/// A server and a client over copies of one tree, so ids match.
fn pair() -> (ScriptRuntime, ScriptRuntime, InstanceId, InstanceId) {
    let mut tree = InstanceTree::new();
    let players = tree.service(ClassKind::Players).unwrap();
    let player = tree.create(ClassKind::Player, "Ana").unwrap();
    tree.set(player, Property::UserId, PropertyValue::Number(2.0)).unwrap();
    tree.set_parent(player, Some(players)).unwrap();
    let storage = tree.service(ClassKind::ReplicatedStorage).unwrap();
    for (class, name) in [(ClassKind::RemoteEvent, "Say"), (ClassKind::RemoteFunction, "Ask")] {
        let id = tree.create(class, name).unwrap();
        tree.set_parent(id, Some(storage)).unwrap();
    }
    let part = tree.create(ClassKind::Part, "Target").unwrap();
    tree.set_parent(part, Some(tree.workspace())).unwrap();
    let server = ScriptRuntime::new_with_tree(tree.clone()).unwrap();
    server.set_net_role(NetRole::Server);
    let client = ScriptRuntime::new_with_tree(tree).unwrap();
    client.set_net_role(NetRole::Client);
    client.set_local_player(Some(player));
    (server, client, player, part)
}

fn run(rt: &ScriptRuntime, src: &str) {
    rt.run("test", src).unwrap_or_else(|e| panic!("script failed: {e}"));
}

fn printed(rt: &ScriptRuntime) -> Vec<String> {
    rt.take_output().into_iter().map(|l| l.text).collect()
}

/// Hands every message from one side to the other.
fn pass(from: &ScriptRuntime, to: &ScriptRuntime, player: InstanceId) {
    for message in from.take_net_messages() {
        let errors = match message {
            NetMessage::ServerEvent { remote, args } => to.deliver_server_event(remote, player, &args),
            NetMessage::ClientEvent { remote, args, .. } => to.deliver_client_event(remote, &args),
            NetMessage::Invoke { call, remote, args } => to.deliver_invoke(call, remote, player, &args),
            NetMessage::InvokeResult { call, ok, values, .. } => {
                to.deliver_invoke_result(call, ok, values);
                Vec::new()
            }
        };
        assert!(errors.is_empty(), "{errors:?}");
    }
}

#[test]
fn remote_events_cross_with_their_values() {
    let (server, client, player, _) = pair();
    run(
        &server,
        r#"
        local say = game.ReplicatedStorage.Say
        print(game:GetService("RunService"):IsServer(), game:GetService("RunService"):IsClient())
        say.OnServerEvent:Connect(function(player, text, at, part, list)
            print(player.Name, text, at.Y, part.Name, list[2].colour.G, list.n)
            say:FireAllClients("hello " .. player.Name, Enum.Material.Neon)
        end)
        "#,
    );
    assert_eq!(printed(&server), ["true false"]);
    run(
        &client,
        r#"
        local say = game.ReplicatedStorage.Say
        print(game.Players.LocalPlayer.Name, game:GetService("RunService"):IsServer())
        say.OnClientEvent:Connect(function(text, material)
            print(text, material == Enum.Material.Neon)
        end)
        say:FireServer("hi", Vector3.new(1, 2, 3), workspace.Target, { 1, { colour = Color3.new(0, 0.5, 1) } })
        "#,
    );
    assert_eq!(printed(&client), ["Ana false"]);
    pass(&client, &server, player);
    assert_eq!(printed(&server), ["Ana hi 2 Target 0.5 nil"]);
    // FireAllClients on a server with no player of its own fires nothing there.
    pass(&server, &client, player);
    assert_eq!(printed(&client), ["hello Ana true"]);
    assert!(client.run("bad", "game.ReplicatedStorage.Say:FireAllClients()").is_err());
}

#[test]
fn invoke_server_waits_for_the_answer() {
    let (server, client, player, _) = pair();
    run(
        &server,
        r#"
        game.ReplicatedStorage.Ask.OnServerInvoke = function(player, a, b)
            task.wait(0.1)
            if a == 0 then error("no zeros") end
            return player.Name, a + b
        end
        "#,
    );
    run(
        &client,
        r#"
        task.spawn(function()
            local name, sum = game.ReplicatedStorage.Ask:InvokeServer(2, 3)
            print(name, sum)
            local ok, err = pcall(function() return game.ReplicatedStorage.Ask:InvokeServer(0, 1) end)
            print(ok, string.find(err, "no zeros") ~= nil)
        end)
        "#,
    );
    for _ in 0..30 {
        assert!(client.step(1.0 / 30.0).is_empty());
        pass(&client, &server, player);
        assert!(server.step(1.0 / 30.0).is_empty());
        pass(&server, &client, player);
    }
    assert_eq!(printed(&client), ["Ana 5", "false true"]);
}

#[test]
fn instances_can_be_renumbered_for_the_other_side() {
    let (_, client, _, part) = pair();
    run(&client, "game.ReplicatedStorage.Say:FireServer(workspace.Target, { workspace.Target })");
    let Some(NetMessage::ServerEvent { mut args, .. }) = client.take_net_messages().pop() else { panic!() };
    let other = InstanceId::from_bits(999);
    map_instances(&mut args, &mut |id| (id == part).then_some(other));
    assert_eq!(args, playlibre_instance::serde_json::json!([{ "$i": 999 }, [{ "$i": 999 }]]));
}

/// A player's clock can be well off the server's. `GetServerTimeNow` on
/// their computer follows the server's clock (the readings it sends), so a
/// swing the server timed to start at `t0` starts then on every screen.
#[test]
fn server_time_follows_the_servers_clock_on_a_client() {
    let (server, client, _, _) = pair();
    let server_now = server.server_time_now();
    // Readings late by 0.3 s and 0.05 s (how long each took to arrive):
    // the fresher of the two counts. The server's clock runs 90 s ahead.
    client.hear_server_clock(server_now + 90.0 - 0.3, None);
    client.hear_server_clock(server_now + 90.0 - 0.05, None);
    run(&client, "print(workspace:GetServerTimeNow() - os.time())");
    let ahead: f64 = printed(&client)[0].parse().unwrap();
    assert!((ahead - 90.0).abs() < 1.2, "client read the server clock {ahead} s ahead, not 90");
    run(&server, "print(math.abs(workspace:GetServerTimeNow() - os.time()) < 1.1)");
    assert_eq!(printed(&server), vec!["true"]);
    // A new server: readings from the old one no longer count.
    client.forget_server_clock();
    run(&client, "print(math.abs(workspace:GetServerTimeNow() - os.time()) < 1.1)");
    assert_eq!(printed(&client), vec!["true"]);
}

/// Readings alone are late by the trip. Answers to what this computer asked
/// tell how long that is, so the time is the server's, not the server's as
/// it was one trip ago.
#[test]
fn server_time_on_a_client_makes_up_for_the_trip() {
    let (_, client, _, _) = pair();
    let now = playlibre_script::ScriptRuntime::local_clock();
    let off = || client.server_time_now() - playlibre_script::ScriptRuntime::local_clock() - 90.0;
    // The server is 90 s ahead and 0.2 s away: what it says now it said 0.2 s ago.
    client.hear_server_clock(now + 90.0 - 0.2, None);
    assert!((off() + 0.2).abs() < 0.02, "{}", off());
    client.hear_server_clock(now + 90.0 - 0.2, Some(now - 0.4));
    assert!(off().abs() < 0.02, "{}", off());
    // A trip that took longer one way tells less than the one before.
    client.hear_server_clock(now + 90.0 - 0.9, Some(now - 1.1));
    assert!(off().abs() < 0.02, "{}", off());
    // Settled, it goes to a better guess gradually and never backwards.
    for _ in 0..5 {
        client.hear_server_clock(now + 90.0 - 0.2, Some(now - 0.4));
    }
    let mut last = client.server_time_now();
    client.hear_server_clock(now + 90.0 - 0.2, Some(now - 0.2));
    for _ in 0..20 {
        std::thread::sleep(std::time::Duration::from_millis(2));
        let at = client.server_time_now();
        assert!(at > last, "time went back {} s", last - at);
        last = at;
    }
    assert!(off() < 0.0 && off() > -0.05, "{}", off());
}

/// Everyone's player scripts reach a joined computer, and they can arrive
/// before the host has said which player is ours. Only our own may start:
/// the host's player is first in the list, and running its copies too made
/// every HUD those scripts build show up twice.
#[test]
fn a_joined_computer_starts_only_its_own_players_scripts() {
    let mut tree = InstanceTree::new();
    let players = tree.service(ClassKind::Players).unwrap();
    let add_player = |tree: &mut InstanceTree, name: &str| {
        let player = tree.create(ClassKind::Player, name).unwrap();
        tree.set_parent(player, Some(players)).unwrap();
        player
    };
    let host = add_player(&mut tree, "Host");
    let bea = add_player(&mut tree, "Bea");
    let client = ScriptRuntime::new_with_tree(tree).unwrap();
    client.set_net_role(NetRole::Client);
    // The players' scripts arrive from the host.
    for (player, name) in [(host, "Host"), (bea, "Bea")] {
        let mut t = client.tree().borrow_mut();
        let scripts = t.create(ClassKind::PlayerScripts, "PlayerScripts").unwrap();
        t.set_parent(scripts, Some(player)).unwrap();
        let script = t.create(ClassKind::LocalScript, "Hud").unwrap();
        t.set(script, Property::Source, PropertyValue::String(format!("print('hud of {name}')"))).unwrap();
        t.set_parent(script, Some(scripts)).unwrap();
    }
    let changes = client.tree().borrow_mut().drain_changes();
    assert!(client.fire_changes(&changes).is_empty());
    assert!(client.step(0.016).is_empty());
    assert!(printed(&client).iter().all(|l| !l.starts_with("hud")));
    // Then the host says which one is ours.
    client.set_local_player(Some(bea));
    let script = {
        let t = client.tree().borrow();
        let scripts = t.find_first_child_of_class(bea, ClassKind::PlayerScripts).unwrap().unwrap();
        t.find_first_child(scripts, "Hud").unwrap().unwrap()
    };
    // (The engine starts a newly adopted player's scripts itself.)
    assert!(client.run_local_scripts(script).is_empty());
    assert!(client.step(0.016).is_empty());
    assert_eq!(printed(&client), ["hud of Bea"]);
}

#[test]
fn fonts_and_times_cross_and_mixed_tables_keep_their_list() {
    let (server, client, player, _) = pair();
    run(
        &server,
        r#"
        game.ReplicatedStorage.Say.OnServerEvent:Connect(function(_, font, info, when, mixed)
            print(typeof(font), font == Font.fromEnum(Enum.Font.Gotham))
            print(typeof(info), info.Time, typeof(when), when.UnixTimestamp)
            print(#mixed, mixed[2], mixed.k)
        end)
        "#,
    );
    run(
        &client,
        r#"
        game.ReplicatedStorage.Say:FireServer(
            Font.fromEnum(Enum.Font.Gotham), TweenInfo.new(3), DateTime.fromUnixTimestamp(5), { "a", "b", k = "c" })
        "#,
    );
    pass(&client, &server, player);
    assert_eq!(printed(&server), ["Font true", "TweenInfo 3 DateTime 5", "2 b nil"]);
}

#[test]
fn loops_in_sent_tables_are_told_at_once() {
    let (_, client, ..) = pair();
    run(
        &client,
        r#"
        local all = {}
        for i = 1, 40 do all[i] = {} end
        for _, one in all do one.a, one.b, one.c = all[1], all[2], all[3] end
        print(select(2, pcall(function() game.ReplicatedStorage.Say:FireServer(all) end)))
        "#,
    );
    assert_eq!(printed(&client), ["tables cannot be cyclic"]);
}
