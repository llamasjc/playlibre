use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use bevy_egui::egui::{self, RichText};
use playlibre_hub::{
    Change, Creator, DataEdit, DataQuery, DataView, GameInfo, MOST_PLAYERS, ManageGame, Version,
    creator_message, data_edit_message, manage_message,
};

use crate::browse::Platform;
use crate::i18n::{t, tf};
use crate::menu::Game;
use crate::theme::{self, icon};

type Slot<T> = Arc<Mutex<Option<Result<T, String>>>>;

#[derive(Clone, PartialEq)]
struct Edit {
    title: String,
    description: String,
    private: bool,
    max_players: u32,
    offline: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Pane {
    Numbers,
    Settings,
    Versions,
    Data,
    Hosts,
}

/// The Hosts pane: who the creator lets host a game.
#[derive(Default)]
struct Hosts {
    list: Option<Vec<playlibre_hub::GameHost>>,
    slot: Slot<Vec<playlibre_hub::GameHost>>,
    loading: bool,
    name: String,
    warned: bool,
    saves: bool,
    saves_warned: bool,
    /// The host a bad-host report is being written for, and why.
    reporting: Option<(String, String)>,
}

#[derive(Default)]
struct Saved {
    view: Option<DataView>,
    slot: Slot<DataView>,
    loading: bool,
    asked: Option<std::time::Instant>,
    store: String,
    prefix: String,
    editing: Option<String>,
    new_key: String,
    text: String,
    sure: Option<String>,
}

#[derive(Default)]
pub struct MyGames {
    list: Option<Vec<GameInfo>>,
    list_slot: Slot<Vec<GameInfo>>,
    loading: bool,
    open: Option<(String, Pane)>,
    edit: Option<Edit>,
    versions: Option<Vec<Version>>,
    versions_slot: Slot<Vec<Version>>,
    versions_loading: bool,
    done: Slot<String>,
    busy: bool,
    sure: bool,
    status: Option<Result<String, String>>,
    files: HashMap<String, PathBuf>,
    saved: Saved,
    numbers: Numbers,
    hosts: Hosts,
    hosting: crate::hosting::Host,
}

#[derive(Default)]
struct Numbers {
    days: i64,
    stats: Option<Creator>,
    slot: Slot<Creator>,
    loading: bool,
    asked: Option<std::time::Instant>,
}

impl Numbers {
    fn days(&self) -> i64 {
        if self.days == 0 { 7 } else { self.days }
    }
}

fn now_ms() -> i64 {
    playlibre_hub::hub_now_ms()
}

impl MyGames {
    fn take(&mut self) {
        if let Some(result) = self.list_slot.lock().unwrap().take() {
            self.loading = false;
            match result {
                Ok(list) => self.list = Some(list),
                Err(e) => self.status = Some(Err(e)),
            }
        }
        if let Some(result) = self.versions_slot.lock().unwrap().take() {
            self.versions_loading = false;
            match result {
                Ok(list) => self.versions = Some(list),
                Err(e) => self.status = Some(Err(e)),
            }
        }
        if let Some(result) = self.saved.slot.lock().unwrap().take() {
            self.saved.loading = false;
            match result {
                Ok(view) => self.saved.view = Some(view),
                Err(e) => self.status = Some(Err(e)),
            }
        }
        if let Some(result) = self.numbers.slot.lock().unwrap().take() {
            self.numbers.loading = false;
            match result {
                Ok(stats) => self.numbers.stats = Some(stats),
                Err(e) => self.status = Some(Err(e)),
            }
        }
        if let Some(result) = self.hosts.slot.lock().unwrap().take() {
            self.hosts.loading = false;
            match result {
                Ok(list) => self.hosts.list = Some(list),
                Err(e) => self.status = Some(Err(e)),
            }
        }
        if let Some(result) = self.done.lock().unwrap().take() {
            self.busy = false;
            self.sure = false;
            self.hosts.list = None;
            if result.is_ok() {
                self.list = None;
                self.versions = None;
                self.edit = None;
                self.saved.editing = None;
                self.saved.sure = None;
                self.saved.asked = None;
            }
            self.status = Some(result);
        }
    }

    fn load(&mut self, platform: &Platform) {
        if self.loading {
            return;
        }
        self.loading = true;
        self.files = crate::browse::published_files(platform.client().url());
        let client = platform.client();
        let out = self.list_slot.clone();
        std::thread::spawn(move || {
            let result = crate::identity().and_then(|me| {
                let id = me.player_id();
                let time = now_ms();
                client.my_games(&id, time, &me.sign(&creator_message(&id, time)))
            });
            *out.lock().unwrap() = Some(result);
        });
    }

