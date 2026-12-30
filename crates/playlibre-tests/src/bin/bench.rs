//! Speed benchmarks for the engine's hot paths.
//!
//! ```text
//! bench run [--out results.json] [--repeat 3] [--only name,name]
//! bench compare --old a.json[,b.json] --new c.json[,d.json] [--threshold 1.3]
//! bench place <place file or folder> [--seconds 20]
//! ```
//!
//! `run` times each workload `repeat` times and writes every time (in
//! seconds) to JSON. `compare` takes the fastest time of each workload on
//! each side (the least disturbed by a busy computer) and fails when the
//! new code is slower than `threshold` times the old. Some workloads also
//! time their parts (`heavy_place.physics`), compared the same way.
//!
//! `place` plays a place and shows where each second's frame time went and
//! the slowest frames.
//!
//! Times only mean something next to times from the same computer, so CI
//! builds the old and new commit on one runner and runs them in turn.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use bevy::app::App;
use bevy::math::UVec2;
use playlibre_engine::FrameTimes;
use playlibre_engine::view::{EngineState, StepTime};
use playlibre_engine::{CharacterInput, LogLevel, PlaySession};
use playlibre_instance::{
    ClassKind, Color3, EnumValue, InstanceTree, Material, Property, PropertyValue, Vec3, place,
};
use playlibre_tests::{DT, baseplate, corpus_games, play, start, view};

