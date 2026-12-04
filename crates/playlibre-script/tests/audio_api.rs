//! The audio objects: players, wires, emitters, listeners and effects.

use playlibre_instance::{InstanceId, PropertyValue};
use playlibre_script::ScriptRuntime;

fn run(rt: &ScriptRuntime, src: &str) {
    if let Err(err) = rt.run("test", src) {
        panic!("script failed: {err}");
    }
}

fn printed(rt: &ScriptRuntime) -> Vec<String> {
    rt.take_output().into_iter().map(|l| l.text).collect()
}

fn steps(rt: &ScriptRuntime, n: usize) {
    for _ in 0..n {
        let errors = rt.step(1.0 / 30.0);
        assert!(errors.is_empty(), "{errors:?}");
    }
}

fn find(rt: &ScriptRuntime, name: &str) -> InstanceId {
    let tree = rt.tree().borrow();
    tree.find_first_child(tree.workspace(), name).unwrap().unwrap()
}

#[test]
fn wires_join_pins_and_say_so() {
    let rt = ScriptRuntime::new_with_tree(Default::default()).unwrap();
    run(
        &rt,
        r##"
        local player = Instance.new("AudioPlayer", workspace)
        local out = Instance.new("AudioDeviceOutput", workspace)
        local fader = Instance.new("AudioFader", workspace)
        local mixer = Instance.new("AudioChannelMixer")
        print(#player:GetInputPins(), player:GetOutputPins()[1], out:GetInputPins()[1], #out:GetOutputPins())
        print(table.concat(fader:GetInputPins(), ","), table.concat(mixer:GetInputPins(), ","))
        print(table.concat(Instance.new("AudioCompressor"):GetInputPins(), ","))
        local seen = {}
        fader.WiringChanged:Connect(function(connected, pin, wire, other)
            table.insert(seen, tostring(connected) .. " " .. pin .. " " .. other.ClassName)
        end)
        local a = Instance.new("Wire", workspace)
        a.SourceInstance = player
        print(a.Connected)
        a.TargetInstance = fader
        local b = Instance.new("Wire", workspace)
        b.SourceInstance = fader
        b.TargetInstance = out
        print(a.Connected, b.Connected, a.SourceInstance == player, a.TargetInstance == fader)
        print(#fader:GetConnectedWires("Input"), #fader:GetConnectedWires("Output"), #player:GetConnectedWires("Output"))
        b.SourceName = "Nope"
        print(b.Connected)
        task.wait()
        print(table.concat(seen, ";"))
        "##,
    );
    steps(&rt, 2);
    assert_eq!(
        printed(&rt),
        [
            "0 Output Input 0",
            "Input Left,Right",
            "Input,Sidechain",
            "false",
            "true true true true",
            "1 1 1",
            "false",
            "true Input AudioPlayer;true Output AudioDeviceOutput;false Output AudioDeviceOutput",
        ]
    );
}

#[test]
fn players_play_stop_and_end() {
    let rt = ScriptRuntime::new_with_tree(Default::default()).unwrap();
    run(
        &rt,
        r##"
        local p = Instance.new("AudioPlayer")
        p.Name = "Music"
        p.Asset = "rbxassetid://1"
        p.Parent = workspace
        print(p.IsReady, p.IsPlaying, p.TimePosition)
        "##,
    );
    let id = find(&rt, "Music");
    rt.tree().borrow_mut().set_extra(id, "TimeLength", Some(PropertyValue::Number(1.0))).unwrap();
    run(
        &rt,
        r##"
        local p = workspace.Music
        _G.ended = 0
        p.Ended:Connect(function() _G.ended += 1 end)
        p:Play()
        print(p.IsPlaying, p.TimeLength)
        "##,
    );
    assert_eq!(rt.take_sound_restarts(), [id]);
    steps(&rt, 15);
    run(
        &rt,
        "local p = workspace.Music print(p.TimePosition > 0.3 and p.TimePosition < 0.7) p:Stop() print(p.IsPlaying)",
    );
    let at = rt.tree().borrow().get_extra(id, "playlibre.playing").unwrap();
    assert_eq!(at, Some(PropertyValue::Bool(false)));
    steps(&rt, 30);
    run(
        &rt,
        "local p = workspace.Music print(_G.ended, p.TimePosition > 0.3 and p.TimePosition < 0.7) p:Play()",
    );
    steps(&rt, 30);
    run(&rt, "local p = workspace.Music print(_G.ended, p.IsPlaying, p.TimePosition)");
    run(
        &rt,
        "local p = workspace.Music p.Looping = true _G.loops = 0 p.Looped:Connect(function() _G.loops += 1 end) p:Play()",
    );
    steps(&rt, 70);
    run(&rt, "print(_G.loops >= 2, workspace.Music.IsPlaying)");
    assert_eq!(printed(&rt), ["true false 0", "true 1", "true", "false", "0 true", "1 false 0", "true true"]);
}

#[test]
fn the_engine_hearing_the_end_ends_it() {
    let rt = ScriptRuntime::new_with_tree(Default::default()).unwrap();
    run(
        &rt,
        r##"
        local p = Instance.new("AudioPlayer")
        p.Name = "Ding"
        p.Parent = workspace
        p.Ended:Connect(function() print("ended", p.IsPlaying) end)
        p:Play()
        "##,
    );
    let id = find(&rt, "Ding");
    rt.sound_ended(id);
    steps(&rt, 1);
    assert_eq!(printed(&rt), ["ended false"]);
}

#[test]
fn emitters_are_heard_by_listeners_as_their_curves_say() {
    let rt = ScriptRuntime::new_with_tree(Default::default()).unwrap();
    run(
        &rt,
        r##"
        local a = Instance.new("Part", workspace)
        local b = Instance.new("Part", workspace)
        b.Position = Vector3.new(0, 0, 40)
        local e = Instance.new("AudioEmitter", a)
        local l = Instance.new("AudioListener", b)
        print(e:GetAudibilityFor(l), l:GetAudibilityFor(e))
        e:SetDistanceAttenuation({ [0] = 1, [100] = 0 })
        print(e:GetAudibilityFor(l), e:GetDistanceAttenuation()[100])
        print(#e:GetInteractingListeners(), #l:GetInteractingEmitters())
        l.AudioInteractionGroup = "Radio"
        print(e:GetAudibilityFor(l), #e:GetInteractingListeners())
        "##,
    );
    assert_eq!(printed(&rt), ["0.25 0.25", "0.6 0", "1 1", "0 0"]);
}

#[test]
fn filters_answer_their_gain() {
    let rt = ScriptRuntime::new_with_tree(Default::default()).unwrap();
    run(
        &rt,
        r##"
        local f = Instance.new("AudioFilter")
        f.FilterType = Enum.AudioFilterType.Lowpass12dB
        f.Frequency = 1000
        print(math.abs(f:GetGainAt(20)) < 0.1, f:GetGainAt(10000) < -30, math.abs(f:GetGainAt(1000) + 3) < 0.2)
        f.FilterType = Enum.AudioFilterType.Peak
        f.Gain = 6
        print(math.abs(f:GetGainAt(1000) - 6) < 0.1, math.abs(f:GetGainAt(50)) < 0.5)
        f.Bypass = true
        print(f:GetGainAt(1000))
        "##,
    );
    assert_eq!(printed(&rt), ["true true true", "true true", "0"]);
}

#[test]
fn analyzers_hear_what_plays_into_them() {
    let rt = ScriptRuntime::new_with_tree(Default::default()).unwrap();
    run(
        &rt,
        r##"
        local p = Instance.new("AudioPlayer", workspace)
        local an = Instance.new("AudioAnalyzer", workspace)
        local w = Instance.new("Wire", an)
        w.SourceInstance = p
        w.TargetInstance = an
        print(an.RmsLevel, #an:GetSpectrum())
        p:Play()
        print(an.RmsLevel > 0, an.PeakLevel >= an.RmsLevel, #an:GetSpectrum() > 0)
        "##,
    );
    assert_eq!(printed(&rt), ["0 256", "true true true"]);
}
