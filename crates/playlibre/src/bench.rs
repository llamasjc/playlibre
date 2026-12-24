//! `playlibre bench <place>`: plays a game in a window as Play on Home does,
//! turns the camera once round at each graphics level and writes down how
//! long the frames took and what took the time.
//!
//! Every level is measured twice, once going down the list and once coming
//! back up, so a game that gets busier as it runs weighs on all of them
//! alike. Saved data is read from beside the place, as in play, and changes
//! to it go to a copy that is thrown away; settings are left as they were.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::Ordering;
use std::time::Instant;

use bevy::ecs::schedule::SingleThreadedExecutor;
use bevy::prelude::*;
use playlibre_engine::FrameTimes;
use playlibre_engine::between::Between;
use playlibre_engine::physics::PhysicsTiming;
use playlibre_engine::view::{self, CameraRig, EngineState, GraphicsQuality};

use crate::Editor;
use crate::server::Flags;

/// Frames before the game is started, so the window is up.
const FRAMES_FIRST: u32 = 10;
/// How long the game's own intro may hold the camera before measuring
/// starts anyway, in seconds.
const INTRO_AT_MOST: f64 = 300.0;
/// How long a camera the game holds must have been still to count as its
/// usual view and not a shot of its intro, in seconds.
const STILL: f64 = 15.0;
/// When in the warming up the key of `--press` goes down, and for how long,
/// in seconds.
const PRESS_AFTER: f64 = 1.0;
const PRESS_FOR: f64 = 0.1;
/// How long the view must have been showing without a break, in seconds.
const STEADY: f64 = 3.0;

#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    pub place: PathBuf,
    pub levels: Vec<u8>,
    /// Seconds each level is measured for, each time.
    pub seconds: f64,
    /// Seconds played before measuring.
    pub warm: f64,
    /// Seconds after a change of level that don't count.
    pub settle: f64,
    /// The window's size; the whole screen when not given.
    pub size: Option<(u32, u32)>,
    /// Plays as the editor's Play button does, with no server beside the game.
    pub editor: bool,
    /// A key tapped before warming up, to pick one of the game's own views.
    pub press: Option<KeyCode>,
    pub out: Option<PathBuf>,
}

impl Plan {
    pub fn parse(args: &[String]) -> Result<Self, String> {
        const USAGE: &str = "usage: playlibre bench <place> [--levels 1,6,10] [--seconds n] [--warm n] \
                             [--settle n] [--size 1920x1080] [--press key] [--editor] [--out file]";
        let flags = Flags::parse(
            args,
            &["--levels", "--seconds", "--warm", "--settle", "--size", "--press", "--out"],
        )?;
        let place = flags.rest.first().ok_or(USAGE)?.into();
        let number = |name: &str, default: f64, least: f64| match flags.get(name) {
            None => Ok(default),
            Some(v) => match v.parse::<f64>() {
                Ok(n) if n.is_finite() && n >= least => Ok(n),
                _ => Err(format!("{name} needs a number of at least {least}, not {v}")),
            },
        };
        let levels = match flags.get("--levels") {
            None => (1..=GraphicsQuality::MAX).collect(),
            Some(list) => list
                .split(',')
                .map(|l| match l.trim().parse::<u8>() {
                    Ok(n) if (1..=GraphicsQuality::MAX).contains(&n) => Ok(n),
                    _ => Err(format!("--levels takes numbers from 1 to {}, not {l}", GraphicsQuality::MAX)),
                })
                .collect::<Result<Vec<_>, _>>()?,
        };
        let size = match flags.get("--size") {
            None => None,
            Some(text) => Some(
                text.split_once('x')
                    .and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)))
                    .filter(|&(w, h): &(u32, u32)| w >= 64 && h >= 64)
                    .ok_or(format!("--size needs a size such as 1920x1080, not {text}"))?,
            ),
        };
        let press = match flags.get("--press") {
            None => None,
            Some(name) => Some(letter(name).ok_or(format!("--press takes one letter, not {name}"))?),
        };
        Ok(Self {
            place,
            levels,
            seconds: number("--seconds", 8.0, 0.5)?,
            warm: number("--warm", 60.0, 0.0)?,
            settle: number("--settle", 3.0, 0.0)?,
            size,
            editor: flags.has("--editor"),
            press,
            out: flags.get("--out").map(PathBuf::from),
        })
    }
}