    fn load_versions(&mut self, platform: &Platform, game_id: String) {
        if self.versions_loading {
            return;
        }
        self.versions_loading = true;
        let client = platform.client();
        let out = self.versions_slot.clone();
        std::thread::spawn(move || {
            let result = crate::identity().and_then(|me| {
                let id = me.player_id();
                let time = now_ms();
                client.versions(&game_id, &id, time, &me.sign(&creator_message(&id, time)))
            });
            *out.lock().unwrap() = Some(result);
        });
    }

    fn load_numbers(&mut self, platform: &Platform) {
        if self.numbers.loading {
            return;
        }
        self.numbers.loading = true;
        self.numbers.asked = Some(std::time::Instant::now());
        let client = platform.client();
        let out = self.numbers.slot.clone();
        let days = self.numbers.days();
        std::thread::spawn(move || {
            let result = crate::identity().and_then(|me| {
                let id = me.player_id();
                let time = now_ms();
                client.creator(&id, days, time, &me.sign(&creator_message(&id, time)))
            });
            *out.lock().unwrap() = Some(result);
        });
    }

    fn load_data(&mut self, platform: &Platform, game_id: String) {
        if self.saved.loading {
            return;
        }
        self.saved.loading = true;
        self.saved.asked = Some(std::time::Instant::now());
        let client = platform.client();
        let out = self.saved.slot.clone();
        let store = Some(self.saved.store.clone()).filter(|s| !s.is_empty());
        let prefix = Some(self.saved.prefix.clone()).filter(|p| !p.is_empty() && store.is_some());
        std::thread::spawn(move || {
            let result = crate::identity().and_then(|me| {
                let player_id = me.player_id();
                let time = now_ms();
                let signature = me.sign(&creator_message(&player_id, time));
                client.data(
                    &game_id,
                    &DataQuery { player_id, time, signature, store, prefix, ..Default::default() },
                )
            });
            *out.lock().unwrap() = Some(result);
        });
    }

    fn edit_data(
        &mut self,
        platform: &Platform,
        game_id: String,
        key: String,
        value: Option<String>,
        said: String,
    ) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.status = None;
        let client = platform.client();
        let out = self.done.clone();
        let store = self.saved.store.clone();
        std::thread::spawn(move || {
            let result = crate::identity().and_then(|me| {
                let player_id = me.player_id();
                let time = now_ms();
                let signature =
                    me.sign(&data_edit_message(&player_id, &game_id, time, &store, &key, value.as_deref()));
                client.edit_data(&game_id, &DataEdit { player_id, time, store, key, value, signature })
            });
            *out.lock().unwrap() = Some(result.map(|()| said));
        });
    }

    fn change(&mut self, platform: &Platform, game_id: String, change: Change, said: String) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.status = None;
        let client = platform.client();
        let out = self.done.clone();
        std::thread::spawn(move || {
            let result = crate::identity().and_then(|me| {
                let player_id = me.player_id();
                let time = now_ms();
                let signature = me.sign(&manage_message(&player_id, &game_id, time, &change));
                client.manage(&game_id, &ManageGame { player_id, time, signature, change })
            });
            *out.lock().unwrap() = Some(result.map(|()| said));
        });
    }
}

pub fn my_games(state: &mut MyGames, ui: &mut egui::Ui, platform: &Platform) -> Option<Game> {
    platform.account.as_ref()?;
    state.take();
    if state.list.is_none() && !state.loading {
        state.load(platform);
    }
    if state.loading || state.busy {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(150));
    }
    let mut pick = None;
    ui.add_space(20.0);
    theme::heading(ui, t("Your games"));
    if let Some(status) = &state.status {
        match status {
            Ok(said) => theme::status(ui, theme::GREEN, said),
            Err(why) => theme::status(ui, theme::RED, why),
        };
    }
    let Some(list) = state.list.clone() else {
        ui.label(RichText::new(t("Loading…")).color(theme::MUTED));
        return None;
    };
    if list.is_empty() {
        ui.label(RichText::new(t("No published games yet.")).color(theme::MUTED));
        return None;
    }
    for game in &list {
        if let Some(chosen) = row(state, ui, platform, game) {
            pick = Some(chosen);
        }
    }
    if crate::hosting::CAN_HOST {
        state.hosting.hosting_ui(ui, &platform.client());
    }
    pick
}

