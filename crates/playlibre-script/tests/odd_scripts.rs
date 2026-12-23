//! Valid scripts that do odd things (cycles, deep nesting, huge values,
//! re-entrant callbacks) must fail as script errors, never panic or hang.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::time::{Duration, Instant};

use playlibre_script::ScriptRuntime;

const SLOW: Duration = Duration::from_secs(5);

const SCRIPTS: &[(&str, &str)] = &[
    (
        "cyclic json",
        "local t = {} t.t = t pcall(function() game:GetService('HttpService'):JSONEncode(t) end)",
    ),
    (
        "deep json",
        "local t = {} local c = t for i = 1, 100000 do c[1] = {} c = c[1] end pcall(function() game:GetService('HttpService'):JSONEncode(t) end)",
    ),
    (
        "deep json text",
        "pcall(function() game:GetService('HttpService'):JSONDecode(string.rep('[', 200000)) end)",
    ),
    (
        "odd json",
        "for _, s in {'', 'nul', '1e999', '-1e999', '\"\\\\ud800\"', '{\"a\":}', '[1,]', '\"\\0\"'} do pcall(function() game:GetService('HttpService'):JSONDecode(s) end) end",
    ),
    (
        "cyclic remote",
        "local r = Instance.new('RemoteEvent') r.Parent = game.ReplicatedStorage local t = {} t[1] = t pcall(function() r:FireAllClients(t) end) pcall(function() r:FireServer(t) end)",
    ),
    (
        "deep remote",
        "local r = Instance.new('RemoteEvent') r.Parent = game.ReplicatedStorage local t = {} local c = t for i = 1, 100000 do c[1] = {} c = c[1] end pcall(function() r:FireAllClients(t) end)",
    ),
    (
        "cyclic bindable",
        "local b = Instance.new('BindableEvent') b.Event:Connect(function(x) end) local t = {} t.t = t pcall(function() b:Fire(t) end)",
    ),
    (
        "deep bindable",
        "local b = Instance.new('BindableFunction') b.OnInvoke = function(x) return x end local t = {} local c = t for i = 1, 100000 do c.x = {} c = c.x end pcall(function() b:Invoke(t) end)",
    ),
    (
        "recursive invoke",
        "local b = Instance.new('BindableFunction') b.OnInvoke = function() return b:Invoke() end pcall(function() b:Invoke() end)",
    ),
    (
        "recursive event",
        "local b = Instance.new('BindableEvent') b.Event:Connect(function() b:Fire() end) pcall(function() b:Fire() end)",
    ),
    (
        "recursive changed",
        "local p = Instance.new('Part') p.Changed:Connect(function() p.Transparency = math.random() end) p.Transparency = 0.5",
    ),
    (
        "recursive child added",
        "local f = Instance.new('Folder') f.Parent = workspace f.ChildAdded:Connect(function(c) Instance.new('Folder').Parent = f end) Instance.new('Folder').Parent = f",
    ),
    (
        "deep tree",
        "local p = workspace for i = 1, 20000 do local f = Instance.new('Folder') f.Parent = p p = f end pcall(function() workspace:GetDescendants() end) pcall(function() workspace:Clone() end) pcall(function() p:GetFullName() end)",
    ),
    (
        "deep clone",
        "local p = Instance.new('Model') local top = p for i = 1, 20000 do local f = Instance.new('Model') f.Parent = p p = f end pcall(function() top:Clone() end) top.Parent = workspace top:Destroy()",
    ),
    (
        "parent loop",
        "local a, b = Instance.new('Folder'), Instance.new('Folder') b.Parent = a pcall(function() a.Parent = b end) pcall(function() a.Parent = a end)",
    ),
    (
        "destroyed use",
        "local p = Instance.new('Part') p.Parent = workspace p:Destroy() pcall(function() p.Parent = workspace end) pcall(function() p:Clone() end) pcall(function() p.Position = Vector3.new() end) pcall(function() p:GetChildren() end)",
    ),
    (
        "odd attributes",
        "local p = Instance.new('Part') for _, v in {0/0, math.huge, -math.huge, string.rep('a', 200000), Vector3.new(0/0, 0, 0), CFrame.new(0/0, 0, 0)} do pcall(function() p:SetAttribute('a', v) end) pcall(function() p:SetAttribute(string.rep('x', 1000), v) end) pcall(function() p:SetAttribute('', v) end) end",
    ),
    (
        "odd tags",
        "local cs = game:GetService('CollectionService') local p = Instance.new('Part') for i = 1, 1000 do pcall(function() cs:AddTag(p, tostring(i)) end) end pcall(function() cs:AddTag(p, '') end) pcall(function() cs:AddTag(p, string.rep('t', 100000)) end) cs:GetTagged('1')",
    ),
    (
        "huge strings",
        "local s = string.rep('x', 1e7) local p = Instance.new('Part') pcall(function() p.Name = s end) local t = Instance.new('TextLabel') pcall(function() t.Text = s end)",
    ),
    (
        "odd udim",
        "local f = Instance.new('Frame') f.Parent = Instance.new('ScreenGui') pcall(function() f.Size = UDim2.new(0/0, 2^31, math.huge, -2^31) end) pcall(function() f.Position = UDim2.fromOffset(1e300, -1e300) end)",
    ),
    (
        "odd tweens",
        "local p = Instance.new('Part') p.Parent = workspace local ts = game:GetService('TweenService') for _, t in {0, -1, 0/0, math.huge, 1e-300} do pcall(function() ts:Create(p, TweenInfo.new(t, Enum.EasingStyle.Elastic, Enum.EasingDirection.In, -1, true, t), {Position = Vector3.new(0/0, 0, 0), Transparency = 0/0}):Play() end) end",
    ),
    (
        "odd waits",
        "for _, t in {0/0, math.huge, -math.huge, -1, 1e300} do task.delay(t, function() end) task.spawn(function() task.wait(t) end) pcall(function() game:GetService('Debris'):AddItem(Instance.new('Part'), t) end) end",
    ),
    ("many threads", "for i = 1, 20000 do task.spawn(function() task.wait() end) end"),
    (
        "coroutine games",
        "local co co = coroutine.create(function() pcall(coroutine.resume, co) coroutine.yield() end) coroutine.resume(co) pcall(coroutine.close, co) pcall(coroutine.resume, co) pcall(coroutine.wrap(function() error({}) end))",
    ),
    (
        "error objects",
        "pcall(error, setmetatable({}, {__tostring = function() error('again') end})) pcall(error, nil) pcall(error, Instance.new('Part'))",
    ),
    (
        "cframe maths",
        "local c = CFrame.new(0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0) pcall(function() return c:Inverse() end) pcall(function() return CFrame.lookAt(Vector3.new(), Vector3.new()) end) pcall(function() return CFrame.fromAxisAngle(Vector3.new(), 0/0) end) pcall(function() return c:Lerp(c, 0/0) end) pcall(function() return c:ToEulerAnglesXYZ() end)",
    ),
    (
        "raycasts",
        "for _, d in {Vector3.new(0/0, 0, 0), Vector3.new(1e30, 1e30, 1e30), Vector3.new(), Vector3.new(math.huge, 0, 0)} do pcall(function() workspace:Raycast(Vector3.new(0/0, 1e30, 0), d) end) pcall(function() workspace:Spherecast(Vector3.new(), 0/0, d) end) pcall(function() workspace:Blockcast(CFrame.new(), Vector3.new(1e30, 0/0, -1), d) end) pcall(function() workspace:GetPartBoundsInRadius(Vector3.new(), 1e30) end) end",
    ),
    (
        "region queries",
        "pcall(function() workspace:FindPartsInRegion3(Region3.new(Vector3.new(-1e30, -1e30, -1e30), Vector3.new(1e30, 1e30, 1e30)), nil, 2^31) end) pcall(function() workspace:GetPartBoundsInBox(CFrame.new(), Vector3.new(0/0, 1, 1)) end)",
    ),
    (
        "terrain",
        "local t = workspace.Terrain for _, s in {Vector3.new(1e9, 1e9, 1e9), Vector3.new(0/0, 4, 4), Vector3.new(-4, -4, -4)} do pcall(function() t:FillBlock(CFrame.new(), s, Enum.Material.Grass) end) pcall(function() t:FillBall(Vector3.new(), s.X, Enum.Material.Water) end) end pcall(function() t:FillRegion(Region3.new(Vector3.new(-1e6, -1e6, -1e6), Vector3.new(1e6, 1e6, 1e6)), 4, Enum.Material.Rock) end) pcall(function() t:ReadVoxels(Region3.new(Vector3.new(-1e6, -1e6, -1e6), Vector3.new(1e6, 1e6, 1e6)), 4) end)",
    ),
    (
        "buffers",
        "for _, n in {-1, 0/0, 2^31, 2^53} do pcall(buffer.create, n) end local b = buffer.create(4) for _, o in {-1, 4, 2^31, 0/0} do pcall(buffer.readu32, b, o) pcall(buffer.writeu32, b, o, 1) pcall(buffer.copy, b, o, b, 0, 4) end",
    ),
    (
        "strings",
        "pcall(string.rep, 'x', 2^31) pcall(string.format, '%' .. string.rep('9', 100) .. 'd', 1) pcall(string.pack, string.rep('i16', 100000), 1) pcall(utf8.char, -1, 2^31) pcall(utf8.len, '\\255\\255', 1, -1)",
    ),
    (
        "enums",
        "for _, n in {0/0, -1, 2^31, 1e300} do pcall(function() return Enum.Material:FromValue(n) end) pcall(function() return Enum.KeyCode[n] end) end pcall(function() return Enum.Material:FromName(string.rep('x', 100000)) end)",
    ),
    (
        "brickcolors",
        "for _, n in {0/0, -1, 2^31, 1e300, math.huge} do pcall(function() return BrickColor.new(n) end) pcall(function() return BrickColor.palette(n) end) pcall(function() return Color3.fromHSV(n, n, n) end) pcall(function() return Color3.fromHex(string.rep('f', n == n and 7 or 1)) end) end",
    ),
    (
        "sequences",
        "pcall(function() return NumberSequence.new({}) end) pcall(function() return NumberSequence.new({NumberSequenceKeypoint.new(0/0, 1)}) end) pcall(function() return ColorSequence.new({ColorSequenceKeypoint.new(1, Color3.new()), ColorSequenceKeypoint.new(0, Color3.new())}) end)",
    ),
    (
        "dates",
        "for _, n in {2^62, -2^62, 2^53} do pcall(DateTime.fromUniversalTime, n, n, n, n, n, n, n) pcall(DateTime.fromLocalTime, n) end pcall(DateTime.fromIsoDate, '9223372036854775807-99-99T99:99:99Z') pcall(DateTime.fromIsoDate, '1-1-9223372036854775807')",
    ),
    (
        "random",
        "for _, n in {0/0, math.huge, -math.huge, 2^63} do pcall(function() Random.new(n):NextInteger(n, -n) end) pcall(function() Random.new():NextNumber(n, n) end) pcall(math.random, n) pcall(math.random, 1, n) end",
    ),
    (
        "datetime",
        "for _, n in {0/0, math.huge, -1e300, 2^63} do pcall(function() DateTime.fromUnixTimestamp(n):ToIsoDate() end) pcall(function() DateTime.fromUniversalTime(n, n, n, n, n, n, n) end) pcall(os.date, '*t', n) pcall(os.date, '%c', n) end",
    ),
    (
        "humanoid",
        "local m = Instance.new('Model') local h = Instance.new('Humanoid') h.Parent = m m.Parent = workspace for _, v in {0/0, math.huge, -1e30} do pcall(function() h.WalkSpeed = v end) pcall(function() h.JumpPower = v end) pcall(function() h.Health = v end) pcall(function() h.MaxHealth = v end) pcall(function() h:MoveTo(Vector3.new(v, v, v)) end) pcall(function() h:TakeDamage(v) end) end",
    ),
    (
        "physics",
        "local p = Instance.new('Part') p.Parent = workspace for _, v in {0/0, math.huge, 1e38} do pcall(function() p.AssemblyLinearVelocity = Vector3.new(v, v, v) end) pcall(function() p:ApplyImpulse(Vector3.new(v, 0, 0)) end) pcall(function() p.Size = Vector3.new(v, v, v) end) pcall(function() p.CFrame = CFrame.new(v, v, v) end) end",
    ),
    (
        "welds",
        "local a, b = Instance.new('Part'), Instance.new('Part') a.Parent = workspace b.Parent = workspace local w = Instance.new('WeldConstraint') w.Part0 = a w.Part1 = a w.Parent = a local w2 = Instance.new('Weld') w2.Part0 = a w2.Part1 = b w2.C0 = CFrame.new(0/0, 0, 0) w2.Parent = a local w3 = Instance.new('Weld') w3.Part0 = b w3.Part1 = a w3.Parent = b",
    ),
    (
        "pathfinding",
        "local ps = game:GetService('PathfindingService') local path = ps:CreatePath({AgentRadius = 0/0, AgentHeight = -1}) pcall(function() path:ComputeAsync(Vector3.new(0/0, 0, 0), Vector3.new(1e30, 0, 0)) end) pcall(function() path:ComputeAsync(Vector3.new(-1e6, 0, -1e6), Vector3.new(1e6, 0, 1e6)) end)",
    ),
    (
        "require",
        "local m = Instance.new('ModuleScript') m.Source = 'return require(script)' pcall(require, m) local a, b = Instance.new('ModuleScript'), Instance.new('ModuleScript') a.Source = 'return require(script.Parent.B)' b.Source = 'return require(script.Parent.A)' a.Name = 'A' b.Name = 'B' local f = Instance.new('Folder') a.Parent = f b.Parent = f pcall(require, a) pcall(require, 0/0) pcall(require, -1)",
    ),
    (
        "loadstring",
        "pcall(function() return loadstring(string.rep('(', 100000)) end) pcall(function() return loadstring(string.rep('local a = 1 ', 100000)) end) pcall(function() return loadstring('\\27Lua') end)",
    ),
    (
        "metatable instances",
        "local p = Instance.new('Part') pcall(setmetatable, p, {}) pcall(getmetatable, p) pcall(rawset, p, 'x', 1) pcall(rawget, p, 'Name') pcall(function() for k in p do end end) pcall(function() return #p end)",
    ),
    (
        "table library",
        "local t = setmetatable({}, {__index = function(t, k) return k end, __len = function() return 2^31 end}) pcall(table.insert, t, 1) pcall(table.concat, t) pcall(table.sort, {3, 2, 1}, function() return true end) pcall(table.create, 2^31) pcall(table.move, {}, 1, 2^31, 1)",
    ),
];

