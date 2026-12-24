//! `playlibre server`: the windowless part of the app.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use playlibre_engine::net::DEFAULT_PORT;
use playlibre_engine::{CharacterInput, LogLevel, PlaySession};
use playlibre_hub::{Announcer, HostKind, HubClient, Listing};
use playlibre_instance::place;
use playlibre_net::{HostTunnel, Identity, Network};

pub const HELP: &str = "\
PlayLibre: build, play and host games.

usage:
  playlibre [game.lrx]          open the app (or the editor on that game)
  playlibre server <game.lrx>   host a game with no window
  playlibre server --game <id>  host a published game (or starter:<name>) from
                               the Hub, with no window, as a community server
                               (the game's creator must let you host it)
                               Servers on the Hub must be linked to your
                               account: the first time, it prints a link code
                               to paste into the app under Create > Hosting,
                               where you agree to the hosting terms
      --port <n>               game port on this network (default 7420)
      --name <text>            name shown in Online (default: the file name)
      --no-hub                 don't list it on the Hub (join codes still work)
      --official               list it as an official server (the Hub's owners
                               must trust this server)
      --max-players <n>        players the list shows as the limit (0: none)
      --game-id <id>           put it on that game's server list (a published
                               game's id, or starter:<name>)
      --key <file>             the server's identity (default: next to the game)
      --web-port <n>           let players in web browsers in through the Hub,
                               which passes them on to this port (this
                               computer only; the Hub sets it for its servers)
      --udp-port <n>           take players on this UDP port (open it in the
                               firewall so they connect directly; without it
                               the router is asked to open one by UPnP,
                               NAT-PMP or PCP, and hole punching is tried)
      --stop-when-empty <s>    stop once nobody has been in it for s seconds
      --place <n>              host that place of the game (game.PlaceId)
      --access-code <code>     a server of its own: a private or reserved one
      --private-owner <id>     the player whose private server it is
  playlibre shapes <place>      save the shapes of the place's unions that the
                               file keeps only online into the assets folder
                               beside it (open the place again after)
      --key <file>             a file holding an API key that can
                               read the game's assets
      --list                   only list the asset numbers that are missing
  playlibre test <game>         play a game with no window and show where the
                               time goes (a place file or starter:<name>)
      --join                   play it joined to a host on this computer
      --net <weather>          joined over a bad network: stormy, awful or
                               <ms>/<jitter ms>/<loss %>
      --seconds <n>            how long to play (default 60)
      --players <n>            that many pretend players join, play at random
                               and lose their connections; checks that they
                               all see the host's world
      --steady                 with --players: nobody drops out or leaves
      --seed <n>               with --players: another run of the dice
  playlibre bench <game>        play a game in a window and measure the frame
                               rate at each graphics level, saved as bench.txt
                               in the logs folder
      --levels <list>          only these levels, such as 1,6,10
      --seconds <n>            how long each level is measured, twice (default 8)
      --warm <n>               how long to play before measuring (default 60)
      --settle <n>             how long to wait after a change of level (default 3)
      --size <w>x<h>           a window of this size instead of the whole screen
      --press <letter>         tap this key first, to pick one of the game's views
      --editor                 play as the editor's Play button does
      --out <file>             where to save the report
  playlibre help                show this
";

/// Handles `server`, `shapes`, `test` and `help`. Returns `false` when the arguments
/// are for the editor.
pub fn dispatch(args: &[String]) -> bool {
    let result = match args.first().map(String::as_str) {
        Some("server") => server(&args[1..]),
        Some("starters") => starters(),
        Some("shapes") => crate::union_shapes::run(&args[1..]),
        Some("test") => crate::game_test::run(&args[1..]),
        Some("help" | "--help" | "-h") => {
            print!("{HELP}");
            Ok(())
        }
        _ => return false,
    };
    if let Err(e) = result {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
    true
}

/// Pulls `--flag value` pairs and bare flags out of `args`.
pub(crate) struct Flags {
    pub(crate) rest: Vec<String>,
    pairs: Vec<(String, String)>,
    bare: Vec<String>,
}

impl Flags {
    pub(crate) fn parse(args: &[String], with_value: &[&str]) -> Result<Self, String> {
        let mut flags = Flags { rest: Vec::new(), pairs: Vec::new(), bare: Vec::new() };
        let mut i = 0;
        while i < args.len() {
            let arg = &args[i];
            if with_value.contains(&arg.as_str()) {
                let value = args.get(i + 1).ok_or(format!("{arg} needs a value"))?;
                flags.pairs.push((arg.clone(), value.clone()));
                i += 2;
            } else if arg.starts_with("--") {
                flags.bare.push(arg.clone());
                i += 1;
            } else {
                flags.rest.push(arg.clone());
                i += 1;
            }
        }
        Ok(flags)
    }

    pub(crate) fn get(&self, name: &str) -> Option<&str> {
        self.pairs.iter().rev().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }

    pub(crate) fn has(&self, name: &str) -> bool {
        self.bare.iter().any(|b| b == name)
    }

    fn number<T: std::str::FromStr>(&self, name: &str, default: T) -> Result<T, String> {
        self.get(name)
            .map_or(Ok(default), |v| v.parse().map_err(|_| format!("{name} needs a number, not {v}")))
    }
}

/// Where the app keeps its settings and data.
pub fn data_dir() -> PathBuf {
    static DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        let dir = settings_dir("PlayLibre", "playlibre");
        move_old(&settings_dir("Libroxel", "libroxel"), &dir);
        dir
    })
    .clone()
}

