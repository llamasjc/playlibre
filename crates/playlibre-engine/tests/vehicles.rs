//! Vehicles and loose assemblies that a joined player moves, over a slow connection.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use playlibre_engine::weather::{Proxy, Weather};
use playlibre_engine::{CharacterInput, PlaySession};
use playlibre_instance::{ClassKind, InstanceId, InstanceTree, Property, PropertyValue, Vec3};

const DT: f32 = 1.0 / 60.0;

const CARS: &str = r#"
local function part(parent, class, name, size, at)
    local p = Instance.new(class)
    p.Name = name
    p.Size = size
    p.Position = at
    p.Anchored = false
    p.Parent = parent
    return p
end
local function weld(a, b)
    local w = Instance.new("WeldConstraint")
    w.Part0, w.Part1 = a, b
    w.Parent = a
end

local kart = Instance.new("Model")
kart.Name = "Kart"
local base = part(kart, "Part", "Base", Vector3.new(6, 1, 10), Vector3.new(30, 1, 0))
local seat = part(kart, "VehicleSeat", "Seat", Vector3.new(2, 1, 2), Vector3.new(30, 2, 0))
local back = part(kart, "Seat", "Back", Vector3.new(2, 1, 2), Vector3.new(30, 2, 3))
local horn = part(kart, "Part", "Horn", Vector3.new(1, 1, 1), Vector3.new(32, 2, -4))
seat.MaxSpeed = 40
weld(base, seat)
weld(base, back)
weld(base, horn)
kart.Parent = workspace

local truck = Instance.new("Model")
truck.Name = "Truck"
local bed = part(truck, "Part", "Bed", Vector3.new(6, 1, 12), Vector3.new(-30, 3, 0))
local wheel = part(truck, "VehicleSeat", "Seat", Vector3.new(2, 1, 2), Vector3.new(-30, 4, 0))
weld(bed, wheel)
truck.Parent = workspace
for i, at in { Vector3.new(4, -1, -4), Vector3.new(-4, -1, -4), Vector3.new(4, -1, 4), Vector3.new(-4, -1, 4) } do
    local w = part(truck, "Part", "Wheel" .. i, Vector3.new(1, 3, 3), bed.Position + at)
    w.Shape = Enum.PartType.Cylinder
    local a0, a1 = Instance.new("Attachment"), Instance.new("Attachment")
    a0.Position, a0.Parent, a1.Parent = at, bed, w
    local h = Instance.new("HingeConstraint")
    h.Name = "Axle"
    h.Attachment0, h.Attachment1 = a0, a1
    h.ActuatorType = Enum.ActuatorType.Motor
    h.MotorMaxTorque = 1e6
    h.Parent = w
end

local crate = Instance.new("Model")
crate.Name = "Crate"
weld(
    part(crate, "Part", "Box", Vector3.new(3, 3, 3), Vector3.new(12, 1.5, 12)),
    part(crate, "Part", "Lid", Vector3.new(2, 1, 2), Vector3.new(12, 3.5, 12))
)
crate.Parent = workspace
"#;

const STEERING: &str = r#"
local truck = workspace:WaitForChild("Truck")
local seat = truck:WaitForChild("Seat")
game:GetService("RunService").Heartbeat:Connect(function()
    for _, axle in truck:GetDescendants() do
        if axle:IsA("HingeConstraint") then
            axle.AngularVelocity = -10 * seat.ThrottleFloat
        end
    end
end)
"#;

fn code(tree: &mut InstanceTree, class: ClassKind, parent: InstanceId, source: &str) {
    let id = tree.create(class, "Code").unwrap();
    tree.set(id, Property::Source, PropertyValue::String(source.into())).unwrap();
    tree.set_parent(id, Some(parent)).unwrap();
}

struct Game {
    host: PlaySession,
    guests: Vec<PlaySession>,
    proxy: Proxy,
}

