//! Reads and calls answered by shortcuts say what the long way says.

use playlibre_instance::{ClassKind, InstanceTree, Property, PropertyValue, Vec3};
use playlibre_script::{ScriptRuntime, names};

fn runtime() -> ScriptRuntime {
    ScriptRuntime::new_with_tree(InstanceTree::new()).expect("runtime starts")
}

fn run(rt: &ScriptRuntime, src: &str) -> Vec<String> {
    rt.run("test", src).unwrap_or_else(|err| panic!("script failed: {err}"));
    rt.take_output().into_iter().map(|l| l.text).collect()
}

fn frame(rt: &ScriptRuntime) -> Vec<String> {
    let errors = rt.step(1.0 / 60.0);
    assert!(errors.is_empty(), "{errors:?}");
    rt.take_output().into_iter().map(|l| l.text).collect()
}

#[test]
fn methods_are_found_on_every_kind_of_object() {
    let rt = runtime();
    let out = run(
        &rt,
        r#"
        local function kind(o) return o:IsA("BasePart"), o:GetFullName() end
        local part = Instance.new("Part")
        part.Parent = workspace
        -- One call site, objects of several kinds.
        for _, o in { part, workspace, Instance.new("Folder"), Instance.new("Humanoid") } do
            print(kind(o))
        end
        -- What isn't one of the usual methods still is found.
        print(Instance.new("Humanoid"):GetState().Name)
        print(part.IsA == part.IsA, part.IsA(part, "Part"))
        -- A child called like a method is reached by name, not by calling.
        local child = Instance.new("Folder")
        child.Name = "Clone"
        child.Parent = part
        print(typeof(part.Clone), typeof(part:Clone()))
        for _, src in { function() return part:Nothing() end, function() return part:Name() end } do
            print(pcall(src))
        end
        "#,
    );
    assert_eq!(out[..4], ["true Workspace.Part", "false Workspace", "false Folder", "false Humanoid"]);
    assert_eq!(out[4..7], ["Running", "true true", "function Instance"]);
    assert!(out[7].starts_with("false ") && out[7].contains("Nothing"), "{out:?}");
    assert!(out[8].starts_with("false ") && out[8].contains("call"), "{out:?}");
}

#[test]
fn wait_for_child_waits_when_called_from_compiled_code() {
    let rt = runtime();
    let out = run(
        &rt,
        r#"
        for i = 1, 3 do
            task.spawn(function()
                local found = workspace:WaitForChild("Late" .. i)
                print(found.Name, workspace:WaitForChild("Late" .. i) == found)
            end)
        end
        print(workspace:WaitForChild("Never", 0) == nil)
        "#,
    );
    assert_eq!(out, ["true"]);
    run(
        &rt,
        r#"for i = 1, 3 do local f = Instance.new("Folder") f.Name = "Late" .. i f.Parent = workspace end"#,
    );
    let mut out = Vec::new();
    for _ in 0..3 {
        let changes = rt.tree().borrow_mut().drain_changes();
        assert!(rt.fire_changes(&changes).is_empty());
        out.extend(frame(&rt));
    }
    out.sort();
    assert_eq!(out, ["Late1 true", "Late2 true", "Late3 true"]);
}

#[test]
fn vectors_are_made_from_whatever_they_were_before() {
    let rt = runtime();
    let out = run(
        &rt,
        r#"
        local two, none = 2, nil
        print(Vector3.new(), Vector3.new(1), Vector3.new(1, two), Vector3.new(1, two, 3))
        print(Vector3.new(1, none, 3), Vector3.new("4", 5, 6))
        print(typeof(Vector3.new(1, 2, 3)), Vector3.new(3, 0, 4).Magnitude)
        local function add(a: Vector3, b: Vector3): Vector3 return a + b * 2 end
        print(add(Vector3.new(1, 1, 1), Vector3.yAxis), add(Vector3.new(1, 0, 0), Vector3.new(0, 0, 1)).Z)
        print((pcall(function() return Vector3.new({}, 1, 2) end)))
        do
            local Vector3 = { new = function(...) return select('#', ...) end }
            print(Vector3.new(1, 2, 3))
        end
        "#,
    );
    assert_eq!(
        out,
        ["0, 0, 0 1, 0, 0 1, 2, 0 1, 2, 3", "1, 0, 3 4, 5, 6", "Vector3 5", "1, 3, 1 2", "false", "3",]
    );
}