fn settings_dir(windows: &str, unix: &str) -> PathBuf {
    std::env::var_os("APPDATA")
        .map(|d| PathBuf::from(d).join(windows))
        .or_else(|| std::env::var_os("XDG_CONFIG_HOME").map(|d| PathBuf::from(d).join(unix)))
        .or_else(|| std::env::var_os("HOME").map(|d| PathBuf::from(d).join(".config").join(unix)))
        .unwrap_or_else(|| PathBuf::from(format!(".{unix}")))
}

pub(crate) fn move_old(old: &std::path::Path, new: &std::path::Path) {
    if !new.exists() && old.is_dir() {
        let _ = std::fs::rename(old, new);
    }
}

fn server(args: &[String]) -> Result<(), String> {
    let flags = Flags::parse(
        args,
        &[
            "--port",
            "--name",
            "--max-players",
            "--game-id",
            "--game",
            "--key",
            "--udp-port",
            "--web-port",
            "--stop-when-empty",
            "--place",
            "--access-code",
            "--private-owner",
        ],
    )?;
    let hub = if flags.has("--no-hub") { HubUse::None } else { HubUse::usual() };
    #[cfg(feature = "app")]
    if let HubUse::At(address) = &hub {
        crate::stats::server_crash(address, crate::report::take_crash());
    }
    crate::hub_assets::start(&match &hub {
        HubUse::At(address) => address.clone(),
        HubUse::None => playlibre_hub::hub_address(),
    });
    let place_id: Option<i64> =
        flags.get("--place").map(|p| p.parse()).transpose().map_err(|_| "--place needs a number")?;
    let stop = AtomicBool::new(false);
    loop {
        match serve_once(&flags, &hub, place_id, &stop)? {
            Ended::Stopped => return Ok(()),
            Ended::Updated => println!("Starting again with the new version…"),
        }
    }
}

