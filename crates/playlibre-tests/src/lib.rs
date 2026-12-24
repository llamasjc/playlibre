//! Shared pieces of PlayLibre's regression checks.
//!
//! - **The corpus** (`corpus/games/<name>/`): small games written the way
//!   real games are, which must keep loading and playing. Each game is a
//!   folder laid out like a Rojo project, so a game from elsewhere can be
//!   dropped in as it is:
//!
//!   | path in the game's folder            | becomes                         |
//!   |--------------------------------------|---------------------------------|
//!   | `place.lrx` (optional)               | the starting place              |
//!   | `<Service>/<Name>.server.luau`       | a `Script` in that service      |
//!   | `<Service>/<Name>.client.luau`       | a `LocalScript`                 |
//!   | `<Service>/<Name>.luau`              | a `ModuleScript`                |
//!   | `<Service>/<Folder>/...`             | a `Folder` holding the rest     |
//!   | `expect.txt`                         | what the game must print        |
//!
//!   `<Service>` is `Workspace`, `ServerScriptService`, `ReplicatedStorage`,
//!   `ServerStorage`, `StarterGui`, `StarterPack`, `StarterPlayerScripts` or
//!   `StarterCharacterScripts`. With no `place.lrx` the game starts on a
//!   baseplate with a spawn.
//!
//!   `expect.txt` holds one line per message the game must print (a
//!   message passes when it contains the line). Lines starting with `#` are
//!   comments, `# seconds: <n>` sets how long the game plays (default 5),
//!   `# errors: allowed` lets a game print script errors (for games that
//!   test error handling and print their own checks), and
//!   `# known-broken: <why>` marks a game that shows an engine bug nobody
//!   has fixed yet. A known-broken game must still not crash the engine,
//!   and once it passes the test fails until the line is removed, so the
//!   fix stays fixed.
//!
//! - **Soak runs** (`tests/soak.rs`) play the corpus for a long time and
//!   check memory and instance counts stay level.
//!
//! - **Benchmarks** (`src/bin/bench.rs`) time fixed workloads; CI runs the
//!   old and new commit on the same machine and compares.

pub mod view;

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use playlibre_engine::weather::{Proxy, Weather};
use playlibre_engine::{CharacterInput, LogEntry, LogLevel, PlaySession};
use playlibre_instance::{ClassKind, InstanceId, InstanceTree, Property, PropertyValue, Vec3, place};

/// One step of game time, as the app runs it.
pub const DT: f32 = 1.0 / 60.0;

/// The folder the corpus lives in (`PLAYLIBRE_CORPUS` points elsewhere, so
/// a benchmark built from another commit plays the same corpus).
pub fn corpus_dir() -> PathBuf {
    std::env::var_os("PLAYLIBRE_CORPUS")
        .map_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("corpus"), PathBuf::from)
}

/// A game from the corpus, ready to play.
pub struct CorpusGame {
    pub name: String,
    pub tree: InstanceTree,
    /// Messages the game must print.
    pub expect: Vec<String>,
    /// Seconds of game time to play.
    pub seconds: f32,
    /// Whether script errors are part of the game (it checks them itself).
    pub errors_allowed: bool,
    /// The engine bug this game shows, while it isn't fixed.
    pub known_broken: Option<String>,
}

/// Every game in `corpus/games`, sorted by name.
pub fn corpus_games() -> Vec<CorpusGame> {
    let dir = corpus_dir().join("games");
    let mut names: Vec<PathBuf> = std::fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("could not read {}: {e}", dir.display()))
        .map(|e| e.unwrap().path())
        .filter(|p| p.is_dir())
        .collect();
    names.sort();
    names.iter().map(|p| load_game(p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))).collect()
}