impl Game {
    fn new(names: &[&str]) -> Self {
        let mut tree = InstanceTree::new();
        let ws = tree.workspace();
        let floor = tree.create(ClassKind::Part, "Floor").unwrap();
        tree.set(floor, Property::Position, PropertyValue::Vec3(Vec3::new(0.0, -0.5, 0.0))).unwrap();
        tree.set(floor, Property::Size, PropertyValue::Vec3(Vec3::new(1000.0, 1.0, 1000.0))).unwrap();
        tree.set(floor, Property::Anchored, PropertyValue::Bool(true)).unwrap();
        tree.set_parent(floor, Some(ws)).unwrap();
        let sss = tree.service(ClassKind::ServerScriptService).unwrap();
        code(&mut tree, ClassKind::Script, sss, CARS);
        let scripts = tree.starter_scripts(ClassKind::StarterPlayerScripts).unwrap();
        code(&mut tree, ClassKind::LocalScript, scripts, STEERING);
        let host = PlaySession::host(Rc::new(RefCell::new(tree)), 0, None, false).unwrap();
        let port = host.host_address().unwrap().port();
        let weather = Weather {
            latency: Duration::from_millis(100),
            jitter: Duration::from_millis(10),
            ..Weather::CLEAR
        };
        let proxy = Proxy::start(format!("127.0.0.1:{port}").parse().unwrap(), weather, 7);
        let guests = names
            .iter()
            .map(|n| {
                let tree = Rc::new(RefCell::new(InstanceTree::new()));
                PlaySession::join(tree, &proxy.address(), n).unwrap()
            })
            .collect();
        let mut game = Self { host, guests, proxy };
        let count = names.len();
        game.until("everyone to join", |g| {
            g.guests.iter().all(|s| s.character().is_some()) && g.host.joined_players().len() == count
        });
        game.run(1.0);
        game
    }

    fn step(&mut self, input: CharacterInput) {
        let began = Instant::now();
        self.host.step(DT, CharacterInput::default());
        for (i, guest) in self.guests.iter_mut().enumerate() {
            guest.step(DT, if i == 0 { input } else { CharacterInput::default() });
        }
        std::thread::sleep(Duration::from_secs_f32(DT).saturating_sub(began.elapsed()));
    }

    fn drive(&mut self, seconds: f32, input: CharacterInput) {
        for _ in 0..(seconds / DT) as u32 {
            self.step(input);
        }
    }

    fn run(&mut self, seconds: f32) {
        self.drive(seconds, CharacterInput::default());
    }

    fn until(&mut self, what: &str, done: impl Fn(&Self) -> bool) {
        for _ in 0..900 {
            if done(self) {
                return;
            }
            self.step(CharacterInput::default());
        }
        panic!("gave up waiting for {what}");
    }

    fn tell(&self, script: &str) {
        self.host.runtime().run("test", script).unwrap();
    }

    fn sit(&mut self, name: &str, seat: &str) {
        self.tell(&format!("workspace.{seat}:Sit(workspace.{name}.Humanoid)"));
        let i = self.guests.iter().position(|g| player_name(g) == name).unwrap();
        self.until("them to sit", |g| {
            let c = g.guests[i].character().unwrap();
            g.guests[i].runtime().tree().borrow().get_ref(c.humanoid, Property::SeatPart).is_some()
        });
        self.run(0.5);
    }

    fn owner(&self, path: &str) -> String {
        self.tell(&format!(
            "local o = workspace.{path}:GetNetworkOwner() workspace:SetAttribute('Owner', o and o.Name or 'server')"
        ));
        let t = self.host.runtime().tree().borrow();
        match t.get_attribute(t.workspace(), "Owner").unwrap() {
            Some(PropertyValue::String(s)) => s,
            other => panic!("{other:?}"),
        }
    }
}

fn player_name(s: &PlaySession) -> String {
    s.runtime().tree().borrow().name(s.local_player().unwrap()).unwrap().to_owned()
}

fn find(s: &PlaySession, path: &str) -> InstanceId {
    let t = s.runtime().tree().borrow();
    path.split('.').fold(t.workspace(), |at, name| t.find_first_child(at, name).unwrap().expect(name))
}

fn at(s: &PlaySession, path: &str) -> Vec3 {
    s.runtime().tree().borrow().get_vec3(find(s, path), Property::Position).unwrap()
}

fn gap(s: &PlaySession, a: &str, b: &str) -> f32 {
    (at(s, a) - at(s, b)).length()
}

fn ahead() -> CharacterInput {
    CharacterInput { throttle: 1.0, ..Default::default() }
}