fn row(state: &mut MyGames, ui: &mut egui::Ui, platform: &Platform, game: &GameInfo) -> Option<Game> {
    let mut pick = None;
    let open = state.open.as_ref().filter(|(id, _)| *id == game.game_id).map(|(_, pane)| *pane);
    theme::panel().show(ui, |ui| {
        ui.horizontal(|ui| {
            let (rect, _) = ui.allocate_exact_size(egui::vec2(56.0, 56.0), egui::Sense::hover());
            crate::game_icons::paint(ui.painter(), rect, &game.game_id, &game.media);
            ui.vertical(|ui| {
                ui.label(RichText::new(&game.title).font(theme::display(17.0)).color(theme::HEADING));
                let mut bits = vec![
                    t(if game.private { "Private" } else { "Public" }).to_owned(),
                    tf("Version {n}", &[("n", &game.version)]),
                    crate::browse::ago(game.updated_secs_ago),
                ];
                if game.playing > 0 {
                    bits.push(tf("{n} playing", &[("n", &game.playing)]));
                }
                ui.label(RichText::new(bits.join(" · ")).color(theme::MUTED));
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let toggle = |ui: &mut egui::Ui, glyph, label, pane| {
                    theme::tool_button(ui, glyph, label, open == Some(pane)).clicked()
                };
                if toggle(ui, icon::BROADCAST, t("Hosts"), Pane::Hosts) {
                    state.hosts = Hosts::default();
                    state.open = if open == Some(Pane::Hosts) {
                        None
                    } else {
                        Some((game.game_id.clone(), Pane::Hosts))
                    };
                }
                if toggle(ui, icon::DATABASE, t("Data"), Pane::Data) {
                    if open == Some(Pane::Data) {
                        state.open = None;
                    } else {
                        state.open = Some((game.game_id.clone(), Pane::Data));
                        state.saved = Saved::default();
                    }
                }
                if toggle(ui, icon::CLOCK_COUNTER_CLOCKWISE, t("Versions"), Pane::Versions) {
                    state.sure = false;
                    if open == Some(Pane::Versions) {
                        state.open = None;
                    } else {
                        state.open = Some((game.game_id.clone(), Pane::Versions));
                        state.versions = None;
                    }
                }
                if toggle(ui, icon::GEAR, t("Settings"), Pane::Settings) {
                    state.sure = false;
                    state.edit = None;
                    state.open = if open == Some(Pane::Settings) {
                        None
                    } else {
                        Some((game.game_id.clone(), Pane::Settings))
                    };
                }
                if toggle(ui, icon::CHART_LINE, t("Numbers"), Pane::Numbers) {
                    state.open = if open == Some(Pane::Numbers) {
                        None
                    } else {
                        Some((game.game_id.clone(), Pane::Numbers))
                    };
                }
                if let Some(number) = game.number.filter(|_| !game.private)
                    && theme::tool_button(ui, icon::GLOBE, t("Page"), false).clicked()
                {
                    crate::report::open_url(&playlibre_hub::game_page(
                        "https://playlibre.net",
                        number,
                        &game.title,
                    ));
                }
                if let Some(path) = state.files.get(&game.game_id)
                    && theme::tool_button(ui, icon::PENCIL_SIMPLE, t("Edit"), false).clicked()
                {
                    pick = Some(Game::File(path.clone()));
                }
            });
        });
        match open {
            Some(Pane::Numbers) => numbers(state, ui, platform, game),
            Some(Pane::Settings) => settings(state, ui, platform, game),
            Some(Pane::Versions) => versions(state, ui, platform, game),
            Some(Pane::Data) => saved_data(state, ui, platform, game),
            Some(Pane::Hosts) => hosts(state, ui, platform, game),
            None => {}
        }
    });
    ui.add_space(8.0);
    pick
}