fn letter(name: &str) -> Option<KeyCode> {
    use KeyCode::*;
    const LETTERS: [KeyCode; 26] = [
        KeyA, KeyB, KeyC, KeyD, KeyE, KeyF, KeyG, KeyH, KeyI, KeyJ, KeyK, KeyL, KeyM, KeyN, KeyO, KeyP, KeyQ,
        KeyR, KeyS, KeyT, KeyU, KeyV, KeyW, KeyX, KeyY, KeyZ,
    ];
    let [byte] = name.as_bytes() else { return None };
    LETTERS.get(usize::from(byte.to_ascii_uppercase().checked_sub(b'A')?)).copied()
}

static PLAN: OnceLock<Plan> = OnceLock::new();

/// Reads the plan from the app's arguments when this is a benchmark run.
/// Gives back what is wrong with them, if anything.
pub fn plan_from(args: &[String]) -> Result<(), String> {
    if args.first().is_some_and(|a| a == "bench") {
        let _ = PLAN.set(Plan::parse(&args[1..])?);
    }
    Ok(())
}

/// The benchmark to run, when this is one.
pub fn plan() -> Option<&'static Plan> {
    PLAN.get()
}

/// The copy of the game's saved data this run plays with, cleared up at the
/// end.
static SAVED_DATA: OnceLock<PathBuf> = OnceLock::new();

pub fn saved_data() -> Option<PathBuf> {
    SAVED_DATA.get().cloned()
}

