//! The character played on this computer answers the keys in the frame they
//! are pressed, and everything it wears, holds or that follows it is drawn
//! right with it, at any frame rate.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use bevy::prelude::*;
use bevy::time::TimeUpdateStrategy;
use playlibre_engine::view::{EngineState, PartLink, PlayInput};
use playlibre_engine::{Character, CharacterInput, PlaySession};
use playlibre_instance::{ClassKind, InstanceId, InstanceTree, Property, PropertyValue};
use playlibre_tests::{baseplate, view};

/// Dresses the character, and makes parts follow it from both frame events.
const FOLLOW: &str = r#"
    local RunService = game:GetService("RunService")
    local player = game.Players.LocalPlayer
    local char = player.Character or player.CharacterAdded:Wait()
    local root = char:WaitForChild("HumanoidRootPart")
    local function make(name, offset, parent)
        local p = Instance.new("Part")
        p.Name = name
        p.Size = Vector3.one
        p.CanCollide = false
        p.CanTouch = false
        p.CanQuery = false
        p.Massless = true
        p.CFrame = root.CFrame * offset
        p.Parent = parent
        return p
    end
    local pack = make("Pack", CFrame.new(0, 0, 1), char)
    local weld = Instance.new("WeldConstraint")
    weld.Part0, weld.Part1, weld.Parent = root, pack, pack

    local tool = Instance.new("Tool")
    tool.Name = "Sword"
    make("Handle", CFrame.identity, tool)
    tool.Parent = char

    for name, event in { Beat = RunService.Heartbeat, Drawn = RunService.RenderStepped } do
        local p = make(name, CFrame.new(0, 5, 0), workspace)
        p.Anchored = true
        event:Connect(function()
            p.CFrame = root.CFrame * CFrame.new(0, 5, 0)
        end)
    end
"#;

struct Play {
    app: App,
    character: Character,
}

impl Play {
    fn new(fps: u32, source: &str) -> Self {
        let mut tree = baseplate();
        let scripts = tree.starter_scripts(ClassKind::StarterPlayerScripts).unwrap();
        let code = tree.create(ClassKind::LocalScript, "Follow").unwrap();
        tree.set(code, Property::Source, PropertyValue::String(source.into())).unwrap();
        tree.set_parent(code, Some(scripts)).unwrap();
        let mut app = view::headless(tree);
        app.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f64(
            1.0 / f64::from(fps),
        )));
        for _ in 0..fps * 2 {
            app.update();
        }
        let character = app.world().non_send::<EngineState>().session.as_ref().unwrap().character().unwrap();
        Self { app, character }
    }

    fn frame(&mut self, input: CharacterInput) {
        self.app.world_mut().resource_mut::<PlayInput>().0 = input;
        self.app.update();
    }

    fn tree<T>(&self, f: impl FnOnce(&InstanceTree) -> T) -> T {
        f(&self.app.world().non_send::<EngineState>().tree.borrow())
    }

    fn run(&self, source: &str) {
        let engine = self.app.world().non_send::<EngineState>();
        engine.session.as_ref().unwrap().runtime().run("test", source).unwrap();
    }

    fn named(&self, name: &str) -> InstanceId {
        self.tree(|t| {
            t.descendants(t.workspace())
                .unwrap()
                .into_iter()
                .find(|p| t.name(*p) == Ok(name) && t.pose(*p).is_some())
                .unwrap_or_else(|| panic!("no {name}"))
        })
    }

    fn drawn(&mut self, id: InstanceId) -> Vec3 {
        let mut parts = self.app.world_mut().query::<(&PartLink, &Transform)>();
        parts.iter(self.app.world()).find(|(link, _)| link.0 == id).expect("drawn").1.translation
    }

    fn at(&self, id: InstanceId) -> Vec3 {
        let p = self.tree(|t| t.get_vec3(id, Property::Position)).unwrap();
        Vec3::new(p.x, p.y, p.z)
    }
}

fn walk() -> CharacterInput {
    CharacterInput { move_dir: playlibre_instance::Vec3::new(1.0, 0.0, 0.0), ..Default::default() }
}

/// How much the way from `to` to `part` changes over the frames given, in studs.
#[derive(Default)]
struct Sway(Option<(Vec3, Vec3)>);

impl Sway {
    fn note(&mut self, offset: Vec3) {
        let (lo, hi) = self.0.get_or_insert((offset, offset));
        *lo = lo.min(offset);
        *hi = hi.max(offset);
    }