fn settings(state: &mut MyGames, ui: &mut egui::Ui, platform: &Platform, game: &GameInfo) {
    let edit = state.edit.get_or_insert_with(|| Edit {
        title: game.title.clone(),
        description: game.description.clone(),
        private: game.private,
        max_players: game.max_players,
        offline: game.offline,
    });
    ui.add_space(8.0);
    egui::Grid::new(("settings", &game.game_id)).num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
        ui.label(t("Name"));
        ui.add(egui::TextEdit::singleline(&mut edit.title).char_limit(120).desired_width(320.0));
        ui.end_row();
        ui.label(t("Description"));
        ui.add(
            egui::TextEdit::multiline(&mut edit.description)
                .char_limit(2000)
                .desired_rows(3)
                .desired_width(320.0),
        );
        ui.end_row();
        ui.label(t("Who can play"));
        ui.horizontal(|ui| {
            ui.selectable_value(&mut edit.private, false, t("Public"));
            ui.selectable_value(&mut edit.private, true, t("Private"));
        });
        ui.end_row();
        ui.label(t("Max players"));
        ui.add(
            egui::DragValue::new(&mut edit.max_players)
                .range(0..=MOST_PLAYERS)
                .custom_formatter(|n, _| if n == 0.0 { t("Any").to_owned() } else { format!("{n}") }),
        );
        ui.end_row();
        ui.label(t("Offline play"));
        ui.horizontal(|ui| {
            ui.selectable_value(&mut edit.offline, false, t("Off"));
            ui.selectable_value(&mut edit.offline, true, t("On"));
        });
        ui.end_row();
    });
    let edit = edit.clone();
    ui.horizontal(|ui| {
        let ready = !state.busy && !edit.title.trim().is_empty();
        if ui.add_enabled(ready, egui::Button::new(format!("{} {}", icon::CHECK, t("Save")))).clicked() {
            let change = Change::Settings {
                title: edit.title.trim().to_owned(),
                description: edit.description.trim().to_owned(),
                private: edit.private,
                max_players: edit.max_players,
                offline: edit.offline,
            };
            state.change(platform, game.game_id.clone(), change, t("Saved.").to_owned());
        }
        let label = if state.sure { t("Remove?") } else { t("Remove") };
        if ui.add_enabled(!state.busy, egui::Button::new(format!("{} {label}", icon::TRASH))).clicked() {
            if state.sure {
                state.open = None;
                state.change(
                    platform,
                    game.game_id.clone(),
                    Change::Remove,
                    tf("Removed {title}.", &[("title", &game.title)]),
                );
            } else {
                state.sure = true;
            }
        }
    });
}

/// Who may host the game on their own computers: add them (after the
/// warning about server scripts), let them save, take them off, or report
/// a bad one.
fn hosts(state: &mut MyGames, ui: &mut egui::Ui, platform: &Platform, game: &GameInfo) {
    ui.add_space(8.0);
    if state.hosts.list.is_none() && !state.hosts.loading {
        state.hosts.loading = true;
        let (client, out, id) = (platform.client(), state.hosts.slot.clone(), game.game_id.clone());
        std::thread::spawn(move || *out.lock().unwrap() = Some(client.game_hosts(&id)));
    }
    ui.label(
        RichText::new(t("Hosts run servers of your game on their own computers. They show as Community servers under the host's name, ranked by how players find them."))
            .color(theme::TEXT),
    );
    theme::status(ui, theme::AMBER, t(playlibre_hub::HOST_WARNING));
    match &state.hosts.list {
        None => {
            ui.spinner();
        }
        Some(list) if list.is_empty() => {
            ui.label(RichText::new(t("Nobody else hosts this game.")).color(theme::MUTED));
        }
        Some(list) => {
            for host in list.clone() {
                let who = host.name.clone().unwrap_or_else(|| host.player_id.chars().take(10).collect());
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(&who).strong());
                    let standing = if host.ranked {
                        tf("standing {n}/100", &[("n", &((host.standing * 100.0).round() as i64))])
                    } else {
                        t("new host").to_owned()
                    };
                    let mut bits = vec![standing, tf("{n} servers now", &[("n", &host.servers)])];
                    if host.uptime.dropped > 0 {
                        bits.push(tf("{n} dropped this month", &[("n", &host.uptime.dropped)]));
                    }
                    ui.label(RichText::new(bits.join(" · ")).small().color(theme::MUTED));
                    let mut saves = host.saves;
                    if ui
                        .add_enabled(!state.busy, egui::Checkbox::new(&mut saves, t("Saves data")))
                        .on_hover_text(t(playlibre_hub::SAVES_WARNING))
                        .changed()
                    {
                        let change =
                            Change::Host { player: host.player_id.clone(), allow: true, warned: true, saves };
                        let said =
                            if saves { t("They can save now.") } else { t("They can no longer save.") };
                        state.change(platform, game.game_id.clone(), change, said.to_owned());
                    }
                    if ui
                        .add_enabled(
                            !state.busy,
                            egui::Button::new(format!("{} {}", icon::USER_MINUS, t("Remove"))),
                        )
                        .on_hover_text(t("Their servers of this game shut down right away"))
                        .clicked()
                    {
                        let change = Change::Host {
                            player: host.player_id.clone(),
                            allow: false,
                            warned: false,
                            saves: false,
                        };
                        state.change(
                            platform,
                            game.game_id.clone(),
                            change,
                            tf(
                                "{name} can't host it any more; their servers were shut down.",
                                &[("name", &who)],
                            ),
                        );
                    }
                    if ui.small_button(format!("{} {}", icon::FLAG, t("Report bad host"))).clicked() {
                        state.hosts.reporting = Some((host.player_id.clone(), String::new()));
                    }
                });
                if let Some((id, why)) = state.hosts.reporting.as_mut()
                    && *id == host.player_id
                {
                    let (mut send, mut cancel) = (false, false);
                    ui.horizontal_wrapped(|ui| {
                        ui.add(
                            egui::TextEdit::singleline(why)
                                .hint_text(t("What did they do?"))
                                .desired_width(300.0),
                        );
                        send = ui
                            .add_enabled(!why.trim().is_empty(), egui::Button::new(t("Send report")))
                            .clicked();
                        cancel = ui.button(t("Cancel")).clicked();
                    });
                    let _ = id;
                    if cancel {
                        state.hosts.reporting = None;
                    }
                    if send && let Some((id, why)) = state.hosts.reporting.take() {
                        report_host(state, platform, id, why, &game.title);
                    }
                }
            }
        }
    }
    ui.add_space(6.0);
    ui.horizontal_wrapped(|ui| {
        ui.add(
            egui::TextEdit::singleline(&mut state.hosts.name)
                .hint_text(t("Account name"))
                .desired_width(180.0),
        );
        ui.checkbox(&mut state.hosts.warned, t("I understand hosts get my server scripts"));
        ui.checkbox(&mut state.hosts.saves, t("Let them save data"));
    });
    if state.hosts.saves {
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut state.hosts.saves_warned, t(playlibre_hub::SAVES_WARNING));
        });
    }
    let ready = !state.busy
        && state.hosts.warned
        && (!state.hosts.saves || state.hosts.saves_warned)
        && !state.hosts.name.trim().is_empty();
    if ui
        .add_enabled(ready, egui::Button::new(format!("{} {}", icon::USER_PLUS, t("Let them host"))))
        .clicked()
    {
        let name = state.hosts.name.trim().to_owned();
        let change =
            Change::Host { player: name.clone(), allow: true, warned: true, saves: state.hosts.saves };
        state.hosts.name.clear();
        state.change(
            platform,
            game.game_id.clone(),
            change,
            tf("{name} can host it now.", &[("name", &name)]),
        );
    }
}

