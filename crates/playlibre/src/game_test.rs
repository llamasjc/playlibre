//! `playlibre test`: plays a game with no window, alone or joined to a host
//! over a pretend network, checks it keeps working and shows where the
//! frame time goes.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};

use playlibre_engine::weather::{Proxy, Weather};
use playlibre_engine::{CharacterInput, FrameTimes, LogLevel, PlaySession};
use playlibre_instance::{ClassKind, InstanceId, InstanceTree, Property, PropertyValue, Vec3, place};

use crate::server::Flags;

const DT: f32 = 1.0 / 60.0;

pub fn run(args: &[String]) -> Result<(), String> {
    let flags = Flags::parse(args, &["--net", "--seconds", "--players", "--seed"])?;
    let game =
        flags.rest.first().ok_or("usage: playlibre test <game> [--join] [--net <weather>] [--seconds n]")?;
    let net = flags.get("--net").map(Weather::parse).transpose()?;
    let join = flags.has("--join") || net.is_some();
    let seconds: f32 = match flags.get("--seconds") {
        Some(s) => s.parse().map_err(|_| format!("--seconds needs a number, not {s}"))?,
        None => 60.0,
    };
    let began = Instant::now();
    let mut tree = load(game)?;
    let loaded = began.elapsed();
    let check = Check::for_game(&tree);
    check.prepare(&mut tree);
    if let Some(players) = flags.get("--players") {
        let players = players.parse().map_err(|_| format!("--players needs a number, not {players}"))?;
        let seed = match flags.get("--seed") {
            Some(s) => s.parse().map_err(|_| format!("--seed needs a number, not {s}"))?,
            None => 1,
        };
        println!("{game}: {players} pretend players for {seconds:.0} s, seed {seed}");
        let options = crate::crowd_test::Options {
            players,
            seconds,
            weather: net,
            trouble: !flags.has("--steady"),
            seed,
        };
        let failed = crate::crowd_test::run(tree, &options)?;
        println!("{}", if failed { "failed" } else { "passed" });
        return if failed { Err("the test failed".into()) } else { Ok(()) };
    }
    let weather = net.unwrap_or(Weather::CLEAR);
    let mut how = format!("{game}: {}", if join { "joined" } else { "solo" });
    if net.is_some() {
        how.push_str(&format!(
            " over {:.0} ms ±{:.0}, {:.0}% loss",
            weather.latency.as_secs_f64() * 1e3,
            weather.jitter.as_secs_f64() * 1e3,
            weather.loss * 100.0
        ));
    }
    if let Some(name) = check.name() {
        how.push_str(&format!(" ({name})"));
    }
    println!("{how}");
    println!("loaded in {:.1} s, {} instances", loaded.as_secs_f64(), tree.len());
    let mut run = Run::start(tree, join, weather)?;
    run.play(seconds, check);
    let failed = run.report();
    run.stop();
    if failed { Err("the test failed".into()) } else { Ok(()) }
}

fn load(game: &str) -> Result<InstanceTree, String> {
    if let Some(name) = game.strip_prefix("starter:") {
        let starter =
            crate::starter_games::starter(name).ok_or(format!("there is no starter game {name}"))?;
        return Ok((starter.build)());
    }
    let path = Path::new(game);
    if path.extension().is_some_and(|e| e == "lrx") {
        let text = std::fs::read_to_string(path).map_err(|e| format!("could not read {game}: {e}"))?;
        return place::load(&text).map(|(tree, _)| tree).map_err(|e| format!("{game}: {e}"));
    }
    if !playlibre_rbx::is_place_file(path) {
        return Err(format!("{game} isn't a place file"));
    }
    playlibre_rbx::open(path).map(|(tree, _)| tree).map_err(|e| format!("{game}: {e}"))
}

/// What one side of the game did.
#[derive(Default)]
struct Side {
    times: FrameTimes,
    frames: Vec<f64>,
    errors: BTreeMap<String, u32>,
    scripts: Vec<(String, f64, u64)>,
}

impl Side {
    fn take(&mut self, session: &mut PlaySession, took: f64, log: &mut Vec<String>) {
        self.times.add(&session.take_frame_times());
        self.frames.push(took);
        for line in session.take_log() {
            if line.level == LogLevel::Error {
                *self.errors.entry(line.text.lines().next().unwrap_or_default().to_owned()).or_default() += 1;
            }
            log.push(line.text);
        }
    }
}