    fn most(&self) -> f32 {
        self.0.map_or(0.0, |(lo, hi)| (hi - lo).max_element())
    }
}

#[test]
fn everything_on_the_character_is_drawn_with_it() {
    let mut worst = Vec::new();
    for fps in [60, 144, 240, 1000] {
        let mut play = Play::new(fps, FOLLOW);
        for _ in 0..fps / 2 {
            play.frame(walk());
        }
        let root = play.character.root;
        let worn = ["Torso", "Head", "Pack", "Beat", "Drawn"].map(|n| (n, play.named(n)));
        let mut sways = worn.map(|_| Sway::default());
        let (mut behind, mut still, mut before) = (0.0f32, 0, play.drawn(root));
        for _ in 0..fps / 2 {
            play.frame(walk());
            let here = play.drawn(root);
            behind = behind.max(here.distance(play.at(root)));
            still += u32::from(here.x - before.x < 0.5 * 16.0 / fps as f32);
            before = here;
            for ((name, id), sway) in worn.iter().zip(&mut sways) {
                // (The torso and head bob up and down with the walk.)
                let level =
                    if matches!(*name, "Torso" | "Head") { Vec3::new(1.0, 0.0, 1.0) } else { Vec3::ONE };
                sway.note((play.drawn(*id) - here) * level);
            }
        }
        for ((name, _), sway) in worn.iter().zip(&sways) {
            println!("{fps} fps: {name} sways {:.3} studs", sway.most());
            if sway.most() > 0.002 {
                worst.push(format!("{fps} fps: {name} {:.3}", sway.most()));
            }
        }
        println!("{fps} fps: drawn up to {behind:.3} studs behind, {still} frames without moving");
        if behind > 0.002 || still > 0 {
            worst.push(format!("{fps} fps: {behind:.3} behind, {still} still"));
        }
    }
    assert!(worst.is_empty(), "{worst:#?}");
}

#[test]
fn keys_move_the_character_in_the_same_frame() {
    let mut late = Vec::new();
    for fps in [60, 144, 240, 1000] {
        let mut play = Play::new(fps, "");
        let root = play.character.root;
        for (what, input) in [("walk", walk()), ("jump", CharacterInput { jump: true, ..Default::default() })]
        {
            // From different places between two ticks.
            for wait in 0..5 {
                for _ in 0..fps + wait {
                    play.frame(CharacterInput::default());
                }
                let from = play.drawn(root);
                let mut frames = 1;
                loop {
                    play.frame(input);
                    if play.drawn(root).distance(from) > 1e-4 {
                        break;
                    }
                    frames += 1;
                    assert!(frames < fps, "{fps} fps: never answers {what}");
                }
                println!("{fps} fps: {what} seen in frame {frames}");
                if frames > 1 {
                    late.push(format!("{fps} fps: {what} in frame {frames}"));
                }
            }
        }
    }
    assert!(late.is_empty(), "{late:#?}");
}

#[test]
fn walks_and_jumps_go_as_far_at_any_frame_rate() {
    let mut seen = Vec::new();
    for fps in [30, 60, 144, 240, 1000] {
        let mut play = Play::new(fps, "");
        let root = play.character.root;
        let from = play.at(root);
        for _ in 0..fps {
            play.frame(walk());
        }
        let walked = play.at(root).x - from.x;
        for _ in 0..fps {
            play.frame(CharacterInput::default());
        }
        let ground = play.at(root).y;
        play.frame(CharacterInput { jump: true, ..Default::default() });
        let (mut top, mut air) = (0.0f32, 1);
        while air < fps * 3 {
            play.frame(CharacterInput::default());
            let up = play.at(root).y - ground;
            top = top.max(up);
            air += 1;
            if up < 0.01 {
                break;
            }
        }
        println!(
            "{fps} fps: walks {walked:.2} studs, jumps {top:.2} studs, {:.3} s",
            air as f32 / fps as f32
        );
        seen.push((walked, top, air as f32 / fps as f32));
    }
    let same = |get: fn(&(f32, f32, f32)) -> f32, by: f32| {
        let all = seen.iter().map(get);
        all.clone().fold(f32::MIN, f32::max) - all.fold(f32::MAX, f32::min) < by
    };
    assert!(same(|s| s.0, 0.6) && same(|s| s.1, 0.5) && same(|s| s.2, 0.06), "{seen:?}");
}

