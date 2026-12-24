//! `playlibre test --players n`: a crowd of pretend players joins a hosted
//! game, each over a network of their own, and plays at random (walking,
//! jumping, pressing buttons, using tools, dying, chatting) while their
//! connections lag, change, drop and come back, and players leave and join.
//! Everyone stands still now and then to compare worlds with the host.
//!
//! Finds crashes, script errors, worlds out of step with the host's,
//! players who can't move, players left behind after they went, and
//! memory that keeps growing.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::Rc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use playlibre_engine::weather::{Proxy, Weather};
use playlibre_engine::{CharacterInput, LogLevel, PlaySession, SharedInstance, SharedValue};
use playlibre_instance::{ClassKind, InstanceId, InstanceTree, KeyCode, Property, PropertyValue, Vec3};
use playlibre_script::UserInput;

const DT: f32 = 1.0 / 60.0;
/// How often everyone stands still to compare worlds.
const COMPARE_EVERY: Duration = Duration::from_secs(20);
/// How long they stand before the first look, and between looks.
const STAND: Duration = Duration::from_millis(2500);
/// Between them the host's own world is looked at this often: what changes
/// now and then isn't compared, as word of it may be on its way.
const GLANCE: Duration = Duration::from_millis(400);
/// Longer than this without the player's character on the host counts as stuck.
const STUCK_AFTER: Duration = Duration::from_secs(12);

/// How far (seconds) a player's reading of the host's clock may be off: on
/// the worst network here a trip takes 150 ms more or less than the next.
const CLOCK_OFF: f64 = 0.08;

pub struct Options {
    pub players: usize,
    pub seconds: f32,
    pub weather: Option<Weather>,
    /// Connections drop, players leave and come back.
    pub trouble: bool,
    pub seed: u64,
}

type World = HashMap<u64, SharedInstance>;

enum Tell {
    /// Stand still, and send what you see when told to look.
    Stand(bool),
    Look,
    Stop,
}

struct Look {
    who: usize,
    /// The name it joined under.
    name: String,
    /// The world, when it has been in the game long enough to know it.
    world: Option<World>,
    me: Option<Vec3>,
    memory: Memory,
    /// How far `workspace:GetServerTimeNow()` there is ahead of the host's
    /// clock, in seconds.
    clock: Option<f64>,
}

#[derive(Debug, Clone, Copy, Default)]
struct Memory {
    instances: usize,
    records: usize,
    scripts: usize,
}

fn memory_of(session: &PlaySession) -> Memory {
    Memory {
        instances: session.runtime().tree().borrow().len(),
        records: session.bookkeeping_len(),
        scripts: session.runtime().used_memory(),
    }
}

/// What went wrong, and how often.
#[derive(Default)]
struct Found {
    problems: BTreeMap<String, u32>,
    errors: BTreeMap<String, u32>,
    /// The furthest a player's `GetServerTimeNow()` was from the host's clock.
    worst_clock: f64,
    /// What players' own scripts show them otherwise than the host has it.
    scripted: BTreeSet<String>,
    /// The game gives players no character of its own accord (a board game).
    no_characters: bool,
}

impl Found {
    fn problem(&mut self, what: String) {
        self.problem_with(what, "");
    }

    /// Notes `what` went wrong; the first few times, says so with `detail`.
    fn problem_with(&mut self, what: String, detail: &str) {
        let count = self.problems.entry(what.clone()).or_default();
        *count += 1;
        if *count <= 4 {
            println!("  ! {what} {detail}");
        }
    }

    fn take_log(&mut self, side: &str, session: &mut PlaySession) {
        for line in session.take_log() {
            if line.level == LogLevel::Error {
                let text = line.text.lines().next().unwrap_or_default();
                let count = self.errors.entry(format!("{side}: {text}")).or_default();
                *count += 1;
                if *count == 1 {
                    println!("  script error on the {side}: {}", line.text);
                }
            } else if line.level == LogLevel::Warn && line.text.contains("too much") {
                self.problem(line.text);
            }
        }
    }
}

type Shared = Arc<Mutex<Found>>;

struct Dice(u64);

impl Dice {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() >> 8) as usize % n.max(1)
    }

    /// True about once in `n`.
    fn one_in(&mut self, n: usize) -> bool {
        self.below(n) == 0
    }
}

