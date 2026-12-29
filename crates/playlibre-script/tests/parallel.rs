//! Parallel Luau: scripts under Actors run in their own VMs, and what they
//! desynchronize runs on several cores at once.

use playlibre_instance::{ClassKind, InstanceId, InstanceTree, Property, PropertyValue};
use playlibre_script::{ScriptRuntime, names};

fn printed(rt: &ScriptRuntime) -> Vec<String> {
    let mut out: Vec<String> = rt.take_output().into_iter().map(|l| l.text).collect();
    out.sort();
    out
}

fn add_script(tree: &mut InstanceTree, parent: InstanceId, name: &str, source: &str) {
    let script = tree.create(ClassKind::Script, name).unwrap();
    tree.set(script, Property::Source, PropertyValue::String(source.into())).unwrap();
    tree.set_parent(script, Some(parent)).unwrap();
}

fn add_actor(tree: &mut InstanceTree, name: &str, source: &str) -> InstanceId {
    let actor = tree.create(ClassKind::Model, name).unwrap();
    tree.set_extra(actor, names::STAND_IN, Some(PropertyValue::String("Actor".into()))).unwrap();
    let workspace = tree.workspace();
    tree.set_parent(actor, Some(workspace)).unwrap();
    add_script(tree, actor, "Work", source);
    actor
}

fn start(tree: InstanceTree) -> ScriptRuntime {
    let rt = ScriptRuntime::new_with_tree(tree).unwrap();
    let errors = rt.run_tree_scripts();
    assert!(errors.is_empty(), "{errors:?}");
    rt
}

fn play(rt: &ScriptRuntime, frames: usize) {
    for _ in 0..frames {
        let errors = rt.step(1.0 / 30.0);
        assert!(errors.is_empty(), "{errors:?}");
        let changes = rt.tree().borrow_mut().drain_changes();
        let errors = rt.fire_changes(&changes);
        assert!(errors.is_empty(), "{errors:?}");
    }
}

#[test]
fn desynchronized_code_reads_the_game_and_writes_after_synchronizing() {
    let mut tree = InstanceTree::new();
    add_actor(
        &mut tree,
        "Counter",
        r#"
        local part = Instance.new("Part")
        part.Name = "Target"
        part.Position = Vector3.new(1, 2, 3)
        part.Parent = script.Parent
        task.desynchronize()
        -- Reads (and raycasts) are fine in parallel.
        local y = part.Position.Y
        local hit = workspace:Raycast(Vector3.new(1, 50, 3), Vector3.new(0, -100, 0))
        local ok, err = pcall(function() part.Name = "Nope" end)
        task.synchronize()
        part.Name = "Seen " .. y .. " " .. tostring(hit ~= nil)
        print(part.Name)
        "#,
    );
    let rt = start(tree);
    play(&rt, 2);
    assert_eq!(printed(&rt), ["Seen 2 true"]);
}

#[test]
fn changing_the_game_in_parallel_is_an_error() {
    let mut tree = InstanceTree::new();
    add_actor(
        &mut tree,
        "Writer",
        r#"
        task.desynchronize()
        workspace.Gravity = 10
        "#,
    );
    let rt = start(tree);
    let errors = rt.step(1.0 / 30.0);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(errors[0].message.contains("not safe to call in parallel"), "{errors:?}");
    assert_ne!(rt.tree().borrow().get_number(rt.tree().borrow().workspace(), Property::Gravity), Some(10.0));
}

#[test]
fn connect_parallel_and_messages_reach_the_actor() {
    let mut tree = InstanceTree::new();
    add_actor(
        &mut tree,
        "Worker",
        r#"
        local actor = script:GetActor()
        actor:BindToMessageParallel("square", function(n)
            local result = n * n
            task.synchronize()
            print("square", result)
        end)
        actor:BindToMessage("hello", function(who) print("hello", who.Name) end)
        local beats = 0
        local conn
        conn = game:GetService("RunService").Heartbeat:ConnectParallel(function()
            beats += 1
            if beats == 2 then
                task.synchronize()
                print("beats", beats)
                conn:Disconnect()
            end
        end)
        "#,
    );
    let workspace = tree.workspace();
    add_script(
        &mut tree,
        workspace,
        "Boss",
        r#"
        task.wait()
        local actor = workspace.Worker
        actor:SendMessage("square", 12)
        actor:SendMessage("hello", workspace)
        "#,
    );
    let rt = start(tree);
    play(&rt, 4);
    assert_eq!(printed(&rt), ["beats 2", "hello Workspace", "square 144"]);
}