#[test]
fn a_driver_moves_their_kart_at_once_and_everyone_sees_it() {
    let mut g = Game::new(&["Bea", "Cal"]);
    g.sit("Bea", "Kart.Seat");
    g.sit("Cal", "Kart.Back");
    assert_eq!(g.owner("Kart.Base"), "Bea");
    let horn = gap(&g.guests[0], "Kart.Base", "Kart.Horn");
    let start = at(&g.guests[0], "Kart.Base");
    g.drive(0.1, ahead());
    assert!(
        (at(&g.guests[0], "Kart.Base") - start).length() > 0.1,
        "moves within the slow connection's delay"
    );
    let (mut last, mut worst) = (at(&g.guests[0], "Kart.Base"), 0.0f32);
    let mut steps = Vec::new();
    for _ in 0..120 {
        g.step(ahead());
        let s = &g.guests[0];
        let now = at(s, "Kart.Base");
        steps.push((now - last).length());
        last = now;
        for (rider, seat) in [("Bea", "Kart.Seat"), ("Cal", "Kart.Back")] {
            let up = at(s, &format!("{rider}.HumanoidRootPart")) - at(s, seat);
            worst = worst.max((up.x * up.x + up.z * up.z).sqrt());
        }
        assert!((gap(s, "Kart.Base", "Kart.Horn") - horn).abs() < 0.01, "the horn stays on");
    }
    assert!(worst < 0.05, "riders stay on their seats: {worst}");
    let jumps = steps.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max);
    assert!(jumps < 0.1, "it goes evenly: {jumps}");
    assert!((last - start).length() > 30.0, "{start:?} {last:?}");
    g.run(3.0);
    let (guest, host, other) =
        (at(&g.guests[0], "Kart.Base"), at(&g.host, "Kart.Base"), at(&g.guests[1], "Kart.Base"));
    assert!((guest - host).length() < 1.0 && (guest - other).length() < 2.0, "{guest:?} {host:?} {other:?}");
    assert!((gap(&g.host, "Kart.Base", "Kart.Horn") - horn).abs() < 0.01);
    assert_eq!(g.owner("Kart.Base"), "Bea");
}

#[test]
fn a_truck_on_hinged_wheels_is_driven_whole() {
    let mut g = Game::new(&["Bea"]);
    g.sit("Bea", "Truck.Seat");
    for part in ["Truck.Bed", "Truck.Wheel1", "Truck.Wheel4"] {
        assert_eq!(g.owner(part), "Bea", "{part}");
    }
    let start = at(&g.guests[0], "Truck.Bed");
    let reach = gap(&g.guests[0], "Truck.Bed", "Truck.Wheel1");
    g.drive(0.15, ahead());
    let soon = (at(&g.guests[0], "Truck.Bed") - start).length();
    assert!(soon > 0.02, "{soon}");
    for _ in 0..120 {
        g.step(ahead());
        for s in [&g.guests[0], &g.host] {
            let now = gap(s, "Truck.Bed", "Truck.Wheel1");
            assert!((now - reach).abs() < 0.7, "the wheel stays on: {reach} {now}");
        }
    }
    g.run(2.0);
    let (guest, host) = (at(&g.guests[0], "Truck.Bed"), at(&g.host, "Truck.Bed"));
    assert!((guest - start).length() > 8.0, "{start:?} {guest:?}");
    assert!((guest - host).length() < 1.0, "{guest:?} {host:?}");
}

#[test]
fn pushes_from_the_server_reach_a_driven_kart_and_teleports_take_it() {
    let mut g = Game::new(&["Bea"]);
    g.sit("Bea", "Kart.Seat");
    let start = at(&g.guests[0], "Kart.Base");
    g.tell("workspace.Kart.Base.AssemblyLinearVelocity += Vector3.new(0, 60, 0)");
    g.run(0.5);
    assert!(at(&g.guests[0], "Kart.Base").y > start.y + 5.0);
    assert_eq!(g.owner("Kart.Base"), "Bea");
    g.run(2.0);
    g.tell("workspace.Kart:PivotTo(CFrame.new(200, 3, 50))");
    g.run(2.5);
    for s in [&g.guests[0], &g.host] {
        assert!(
            (at(s, "Kart.Base") - Vec3::new(200.0, 1.0, 50.0)).length() < 4.0,
            "{:?}",
            at(s, "Kart.Base")
        );
    }
    assert_eq!(g.owner("Kart.Base"), "Bea");
}