fn why(e: Box<dyn std::any::Any + Send>) -> String {
    e.downcast_ref::<&str>()
        .map(|s| (*s).to_owned())
        .or_else(|| e.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "no reason given".to_owned())
}

/// One pretend player.
struct Bot {
    who: usize,
    name: String,
    session: PlaySession,
    proxy: Proxy,
    weather: Weather,
    trouble: bool,
    dice: Dice,
    found: Shared,
    /// Coming back after a drop, beside the old session, as the app does.
    rejoining: Option<PlaySession>,
    heal_at: Option<Instant>,
    next_trouble: Instant,
    arrived: Option<Instant>,
    joining_since: Instant,
    input: CharacterInput,
    turn_at: Instant,
    /// Where it was when it last got anywhere.
    been: Option<(Vec3, Instant)>,
    held: Option<UserInput>,
    slowest: f64,
    joins: u32,
}

impl Bot {
    fn new(
        who: usize,
        host: std::net::SocketAddr,
        weather: Weather,
        options: &Options,
        found: Shared,
    ) -> Result<Self, String> {
        let mut dice = Dice((options.seed ^ (who as u64 + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15)) | 1);
        let proxy = Proxy::start(host, weather, dice.next());
        let name = format!("Bot{who}");
        let session = join(&proxy, &name)?;
        let now = Instant::now();
        let wait = Duration::from_millis(15_000 + dice.below(30_000) as u64);
        Ok(Self {
            who,
            name,
            session,
            proxy,
            weather,
            trouble: options.trouble,
            dice,
            found,
            rejoining: None,
            heal_at: None,
            next_trouble: now + wait,
            arrived: None,
            joining_since: now,
            input: CharacterInput::default(),
            turn_at: now,
            been: None,
            held: None,
            slowest: 0.0,
            joins: 1,
        })
    }

    fn problem(&self, what: String) {
        self.found.lock().unwrap().problem(what);
    }

    fn step(&mut self, standing: bool) {
        let now = Instant::now();
        if self.arrived.is_none()
            && self.session.arrived()
            && (self.session.character().is_some() || self.found.lock().unwrap().no_characters)
        {
            self.arrived = Some(now);
        }
        if self.arrived.is_none()
            && self.rejoining.is_none()
            && self.heal_at.is_none()
            && now.duration_since(self.joining_since) > Duration::from_secs(60)
        {
            let where_to = match self.session.joining() {
                Some(p) => format!("{:.0}% of the world in", p * 100.0),
                None => "the world in, but no character".to_owned(),
            };
            self.problem(format!("a player didn't get into the game in 60 s ({where_to})"));
            self.start_over();
            return;
        }
        if standing {
            self.input = CharacterInput::default();
            self.been = None;
        } else if self.arrived.is_some() {
            self.play(now);
        }
        let began = Instant::now();
        self.session.step(DT, self.input);
        self.slowest = self.slowest.max(began.elapsed().as_secs_f64());
        self.found.lock().unwrap().take_log("player", &mut self.session);
        self.session.take_emits();
        self.connection(now, standing);
    }

    fn play(&mut self, now: Instant) {
        if now >= self.turn_at {
            let angle = self.dice.below(360) as f32;
            let (s, c) = angle.to_radians().sin_cos();
            self.input = CharacterInput {
                move_dir: if self.dice.one_in(6) { Vec3::ZERO } else { Vec3::new(c, 0.0, s) },
                throttle: [1.0, 1.0, 1.0, -1.0, 0.0][self.dice.below(5)],
                steer: [0.0, 0.0, 1.0, -1.0][self.dice.below(4)],
                face: self.dice.one_in(3).then_some(angle),
                ..Default::default()
            };
            self.turn_at = now + Duration::from_millis(600 + self.dice.below(3000) as u64);
        }
        self.input.jump = self.dice.one_in(40);
        if let Some(input) = self.held.take_if(|_| self.dice.one_in(8)) {
            self.session.input_ended(input, false);
        }
        if self.held.is_none() && self.dice.one_in(30) {
            const KEYS: [KeyCode; 8] = [
                KeyCode::E,
                KeyCode::F,
                KeyCode::Q,
                KeyCode::R,
                KeyCode::B,
                KeyCode::M,
                KeyCode::LeftShift,
                KeyCode::Space,
            ];
            let input = if self.dice.one_in(2) {
                UserInput::MouseButton1
            } else {
                UserInput::Key(KEYS[self.dice.below(KEYS.len())])
            };
            self.session.input_began(input, false);
            self.held = Some(input);
        }
        if self.dice.one_in(120) {
            self.session.toggle_tool(self.dice.below(4));
        }
        if self.dice.one_in(90)
            && let Some(button) = self.any_button()
        {
            self.session.click_button(button);
        }
        if self.dice.one_in(90)
            && let Some(prompt) = self.session.active_prompt()
        {
            self.session.trigger_prompt(prompt.prompt);
        }
        if self.dice.one_in(200)
            && let Some(part) = self.any_part()
        {
            self.session.click_part(part);
        }
        if self.dice.one_in(900) {
            self.session.say("hello there");
        }
        if self.dice.one_in(3000) {
            self.session.reset_character();
            self.been = None;
        }
        self.check_moving(now);
    }