/// Reads one corpus game's folder.
pub fn load_game(dir: &Path) -> Result<CorpusGame, String> {
    let name = dir.file_name().unwrap().to_string_lossy().into_owned();
    let tree = load_folder(dir)?;
    let mut game = CorpusGame {
        name,
        tree,
        expect: Vec::new(),
        seconds: 5.0,
        errors_allowed: false,
        known_broken: None,
    };
    let expect = std::fs::read_to_string(dir.join("expect.txt")).map_err(|_| "no expect.txt".to_string())?;
    for line in expect.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if let Some(rest) = line.strip_prefix("# seconds:") {
            game.seconds = rest.trim().parse().map_err(|_| format!("bad seconds line: {line}"))?;
        } else if let Some(why) = line.strip_prefix("# known-broken:") {
            game.known_broken = Some(why.trim().to_owned());
        } else if line == "# errors: allowed" {
            game.errors_allowed = true;
        } else if !line.starts_with('#') {
            game.expect.push(line.to_owned());
        }
    }
    if game.expect.is_empty() {
        return Err("expect.txt names nothing the game must print".into());
    }
    Ok(game)
}

/// Reads a folder laid out like a Rojo project into a place.
pub fn load_folder(dir: &Path) -> Result<InstanceTree, String> {
    let mut tree = match std::fs::read_to_string(dir.join("place.lrx")) {
        Ok(text) => place::load(&text).map_err(|e| format!("place.lrx: {e}"))?.0,
        Err(_) => baseplate(),
    };
    let mut services: Vec<PathBuf> = std::fs::read_dir(dir)
        .map_err(|e| e.to_string())?
        .map(|e| e.unwrap().path())
        .filter(|p| p.is_dir())
        .collect();
    services.sort();
    while let Some(path) = services.pop() {
        let service = path.file_name().unwrap().to_string_lossy().into_owned();
        if service == "StarterPlayer" {
            services.extend(std::fs::read_dir(&path).map_err(|e| e.to_string())?.map(|e| e.unwrap().path()));
            continue;
        }
        let parent = container(&tree, &service).ok_or(format!("{service} is not a place scripts can go"))?;
        add_folder(&mut tree, parent, &path)?;
    }
    Ok(tree)
}

/// A flat baseplate with a spawn, like a new place.
pub fn baseplate() -> InstanceTree {
    let mut tree = InstanceTree::new();
    let ws = tree.workspace();
    let plate = tree.create(ClassKind::Part, "Baseplate").unwrap();
    tree.set(plate, Property::Size, PropertyValue::Vec3(Vec3::new(512.0, 1.0, 512.0))).unwrap();
    tree.set(plate, Property::Position, PropertyValue::Vec3(Vec3::new(0.0, -0.5, 0.0))).unwrap();
    tree.set(plate, Property::Anchored, PropertyValue::Bool(true)).unwrap();
    tree.set_parent(plate, Some(ws)).unwrap();
    let spawn = tree.create(ClassKind::SpawnLocation, "SpawnLocation").unwrap();
    tree.set(spawn, Property::Size, PropertyValue::Vec3(Vec3::new(6.0, 1.0, 6.0))).unwrap();
    tree.set(spawn, Property::Position, PropertyValue::Vec3(Vec3::new(0.0, 0.5, 0.0))).unwrap();
    tree.set(spawn, Property::Anchored, PropertyValue::Bool(true)).unwrap();
    tree.set_parent(spawn, Some(ws)).unwrap();
    tree
}

fn container(tree: &InstanceTree, name: &str) -> Option<InstanceId> {
    Some(match name {
        "Workspace" => tree.workspace(),
        "ServerScriptService" => tree.service(ClassKind::ServerScriptService)?,
        "ReplicatedStorage" => tree.service(ClassKind::ReplicatedStorage)?,
        "ServerStorage" => tree.service(ClassKind::ServerStorage)?,
        "StarterGui" => tree.service(ClassKind::StarterGui)?,
        "StarterPack" => tree.service(ClassKind::StarterPack)?,
        "StarterPlayerScripts" | "ReplicatedFirst" => {
            tree.starter_scripts(ClassKind::StarterPlayerScripts)?
        }
        "StarterCharacterScripts" => tree.starter_scripts(ClassKind::StarterCharacterScripts)?,
        _ => return None,
    })
}

