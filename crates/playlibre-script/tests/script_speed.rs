use std::time::Instant;

use playlibre_instance::InstanceTree;
use playlibre_script::ScriptRuntime;

const SETUP: &str = r#"
    local p = Instance.new("Part")
    p.Name = "P"
    p.Parent = workspace
    local m = Instance.new("Model")
    m.Parent = workspace
    local h = Instance.new("Humanoid")
    h.Parent = m
    local v = Instance.new("NumberValue")
    v.Parent = workspace
    local b = Instance.new("BindableEvent")
    b.Parent = workspace
    _G.p, _G.m, _G.h, _G.v, _G.b = p, m, h, v, b
"#;

fn time(rt: &ScriptRuntime, body: &str) -> f64 {
    let code = format!(
        "local p, m, h, v, b = _G.p, _G.m, _G.h, _G.v, _G.b\nlocal t = os.clock()\nfor i = 1, 100000 do\n{body}\nend\n_G.took = os.clock() - t"
    );
    rt.run("bench", &code).unwrap();
    let t = Instant::now();
    rt.run("bench", &code).unwrap();
    t.elapsed().as_secs_f64() * 1e4
}

#[test]
#[ignore = "timing; run by hand"]
fn script_hot_paths() {
    let rt = ScriptRuntime::new_with_tree(InstanceTree::new()).unwrap();
    rt.run("setup", SETUP).unwrap();
    let cases = [
        ("read Position", "local x = p.Position"),
        ("read Name", "local x = p.Name"),
        ("read Parent", "local x = p.Parent"),
        ("read Health", "local x = h.Health"),
        ("read Value", "local x = v.Value"),
        ("read child", "local x = m.Humanoid"),
        ("write Value", "v.Value = i"),
        ("write Transparency", "p.Transparency = 0.5"),
        ("write Position", "p.Position = Vector3.new(i, 0, 0)"),
        ("FindFirstChild", "local x = m:FindFirstChild('Humanoid')"),
        ("IsA", "local x = p:IsA('BasePart')"),
        ("GetAttribute", "local x = p:GetAttribute('A')"),
        ("Fire none", "b:Fire(i)"),
        ("Connect", "b.Event:Connect(print):Disconnect()"),
        ("signal index", "local x = p.Touched"),
        ("GetPropertyChangedSignal", "local x = p:GetPropertyChangedSignal('Position')"),
        ("task.spawn", "task.spawn(function() end)"),
        ("coroutine.wrap", "coroutine.wrap(function() end)()"),
        ("pcall", "pcall(function() end)"),
        ("Fire one handler", "b:Fire(1)"),
        ("write heard Value", "v.Value = i"),
    ];
    let only = std::env::var("ONLY").ok();
    let picked = |name: &str| only.as_deref().is_none_or(|o| o == name);
    for (name, body) in cases {
        if !picked(name) {
            continue;
        }
        if name == "Fire one handler" {
            rt.run("setup", "local n = 0 _G.b.Event:Connect(function(x) n += x end)").unwrap();
        }
        if name == "write heard Value" {
            rt.run("setup", "local n = 0 _G.v.Changed:Connect(function(x) n += 1 end)").unwrap();
        }
        println!("{name:>28}: {:7.1} ns", time(&rt, body));
    }

    for (name, code) in [
        ("task.wait", "for i = 1, 2000 do task.spawn(function() while true do task.wait() end end) end"),
        ("wait", "for i = 1, 2000 do task.spawn(function() while true do wait() end end) end"),
        ("defer", "local function f() task.defer(f) end for i = 1, 2000 do task.defer(f) end"),
        ("delay", "local function f() task.delay(0, f) end for i = 1, 2000 do task.delay(0, f) end"),
        (
            "Heartbeat",
            "local RS = game:GetService('RunService') for i = 1, 2000 do RS.Heartbeat:Connect(function(dt) end) end",
        ),
        (
            "Heartbeat:Wait",
            "local RS = game:GetService('RunService') for i = 1, 2000 do task.spawn(function() while true do RS.Heartbeat:Wait() end end) end",
        ),
    ] {
        if !picked(name) {
            continue;
        }
        let rt = ScriptRuntime::new_with_tree(InstanceTree::new()).unwrap();
        rt.run("setup", code).unwrap();
        for _ in 0..10 {
            rt.step(1.0 / 60.0);
        }
        let t = Instant::now();
        for _ in 0..100 {
            rt.step(1.0 / 60.0);
        }
        let us = t.elapsed().as_secs_f64() * 1e6 / 100.0 / 2000.0;
        println!("{name:>28}: {:7.1} ns each a frame", us * 1e3);
    }
}