    fn any_button(&mut self) -> Option<InstanceId> {
        let gui = self.session.player_gui()?;
        let tree = self.session.runtime().tree().borrow();
        let mut buttons = tree.descendants_of_class(gui, ClassKind::TextButton);
        buttons.extend(tree.descendants_of_class(gui, ClassKind::ImageButton));
        buttons.retain(|b| {
            let mut at = Some(*b);
            while let Some(id) = at.filter(|id| *id != gui) {
                if tree.get_bool(id, Property::Visible) == Some(false)
                    || tree.get_bool(id, Property::Enabled) == Some(false)
                {
                    return false;
                }
                at = tree.parent(id).ok().flatten();
            }
            true
        });
        (!buttons.is_empty()).then(|| buttons[self.dice.below(buttons.len())])
    }

    fn any_part(&mut self) -> Option<InstanceId> {
        let tree = self.session.runtime().tree().borrow();
        let clicks = tree.descendants_of_class(tree.workspace(), ClassKind::ClickDetector);
        if clicks.is_empty() {
            return None;
        }
        tree.parent(clicks[self.dice.below(clicks.len())]).ok().flatten()
    }

    /// A living character that is told to walk about but stays where it
    /// is, with nothing holding it, is stuck.
    fn check_moving(&mut self, now: Instant) {
        let state = self.session.character().and_then(|c| {
            let tree = self.session.runtime().tree().borrow();
            let free = tree.get_number(c.humanoid, Property::Health).unwrap_or(0.0) > 0.0
                && tree.get_number(c.humanoid, Property::WalkSpeed).unwrap_or(0.0) > 1.0
                && tree.get_bool(c.humanoid, Property::Sit) != Some(true)
                && tree.get_bool(c.root, Property::Anchored) != Some(true);
            free.then(|| tree.get_vec3(c.root, Property::Position)).flatten()
        });
        let Some(at) = state else {
            self.been = None;
            return;
        };
        match self.been {
            Some((from, since)) if (at - from).length() < 2.0 => {
                if now.duration_since(since) > STUCK_AFTER {
                    let place = format!("{:.0}, {:.0}, {:.0}", at.x, at.y, at.z);
                    println!("  {} is stuck at {place}", self.name);
                    self.problem("a player couldn't move for 12 s".to_owned());
                    self.been = Some((at, now));
                }
            }
            _ => self.been = Some((at, now)),
        }
    }

    /// Drops, spikes and comebacks.
    fn connection(&mut self, now: Instant, standing: bool) {
        if self.heal_at.is_some_and(|at| now >= at) {
            self.heal_at = None;
            self.proxy.heal();
        }
        if let Some(fresh) = self.rejoining.as_mut() {
            fresh.step(DT, CharacterInput::default());
            self.found.lock().unwrap().take_log("player", fresh);
            if fresh.arrived() {
                self.session.stop();
                self.session = self.rejoining.take().expect("just stepped");
                self.arrived = None;
                self.joining_since = now;
                self.been = None;
                self.held = None;
            } else if fresh.disconnected() {
                self.rejoining = None;
            }
        } else if self.session.disconnected() && self.heal_at.is_none() {
            if self.session.can_reconnect() {
                self.arrived = None;
                self.rejoining = self.session.rejoin().ok();
                self.joins += 1;
            } else {
                self.problem("a player was sent away for good".to_owned());
                self.start_over();
            }
        }
        if !self.trouble || standing || self.arrived.is_none() || now < self.next_trouble {
            return;
        }
        self.next_trouble = now + Duration::from_millis(10_000 + self.dice.below(35_000) as u64);
        match self.dice.below(10) {
            0..=3 => self.proxy.hold(Duration::from_millis(300 + self.dice.below(6000) as u64)),
            4 | 5 => {
                let weather = [Weather::CLEAR, Weather::STORMY, Weather::AWFUL, self.weather];
                self.proxy.set_weather(weather[self.dice.below(4)]);
            }
            6 => {
                self.proxy.cut();
                self.heal_at = Some(now + Duration::from_millis(200 + self.dice.below(4000) as u64));
            }
            7 => {
                self.proxy.vanish();
                self.heal_at = Some(now + Duration::from_secs(12));
            }
            _ => self.start_over(),
        }
    }