/// Copies the game's saved data to a folder of its own and plays with that,
/// so the player's own stays as it was.
pub fn copy_saved_data(saved: &Path) -> std::io::Result<()> {
    let dir = std::env::temp_dir().join(format!("playlibre-bench-{}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    let copy = dir.join("bench.data.json");
    if saved.exists() {
        std::fs::copy(saved, &copy)?;
    }
    let _ = SAVED_DATA.set(copy);
    Ok(())
}

/// Deletes that copy, once the game has stopped and written to it.
pub fn clean_up() {
    if let Some(dir) = SAVED_DATA.get().and_then(|p| p.parent()) {
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// The parts the main thread goes through each frame, in order. The sixth is
/// from one frame's end to the next one's start: handing the world over to
/// the render thread, and waiting for it when it is the slower one. Frames
/// between two game steps are timed as one, that included.
const STAGES: [&str; 7] = [
    "input and the start of the frame",
    "fixed steps",
    "game step, scripts and the 3D view",
    "spawning scenes",
    "UI, moving things, visibility",
    "end of the frame and handing over",
    "frames between game steps",
];

/// Runs after one of the [`STAGES`] and times it.
#[derive(bevy::ecs::schedule::ScheduleLabel, Clone, Debug, PartialEq, Eq, Hash)]
struct StageEnd(usize);

#[derive(Resource, Default)]
struct StageTimes {
    last: Option<Instant>,
    seconds: [f64; STAGES.len()],
}

fn stage_ended<const N: usize>(mut times: ResMut<StageTimes>) {
    let now = Instant::now();
    if let Some(last) = times.last.replace(now) {
        times.seconds[N] += (now - last).as_secs_f64();
    }
}

fn time_stages(app: &mut App) {
    app.init_resource::<StageTimes>();
    for at in 0..6 {
        let mut end = Schedule::new(StageEnd(at));
        end.set_executor(SingleThreadedExecutor::new());
        app.add_schedule(end);
    }
    {
        let mut order = app.world_mut().resource_mut::<bevy::app::MainScheduleOrder>();
        order.insert_before(First, StageEnd(5));
        order.insert_after(PreUpdate, StageEnd(0));
        order.insert_after(RunFixedMainLoop, StageEnd(1));
        order.insert_after(Update, StageEnd(2));
        order.insert_after(SpawnScene, StageEnd(3));
        order.insert_after(PostUpdate, StageEnd(4));
    }
    app.add_systems(StageEnd(0), stage_ended::<0>)
        .add_systems(StageEnd(1), stage_ended::<1>)
        .add_systems(StageEnd(2), stage_ended::<2>)
        .add_systems(StageEnd(3), stage_ended::<3>)
        .add_systems(StageEnd(4), stage_ended::<4>)
        .add_systems(StageEnd(5), stage_ended::<5>)
        .add_systems(Between, (between, stage_ended::<6>));
}

/// What was added up over the frames measured at one level.
#[derive(Default)]
struct Sums {
    /// Each frame's time, in milliseconds.
    frames: Vec<f64>,
    step: FrameTimes,
    physics: [f64; 5],
    main: f64,
    render: f64,
    wait: f64,
    sync: f64,
    ui: f64,
    scripts: HashMap<String, f64>,
    /// Milliseconds of each render pass on the card, one for each time round.
    passes: BTreeMap<String, Vec<f64>>,
    parts: usize,
    clusters: usize,
    draws: u64,
    /// Seconds in each of [`STAGES`].
    stages: [f64; STAGES.len()],
}

/// One level's numbers, in milliseconds a frame.
#[derive(Clone, Debug, Default, PartialEq)]
struct Row {
    level: u8,
    frames: usize,
    fps: f64,
    median: f64,
    p95: f64,
    p99: f64,
    worst: f64,
    main: f64,
    scripts: f64,
    events: f64,
    physics: f64,
    host: f64,
    step_rest: f64,
    sync: f64,
    ui: f64,
    main_rest: f64,
    render: f64,
    wait: f64,
    /// The graphics card's time, where the driver tells.
    gpu: Option<f64>,
    parts: usize,
    clusters: usize,
    draws: u64,
}

fn mean(v: &[f64]) -> f64 {
    v.iter().sum::<f64>() / v.len().max(1) as f64
}

impl Sums {
    /// Whether this pass is timed inside another one (`fxaa/fxaa` in `fxaa`).
    fn inside(&self, pass: &str) -> bool {
        pass.match_indices('/').any(|(at, _)| self.passes.contains_key(&pass[..at]))
    }

    fn row(&self, level: u8) -> Row {
        let n = self.frames.len().max(1) as f64;
        let total: f64 = self.frames.iter().sum();
        let mut sorted = self.frames.clone();
        sorted.sort_by(f64::total_cmp);
        let at = |f: f64| sorted.get(((sorted.len().max(1) - 1) as f64 * f) as usize).copied().unwrap_or(0.0);
        let per = |seconds: f64| seconds * 1000.0 / n;
        let t = &self.step;
        let main = self.main / n;
        // A pass timed inside another is in that one's time already.
        let gpu = (!self.passes.is_empty())
            .then(|| self.passes.iter().filter(|(name, _)| !self.inside(name)).map(|(_, v)| mean(v)).sum());
        Row {
            level,
            frames: self.frames.len(),
            fps: if total > 0.0 { self.frames.len() as f64 * 1000.0 / total } else { 0.0 },
            median: at(0.5),
            p95: at(0.95),
            p99: at(0.99),
            worst: at(1.0),
            main,
            scripts: per(t.scripts),
            events: per(t.change_events),
            physics: per(t.physics),
            host: per(t.receive + t.apply + t.explosion_scan),
            step_rest: per(t.other),
            sync: per(self.sync),
            ui: per(self.ui),
            main_rest: (main - per(t.step_seconds() + self.sync + self.ui)).max(0.0),
            render: self.render / n,
            wait: self.wait / n,
            gpu,
            parts: self.parts,
            clusters: self.clusters,
            draws: self.draws,
        }
    }
}

impl Row {
    /// What a frame spent its time on, longest first. The main thread, the
    /// render thread and the card work side by side, so the first of those
    /// three to run out of time is what sets the frame rate.
    fn ranking(&self) -> Vec<(&'static str, f64)> {
        let mut all = vec![
            ("main thread: scripts", self.scripts),
            ("main thread: change events", self.events),
            ("main thread: physics", self.physics),
            ("main thread: the host's messages", self.host),
            ("main thread: rest of the game step", self.step_rest),
            ("main thread: copying parts to the 3D view", self.sync),
            ("main thread: the screen's UI", self.ui),
            ("main thread: visibility, moving things, the rest", self.main_rest),
            ("render thread", self.render),
        ];
        all.extend(self.gpu.map(|g| ("graphics card", g)));
        all.sort_by(|a, b| b.1.total_cmp(&a.1));
        all
    }

    fn slowest(&self) -> &'static str {
        let mut most = ("main thread", self.main);
        for (name, ms) in [("render thread", self.render), ("graphics card", self.gpu.unwrap_or(0.0))] {
            if ms > most.1 {
                most = (name, ms);
            }
        }
        most.0
    }
}

enum Stage {
    Opening(u32),
    /// Waiting for the game's loading screen and intro to be over.
    Intro {
        since: Instant,
        clear: Option<Instant>,
        /// Where the camera was, and since when.
        still: (Vec3, Instant),
    },
    Warming(Instant),
    Settling(Instant),
    Measuring(Instant),
    Done,
}

struct Bench {
    plan: &'static Plan,
    stage: Stage,
    /// The levels in the order they are measured, down the list and back up.
    order: Vec<u8>,
    at: usize,
    sums: BTreeMap<u8, Sums>,
    scripts_before: HashMap<String, f64>,
    last_frame: Option<Instant>,
    /// Which way the camera looked when the turn began.
    yaw: f32,
    held: bool,
}

pub fn add(app: &mut App) {
    let Some(plan) = plan() else { return };
    let order = plan.levels.iter().chain(plan.levels.iter().rev()).copied().collect();
    app.insert_non_send(Bench {
        plan,
        stage: Stage::Opening(0),
        order,
        at: 0,
        sums: BTreeMap::new(),
        scripts_before: HashMap::new(),
        last_frame: None,
        yaw: 0.0,
        held: false,
    })
    .add_systems(PreUpdate, (turn, press.after(bevy::input::InputSystems)))
    .add_systems(First, run);
    time_stages(app);
}

/// Turns the camera once round while a level is measured, by the clock, so
/// each level looks the same ways however fast it draws.
fn turn(bench: NonSend<Bench>, mut rigs: Query<&mut CameraRig>) {
    let Stage::Measuring(began) = bench.stage else { return };
    let share = (began.elapsed().as_secs_f64() / bench.plan.seconds).min(1.0) as f32;
    for mut rig in &mut rigs {
        rig.yaw = bench.yaw + share * std::f32::consts::TAU;
    }
}

/// Taps the key of `--press`.
fn press(bench: NonSend<Bench>, mut keys: ResMut<ButtonInput<KeyCode>>, mut down: Local<Option<Instant>>) {
    let (Stage::Warming(since), Some(key)) = (&bench.stage, bench.plan.press) else { return };
    match *down {
        None if since.elapsed().as_secs_f64() >= PRESS_AFTER => {
            keys.press(key);
            *down = Some(Instant::now());
        }
        Some(at) if keys.pressed(key) && at.elapsed().as_secs_f64() >= PRESS_FOR => keys.release(key),
        _ => {}
    }
}

/// Counts a frame drawn between two game steps.
fn between(mut bench: NonSendMut<Bench>) {
    let bench = &mut *bench;
    let now = Instant::now();
    let took = bench.last_frame.replace(now).map(|t| (now - t).as_secs_f64() * 1000.0);
    if matches!(bench.stage, Stage::Measuring(_)) {
        bench.sums.entry(bench.order[bench.at]).or_default().frames.extend(took);
    }
}

#[allow(clippy::too_many_arguments)]
fn run(
    mut bench: NonSendMut<Bench>,
    mut engine: NonSendMut<EngineState>,
    mut editor: NonSendMut<Editor>,
    mut quality: ResMut<GraphicsQuality>,
    rigs: Query<(&CameraRig, &Transform)>,
    windows: Query<&Window, With<bevy::window::PrimaryWindow>>,
    time: Res<Time>,
    mut stages: ResMut<StageTimes>,
    mut exit: MessageWriter<AppExit>,
) {
    let bench = &mut *bench;
    let now = Instant::now();
    let took = bench.last_frame.replace(now).map(|t| (now - t).as_secs_f64() * 1000.0);
    if let Stage::Opening(frames) = &mut bench.stage {
        *frames += 1;
        if *frames == FRAMES_FIRST {
            crate::ui::play_for_bench(&mut engine, &mut editor, time.elapsed_secs_f64(), bench.plan.editor);
            quality.set(false, bench.order[0]);
            eprintln!("bench: waiting for the game to start");
            bench.stage = Stage::Intro { since: now, clear: None, still: (Vec3::NAN, now) };
        }
        return;
    }
    if matches!(bench.stage, Stage::Done) {
        return;
    }
    let Some(session) = engine.session.as_mut() else {
        eprintln!("bench: the game stopped");
        for line in engine.log.iter().rev().take(5) {
            eprintln!("  {}", line.text);
        }
        exit.write(AppExit::from_code(1));
        bench.stage = Stage::Done;
        return;
    };
    match bench.stage {
        Stage::Opening(_) | Stage::Done => {}
        Stage::Intro { since, clear, mut still } => {
            let busy = session.joining().is_some()
                || view::view_hidden()
                || view::LOADING_SCREEN.load(Ordering::Relaxed)
                || view::VIEW_FILLING.load(Ordering::Relaxed);
            let held = rigs.iter().any(|(r, _)| r.scripted);
            let at = rigs.iter().next().map_or(Vec3::ZERO, |(_, t)| t.translation);
            if busy || still.0.is_nan() || at.distance(still.0) >= 0.05 {
                still = (at, now);
            }
            let shot = held
                && still.1.elapsed().as_secs_f64() < STILL
                && since.elapsed().as_secs_f64() < INTRO_AT_MOST;
            if busy || shot {
                bench.stage = Stage::Intro { since, clear: None, still };
                return;
            }
            let clear = clear.unwrap_or(now);
            bench.stage = Stage::Intro { since, clear: Some(clear), still };
            if clear.elapsed().as_secs_f64() >= STEADY {
                eprintln!(
                    "bench: playing after {:.0} s, now {:.0} s to warm up",
                    since.elapsed().as_secs_f64(),
                    bench.plan.warm
                );
                bench.stage = Stage::Warming(now);
            }
        }
        Stage::Warming(since) => {
            if since.elapsed().as_secs_f64() >= bench.plan.warm {
                bench.stage = Stage::Settling(now);
            }
        }
        Stage::Settling(since) => {
            if since.elapsed().as_secs_f64() < bench.plan.settle {
                return;
            }
            // What was counted until now is not this level's.
            let _ = session.take_frame_times();
            let _ = session.physics_mut().take_timing();
            let _ = view::take_sync_seconds();
            let _ = crate::profiler::take_split();
            let _ = editor.stats.take_ui_seconds();
            stages.seconds = Default::default();
            bench.scripts_before =
                session.runtime().script_times().into_iter().map(|(name, secs, _)| (name, secs)).collect();
            bench.yaw = rigs.iter().next().map_or(0.0, |(r, _)| r.yaw);
            bench.held |= rigs.iter().any(|(r, _)| r.scripted);
            // Reading those took time of its own, which isn't a frame's.
            bench.last_frame = Some(Instant::now());
            bench.stage = Stage::Measuring(Instant::now());
        }
        Stage::Measuring(since) => {
            let level = bench.order[bench.at];
            let sums = bench.sums.entry(level).or_default();
            sums.frames.extend(took);
            if since.elapsed().as_secs_f64() < bench.plan.seconds {
                return;
            }
            let frames = sums.frames.len();
            sums.step.add(&session.take_frame_times());
            add_physics(&mut sums.physics, &session.physics_mut().take_timing());
            sums.sync += view::take_sync_seconds();
            for (sum, took) in sums.stages.iter_mut().zip(std::mem::take(&mut stages.seconds)) {
                *sum += took;
            }
            sums.ui += editor.stats.take_ui_seconds();
            let split = crate::profiler::take_split();
            sums.main += split.main * split.frames as f64;
            sums.render += split.render * split.frames as f64;
            sums.wait += split.screen_wait * split.frames as f64;
            for (name, secs, _) in session.runtime().script_times() {
                let spent = secs - bench.scripts_before.get(&name).copied().unwrap_or(0.0);
                if spent > 0.0 {
                    *sums.scripts.entry(name).or_default() += spent;
                }
            }
            for pass in crate::profiler::passes() {
                if let Some(gpu) = pass.gpu {
                    sums.passes.entry(pass.name).or_default().push(gpu);
                }
            }
            let (shown, _, clusters) = view::cluster_counts();
            (sums.parts, sums.clusters, sums.draws) = (shown, clusters, crate::profiler::drawn());
            eprintln!(
                "bench: {} of {}, level {level}: {frames} frames so far",
                bench.at + 1,
                bench.order.len()
            );
            bench.at += 1;
            if let Some(next) = bench.order.get(bench.at) {
                quality.set(false, *next);
                bench.stage = Stage::Settling(Instant::now());
                return;
            }
            let size = windows
                .iter()
                .next()
                .map_or((0, 0), |w| (w.resolution.physical_width(), w.resolution.physical_height()));
            let ok = finish(bench, &editor.graphics_adapter, size);
            exit.write(if ok { AppExit::Success } else { AppExit::from_code(1) });
            bench.stage = Stage::Done;
        }
    }
}

fn add_physics(sums: &mut [f64; 5], t: &PhysicsTiming) {
    for (sum, took) in sums.iter_mut().zip([t.gather, t.broadphase, t.characters, t.loose, t.touches]) {
        *sum += took;
    }
}

fn finish(bench: &Bench, adapter: &str, size: (u32, u32)) -> bool {
    let text = report(bench, adapter, size);
    println!("{text}");
    let path = bench.plan.out.clone().unwrap_or_else(|| crate::debugging::logs_dir().join("bench.txt"));
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let rows: Vec<Row> = bench.sums.iter().map(|(level, sums)| sums.row(*level)).collect();
    let csv = path.with_extension("csv");
    let written = std::fs::write(&path, &text).and_then(|()| std::fs::write(&csv, table_csv(&rows)));
    match written {
        Ok(()) => println!("Saved to {} and {}", path.display(), csv.display()),
        Err(e) => eprintln!("bench: could not write {}: {e}", path.display()),
    }
    rows.iter().all(|r| r.frames > 0)
}

fn report(bench: &Bench, adapter: &str, size: (u32, u32)) -> String {
    let plan = bench.plan;
    let mut out = String::new();
    let _ = writeln!(out, "PlayLibre {} benchmark: {}", env!("CARGO_PKG_VERSION"), plan.place.display());
    let _ = writeln!(out, "{}", crate::debugging::device_line());
    let _ = writeln!(
        out,
        "Graphics: {adapter}, {} x {} pixels, VSync {}, {}",
        size.0,
        size.1,
        if crate::vsync() { "on" } else { "off" },
        if plan.editor { "played as from the editor" } else { "played as from Home" },
    );
    if adapter.contains("Cpu)") {
        let _ = writeln!(out, "NO GRAPHICS CARD: the processor did the drawing, so the FPS mean little.");
    }
    let _ = writeln!(
        out,
        "Each level: 2 x {:.0} s, one full turn of the camera each time, after {:.0} s of play",
        plan.seconds, plan.warm
    );
    if bench.held {
        let _ = writeln!(out, "The game held the camera, so it was not turned: this is the game's own view.");
    }
    let rows: Vec<Row> = bench.sums.iter().map(|(level, sums)| sums.row(*level)).collect();
    let _ =
        writeln!(out, "\nMilliseconds a frame (95% and 99% of frames were faster than the p95 and p99)\n");
    let _ = writeln!(
        out,
        "level    fps  median    p95    p99  worst |  main render    gpu | slowest        | parts clusters draws"
    );
    for r in &rows {
        let _ = writeln!(
            out,
            "{:>5} {:>6.0} {:>7.1} {:>6.1} {:>6.1} {:>6.0} |{:>6.1} {:>6.1} {:>6} | {:<14} |{:>6} {:>8} {:>5}",
            r.level,
            r.fps,
            r.median,
            r.p95,
            r.p99,
            r.worst,
            r.main,
            r.render,
            r.gpu.map_or("?".into(), |g| format!("{g:.1}")),
            r.slowest(),
            r.parts,
            r.clusters,
            r.draws,
        );
    }
    let Some(top) = rows.last() else { return out };
    let sums = &bench.sums[&top.level];
    let _ = writeln!(out, "\nWhat a frame's time went on at level {}:", top.level);
    for (name, ms) in top.ranking() {
        let _ = writeln!(out, "  {ms:>6.2}  {name}");
    }
    let _ = writeln!(out, "  {:>6.2}  (the render thread waiting for the screen)", top.wait);
    let frames = sums.frames.len().max(1) as f64;
    let most = |mut list: Vec<(String, f64)>, out: &mut String| {
        list.sort_by(|a, b| b.1.total_cmp(&a.1));
        for (name, ms) in list.into_iter().take(15) {
            let _ = writeln!(out, "  {ms:>6.2}  {name}");
        }
    };
    let _ = writeln!(out, "\nThe main thread's frame, part by part:");
    for (name, seconds) in STAGES.iter().zip(sums.stages) {
        let _ = writeln!(out, "  {:>6.2}  {name}", seconds * 1000.0 / frames);
    }
    if !sums.passes.is_empty() {
        let _ = writeln!(out, "\nThe graphics card, pass by pass:");
        let passes = sums.passes.iter().filter(|(n, _)| !sums.inside(n)).map(|(n, v)| (n.clone(), mean(v)));
        most(passes.collect(), &mut out);
    }
    let _ = writeln!(out, "\nPhysics:");
    let names = ["gathering parts", "broadphase", "characters", "loose parts", "touches"];
    most(
        names.iter().zip(sums.physics).map(|(n, s)| (n.to_string(), s * 1000.0 / frames)).collect(),
        &mut out,
    );
    let _ = writeln!(out, "\nScripts:");
    most(sums.scripts.iter().map(|(n, s)| (n.clone(), s * 1000.0 / frames)).collect(), &mut out);
    out
}

fn table_csv(rows: &[Row]) -> String {
    let mut out = String::from(
        "level,frames,fps,median_ms,p95_ms,p99_ms,worst_ms,main_ms,scripts_ms,events_ms,physics_ms,host_ms,step_rest_ms,sync_ms,ui_ms,main_rest_ms,render_ms,wait_ms,gpu_ms,parts,clusters,draws\n",
    );
    for r in rows {
        let ms = [
            r.fps,
            r.median,
            r.p95,
            r.p99,
            r.worst,
            r.main,
            r.scripts,
            r.events,
            r.physics,
            r.host,
            r.step_rest,
            r.sync,
            r.ui,
            r.main_rest,
            r.render,
            r.wait,
        ]
        .map(|v| format!("{v:.3}"))
        .join(",");
        let gpu = r.gpu.map_or(String::new(), |g| format!("{g:.3}"));
        let _ = writeln!(out, "{},{},{ms},{gpu},{},{},{}", r.level, r.frames, r.parts, r.clusters, r.draws);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan_of(args: &[&str]) -> Result<Plan, String> {
        Plan::parse(&args.iter().map(|a| a.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn a_plan_is_read_from_the_arguments() {
        let plain = plan_of(&["game.rbxl"]).unwrap();
        assert_eq!(plain.levels, (1..=10).collect::<Vec<u8>>());
        assert_eq!((plain.size, plain.editor), (None, false));
        let full = plan_of(&["--levels", "1, 10", "game.rbxl", "--size", "1280x720", "--editor"]).unwrap();
        assert_eq!((full.levels, full.size, full.editor), (vec![1, 10], Some((1280, 720)), true));
        assert_eq!(plan_of(&["g", "--press", "v"]).unwrap().press, Some(KeyCode::KeyV));
        for bad in [
            &[][..],
            &["g", "--levels", "0"],
            &["g", "--levels", "11"],
            &["g", "--size", "big"],
            &["g", "--seconds", "0"],
            &["g", "--press", "F1"],
        ] {
            assert!(plan_of(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn frames_are_summed_up_a_level() {
        let mut sums = Sums { frames: vec![10.0; 99], main: 800.0, render: 400.0, ..Default::default() };
        sums.frames.push(110.0);
        sums.step.scripts = 0.3;
        sums.sync = 0.2;
        sums.passes.insert("shadows".into(), vec![4.0, 6.0]);
        sums.passes.insert("opaque".into(), vec![7.0]);
        sums.passes.insert("shadows/near".into(), vec![2.0]);
        let row = sums.row(6);
        assert_eq!((row.level, row.frames), (6, 100));
        assert!((row.fps - 100.0 * 1000.0 / 1100.0).abs() < 1e-9);
        assert_eq!((row.median, row.worst), (10.0, 110.0));
        assert!((row.scripts - 3.0).abs() < 1e-9 && (row.sync - 2.0).abs() < 1e-9);
        assert!((row.main_rest - 3.0).abs() < 1e-9, "what the parts leave of 8 ms");
        assert_eq!(row.gpu, Some(12.0));
        assert_eq!(row.slowest(), "graphics card");
        assert_eq!(row.ranking()[0].0, "graphics card");
        let csv = table_csv(&[row]);
        let widths: Vec<usize> = csv.lines().map(|l| l.split(',').count()).collect();
        assert_eq!(widths[0], widths[1]);
    }
}