struct Run {
    host: PlaySession,
    guest: Option<PlaySession>,
    proxy: Option<Proxy>,
    host_side: Side,
    guest_side: Side,
    joined_in: Option<f64>,
    dropped: bool,
    played: f64,
    check: Vec<String>,
    problems: Vec<String>,
}

impl Run {
    fn start(tree: InstanceTree, join: bool, weather: Weather) -> Result<Self, String> {
        let tree = Rc::new(RefCell::new(tree));
        let (host, guest, proxy) = if join {
            let host = PlaySession::host(tree, 0, None, false)?;
            let port = host.host_address().ok_or("the host has no address")?.port();
            let proxy = Proxy::start(([127, 0, 0, 1], port).into(), weather, 1);
            let guest =
                PlaySession::join(Rc::new(RefCell::new(InstanceTree::new())), &proxy.address(), "Tester")?;
            (host, Some(guest), Some(proxy))
        } else {
            (PlaySession::start(tree, true)?, None, None)
        };
        Ok(Self {
            host,
            guest,
            proxy,
            host_side: Side::default(),
            guest_side: Side::default(),
            joined_in: None,
            dropped: false,
            played: 0.0,
            check: Vec::new(),
            problems: Vec::new(),
        })
    }

    /// The session the player is in.
    fn player(&mut self) -> &mut PlaySession {
        self.guest.as_mut().unwrap_or(&mut self.host)
    }

    fn play(&mut self, seconds: f32, mut check: Check) {
        let began = Instant::now();
        let steps = (seconds / DT).ceil() as u32;
        let mut log = Vec::new();
        for i in 0..steps {
            let due = began + Duration::from_secs_f32(i as f32 * DT);
            if let Some(wait) = due.checked_duration_since(Instant::now()) {
                std::thread::sleep(wait);
            }
            let angle = i as f32 * DT * 0.5;
            let input =
                CharacterInput { move_dir: Vec3::new(angle.cos(), 0.0, angle.sin()), ..Default::default() };
            let t = Instant::now();
            let host_input = if self.guest.is_some() { CharacterInput::default() } else { input };
            self.host.step(DT, host_input);
            let took = t.elapsed().as_secs_f64();
            self.host_side.take(&mut self.host, took, &mut log);
            if let Some(guest) = self.guest.as_mut() {
                let t = Instant::now();
                guest.step(DT, input);
                let took = t.elapsed().as_secs_f64();
                let mut guest_log = Vec::new();
                self.guest_side.take(guest, took, &mut guest_log);
                if self.joined_in.is_none() && guest.joining().is_none() {
                    self.joined_in = Some(began.elapsed().as_secs_f64());
                }
                if guest.disconnected() {
                    self.dropped = true;
                    self.problems.push(format!("disconnected after {:.1} s", began.elapsed().as_secs_f64()));
                    break;
                }
                log.extend(guest_log);
            }
            let now = began.elapsed().as_secs_f32();
            check.step(self, now, &log);
            log.clear();
        }
        self.played = began.elapsed().as_secs_f64();
        self.check = check.finish(&mut self.problems);
        self.host_side.scripts = self.host.runtime().script_times();
        if let Some(guest) = &self.guest {
            self.guest_side.scripts = guest.runtime().script_times();
        }
    }

    /// Prints what happened. Returns whether the test failed.
    fn report(&self) -> bool {
        if let Some(at) = self.joined_in {
            println!("joined in {at:.1} s");
        } else if self.guest.is_some() {
            println!("never finished joining");
        }
        for line in &self.check {
            println!("{line}");
        }
        let frames = self.host_side.frames.len().max(1) as f64;
        println!("played {:.0} s, {:.0} frames a second", self.played, frames / self.played.max(0.001));
        let joined = self.guest.is_some();
        side_report(if joined { "host" } else { "game" }, &self.host_side);
        if joined {
            side_report("player", &self.guest_side);
            let t = &self.guest_side.times;
            let secs = self.played.max(0.001);
            let (up, down) = self.proxy.as_ref().map_or((0, 0), Proxy::bytes);
            println!(
                "  network: {:.0} KB/s down, {:.0} KB/s up, {} messages behind at worst",
                down as f64 / 1024.0 / secs,
                up as f64 / 1024.0 / secs,
                t.most_waiting
            );
        }
        let mut failed = !self.problems.is_empty();
        for problem in &self.problems {
            println!("FAIL: {problem}");
        }
        if self.guest.is_some() && self.joined_in.is_none() {
            failed = true;
        }
        println!("{}", if failed { "failed" } else { "passed" });
        failed
    }