    /// Leaves the game and joins it again as someone new to it.
    fn start_over(&mut self) {
        self.session.stop();
        self.rejoining = None;
        self.heal_at = None;
        self.proxy.heal();
        self.joins += 1;
        match join(&self.proxy, &self.name) {
            Ok(session) => self.session = session,
            Err(e) => self.problem(format!("could not join: {e}")),
        }
        self.arrived = None;
        self.joining_since = Instant::now();
        self.been = None;
        self.held = None;
    }

    fn look(&self) -> Look {
        let settled = self.rejoining.is_none()
            && self.heal_at.is_none()
            && !self.session.disconnected()
            && self.arrived.is_some_and(|at| at.elapsed() > Duration::from_secs(8));
        let me = self
            .session
            .character()
            .and_then(|c| self.session.runtime().tree().borrow().get_vec3(c.root, Property::Position));
        Look {
            who: self.who,
            name: self.name.clone(),
            world: settled.then(|| self.session.shared_world()),
            me: me.filter(|_| settled),
            memory: memory_of(&self.session),
            clock: settled.then(|| self.session.runtime().server_time_now() - wall_clock()),
        }
    }
}

/// This computer's clock: the host's too, since everyone here plays on it.
fn wall_clock() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

fn join(proxy: &Proxy, name: &str) -> Result<PlaySession, String> {
    let mut session = PlaySession::join(Rc::new(RefCell::new(InstanceTree::new())), &proxy.address(), name)?;
    session.watch_script_writes();
    Ok(session)
}

/// Waits for the next step's turn; one that is very late isn't caught up on.
fn pace(due: &mut Instant) {
    *due += Duration::from_secs_f32(DT);
    let now = Instant::now();
    if let Some(wait) = due.checked_duration_since(now) {
        std::thread::sleep(wait);
    } else if now.duration_since(*due) > Duration::from_millis(250) {
        *due = now;
    }
}

fn play(mut bot: Bot, tells: &Receiver<Tell>, looks: &Sender<Look>) {
    let mut due = Instant::now();
    let mut standing = false;
    loop {
        for tell in tells.try_iter() {
            match tell {
                Tell::Stand(on) => standing = on,
                Tell::Look => {
                    let _ = looks.send(bot.look());
                }
                Tell::Stop => {
                    bot.session.free_unused_now();
                    let kept = memory_of(&bot.session);
                    println!(
                        "{}: joined {} times, slowest step {:.0} ms, holds {} instances and {} MB of script memory",
                        bot.name,
                        bot.joins,
                        bot.slowest * 1e3,
                        kept.instances,
                        kept.scripts >> 20
                    );
                    bot.session.stop();
                    return;
                }
            }
        }
        if let Err(e) = catch_unwind(AssertUnwindSafe(|| bot.step(standing))) {
            bot.problem(format!("CRASH on a player's computer: {}", why(e)));
            bot.start_over();
        }
        pace(&mut due);
    }
}