#[test]
fn worked_out_members_read_right_every_time() {
    let rt = runtime();
    let part = {
        let mut tree = rt.tree().borrow_mut();
        let part = tree.create(ClassKind::Part, "Mover").unwrap();
        let workspace = tree.workspace();
        tree.set_parent(part, Some(workspace)).unwrap();
        part
    };
    rt.set_velocities([(part, Vec3::new(1.0, 2.0, 3.0))].into());
    let out = run(
        &rt,
        r#"
        local part = workspace.Mover
        part.CFrame = CFrame.new(10, 0, 0) * CFrame.Angles(0, math.pi / 2, 0)
        local spot = Instance.new("Attachment")
        spot.Position = Vector3.new(0, 1, 2)
        for _ = 1, 2 do
            spot.Parent = part
            local w = spot.WorldPosition
            print(math.round(w.X), math.round(w.Y), math.abs(math.round(w.Z)), part.AssemblyLinearVelocity)
            spot.Parent = nil
            print(spot.WorldPosition)
        end
        part.AssemblyLinearVelocity = Vector3.new(0, 9, 0)
        part.AssemblyAngularVelocity = Vector3.new(0, 0, 7)
        print(part.AssemblyLinearVelocity, part.AssemblyAngularVelocity)
        local weld = Instance.new("Weld")
        weld.C0 = CFrame.new(1, 2, 3)
        print(weld.C0.Position, weld.C1.Position)
        local folder = Instance.new("Folder")
        print(pcall(function() return folder.C0 end), (pcall(function() return folder.WorldPosition end)))
        print(game:GetService("Players").LocalPlayer)
        part:SetAttribute("Label", string.rep("long ", 30))
        print(#part:GetAttribute("Label"), part:GetAttribute("Missing"))
        part.Name = string.rep("n", 90)
        print(#part.Name)
        "#,
    );
    assert_eq!(out[..4], ["12 1 0 1, 2, 3", "0, 1, 2", "12 1 0 1, 2, 3", "0, 1, 2"]);
    assert_eq!(out[4..6], ["0, 9, 0 0, 0, 7", "1, 2, 3 0, 0, 0"]);
    assert!(out[6].starts_with("false ") && out[6].ends_with(" false"), "{out:?}");
    assert_eq!(out[7..], ["nil", "150 nil", "90"]);
}

#[test]
fn long_lists_of_descendants_stay_right() {
    let rt = runtime();
    let out = run(
        &rt,
        r#"
        local map = Instance.new("Folder")
        map.Name = "Map"
        map.Parent = workspace
        for i = 1, 400 do
            local f = Instance.new("Folder")
            f.Name = "F" .. i
            f.Parent = map
        end
        local function check(what)
            local list = map:GetDescendants()
            local n = 0
            for i, d in ipairs(list) do
                assert(d:IsDescendantOf(map), what)
                n += 1
            end
            print(what, n, list[1].Name, list[n].Name)
            return list
        end
        check("made")
        local a = check("again")
        local b = check("kept")
        -- Each list is the script's own, of the same objects.
        print(a ~= b, a[7] == b[7], a[7] == map.F7)
        table.clear(b)
        b.x = 1
        check("after clearing")
        map.F400:Destroy()
        check("one gone")
        check("one gone, kept")
        local late = Instance.new("Folder")
        late.Name = "Late"
        late.Parent = map.F399
        check("one more")
        -- Something elsewhere changing hands leaves the list as it was.
        Instance.new("Folder").Parent = workspace
        check("elsewhere")
        check("elsewhere, kept")
        "#,
    );
    assert_eq!(
        out,
        [
            "made 400 F1 F400",
            "again 400 F1 F400",
            "kept 400 F1 F400",
            "true true true",
            "after clearing 400 F1 F400",
            "one gone 399 F1 F399",
            "one gone, kept 399 F1 F399",
            "one more 400 F1 Late",
            "elsewhere 400 F1 Late",
            "elsewhere, kept 400 F1 Late",
        ]
    );
}

#[test]
fn render_step_functions_keep_their_order_as_they_come_and_go() {
    let rt = runtime();
    run(
        &rt,
        r#"
        local RunService = game:GetService("RunService")
        RunService:BindToRenderStep("last", 300, function() print("last") end)
        RunService:BindToRenderStep("first", 100, function()
            print("first")
            RunService:UnbindFromRenderStep("gone")
        end)
        RunService:BindToRenderStep("gone", 200, function() print("gone") end)
        RunService:BindToRenderStep("adds", 250, function()
            print("adds")
            RunService:UnbindFromRenderStep("adds")
            RunService:BindToRenderStep("new", 260, function() print("new") end)
        end)
        "#,
    );
    assert_eq!(frame(&rt), ["first", "adds", "last"]);
    assert_eq!(frame(&rt), ["first", "new", "last"]);
    assert_eq!(frame(&rt), ["first", "new", "last"]);
}

#[test]
fn the_engine_sees_what_scripts_choose_for_the_screen_and_camera() {
    let rt = runtime();
    let player = {
        let mut tree = rt.tree().borrow_mut();
        let players = tree.service(ClassKind::Players).unwrap();
        let player = tree.create(ClassKind::Player, "Me").unwrap();
        tree.set_parent(player, Some(players)).unwrap();
        player
    };
    rt.set_local_player(Some(player));
    assert_eq!(rt.camera_settings(), (false, 0.5, 400.0));
    assert!(rt.core_gui_enabled("Chat") && rt.core_gui_enabled("PlayerList"));
    run(
        &rt,
        r#"
        local me = game:GetService("Players").LocalPlayer
        assert(me.Name == "Me")
        me.CameraMaxZoomDistance = 30
        me.CameraMinZoomDistance = 5
        game:GetService("StarterPlayer").CameraMaxZoomDistance = 20
        game:GetService("StarterGui"):SetCoreGuiEnabled(Enum.CoreGuiType.Chat, false)
        "#,
    );
    assert_eq!(rt.camera_settings(), (false, 5.0, 20.0));
    assert!(!rt.core_gui_enabled("Chat") && rt.core_gui_enabled("PlayerList"));
    run(
        &rt,
        r#"
        game:GetService("Players").LocalPlayer.CameraMode = Enum.CameraMode.LockFirstPerson
        local gui = game:GetService("StarterGui")
        gui:SetCoreGuiEnabled(Enum.CoreGuiType.All, false)
        gui:SetCoreGuiEnabled(Enum.CoreGuiType.PlayerList, true)
        print(gui:GetCoreGuiEnabled(Enum.CoreGuiType.Chat), gui:GetCoreGuiEnabled(Enum.CoreGuiType.PlayerList))
        "#,
    );
    assert!(rt.camera_settings().0);
    assert!(!rt.core_gui_enabled("Chat") && rt.core_gui_enabled("PlayerList"));
    run(&rt, "game:GetService('Players').LocalPlayer.CameraMode = Enum.CameraMode.Classic");
    assert!(!rt.camera_settings().0);
    assert!(rt.touch_controls_shown());
    run(
        &rt,
        "game:GetService('Players').LocalPlayer.DevTouchMovementMode = Enum.DevTouchMovementMode.Scriptable",
    );
    assert!(!rt.touch_controls_shown());
}

#[test]
fn a_script_in_two_places_is_listed_once_with_all_its_time() {
    let mut tree = InstanceTree::new();
    let workspace = tree.workspace();
    let actor = tree.create(ClassKind::Model, "Actor").unwrap();
    tree.set_extra(actor, names::STAND_IN, Some(PropertyValue::String("Actor".into()))).unwrap();
    tree.set_parent(actor, Some(workspace)).unwrap();
    for parent in [workspace, actor] {
        let script = tree.create(ClassKind::Script, "Busy").unwrap();
        let source = "game:GetService('RunService').Heartbeat:Connect(function() end)";
        tree.set(script, Property::Source, PropertyValue::String(source.into())).unwrap();
        tree.set_parent(script, Some(parent)).unwrap();
    }
    let rt = ScriptRuntime::new_with_tree(tree).unwrap();
    assert!(rt.run_tree_scripts().is_empty());
    for _ in 0..5 {
        assert!(rt.step(1.0 / 60.0).is_empty());
    }
    let times = rt.script_times();
    let busy: Vec<_> = times.iter().filter(|(name, ..)| name == "Busy").collect();
    assert_eq!(busy.len(), 1, "{times:?}");
    assert!(busy[0].2 >= 10, "{times:?}");
}

#[test]
fn thousands_of_short_runs_keep_their_time() {
    let rt = runtime();
    for _ in 0..5000 {
        rt.run("short", "local _ = 1").unwrap();
    }
    let times = rt.script_times();
    let short: Vec<_> = times.iter().filter(|(name, ..)| name == "short").collect();
    assert_eq!(short.len(), 1, "{times:?}");
    assert_eq!(short[0].2, 5000, "{times:?}");
}

#[test]
fn the_newer_frame_events_come_in_order_with_the_frame_time() {
    let rt = runtime();
    run(
        &rt,
        r#"
        local RunService = game:GetService("RunService")
        for _, name in { "PreRender", "PostSimulation", "Heartbeat", "PreSimulation", "Stepped", "PreAnimation" } do
            RunService[name]:Connect(function(a, b)
                print(name, math.round((b or a) * 60), b ~= nil)
            end)
        end
        RunService.PreSimulation:Once(function(dt) print("once", dt < 0.1) end)
        task.spawn(function() print("waited", RunService.PreRender:Wait() < 0.1) end)
        "#,
    );
    let expected = ["PreAnimation 1 false", "Stepped 1 true", "PreSimulation 1 false", "once true"];
    let out = frame(&rt);
    assert_eq!(out[..4], expected, "{out:?}");
    assert_eq!(
        out[4..],
        ["PostSimulation 1 false", "Heartbeat 1 false", "PreRender 1 false", "waited true"],
        "{out:?}"
    );
    let later: Vec<String> = (0..2).flat_map(|_| frame(&rt)).collect();
    assert!(!later.contains(&"once true".to_owned()), "{later:?}");
    assert!(!later.contains(&"waited true".to_owned()), "{later:?}");
}

#[test]
fn members_only_the_class_database_knows_read_and_write_as_before() {
    let rt = runtime();
    let out = run(
        &rt,
        r#"
        local function look(o) return o.Glare, o.Haze end
        local a, b = Instance.new("Atmosphere"), Instance.new("Atmosphere")
        for i = 1, 3 do print(look(a)) end
        a.Glare = 2.5
        print(a.Glare, b.Glare)
        a.Glare = 2.5
        a.Glare = 0
        print(a.Glare, b.Glare)
        local heard = 0
        b:GetPropertyChangedSignal("Glare"):Connect(function() heard += 1 end)
        b.Glare = 1
        b.Glare = 1
        print(b.Glare, heard)
        print(pcall(function() return a.Nothing end))
        "#,
    );
    assert_eq!(out[..3], ["0 0", "0 0", "0 0"]);
    assert_eq!(out[3..6], ["2.5 0", "0 0", "1 1"]);
    assert!(out[6].starts_with("false "), "{out:?}");
}

#[test]
fn a_layer_method_is_kept_for_each_object() {
    let rt = runtime();
    let out = run(
        &rt,
        r#"
        local a, b = Instance.new("Humanoid"), Instance.new("Humanoid")
        for i = 1, 3 do print(a:GetState().Name, b.GetState(a).Name, a.GetState == a.GetState) end
        a:Destroy()
        "#,
    );
    assert_eq!(out, ["Running Running true"; 3]);
    frame(&rt);
}

#[test]
fn the_same_parent_again_changes_nothing() {
    let rt = runtime();
    let out = run(
        &rt,
        r#"
        local a, b = Instance.new("Folder"), Instance.new("Folder")
        print(a.Parent)
        a.Parent = nil
        a.Parent = workspace
        b.Parent = workspace
        a.Parent = workspace
        print(a.Parent, workspace:GetChildren()[#workspace:GetChildren()] == b)
        a.Parent = nil
        a.Parent = nil
        print(a.Parent)
        a:Destroy()
        print(pcall(function() a.Parent = workspace end))
        "#,
    );
    assert_eq!(out[..3], ["nil", "Workspace true", "nil"]);
    assert!(out[3].starts_with("false "), "{out:?}");
}

#[test]
fn attributes_set_again_and_again_keep_their_events_and_checks() {
    let rt = runtime();
    let out = run(
        &rt,
        r#"
        local part = Instance.new("Part")
        part:GetAttributeChangedSignal("Speed"):Connect(function() print("heard", part:GetAttribute("Speed")) end)
        part.Parent = workspace
        for _, v in { 1, 1, "fast", "fast", true, Vector3.new(1, 2, 3) } do
            part:SetAttribute("Speed", v)
            print(part:GetAttribute("Speed"))
        end
        part:SetAttribute("Speed", nil)
        print(part:GetAttribute("Speed"))
        print(pcall(part.SetAttribute, part, "not a name", 1))
        print(pcall(part.SetAttribute, part, "RBXthing", 1))
        "#,
    );
    assert_eq!(out[..7], ["1", "1", "fast", "fast", "true", "1, 2, 3", "nil"]);
    assert!(out[7].starts_with("false ") && out[8].starts_with("false "), "{out:?}");
}

#[test]
fn a_property_reads_the_same_the_second_time() {
    let rt = runtime();
    let out = run(
        &rt,
        r#"
        local part = Instance.new("Part")
        local block = Instance.new("SpawnLocation")
        local other = Instance.new("SpringConstraint")
        local folder = Instance.new("Folder")
        folder.Name, part.Name = "Transparency", "Position"
        folder.Parent = part
        part.Parent = workspace
        local function look(o)
            return `{o.Name} {o.ClassName} {o.Parent} {o:IsA("BasePart")} {o:IsA("Constraint")} {o:IsA("Folder")}`
        end
        for i = 1, 3 do
            part.Transparency = i / 4
            part.Position = Vector3.new(i, 0, 0)
            part.Anchored = i == 2
            print(part.Transparency, part.Position, part.Anchored, part.Material.Name, part.CFrame.X)
        end
        for _, o in { part, block, other, folder, part, block, other, folder } do
            print(look(o))
        end
        -- A child called like a property that its parent does not have.
        folder.Name = "Text"
        print(typeof(part.Text), pcall(function() return folder.Transparency end))
        part.Parent = nil
        print(part.Parent, folder.Parent)
        part:Destroy()
        print(part.Name, part.Parent, folder.Parent, part.Transparency)
        "#,
    );
    assert_eq!(out[0], "0.25 1, 0, 0 false Plastic 1");
    assert_eq!(out[1], "0.5 2, 0, 0 true Plastic 2");
    assert_eq!(out[2], "0.75 3, 0, 0 false Plastic 3");
    let looks = [
        "Position Part Workspace true false false",
        "SpawnLocation SpawnLocation nil true false false",
        "SpringConstraint SpringConstraint nil false true false",
        "Transparency Folder Position false false true",
    ];
    assert_eq!(out[3..7], looks);
    assert_eq!(out[7..11], looks);
    assert!(out[11].starts_with("Instance false "), "{out:?}");
    assert_eq!(out[12..], ["nil Position", "Position nil nil 0.75"]);
}

#[test]
fn many_lists_of_descendants_stay_right() {
    let rt = runtime();
    let out = run(
        &rt,
        r#"
        -- More of them than are remembered at a time.
        local houses = {}
        for i = 1, 300 do
            local house = Instance.new("Model")
            house.Name = "House" .. i
            for j = 1, 50 do
                local p = Instance.new("Folder")
                p.Name = `{i} {j}`
                p.Parent = house
            end
            house.Parent = workspace
            houses[i] = house
        end
        local function check(from, to)
            local n = 0
            for i = from, to do
                local first = true
                for _, d in houses[i]:GetDescendants() do
                    assert(d.Parent == houses[i])
                    if first then assert(d.Name == i .. " 1") first = false end
                    n += 1
                end
            end
            return n
        end
        print(check(1, 300), check(1, 300), check(1, 100), check(1, 100), check(1, 100))
        for i = 1, 100, 10 do houses[i]:FindFirstChild(i .. " 50"):Destroy() end
        print(check(1, 100), check(1, 100), check(1, 300))
        "#,
    );
    assert_eq!(out, ["15000 15000 5000 5000 5000", "4990 4990 14990"]);
}

#[test]
fn a_class_made_as_another_answers_as_itself() {
    let rt = runtime();
    let out = run(
        &rt,
        r#"
        local model = Instance.new("Model")
        for _, class in { "WedgePart", "CornerWedgePart", "Part", "ViewportFrame" } do
            local o = Instance.new(class)
            o.Name = "A" .. class
            o.Parent = model
        end
        for i = 1, 2 do
            for _, o in model:GetChildren() do
                local is = {}
                for _, name in { "Instance", "Part", "WedgePart", "CornerWedgePart", "BasePart", "PVInstance",
                    "GuiObject", "Frame", "ViewportFrame", "Nothing", o.ClassName } do
                    table.insert(is, if o:IsA(name) then "1" else "0")
                end
                print(o.ClassName, table.concat(is))
            end
            for _, name in { "WedgePart", "Part", "Frame", "ViewportFrame", "BasePart" } do
                local a, b = model:FindFirstChildOfClass(name), model:FindFirstChildWhichIsA(name)
                print(name, a and a.Name, b and b.Name)
            end
        end
        local folder = Instance.new("Folder")
        folder.Parent = model.AWedgePart
        print(folder:FindFirstAncestorOfClass("WedgePart"), folder:FindFirstAncestorOfClass("Part"))
        print(model.AWedgePart:Clone():IsA("WedgePart"), model.AWedgePart:Clone().ClassName)
        "#,
    );
    let once = [
        "WedgePart 10101100001",
        "CornerWedgePart 10011100001",
        "Part 11001100001",
        "ViewportFrame 10000010101",
        "WedgePart AWedgePart AWedgePart",
        "Part APart APart",
        "Frame nil nil",
        "ViewportFrame AViewportFrame AViewportFrame",
        "BasePart nil AWedgePart",
    ];
    assert_eq!(out[..9], once);
    assert_eq!(out[9..18], once);
    assert_eq!(out[18..], ["AWedgePart nil", "true WedgePart"]);
}

#[test]
fn small_lists_of_descendants_notice_changes_deep_inside() {
    let rt = runtime();
    let out = run(
        &rt,
        r#"
        local house = Instance.new("Model")
        for i = 1, 20 do
            local room = Instance.new("Folder")
            room.Name = "R" .. i
            Instance.new("Folder", room).Name = "Deep" .. i
            room.Parent = house
        end
        house.Parent = workspace
        for _ = 1, 3 do house:GetDescendants() end
        print(#house:GetDescendants())
        local deep = Instance.new("Folder", house.R3.Deep3)
        print(#house:GetDescendants(), #house:GetDescendants())
        house.R4.Deep4.Parent = house.R3
        local list = house:GetDescendants()
        print(#list, table.find(list, house.R3.Deep4) ~= nil)
        deep:Destroy()
        print(#house:GetDescendants(), #house:GetDescendants())
        house.R3.Parent = workspace
        print(#house:GetDescendants(), #house:GetDescendants())
        house:Destroy()
        print(#house:GetDescendants(), #house:GetDescendants())
        "#,
    );
    assert_eq!(out, ["40", "41\t41", "41\ttrue", "40\t40", "37\t37", "0\t0"].map(|s| s.replace('\t', " ")));
}

#[test]
fn random_numbers_keep_to_their_range_and_seed() {
    let rt = runtime();
    let out = run(
        &rt,
        r#"
        local a, b = Random.new(7), Random.new(7)
        for _ = 1, 500 do
            local n = a:NextNumber()
            assert(n == b:NextNumber(0, 1) and n >= 0 and n < 1)
            local i = a:NextInteger(-3, 4)
            assert(i == b.NextInteger(b, -3, 4) and i >= -3 and i <= 4 and i % 1 == 0)
            local m = a:NextNumber(5, 6)
            assert(m == b:NextNumber(5, 6) and m >= 5 and m < 6)
        end
        print(a:Clone():NextNumber() == b:NextNumber())
        print((pcall(function() return a:NextInteger(2, 1) end)))
        print((pcall(function() return a:Nope() end)))
        print(typeof(a:NextUnitVector()))
        "#,
    );
    assert_eq!(out, ["true", "false", "false", "Vector3"]);
}

#[test]
fn tables_keyed_by_cells_hold_every_cell() {
    let rt = runtime();
    let out = run(
        &rt,
        r#"
        for _, step in { 1, 4, 8, 64, 1024, 0.5 } do
            local cells, count = {}, 0
            for x = -60, 60 do
                for z = -60, 60 do cells[(x * 1000003 + z) * step] = x * 1000 + z end
            end
            for x = -60, 60 do
                for z = -60, 60 do assert(cells[(x * 1000003 + z) * step] == x * 1000 + z) end
            end
            for _ in cells do count += 1 end
            assert(cells[61 * step] == nil)
            print(count)
        end
        "#,
    );
    assert_eq!(out, ["14641"; 6]);
}

#[test]
fn values_have_their_fields_and_keep_their_errors() {
    let rt = runtime();
    let out = run(
        &rt,
        r#"
        local function near(a, b) return math.abs(a - b) < 1e-5 end
        for _ = 1, 3 do
            local v, u, d, c = Vector2.new(3, 4), UDim2.new(1, 2, 3, 4), UDim.new(5, 6), Color3.new(0, 0.5, 1)
            assert(v.X == 3 and v.Y == 4 and v.Magnitude == 5)
            assert(u.X.Scale == 1 and u.X.Offset == 2 and u.Y.Scale == 3 and u.Y.Offset == 4)
            assert(u.X == UDim.new(1, 2) and d.Scale == 5 and d.Offset == 6)
            assert(c.R == 0 and c.G == 0.5 and c.B == 1)
            assert(UDim2.fromScale(1, 2) == UDim2.new(1, 0, 2, 0) and UDim2.fromOffset(1, 2) == UDim2.new(0, 1, 0, 2))
            assert(UDim2.new() == UDim2.new(0, 0, 0, 0))
            assert(Vector2.new() == Vector2.zero and Vector2.new(1) == Vector2.new(1, 0))
            local w = Vector3.new(0, 3, 4)
            assert(w.Magnitude == 5 and near(w.Unit.Y, 0.6) and w:Dot(Vector3.new(1, 1, 1)) == 7)
            local cf = CFrame.new(1, 2, 3)
            assert(cf.X == 1 and cf.Position == Vector3.new(1, 2, 3) and cf.LookVector == Vector3.new(0, 0, -1))
            assert(Enum.Material.Neon.Name == "Neon" and Enum.Material.Neon.Value == 288)
        end
        for _, bad in {
            function() return Vector2.new(1, 2).Nope end,
            function() return Enum.Material.Neon.Nope end,
            function() return Vector3.new(1, 2, 3).Nope end,
            function() Vector2.new(1, 2).X = 3 end,
            function() return workspace.Nope end,
        } do
            local ok, err = pcall(bad)
            print(ok, err ~= nil and tostring(err):find(debug.info(bad, "a") and "[NX]") ~= nil)
        end
        "#,
    );
    // (What the first two are asked for is nothing, rather than an error.)
    assert_eq!(out, ["true false", "true false", "false true", "false true", "false true"]);
}

#[test]
fn values_are_equal_when_what_they_hold_is() {
    let rt = runtime();
    let out = run(
        &rt,
        r#"
        local a, b = Instance.new("Part"), Instance.new("Part")
        a.Parent = workspace
        for _ = 1, 3 do
            print(
                a == workspace:FindFirstChild("Part"), a == b, a ~= b, a == nil,
                Vector2.new(1, 2) == Vector2.new(1, 2), Vector2.new(1, 2) == Vector2.new(1, 3),
                CFrame.new(1, 2, 3) == CFrame.new(1, 2, 3), CFrame.new(1, 2, 3) ~= CFrame.new(),
                Color3.new(1, 0, 0) == Color3.new(1, 0, 0), UDim.new(1, 2) == Vector2.new(1, 2),
                a.Material == Enum.Material.Plastic, a.Material == Enum.Material.Neon,
                Vector2.new(0 / 0, 1) == Vector2.new(0 / 0, 1)
            )
        end
        "#,
    );
    let line = "true false true false true false true true true false true false false";
    assert_eq!(out, [line; 3]);
}

#[test]
fn setting_a_property_tells_its_listeners_and_says_what_is_wrong() {
    let rt = runtime();
    let mut out = run(
        &rt,
        r#"
        local part = Instance.new("Part")
        part.Parent = workspace
        part:GetPropertyChangedSignal("Transparency"):Connect(function() print("seen", part.Transparency) end)
        part:GetPropertyChangedSignal("Name"):Connect(function() print("called", part.Name) end)
        for i = 1, 3 do part.Transparency = 0.5 end
        part.Name = "Part"
        part.Name = "Door"
        part.Material = Enum.Material.Neon
        part.Size = Vector3.new(1, 2, 3)
        part.Color = Color3.new(1, 0, 0)
        part.CFrame = CFrame.new(1, 2, 3) * CFrame.Angles(0, math.rad(90), 0)
        print(part.Material.Name, part.Size, part.Color == Color3.new(1, 0, 0), part.Orientation)
        for _, bad in {
            function() part.Transparency = "much" end,
            function() part.Material = Enum.PartType.Ball end,
            function() part.Size = 5 end,
            function() part.Parent = 5 end,
            function() part.ClassName = "Model" end,
            function() part.Nope = 1 end,
        } do
            print((pcall(bad)))
        end
        part:Destroy()
        print(part.Name, part.Parent, (pcall(function() part.Parent = workspace end)))
        "#,
    );
    let changes = rt.tree().borrow_mut().drain_changes();
    assert!(rt.fire_changes(&changes).is_empty());
    out.extend(rt.take_output().into_iter().map(|l| l.text));
    let mut heard: Vec<_> =
        out.extract_if(.., |l| l.starts_with("seen") || l.starts_with("called")).collect();
    heard.sort();
    assert_eq!(heard, ["called Door", "seen 0.5"]);
    assert_eq!(out[0], "Neon 1, 2, 3 true 0, 90, 0");
    assert_eq!(out[1..7], ["false"; 6]);
    assert_eq!(out[7], "Door nil false");
}

#[test]
fn joints_the_camera_and_tags_answer() {
    let rt = runtime();
    let out = run(
        &rt,
        r#"
        local weld = Instance.new("Weld")
        weld.Parent = workspace
        weld.C0 = CFrame.new(1, 2, 3) * CFrame.Angles(0, math.rad(30), 0)
        weld.C1 = CFrame.new(4, 5, 6)
        local _, turn = weld.C0:ToOrientation()
        print(weld.C0.Position, math.round(math.deg(turn)), weld.C1.Position)
        print((pcall(function() weld.C0 = 5 end)))
        local folder = Instance.new("Folder")
        local child = Instance.new("Folder")
        child.Name = "C0"
        child.Parent = folder
        print(folder.C0 == child, (pcall(function() folder.C0 = CFrame.new() end)))
        local camera = workspace.CurrentCamera or Instance.new("Camera", workspace)
        print(workspace.CurrentCamera == camera, typeof(camera.ViewportSize))
        camera.CFrame = CFrame.new(7, 8, 9)
        print(camera.CFrame.Position)
        weld:AddTag("Loose")
        print(weld:HasTag("Loose"), weld:HasTag("Tight"), (pcall(weld.HasTag, weld)))
        "#,
    );
    assert_eq!(
        out,
        ["1, 2, 3 30 4, 5, 6", "false", "true false", "true Vector2", "7, 8, 9", "true false false"]
    );
}

#[test]
fn small_values_compare_and_add_up_as_before() {
    let rt = runtime();
    let out = run(
        &rt,
        r#"
        local v, w = Vector2.new(3, 4), Vector2.new(1, 2)
        print(v.X, v.Y, v.Magnitude, v.Unit, v + w, v - w, v * w, v / w)
        print(v * 2, 2 * v, v / 2, 6 / w, v + 1, v:Dot(w), Vector2.new(), Vector2.new(5), Vector2.new("5", 6))
        print(v == Vector2.new(3, 4), v == w, v ~= w, v == 3, v == UDim2.new())
        for _, wrong in {
            function() return v + "a" end,
            function() return v.Nothing end,
            function() return v + nil end,
            function() return Vector2.new({}) end,
        } do
            print((pcall(wrong)))
        end
        local cf = CFrame.new(1, 2, 3)
        print(cf == CFrame.new(1, 2, 3), cf == CFrame.new(1, 2, 4), cf == CFrame.Angles(0, 1, 0))
        print(cf:FuzzyEq(CFrame.new(1, 2, 3.00005)), cf:FuzzyEq(CFrame.new(1, 2, 3.05)),
            cf:FuzzyEq(CFrame.new(1, 2, 3.05), 0.1), cf:FuzzyEq(cf, nil), (pcall(cf.FuzzyEq, cf, 1)))
        print(UDim2.new(1, 2, 3, 4) == UDim2.new(1, 2, 3, 4), UDim2.new(1, 2, 3, 4) == UDim2.new(1, 2, 3, 5),
            UDim.new(1, 2) == UDim.new(1, 2), UDim.new(1, 2) == UDim.new(1, 3))
        print(Color3.new(1, 0, 0) == Color3.new(1, 0, 0), Color3.new(1, 0, 0) == Color3.new(1, 0, 1))
        print(Enum.Material.Wood == Enum.Material.Wood, Enum.Material.Wood == Enum.Material.Plastic)
        local a, b = Instance.new("Part"), Instance.new("Part")
        print(a == a, a == b, a ~= b, a == nil, a == cf)
        "#,
    );
    assert_eq!(
        out,
        [
            "3 4 5 0.6, 0.8 4, 6 2, 2 3, 8 3, 2",
            "6, 8 6, 8 1.5, 2 6, 3 4, 5 11 0, 0 5, 0 5, 6",
            "true false true false false",
            "false",
            "true",
            "false",
            "false",
            "true false false",
            "true false true true false",
            "true false true false",
            "true false",
            "true false",
            "true false true false false",
        ]
    );
}

#[test]
fn members_kept_on_the_object_are_set_at_once_and_still_heard() {
    let rt = runtime();
    let out = run(
        &rt,
        r#"
        local sign, other = Instance.new("BillboardGui"), Instance.new("BillboardGui")
        print(sign.StudsOffsetWorldSpace, other.StudsOffsetWorldSpace)
        for i = 1, 3 do
            sign.StudsOffsetWorldSpace = Vector3.new(0, i, 0)
            print(sign.StudsOffsetWorldSpace, other.StudsOffsetWorldSpace)
        end
        local heard = 0
        other:GetPropertyChangedSignal("StudsOffsetWorldSpace"):Connect(function() heard += 1 end)
        for i = 1, 3 do other.StudsOffsetWorldSpace = Vector3.new(i, 0, 0) end
        print(other.StudsOffsetWorldSpace, heard)
        print((pcall(function() sign.StudsOffsetWorldSpace = 3 end)), sign.StudsOffsetWorldSpace)

        local turn = Instance.new("UIGradient")
        for i = 1, 3 do turn.Rotation = i * 10 print(turn.Rotation) end
        for i = 1, 2 do
            turn.Color = ColorSequence.new(Color3.new(i / 2, 0, 0), Color3.new(0, 1, 0))
            turn.Transparency = NumberSequence.new(i / 4, 1)
        end
        print(turn.Color.Keypoints[1].Value, turn.Transparency.Keypoints[1].Value)
        "#,
    );
    assert_eq!(out[..4], ["0, 0, 0 0, 0, 0", "0, 1, 0 0, 0, 0", "0, 2, 0 0, 0, 0", "0, 3, 0 0, 0, 0"]);
    assert_eq!(out[4], "3, 0, 0 3");
    assert_eq!(out[6..], ["10", "20", "30", "1, 0, 0 0.5"]);
}

#[test]
fn players_time_and_walking_are_answered_as_before() {
    let rt = runtime();
    let root = {
        let mut tree = rt.tree().borrow_mut();
        let workspace = tree.workspace();
        let model = tree.create(ClassKind::Model, "Walker").unwrap();
        tree.set_parent(model, Some(workspace)).unwrap();
        let humanoid = tree.create(ClassKind::Humanoid, "Humanoid").unwrap();
        tree.set_parent(humanoid, Some(model)).unwrap();
        let root = tree.create(ClassKind::Part, names::character::ROOT_PART).unwrap();
        tree.set_parent(root, Some(model)).unwrap();
        root
    };
    rt.set_velocities([(root, Vec3::new(3.0, 9.0, 0.0))].into());
    let out = run(
        &rt,
        r#"
        local walker = workspace.Walker.Humanoid
        for _ = 1, 2 do print(walker.MoveDirection, Instance.new("Humanoid").MoveDirection) end
        workspace.Walker.HumanoidRootPart.AssemblyLinearVelocity = Vector3.new(0.05, 5, 0)
        print(walker.MoveDirection)
        local players = game:GetService("Players")
        print(#players:GetPlayers(), (pcall(function() return workspace:GetPlayers() end)))
        local a = workspace:GetServerTimeNow()
        local b = workspace:GetServerTimeNow()
        print(b >= a, a > 1e9, (pcall(function() return players:GetServerTimeNow() end)))
        "#,
    );
    assert_eq!(out, ["1, 0, 0 0, 0, 0", "1, 0, 0 0, 0, 0", "0, 0, 0", "0 false", "true true false"]);
}

#[test]
fn members_the_layer_keeps_are_only_announced_where_heard() {
    let rt = runtime();
    let out = run(
        &rt,
        r#"
        local gui = Instance.new("ScreenGui")
        gui.Parent = workspace
        for _, name in { "Quiet", "Heard" } do
            local frame = Instance.new("Frame")
            frame.Name = name
            frame.Parent = gui
            -- Asking for a member the layer answers doesn't count as listening.
            print(frame.AbsoluteSize, frame.Interactable)
        end
        gui.Heard:GetPropertyChangedSignal("AbsoluteSize"):Connect(function() print("size") end)
        gui.Heard:GetPropertyChangedSignal("AbsolutePosition"):Connect(function() print("position") end)
        -- Kept by the layer, on a plain class and on one it makes itself.
        local value = Instance.new("CFrameValue")
        value:GetPropertyChangedSignal("Value"):Connect(function() print("value") end)
        value.Value = CFrame.new(1, 2, 3)
        local action = Instance.new("InputAction")
        action:GetPropertyChangedSignal("Enabled"):Connect(function() print("action") end)
        action.Enabled = false
        "#,
    );
    assert_eq!(out.len(), 4, "{out:?}");
    assert_eq!(out[2..], ["value", "action"]);
    let ids: Vec<_> = {
        let tree = rt.tree().borrow();
        let gui = tree.find_first_child(tree.workspace(), "ScreenGui").unwrap().unwrap();
        ["Quiet", "Heard"].map(|name| tree.find_first_child(gui, name).unwrap().unwrap()).to_vec()
    };
    let place = |x: f32, w: f32| rt.set_gui_rects(ids.iter().map(|id| (*id, [x, 0.0, w, 10.0])).collect());
    place(0.0, 10.0);
    frame(&rt);
    place(5.0, 10.0);
    assert_eq!(frame(&rt), ["position"]);
    place(5.0, 20.0);
    assert_eq!(frame(&rt), ["size"]);
}

#[test]
fn render_steps_run_again_after_all_were_unbound() {
    let rt = runtime();
    run(&rt, r#"game:GetService("RunService"):BindToRenderStep("a", 1, function() print("a") end)"#);
    assert_eq!(frame(&rt), ["a"]);
    run(&rt, r#"game:GetService("RunService"):UnbindFromRenderStep("a")"#);
    assert!(frame(&rt).is_empty());
    run(&rt, r#"game:GetService("RunService"):BindToRenderStep("b", 1, function() print("b") end)"#);
    assert_eq!(frame(&rt), ["b"]);
    assert_eq!(frame(&rt), ["b"]);
}

#[test]
fn hundreds_of_lists_are_remembered_and_let_go_of() {
    let rt = runtime();
    let out = run(
        &rt,
        r#"
        local houses = {}
        _G.houses = houses
        for i = 1, 600 do
            local house = Instance.new("Model")
            for j = 1, 60 do Instance.new("Folder", house).Name = "F" .. j end
            house.Parent = workspace
            houses[i] = house
        end
        for round = 1, 3 do
            local n = 0
            for _, house in houses do
                local list = house:GetDescendants()
                n += #list
                assert(list[60].Name == "F60")
                list[1] = nil
            end
            print(n)
        end
        houses[7].F3:Destroy()
        houses[8]:Destroy()
        houses[8] = nil
        "#,
    );
    assert_eq!(out, ["36000"; 3]);
    let gone = rt.tree().borrow().destroyed();
    assert_eq!(gone.len(), 62);
    rt.held(&gone);
    rt.collect_garbage();
    rt.collect_garbage();
    assert!(rt.held(&gone).is_empty());
    assert_eq!(run(&rt, "print(#_G.houses[7]:GetDescendants(), #_G.houses[9]:GetDescendants())"), ["59 60"]);
}

#[test]
fn numbers_join_text_as_they_print() {
    let rt = runtime();
    let out = run(
        &rt,
        r#"
        local all = { 0, -0, 1, -1, 9, 10, -10, 99999, 100000, 999999999, 1e9, -1e9, 2147483648, 1e15, 1e21, 1e22,
            0.1, -0.5, 1.5, 123456.789, 1e-7, 5e-324, 1/0, -1/0, 0/0, 2^53 }
        for _, n in all do
            local s = tostring(n)
            assert(n .. "" == s and "" .. n == s and n .. "," .. n == s .. "," .. s, s)
            assert(#s < 40 and (n ~= n or tonumber(s) == n), s)
        end
        print(-0 .. "", 10 .. 20, -7 .. "|" .. 0.25, 999999999 .. "", -120 .. "")
        local long = string.rep("x", 460)
        for i = 1, 60 do
            local pad = string.rep("y", i)
            local s = long .. pad .. 12345.5 .. "z"
            assert(#s == 460 + i + 7 + 1 and string.sub(s, -8) == "12345.5z")
        end
        print(pcall(function() return "a" .. 1 .. {} end))
        local joined = setmetatable({}, { __concat = function(a, b) return type(a) .. type(b) end })
        print(1 .. joined, "a" .. 1 .. joined, joined .. 1 .. 2)
        "#,
    );
    assert_eq!(out[0], "-0 1020 -7|0.25 999999999 -120");
    assert!(
        out[1].starts_with("false") && out[1].contains("attempt to concatenate number with table"),
        "{out:?}"
    );
    assert_eq!(out[2], "numbertable anumbertable tablestring");
}

#[test]
fn quick_reads_follow_every_change() {
    let rt = runtime();
    let out = run(
        &rt,
        r#"
        local part = Instance.new("Part")
        part.Parent = workspace
        local spot = Instance.new("Attachment")
        spot.Position = Vector3.new(0, 1, 0)
        spot.Parent = part
        local value = Instance.new("ObjectValue")
        local function look()
            return part.Name, part.ClassName, part.Parent and part.Parent.Name, part.Anchored, part.Transparency,
                part.Position, spot.WorldPosition, value.Value and value.Value.Name
        end
        for _ = 1, 2 do print(look()) end
        part.Name = ""
        part.Anchored = true
        part.Transparency = 0.5
        part.Position = Vector3.new(1, 2, 3)
        value.Value = part
        print(look())
        part.Name = string.rep("n", 300)
        print(#part.Name, value.Value == part, spot.Parent == part, spot.Parent.Parent == workspace)
        part.Parent = nil
        print(part.Parent, spot.WorldPosition)
        spot.Parent = nil
        print(spot.WorldPosition)
        part:Destroy()
        print(#part.Name, part.Parent, part.ClassName)
        local n = 0
        for i = 1, 20000 do
            part.Name = "Name " .. i
            n += #part.Name
        end
        print(n)
        print(pcall(function() return part.NoSuchThing end))
        "#,
    );
    assert_eq!(out[0], out[1]);
    assert_eq!(out[0], "Part Part Workspace false 0 0, 0, 0 0, 1, 0 nil");
    assert_eq!(out[2], " Part Workspace true 0.5 1, 2, 3 1, 3, 3 ");
    assert_eq!(out[3], "300 true true true");
    assert_eq!(out[4], "nil 1, 3, 3");
    assert_eq!(out[5], "0, 1, 0");
    assert_eq!(out[6], "300 nil Part");
    assert_eq!(out[7], "188894");
    assert!(out[8].starts_with("false"), "{out:?}");
}

#[test]
fn services_and_equality_answer_as_before() {
    let rt = runtime();
    let out = run(
        &rt,
        r#"
        local players = game:GetService("Players")
        print(players == game:GetService("Players"), players.Name)
        print(game:GetService("RunService") == game:GetService("RunService"))
        print((pcall(function() return game:GetService("Nope") end)))
        print((pcall(function() return workspace:GetService("Players") end)))
        print((pcall(game.GetService, workspace, "Players")))
        local a, b = Instance.new("Part"), Instance.new("Part")
        print(a == a, a == b, a ~= b, a == nil, a == Vector3.zero)
        "#,
    );
    assert_eq!(out, ["true Players", "true", "false", "false", "false", "true false true false false"]);
}

#[test]
fn values_and_health_set_quickly_say_what_the_long_way_says() {
    let rt = runtime();
    run(
        &rt,
        r#"
        _G.int = Instance.new("IntValue")
        _G.int.Value = 2.6
        _G.str = Instance.new("StringValue")
        _G.str.Value = 5
        local model = Instance.new("Model")
        _G.h = Instance.new("Humanoid")
        _G.h.Parent = model
        _G.h.Health = 500
        _G.heard = {}
        _G.watched = Instance.new("NumberValue")
        _G.watched.Changed:Connect(function(v) table.insert(_G.heard, v) end)
        "#,
    );
    let out = run(
        &rt,
        r#"
        print(_G.int.Value, _G.str.Value, _G.h.Health)
        _G.h.Health = -5
        print(_G.h.Health)
        _G.watched.Value = 3
        _G.watched.Value = 3
        _G.watched.Value = 4
        print(table.concat(_G.heard, ","))
        print((pcall(function() _G.int.Value = {} end)))
        "#,
    );
    assert_eq!(out, ["3 5 100", "0", "3,4", "false"]);
    frame(&rt);
    let out = run(&rt, "print(table.concat(_G.heard, ','))");
    assert_eq!(out, ["3,4"]);
}

#[test]
fn colours_and_sizes_made_quickly_are_the_same() {
    let rt = runtime();
    let out = run(
        &rt,
        r#"
        print(Color3.new(1, 0.5) == Color3.new(1, 0.5, 0), Color3.fromRGB(255, 0, 51))
        print(UDim2.new(1, 2, 3, 4), UDim2.fromScale(0.5), UDim2.fromOffset(nil, 7))
        print(UDim.new(1, 2), Vector2.new(3), Vector2.new())
        print(Color3.new("1", 0, 0) == Color3.new(1, 0, 0))
        print((pcall(Color3.new, {})))
        "#,
    );
    assert_eq!(
        out,
        [
            "true 1, 0, 0.2",
            "{1, 2}, {3, 4} {0.5, 0}, {0, 0} {0, 0}, {0, 7}",
            "1, 2 3, 0 0, 0",
            "true",
            "false"
        ]
    );
}

#[test]
fn render_steps_count_as_their_scripts_time() {
    let rt = runtime();
    run(
        &rt,
        r#"game:GetService("RunService"):BindToRenderStep("busy", 1, function()
            local t = os.clock()
            while os.clock() - t < 0.005 do end
        end)"#,
    );
    frame(&rt);
    let times = rt.script_times();
    assert!(times.iter().any(|(name, seconds, _)| name == "test" && *seconds >= 0.005), "{times:?}");
}

#[test]
fn a_failing_render_step_does_not_stop_the_others() {
    let rt = runtime();
    run(
        &rt,
        r#"
        local RunService = game:GetService("RunService")
        RunService:BindToRenderStep("fails", 1, function() error("oops") end)
        RunService:BindToRenderStep("waits", 2, function() task.wait() print("waited") end)
        RunService:BindToRenderStep("after", 3, function() print("after") end)
        "#,
    );
    let errors = rt.step(1.0 / 60.0);
    assert!(errors.iter().any(|e| format!("{e:?}").contains("oops")), "{errors:?}");
    rt.step(1.0 / 60.0);
    let out: Vec<String> = rt.take_output().into_iter().map(|l| l.text).collect();
    assert!(out.iter().any(|l| l == "after"), "{out:?}");
    assert!(out.iter().any(|l| l == "waited"), "{out:?}");
}

#[test]
fn members_with_limits_keep_to_them_when_set_again() {
    let rt = runtime();
    let out = run(
        &rt,
        r#"
        local cam = workspace.CurrentCamera
        local sizes = {}
        for _, size in { 20, 0, 30, 0 } do
            cam.OrthographicSize = size
            table.insert(sizes, cam.OrthographicSize)
        end
        print(table.concat(sizes, " "))
        "#,
    );
    assert_eq!(out, ["20 0.001 30 0.001"]);
}

#[test]
fn a_heard_member_fires_beside_one_that_is_not() {
    let rt = runtime();
    let out = run(
        &rt,
        r#"
        local cam = workspace.CurrentCamera
        cam.HeadLocked = true
        cam.HeadScale = 2
        local n = 0
        cam:GetPropertyChangedSignal("HeadScale"):Connect(function() n += 1 end)
        for i = 3, 5 do
            cam.HeadLocked = i % 2 == 0
            cam.HeadScale = i
        end
        task.wait()
        print(n, cam.HeadScale, cam.HeadLocked)
        "#,
    );
    let out = if out.is_empty() { frame(&rt) } else { out };
    assert_eq!(out, ["3 5 false"]);
}

#[test]
fn math_noise_called_directly_matches_a_plain_call() {
    let rt = runtime();
    let out = run(
        &rt,
        r#"
        local plain = { f = math.noise }
        local same = true
        for i = 1, 200 do
            local x, y, z = i * 0.37 - 20, i * 0.11, i * -0.53
            if math.noise(x) ~= plain.f(x) or math.noise(x, y) ~= plain.f(x, y)
                or math.noise(x, y, z) ~= plain.f(x, y, z) or math.noise(x, nil, z) ~= plain.f(x, nil, z) then
                same = false
            end
        end
        print(same, pcall(math.noise, "a"))
        "#,
    );
    assert_eq!(out.len(), 1);
    assert!(out[0].starts_with("true false"), "{out:?}");
}

#[test]
fn random_made_quickly_matches_the_long_way() {
    let rt = runtime();
    let out = run(
        &rt,
        r#"
        local a, b = Random.new(42), Random.new("42")
        print(typeof(a), a:NextNumber() == b:NextNumber(), a:NextInteger(1, 9) == b:NextInteger(1, 9))
        print(typeof(Random.new()), typeof(Random.new(nil)), pcall(Random.new, {}))
        "#,
    );
    assert_eq!(out.len(), 2);
    assert_eq!(out[0], "Random true true");
    assert!(out[1].starts_with("Random Random false"), "{out:?}");
}

#[test]
fn maths_answered_quickly_match_the_long_way() {
    let rt = runtime();
    let out = run(
        &rt,
        r#"
        local function same(a, b)
            if typeof(a) ~= typeof(b) then return false end
            if typeof(a) == "CFrame" then
                local x, y = { a:GetComponents(nil) }, { b:GetComponents(nil) }
                for i = 1, 12 do if x[i] ~= y[i] then return false end end
                return true
            end
            return a == b
        end
        local function list(...) return table.pack(...) end
        local function all(x, y)
            if x.n ~= y.n then return false end
            for i = 1, x.n do if not same(x[i], y[i]) then return false end end
            return true
        end
        local ok = {}
        for i = 1, 50 do
            local cf = CFrame.new(i, -i * 0.5, 3) * CFrame.Angles(i * 0.31, -i * 0.17, i * 0.07)
            local other = CFrame.Angles(i * 0.05, 0.4, -i * 0.02)
            local quick = {
                ToOrientation = list(cf:ToOrientation()),
                ToEulerAnglesXYZ = list(cf:ToEulerAnglesXYZ()),
                ToEulerAnglesYXZ = list(cf:ToEulerAnglesYXZ()),
                GetComponents = list(cf:GetComponents()),
                components = list(cf:components()),
                ToAxisAngle = list(cf:ToAxisAngle()),
                Orthonormalize = list(cf:Orthonormalize()),
            }
            for m, got in quick do
                ok[m] = (ok[m] ~= false) and all(got, list(cf[m](cf)))
            end
            ok.AngleBetween = (ok.AngleBetween ~= false) and cf:AngleBetween(other) == cf.AngleBetween(cf, other)
            local axis = Vector3.new(i, 1, -2)
            ok.fromAxisAngle = (ok.fromAxisAngle ~= false) and same(CFrame.fromAxisAngle(axis, i * 0.1), CFrame.fromAxisAngle(axis, tostring(i * 0.1)))
            ok.fromOrientation = (ok.fromOrientation ~= false) and same(CFrame.fromOrientation(i * 0.1, -0.3, i * 0.02), CFrame.fromOrientation(tostring(i * 0.1), "-0.3", tostring(i * 0.02)))
            local a, b = Color3.new(i / 50, 0.2, 1 - i / 50), Color3.fromRGB(10, i * 5, 200)
            ok.Lerp = (ok.Lerp ~= false) and a:Lerp(b, i / 50) == a.Lerp(a, b, i / 50)
            ok.ToHSV = (ok.ToHSV ~= false) and all(list(a:ToHSV()), list(a.ToHSV(a)))
            local v, w = Vector3.new(i - 25, -i * 0.5, 0), Vector3.new(3, i * 0.25 - 4, -0)
            local quick = { Abs = v:Abs(), Floor = v:Floor(), Ceil = v:Ceil(), Sign = v:Sign() }
            for m, got in quick do
                ok[m] = (ok[m] ~= false) and got == v[m](v)
            end
            ok.Min = (ok.Min ~= false) and v:Min(w, -v) == vector.min(v, w, -v)
            ok.Max = (ok.Max ~= false) and v:Max(w) == vector.max(v, w) and v:Max() == v
            ok.FuzzyEq = (ok.FuzzyEq ~= false) and v:FuzzyEq(w, 0.5) == v.FuzzyEq(v, w, 0.5) and v:FuzzyEq(v + Vector3.new(1e-6, 0, 0)) and not v:FuzzyEq(w, 0.1)
        end
        local names = {}
        for k, v in ok do if not v then table.insert(names, k) end end
        table.sort(names)
        print(#names == 0, table.concat(names, " "))
        print(pcall(function() return Vector3.one:Min(1) end))
        print(pcall(function() return Color3.new():Lerp(Vector3.one, 0.5) end))
        print(pcall(function() return CFrame.new():Nope() end))
        "#,
    );
    assert_eq!(out[0], "true ", "{out:?}");
    assert!(out[1].starts_with("false"), "{out:?}");
    assert!(out[2].starts_with("false"), "{out:?}");
    assert!(out[3].starts_with("false") && out[3].contains("Nope"), "{out:?}");
}

#[test]
fn events_read_again_are_the_same_event() {
    let rt = runtime();
    let out = run(
        &rt,
        r#"
        local part = Instance.new("Part")
        part.Parent = workspace
        print(part.Touched == part.Touched, part.Changed == part.Touched, typeof(part.Changed))
        local event = Instance.new("BindableEvent")
        local heard = 0
        for _ = 1, 3 do event.Event:Connect(function(n) heard += n end) end
        event:Fire(2)
        print(heard)
        part:Destroy()
        event:Destroy()
        print(typeof(part.Changed), part.Changed == part.Changed)
        "#,
    );
    assert_eq!(out, ["true false RBXScriptSignal", "6", "RBXScriptSignal true"], "{out:?}");
}

#[test]
fn value_objects_tell_their_handlers_the_new_value() {
    let rt = runtime();
    let out = run(
        &rt,
        r#"
        for _, class in { "IntValue", "NumberValue", "BoolValue", "StringValue" } do
            local v = Instance.new(class)
            v.Changed:Connect(function(value) print(class, value, v.Value == value) end)
            if class == "BoolValue" then v.Value = true v.Value = true
            elseif class == "StringValue" then v.Value = "hi" v.Value = "hi"
            else v.Value = 3 v.Value = 3 end
            print("set", class)
        end
        "#,
    );
    assert_eq!(
        out,
        [
            "IntValue 3 true",
            "set IntValue",
            "NumberValue 3 true",
            "set NumberValue",
            "BoolValue true true",
            "set BoolValue",
            "StringValue hi true",
            "set StringValue",
        ],
        "{out:?}"
    );
    assert!(frame(&rt).is_empty());
}

#[test]
fn waiting_for_an_event_gives_what_it_fired_with() {
    let rt = runtime();
    let out = run(
        &rt,
        r#"
        local event = Instance.new("BindableEvent")
        task.spawn(function() print("got", event.Event:Wait()) end)
        local cancelled = task.spawn(function() event.Event:Wait() print("never") end)
        task.cancel(cancelled)
        local wrapped = coroutine.wrap(function() print("wrapped", event.Event:Wait()) end)
        wrapped()
        print("before")
        event:Fire(1, "two")
        print("after")
        event:Fire(3)
        "#,
    );
    assert_eq!(out, ["before", "got 1 two", "wrapped 1 two", "after"], "{out:?}");
    assert!(frame(&rt).is_empty());
}