/// A creator's report of a bad host of their game, for moderators.
fn report_host(state: &mut MyGames, platform: &Platform, host_id: String, why: String, title: &str) {
    state.busy = true;
    let (client, out) = (platform.client(), state.done.clone());
    let evidence = format!("Host of {title}");
    std::thread::spawn(move || {
        let result = crate::identity().and_then(|me| {
            let reporter_id = me.player_id();
            let time = playlibre_hub::hub_now_ms() / 1000;
            let reason: String = why.trim().chars().take(300).collect();
            let message =
                playlibre_hub::report_message(&reporter_id, "host", &host_id, &reason, &evidence, time);
            client.report(&playlibre_hub::Report {
                signature: me.sign(&message),
                reporter_id,
                kind: "host".into(),
                target: host_id,
                reason,
                evidence,
                time,
                server_id: None,
            })
        });
        *out.lock().unwrap() =
            Some(result.map(|()| t("Thanks, PlayLibre's moderators will look at it.").to_owned()));
    });
}

fn versions(state: &mut MyGames, ui: &mut egui::Ui, platform: &Platform, game: &GameInfo) {
    ui.add_space(8.0);
    let Some(list) = state.versions.clone() else {
        state.load_versions(platform, game.game_id.clone());
        ui.label(RichText::new(t("Loading…")).color(theme::MUTED));
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(150));
        return;
    };
    egui::Grid::new(("versions", &game.game_id)).num_columns(3).striped(true).spacing([16.0, 6.0]).show(
        ui,
        |ui| {
            for v in &list {
                ui.label(RichText::new(tf("Version {n}", &[("n", &v.version)])).strong());
                ui.label(RichText::new(crate::browse::ago(v.published_secs_ago)).color(theme::MUTED));
                if v.version == game.version {
                    ui.label(RichText::new(t("Live")).color(theme::GREEN));
                } else if ui
                    .add_enabled(
                        !state.busy,
                        egui::Button::new(format!("{} {}", icon::ARROW_COUNTER_CLOCKWISE, t("Restore"))),
                    )
                    .clicked()
                {
                    state.change(
                        platform,
                        game.game_id.clone(),
                        Change::Restore { version: v.version },
                        tf("Version {n} is live again.", &[("n", &v.version)]),
                    );
                }
                ui.end_row();
            }
        },
    );
}

