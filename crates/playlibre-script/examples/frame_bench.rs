use playlibre_script::ScriptRuntime;

const CASES: &[(&str, &str)] = &[
    ("empty", ""),
    (
        "200 spinners",
        r#"local rs = game:GetService("RunService")
        for i = 1, 200 do
            local p = Instance.new("Part", workspace)
            rs.Heartbeat:Connect(function(dt) p.CFrame = p.CFrame * CFrame.Angles(0, dt, 0) end)
        end"#,
    ),
    (
        "3 x 100 signals",
        r#"local rs = game:GetService("RunService")
        local n = 0
        for i = 1, 100 do
            rs.Stepped:Connect(function() n += 1 end)
            rs.Heartbeat:Connect(function() n += 1 end)
            rs.RenderStepped:Connect(function() n += 1 end)
        end"#,
    ),
    (
        "200 Changed",
        r#"local parts = {}
        for i = 1, 200 do
            local p = Instance.new("Part", workspace)
            p.Changed:Connect(function() end)
            p:GetPropertyChangedSignal("Transparency"):Connect(function() end)
            parts[i] = p
        end
        game:GetService("RunService").Heartbeat:Connect(function()
            for _, p in parts do p.Transparency = math.random() end
        end)"#,
    ),
    (
        "500 wait loops",
        r#"for i = 1, 500 do
            local p = Instance.new("Part", workspace)
            task.spawn(function()
                while true do
                    local dt = task.wait()
                    p.Position += Vector3.new(0, dt, 0)
                end
            end)
        end"#,
    ),
];

fn main() {
    let only = std::env::args().nth(1).unwrap_or_default();
    for (name, setup) in CASES.iter().filter(|c| c.0.contains(only.as_str())) {
        let rt = ScriptRuntime::new_with_tree(Default::default()).expect("runtime starts");
        rt.run(name, setup).expect("setup runs");
        let mut changes = Vec::new();
        let mut frame = |rt: &ScriptRuntime| {
            let dt = 1.0 / 500.0;
            rt.tree().borrow_mut().take_changes(&mut changes);
            let _ = rt.fire_changes(&changes);
            let _ = rt.advance(dt);
            rt.tree().borrow_mut().take_changes(&mut changes);
            let _ = rt.fire_changes(&changes);
            let _ = rt.finish_step(dt);
            rt.tree().borrow_mut().take_changes(&mut changes);
            let _ = rt.fire_changes(&changes);
        };
        for _ in 0..200 {
            frame(&rt);
        }
        let frames: u32 = std::env::var("FRAMES").ok().and_then(|f| f.parse().ok()).unwrap_or(2000);
        let mut best = f64::MAX;
        for _ in 0..3 {
            let t = std::time::Instant::now();
            for _ in 0..frames {
                frame(&rt);
            }
            best = best.min(t.elapsed().as_secs_f64());
        }
        println!("{name:>18}: {:>8.1} us/frame", best * 1e6 / f64::from(frames));
    }
}