#[test]
fn a_kart_stops_being_driven_when_its_driver_gets_up() {
    let mut g = Game::new(&["Bea"]);
    g.sit("Bea", "Kart.Seat");
    g.drive(1.0, ahead());
    g.tell(
        "workspace.Bea.Humanoid.Sit = false task.defer(function() workspace.Bea:PivotTo(CFrame.new(0, 4, 90)) end)",
    );
    g.drive(0.5, ahead());
    g.run(3.0);
    let was = at(&g.guests[0], "Kart.Base");
    g.run(0.5);
    assert!((at(&g.guests[0], "Kart.Base") - was).length() < 0.5, "it rolls to a stop");
    let bea = at(&g.guests[0], "Bea.HumanoidRootPart");
    assert!((bea - Vec3::new(0.0, 3.0, 90.0)).length() < 5.0, "{bea:?}");
}

#[test]
fn someone_who_stood_on_a_kart_before_driving_it_gets_up_beside_it() {
    let mut g = Game::new(&["Bea"]);
    g.tell("workspace.Bea:PivotTo(CFrame.new(28.5, 5, -3.5))");
    g.run(1.0);
    g.sit("Bea", "Kart.Seat");
    g.drive(2.0, ahead());
    g.run(3.0);
    g.tell("workspace.Bea.Humanoid.Sit = false");
    for _ in 0..90 {
        g.step(CharacterInput::default());
        for s in [&g.guests[0], &g.host] {
            let (bea, kart) = (at(s, "Bea.HumanoidRootPart"), at(s, "Kart.Base"));
            assert!((kart - Vec3::new(30.0, 1.0, 0.0)).length() > 30.0, "{kart:?}");
            assert!((bea - kart).length() < 10.0, "{bea:?} {kart:?}");
        }
    }
}

#[test]
fn a_welded_crate_is_the_nearest_players_to_move() {
    let mut g = Game::new(&["Bea"]);
    g.tell("workspace.Bea:PivotTo(CFrame.new(12, 3, 18))");
    g.run(1.5);
    assert_eq!(g.owner("Crate.Lid"), "Bea");
    let walk = CharacterInput { move_dir: Vec3::new(0.0, 0.0, -1.0), ..Default::default() };
    g.drive(1.5, walk);
    g.run(1.0);
    let (guest, host) = (at(&g.guests[0], "Crate.Box"), at(&g.host, "Crate.Box"));
    assert!(guest.z < 10.0, "{guest:?}");
    assert!((guest - host).length() < 0.5, "{guest:?} {host:?}");
    let lid = gap(&g.host, "Crate.Box", "Crate.Lid");
    assert!((lid - 2.0).abs() < 0.05, "{lid}");
}

#[test]
fn a_kart_said_to_be_far_away_is_put_back() {
    let mut g = Game::new(&["Bea"]);
    g.sit("Bea", "Kart.Seat");
    g.guests[0].runtime().run("cheat", "workspace.Kart:PivotTo(CFrame.new(400, 3, 400))").unwrap();
    g.run(1.5);
    for s in [&g.guests[0], &g.host] {
        assert!((at(s, "Kart.Base") - Vec3::new(30.0, 1.0, 0.0)).length() < 5.0, "{:?}", at(s, "Kart.Base"));
    }
}

#[test]
fn a_driven_kart_survives_a_lossy_connection() {
    let mut g = Game::new(&["Bea"]);
    g.sit("Bea", "Kart.Seat");
    g.proxy.set_weather(Weather::STORMY);
    for i in 0..8 {
        let steer = if i % 2 == 0 { 0.5 } else { -0.5 };
        g.drive(0.5, CharacterInput { throttle: 1.0, steer, ..Default::default() });
    }
    g.proxy.set_weather(Weather::CLEAR);
    g.run(3.0);
    let (guest, host) = (at(&g.guests[0], "Kart.Base"), at(&g.host, "Kart.Base"));
    assert!((guest - Vec3::new(30.0, 1.0, 0.0)).length() > 40.0, "{guest:?}");
    assert!((guest - host).length() < 1.0, "{guest:?} {host:?}");
    assert_eq!(g.owner("Kart.Base"), "Bea");
}
