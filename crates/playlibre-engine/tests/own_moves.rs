use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use playlibre_engine::weather::{Proxy, Weather};
use playlibre_engine::{CharacterInput, PlaySession};
use playlibre_instance::{ClassKind, InstanceId, InstanceTree, Property, PropertyValue, Vec3};

const DT: f32 = 1.0 / 60.0;

fn add(tree: &mut InstanceTree, class: ClassKind, parent: InstanceId, name: &str) -> InstanceId {
    let id = tree.create(class, name).unwrap();
    tree.set_parent(id, Some(parent)).unwrap();
    id
}

fn block(tree: &mut InstanceTree, name: &str, at: Vec3, size: Vec3) {
    let ws = tree.workspace();
    let part = add(tree, ClassKind::Part, ws, name);
    tree.set(part, Property::Position, PropertyValue::Vec3(at)).unwrap();
    tree.set(part, Property::Size, PropertyValue::Vec3(size)).unwrap();
    tree.set(part, Property::Anchored, PropertyValue::Bool(true)).unwrap();
}

fn game() -> InstanceTree {
    let mut tree = InstanceTree::new();
    block(&mut tree, "Floor", Vec3::new(0.0, -0.5, 0.0), Vec3::new(400.0, 1.0, 400.0));
    let ws = tree.workspace();
    let spawn = add(&mut tree, ClassKind::SpawnLocation, ws, "Spawn");
    tree.set(spawn, Property::Size, PropertyValue::Vec3(Vec3::new(6.0, 1.0, 6.0))).unwrap();
    tree.set(spawn, Property::Position, PropertyValue::Vec3(Vec3::new(0.0, 0.5, 0.0))).unwrap();
    tree.set(spawn, Property::Anchored, PropertyValue::Bool(true)).unwrap();
    for (i, (x, z)) in [(14.0, 14.0), (14.0, -14.0), (-14.0, 14.0), (-14.0, -14.0)].into_iter().enumerate() {
        block(&mut tree, &format!("Pillar{i}"), Vec3::new(x, 6.0, z), Vec3::new(4.0, 12.0, 4.0));
    }
    let sss = tree.service(ClassKind::ServerScriptService).unwrap();
    let code = add(&mut tree, ClassKind::Script, sss, "Spin");
    tree.set(
        code,
        Property::Source,
        PropertyValue::String(
            r#"
            local p = Instance.new("Part")
            p.Anchored = true
            p.Position = Vector3.new(0, 30, 60)
            p.Parent = workspace
            game:GetService("RunService").Heartbeat:Connect(function(dt)
                p.CFrame = p.CFrame * CFrame.Angles(0, dt, 0)
            end)
            "#
            .into(),
        ),
    )
    .unwrap();
    tree
}

fn host() -> PlaySession {
    PlaySession::host(Rc::new(RefCell::new(game())), 0, None, true).unwrap()
}

fn host_addr(host: &PlaySession) -> std::net::SocketAddr {
    let port = host.host_address().unwrap().port();
    format!("127.0.0.1:{port}").parse().unwrap()
}

fn join(address: &str) -> PlaySession {
    PlaySession::join(Rc::new(RefCell::new(InstanceTree::new())), address, "Runner").unwrap()
}

fn root(s: &PlaySession) -> Vec3 {
    let c = s.character().unwrap();
    s.runtime().tree().borrow().get_vec3(c.root, Property::Position).unwrap()
}

fn on_host(host: &PlaySession) -> Option<Vec3> {
    let t = host.runtime().tree().borrow();
    let player = *host.players().get(1)?;
    let model = t.get_ref(player, Property::Character)?;
    let r = t.find_first_child(model, "HumanoidRootPart").ok()??;
    t.get_vec3(r, Property::Position)
}

fn frame(host: &mut PlaySession, guest: &mut PlaySession, input: CharacterInput) {
    let began = Instant::now();
    host.step(DT, CharacterInput::default());
    guest.step(DT, input);
    let spent = began.elapsed();
    if spent < Duration::from_secs_f32(DT) {
        std::thread::sleep(Duration::from_secs_f32(DT) - spent);
    }
}

fn wait(
    host: &mut PlaySession,
    guest: &mut PlaySession,
    seconds: f32,
    what: &str,
    done: impl Fn(&PlaySession, &PlaySession) -> bool,
) {
    let until = Instant::now() + Duration::from_secs_f32(seconds);
    while Instant::now() < until {
        frame(host, guest, CharacterInput::default());
        if done(host, guest) {
            return;
        }
    }
    panic!("gave up waiting for {what}");
}

fn joined(proxy: &Proxy, host: &mut PlaySession) -> PlaySession {
    let mut guest = join(&proxy.address());
    wait(host, &mut guest, 60.0, "the runner to join", |h, g| {
        g.character().is_some() && on_host(h).is_some()
    });
    for _ in 0..60 {
        frame(host, &mut guest, CharacterInput::default());
    }
    guest
}