    fn stop(mut self) {
        if let Some(mut guest) = self.guest.take() {
            guest.stop();
        }
        self.host.stop();
    }
}

fn side_report(name: &str, side: &Side) {
    let t = &side.times;
    let n = f64::from(t.frames.max(1));
    let ms = |s: f64| s * 1e3 / n;
    let mut sorted = side.frames.clone();
    sorted.sort_by(f64::total_cmp);
    let pick = |q: f64| sorted.get(((sorted.len() as f64 - 1.0) * q) as usize).copied().unwrap_or(0.0) * 1e3;
    let average = sorted.iter().sum::<f64>() / sorted.len().max(1) as f64 * 1e3;
    let slow = sorted.iter().filter(|s| **s > 1.0 / 30.0).count();
    println!(
        "{name}: step {average:.1} ms average, {:.1} ms at 95%, {:.0} ms worst, {slow} steps over 33 ms",
        pick(0.95),
        pick(1.0)
    );
    let mut parts = vec![
        ("scripts", ms(t.scripts)),
        ("change events", ms(t.change_events)),
        ("physics", ms(t.physics)),
        ("other", ms(t.other)),
    ];
    if t.receive + t.apply > 0.0 {
        parts.push(("from the host", ms(t.receive)));
        parts.push(("into the world", ms(t.apply)));
    }
    parts.sort_by(|a, b| b.1.total_cmp(&a.1));
    let line: Vec<String> = parts.iter().map(|(k, v)| format!("{k} {v:.1}")).collect();
    println!("  {}", line.join(", "));
    let top: Vec<String> = side
        .scripts
        .iter()
        .take(5)
        .map(|(script, secs, _)| format!("{script} {:.1}", secs * 1e3 / n))
        .collect();
    if !top.is_empty() {
        println!("  slowest scripts (ms a step): {}", top.join(", "));
    }
    if !side.errors.is_empty() {
        let total: u32 = side.errors.values().sum();
        println!("  {total} script errors:");
        let mut errors: Vec<_> = side.errors.iter().collect();
        errors.sort_by(|a, b| b.1.cmp(a.1));
        for (text, count) in errors.iter().take(8) {
            println!("    {count} x {text}");
        }
    }
}

/// What a game must do to pass, beyond not crashing or dropping out.
enum Check {
    None,
    /// Factory Game: buildings placed through the game's own remote show
    /// up for the player.
    Factory {
        placed: Vec<f64>,
        failed: Vec<String>,
    },
    /// Bullet Hell: the title menu's buttons put the player in a game.
    Bullets {
        step: u32,
        last: f32,
        playing_at: Option<f32>,
    },
}

const PLACE_CHECK: &str = r#"
local rs = game:GetService("ReplicatedStorage")
local player = game:GetService("Players").LocalPlayer
local place = rs:WaitForChild("PlaceMachine")
local grid = require(rs:WaitForChild("WorldGenGridMath"))
local failed = rs:FindFirstChild("PlaceFailed")
local waiting = nil
local placed = 0
if failed then
	failed.OnClientEvent:Connect(function(gx, gz, why)
		if waiting and waiting.gx == gx and waiting.gz == gz then
			print("test: place failed " .. tostring(why))
			waiting = nil
		end
	end)
end
workspace.DescendantAdded:Connect(function(d)
	if waiting and d:IsA("Model") and d.Parent and (d.Parent.Name == "Ghosts" or d.Parent.Name == "Machines") then
		print(string.format("test: placed %.0f", (os.clock() - waiting.at) * 1000))
		placed += 1
		waiting = nil
	end
end)
local character = player.Character or player.CharacterAdded:Wait()
local root = character:WaitForChild("HumanoidRootPart")
while player:GetAttribute("JoinPending") ~= nil do
	task.wait(0.5)
end
task.wait(3)
for try = 0, 31 do
	if placed >= 6 then
		break
	end
	local angle = try * math.pi / 4
	local far = 40 + math.floor(try / 8) * 30
	local gx, gz = grid.WorldToGrid(root.Position + Vector3.new(math.cos(angle), 0, math.sin(angle)) * far)
	waiting = { gx = gx, gz = gz, at = os.clock() }
	place:FireServer("StoneFurnace", gx, gz, 0, nil, nil, true)
	local sent = os.clock()
	while waiting and os.clock() - sent < 10 do
		task.wait()
	end
	if waiting then
		print("test: place timed out")
		waiting = nil
	end
	task.wait(0.5)
