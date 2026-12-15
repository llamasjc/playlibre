//! Hosting published games as community servers: linking a server
//! computer to the host's account, and running a server from the app.
//!
//! A server has an identity of its own (not the player's), linked once to
//! the account of whoever runs it. On a computer with no screen, `playlibre
//! server --game <id>` prints a link code to paste into the app (Create, then
//! Hosting); the app's own Host server button links its server for you.
//! Either way the server then runs as `playlibre server`, so the app's
//! servers are the very same as the ones on a rented computer.

#[cfg(feature = "app")]
use std::io::BufRead;
use std::path::PathBuf;
#[cfg(feature = "app")]
use std::process::{Child, Command, Stdio};
#[cfg(feature = "app")]
use std::sync::{Arc, Mutex};
use std::time::Duration;
#[cfg(feature = "app")]
use std::time::Instant;

#[cfg(feature = "app")]
use bevy_egui::egui::{self, RichText};

use playlibre_hub::{HostKeyChange, HubClient};
use playlibre_net::Identity;

/// The identity of the server the app runs for this player.
pub fn app_server_key() -> PathBuf {
    crate::server::data_dir().join("host-server.key")
}

/// The code to paste into the app to link the server with `identity`.
pub fn link_code(identity: &Identity) -> String {
    let key = identity.player_id();
    playlibre_hub::link_code(&key, &identity.sign(&playlibre_hub::server_link_message(&key)))
}

/// Links the server computer whose link code is `code` to `me`'s account
/// (or unlinks it, with `link` false: then `code` may be just its key).
pub fn change_link(client: &HubClient, me: &Identity, code: &str, link: bool) -> Result<(), String> {
    let (server_key, server_signature) = match playlibre_hub::parse_link_code(code) {
        Some(found) => found,
        None if !link => (code.trim().to_owned(), String::new()),
        None => return Err("that isn't a link code; copy the whole line the server printed".into()),
    };
    let mut change = HostKeyChange {
        host_id: me.player_id(),
        server_key,
        server_signature,
        link,
        time: playlibre_hub::hub_now_ms(),
        // Only ever sent once the host ticked that they agree.
        terms: playlibre_hub::HOST_TERMS_VERSION,
        signature: String::new(),
    };
    change.signature = me.sign(&playlibre_hub::host_key_message(&change));
    client.change_host_key(&change)
}