#[test]
fn shared_tables_and_bindable_events_reach_every_vm() {
    let mut tree = InstanceTree::new();
    let workspace = tree.workspace();
    let done = tree.create(ClassKind::BindableEvent, "Done").unwrap();
    tree.set_parent(done, Some(workspace)).unwrap();
    add_script(
        &mut tree,
        workspace,
        "Total",
        r#"
        local totals = SharedTable.new({ count = 0 })
        game:GetService("SharedTableRegistry"):SetSharedTable("totals", totals)
        local heard = 0
        workspace.Done.Event:Connect(function(from, info)
            heard += 1
            if heard == 6 then
                print("count", totals.count, info.size, SharedTable.size(totals))
            end
        end)
        "#,
    );
    for i in 0..6 {
        add_actor(
            &mut tree,
            &format!("Adder{i}"),
            r#"
            local totals = game:GetService("SharedTableRegistry"):GetSharedTable("totals")
            task.desynchronize()
            for _ = 1, 1000 do
                SharedTable.increment(totals, "count", 1)
            end
            task.synchronize()
            workspace.Done:Fire(script.Parent.Name, { size = 3 })
            "#,
        );
    }
    let rt = ScriptRuntime::new_with_tree(tree).unwrap();
    // The total is set up (it starts first) before the Actors add to it.
    let errors = rt.run_scripts(rt.tree().borrow().service(ClassKind::Workspace).unwrap());
    assert!(errors.is_empty(), "{errors:?}");
    play(&rt, 3);
    assert_eq!(printed(&rt), ["count 6000 3 1"]);
}

#[test]
fn shared_tables_keep_strings_that_are_not_text() {
    let mut tree = InstanceTree::new();
    let workspace = tree.workspace();
    add_script(
        &mut tree,
        workspace,
        "Keep",
        r#"
        local packed = string.pack("<d", -1234.5) .. "\0\255\128"
        local shared = SharedTable.new()
        shared.cells = packed
        shared[packed] = 7
        print(shared.cells == packed, shared[packed])
        "#,
    );
    let rt = start(tree);
    assert_eq!(printed(&rt), ["true 7"]);
}

/// Several Actors' parallel code really runs at the same time: each waits
/// (spinning, for at most a few seconds) until another one is running too.
#[test]
fn actors_run_on_several_cores_at_once() {
    if std::thread::available_parallelism().map_or(1, |n| n.get()) < 2 {
        return;
    }
    let mut tree = InstanceTree::new();
    for i in 0..4 {
        add_actor(
            &mut tree,
            &format!("Spinner{i}"),
            r#"
            local state = game:GetService("SharedTableRegistry"):GetSharedTable("state")
            task.desynchronize()
            SharedTable.increment(state, "running", 1)
            local start = os.clock()
            local most = 0
            while os.clock() - start < 3 do
                most = math.max(most, state.running)
                if most >= 2 then break end
            end
            SharedTable.update(state, "most", function(old) return math.max(old or 0, most) end)
            SharedTable.increment(state, "running", -1)
            task.synchronize()
            print("most", state.most >= 2)
            "#,
        );
    }
    let rt = start(tree);
    play(&rt, 2);
    assert_eq!(printed(&rt), ["most true", "most true", "most true", "most true"]);
}

/// How much faster four Actors' work is than the same work in one script.
/// Run with `cargo test --release -p playlibre-script --test parallel -- --ignored --nocapture`.
#[test]
#[ignore = "a timing, for people to read"]
fn parallel_speed_up() {
    const WORK: &str = r#"
        local n = 0
        for i = 1, 30000000 do n += math.sqrt(i) % 3 end
        return n
    "#;
    let serial = {
        let mut tree = InstanceTree::new();
        let workspace = tree.workspace();
        add_script(
            &mut tree,
            workspace,
            "All",
            &format!("task.wait() local function work() {WORK} end for _ = 1, 4 do work() end"),
        );
        let rt = start(tree);
        let started = std::time::Instant::now();
        play(&rt, 1);
        started.elapsed()
    };
    let parallel = {
        let mut tree = InstanceTree::new();
        for i in 0..4 {
            add_actor(
                &mut tree,
                &format!("A{i}"),
                &format!("task.wait() task.desynchronize() local function work() {WORK} end work()"),
            );
        }
        let rt = start(tree);
        let started = std::time::Instant::now();
        play(&rt, 1);
        started.elapsed()
    };
    println!("one script: {serial:?}, four actors: {parallel:?}");
}

#[test]
fn the_camera_view_and_server_clock_read_in_parallel() {
    let mut tree = InstanceTree::new();
    add_actor(
        &mut tree,
        "Viewer",
        r#"
        local cam = workspace.CurrentCamera
        local conn
        conn = game:GetService("RunService").RenderStepped:ConnectParallel(function()
            local size = cam.ViewportSize
            local ray = cam:ViewportPointToRay(size.X / 2, size.Y / 2)
            local t = workspace:GetServerTimeNow()
            task.synchronize()
            print(size.X, size.Y, ray ~= nil, t > 0)
            conn:Disconnect()
        end)
        "#,
    );
    let rt = start(tree);
    rt.set_viewport(800.0, 600.0);
    play(&rt, 2);
    assert_eq!(printed(&rt), ["800 600 true true"]);
}