end
"#;

impl Check {
    fn for_game(tree: &InstanceTree) -> Self {
        let has = |service, name| {
            tree.service(service).is_some_and(|s| tree.find_first_child(s, name).ok().flatten().is_some())
        };
        if has(ClassKind::ServerScriptService, "UnifiedPlacementServer")
            && has(ClassKind::ReplicatedStorage, "WorldGenGridMath")
        {
            Self::Factory { placed: Vec::new(), failed: Vec::new() }
        } else if has(ClassKind::ReplicatedStorage, "BulletHell") {
            Self::Bullets { step: 0, last: 0.0, playing_at: None }
        } else {
            Self::None
        }
    }

    fn name(&self) -> Option<&'static str> {
        match self {
            Self::None => None,
            Self::Factory { .. } => Some("placing buildings"),
            Self::Bullets { .. } => Some("starting a game"),
        }
    }

    fn prepare(&self, tree: &mut InstanceTree) {
        if let Self::Factory { .. } = self
            && let Some(scripts) = tree.starter_scripts(ClassKind::StarterPlayerScripts)
            && let Ok(script) = tree.create(ClassKind::LocalScript, "TestPlacing")
        {
            let _ = tree.set(script, Property::Source, PropertyValue::String(PLACE_CHECK.into()));
            let _ = tree.set_parent(script, Some(scripts));
        }
    }

    fn step(&mut self, run: &mut Run, now: f32, log: &[String]) {
        match self {
            Self::None => {}
            Self::Factory { placed, failed } => {
                for line in log {
                    if let Some(ms) = line.strip_prefix("test: placed ") {
                        placed.push(ms.trim().parse().unwrap_or(0.0));
                    } else if let Some(why) = line.strip_prefix("test: place ") {
                        failed.push(why.to_owned());
                    }
                }
            }
            Self::Bullets { step, last, playing_at } => {
                if playing_at.is_some() {
                    return;
                }
                let session = run.player();
                if in_game(session) {
                    *playing_at = Some(now);
                    return;
                }
                if now - *last < 1.0 {
                    return;
                }
                let label = if *step == 0 { "Play together" } else { "Start" };
                if let Some(button) = button(session, label) {
                    session.click_button(button);
                    *last = now;
                    *step = (*step + 1).min(1);
                }
            }
        }
    }

    fn finish(self, problems: &mut Vec<String>) -> Vec<String> {
        match self {
            Self::None => Vec::new(),
            Self::Factory { placed, failed } => {
                let mut lines = Vec::new();
                if placed.is_empty() {
                    problems.push("no building was placed".into());
                } else {
                    let worst = placed.iter().copied().fold(0.0, f64::max);
                    let average = placed.iter().sum::<f64>() / placed.len() as f64;
                    lines.push(format!(
                        "placing: {} placed, {average:.0} ms average, {worst:.0} ms slowest",
                        placed.len()
                    ));
                }
                let mut reasons: BTreeMap<String, u32> = BTreeMap::new();
                for why in failed {
                    *reasons.entry(why).or_default() += 1;
                }
                for (why, count) in reasons {
                    lines.push(format!("placing: {count} x {why}"));
                }
                lines
            }
            Self::Bullets { playing_at, .. } => match playing_at {
                Some(at) => vec![format!("in a game after {at:.1} s")],
                None => {
                    problems.push("never got into a game".into());
                    Vec::new()
                }
            },
        }
    }
}

fn in_game(session: &PlaySession) -> bool {
    let Some(player) = session.local_player() else { return false };
    let tree = session.runtime().tree().borrow();
    matches!(tree.get_attribute(player, "InGame"), Ok(Some(PropertyValue::Bool(true))))
}

fn button(session: &PlaySession, text: &str) -> Option<InstanceId> {
    let gui = session.player_gui()?;
    let tree = session.runtime().tree().borrow();
    tree.descendants(gui).ok()?.into_iter().find(|id| {
        tree.class(*id).is_ok_and(|c| matches!(c, ClassKind::TextButton))
            && tree.get_string(*id, Property::Text).as_deref() == Some(text)
    })
}
