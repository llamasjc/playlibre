//! What scripts rely on around errors, events and new instances.

use playlibre_script::ScriptRuntime;

mod common;

use common::runtime;

const CHECKS: &str = r#"
    local function eq(a, b)
        if a ~= b then error(`got {a}, wanted {b}`, 2) end
    end
"#;

fn run(rt: &ScriptRuntime, src: &str) {
    if let Err(err) = rt.run("test", &format!("{CHECKS}{src}")) {
        panic!("script failed: {err}");
    }
}

fn step(rt: &ScriptRuntime) {
    for _ in 0..3 {
        let changes = rt.tree().borrow_mut().drain_changes();
        let mut errors = rt.fire_changes(&changes);
        errors.extend(rt.step(1.0 / 60.0));
        assert!(errors.is_empty(), "{errors:?}");
    }
}

#[test]
fn caught_errors_are_text() {
    let rt = runtime();
    run(
        &rt,
        r#"
        local function caught(f)
            local ok, err = pcall(f)
            eq(ok, false)
            eq(type(err), "string")
            eq(string.find(err, "stack traceback", 1, true), nil)
            return err
        end
        eq(caught(function() return workspace.Nope end), 'Nope is not a valid member of Workspace "Workspace"')
        eq(caught(function() workspace:WaitForChild() end), "Argument 1 missing or nil")
        eq(caught(function() workspace.Name = Vector3.one end), "Unable to assign property Name. string expected, got Vector3")
        local f = Instance.new("BindableFunction")
        f.OnInvoke = function() error("inside", 0) end
        eq(caught(function() f:Invoke() end), "inside")
        local gone = Instance.new("Folder")
        gone:Destroy()
        eq(
            caught(function() gone.Parent = workspace end),
            "The Parent property of Folder is locked, current parent: NULL, new parent Workspace"
        )
        local ok, err = coroutine.resume(coroutine.create(function() Instance.new("Nope") end))
        eq(err, 'Unable to create an Instance of type "Nope"')
        local _, code = pcall(error, { code = 5 })
        eq(code.code, 5)
    "#,
    );
}

#[test]
fn uncaught_errors_say_where() {
    let rt = runtime();
    let err = rt.run("Main", "local x = 1\nworkspace.Nope = x").unwrap_err().message;
    assert!(err.contains("Nope is not a valid member of Workspace"), "{err}");
    assert!(err.contains("Main:2:"), "{err}");
}

#[test]
fn events_leave_out_what_came_before_connecting() {
    let rt = runtime();
    run(
        &rt,
        r#"
        _G.n = 0
        local p = Instance.new("Part")
        p.Parent = workspace
        p.Name = "A"
        workspace.ChildAdded:Connect(function() _G.n += 1 end)
        p:GetPropertyChangedSignal("Name"):Connect(function() _G.n += 10 end)
        p.Name = "B"
        workspace.ChildAdded:Once(function(c) _G.n += 100 end)
    "#,
    );
    step(&rt);
    run(&rt, "eq(_G.n, 10) Instance.new('Folder', workspace)");
    step(&rt);
    run(&rt, "eq(_G.n, 111)");
}

#[test]
fn tag_events_follow_what_is_in_the_game() {
    let rt = runtime();
    run(
        &rt,
        r#"
        local tags = game:GetService("CollectionService")
        _G.log = ""
        tags:GetInstanceAddedSignal("T"):Connect(function(i) _G.log ..= "+" .. i.Name end)
        tags:GetInstanceRemovedSignal("T"):Connect(function(i) _G.log ..= "-" .. i.Name end)
        _G.model = Instance.new("Model")
        local p = Instance.new("Part", _G.model)
        p.Name = "P"
        p:AddTag("T")
    "#,
    );
    step(&rt);
    run(&rt, "eq(_G.log, '') _G.model.Parent = workspace");
    step(&rt);
    run(&rt, "eq(_G.log, '+P') _G.model.Parent = nil");
    step(&rt);
    run(&rt, "eq(_G.log, '+P-P') _G.model.Parent = workspace");
    step(&rt);
    run(&rt, "eq(_G.log, '+P-P+P') _G.model:Destroy()");
    step(&rt);
    run(&rt, "eq(_G.log, '+P-P+P-P')");
}

#[test]
fn tables_sent_through_events_are_copies() {
    let rt = runtime();
    run(
        &rt,
        r#"
        local e = Instance.new("BindableEvent")
        local sent = setmetatable({ list = { 1, 2 }, f = print }, { __index = { extra = 1 } })
        e.Event:Connect(function(t) _G.got = t end)
        e:Fire(sent)
        eq(_G.got == sent, false)
        eq(_G.got.list[2], 2)
        eq(_G.got.f, print)
        eq(_G.got.extra, nil)
        e:Fire({ "a", "b", k = "c" })
        eq(#_G.got, 2)
        eq(_G.got.k, nil)
        local loop = {}
        loop.loop = loop
        local ok, err = pcall(e.Fire, e, loop)
        eq(ok, false)
        eq(err, "tables cannot be cyclic")
    "#,
    );
}

#[test]
fn new_instances_start_as_documented() {
    let rt = runtime();
    run(
        &rt,
        r#"
        eq(Instance.new("Part").Size, Vector3.new(4, 1.2, 2))
        eq(Instance.new("TrussPart").Size, Vector3.new(2, 2, 2))
        eq(Instance.new("Part").BrickColor.Name, "Medium stone grey")
        local label = Instance.new("TextLabel")
        eq(label.Size, UDim2.new())
        eq(label.TextSize, 8)
        eq(label.BorderSizePixel, 1)
        eq(Instance.new("UIListLayout").SortOrder, Enum.SortOrder.Name)
        eq(Instance.new("RopeConstraint").Visible, false)
        eq(Instance.new("BillboardGui").StudsOffset, Vector3.zero)
        eq(Instance.new("ScrollingFrame").ClipsDescendants, true)
    "#,
    );
}

#[test]
fn values_compare_by_what_they_hold() {
    let rt = runtime();
    run(
        &rt,
        r#"
        eq(NumberRange.new(1, 2), NumberRange.new(1, 2))
        eq(NumberSequence.new(1), NumberSequence.new(1))
        eq(ColorSequence.new(Color3.new(1, 0, 0)), ColorSequence.new(Color3.new(1, 0, 0)))
        eq(NumberRange.new(1, 2) == NumberRange.new(1, 3), false)
        local json = game:GetService("HttpService")
        eq(select(2, pcall(json.JSONDecode, json, "{")), "Can't parse JSON")
    "#,
    );
}

#[test]
fn typeof_names_what_it_is_given() {
    let rt = runtime();
    run(
        &rt,
        r#"
        for _, name in { "Lighting", "RunService", "TweenService", "HttpService", "BadgeService", "Players", "Stats" } do
            eq(typeof(game:GetService(name)), "Instance")
        end
        eq(typeof(Rect.new(0, 0, 1, 1)), "Rect")
        eq(typeof(Font.fromEnum(Enum.Font.Arial)), "Font")
        eq(typeof(Enum), "Enums")
        eq(typeof(Enum.Font), "Enum")
        eq(typeof(Enum.Font.Arial), "EnumItem")
        eq(typeof({}), "table")
        eq(typeof(setmetatable({}, { __type = "Mine" })), "table")
        eq(type(game:GetService("Stats").Network.ServerStatsItem["Data Ping"]:GetValue()), "number")
    "#,
    );
}