fn saved_data(state: &mut MyGames, ui: &mut egui::Ui, platform: &Platform, game: &GameInfo) {
    ui.add_space(8.0);
    let idle = state.saved.editing.is_none() && state.saved.sure.is_none() && !state.busy;
    if state.saved.asked.is_none_or(|at| idle && at.elapsed().as_secs() >= 3) {
        state.load_data(platform, game.game_id.clone());
    }
    ui.ctx().request_repaint_after(std::time::Duration::from_millis(500));
    let Some(view) = state.saved.view.clone() else {
        ui.label(RichText::new(t("Loading…")).color(theme::MUTED));
        return;
    };
    ui.label(
        RichText::new(tf(
            "{used} of {limit} used",
            &[("used", &size(view.used)), ("limit", &size(view.limit))],
        ))
        .color(theme::MUTED),
    );
    if view.stores.is_empty() && state.saved.store.is_empty() {
        ui.label(RichText::new(t("No saved data yet.")).color(theme::MUTED));
        return;
    }
    ui.horizontal_wrapped(|ui| {
        for store in &view.stores {
            let on = state.saved.store == store.name;
            if ui.selectable_label(on, format!("{} ({})", store.name, store.keys)).clicked() && !on {
                let s = &mut state.saved;
                (s.store, s.prefix, s.editing, s.sure, s.asked) =
                    (store.name.clone(), String::new(), None, None, None);
                if let Some(v) = s.view.as_mut() {
                    v.keys.clear();
                }
            }
        }
    });
    if state.saved.store.is_empty() {
        return;
    }
    ui.horizontal(|ui| {
        let find = ui.add(
            egui::TextEdit::singleline(&mut state.saved.prefix)
                .hint_text(t("Key starts with"))
                .desired_width(200.0),
        );
        if find.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
            state.saved.asked = None;
        }
        if ui.button(format!("{} {}", icon::MAGNIFYING_GLASS, t("Find"))).clicked() {
            state.saved.asked = None;
        }
        if ui.button(format!("{} {}", icon::PLUS, t("Add key"))).clicked() {
            let s = &mut state.saved;
            (s.editing, s.new_key, s.text) = (Some(String::new()), String::new(), String::new());
        }
    });
    if state.saved.editing.as_deref() == Some("") {
        ui.add(
            egui::TextEdit::singleline(&mut state.saved.new_key)
                .hint_text(t("Key"))
                .char_limit(200)
                .desired_width(320.0),
        );
        editor(state, ui, platform, game);
    }
    if view.keys.is_empty() {
        ui.label(RichText::new(t("No keys.")).color(theme::MUTED));
    }
    for entry in &view.keys {
        ui.horizontal(|ui| {
            ui.label(RichText::new(&entry.key).strong());
            let shown = entry.value.as_ref().map_or_else(
                || tf("Too big to show ({size})", &[("size", &size(entry.size))]),
                |v| {
                    let text = v.to_string();
                    if text.chars().count() > 80 {
                        format!("{}…", text.chars().take(80).collect::<String>())
                    } else {
                        text
                    }
                },
            );
            ui.label(RichText::new(shown).monospace().color(theme::MUTED));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let sure = state.saved.sure.as_deref() == Some(entry.key.as_str());
                let label = if sure { t("Remove?") } else { t("Remove") };
                if ui
                    .add_enabled(!state.busy, egui::Button::new(format!("{} {label}", icon::TRASH)))
                    .clicked()
                {
                    if sure {
                        let said = tf("Removed {key}.", &[("key", &entry.key)]);
                        state.edit_data(platform, game.game_id.clone(), entry.key.clone(), None, said);
                    } else {
                        state.saved.sure = Some(entry.key.clone());
                    }
                }
                if let Some(value) = &entry.value
                    && ui
                        .add_enabled(
                            !state.busy,
                            egui::Button::new(format!("{} {}", icon::PENCIL_SIMPLE, t("Edit"))),
                        )
                        .clicked()
                {
                    state.saved.editing = Some(entry.key.clone());
                    state.saved.text = serde_json::to_string_pretty(value).unwrap_or_default();
                }
            });
        });
        if state.saved.editing.as_deref() == Some(entry.key.as_str()) {
            editor(state, ui, platform, game);
        }
    }
    if view.more {
        ui.label(RichText::new(tf("Showing the first {n}.", &[("n", &view.keys.len())])).color(theme::MUTED));
    }
}