/// Hosts the game once, until it stops or a new version of it is out.
fn serve_once(
    flags: &Flags,
    hub: &HubUse,
    place_id: Option<i64>,
    stop: &AtomicBool,
) -> Result<Ended, String> {
    let hub = hub.clone();
    let mut game_identity = None;
    let mut game_version = None;
    let (game, text, key, game_id) = match (flags.rest.first(), flags.get("--game")) {
        (Some(path), _) => {
            let text = std::fs::read_to_string(path).map_err(|e| format!("could not read {path}: {e}"))?;
            let game = Path::new(path)
                .file_stem()
                .map_or("Untitled game".into(), |s| s.to_string_lossy().into_owned());
            let key = Path::new(path).with_file_name("server-identity.key");
            if let HubUse::At(address) = &hub
                && !flags.has("--official")
            {
                let key = flags.get("--key").map_or_else(|| key.clone(), PathBuf::from);
                let identity = Identity::load_or_create(&key)
                    .map_err(|e| format!("could not load {}: {e}", key.display()))?;
                link(address, &identity, stop)?;
            }
            (game, text, key, flags.get("--game-id"))
        }
        (None, Some(id)) => {
            let key =
                flags.get("--key").map_or_else(|| data_dir().join("server-identity.key"), PathBuf::from);
            let identity = Identity::load_or_create(&key)
                .map_err(|e| format!("could not load {}: {e}", key.display()))?;
            if let HubUse::At(address) = &hub
                && !flags.has("--official")
            {
                link(address, &identity, stop)?;
            }
            let (game, text, who, version) = game_by_id(id, place_id, &hub, &identity)?;
            game_version = version;
            game_identity = Some(playlibre_script::GameIdentity {
                job_id: identity.player_id(),
                private_server_id: flags.get("--access-code").unwrap_or_default().to_owned(),
                private_server_owner_id: flags
                    .get("--private-owner")
                    .map_or(0, |owner| hub_client(&hub).user_id_or_first(owner)),
                ..who
            });
            (game, text, key, Some(id))
        }
        (None, None) => return Err("usage: playlibre server <game.lrx> (see playlibre help)".into()),
    };
    let stop_when_empty: u64 = flags.number("--stop-when-empty", 0)?;
    let settings = ServerSettings {
        name: flags.get("--name").map_or_else(|| game.clone(), str::to_owned),
        game,
        text,
        key: flags.get("--key").map_or(key, PathBuf::from),
        port: flags.number("--port", DEFAULT_PORT)?,
        hub,
        official: flags.has("--official"),
        max_players: flags.number("--max-players", 0u32)?,
        game_id: game_id.map(str::to_owned),
        udp_port: flags
            .get("--udp-port")
            .map(|p| p.parse())
            .transpose()
            .map_err(|_| "--udp-port needs a number")?,
        web_port: flags
            .get("--web-port")
            .map(|p| p.parse())
            .transpose()
            .map_err(|_| "--web-port needs a number")?,
        stop_when_empty: (stop_when_empty > 0).then(|| Duration::from_secs(stop_when_empty)),
        identity: game_identity,
        game_version,
    };
    if settings.stop_when_empty.is_some() {
        // A server that comes and goes: if the computer runs short of
        // memory, stop one of these before anything else.
        let _ = std::fs::write("/proc/self/oom_score_adj", "500");
    }
    run(settings, &mut |line| println!("{line}"), stop)
}

fn link(address: &str, identity: &Identity, stop: &AtomicBool) -> Result<(), String> {
    let host = crate::hosting::wait_until_linked(
        &HubClient::new(address),
        identity,
        &mut |line| println!("{line}"),
        stop,
    )?;
    println!("This server is linked to {host}.");
    Ok(())
}

/// Why a server stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ended {
    /// It was asked to, or nobody played for a while.
    Stopped,
    /// A new version of its game is out: start it again with that.
    Updated,
}

