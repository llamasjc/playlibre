//! What tweens cost: 2,000 playing at once, starting them all, and
//! finishing them all.
//!
//! `cargo test --release -p playlibre-script --test tween_cost -- --ignored --nocapture`

use std::time::Instant;

use playlibre_instance::InstanceTree;
use playlibre_script::ScriptRuntime;

fn ms(run: impl FnOnce()) -> f64 {
    let t = Instant::now();
    run();
    t.elapsed().as_secs_f64() * 1e3
}

#[test]
#[ignore = "timing; run by hand"]
fn many_tweens_cost_little() {
    let goals = [
        ("position", "Part", "{ Position = Vector3.new(10, 0, 0) }"),
        ("cframe", "Part", "{ CFrame = CFrame.new(10, 0, 0) * CFrame.Angles(0, 1, 0) }"),
        ("colour", "Part", "{ Color = Color3.new(1, 0, 0), Transparency = 1 }"),
        ("frame", "Frame", "{ Position = UDim2.fromScale(1, 1), BackgroundTransparency = 1 }"),
        ("rotation", "Frame", "{ Rotation = 90 }"),
    ];
    for (name, class, goal) in goals {
        let rt = ScriptRuntime::new_with_tree(InstanceTree::new()).unwrap();
        rt.run(
            "make",
            &format!(
                r#"
                local TweenService = game:GetService("TweenService")
                local info = TweenInfo.new(1, Enum.EasingStyle.Quad)
                _G.tweens, _G.done = {{}}, 0
                for i = 1, 2000 do
                    local x = Instance.new("{class}")
                    x.Parent = workspace
                    local t = TweenService:Create(x, info, {goal})
                    t.Completed:Connect(function() _G.done += 1 end)
                    _G.tweens[i] = t
                end
                "#
            ),
        )
        .unwrap();
        rt.step(0.001);
        let start = ms(|| rt.run("play", "for _, t in _G.tweens do t:Play() end").unwrap());
        let step = ms(|| (0..100).for_each(|_| drop(rt.step(0.005)))) / 100.0;
        let finish = ms(|| drop(rt.step(1.0)));
        rt.run("check", "assert(_G.done == 2000, _G.done)").unwrap();
        let idle = ms(|| (0..100).for_each(|_| drop(rt.step(0.005)))) / 100.0;
        println!(
            "tweens cost {name}: start {start:.2} ms, {step:.3} ms a frame, finish {finish:.2} ms, idle {idle:.3} ms"
        );
    }
}