pub fn run(tree: InstanceTree, options: &Options) -> Result<bool, String> {
    let streaming = tree.get_bool(tree.workspace(), Property::StreamingEnabled) == Some(true);
    let mut host = PlaySession::host(Rc::new(RefCell::new(tree)), 0, None, false)?;
    let port = host.host_address().ok_or("the host has no address")?.port();
    let found = Shared::default();
    let (looks_in, looks) = channel();
    let mut bots = Vec::new();
    for who in 0..options.players {
        let (tell, tells) = channel();
        let weather = options.weather.unwrap_or_else(|| {
            [
                Weather::CLEAR,
                Weather::STORMY,
                Weather::parse("60/20/1").unwrap_or(Weather::CLEAR),
                Weather::AWFUL,
            ][who % 4]
        });
        let looks = looks_in.clone();
        let found = found.clone();
        let options = Options { ..*options };
        let thread = std::thread::Builder::new()
            .name(format!("bot {who}"))
            .stack_size(16 * 1024 * 1024)
            .spawn(move || {
                match Bot::new(who, ([127, 0, 0, 1], port).into(), weather, &options, found.clone()) {
                    Ok(bot) => play(bot, &tells, &looks),
                    Err(e) => found.lock().unwrap().problem(format!("could not join: {e}")),
                }
            })
            .map_err(|e| e.to_string())?;
        bots.push((tell, thread));
    }
    let tell_all = |bots: &[(Sender<Tell>, _)], tell: fn() -> Tell| {
        for (tx, _) in bots {
            let _ = tx.send(tell());
        }
    };
    let began = Instant::now();
    let mut due = began;
    let mut phase = 0;
    let mut next = began + COMPARE_EVERY;
    let mut before: World = World::new();
    let mut suspects: HashSet<String> = HashSet::new();
    let mut compared = 0u32;
    let mut glance = began;
    let (mut slowest, mut total, mut steps) = (0.0f64, 0.0f64, 0u32);
    while began.elapsed().as_secs_f32() < options.seconds {
        let at = Instant::now();
        if let Err(e) = catch_unwind(AssertUnwindSafe(|| host.step(DT, CharacterInput::default()))) {
            found.lock().unwrap().problem(format!("CRASH on the host: {}", why(e)));
            break;
        }
        let took = at.elapsed().as_secs_f64();
        slowest = slowest.max(took);
        total += took;
        steps += 1;
        {
            let mut found = found.lock().unwrap();
            found.take_log("host", &mut host);
            let tree = host.runtime().tree().borrow();
            found.no_characters =
                tree.service(ClassKind::Players).and_then(|p| tree.get_bool(p, Property::CharacterAutoLoads))
                    == Some(false);
        }
        host.take_emits();
        if !before.is_empty() && Instant::now() >= glance {
            glance = Instant::now() + GLANCE;
            leave_changed(&mut before, &host.shared_world());
        }
        if Instant::now() >= next {
            next = Instant::now() + STAND;
            phase += 1;
            match phase {
                1 => tell_all(&bots, || Tell::Stand(true)),
                2 => before = host.shared_world(),
                3 => tell_all(&bots, || Tell::Look),
                _ => {
                    let after = host.shared_world();
                    let found = &mut *found.lock().unwrap();
                    let mut now_wrong = HashMap::new();
                    let mut lines = Vec::new();
                    for look in looks.try_iter() {
                        if let Some(off) = look.clock {
                            found.worst_clock = found.worst_clock.max(off.abs());
                            if off.abs() > CLOCK_OFF {
                                found.problem_with(
                                    "GetServerTimeNow() on a player's computer isn't the host's time".into(),
                                    &format!("{}: {:.0} ms off", look.who, off * 1e3),
                                );
                            }
                        }
                        lines.push(format!(
                            "{} {}/{}/{}M",
                            look.who,
                            look.memory.instances,
                            look.memory.records,
                            look.memory.scripts >> 20
                        ));
                        if let Some(world) = &look.world {
                            compared += 1;
                            compare(
                                &look,
                                world,
                                &before,
                                &after,
                                streaming,
                                &mut now_wrong,
                                &mut found.scripted,
                            );
                        }
                    }
                    // Out of step twice running, not just late.
                    for (key, (kind, detail)) in &now_wrong {
                        if suspects.contains(key) {
                            found.problem_with(kind.clone(), detail);
                        }
                    }
                    suspects = now_wrong.into_keys().collect();
                    let m = memory_of(&host);
                    println!(
                        "{:.0} s: {} in the game, host {}/{}/{}M, step {:.1} ms (worst {:.0}), process {} MB | {}",
                        began.elapsed().as_secs_f32(),
                        host.joined_count(),
                        m.instances,
                        m.records,
                        m.scripts >> 20,
                        total * 1e3 / f64::from(steps.max(1)),
                        slowest * 1e3,
                        process_memory() >> 20,
                        lines.join(", ")
                    );
                    if host.players().len() != host.joined_count()
                        || host.joined_count() > options.players + 2
                    {
                        found.problem(format!(
                            "{} players in the game but {} connected",
                            host.players().len(),
                            host.joined_count()
                        ));
                    }
                    (slowest, total, steps) = (0.0, 0.0, 0);
                    before = World::new();
                    phase = 0;
                    next = Instant::now() + COMPARE_EVERY;
                    tell_all(&bots, || Tell::Stand(false));
                }
            }
        }
        pace(&mut due);
    }
    tell_all(&bots, || Tell::Stop);
    for (_, thread) in bots {
        let _ = thread.join();
    }
    // Everyone left: the host has nobody left over, not even those whose
    // connection was gone and couldn't say so.
    let mut due = Instant::now();
    let until = due + playlibre_engine::net::SILENCE_LIMIT + Duration::from_secs(3);
    while !host.players().is_empty() && Instant::now() < until {
        host.step(DT, CharacterInput::default());
        pace(&mut due);
    }
    let left = host.players().len();
    if left > 0 {
        found.lock().unwrap().problem(format!("{left} players still in the game after everyone left"));
    }
    // What the game really holds on to, without garbage not yet collected.
    let full = memory_of(&host);
    host.free_unused_now();
    let kept = memory_of(&host);
    println!(
        "after a clean-up the host holds {} instances and {} MB of script memory (was {} and {} MB)",
        kept.instances,
        kept.scripts >> 20,
        full.instances,
        full.scripts >> 20
    );
    host.stop();
    let found = found.lock().unwrap();
    println!("compared {compared} worlds");
    println!("players read the host's clock at most {:.0} ms off", found.worst_clock * 1e3);
    for (text, count) in &found.errors {
        println!("script error {count} x {text}");
    }
    if !found.scripted.is_empty() {
        println!(
            "{} values are different for players because the game's own LocalScripts set them, such as",
            found.scripted.len()
        );
        for what in found.scripted.iter().take(8) {
            println!("  {what}");
        }
    }
    for (text, count) in &found.problems {
        println!("FAIL {count} x {text}");
    }
    Ok(!found.problems.is_empty())
}