fn lap(t: f32) -> CharacterInput {
    let side = (t / 1.6) as u32 % 4;
    let move_dir = [
        Vec3::new(1.0, 0.0, 0.0),
        Vec3::new(0.0, 0.0, 1.0),
        Vec3::new(-1.0, 0.0, 0.0),
        Vec3::new(0.0, 0.0, -1.0),
    ][side as usize];
    CharacterInput { move_dir, jump: (t % 2.3) < 0.1, ..Default::default() }
}

#[derive(Debug, Default)]
struct Run {
    frames: u32,
    jumps: Vec<(f32, f32)>,
    stalled: f32,
    walked: f32,
}

fn run(
    host: &mut PlaySession,
    guest: &mut PlaySession,
    seconds: f32,
    mut each: impl FnMut(f32, &mut PlaySession),
) -> Run {
    let mut out = Run::default();
    let began = Instant::now();
    let mut was = root(guest);
    let mut still = 0.0f32;
    while began.elapsed().as_secs_f32() < seconds {
        let t = began.elapsed().as_secs_f32();
        each(t, guest);
        frame(host, guest, lap(t));
        let now = root(guest);
        let flat = Vec3::new(now.x - was.x, 0.0, now.z - was.z).length();
        if (now - was).length() > 2.0 {
            out.jumps.push((t, (now - was).length()));
        }
        if flat < 0.01 {
            still += DT;
            out.stalled = out.stalled.max(still);
        } else {
            still = 0.0;
        }
        out.walked += flat;
        out.frames += 1;
        was = now;
    }
    out
}

fn check(run: &Run, seconds: f32) {
    assert!(run.jumps.is_empty(), "thrown about: {:?}", run.jumps);
    assert!(run.stalled < 0.25, "stood still for {} s with the keys held", run.stalled);
    assert!(run.walked > seconds * 10.0, "walked only {} studs in {seconds} s", run.walked);
}

fn caught_up(host: &mut PlaySession, guest: &mut PlaySession) {
    wait(host, guest, 15.0, "the host to have the runner where they are", |h, g| {
        on_host(h).is_some_and(|at| (at - root(g)).length() < 2.0)
    });
}

#[test]
fn walking_round_pillars_over_a_bad_network_is_never_thrown_back() {
    let mut host = host();
    let proxy = Proxy::start(host_addr(&host), Weather::parse("250/150/15").unwrap(), 21);
    let mut guest = joined(&proxy, &mut host);
    let lapped = run(&mut host, &mut guest, 12.0, |_, _| {});
    check(&lapped, 12.0);
    caught_up(&mut host, &mut guest);
    assert!(!guest.disconnected());
}

#[test]
fn a_network_that_stalls_for_seconds_doesnt_stop_the_character() {
    let mut host = host();
    let proxy = Proxy::start(host_addr(&host), Weather::STORMY, 5);
    let mut guest = joined(&proxy, &mut host);
    let mut held = false;
    let lapped = run(&mut host, &mut guest, 12.0, |t, _| {
        if !held && t > 2.0 {
            proxy.hold(Duration::from_secs(6));
            held = true;
        }
    });
    check(&lapped, 12.0);
    caught_up(&mut host, &mut guest);
    assert!(!guest.disconnected());
}

#[test]
fn with_no_connection_at_all_the_character_keeps_going_and_comes_back_where_it_is() {
    let mut host = host();
    let proxy = Proxy::start(host_addr(&host), Weather::STORMY, 9);
    let mut guest = joined(&proxy, &mut host);
    guest.set_silence_limit(Duration::from_secs(3));
    proxy.vanish();
    let offline = run(&mut host, &mut guest, 8.0, |_, _| {});
    assert!(guest.disconnected());
    check(&offline, 8.0);
    let here = root(&guest);

    proxy.heal();
    let mut again = guest.rejoin().unwrap();
    let until = Instant::now() + Duration::from_secs(60);
    while !again.arrived() {
        assert!(Instant::now() < until, "never came back");
        frame(&mut host, &mut again, CharacterInput::default());
        guest.step(DT, CharacterInput::default());
    }
    again.take_place_of(&guest);
    wait(&mut host, &mut again, 30.0, "the character", |_, g| g.character().is_some());
    for _ in 0..120 {
        frame(&mut host, &mut again, CharacterInput::default());
    }
    let back = root(&again);
    assert!(
        Vec3::new(back.x - here.x, 0.0, back.z - here.z).length() < 3.0,
        "came back at {back:?}, not {here:?}"
    );
    caught_up(&mut host, &mut again);
    let after = run(&mut host, &mut again, 4.0, |_, _| {});
    check(&after, 4.0);
}