#[test]
fn a_driver_is_drawn_in_the_seat() {
    const KART: &str = r#"
        local kart = Instance.new("Model")
        kart.Name = "Kart"
        local chassis = Instance.new("Part", kart)
        chassis.Name = "Chassis"
        chassis.Size = Vector3.new(4, 1, 4)
        chassis.Position = Vector3.new(0, 1.5, -20)
        local seat = Instance.new("VehicleSeat", kart)
        seat.Name = "Wheel"
        seat.Size = Vector3.new(2, 1, 2)
        seat.Position = Vector3.new(0, 2.5, -20)
        local weld = Instance.new("WeldConstraint", chassis)
        weld.Part0, weld.Part1 = chassis, seat
        kart.Parent = workspace
    "#;
    let mut worst = Vec::new();
    for fps in [60, 144, 240, 1000] {
        let mut play = Play::new(fps, "");
        play.run(KART);
        play.run(
            "local s = game.Players.LocalPlayer.Character.Humanoid
            workspace.Kart.Wheel:Sit(s)",
        );
        let gas = CharacterInput { throttle: 1.0, ..Default::default() };
        for _ in 0..fps / 2 {
            play.frame(gas);
        }
        let (seat, torso) = (play.named("Wheel"), play.named("Torso"));
        let mut sway = Sway::default();
        let from = play.drawn(seat);
        for _ in 0..fps / 2 {
            play.frame(gas);
            let offset = play.drawn(torso) - play.drawn(seat);
            sway.note(offset);
        }
        assert!(play.drawn(seat).distance(from) > 2.0, "it drives");
        println!("{fps} fps: driver sways {:.3} studs", sway.most());
        if sway.most() > 0.02 {
            worst.push(format!("{fps} fps: {:.3}", sway.most()));
        }
    }
    assert!(worst.is_empty(), "{worst:#?}");
}

#[test]
fn a_joined_player_moves_at_once_too() {
    const FPS: u32 = 240;
    const DT: f32 = 1.0 / FPS as f32;
    let mut tree = baseplate();
    let scripts = tree.starter_scripts(ClassKind::StarterPlayerScripts).unwrap();
    let code = tree.create(ClassKind::LocalScript, "Follow").unwrap();
    tree.set(code, Property::Source, PropertyValue::String(FOLLOW.into())).unwrap();
    tree.set_parent(code, Some(scripts)).unwrap();
    let mut host = PlaySession::host(Rc::new(RefCell::new(tree)), 0, None, false).unwrap();
    let address = format!("127.0.0.1:{}", host.host_address().unwrap().port());
    let mut guest = PlaySession::join(Rc::new(RefCell::new(InstanceTree::new())), &address, "Bea").unwrap();
    let mut both = |guest: &mut PlaySession, input| {
        guest.step(DT, input);
        host.step(DT, CharacterInput::default());
        std::thread::sleep(Duration::from_millis(1));
    };
    let find = |s: &PlaySession, name: &str| {
        let tree = s.runtime().tree().borrow();
        let own = s.character().map(|c| c.model);
        tree.descendants(tree.workspace()).unwrap().into_iter().find(|p| {
            tree.name(*p) == Ok(name)
                && tree.pose(*p).is_some()
                && (tree.parent(*p) == Ok(own) || tree.parent(*p) == Ok(Some(tree.workspace())))
        })
    };
    for frame in 0.. {
        both(&mut guest, CharacterInput::default());
        if find(&guest, "Drawn").is_some() && find(&guest, "Torso").is_some() {
            break;
        }
        assert!(frame < 5000, "never joined");
    }
    for _ in 0..FPS {
        both(&mut guest, CharacterInput::default());
    }
    let root = guest.character().unwrap().root;
    let drawn = |s: &PlaySession, id| {
        let tree = s.runtime().tree().borrow();
        let p = tree.get_vec3(id, Property::Position).unwrap() + s.physics().shown_offset(&tree, id);
        Vec3::new(p.x, p.y, p.z)
    };
    let from = drawn(&guest, root);
    both(&mut guest, walk());
    assert!(drawn(&guest, root).x > from.x + 1e-4, "it moves in the frame the key goes down");
    for _ in 0..FPS / 2 {
        both(&mut guest, walk());
    }
    // (What scripts put by the character is moved along when drawn, see above.)
    let mut worn = ["Torso", "Pack"].map(|n| (n, find(&guest, n).unwrap(), Sway::default()));
    let mut before = drawn(&guest, root);
    let (mut least, mut most) = (f32::MAX, f32::MIN);
    for _ in 0..FPS {
        both(&mut guest, walk());
        let here = drawn(&guest, root);
        (least, most) = (least.min(here.x - before.x), most.max(here.x - before.x));
        before = here;
        for (name, id, sway) in &mut worn {
            let level = if *name == "Torso" { Vec3::new(1.0, 0.0, 1.0) } else { Vec3::ONE };
            sway.note((drawn(&guest, *id) - here) * level);
        }
    }
    println!("joined: {least:.4} to {most:.4} studs a frame");
    let step = 16.0 * DT;
    assert!(least > step * 0.9 && most < step * 1.1, "steady: {least} to {most}, not {step}");
    for (name, _, sway) in &worn {
        println!("joined: {name} sways {:.3} studs", sway.most());
        assert!(sway.most() < 0.002, "{name} sways {}", sway.most());
    }
}