/// Waits until the server with `identity` is linked to an account, telling
/// the host how to link it. Returns the account's name (or id).
pub fn wait_until_linked(
    client: &HubClient,
    identity: &Identity,
    say: &mut dyn FnMut(String),
    stop: &std::sync::atomic::AtomicBool,
) -> Result<String, String> {
    let mut told = false;
    loop {
        match client.key_owner(&identity.player_id()) {
            Ok(owner) if owner.host_id.is_some() => {
                return Ok(owner.host.or(owner.host_id).unwrap_or_default());
            }
            Ok(_) if !told => {
                say(format!(
                    "This server isn't linked to a PlayLibre account yet. In the PlayLibre app, open Create, \
                     then Hosting, press Link a server computer and paste this link code:\n\n{}\n\n\
                     Waiting for it to be linked…",
                    link_code(identity)
                ));
                told = true;
            }
            Ok(_) => {}
            Err(e) if !told => say(format!("Couldn't ask the Hub who runs this server ({e}); trying again…")),
            Err(_) => {}
        }
        for _ in 0..50 {
            if stop.load(std::sync::atomic::Ordering::Relaxed) {
                return Err("stopped".into());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

/// Whether this computer can run servers from the app (phones and browsers
/// can't start another copy of the app in the background).
#[cfg(feature = "app")]
pub const CAN_HOST: bool = !cfg!(any(target_os = "android", target_os = "ios", target_arch = "wasm32"));

/// A community server the app started for this player, running as a
/// separate `playlibre server` so it keeps going while they play.
#[cfg(feature = "app")]
pub struct HostedServer {
    pub game_id: String,
    pub title: String,
    child: Option<Child>,
    lines: Arc<Mutex<Vec<String>>>,
    started: Instant,
}

/// How many lines of what the server says the app keeps.
#[cfg(feature = "app")]
const KEEP_LINES: usize = 400;

#[cfg(feature = "app")]
impl HostedServer {
    /// Links the app's server to `me` if it isn't yet, then starts it.
    pub fn start(
        client: &HubClient,
        me: &Identity,
        game_id: &str,
        title: &str,
        name: &str,
        max_players: u32,
    ) -> Result<Self, String> {
        let key = app_server_key();
        let server =
            Identity::load_or_create(&key).map_err(|e| format!("could not load {}: {e}", key.display()))?;
        let linked = client.key_owner(&server.player_id())?;
        if linked.host_id.as_deref() != Some(me.player_id().as_str()) {
            if linked.host_id.is_some() {
                // Linked to an account this computer used before: unlinking
                // needs that account, so start with a new server identity.
                let _ = std::fs::remove_file(&key);
                let server = Identity::load_or_create(&key)
                    .map_err(|e| format!("could not load {}: {e}", key.display()))?;
                change_link(client, me, &link_code(&server), true)?;
            } else {
                change_link(client, me, &link_code(&server), true)?;
            }
        }
        let program = std::env::current_exe().map_err(|e| format!("could not find the app: {e}"))?;
        let mut command = Command::new(program);
        command
            .arg("server")
            .arg("--game")
            .arg(game_id)
            .arg("--key")
            .arg(&key)
            .arg("--name")
            .arg(name)
            .arg("--max-players")
            .arg(max_players.to_string())
            .env("PLAYLIBRE_HUB", client.url())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // No console window of its own.
            command.creation_flags(0x0800_0000);
        }
        let mut child = command.spawn().map_err(|e| format!("could not start the server: {e}"))?;
        let lines: Arc<Mutex<Vec<String>>> = Arc::default();
        for out in [
            child.stdout.take().map(|o| Box::new(o) as Box<dyn std::io::Read + Send>),
            child.stderr.take().map(|o| Box::new(o) as Box<dyn std::io::Read + Send>),
        ]
        .into_iter()
        .flatten()
        {
            let lines = lines.clone();
            std::thread::spawn(move || {
                for line in std::io::BufReader::new(out).lines().map_while(Result::ok) {
                    let mut kept = lines.lock().unwrap();
                    kept.push(line);
                    if kept.len() > KEEP_LINES {
                        let extra = kept.len() - KEEP_LINES;
                        kept.drain(..extra);
                    }
                }
            });
        }
        Ok(Self {
            game_id: game_id.to_owned(),
            title: title.to_owned(),
            child: Some(child),
            lines,
            started: Instant::now(),
        })
    }

    /// What the server said, oldest first.
    pub fn lines(&self) -> Vec<String> {
        self.lines.lock().unwrap().clone()
    }

    /// Its join code, once it has one.
    pub fn code(&self) -> Option<String> {
        self.lines.lock().unwrap().iter().rev().find_map(|l| {
            let l = l.trim();
            playlibre_net::is_join_code(l).then(|| l.to_owned())
        })
    }

    /// Whether it is still running, and if not, how it ended.
    pub fn running(&mut self) -> Result<bool, String> {
        match self.child.as_mut().map(Child::try_wait) {
            Some(Ok(None)) => Ok(true),
            Some(Ok(Some(status))) if status.success() => Ok(false),
            Some(Ok(Some(_))) => Err(self
                .lines()
                .iter()
                .rev()
                .find_map(|l| l.strip_prefix("error: ").map(str::to_owned))
                .unwrap_or_else(|| "the server stopped".to_owned())),
            Some(Err(e)) => Err(e.to_string()),
            None => Ok(false),
        }
    }

    pub fn uptime(&self) -> Duration {
        self.started.elapsed()
    }

    /// Stops the server (players are told it is shutting down).
    pub fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

#[cfg(feature = "app")]
impl Drop for HostedServer {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Where the hosting terms are.
#[cfg(feature = "app")]
pub const TERMS_URL: &str = "https://playlibre.net/hosting-terms";

#[cfg(feature = "app")]
type Slot<T> = Arc<Mutex<Option<Result<T, String>>>>;

/// Hosting, as the app keeps it between frames: what this player may host,
/// and the server they run from the app.
#[cfg(feature = "app")]
#[derive(Default)]
pub struct Host {
    info: Option<playlibre_hub::Hosting>,
    info_slot: Slot<playlibre_hub::Hosting>,
    asked: Option<Instant>,
    pub server: Option<HostedServer>,
    starting: Slot<HostedServer>,
    busy: bool,
    pub status: Option<Result<String, String>>,
    /// The host agreed to the hosting terms on this computer.
    agreed: bool,
    name: String,
    max_players: u32,
    show_log: bool,
    link_code: String,
    done: Slot<String>,
}

#[cfg(feature = "app")]
impl Host {
    /// Asks the Hub again what this player may host (at most every 30
    /// seconds unless `now`).
    pub fn refresh(&mut self, client: &HubClient, now: bool) {
        if !now && self.asked.is_some_and(|at| at.elapsed() < Duration::from_secs(30)) {
            return;
        }
        let Ok(me) = crate::identity() else { return };
        self.asked = Some(Instant::now());
        let (client, out) = (client.clone(), self.info_slot.clone());
        std::thread::spawn(move || {
            *out.lock().unwrap() = Some(client.hosting(&me.player_id()));
        });
    }

    fn take(&mut self) {
        if let Some(Ok(info)) = self.info_slot.lock().unwrap().take() {
            self.info = Some(info);
        }
        if let Some(result) = self.starting.lock().unwrap().take() {
            self.busy = false;
            match result {
                Ok(server) => {
                    self.server = Some(server);
                    self.status = None;
                }
                Err(e) => self.status = Some(Err(e)),
            }
        }
        if let Some(result) = self.done.lock().unwrap().take() {
            self.busy = false;
            if result.is_ok() {
                self.link_code.clear();
                self.asked = None;
            }
            self.status = Some(result);
        }
        if let Some(server) = self.server.as_mut() {
            match server.running() {
                Ok(true) => {}
                Ok(false) => {
                    self.status = Some(Ok("Your server stopped.".into()));
                    self.server = None;
                }
                Err(why) => {
                    self.status = Some(Err(why));
                    self.server = None;
                }
            }
        }
    }

    /// Whether this player may host `game_id` (once the Hub has said).
    pub fn may_host(&self, game_id: &str) -> Option<&playlibre_hub::HostableGame> {
        self.info.as_ref()?.games.iter().find(|g| g.game_id == game_id)
    }

    /// The Host server part of a game's page. Returns a join code when the
    /// player asks to join their own server.
    pub fn game_ui(
        &mut self,
        ui: &mut egui::Ui,
        client: &HubClient,
        game_id: &str,
        title: &str,
        player: &str,
    ) -> Option<String> {
        use crate::i18n::{t, tf};
        use crate::theme::{self, icon};
        self.take();
        self.refresh(client, false);
        let mut join = None;
        let running_here = self.server.as_ref().is_some_and(|s| s.game_id == game_id);
        let game = self.may_host(game_id).cloned()?;
        if !CAN_HOST {
            return None;
        }
        ui.add_space(14.0);
        theme::panel().show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(RichText::new(format!("{} {}", icon::BROADCAST, t("Host a community server"))).strong());
            if let Some(why) = self.info.as_ref().and_then(|i| i.banned.clone()) {
                theme::status(ui, theme::RED, &why);
                return;
            }
            if running_here {
                let server = self.server.as_ref().expect("running");
                let lines = server.lines();
                let code = server.code();
                let state = lines
                    .iter()
                    .rev()
                    .find(|l| !l.trim().is_empty() && !playlibre_net::is_join_code(l.trim()))
                    .cloned()
                    .unwrap_or_else(|| t("Starting…").to_owned());
                ui.label(RichText::new(state).small());
                ui.horizontal_wrapped(|ui| {
                    if let Some(code) = code {
                        if ui.button(format!("{} {}", icon::SIGN_IN, t("Join your server"))).clicked() {
                            join = Some(code.clone());
                        }
                        if ui.button(format!("{} {}", icon::COPY, t("Copy join code"))).clicked() {
                            ui.ctx().copy_text(code);
                        }
                    } else {
                        ui.spinner();
                    }
                    if ui.button(format!("{} {}", icon::STOP, t("Stop server"))).clicked() {
                        if let Some(mut server) = self.server.take() {
                            server.stop();
                        }
                        self.status = Some(Ok(t("Your server stopped.").to_owned()));
                    }
                    ui.toggle_value(&mut self.show_log, t("Log"));
                });
                if self.show_log {
                    egui::ScrollArea::vertical().max_height(180.0).stick_to_bottom(true).show(ui, |ui| {
                        for line in lines.iter().filter(|l| !playlibre_net::is_join_code(l.trim())) {
                            ui.label(RichText::new(line).small().monospace());
                        }
                    });
                }
                ui.ctx().request_repaint_after(Duration::from_millis(500));
                return;
            }
            let other = self.server.as_ref().map(|s| s.title.clone());
            ui.label(
                RichText::new(if game.own {
                    t("Run a server of your game on this computer. It shows on the list as Community, under your name, and keeps running while you play.")
                } else {
                    t("The creator lets you host this game. Your server shows on the list as Community, under your name, and keeps running while you play.")
                })
                .small(),
            );
            if !game.saves {
                ui.label(
                    RichText::new(t("Players' progress isn't saved on your servers unless the creator lets you save."))
                        .small()
                        .color(theme::AMBER),
                );
            }
            if self.name.is_empty() {
                self.name = tf("{name}'s server", &[("name", &player)]);
            }
            ui.horizontal_wrapped(|ui| {
                ui.label(t("Name"));
                ui.add(egui::TextEdit::singleline(&mut self.name).char_limit(60).desired_width(200.0));
                ui.label(t("Max players"));
                ui.add(
                    egui::DragValue::new(&mut self.max_players)
                        .range(0..=playlibre_hub::MOST_PLAYERS)
                        .custom_formatter(|n, _| if n == 0.0 { t("Any").to_owned() } else { format!("{n}") }),
                );
            });
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(&mut self.agreed, t("I agree to the hosting terms"));
                if ui.link(t("Read them")).clicked() {
                    crate::report::open_url(TERMS_URL);
                }
            });
            ui.horizontal_wrapped(|ui| {
                let ready = self.agreed && !self.busy && other.is_none();
                if ui
                    .add_enabled(ready, egui::Button::new(format!("{} {}", icon::PLAY, t("Host server"))))
                    .clicked()
                {
                    self.busy = true;
                    self.status = None;
                    let (client, out) = (client.clone(), self.starting.clone());
                    let (game_id, title, name, most) =
                        (game_id.to_owned(), title.to_owned(), self.name.trim().to_owned(), self.max_players);
                    std::thread::spawn(move || {
                        let result = crate::identity()
                            .and_then(|me| HostedServer::start(&client, &me, &game_id, &title, &name, most));
                        *out.lock().unwrap() = Some(result);
                    });
                }
                if self.busy {
                    ui.spinner();
                }
                if let Some(other) = other {
                    ui.label(RichText::new(tf("You're already hosting {game}.", &[("game", &other)])).small());
                }
            });
        });
        if let Some(status) = &self.status {
            match status {
                Ok(said) => theme::status(ui, theme::GREEN, said),
                Err(why) => theme::status(ui, theme::RED, why),
            };
        }
        join
    }

    /// The Hosting part of Create: server computers linked to this
    /// player, linking a new one, and what they may host.
    pub fn hosting_ui(&mut self, ui: &mut egui::Ui, client: &HubClient) {
        use crate::i18n::{t, tf};
        use crate::theme::{self, icon};
        self.take();
        self.refresh(client, false);
        ui.add_space(20.0);
        theme::heading(ui, t("Hosting"));
        let Some(info) = self.info.clone() else {
            ui.label(RichText::new(t("Loading…")).color(theme::MUTED));
            return;
        };
        if let Some(why) = &info.banned {
            theme::status(ui, theme::RED, why);
        }
        let standing = if info.ranked {
            tf("Your standing: {n} out of 100", &[("n", &((info.standing * 100.0).round() as i64))])
        } else {
            t("Your standing: new host (players haven't vouched for your servers yet)").to_owned()
        };
        ui.label(RichText::new(standing).color(theme::TEXT));
        ui.label(
            RichText::new(tf(
                "Last 30 days: {runs} server runs, {hours} hours up, {dropped} dropped with players on them",
                &[
                    ("runs", &info.uptime.runs),
                    ("hours", &(info.uptime.hours.round() as i64)),
                    ("dropped", &info.uptime.dropped),
                ],
            ))
            .small()
            .color(theme::MUTED),
        );
        ui.add_space(8.0);
        if info.games.is_empty() {
            ui.label(
                RichText::new(t(
                    "No games you may host yet. A game's creator can add you under Hosts in its settings.",
                ))
                .color(theme::MUTED),
            );
        } else {
            theme::label_caps(ui, t("Games you may host"));
            for game in &info.games {
                let mut bits = vec![tf("Version {n}", &[("n", &game.version)])];
                if game.own {
                    bits.push(t("yours").to_owned());
                }
                bits.push(t(if game.saves { "saves progress" } else { "doesn't save progress" }).to_owned());
                ui.label(format!("{} · {}", game.title, bits.join(" · ")));
            }
        }
        ui.add_space(10.0);
        theme::label_caps(ui, t("Server computers"));
        ui.label(
            RichText::new(t("To host on a computer with no screen (a rented server, say), run `playlibre server --game <id>` there. It prints a link code: paste it here."))
                .small()
                .color(theme::MUTED),
        );
        for key in &info.keys {
            ui.horizontal(|ui| {
                let short: String = key.server_key.chars().take(12).collect();
                ui.label(RichText::new(format!("{short}…")).monospace());
                ui.label(
                    RichText::new(if key.live { t("running now") } else { t("not running") })
                        .small()
                        .color(if key.live { theme::GREEN } else { theme::MUTED }),
                );
                if ui
                    .add_enabled(!self.busy, egui::Button::new(format!("{} {}", icon::TRASH, t("Unlink"))))
                    .clicked()
                {
                    self.send_link(client, key.server_key.clone(), false);
                }
            });
        }
        ui.horizontal_wrapped(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.link_code)
                    .hint_text(t("Link code (plhost1-…)"))
                    .desired_width(320.0),
            );
            ui.checkbox(&mut self.agreed, t("I agree to the hosting terms"));
            if ui.link(t("Read them")).clicked() {
                crate::report::open_url(TERMS_URL);
            }
            let ready = self.agreed && !self.busy && !self.link_code.trim().is_empty();
            if ui
                .add_enabled(
                    ready,
                    egui::Button::new(format!("{} {}", icon::LINK_SIMPLE, t("Link a server computer"))),
                )
                .clicked()
            {
                self.send_link(client, self.link_code.trim().to_owned(), true);
            }
        });
        if let Some(status) = &self.status {
            match status {
                Ok(said) => theme::status(ui, theme::GREEN, said),
                Err(why) => theme::status(ui, theme::RED, why),
            };
        }
    }

    fn send_link(&mut self, client: &HubClient, code: String, link: bool) {
        self.busy = true;
        self.status = None;
        let (client, out) = (client.clone(), self.done.clone());
        std::thread::spawn(move || {
            let result = crate::identity().and_then(|me| change_link(&client, &me, &code, link)).map(|()| {
                if link { "Linked. That computer's servers now run under your account." } else { "Unlinked." }
                    .to_owned()
            });
            *out.lock().unwrap() = Some(result);
        });
    }
}