#[test]
fn odd_scripts_never_crash() {
    let only = std::env::var("FUZZ_ONLY").ok();
    static SEEN: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
    let quiet = std::panic::take_hook();
    std::panic::set_hook(Box::new(|info| {
        let at = info.location().map(|l| l.to_string()).unwrap_or_default();
        SEEN.lock().unwrap_or_else(|e| e.into_inner()).push(at);
    }));
    let mut problems = Vec::new();
    for (name, source) in SCRIPTS {
        if only.as_deref().is_some_and(|o| !name.contains(o)) {
            continue;
        }
        let began = Instant::now();
        let ran = catch_unwind(AssertUnwindSafe(|| {
            let rt = ScriptRuntime::new_with_tree(Default::default()).expect("runtime starts");
            let _ = rt.run(name, source);
            for _ in 0..10 {
                let _ = rt.step(1.0 / 30.0);
            }
        }));
        let took = began.elapsed();
        for at in SEEN.lock().unwrap_or_else(|e| e.into_inner()).drain(..) {
            problems.push(format!("{name}: panicked at {at}"));
        }
        match ran {
            Err(why) => problems.push(format!(
                "{name}: panicked: {}",
                why.downcast_ref::<String>()
                    .cloned()
                    .or_else(|| why.downcast_ref::<&str>().map(|s| s.to_string()))
                    .unwrap_or_default()
            )),
            Ok(()) if took > SLOW => problems.push(format!("{name}: took {:.1}s", took.as_secs_f32())),
            Ok(()) => {}
        }
    }
    std::panic::set_hook(quiet);
    assert!(problems.is_empty(), "{} problems:\n{}", problems.len(), problems.join("\n"));
}
