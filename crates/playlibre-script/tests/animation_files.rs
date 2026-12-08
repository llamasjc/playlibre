//! A game's own animations played from its animation files: on players'
//! computers the server's sequences aren't there, so the workspace lists
//! the Hub file for each address and the file is fetched.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use playlibre_instance::{PropertyValue, place};
use playlibre_script::{AnimationFile, ScriptRuntime, set_animation_files};

static FILE: Mutex<String> = Mutex::new(String::new());
static ARRIVED: AtomicBool = AtomicBool::new(false);
static ASKED: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Stands in for the Hub: the file is on its way until `ARRIVED`.
fn hub(name: &str) -> AnimationFile {
    ASKED.lock().unwrap().push(name.to_owned());
    if name != "asset://feed.anim" {
        return AnimationFile::Missing;
    }
    if ARRIVED.load(Ordering::SeqCst) {
        AnimationFile::Ready(FILE.lock().unwrap().clone().into_bytes())
    } else {
        AnimationFile::Waiting
    }
}

fn run(rt: &ScriptRuntime, src: &str) {
    if let Err(err) = rt.run("test", src) {
        panic!("script failed: {err}");
    }
}

#[test]
fn a_listed_file_plays_once_it_arrives_from_the_hub() {
    // The sequence as the publishing side saves it, then gone from the game.
    let maker = ScriptRuntime::new_with_tree(Default::default()).unwrap();
    run(
        &maker,
        r##"
        local s = Instance.new("KeyframeSequence")
        s.Name = "Reach"
        s.Loop = false
        for i, angle in { 0, math.pi / 2, math.pi / 2 } do
            local k = Instance.new("Keyframe")
            k.Time = (i - 1) * 0.5
            local root = Instance.new("Pose")
            root.Name = "HumanoidRootPart"
            root.Weight = 0
            root.Parent = k
            local torso = Instance.new("Pose")
            torso.Name = "Torso"
            torso.Weight = 0
            torso.Parent = root
            local arm = Instance.new("Pose")
            arm.Name = "Right Arm"
            arm.CFrame = CFrame.Angles(0, 0, angle)
            arm.Parent = torso
            k.Parent = s
        end
        s.Parent = workspace
    "##,
    );
    {
        let tree = maker.tree().borrow();
        let sequence = tree.find_first_child(tree.workspace(), "Reach").unwrap().unwrap();
        *FILE.lock().unwrap() = place::save_model(&tree, sequence).unwrap();
    }
    set_animation_files(Some(hub));

    let rt = ScriptRuntime::new_with_tree(Default::default()).unwrap();
    {
        let mut tree = rt.tree().borrow_mut();
        let ws = tree.workspace();
        let list = PropertyValue::String(r#"{"777":"asset://feed.anim"}"#.into());
        tree.set_extra(ws, playlibre_instance::ANIMATION_FILES, Some(list)).unwrap();
    }
    run(
        &rt,
        r##"
        local model = Instance.new("Model")
        model.Name = "Rig"
        local humanoid = Instance.new("Humanoid")
        humanoid.Parent = model
        model.Parent = workspace
        local animation = Instance.new("Animation")
        animation.Name = "Swing"
        animation.AnimationId = "rbxassetid://777"
        _G.track = humanoid:LoadAnimation(animation)
        local track = _G.track
        print(track.Name)
        track:Play(0)
        local other = Instance.new("Animation")
        other.AnimationId = "rbxassetid://5"
        print(humanoid:LoadAnimation(other).Length)
    "##,
    );
    let out: Vec<String> = rt.take_output().into_iter().map(|l| l.text).collect();
    // Still on its way: a stand-in plays. An unlisted number is just missing.
    assert_eq!(out[1], "1", "{out:?}");
    assert_ne!(out[0], "Reach", "{out:?}");
    assert!(ASKED.lock().unwrap().iter().any(|n| n == "asset://feed.anim"));
    assert!(ASKED.lock().unwrap().iter().any(|n| n == "rbxassetid://5"));

    ARRIVED.store(true, Ordering::SeqCst);
    for _ in 0..8 {
        let _ = rt.step(0.1);
    }
    run(&rt, "print(_G.track.Name, _G.track.Length, workspace:FindFirstChild('Reach'))");
    let out: Vec<String> = rt.take_output().into_iter().map(|l| l.text).collect();
    assert_eq!(out, ["Reach 1 nil"].map(String::from));
    let humanoid = {
        let tree = rt.tree().borrow();
        let rig = tree.find_first_child(tree.workspace(), "Rig").unwrap().unwrap();
        tree.find_first_child(rig, "Humanoid").unwrap().unwrap()
    };
    let (pose, _) = rt.animation_pose(humanoid).expect("playing");
    assert!((pose.right_arm.swing - 90.0).abs() < 15.0, "{pose:?}");

    // Once there, a new track plays it straight away.
    run(
        &rt,
        r##"
        local a = Instance.new("Animation")
        a.AnimationId = "http://assets.example/asset/?id=777"
        print(workspace.Rig.Humanoid:LoadAnimation(a).Name)
    "##,
    );
    let out: Vec<String> = rt.take_output().into_iter().map(|l| l.text).collect();
    assert_eq!(out, ["Reach"].map(String::from));
    set_animation_files(None);
}