fn editor(state: &mut MyGames, ui: &mut egui::Ui, platform: &Platform, game: &GameInfo) {
    ui.add(
        egui::TextEdit::multiline(&mut state.saved.text)
            .code_editor()
            .desired_rows(6)
            .desired_width(f32::INFINITY),
    );
    let valid = serde_json::from_str::<serde_json::Value>(&state.saved.text).is_ok_and(|v| !v.is_null());
    ui.horizontal(|ui| {
        let key = match state.saved.editing.as_deref() {
            Some("") => state.saved.new_key.trim().to_owned(),
            Some(k) => k.to_owned(),
            None => String::new(),
        };
        let ready = !state.busy && valid && !key.is_empty();
        if ui.add_enabled(ready, egui::Button::new(format!("{} {}", icon::CHECK, t("Save")))).clicked() {
            let text = state.saved.text.clone();
            state.edit_data(platform, game.game_id.clone(), key, Some(text), t("Saved.").to_owned());
        }
        if ui.button(t("Cancel")).clicked() {
            state.saved.editing = None;
        }
        if !valid && !state.saved.text.trim().is_empty() {
            ui.label(RichText::new(t("That isn't valid JSON.")).color(theme::RED));
        }
    });
}

fn size(n: i64) -> String {
    if n < 1024 {
        format!("{n} B")
    } else if n < 1_048_576 {
        format!("{} KB", n / 1024)
    } else {
        format!("{:.1} MB", n as f64 / 1_048_576.0)
    }
}

fn numbers(state: &mut MyGames, ui: &mut egui::Ui, platform: &Platform, game: &GameInfo) {
    ui.add_space(8.0);
    if state.numbers.asked.is_none_or(|at| at.elapsed().as_secs() >= 60) {
        state.load_numbers(platform);
    }
    ui.ctx().request_repaint_after(std::time::Duration::from_secs(1));
    ui.horizontal(|ui| {
        let days = state.numbers.days();
        for (d, label) in [
            (1, t("Today").to_owned()),
            (7, tf("{n} days", &[("n", &7)])),
            (30, tf("{n} days", &[("n", &30)])),
            (90, tf("{n} days", &[("n", &90)])),
        ] {
            if ui.selectable_label(days == d, label).clicked() && days != d {
                state.numbers.days = d;
                state.numbers.stats = None;
                state.numbers.asked = None;
            }
        }
    });
    let Some(stats) = &state.numbers.stats else {
        ui.label(RichText::new(t("Loading…")).color(theme::MUTED));
        return;
    };
    let Some(g) = stats.games.iter().find(|g| g.game_id == game.game_id) else {
        ui.label(RichText::new(t("Loading…")).color(theme::MUTED));
        return;
    };
    let tiles = [
        (count(g.visits), t("Visits")),
        (count(g.players), t("Players")),
        (count(g.playing), t("Playing now")),
        (count(g.peak), t("Most at once")),
        (minutes(g.average_playtime_secs), t("Average playtime")),
        (percent(g.day1_retention), t("Day 1 back")),
        (percent(g.day7_retention), t("Day 7 back")),
        (count(g.likes), t("Likes")),
        (count(g.favorites), t("Favorites")),
    ];
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        for (value, label) in tiles {
            egui::Frame::new()
                .fill(theme::CARD)
                .stroke(egui::Stroke::new(1.0, theme::LINE))
                .corner_radius(6.0)
                .inner_margin(egui::Margin::symmetric(12, 8))
                .show(ui, |ui| {
                    ui.set_min_width(92.0);
                    ui.vertical(|ui| {
                        ui.label(RichText::new(value).font(theme::display(20.0)).color(theme::HEADING));
                        ui.label(RichText::new(label).small().color(theme::MUTED));
                    });
                });
        }
    });
    let days = state.numbers.days();
    let every = g.concurrent_every_secs.max(1);
    let online: Vec<(f64, String)> = g
        .concurrent
        .iter()
        .enumerate()
        .map(|(i, &v)| (v as f64, clock(stats.from + i as i64 * every, days == 1)))
        .collect();
    graph(ui, t("Players online"), &online, false, |v| count(v as u32));
    if days > 1 {
        let daily = |pick: &dyn Fn(&playlibre_hub::DayStats) -> f64| -> Vec<(f64, String)> {
            g.days.iter().map(|d| (pick(d), clock(d.day * 86_400, false))).collect()
        };
        graph(ui, t("Visits"), &daily(&|d| d.visits as f64), true, |v| count(v as u32));
        graph(ui, t("Players"), &daily(&|d| d.players as f64), true, |v| count(v as u32));
        graph(ui, t("New players"), &daily(&|d| d.new_players as f64), true, |v| count(v as u32));
        graph(ui, t("Average playtime"), &daily(&|d| d.playtime_secs as f64), true, |v| minutes(v as u64));
        graph(ui, t("Likes"), &daily(&|d| d.likes as f64), true, |v| count(v as u32));
        graph(ui, t("Favorites"), &daily(&|d| d.favorites as f64), true, |v| count(v as u32));
    }
}