/// Takes the properties out of `before` that are different now.
fn leave_changed(before: &mut World, now: &World) {
    before.retain(|id, was| {
        let Some(now) = now.get(id) else { return false };
        if was.props != now.props {
            was.props.retain(|(p, v)| now.props.iter().any(|(q, w)| p == q && same(*p, v, w)));
        }
        true
    });
}

/// Notes what `world` has different from the host, where the host's own
/// was the same `before` and `after` it was looked at.
fn compare(
    look: &Look,
    world: &World,
    before: &World,
    after: &World,
    streaming: bool,
    wrong: &mut HashMap<String, (String, String)>,
    scripted: &mut BTreeSet<String>,
) {
    let who = look.who;
    let path = |id: &u64| {
        let from = if after.contains_key(id) { after } else { world };
        let mut names = Vec::new();
        let mut at = from.get(id);
        while let Some(i) = at {
            names.push(i.name.as_str());
            at = i.parent.and_then(|p| from.get(&p));
        }
        names.reverse();
        names.join(".")
    };
    // Bodies are posed on each computer by itself.
    let bodies: HashSet<u64> =
        after.iter().filter(|(_, i)| i.class == ClassKind::Humanoid).filter_map(|(_, i)| i.parent).collect();
    let in_body = |i: &SharedInstance| {
        let mut at = i.parent;
        while let Some(id) = at {
            if bodies.contains(&id) {
                return true;
            }
            at = after.get(&id).and_then(|p| p.parent);
        }
        false
    };
    for (id, now) in after {
        let Some(was) = before.get(id) else { continue };
        let Some(theirs) = world.get(id) else {
            if !streaming {
                wrong.insert(
                    format!("{who} missing {id}"),
                    (
                        "something is missing on a player's computer".into(),
                        format!("{who}: no {} {}", now.class.file_name(), path(id)),
                    ),
                );
            }
            continue;
        };
        let mut differs = |what: &str, host: String, player: String| {
            wrong.insert(
                format!("{who} {id} {what}"),
                (
                    format!("{}.{what} differs on a player's computer", now.class.file_name()),
                    format!("{who}: {}.{what} is {host} on the host, {player} there", path(id)),
                ),
            );
        };
        if was.parent == now.parent && theirs.parent != now.parent {
            differs(
                "Parent",
                format!("{:?}", now.parent.map(|p| path(&p))),
                format!("{:?}", theirs.parent.map(|p| path(&p))),
            );
        }
        if was.name == now.name && theirs.name != now.name {
            differs("Name", now.name.clone(), theirs.name.clone());
        }
        // (A player's own scripts may set more of them there.)
        if was.attributes == now.attributes
            && now.attributes.iter().any(|(name, value)| {
                theirs.attributes.get(name) != Some(value)
                    && !theirs.scripted_attributes.iter().any(|n| **n == **name)
            })
        {
            differs("Attributes", format!("{:?}", now.attributes), format!("{:?}", theirs.attributes));
        }
        if was.tags == now.tags {
            let (a, b): (HashSet<_>, HashSet<_>) = (now.tags.iter().collect(), theirs.tags.iter().collect());
            if a != b {
                differs("Tags", format!("{a:?}"), format!("{b:?}"));
            }
        }
        let posed = in_body(now);
        let find =
            |i: &SharedInstance, p: Property| i.props.iter().find(|(q, _)| *q == p).map(|(_, v)| v.clone());
        for (p, value) in &now.props {
            if posed
                && matches!(p, Property::Position | Property::Orientation)
                && now.name != "HumanoidRootPart"
            {
                continue;
            }
            if posed && (*p == Property::Orientation || now.class == ClassKind::Sound) {
                continue;
            }
            if find(was, *p).is_none_or(|w| !same(*p, &w, value)) {
                continue;
            }
            let there = find(theirs, *p);
            // A part streamed out can be named by one that isn't.
            if streaming && matches!(value, SharedValue::Instance(_)) {
                continue;
            }
            if there.as_ref().is_none_or(|t| !same(*p, t, value)) {
                // The player's own scripts put it so: the game means them to
                // see something else (a ship each player moves by themselves).
                if theirs.scripted.contains(p) {
                    scripted.insert(format!("{}.{}", path(id), p.file_name()));
                    continue;
                }
                differs(p.file_name(), format!("{value:?}"), format!("{there:?}"));
            }
        }
    }
    for (id, theirs) in world {
        if !after.contains_key(id) && !before.contains_key(id) {
            wrong.insert(
                format!("{who} extra {id}"),
                (
                    "something gone from the host is still on a player's computer".into(),
                    format!("{who}: {} {}", theirs.class.file_name(), path(id)),
                ),
            );
        }
    }
    // Where the host has the player itself, unless it was still falling or
    // being carried.
    let root = after.iter().find(|(_, i)| {
        i.name == "HumanoidRootPart"
            && i.parent.and_then(|p| after.get(&p)).is_some_and(|m| m.name == look.name)
    });
    let place = |i: &SharedInstance| match i.props.iter().find(|(p, _)| *p == Property::Position) {
        Some((_, SharedValue::Plain(PropertyValue::Vec3(at)))) => Some(*at),
        _ => None,
    };
    if let (Some(me), Some((id, root))) = (look.me, root)
        && let (Some(at), Some(was)) = (place(root), before.get(id).and_then(place))
        && (at - was).length() < 1.0
        && (at - me).length() > 4.0
    {
        wrong.insert(
            format!("{who} me {id}"),
            (
                "the host has a player somewhere else than they are".into(),
                format!("{who}: at {me:?}, on the host {at:?}"),
            ),
        );
    }
}