/// Times by part; the part named "" is the workload's own time.
type Times = Vec<(&'static str, Duration)>;

enum Run {
    One(fn() -> Duration),
    Parts(fn() -> Times),
}

impl Run {
    fn times(&self) -> Times {
        match self {
            Run::One(f) => vec![("", f())],
            Run::Parts(f) => f(),
        }
    }
}

struct Workload {
    name: &'static str,
    about: &'static str,
    run: Run,
}

const WORKLOADS: &[Workload] = &[
    Workload {
        name: "script_property_loop",
        about: "Luau reading and writing part properties",
        run: Run::One(script_property_loop),
    },
    Workload {
        name: "script_pure_luau",
        about: "Luau maths, tables and strings with no engine calls",
        run: Run::One(script_pure_luau),
    },
    Workload {
        name: "script_world_gen",
        about: "noise, cell caches and chunk tables like a world generator",
        run: Run::One(script_world_gen),
    },
    Workload {
        name: "script_lookups",
        about: "finding children, descendants and classes",
        run: Run::One(script_lookups),
    },
    Workload {
        name: "script_methods",
        about: "attributes, IsA, events and other method calls",
        run: Run::One(script_methods),
    },
    Workload { name: "script_maths", about: "CFrame and Vector3 maths", run: Run::One(script_maths) },
    Workload { name: "script_vectors", about: "steering with Vector3 maths", run: Run::One(script_vectors) },
    Workload {
        name: "script_tasks",
        about: "task.spawn, task.defer and coroutines",
        run: Run::One(script_tasks),
    },
    Workload {
        name: "script_frames",
        about: "200 Heartbeat handlers moving parts each frame",
        run: Run::One(script_frames),
    },
    Workload {
        name: "instance_churn",
        about: "scripts creating and destroying parts",
        run: Run::One(instance_churn),
    },
    Workload {
        name: "physics_falling_parts",
        about: "1,000 loose parts falling onto a floor",
        run: Run::One(physics_falling_parts),
    },
    Workload {
        name: "physics_heard_parts",
        about: "1,000 loose parts falling onto a floor, 50 of them with Touched",
        run: Run::One(physics_heard_parts),
    },
    Workload {
        name: "physics_slow_frames",
        about: "1,000 loose parts falling onto a floor at 20 FPS",
        run: Run::One(physics_slow_frames),
    },
    Workload {
        name: "place_save_load",
        about: "saving and loading a 40,000 part place",
        run: Run::One(place_save_load),
    },
    Workload {
        name: "heavy_join",
        about: "joining a hosted 20,000 part game over the network",
        run: Run::One(heavy_join),
    },
    Workload {
        name: "rich_join",
        about: "joining a hosted 60,000 instance game with varied parts",
        run: Run::One(rich_join),
    },
    Workload {
        name: "live_updates",
        about: "a host sending 3,000 moving parts to 4 players for 300 steps",
        run: Run::One(live_updates),
    },
    Workload {
        name: "big_world_steps",
        about: "a host with a 60,000 instance world and 2 players, 20 parts moving, for 300 steps",
        run: Run::One(big_world_steps),
    },
    Workload {
        name: "crowd",
        about: "a host with 24 players walking about, scores and an event to all every step, for 300 steps",
        run: Run::Parts(crowd),
    },
    Workload {
        name: "crowd_streamed",
        about: "crowd with streaming on, in a 10,000 part map",
        run: Run::Parts(crowd_streamed),
    },
    Workload {
        name: "part_adds",
        about: "400 parts added and removed a step under 8 DescendantAdded listeners, for 120 steps",
        run: Run::One(part_adds),
    },
    Workload {
        name: "part_adds_joined",
        about: "part_adds on a host with 2 players",
        run: Run::One(part_adds_joined),
    },
    Workload {
        name: "part_adds_streamed",
        about: "a streaming host with 2 players in a 12,000 part map, 5 parts added and removed a step",
        run: Run::One(part_adds_streamed),
    },
    Workload {
        name: "fast_frames",
        about: "frames at 500 FPS: 1,000 loose parts alone, then a host and a player with 8 players walking",
        run: Run::Parts(fast_frames),
    },
    Workload {
        name: "npcs",
        about: "120 dressed humanoids walking where a script sends them",
        run: Run::Parts(npcs),
    },
    Workload { name: "npcs_lean", about: "the same, seen from a phone's camera", run: Run::Parts(npcs_lean) },
    Workload { name: "corpus_play", about: "playing the whole golden corpus", run: Run::One(corpus_play) },
    Workload {
        name: "heavy_place",
        about: "300 frames of a 30,000 instance place with 80 busy scripts, 400 loose parts and a character",
        run: Run::Parts(heavy_place),
    },
    Workload {
        name: "view_frame",
        about: "60 frames of a 14,000 part factory drawn off screen",
        run: Run::Parts(view_frame),
    },
    Workload {
        name: "script_moves",
        about: "300 frames of LocalScripts moving 2,400 parts of a 14,000 part factory, copied to the 3D view",
        run: Run::Parts(script_moves),
    },
];

fn script_session(source: &str) -> PlaySession {
    let mut tree = baseplate();
    let script = tree.create(ClassKind::Script, "Bench").unwrap();
    tree.set(script, Property::Source, PropertyValue::String(source.into())).unwrap();
    let sss = tree.service(ClassKind::ServerScriptService).unwrap();
    tree.set_parent(script, Some(sss)).unwrap();
    start(tree)
}

/// Runs a script that does its work in `bench()` once the session started,
/// and times only that call.
fn time_script(setup: &str, body: &str) -> Duration {
    let source = format!(
        "{setup}\nlocal bench_started = os.clock()\n{body}\nprint('bench-time ' .. (os.clock() - bench_started))"
    );
    let mut session = script_session(&source);
    let played = play(&mut session, 0.1);
    assert!(played.errors().is_empty(), "{}", played.dump());
    let line = played
        .log
        .iter()
        .find_map(|l| l.text.strip_prefix("bench-time "))
        .expect("the bench script finished");
    Duration::from_secs_f64(line.trim().parse().unwrap())
}

fn script_property_loop() -> Duration {
    time_script(
        r#"
        local parts = {}
        for i = 1, 500 do
            local p = Instance.new("Part")
            p.Anchored = true
            p.Parent = workspace
            parts[i] = p
        end"#,
        r#"
        for round = 1, 200 do
            for i, p in ipairs(parts) do
                local pos = p.Position
                p.Position = pos + Vector3.new(0, 0.01, 0)
                p.Transparency = (round % 10) / 10
                local _ = p.Name, p.Size.X, p:GetAttribute("x")
            end
        end"#,
    )
}

fn script_pure_luau() -> Duration {
    time_script(
        "",
        r#"
        local acc = 0
        local t = {}
        for i = 1, 300000 do
            t[i % 1000 + 1] = (t[i % 1000 + 1] or 0) + math.sqrt(i) * math.sin(i)
            acc += #tostring(i)
        end
        local words = {}
        for i = 1, 20000 do
            words[i] = string.format("w%05d", i):upper()
        end
        table.sort(words, function(a, b) return a > b end)
        local joined = table.concat(words, ",")
        local count = 0
        for _ in joined:gmatch("W%d+") do count += 1 end
        assert(count == 20000)"#,
    )
}

fn script_world_gen() -> Duration {
    time_script(
        "",
        r#"
        local function fbm(x, y, octaves, ox, oz)
            local value, amp, freq, total = 0, 1, 1, 0
            for _ = 1, octaves do
                value += (math.noise(x * freq + ox, y * freq + oz) + 1) * 0.5 * amp
                total += amp
                amp *= 0.55
                freq *= 2.1
            end
            return value / total
        end
        local elev, names, rows = {}, {}, {}
        local kinds = { "grass1", "grass2", "dirt1", "sand1", "water", "ore", "tree" }
        local count = 0
        for chunk = 0, 63 do
            local cx, cz = chunk % 8 * 32, chunk // 8 * 32
            local cells = {}
            for gx = cx, cx + 31 do
                local row = rows[gx]
                if not row then row = {}; rows[gx] = row end
                for gz = cz, cz + 31 do
                    local k = gx * 1000003 + gz
                    local e = elev[k]
                    if not e then
                        e = fbm(gx * 0.013, gz * 0.013, 4, 1234.5, 987.25)
                        elev[k] = e
                    end
                    local m = fbm(gx * 0.021, gz * 0.021, 3, 55.5, 77.75)
                    local kind = kinds[math.floor(e * 4 + m * 3) % #kinds + 1]
                    row[gz] = kind
                    names[gx .. "_" .. gz] = kind
                    cells[#cells + 1] = { x = gx, z = gz, kind = kind, h = e }
                    if elev[k - 1] and elev[k + 1000003] then count += 1 end
                end
            end
            for _, c in cells do
                if names[c.x .. "_" .. c.z] == c.kind and rows[c.x][c.z] == c.kind then count += 1 end
            end
        end
        assert(count > 0)"#,
    )
}

fn script_lookups() -> Duration {
    time_script(
        r#"
        for m = 1, 50 do
            local model = Instance.new("Model")
            model.Name = "Model" .. m
            for p = 1, 20 do
                local part = Instance.new("Part")
                part.Name = "Part" .. p
                part.Anchored = true
                part.Parent = model
            end
            Instance.new("Humanoid").Parent = model
            model.Parent = workspace
        end"#,
        r#"
        local found = 0
        for round = 1, 40 do
            for m = 1, 50 do
                local model = workspace:FindFirstChild("Model" .. m)
                local part = model:FindFirstChild("Part10")
                if part and part:IsA("BasePart") then found += 1 end
                if model:FindFirstChildOfClass("Humanoid") then found += 1 end
                if model:FindFirstChildWhichIsA("BasePart") then found += 1 end
                local direct = model.Part5
                if direct.Parent == model then found += 1 end
                for _, child in model:GetChildren() do
                    if child:IsA("Part") then found += 1 end
                end
            end
            found += #workspace:GetDescendants()
        end
        assert(found > 0)"#,
    )
}

fn script_methods() -> Duration {
    time_script(
        r#"
        local part = Instance.new("Part")
        part.Anchored = true
        part.Parent = workspace
        local event = Instance.new("BindableEvent")
        local heard = 0
        event.Event:Connect(function(n) heard += n end)"#,
        r#"
        for i = 1, 20000 do
            part:SetAttribute("Count", i)
            local n = part:GetAttribute("Count")
            local _ = part:IsA("BasePart"), part.ClassName, part:GetFullName()
            event:Fire(1)
            local _ = workspace.Gravity, game:GetService("Players"), part.Size.X
        end
        assert(heard == 20000)"#,
    )
}

fn script_maths() -> Duration {
    time_script(
        "",
        r#"
        local cf = CFrame.new(0, 5, 0)
        local acc = Vector3.zero
        for i = 1, 100000 do
            local turn = CFrame.Angles(0, math.rad(i % 360), 0)
            cf = cf * turn * CFrame.new(0, 0, -0.1)
            local look = cf.LookVector
            acc += look * 0.5 + Vector3.new(1, 0, 0):Cross(look)
            local _ = (cf.Position - acc).Magnitude, cf:Inverse(), cf:ToWorldSpace(turn)
        end
        assert(acc.Magnitude >= 0)"#,
    )
}

fn script_vectors() -> Duration {
    time_script(
        r#"
        local movers = {}
        for i = 1, 500 do
            movers[i] = { at = Vector3.new(i, 0, -i), speed = Vector3.zero }
        end"#,
        r#"
        for step = 1, 400 do
            local goal = Vector3.new(math.sin(step) * 50, 0, math.cos(step) * 50)
            for _, m in movers do
                local to = goal - m.at
                if to.Magnitude > 1 then
                    local dir = to.Unit
                    local side = dir:Cross(Vector3.yAxis)
                    m.speed = m.speed:Lerp(dir * 16 + side * dir:Dot(m.speed) * 0.1, 0.2)
                    m.at += m.speed * (1 / 60)
                end
            end
        end
        assert(movers[1].at.Magnitude < 1000)"#,
    )
}

fn script_tasks() -> Duration {
    time_script(
        "",
        r#"
        local done = 0
        for i = 1, 20000 do
            task.spawn(function(n) done += n end, 1)
            local co = coroutine.wrap(function(a) local b = coroutine.yield(a + 1) return b * 2 end)
            co(1)
            co(2)
        end
        assert(done == 20000)"#,
    )
}

fn script_frames() -> Duration {
    let source = r#"
        local RunService = game:GetService("RunService")
        for i = 1, 200 do
            local p = Instance.new("Part")
            p.Anchored = true
            p.Position = Vector3.new(i * 3, 5, 0)
            p.Parent = workspace
            local t = 0
            RunService.Heartbeat:Connect(function(dt)
                t += dt
                p.CFrame = CFrame.new(i * 3, 5 + math.sin(t), 0) * CFrame.Angles(0, t, 0)
                p.Transparency = (math.sin(t) + 1) / 4
            end)
        end"#;
    let mut session = script_session(source);
    session.step(DT, CharacterInput::default());
    let began = Instant::now();
    for _ in 0..300 {
        session.step(DT, CharacterInput::default());
    }
    began.elapsed()
}

fn instance_churn() -> Duration {
    time_script(
        "",
        r#"
        for round = 1, 30 do
            local folder = Instance.new("Folder")
            folder.Parent = workspace
            for i = 1, 300 do
                local p = Instance.new("Part")
                p.Anchored = true
                p.Position = Vector3.new(i, round, 0)
                p:SetAttribute("Round", round)
                p.Parent = folder
            end
            local found = #folder:GetChildren()
            assert(found == 300)
            folder:Destroy()
        end"#,
    )
}

fn add_loose_parts(tree: &mut InstanceTree, count: usize) {
    let ws = tree.workspace();
    for i in 0..count {
        let part = tree.create(ClassKind::Part, format!("Loose{i}")).unwrap();
        let (x, z, y) =
            ((i % 20) as f32 * 3.0 - 30.0, ((i / 20) % 20) as f32 * 3.0 - 30.0, 5.0 + (i / 400) as f32 * 3.0);
        tree.set(part, Property::Position, PropertyValue::Vec3(Vec3::new(x, y, z))).unwrap();
        tree.set(part, Property::Size, PropertyValue::Vec3(Vec3::new(2.0, 2.0, 2.0))).unwrap();
        tree.set_parent(part, Some(ws)).unwrap();
    }
}

fn physics_falling_parts() -> Duration {
    let mut tree = baseplate();
    add_loose_parts(&mut tree, 1000);
    let mut session = start(tree);
    session.step(DT, CharacterInput::default());
    let began = Instant::now();
    for _ in 0..300 {
        session.step(DT, CharacterInput::default());
    }
    began.elapsed()
}

fn physics_slow_frames() -> Duration {
    let mut tree = baseplate();
    add_loose_parts(&mut tree, 1000);
    let mut session = start(tree);
    session.step(DT, CharacterInput::default());
    let began = Instant::now();
    for _ in 0..100 {
        session.step(DT * 3.0, CharacterInput::default());
    }
    began.elapsed()
}

fn physics_heard_parts() -> Duration {
    let mut tree = baseplate();
    add_loose_parts(&mut tree, 1000);
    let script = tree.create(ClassKind::Script, "Coins").unwrap();
    let source = r#"
        local hits = 0
        for i = 0, 999, 20 do
            workspace["Loose" .. i].Touched:Connect(function() hits += 1 end)
        end
    "#;
    tree.set(script, Property::Source, PropertyValue::String(source.into())).unwrap();
    let ws = tree.workspace();
    tree.set_parent(script, Some(ws)).unwrap();
    let mut session = start(tree);
    session.step(DT, CharacterInput::default());
    let began = Instant::now();
    for _ in 0..300 {
        session.step(DT, CharacterInput::default());
    }
    began.elapsed()
}

fn big_tree(models: usize, parts_each: usize) -> InstanceTree {
    let mut tree = baseplate();
    let ws = tree.workspace();
    for m in 0..models {
        let model = tree.create(ClassKind::Model, format!("Model{m}")).unwrap();
        tree.set_parent(model, Some(ws)).unwrap();
        for p in 0..parts_each {
            let part = tree.create(ClassKind::Part, format!("Part{p}")).unwrap();
            tree.set_parent(part, Some(model)).unwrap();
            let x = (m % 50) as f32 * 20.0 - 500.0;
            let z = (m / 50) as f32 * 20.0 - 500.0;
            tree.set(part, Property::Position, PropertyValue::Vec3(Vec3::new(x, 1.0 + p as f32, z))).unwrap();
            tree.set(part, Property::Anchored, PropertyValue::Bool(true)).unwrap();
        }
    }
    tree
}

/// A map built the way real games are: models of parts with their own
/// sizes, colours and materials, meshes, decals, lights, attributes, tags
/// and scripts.
fn rich_tree(models: usize) -> InstanceTree {
    let mut tree = baseplate();
    let ws = tree.workspace();
    let materials =
        [Material::Plastic, Material::SmoothPlastic, Material::Neon, Material::Wood, Material::Metal];
    for m in 0..models {
        let model = tree.create(ClassKind::Model, format!("House{m}")).unwrap();
        tree.set_parent(model, Some(ws)).unwrap();
        tree.set_attribute(model, "Owner", Some(PropertyValue::String(format!("player{}", m % 7)))).unwrap();
        tree.add_tag(model, "House").unwrap();
        let base = Vec3::new((m % 40) as f32 * 30.0 - 600.0, 0.0, (m / 40) as f32 * 30.0 - 600.0);
        for p in 0..12 {
            let part = tree.create(ClassKind::Part, format!("Wall{p}")).unwrap();
            tree.set_parent(part, Some(model)).unwrap();
            let f = (m * 12 + p) as f32;
            tree.set(
                part,
                Property::Position,
                PropertyValue::Vec3(base + Vec3::new(p as f32 * 1.3, 2.0, 0.5)),
            )
            .unwrap();
            tree.set(part, Property::Size, PropertyValue::Vec3(Vec3::new(4.0 + p as f32 * 0.25, 6.5, 0.8)))
                .unwrap();
            tree.set(
                part,
                Property::Orientation,
                PropertyValue::Vec3(Vec3::new(0.0, (f * 7.0) % 360.0, 0.0)),
            )
            .unwrap();
            let c = Color3::new((f * 0.013) % 1.0, (f * 0.029) % 1.0, (f * 0.041) % 1.0);
            tree.set(part, Property::Color, PropertyValue::Color3(c)).unwrap();
            let material = materials[(m + p) % materials.len()];
            tree.set(part, Property::Material, PropertyValue::Enum(EnumValue::Material(material))).unwrap();
            tree.set(part, Property::Anchored, PropertyValue::Bool(true)).unwrap();
            if p % 3 == 0 {
                tree.set(part, Property::Transparency, PropertyValue::Number(0.25)).unwrap();
            }
            if p % 4 == 3 {
                let mesh = format!("rbxassetid://{}", 1_000_000 + m % 50);
                tree.set(part, Property::MeshId, PropertyValue::String(mesh)).unwrap();
            }
            if p == 0 {
                let decal = tree.create(ClassKind::Decal, "Sign").unwrap();
                tree.set_parent(decal, Some(part)).unwrap();
                let light = tree.create(ClassKind::PointLight, "Lamp").unwrap();
                tree.set_parent(light, Some(part)).unwrap();
            }
        }
        if m % 10 == 0 {
            let script = tree.create(ClassKind::Script, "Door").unwrap();
            let source = "local door = script.Parent\nwhile true do task.wait(1) end\n".repeat(4);
            tree.set(script, Property::Source, PropertyValue::String(source)).unwrap();
            tree.set_parent(script, Some(model)).unwrap();
        }
    }
    tree
}

fn place_save_load() -> Duration {
    let tree = big_tree(2000, 20);
    let began = Instant::now();
    let text = place::save(&tree).unwrap();
    let (loaded, _) = place::load(&text).unwrap();
    let took = began.elapsed();
    assert!(loaded.len() >= tree.len());
    took
}

fn heavy_join() -> Duration {
    join_time(big_tree(1000, 20))
}

fn rich_join() -> Duration {
    let tree = rich_tree(4000);
    assert!(tree.len() > 60_000, "{}", tree.len());
    join_time(tree)
}

fn join_time(tree: InstanceTree) -> Duration {
    let mut host = PlaySession::host(Rc::new(RefCell::new(tree)), 0, None, false).unwrap();
    let port = host.host_address().unwrap().port();
    host.step(DT, CharacterInput::default());
    let began = Instant::now();
    let mut guest =
        PlaySession::join(Rc::new(RefCell::new(InstanceTree::new())), &format!("127.0.0.1:{port}"), "Bench")
            .unwrap();
    loop {
        host.step(DT, CharacterInput::default());
        guest.step(DT, CharacterInput::default());
        assert!(!guest.disconnected(), "the guest was disconnected");
        if guest.joining().is_none() && guest.character().is_some() {
            break;
        }
        assert!(began.elapsed() < Duration::from_secs(120), "the join never finished");
    }
    began.elapsed()
}

fn big_world_steps() -> Duration {
    moving_parts(rich_tree(4000), 20, 2)
}

fn live_updates() -> Duration {
    moving_parts(rich_tree(250), 3000, 4)
}

/// Steps a host and its players while `count` parts move every step, and
/// times those steps (the joins are not timed).
fn moving_parts(tree: InstanceTree, count: usize, players: usize) -> Duration {
    let shared = Rc::new(RefCell::new(tree));
    let movers: Vec<_> = {
        let t = shared.borrow();
        t.descendants_of_class(t.workspace(), ClassKind::Part).into_iter().take(count).collect()
    };
    let mut host = PlaySession::host(shared.clone(), 0, None, false).unwrap();
    let port = host.host_address().unwrap().port();
    let mut guests: Vec<PlaySession> = (0..players)
        .map(|i| {
            let tree = Rc::new(RefCell::new(InstanceTree::new()));
            PlaySession::join(tree, &format!("127.0.0.1:{port}"), &format!("Bench{i}")).unwrap()
        })
        .collect();
    let began = Instant::now();
    while guests.iter().any(|g| g.joining().is_some() || g.character().is_none()) {
        host.step(DT, CharacterInput::default());
        for guest in &mut guests {
            guest.step(DT, CharacterInput::default());
            assert!(!guest.disconnected(), "a guest was disconnected");
        }
        assert!(began.elapsed() < Duration::from_secs(120), "the joins never finished");
    }
    let began = Instant::now();
    for step in 0..300 {
        {
            let mut t = shared.borrow_mut();
            for (i, part) in movers.iter().enumerate() {
                let y = 2.0 + ((step + i) % 20) as f32 * 0.1;
                let at = t.get_vec3(*part, Property::Position).unwrap();
                t.set(*part, Property::Position, PropertyValue::Vec3(Vec3::new(at.x, y, at.z))).unwrap();
            }
        }
        host.step(DT, CharacterInput::default());
        for guest in &mut guests {
            guest.step(DT, CharacterInput::default());
        }
    }
    began.elapsed()
}

const PART_ADDS_SPAWNER: &str = r#"
local RunService = game:GetService("RunService")
local template = Instance.new("Model")
for i = 1, 3 do
    local p = Instance.new("Part")
    p.Name = "Piece" .. i
    p.Anchored = true
    p.Size = Vector3.new(1, 1, 1)
    p.Parent = template
end
local root = Instance.new("Folder")
root.Name = "Churn"
root.Parent = workspace
local last
local n = 0
RunService.Heartbeat:Connect(function()
    n += 1
    if last then last:Destroy() end
    local batch = Instance.new("Folder")
    batch.Name = "Batch"
    for i = 1, 100 do
        local m = template:Clone()
        m:PivotTo(CFrame.new(i % 20 * 4, 2, n % 20 * 4))
        m.Parent = batch
        local p = Instance.new("Part")
        p.Anchored = true
        p.Size = Vector3.new(2, 1, 2)
        p.Position = Vector3.new(i % 20 * 4, 4, n % 20 * 4)
        p.Color = Color3.new(0.5, 0.4, 0.3)
        p:SetAttribute("Kind", "Ground")
        p.Parent = batch
    end
    batch.Parent = root
    last = batch
end)
"#;

const PART_ADDS_LISTENER: &str = r#"
local count = 0
local seen = {}
workspace.DescendantAdded:Connect(function(d)
    if d:IsA("BasePart") then
        seen[d] = true
        count += 1
    end
end)
workspace.DescendantRemoving:Connect(function(d)
    seen[d] = nil
end)
workspace.ChildAdded:Connect(function(c) count += 1 end)
"#;

fn part_adds_tree() -> InstanceTree {
    let mut tree = baseplate();
    let sss = tree.service(ClassKind::ServerScriptService).unwrap();
    for (i, source) in std::iter::once(PART_ADDS_SPAWNER).chain([PART_ADDS_LISTENER; 8]).enumerate() {
        let script = tree.create(ClassKind::Script, format!("Bench{i}")).unwrap();
        tree.set(script, Property::Source, PropertyValue::String(source.into())).unwrap();
        tree.set_parent(script, Some(sss)).unwrap();
    }
    tree
}

fn part_adds() -> Duration {
    let mut session = start(part_adds_tree());
    let played = play(&mut session, 0.5);
    assert!(played.errors().is_empty(), "{}", played.dump());
    let began = Instant::now();
    for _ in 0..120 {
        session.step(DT, CharacterInput::default());
    }
    let took = began.elapsed();
    assert!(session.take_log().iter().all(|l| l.level != LogLevel::Error));
    took
}

const FEW_ADDS: &str = r#"
local made = {}
game:GetService("RunService").Heartbeat:Connect(function()
    for i = 1, 5 do
        if made[i] then made[i]:Destroy() end
        local part = Instance.new("Part")
        part.Anchored = true
        part.Position = Vector3.new(i * 9, 40, 0)
        part.Parent = workspace
        made[i] = part
    end
end)
"#;

fn part_adds_streamed() -> Duration {
    let mut tree = rich_tree(1000);
    let ws = tree.workspace();
    tree.set(ws, Property::StreamingEnabled, PropertyValue::Bool(true)).unwrap();
    let script = tree.create(ClassKind::Script, "Adds").unwrap();
    tree.set(script, Property::Source, PropertyValue::String(FEW_ADDS.into())).unwrap();
    let sss = tree.service(ClassKind::ServerScriptService).unwrap();
    tree.set_parent(script, Some(sss)).unwrap();
    joined_steps(tree)
}

fn part_adds_joined() -> Duration {
    joined_steps(part_adds_tree())
}

/// 120 steps of a host of `tree` with 2 players.
fn joined_steps(tree: InstanceTree) -> Duration {
    let shared = Rc::new(RefCell::new(tree));
    let mut host = PlaySession::host(shared, 0, None, false).unwrap();
    let port = host.host_address().unwrap().port();
    let mut guests: Vec<PlaySession> = (0..2)
        .map(|i| {
            let tree = Rc::new(RefCell::new(InstanceTree::new()));
            PlaySession::join(tree, &format!("127.0.0.1:{port}"), &format!("Bench{i}")).unwrap()
        })
        .collect();
    let began = Instant::now();
    while guests.iter().any(|g| g.joining().is_some() || g.character().is_none()) {
        host.step(DT, CharacterInput::default());
        for guest in &mut guests {
            guest.step(DT, CharacterInput::default());
            assert!(!guest.disconnected(), "a guest was disconnected");
        }
        assert!(began.elapsed() < Duration::from_secs(120), "the joins never finished");
    }
    let began = Instant::now();
    for _ in 0..120 {
        host.step(DT, CharacterInput::default());
        for guest in &mut guests {
            guest.step(DT, CharacterInput::default());
        }
    }
    began.elapsed()
}

const CROWD_SCRIPT: &str = r#"
local Players = game:GetService("Players")
local ReplicatedStorage = game:GetService("ReplicatedStorage")
local RunService = game:GetService("RunService")
local tick = Instance.new("RemoteEvent")
tick.Name = "Tick"
tick.Parent = ReplicatedStorage
Players.PlayerAdded:Connect(function(player)
    local stats = Instance.new("Folder")
    stats.Name = "leaderstats"
    local score = Instance.new("IntValue")
    score.Name = "Score"
    score.Parent = stats
    stats.Parent = player
end)
local n = 0
RunService.Heartbeat:Connect(function()
    n += 1
    tick:FireAllClients(n, "round")
    if n % 30 == 0 then
        for _, player in Players:GetPlayers() do
            local stats = player:FindFirstChild("leaderstats")
            if stats then stats.Score.Value += 1 end
        end
    end
end)
"#;

fn crowd() -> Times {
    crowd_in(rich_tree(250), false, 24)
}

fn crowd_streamed() -> Times {
    crowd_in(rich_tree(1000), true, 24)
}

fn crowd_in(mut tree: InstanceTree, streaming: bool, players: usize) -> Times {
    let ws = tree.workspace();
    tree.set(ws, Property::StreamingEnabled, PropertyValue::Bool(streaming)).unwrap();
    let script = tree.create(ClassKind::Script, "Crowd").unwrap();
    tree.set(script, Property::Source, PropertyValue::String(CROWD_SCRIPT.into())).unwrap();
    let sss = tree.service(ClassKind::ServerScriptService).unwrap();
    tree.set_parent(script, Some(sss)).unwrap();
    let mut host = PlaySession::host(Rc::new(RefCell::new(tree)), 0, None, false).unwrap();
    let port = host.host_address().unwrap().port();
    let mut guests: Vec<PlaySession> = Vec::new();
    let began = Instant::now();
    while guests.len() < players || guests.iter().any(|g| g.joining().is_some() || g.character().is_none()) {
        if guests.len() < players {
            let tree = Rc::new(RefCell::new(InstanceTree::new()));
            guests.push(
                PlaySession::join(tree, &format!("127.0.0.1:{port}"), &format!("Bench{}", guests.len()))
                    .unwrap(),
            );
        }
        host.step(DT, CharacterInput::default());
        for guest in &mut guests {
            guest.step(DT, CharacterInput::default());
            assert!(!guest.disconnected(), "a guest was disconnected");
        }
        assert!(began.elapsed() < Duration::from_secs(300), "the joins never finished");
    }
    let sent = host.bytes_sent();
    let mut frames = Vec::with_capacity(300);
    for step in 0..300 {
        let began = Instant::now();
        host.step(DT, CharacterInput::default());
        frames.push(began.elapsed());
        for (i, guest) in guests.iter_mut().enumerate() {
            let angle = step as f32 * DT * 0.5 + i as f32;
            let input = CharacterInput {
                move_dir: Vec3::new(angle.cos(), 0.0, angle.sin()),
                ..CharacterInput::default()
            };
            guest.step(DT, input);
            guest.take_log();
            assert!(!guest.disconnected(), "a guest was disconnected");
        }
    }
    let errors: Vec<_> =
        host.take_log().into_iter().filter(|l| l.level == LogLevel::Error).map(|l| l.text).collect();
    assert!(errors.is_empty(), "{}", errors.join("\n"));
    let per_player = (host.bytes_sent() - sent) as f64 / players as f64 / (300.0 * f64::from(DT));
    eprintln!("crowd: {:.1} KB/s sent per player", per_player / 1024.0);
    vec![("", frames.iter().sum()), ("p95", p95(&frames))]
}

const FAST_DT: f32 = 1.0 / 500.0;

fn fast_frames() -> Times {
    let mut tree = baseplate();
    add_loose_parts(&mut tree, 1000);
    let mut session = start(tree);
    for _ in 0..30 {
        session.step(DT, CharacterInput::default());
    }
    let began = Instant::now();
    for _ in 0..1500 {
        session.step(FAST_DT, CharacterInput::default());
    }
    let solo = began.elapsed() / 1500;
    session.stop();

    let mut host = PlaySession::host(Rc::new(RefCell::new(rich_tree(250))), 0, None, false).unwrap();
    let port = host.host_address().unwrap().port();
    let mut guests: Vec<PlaySession> = (0..8)
        .map(|i| {
            let tree = Rc::new(RefCell::new(InstanceTree::new()));
            PlaySession::join(tree, &format!("127.0.0.1:{port}"), &format!("Bench{i}")).unwrap()
        })
        .collect();
    let began = Instant::now();
    while guests.iter().any(|g| g.joining().is_some() || g.character().is_none()) {
        host.step(DT, CharacterInput::default());
        for guest in &mut guests {
            guest.step(DT, CharacterInput::default());
        }
        assert!(began.elapsed() < Duration::from_secs(120), "the joins never finished");
    }
    let (mut on_host, mut on_guest) = (Duration::ZERO, Duration::ZERO);
    for step in 0..1500 {
        let began = Instant::now();
        host.step(FAST_DT, CharacterInput::default());
        on_host += began.elapsed();
        for (i, guest) in guests.iter_mut().enumerate() {
            let angle = step as f32 * FAST_DT * 0.5 + i as f32;
            let input = CharacterInput {
                move_dir: Vec3::new(angle.cos(), 0.0, angle.sin()),
                ..CharacterInput::default()
            };
            let began = Instant::now();
            guest.step(FAST_DT, input);
            if i == 0 {
                on_guest += began.elapsed();
            }
            guest.take_log();
        }
    }
    vec![
        ("", solo + (on_host + on_guest) / 1500),
        ("solo", solo),
        ("host", on_host / 1500),
        ("guest", on_guest / 1500),
    ]
}

const NPC_SCRIPT: &str = r#"
local rng = Random.new(7)
local walkers = {}
for _, model in workspace:GetChildren() do
    local humanoid = model:FindFirstChildOfClass("Humanoid")
    if humanoid and model.Name:sub(1, 3) == "Npc" then
        table.insert(walkers, humanoid)
    end
end
while true do
    for _, humanoid in walkers do
        if rng:NextNumber() < 0.3 then
            humanoid:MoveTo(Vector3.new(rng:NextNumber(-80, 80), 3, rng:NextNumber(-80, 80)))
        end
        if humanoid.MoveDirection.Magnitude > 0 and humanoid.Health > 0 then
            humanoid.WalkSpeed = 12 + rng:NextNumber() * 6
        end
    end
    task.wait(0.5)
end
"#;

fn npcs() -> Times {
    npcs_seen(None)
}

fn npcs_lean() -> Times {
    npcs_seen(Some(playlibre_engine::thin::Eye::new(Vec3::new(0.0, 8.0, 90.0), Vec3::new(0.0, -0.1, -1.0))))
}

fn npcs_seen(eye: Option<playlibre_engine::thin::Eye>) -> Times {
    let mut tree = baseplate();
    for i in 0..120 {
        let c = playlibre_engine::Character::spawn_named(&mut tree, &format!("Npc{i}"));
        let at = Vec3::new((i % 12) as f32 * 12.0 - 66.0, 4.0, (i / 12) as f32 * 12.0 - 54.0);
        tree.set(c.root, Property::Position, PropertyValue::Vec3(at)).unwrap();
        tree.set(c.root, Property::Anchored, PropertyValue::Bool(false)).unwrap();
    }
    let script = tree.create(ClassKind::Script, "Wander").unwrap();
    tree.set(script, Property::Source, PropertyValue::String(NPC_SCRIPT.into())).unwrap();
    let sss = tree.service(ClassKind::ServerScriptService).unwrap();
    tree.set_parent(script, Some(sss)).unwrap();
    let mut session = start(tree);
    session.set_thin(eye);
    for step in 0..30 {
        session.step(DT, walk(step));
    }
    session.take_frame_times();
    let mut frames = Vec::with_capacity(300);
    for step in 30..330 {
        let began = Instant::now();
        session.step(DT, walk(step));
        frames.push(began.elapsed());
    }
    let errors: Vec<_> =
        session.take_log().into_iter().filter(|l| l.level == LogLevel::Error).map(|l| l.text).collect();
    assert!(errors.is_empty(), "{}", errors.join("\n"));
    let parts = session.take_frame_times();
    let secs = Duration::from_secs_f64;
    vec![
        ("", frames.iter().sum()),
        ("p95", p95(&frames)),
        ("scripts", secs(parts.scripts)),
        ("physics", secs(parts.physics)),
        ("other", secs(parts.other)),
    ]
}

fn corpus_play() -> Duration {
    let games = corpus_games();
    let began = Instant::now();
    for game in games {
        let mut session = start(game.tree);
        play(&mut session, game.seconds);
        session.stop();
    }
    began.elapsed()
}

const BUSY_SCRIPT: &str = r#"
local RunService = game:GetService("RunService")
local model = script.Parent
local parts = {}
for _, p in model:GetChildren() do
    if p:IsA("BasePart") then table.insert(parts, p) end
end
local changes = 0
model:GetAttributeChangedSignal("Owner"):Connect(function() changes += 1 end)
parts[2].Changed:Connect(function() changes += 1 end)
RunService.Heartbeat:Connect(function(dt)
    for i = 1, 3 do
        parts[i].CFrame = parts[i].CFrame * CFrame.Angles(0, dt, 0)
    end
end)
local n = 0
while true do
    task.wait(0.1)
    n += 1
    model:SetAttribute("Owner", "player" .. n % 7)
    parts[n % #parts + 1].Color = Color3.new((n % 10) / 10, 0.5, 0.5)
    for _, d in model:GetDescendants() do
        if d:IsA("Decal") then d.Transparency = (n % 4) / 4 end
    end
end
"#;

fn heavy_tree() -> InstanceTree {
    let mut tree = rich_tree(2000);
    let models = tree.descendants_of_class(tree.workspace(), ClassKind::Model);
    for model in models.into_iter().step_by(25) {
        let script = tree.create(ClassKind::Script, "Busy").unwrap();
        tree.set(script, Property::Source, PropertyValue::String(BUSY_SCRIPT.into())).unwrap();
        tree.set_parent(script, Some(model)).unwrap();
    }
    add_loose_parts(&mut tree, 400);
    tree
}

fn walk(step: usize) -> CharacterInput {
    let angle = step as f32 * DT * 0.5;
    CharacterInput { move_dir: Vec3::new(angle.cos(), 0.0, angle.sin()), ..CharacterInput::default() }
}

fn p95(frames: &[Duration]) -> Duration {
    let mut sorted = frames.to_vec();
    sorted.sort();
    sorted[sorted.len() * 95 / 100]
}

fn heavy_place() -> Times {
    let tree = heavy_tree();
    let began = Instant::now();
    let mut session = start(tree);
    let started = began.elapsed();
    session.step(DT, walk(0));
    session.take_frame_times();
    let mut frames = Vec::with_capacity(300);
    for step in 1..=300 {
        let began = Instant::now();
        session.step(DT, walk(step));
        frames.push(began.elapsed());
    }
    let errors: Vec<_> =
        session.take_log().into_iter().filter(|l| l.level == LogLevel::Error).map(|l| l.text).collect();
    assert!(errors.is_empty(), "{}", errors.join("\n"));
    let parts = session.take_frame_times();
    let secs = Duration::from_secs_f64;
    vec![
        ("", frames.iter().sum()),
        ("p95", p95(&frames)),
        ("start", started),
        ("scripts", secs(parts.scripts)),
        ("events", secs(parts.change_events)),
        ("physics", secs(parts.physics)),
        ("other", secs(parts.other)),
    ]
}

fn view_frame() -> Times {
    let (tree, riders) = view::factory();
    let mut app = view::app(tree, riders, UVec2::new(320, 180), 6);
    for _ in 0..30 {
        app.update();
    }
    playlibre_engine::view::take_sync_seconds();
    let (mut frames, mut step) = (Vec::with_capacity(60), 0.0);
    for _ in 0..60 {
        let began = Instant::now();
        app.update();
        frames.push(began.elapsed());
        step += f64::from(app.world().resource::<StepTime>().0);
    }
    let sync = playlibre_engine::view::take_sync_seconds();
    vec![
        ("", frames.iter().sum()),
        ("p95", p95(&frames)),
        ("step", Duration::from_secs_f64(step)),
        ("sync", Duration::from_secs_f64(sync)),
    ]
}

/// Moves parts in each way games do: a CFrame set, a Position set, a list
/// given to BulkMoveTo and models moved whole.
const MOVES_SCRIPT: &str = r#"
local RunService = game:GetService("RunService")
local items = workspace:WaitForChild("Items"):GetChildren()
local posed, placed, bulk = {}, {}, {}
for i, item in items do
    item.CanCollide = false
    if i <= 600 then
        posed[i] = { part = item, home = item.CFrame }
    elseif i <= 1000 then
        placed[i - 600] = { part = item, home = item.Position }
    else
        bulk[i - 1000] = item
    end
end
local homes, goals = {}, {}
for i, item in bulk do
    homes[i] = item.CFrame
end
local machines = {}
for i = 0, 25 do
    local machine = workspace["Machine" .. i]
    machines[i + 1] = { model = machine, home = machine:GetPivot() }
end
local t = 0
RunService.RenderStepped:Connect(function(dt)
    t += dt
    local sway = math.sin(t * 3)
    for i, one in posed do
        one.part.CFrame = one.home * CFrame.new(sway, 0.2, 0) * CFrame.Angles(0, t + i, 0)
    end
    for _, one in placed do
        one.part.Position = one.home + Vector3.new(sway, 0, 0)
    end
    local turn = CFrame.Angles(0, sway, 0)
    for i, home in homes do
        goals[i] = home * turn
    end
    workspace:BulkMoveTo(bulk, goals, Enum.BulkMoveMode.FireCFrameChanged)
    for _, one in machines do
        one.model:PivotTo(one.home * CFrame.new(0, sway, 0))
    end
end)
"#;

fn script_moves() -> Times {
    let (mut tree, _) = view::factory();
    let player = tree.service(ClassKind::StarterPlayer).unwrap();
    let script = tree.create(ClassKind::LocalScript, "Moves").unwrap();
    tree.set(script, Property::Source, PropertyValue::String(MOVES_SCRIPT.into())).unwrap();
    let scripts = tree.find_first_child(player, "StarterPlayerScripts").unwrap().unwrap();
    tree.set_parent(script, Some(scripts)).unwrap();
    let mut app = view::headless(tree);
    for _ in 0..60 {
        app.update();
    }
    playlibre_engine::view::take_sync_seconds();
    let parts = |app: &mut App| {
        let mut engine = app.world_mut().non_send_mut::<EngineState>();
        let session = engine.session.as_mut().expect("the game plays");
        let errors: Vec<_> =
            session.take_log().into_iter().filter(|l| l.level == LogLevel::Error).map(|l| l.text).collect();
        assert!(errors.is_empty(), "{}", errors.join("\n"));
        session.take_frame_times()
    };
    parts(&mut app);
    let began = Instant::now();
    for _ in 0..300 {
        app.update();
    }
    let took = began.elapsed();
    let sync = playlibre_engine::view::take_sync_seconds();
    let parts = parts(&mut app);
    let secs = Duration::from_secs_f64;
    vec![
        ("", took),
        ("scripts", secs(parts.scripts)),
        ("events", secs(parts.change_events)),
        ("physics", secs(parts.physics)),
        ("other", secs(parts.other)),
        ("sync", secs(sync)),
    ]
}

fn place(args: &[String]) -> Result<(), String> {
    let path = std::path::Path::new(args.first().ok_or("place needs a place file or folder")?);
    let seconds: f32 =
        flag(args, "--seconds").map_or(Ok(20.0), str::parse).map_err(|_| "--seconds needs a number")?;
    let began = Instant::now();
    let tree = if path.is_dir() {
        playlibre_tests::load_folder(path)?
    } else {
        playlibre_rbx::open(path).map_err(|e| e.to_string())?.0
    };
    let loaded = began.elapsed();
    let instances = tree.len();
    let began = Instant::now();
    let mut session = start(tree);
    println!(
        "{instances} instances, loaded in {:.0} ms, started in {:.0} ms",
        loaded.as_secs_f64() * 1e3,
        began.elapsed().as_secs_f64() * 1e3
    );
    let ms = |s: f64, n: u32| s * 1e3 / f64::from(n.max(1));
    let per_second = (1.0 / DT).round() as usize;
    let mut frames: Vec<(usize, Duration, FrameTimes)> = Vec::new();
    let mut second = FrameTimes::default();
    let (mut worst, mut errors) = (Duration::ZERO, 0usize);
    println!("  sec   frame    max  scripts  events  physics   other");
    for step in 0..(seconds / DT).ceil() as usize {
        let began = Instant::now();
        session.step(DT, walk(step));
        let took = began.elapsed();
        let t = session.take_frame_times();
        errors += session.take_log().iter().filter(|l| l.level == LogLevel::Error).count();
        second.add(&t);
        worst = worst.max(took);
        frames.push((step, took, t));
        if (step + 1) % per_second == 0 {
            let n = second.frames;
            let total: Duration = frames[frames.len() - per_second..].iter().map(|f| f.1).sum();
            println!(
                "{:>5} {:>7.2} {:>6.1} {:>8.2} {:>7.2} {:>8.2} {:>7.2}",
                (step + 1) / per_second,
                total.as_secs_f64() * 1e3 / per_second as f64,
                worst.as_secs_f64() * 1e3,
                ms(second.scripts, n),
                ms(second.change_events, n),
                ms(second.physics, n),
                ms(second.other, n),
            );
            second = FrameTimes::default();
            worst = Duration::ZERO;
        }
    }
    frames.sort_by_key(|f| std::cmp::Reverse(f.1));
    println!("slowest frames:");
    for (step, took, t) in frames.iter().take(10) {
        println!(
            "  frame {step:>5}: {:.1} ms (scripts {:.1}, events {:.1}, physics {:.1}, other {:.1})",
            took.as_secs_f64() * 1e3,
            t.scripts * 1e3,
            t.change_events * 1e3,
            t.physics * 1e3,
            t.other * 1e3
        );
    }
    if errors > 0 {
        println!("{errors} script errors");
    }
    Ok(())
}

fn place_joined(args: &[String]) -> Result<(), String> {
    let path = std::path::Path::new(args.first().ok_or("place needs a place file or folder")?);
    let seconds: f32 =
        flag(args, "--seconds").map_or(Ok(20.0), str::parse).map_err(|_| "--seconds needs a number")?;
    let tree = if path.is_dir() {
        playlibre_tests::load_folder(path)?
    } else {
        playlibre_rbx::open(path).map_err(|e| e.to_string())?.0
    };
    let mut host = PlaySession::host(Rc::new(RefCell::new(tree)), 0, None, false)?;
    let port = host.host_address().ok_or("no host address")?.port();
    let mut guest =
        PlaySession::join(Rc::new(RefCell::new(InstanceTree::new())), &format!("127.0.0.1:{port}"), "Bench")?;
    let began = Instant::now();
    while guest.joining().is_some() {
        host.step(DT, CharacterInput::default());
        guest.step(DT, CharacterInput::default());
        if guest.disconnected() || began.elapsed() > Duration::from_secs(300) {
            return Err("the join never finished".into());
        }
    }
    println!("joined in {:.0} ms", began.elapsed().as_secs_f64() * 1e3);
    let per_second = (1.0 / DT).round() as usize;
    println!("  sec    host   guest  scripts  receive   apply   other  KB/s     ops  waiting");
    let (mut h, mut g) = (Duration::ZERO, Duration::ZERO);
    let (mut gmax, mut second) = (Duration::ZERO, FrameTimes::default());
    for step in 0..(seconds / DT).ceil() as usize {
        let at = Instant::now();
        host.step(DT, CharacterInput::default());
        h += at.elapsed();
        let at = Instant::now();
        guest.step(DT, walk(step));
        let took = at.elapsed();
        g += took;
        gmax = gmax.max(took);
        second.add(&guest.take_frame_times());
        let _ = (host.take_frame_times(), host.take_log(), guest.take_log());
        if (step + 1) % per_second == 0 {
            let n = per_second as f64;
            let ms = |s: f64| s * 1e3 / n;
            println!(
                "{:>5} {:>7.2} {:>7.2} {:>8.2} {:>8.2} {:>7.2} {:>7.2} {:>5} {:>7} {:>8}  max {:.1}",
                (step + 1) / per_second,
                h.as_secs_f64() * 1e3 / n,
                g.as_secs_f64() * 1e3 / n,
                ms(second.scripts),
                ms(second.receive),
                ms(second.apply),
                ms(second.other),
                second.bytes_in / 1024,
                second.ops_applied,
                second.most_waiting,
                gmax.as_secs_f64() * 1e3,
            );
            (h, g, gmax, second) = (Duration::ZERO, Duration::ZERO, Duration::ZERO, FrameTimes::default());
        }
    }
    Ok(())
}

fn flag<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).map(String::as_str)
}

fn run(args: &[String]) -> Result<(), String> {
    let repeat: usize =
        flag(args, "--repeat").map_or(Ok(3), str::parse).map_err(|_| "--repeat needs a number")?;
    let only: Option<Vec<&str>> = flag(args, "--only").map(|o| o.split(',').collect());
    let mut results: BTreeMap<String, Vec<f64>> = BTreeMap::new();
    for workload in WORKLOADS.iter().filter(|w| only.as_ref().is_none_or(|o| o.contains(&w.name))) {
        // One untimed round fills caches and compiles the JIT's code.
        workload.run.times();
        let mut keys = Vec::new();
        for _ in 0..repeat {
            for (part, took) in workload.run.times() {
                let key = if part.is_empty() {
                    workload.name.to_string()
                } else {
                    format!("{}.{part}", workload.name)
                };
                if !keys.contains(&key) {
                    keys.push(key.clone());
                }
                results.entry(key).or_default().push(took.as_secs_f64());
            }
        }
        for key in keys {
            let best = results[&key].iter().copied().fold(f64::INFINITY, f64::min);
            let about = if key == workload.name { workload.about } else { "" };
            eprintln!("{key:<24} best {:>9.2} ms  {about}", best * 1000.0);
        }
    }
    let json = serde_json::to_string_pretty(&results).unwrap();
    match flag(args, "--out") {
        Some(path) => std::fs::write(path, json).map_err(|e| format!("could not write {path}: {e}")),
        None => {
            println!("{json}");
            Ok(())
        }
    }
}

/// The fastest time of each workload across `files` (comma separated).
fn best_times(files: &str) -> Result<BTreeMap<String, f64>, String> {
    let mut best: BTreeMap<String, f64> = BTreeMap::new();
    for path in files.split(',').filter(|p| !p.is_empty()) {
        let text = std::fs::read_to_string(path).map_err(|e| format!("could not read {path}: {e}"))?;
        let results: BTreeMap<String, Vec<f64>> =
            serde_json::from_str(&text).map_err(|e| format!("{path} is not bench results: {e}"))?;
        for (name, times) in results {
            for t in times {
                let entry = best.entry(name.clone()).or_insert(f64::INFINITY);
                *entry = entry.min(t);
            }
        }
    }
    Ok(best)
}

fn compare(args: &[String]) -> Result<(), String> {
    let old = best_times(flag(args, "--old").ok_or("--old is needed")?)?;
    let new = best_times(flag(args, "--new").ok_or("--new is needed")?)?;
    let threshold: f64 =
        flag(args, "--threshold").map_or(Ok(1.3), str::parse).map_err(|_| "--threshold needs a number")?;
    // Differences this small are timer and scheduler noise, whatever the ratio.
    let floor = 0.002;
    let mut slower = Vec::new();
    println!("| workload | before | after | change |");
    println!("|---|---:|---:|---:|");
    for (name, &after) in &new {
        let Some(&before) = old.get(name) else {
            println!("| {name} | (new) | {:.1} ms | |", after * 1000.0);
            continue;
        };
        let ratio = after / before;
        let mark = if ratio > threshold && after - before > floor { " ⚠" } else { "" };
        println!(
            "| {name} | {:.1} ms | {:.1} ms | {:+.0}%{mark} |",
            before * 1000.0,
            after * 1000.0,
            (ratio - 1.0) * 100.0
        );
        if !mark.is_empty() {
            slower.push(format!("{name} is {:.0}% slower", (ratio - 1.0) * 100.0));
        }
    }
    if slower.is_empty() {
        Ok(())
    } else {
        Err(format!("slower than {threshold}x the previous commit: {}", slower.join(", ")))
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("run") => run(&args[1..]),
        Some("compare") => compare(&args[1..]),
        Some("place") if args.iter().any(|a| a == "--join") => place_joined(&args[1..]),
        Some("place") => place(&args[1..]),
        Some("list") => {
            for w in WORKLOADS {
                println!("{:<24} {}", w.name, w.about);
            }
            Ok(())
        }
        _ => Err("usage: bench run [--out file] [--repeat n] [--only a,b] | bench compare --old a.json --new b.json [--threshold 1.3] | bench place <file> [--seconds n] | bench list".into()),
    };
    if let Err(e) = result {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

#[global_allocator]
static ALLOC: mimalloc::MiMalloc = mimalloc::MiMalloc;