fn graph(ui: &mut egui::Ui, title: &str, points: &[(f64, String)], bars: bool, show: impl Fn(f64) -> String) {
    ui.add_space(10.0);
    ui.label(RichText::new(title).strong().color(theme::HEADING));
    let width = ui.available_width().clamp(200.0, 720.0);
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, 110.0), egui::Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 4.0, theme::WELL);
    if points.is_empty() {
        return;
    }
    let most = points.iter().map(|p| p.0).fold(1.0, f64::max);
    let plot = rect.shrink2(egui::vec2(6.0, 8.0));
    let n = points.len();
    let slot = plot.width() / n as f32;
    let x = |i: usize| {
        if bars || n == 1 {
            plot.left() + slot * (i as f32 + 0.5)
        } else {
            plot.left() + plot.width() * i as f32 / (n - 1) as f32
        }
    };
    let y = |v: f64| plot.bottom() - plot.height() * (v / most) as f32;
    if bars {
        let w = (slot - 2.0).clamp(1.0, 24.0);
        for (i, (v, _)) in points.iter().enumerate() {
            let bar = egui::Rect::from_min_max(
                egui::pos2(x(i) - w / 2.0, y(*v)),
                egui::pos2(x(i) + w / 2.0, plot.bottom()),
            );
            painter.rect_filled(bar, 2.0, theme::ACCENT);
        }
    } else {
        let line: Vec<egui::Pos2> =
            points.iter().enumerate().map(|(i, (v, _))| egui::pos2(x(i), y(*v))).collect();
        painter.add(egui::Shape::line(line, egui::Stroke::new(2.0, theme::ACCENT)));
    }
    painter.text(
        plot.left_top(),
        egui::Align2::LEFT_TOP,
        show(most),
        egui::FontId::proportional(11.0),
        theme::MUTED,
    );
    if let Some(at) = response.hover_pos() {
        let i = if bars || n == 1 {
            ((at.x - plot.left()) / slot).floor()
        } else {
            ((at.x - plot.left()) / plot.width() * (n - 1) as f32).round()
        }
        .clamp(0.0, (n - 1) as f32) as usize;
        painter.line_segment(
            [egui::pos2(x(i), plot.top()), egui::pos2(x(i), plot.bottom())],
            egui::Stroke::new(1.0, theme::LINE),
        );
        let (v, when) = &points[i];
        response.on_hover_text_at_pointer(format!("{} · {when}", show(*v)));
    }
}

fn clock(secs: i64, hours: bool) -> String {
    let day = secs.div_euclid(86_400);
    let (_, m, d) = civil(day);
    if hours {
        let h = secs.rem_euclid(86_400) / 3600;
        let min = secs.rem_euclid(3600) / 60;
        format!("{h:02}:{min:02} UTC")
    } else {
        format!("{d} {}", MONTHS[(m - 1) as usize])
    }
}

const MONTHS: [&str; 12] =
    ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

fn civil(day: i64) -> (i64, i64, i64) {
    let z = day + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

fn count(n: u32) -> String {
    match n {
        ..1000 => n.to_string(),
        1000..10_000 => format!("{:.1}K", n as f32 / 1000.0),
        _ => format!("{}K", n / 1000),
    }
}

fn minutes(secs: u64) -> String {
    match secs {
        ..60 => format!("{secs}s"),
        60..3600 => format!("{} min", (secs + 30) / 60),
        _ => format!("{:.1} h", secs as f64 / 3600.0),
    }
}

fn percent(v: Option<f64>) -> String {
    v.map_or_else(|| "–".to_owned(), |v| format!("{:.0}%", v * 100.0))
}
