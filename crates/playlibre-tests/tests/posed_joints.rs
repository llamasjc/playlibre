//! A game's local scripts lean every player's body by its joints' C0, on each
//! computer for itself. In a joined game what the host's own local scripts
//! pose stays on the host's screen: sent on, it would add to the pose the
//! joined player's scripts give the same joint, more in every frame, until
//! the character turns cartwheels.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use playlibre_engine::{CharacterInput, PlaySession};
use playlibre_instance::{ClassKind, InstanceId, InstanceTree, Property, PropertyValue, Rotation, Vec3};
use playlibre_tests::baseplate;

/// Leans a body forward while its `Sprint` attribute is on. A joint that isn't
/// as this left it was given a new rest by something else, and is leaned from
/// there.
const LEAN: &str = r#"
    local Players = game:GetService("Players")
    local rigs = {}
    game:GetService("RunService").Stepped:Connect(function(_, dt)
        for _, player in Players:GetPlayers() do
            local char = player.Character
            local root = char and char:FindFirstChild("HumanoidRootPart")
            local joint = root and root:FindFirstChild("RootJoint")
            if not joint then continue end
            local rig = rigs[joint] or { base = joint.C0, lean = 0 }
            rigs[joint] = rig
            if rig.set and not joint.C0:FuzzyEq(rig.set, 1e-4) then
                rig.base = joint.C0
            end
            local want = if char:GetAttribute("Sprint") then 1 else 0
            rig.lean += (want - rig.lean) * (1 - math.exp(-dt * 12))
            local at = rig.base.Position
            local down = Vector3.new(0, -0.8 * rig.lean, 0)
            local turn = CFrame.new(at + down) * CFrame.Angles(math.rad(-12) * rig.lean, 0, 0) * CFrame.new(-at)
            rig.set = rig.base * (rig.base:Inverse() * turn * rig.base)
            joint.C0 = rig.set
        end
    end)
"#;

const SPRINTS: &str = r#"
    while true do
        for _, player in game.Players:GetPlayers() do
            if player.Character then
                player.Character:SetAttribute("Sprint", not player.Character:GetAttribute("Sprint"))
            end
        end
        task.wait(1.5)
    end
"#;

fn game() -> InstanceTree {
    let mut tree = baseplate();
    let scripts = tree.starter_scripts(ClassKind::StarterPlayerScripts).unwrap();
    let lean = tree.create(ClassKind::LocalScript, "Lean").unwrap();
    tree.set(lean, Property::Source, PropertyValue::String(LEAN.into())).unwrap();
    tree.set_parent(lean, Some(scripts)).unwrap();
    let sprints = tree.create(ClassKind::Script, "Sprints").unwrap();
    tree.set(sprints, Property::Source, PropertyValue::String(SPRINTS.into())).unwrap();
    tree.set_parent(sprints, Some(tree.workspace())).unwrap();
    tree
}

fn torso(play: &PlaySession) -> Option<InstanceId> {
    let model = play.character()?.model;
    play.runtime().tree().borrow().find_first_child(model, "Torso").ok().flatten()
}

/// How far the own character's torso is tipped over, in degrees.
fn tipped(play: &PlaySession) -> f32 {
    let Some(torso) = torso(play) else { return 0.0 };
    let turn = play.runtime().tree().borrow().get_vec3(torso, Property::Orientation).unwrap();
    Rotation::from_orientation(turn).y.dot(Vec3::new(0.0, 1.0, 0.0)).clamp(-1.0, 1.0).acos().to_degrees()
}

fn walk() -> CharacterInput {
    CharacterInput { move_dir: Vec3::new(1.0, 0.0, 0.0), ..Default::default() }
}

#[test]
fn a_leaning_body_leans_no_further_at_any_frame_rate() {
    for fps in [30, 60, 144, 400, 1000] {
        let mut play = PlaySession::start(Rc::new(RefCell::new(game())), true).unwrap();
        let mut most = 0f32;
        for frame in 0..fps * 4 {
            play.step(1.0 / fps as f32, walk());
            if frame > fps {
                most = most.max(tipped(&play));
            }
        }
        println!("{fps} a second: {most:.1} degrees");
        assert!((11.0..13.0).contains(&most), "{fps} a second: {most} degrees");
    }
}

#[test]
fn the_hosts_local_poses_stay_on_its_screen() {
    const DT: f32 = 1.0 / 120.0;
    let mut host = PlaySession::host(Rc::new(RefCell::new(game())), 0, None, true).unwrap();
    let address = format!("127.0.0.1:{}", host.host_address().unwrap().port());
    let mut guest = PlaySession::join(Rc::new(RefCell::new(InstanceTree::new())), &address, "Bea").unwrap();
    let mut both = |guest: &mut PlaySession, input| {
        guest.step(DT, input);
        host.step(DT, walk());
        std::thread::sleep(Duration::from_millis(4));
        tipped(&host)
    };
    for frame in 0.. {
        both(&mut guest, CharacterInput::default());
        if frame > 120 && torso(&guest).is_some() {
            break;
        }
        assert!(frame < 3000, "never joined");
    }
    let mut most = (0f32, 0f32);
    let mut shown = Vec::new();
    for frame in 0..720 {
        let on_host = both(&mut guest, walk());
        most = (most.0.max(tipped(&guest)), most.1.max(on_host));
        if frame % 30 == 0 {
            shown.push(tipped(&guest).round());
        }
    }
    println!("joined: {:.1} degrees, host: {:.1}, over time {shown:?}", most.0, most.1);
    assert!((11.0..13.0).contains(&most.0), "joined: {} degrees", most.0);
    assert!((11.0..13.0).contains(&most.1), "host: {} degrees", most.1);
}