/// Gives a joined player things welded to them while they walk.
const GIVE: &str = r#"
    local char = game.Players.Bea.Character
    local root = char.HumanoidRootPart
    local function make(name, parent, class)
        local p = Instance.new("Part")
        p.Name = name
        p.Size = Vector3.one
        p.CanCollide = false
        p.Massless = true
        p.CFrame = root.CFrame * CFrame.new(0, 0, 3)
        local weld = Instance.new(class)
        weld.Part0, weld.Part1 = root, p
        if class == "Weld" then weld.C0 = CFrame.new(0, 0, 3) end
        weld.Parent = p
        p.Parent = parent
    end
    make("Worn", char, "WeldConstraint")
    make("Jointed", char, "Weld")
    make("Pet", workspace, "WeldConstraint")
    make("Orb", workspace, "Weld")
"#;

#[test]
fn what_the_server_welds_to_a_joined_player_stays_with_them() {
    const DT: f32 = 1.0 / 120.0;
    let mut host = PlaySession::host(Rc::new(RefCell::new(baseplate())), 0, None, false).unwrap();
    let address = format!("127.0.0.1:{}", host.host_address().unwrap().port());
    let mut guest = PlaySession::join(Rc::new(RefCell::new(InstanceTree::new())), &address, "Bea").unwrap();
    let both = |guest: &mut PlaySession, host: &mut PlaySession, input| {
        guest.step(DT, input);
        host.step(DT, CharacterInput::default());
        std::thread::sleep(Duration::from_millis(8));
    };
    for frame in 0.. {
        both(&mut guest, &mut host, CharacterInput::default());
        if frame > 120 && guest.character().is_some() {
            break;
        }
        assert!(frame < 2000, "never joined");
    }
    for _ in 0..60 {
        both(&mut guest, &mut host, walk());
    }
    host.runtime().run("give", GIVE).unwrap();
    for _ in 0..90 {
        both(&mut guest, &mut host, walk());
    }
    let root = guest.character().unwrap().root;
    let find = |s: &PlaySession, name: &str| {
        let tree = s.runtime().tree().borrow();
        let all = tree.descendants(tree.workspace()).unwrap();
        all.into_iter().find(|p| tree.name(*p) == Ok(name)).unwrap_or_else(|| panic!("no {name}"))
    };
    let mut given =
        ["Worn", "Jointed", "Pet", "Orb"].map(|n| (n, find(&guest, n), Sway::default(), Vec3::ZERO));
    for _ in 0..60 {
        both(&mut guest, &mut host, walk());
        let tree = guest.runtime().tree().borrow();
        let at = |id| {
            let p = tree.get_vec3(id, Property::Position).unwrap() + guest.physics().shown_offset(&tree, id);
            Vec3::new(p.x, p.y, p.z)
        };
        for (_, id, sway, offset) in &mut given {
            *offset = at(*id) - at(root);
            sway.note(*offset);
        }
    }
    let mut off = Vec::new();
    for (name, _, sway, offset) in &given {
        println!("given: {name} sways {:.3} studs, held {:.3} studs away", sway.most(), offset.length());
        if sway.most() > 0.002 || (offset.length() - 3.0).abs() > 0.01 {
            off.push(*name);
        }
    }
    assert!(off.is_empty(), "{off:?} not held where they are welded");
}