#[test]
fn the_camera_and_terrain_found_in_parallel() {
    let mut tree = InstanceTree::new();
    add_actor(
        &mut tree,
        "Finder",
        r#"
        local _ = workspace.CurrentCamera, workspace.Terrain
        local conn
        conn = game:GetService("RunService").Heartbeat:ConnectParallel(function()
            local cam, terrain = workspace.CurrentCamera, workspace.Terrain
            task.synchronize()
            print(cam:IsA("Camera"), terrain:IsA("Terrain"))
            conn:Disconnect()
        end)
        "#,
    );
    let rt = start(tree);
    play(&rt, 2);
    assert_eq!(printed(&rt), ["true true"]);
}

#[test]
fn an_actor_made_while_playing_gets_what_it_is_sent_at_once() {
    let mut tree = InstanceTree::new();
    let workspace = tree.workspace();
    add_script(
        &mut tree,
        workspace,
        "Boss",
        r#"
        local RunService = game:GetService("RunService")
        local work = Instance.new("Script")
        work.Name = "Work"
        work.Source = [[
            local actor = script:GetActor()
            actor:BindToMessage("load", function(n) print(actor.Name, "got", n) end)
            actor:SetAttribute("Ready", true)
        ]]
        RunService.Heartbeat:Wait()
        for i = 1, 3 do
            local actor = Instance.new("Actor")
            actor.Name = "Worker" .. i
            work:Clone().Parent = actor
            actor.Parent = workspace
            local asked
            asked = RunService.Heartbeat:Connect(function()
                if actor:GetAttribute("Ready") then
                    asked:Disconnect()
                    actor:SendMessage("load", i)
                end
            end)
        end
        "#,
    );
    let rt = start(tree);
    play(&rt, 6);
    assert_eq!(printed(&rt), ["Worker1 got 1", "Worker2 got 2", "Worker3 got 3"]);
}

#[test]
fn long_jobs_sent_together_are_spread_over_steps() {
    let mut tree = InstanceTree::new();
    let actor = add_actor(
        &mut tree,
        "Worker",
        r#"
        local actor = script:GetActor()
        actor:BindToMessageParallel("job", function(n)
            local started = os.clock()
            while os.clock() - started < 0.006 do end
            task.synchronize()
            print("job", n)
        end)
        "#,
    );
    add_script(
        &mut tree,
        actor,
        "Beat",
        r#"
        game:GetService("RunService").Heartbeat:ConnectParallel(function()
            task.synchronize()
            print("beat")
        end)
        "#,
    );
    let workspace = tree.workspace();
    add_script(
        &mut tree,
        workspace,
        "Boss",
        r#"
        task.wait()
        for i = 1, 3 do workspace.Worker:SendMessage("job", i) end
        "#,
    );
    let rt = start(tree);
    let mut jobs = Vec::new();
    for _ in 0..6 {
        play(&rt, 1);
        let lines = printed(&rt);
        assert_eq!(lines.iter().filter(|l| *l == "beat").count(), 1, "{lines:?}");
        jobs.extend(lines.into_iter().filter(|l| l != "beat").enumerate());
    }
    assert_eq!(jobs, [(0, "job 1".into()), (0, "job 2".into()), (0, "job 3".into())]);
}

const LONG_JOBS: &str = r#"
    local flags = game:GetService("SharedTableRegistry"):GetSharedTable("flags")
    local actor = script:GetActor()
    actor:BindToMessageParallel("job", function(kind)
        local started = os.clock()
        local seen = "done"
        if kind == "wait" then
            while not flags.go and os.clock() - started < 5 do end
            seen = if flags.go then "went on" else "stuck"
        else
            while os.clock() - started < 0.002 do end
        end
        if kind == "read" then
            seen = workspace:GetAttribute("Level") .. " " .. workspace:Raycast(Vector3.new(0, 50, 0), Vector3.new(0, -100, 0)).Instance.Name
        end
        task.synchronize()
        print(kind, seen)
    end)
"#;

fn can_leave() -> bool {
    std::thread::available_parallelism().is_ok_and(|n| n.get() >= 4)
}