fn add_folder(tree: &mut InstanceTree, parent: InstanceId, dir: &Path) -> Result<(), String> {
    let mut entries: Vec<PathBuf> =
        std::fs::read_dir(dir).map_err(|e| e.to_string())?.map(|e| e.unwrap().path()).collect();
    entries.sort();
    for path in entries {
        let file = path.file_name().unwrap().to_string_lossy().into_owned();
        if path.is_dir() {
            let init = [
                "init.luau",
                "init.lua",
                "init.server.luau",
                "init.server.lua",
                "init.client.luau",
                "init.client.lua",
            ]
            .iter()
            .map(|n| path.join(n))
            .find(|p| p.is_file());
            let folder = match init {
                Some(init) => {
                    let kind = init.file_name().unwrap().to_string_lossy().into_owned();
                    add_script(tree, parent, &init, &kind, &file)?
                }
                None => {
                    let folder = tree.create(ClassKind::Folder, file).map_err(|e| e.to_string())?;
                    tree.set_parent(folder, Some(parent)).map_err(|e| e.to_string())?;
                    folder
                }
            };
            add_folder(tree, folder, &path)?;
            continue;
        }
        if file.starts_with("init.") {
            continue;
        }
        let Some(stem) = file.strip_suffix(".luau").or_else(|| file.strip_suffix(".lua")) else { continue };
        let name = stem.strip_suffix(".server").or_else(|| stem.strip_suffix(".client")).unwrap_or(stem);
        add_script(tree, parent, &path, &file, name)?;
    }
    Ok(())
}

fn add_script(
    tree: &mut InstanceTree,
    parent: InstanceId,
    path: &Path,
    file: &str,
    name: &str,
) -> Result<InstanceId, String> {
    let stem = file.strip_suffix(".luau").or_else(|| file.strip_suffix(".lua")).unwrap_or(file);
    let class = if stem.ends_with(".server") {
        ClassKind::Script
    } else if stem.ends_with(".client") {
        ClassKind::LocalScript
    } else {
        ClassKind::ModuleScript
    };
    let source = std::fs::read_to_string(path).map_err(|e| format!("{file}: {e}"))?;
    let script = tree.create(class, name).map_err(|e| e.to_string())?;
    tree.set(script, Property::Source, PropertyValue::String(source)).map_err(|e| e.to_string())?;
    tree.set_parent(script, Some(parent)).map_err(|e| e.to_string())?;
    Ok(script)
}

/// Starts `tree` as a solo game with a character, the way the editor's
/// Play button does, with every waiting thread run each step so the game
/// plays the same on a slow computer.
pub fn start(tree: InstanceTree) -> PlaySession {
    let mut session = PlaySession::start(Rc::new(RefCell::new(tree)), true).expect("the game starts");
    session.load_characters_now();
    session.runtime().set_steady(true);
    session
}

/// What playing a game for a while produced.
pub struct Played {
    pub log: Vec<LogEntry>,
    /// The longest single step.
    pub slowest_step: Duration,
}

impl Played {
    pub fn errors(&self) -> Vec<&str> {
        self.log.iter().filter(|l| l.level == LogLevel::Error).map(|l| l.text.as_str()).collect()
    }

    pub fn printed(&self, text: &str) -> bool {
        self.log.iter().any(|l| l.text.contains(text))
    }