fn starters() -> Result<(), String> {
    let games = crate::starter_games::STARTER_GAMES
        .iter()
        .map(|game| {
            let place =
                place::save(&(game.build)()).map_err(|e| format!("could not save {}: {e}", game.name))?;
            Ok(playlibre_hub::StarterPlace {
                name: game.name.to_owned(),
                about: game.about.to_owned(),
                symbol: game.symbol.to_owned(),
                place,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    println!("{}", playlibre_instance::serde_json::to_string(&games).map_err(|e| e.to_string())?);
    Ok(())
}

/// The Hub this server uses, or the usual one.
fn hub_client(hub: &HubUse) -> HubClient {
    match hub {
        HubUse::At(address) => HubClient::new(address),
        HubUse::None => HubClient::new(&playlibre_hub::hub_address()),
    }
}

/// A game's title and saved place by its id: a starter game, or a published
/// one fetched from the Hub (its start place, or `place`), and which game
/// and place it is for its scripts.
fn game_by_id(
    id: &str,
    place: Option<i64>,
    hub: &HubUse,
    identity: &Identity,
) -> Result<(String, String, playlibre_script::GameIdentity, Option<i64>), String> {
    // From the Hub even when this server isn't listed on it.
    let client = hub_client(hub);
    if let Some(name) = id.strip_prefix("starter:") {
        if let Ok(text) = client.official_place(name) {
            return Ok((name.to_owned(), text, Default::default(), None));
        }
        let game = crate::starter_games::starter(name).ok_or(format!("there is no starter game {name}"))?;
        let text = place::save(&(game.build)()).map_err(|e| format!("could not save {name}: {e}"))?;
        return Ok((game.name.to_owned(), text, Default::default(), None));
    }
    let info = client.game(id)?;
    let places = client.places(id).unwrap_or_default();
    let start = places.iter().find(|p| p.start).map_or(0, |p| p.place_id);
    let creator_id = info.author_id.as_deref().map_or(0, |author| client.user_id_or_first(author));
    let who = |place_id| playlibre_script::GameIdentity {
        game_id: info.number.map_or(0, |n| n as i64),
        place_id,
        creator_id,
        ..Default::default()
    };
    match place.filter(|p| *p != start) {
        Some(place) => {
            let for_id = playlibre_hub::place_download_id(place);
            let proof =
                playlibre_hub::DownloadProof::new(&for_id, identity.player_id(), |m| identity.sign(m));
            let text = client.download_place(place, Some(&proof))?;
            Ok((info.title.clone(), text, who(place), Some(i64::from(info.version))))
        }
        None => {
            let proof = playlibre_hub::DownloadProof::new(id, identity.player_id(), |m| identity.sign(m));
            let text = client.download(id, Some(&proof))?;
            Ok((info.title.clone(), text, who(start), Some(i64::from(info.version))))
        }
    }
}

pub(crate) fn log_access(
    address: String,
    owner: Option<String>,
    game_id: Option<String>,
) -> playlibre_engine::net::LogAccess {
    use std::collections::HashMap;
    use std::sync::Mutex;
    let owner = Arc::new(Mutex::new(owner));
    if let Some(id) = game_id.filter(|id| !id.starts_with("starter:")) {
        let (owner, address) = (owner.clone(), address.clone());
        std::thread::spawn(move || {
            let author = HubClient::new(&address).game(&id).ok().and_then(|g| g.author_id);
            *owner.lock().unwrap() = author;
        });
    }
    let admins: Arc<Mutex<HashMap<String, bool>>> = Arc::default();
    Box::new(move |account: &str| {
        if owner.lock().unwrap().as_deref() == Some(account) {
            return true;
        }
        let mut known = admins.lock().unwrap();
        if let Some(admin) = known.get(account) {
            return *admin;
        }
        known.insert(account.to_owned(), false);
        let (admins, address, account) = (admins.clone(), address.clone(), account.to_owned());
        std::thread::spawn(move || {
            let admin = HubClient::new(&address).profile(&account).ok().flatten().is_some_and(|p| p.admin);
            admins.lock().unwrap().insert(account, admin);
        });
        false
    })
}

/// Reserves a server's code from `ReserveServer` on the Hub, so only the
/// players the game sends there get in.
pub(crate) fn reserve(hub: &HubClient, identity: &Identity, game_id: &str, code: String) {
    let server_id = identity.player_id();
    let signature = identity.sign(&playlibre_hub::reserve_message(&server_id, game_id, &code));
    let request = playlibre_hub::ReserveRequest { server_id, game_id: game_id.to_owned(), code, signature };
    let hub = hub.clone();
    std::thread::spawn(move || {
        if let Err(e) = hub.reserve(&request) {
            eprintln!("could not reserve a server: {e}");
        }
    });
}

/// Whether a server lists itself on the Hub.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HubUse {
    At(String),
    None,
}

impl HubUse {
    /// The Hub: [`playlibre_hub::hub_address`].
    pub fn usual() -> Self {
        HubUse::At(playlibre_hub::hub_address())
    }
}

/// Everything a server needs to know to start.
#[derive(Debug, Clone)]
pub struct ServerSettings {
    /// The game's name, as Browse shows it.
    pub game: String,
    /// The server's name in Browse.
    pub name: String,
    /// The saved place to host.
    pub text: String,
    /// Where the server keeps its identity, so its join code stays the same.
    pub key: PathBuf,
    pub port: u16,
    pub hub: HubUse,
    pub official: bool,
    pub max_players: u32,
    /// Which game it is, so it shows on that game's server list (a
    /// published game's id, or `starter:<name>`).
    pub game_id: Option<String>,
    /// The UDP port players reach it on; `None` picks any free one.
    pub udp_port: Option<u16>,
    /// The port on this computer the Hub passes players in web browsers
    /// to (see `playlibre_net::WebDoor`); `None` for no web players.
    pub web_port: Option<u16>,
    /// Stop once nobody has been in it for this long.
    pub stop_when_empty: Option<Duration>,
    /// Which game, place and server it is, for `game.PlaceId` and the like.
    pub identity: Option<playlibre_script::GameIdentity>,
    /// The version of the published game it runs; servers players host
    /// must run the current one, and start again when a new one is out.
    pub game_version: Option<i64>,
}

/// Hosts a game with no window until `stop` is set, telling `say` what happens.
pub fn run(
    settings: ServerSettings,
    say: &mut dyn FnMut(String),
    stop: &AtomicBool,
) -> Result<Ended, String> {
    let ServerSettings {
        game,
        name,
        text,
        key,
        port,
        hub,
        official,
        max_players,
        game_id,
        udp_port,
        web_port,
        stop_when_empty,
        identity: game_identity,
        game_version,
    } = settings;
    let (tree, report) = place::load(&text).map_err(|e| format!("could not load {game}: {e}"))?;
    for warning in report.warnings {
        say(format!("warning: {warning}"));
    }
    let identity =
        Identity::load_or_create(&key).map_err(|e| format!("could not load {}: {e}", key.display()))?;
    // A game's saved data lives on the Hub, so players keep their progress
    // from one server to the next.
    let mut saved = match (&hub, &game_id) {
        (HubUse::At(address), Some(id)) => {
            match crate::saved_data::SavedOnHub::start(HubClient::new(address), identity.clone(), id) {
                Ok(saved) => {
                    say("Saved data is kept on the Hub.".into());
                    Some(saved)
                }
                Err(e) => {
                    say(format!("Saved data lasts only while this server runs: {e}"));
                    None
                }
            }
        }
        _ => None,
    };
    let start_data = saved.as_ref().map(|s| s.start_json());
    playlibre_engine::session::set_next_game_identity(game_identity);
    let mut session = PlaySession::host(Rc::new(RefCell::new(tree)), port, start_data.as_deref(), false)?;
    // Messages and memory stores reach the game's other servers through the Hub.
    let mut shared = match (&hub, &game_id) {
        (HubUse::At(address), Some(id)) => {
            match crate::shared_on_hub::SharedOnHub::start(HubClient::new(address), identity.clone(), id) {
                Ok(shared) => {
                    session.link_bus();
                    say("Messages and memory stores are shared with the game's other servers.".into());
                    Some(shared)
                }
                Err(e) => {
                    say(format!("Messages and memory stores stay on this server: {e}"));
                    None
                }
            }
        }
        _ => None,
    };
    let mut passes = match (&hub, &game_id) {
        (HubUse::At(address), Some(id)) => crate::game_passes::HostPasses::new(HubClient::new(address), id)
            .map(|p| p.with_identity(Some(identity.clone()))),
        _ => None,
    };
    let mut lookups = match &hub {
        HubUse::At(address) => Some(crate::hub_lookups::Lookups::new(HubClient::new(address))),
        HubUse::None => None,
    };
    // Web requests from server scripts, for games that allow them.
    let mut web = crate::web_requests::WebRequests::new(&match &hub {
        HubUse::At(address) => address.clone(),
        HubUse::None => playlibre_hub::hub_address(),
    });
    // Port 0 picks a free one: the tunnel needs the one it got.
    let port = session.host_address().map_or(port, |a| a.port());
    let tunnel = HostTunnel::start_on(&identity, Network::Internet, port, udp_port)?;
    // Players who come through it are known by their keys.
    session.set_guest_lookup(Box::new(tunnel.guest_lookup()));
    if let HubUse::At(address) = &hub {
        session.set_user_id_lookup(crate::hub_lookups::user_ids(HubClient::new(address)));
    }
    // Players in web browsers come through the Hub, to a door of their own.
    let _web_door = match web_port {
        Some(web_port) => {
            let door = tunnel.open_web_door(&identity, port, web_port)?;
            say(format!(
                "Players in web browsers come in through the Hub (port {web_port} on this computer)."
            ));
            Some(door)
        }
        None => None,
    };
    let address = match &hub {
        HubUse::At(address) => address.clone(),
        HubUse::None => playlibre_hub::hub_address(),
    };
    session.set_log_access(log_access(address, None, game_id.clone()));
    say(format!("Hosting {game} on port {port}. Getting a join code…"));

    let hub = match hub {
        HubUse::None => None,
        HubUse::At(address) => Some(HubClient::new(&address)),
    };
    let kind = if official { HostKind::Official } else { HostKind::Community };
    if official {
        say(format!(
            "This server's id is {}. A Hub owner running `playlibre-hub owner add <that id>` on the Hub's server lets it list as Official.",
            identity.player_id()
        ));
    }
    // Signed with the server's own key, so the Hub knows which server it is.
    let signer = identity.clone();
    let host = playlibre_hub::HostSigner {
        player_id: identity.player_id(),
        sign: Arc::new(move |message: &[u8]| signer.sign(message)),
    };
    let reserve_on = hub.clone().zip(game_id.clone());
    let announcer = hub.map(|hub| {
        Announcer::start_signed(
            hub,
            identity.player_id(),
            Listing {
                name,
                game,
                code: None,
                players: 0,
                max_players,
                kind,
                game_id,
                game_version,
                reachable: None,
            },
            Some(host),
        )
    });

    let frame = Duration::from_secs_f64(1.0 / 60.0);
    let mut next = Instant::now();
    let mut last = Instant::now() - frame;
    let mut announced = false;
    let mut hub_said = None;
    let mut empty_since = Instant::now();
    let mut ended = Ended::Stopped;
    // Whether players elsewhere can reach it: checked once it has a code,
    // and again every so often (routers forget opened ports).
    let reach: Arc<std::sync::Mutex<Option<playlibre_net::Reachability>>> = Arc::default();
    let mut reach_checked: Option<Instant> = None;
    let mut reach_said = None;
    let mut update_seen: Option<(i64, Instant)> = None;
    while !stop.load(Ordering::Relaxed) {
        // A crash inside one step ends this server tidily (its listing is
        // taken down and the reason said), not with a bare panic.
        let now = Instant::now();
        let dt = now.duration_since(last).as_secs_f32().min(0.25);
        last = now;
        let stepped = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            session.step(dt, CharacterInput::default())
        }));
        if let Err(why) = stepped {
            let why = why
                .downcast_ref::<&str>()
                .map(|s| s.to_string())
                .or_else(|| why.downcast_ref::<String>().cloned())
                .unwrap_or_default();
            return Err(format!("the game stopped after an error: {why}"));
        }
        if session.joined_count() > 0 {
            empty_since = Instant::now();
        } else if let Some(wait) = stop_when_empty
            && empty_since.elapsed() >= wait
        {
            say(format!("Nobody has played for {} seconds; stopping.", wait.as_secs()));
            break;
        }
        if !announced {
            if let Some(code) = tunnel.code() {
                say(format!("Join code (paste it into Join, or find this server in Browse):\n\n{code}\n"));
                if let Some(announcer) = &announcer {
                    announcer.update(|l| l.code = Some(code));
                }
                announced = true;
            } else if let Some(error) = tunnel.error() {
                say(format!("No join code, so only this network can join: {error}"));
                announced = true;
            }
        }
        if let Some(code) = tunnel.code()
            && reach_checked.is_none_or(|at| at.elapsed() > Duration::from_secs(15 * 60))
        {
            reach_checked = Some(Instant::now());
            let reach = reach.clone();
            std::thread::spawn(move || {
                let found = playlibre_net::check_reachable(&code);
                *reach.lock().unwrap() = Some(found);
            });
        }
        let found = reach.lock().unwrap().clone();
        if let Some(found) = found
            && reach_said.as_ref() != Some(&found)
        {
            say(found.describe());
            if let Some(announcer) = &announcer {
                announcer.update(|l| l.reachable = Some(found.reachable()));
            }
            reach_said = Some(found);
        }
        if let Some(answer) = announcer.as_ref().and_then(Announcer::answer) {
            match answer {
                Err((410, why)) => return Err(why),
                Ok(answer) => {
                    if let (Some(current), Some(ours)) = (answer.game_version, game_version)
                        && current > ours
                    {
                        let since = match update_seen {
                            Some((v, at)) if v == current => at,
                            _ => {
                                say(format!(
                                    "Version {current} of the game is out (this server runs {ours}). It is hidden \
                                     from the list and starts again with it once its players leave, or in 5 minutes."
                                ));
                                update_seen = Some((current, Instant::now()));
                                Instant::now()
                            }
                        };
                        if session.joined_count() == 0 || since.elapsed() > Duration::from_secs(300) {
                            ended = Ended::Updated;
                            break;
                        }
                    }
                }
                Err(_) => {}
            }
        }
        if let Some(announcer) = &announcer {
            let players = session.joined_count() as u32;
            announcer.update(|l| l.players = players);
            let said = announcer.status();
            if said != hub_said {
                if let Some(said) = &said {
                    say(format!("Hub: {said}"));
                }
                hub_said = said;
            }
        }
        for code in session.take_reserved() {
            if let Some((hub, game_id)) = &reserve_on {
                reserve(hub, &identity, game_id, code);
            }
        }
        if let Some(passes) = passes.as_mut() {
            passes.tick(&mut session, None);
        }
        if let Some(lookups) = lookups.as_mut() {
            lookups.tick(&mut session, None);
        }
        web.tick(&session);
        if let Some(said) = saved.as_mut().and_then(|s| s.tick(&session)) {
            say(said);
        }
        if let Some(said) = shared.as_mut().and_then(|s| s.tick(&mut session)) {
            say(said);
        }
        for line in session.take_log() {
            let level = match line.level {
                LogLevel::Info => "",
                LogLevel::Warn => "warning: ",
                LogLevel::Error => "error: ",
            };
            say(format!("[{:8.2}] {level}{}", line.time, line.text));
        }
        next += frame;
        let now = Instant::now();
        if next > now {
            std::thread::sleep(next - now);
        } else {
            next = now;
        }
    }
    // Everyone leaves (where games save), then the last changes go to the Hub.
    session.stop();
    if let Some(saved) = saved.as_mut()
        && let Err(e) = saved.finish(&session)
    {
        say(format!("Could not save the last data on the Hub: {e}"));
    }
    say("Server stopped.".into());
    Ok(ended)
}