fn play_until(rt: &ScriptRuntime, lines: usize) -> Vec<String> {
    let mut seen = Vec::new();
    for _ in 0..500 {
        play(rt, 1);
        seen.extend(rt.take_output().into_iter().map(|l| l.text));
        if seen.len() >= lines {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    seen
}

#[test]
fn the_game_goes_on_during_long_message_jobs() {
    if !can_leave() {
        return;
    }
    let mut tree = InstanceTree::new();
    add_actor(&mut tree, "Worker", LONG_JOBS);
    let workspace = tree.workspace();
    add_script(
        &mut tree,
        workspace,
        "Boss",
        r#"
        local flags = game:GetService("SharedTableRegistry"):GetSharedTable("flags")
        task.wait()
        workspace.Worker:SendMessage("job", "first")
        for i = 1, 4 do task.wait() end
        workspace.Worker:SendMessage("job", "wait")
        for i = 1, 4 do task.wait() end
        workspace.Worker:SendMessage("job", "after")
        flags.go = true
        "#,
    );
    let rt = start(tree);
    assert_eq!(play_until(&rt, 3), ["first done", "wait went on", "after done"]);
}

#[test]
fn a_long_message_job_may_still_read_the_game() {
    let mut tree = InstanceTree::new();
    add_actor(&mut tree, "Worker", LONG_JOBS);
    let workspace = tree.workspace();
    add_script(
        &mut tree,
        workspace,
        "Boss",
        r#"
        local floor = Instance.new("Part")
        floor.Name = "Floor"
        floor.Anchored = true
        floor.Parent = workspace
        workspace:SetAttribute("Level", 7)
        task.wait()
        for _, kind in { "first", "read", "read", "last" } do
            workspace.Worker:SendMessage("job", kind)
            for i = 1, 4 do task.wait() end
        end
        "#,
    );
    let rt = start(tree);
    assert_eq!(play_until(&rt, 4), ["first done", "read 7 Floor", "read 7 Floor", "last done"]);
}

#[test]
fn a_game_can_end_during_a_long_message_job() {
    for kind in ["first", "read"] {
        let mut tree = InstanceTree::new();
        let actor = add_actor(&mut tree, "Worker", LONG_JOBS);
        let workspace = tree.workspace();
        let boss = format!(
            r#"
            workspace:SetAttribute("Level", 1)
            local floor = Instance.new("Part")
            floor.Anchored = true
            floor.Parent = workspace
            task.wait()
            workspace.Worker:SendMessage("job", "first")
            for i = 1, 3 do task.wait() end
            while true do
                workspace.Worker:SendMessage("job", "{kind}")
                task.wait()
            end
            "#
        );
        add_script(&mut tree, workspace, "Boss", &boss);
        let rt = start(tree);
        play(&rt, 6);
        rt.tree().borrow_mut().destroy(actor).unwrap();
        drop(rt);
    }
}

#[test]
fn long_event_handlers_spread_over_frames() {
    let mut tree = InstanceTree::new();
    let workspace = tree.workspace();
    let done = tree.create(ClassKind::BindableEvent, "Done").unwrap();
    tree.set_parent(done, Some(workspace)).unwrap();
    add_script(
        &mut tree,
        workspace,
        "Main",
        r#"
        local heard = {}
        workspace.Done.Event:Connect(function(i)
            local t = os.clock()
            while os.clock() - t < 0.003 do end
            table.insert(heard, i)
            workspace:SetAttribute("Heard", table.concat(heard, ","))
        end)
        "#,
    );
    add_actor(&mut tree, "Worker", "for i = 1, 20 do workspace.Done:Fire(i) end");
    let rt = start(tree);
    let heard = |rt: &ScriptRuntime| match rt.tree().borrow().get_attribute(workspace, "Heard").unwrap() {
        Some(PropertyValue::String(s)) => s.split(',').count(),
        _ => 0,
    };
    play(&rt, 2);
    let first = heard(&rt);
    assert!(first > 0 && first < 20, "{first} heard in the first frame");
    play(&rt, 20);
    let all: Vec<String> = (1..=20).map(|i| i.to_string()).collect();
    let heard = rt.tree().borrow().get_attribute(workspace, "Heard").unwrap();
    assert_eq!(heard, Some(PropertyValue::String(all.join(","))));
}

#[test]
fn lanes_made_ahead_run_actors() {
    let mut tree = InstanceTree::new();
    for n in 0..2 {
        add_actor(
            &mut tree,
            &format!("Early{n}"),
            "task.desynchronize() task.synchronize() print(script.Parent.Name)",
        );
    }
    let rt = ScriptRuntime::new_with_tree(tree).unwrap();
    assert!(rt.make_lane_ahead(2));
    let made = (0..8).take_while(|_| rt.make_lane_ahead(2)).count();
    assert!(made <= 1, "{made}");
    let errors = rt.run_tree_scripts();
    assert!(errors.is_empty(), "{errors:?}");
    play(&rt, 2);
    assert_eq!(printed(&rt), ["Early0", "Early1"]);
    assert!(!rt.make_lane_ahead(2));
    assert!(!ScriptRuntime::new_with_tree(InstanceTree::new()).unwrap().make_lane_ahead(0));
}