fn same(property: Property, a: &SharedValue, b: &SharedValue) -> bool {
    let near = |a: f32, b: f32| (a - b).abs() <= 0.15 || (a.is_nan() && b.is_nan());
    match (a, b) {
        (SharedValue::Plain(PropertyValue::Vec3(a)), SharedValue::Plain(PropertyValue::Vec3(b))) => {
            let turned = |a: f32, b: f32| {
                let d = (a - b).rem_euclid(360.0);
                d.min(360.0 - d) <= 0.5
            };
            (near(a.x, b.x) && near(a.y, b.y) && near(a.z, b.z))
                || (property == Property::Orientation
                    && turned(a.x, b.x)
                    && turned(a.y, b.y)
                    && turned(a.z, b.z))
        }
        (SharedValue::Plain(PropertyValue::Number(a)), SharedValue::Plain(PropertyValue::Number(b))) => {
            (a - b).abs() < 1e-3 || a == b || (a.is_nan() && b.is_nan())
        }
        _ => a == b,
    }
}

/// The memory this program holds, where the system says.
fn process_memory() -> u64 {
    std::fs::read_to_string("/proc/self/statm")
        .ok()
        .and_then(|s| s.split(' ').nth(1)?.parse::<u64>().ok())
        .map_or(0, |pages| pages * 4096)
}