    /// The whole log, one message a line, for failure messages.
    pub fn dump(&self) -> String {
        self.log
            .iter()
            .map(|l| format!("[{:>6.2} {:?}] {}", l.time, l.level, l.text))
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// Plays `session` for `seconds` of game time, walking the character in a
/// slow circle so touch, movement and camera code runs too.
pub fn play(session: &mut PlaySession, seconds: f32) -> Played {
    let mut log = Vec::new();
    let mut slowest_step = Duration::ZERO;
    let steps = (seconds / DT).ceil() as u32;
    for i in 0..steps {
        let angle = i as f32 * DT * 0.5;
        let input = CharacterInput {
            move_dir: Vec3::new(angle.cos(), 0.0, angle.sin()),
            ..CharacterInput::default()
        };
        let began = Instant::now();
        session.step(DT, input);
        slowest_step = slowest_step.max(began.elapsed());
        log.extend(session.take_log());
    }
    Played { log, slowest_step }
}

/// Plays a corpus game and checks it printed what it should, with no
/// script errors. Returns a description of what went wrong.
pub fn check_game(game: CorpusGame) -> Result<Played, String> {
    let mut session = start(game.tree.clone());
    let played = play(&mut session, game.seconds);
    session.stop();
    judge(game, played)
}

/// How much longer a game over a bad network may take, in seconds.
const LATE: f32 = 5.0;

fn printed_all(log: &[LogEntry], expect: &[String]) -> bool {
    expect.iter().all(|line| log.iter().any(|entry| entry.text.contains(line.as_str())))
}

/// Hosts a corpus game and plays it from a second computer that joins
/// through a pretend network in `weather`, in real time; checks the same
/// things as [`check_game`] (what either side printed counts) and that the
/// player stayed connected.
pub fn check_game_joined(game: CorpusGame, weather: Weather) -> Result<Played, String> {
    let mut host = PlaySession::host(Rc::new(RefCell::new(game.tree.clone())), 0, None, false)
        .map_err(|e| format!("{}: could not host: {e}", game.name))?;
    let port = host.host_address().unwrap().port();
    let proxy = Proxy::start(([127, 0, 0, 1], port).into(), weather, 7);
    let mut guest = PlaySession::join(Rc::new(RefCell::new(InstanceTree::new())), &proxy.address(), "Guest")
        .map_err(|e| format!("{}: could not join: {e}", game.name))?;
    let mut log = Vec::new();
    let mut slowest_step = Duration::ZERO;
    let began = Instant::now();
    let mut joined_at = None;
    let mut step = 0u32;
    loop {
        let due = began + Duration::from_secs_f32(step as f32 * DT);
        if let Some(wait) = due.checked_duration_since(Instant::now()) {
            std::thread::sleep(wait);
        }
        let angle = step as f32 * DT * 0.5;
        let input =
            CharacterInput { move_dir: Vec3::new(angle.cos(), 0.0, angle.sin()), ..Default::default() };
        let t = Instant::now();
        host.step(DT, CharacterInput::default());
        guest.step(DT, input);
        slowest_step = slowest_step.max(t.elapsed());
        log.extend(host.take_log());
        log.extend(guest.take_log());
        step += 1;
        if guest.disconnected() {
            log.push(LogEntry {
                time: began.elapsed().as_secs_f64(),
                level: LogLevel::Error,
                text: "disconnected".into(),
            });
            break;
        }
        let now = began.elapsed().as_secs_f32();
        if joined_at.is_none() && guest.joining().is_none() && guest.character().is_some() {
            joined_at = Some(now);
        }
        match joined_at {
            // Lost packets are sent again, which takes a while: a game that
            // hasn't printed everything yet gets a little longer.
            Some(at) if now - at >= game.seconds + LATE => break,
            Some(at) if now - at >= game.seconds && printed_all(&log, &game.expect) => break,
            None if now > 60.0 => {
                log.push(LogEntry {
                    time: f64::from(now),
                    level: LogLevel::Error,
                    text: "never joined".into(),
                });
                break;
            }
            _ => {}
        }
    }
    guest.stop();
    host.stop();
    judge(game, Played { log, slowest_step })
}

fn judge(game: CorpusGame, played: Played) -> Result<Played, String> {
    let CorpusGame { name, expect, errors_allowed, .. } = game;
    let mut problems = Vec::new();
    if !errors_allowed {
        for error in played.errors() {
            problems.push(format!("script error: {error}"));
        }
    }
    for line in &expect {
        if !played.printed(line) {
            problems.push(format!("never printed: {line}"));
        }
    }
    if problems.is_empty() {
        Ok(played)
    } else {
        Err(format!("{name}:\n  {}\n--- log ---\n{}", problems.join("\n  "), played.dump()))
    }
}
