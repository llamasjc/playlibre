//! Telling the player about updates, so the app never just closes: a strip
//! on the home screen while one downloads or when this copy is out of date,
//! a countdown with Restart now and Later before it closes to install one,
//! and a screen saying it is restarting while it does.

use bevy_egui::egui::{self, Color32, RichText};

use crate::i18n::{t, tf};
use crate::theme;
use crate::update::{self, Install, Status};

/// Seconds the countdown gives before restarting on its own.
const WAIT: f64 = 15.0;
/// The same, for an update downloaded before the app was opened.
const WAIT_AT_START: f64 = 8.0;
/// How long "Restarting to update" shows before the app closes.
const SHOW_RESTARTING: f64 = 0.6;

#[derive(Default)]
pub struct Notice {
    /// The player put the update off until the app next opens.
    later: bool,
    /// When the countdown began.
    counting: Option<f64>,
    /// When restarting began (the app closes a moment later).
    restarting: Option<f64>,
    /// Restart now was picked somewhere without the time at hand.
    go: bool,
    error: Option<String>,
}

impl Notice {
    /// Install the ready update now (the Update button in the top bar).
    pub fn restart_now(&mut self) {
        self.go = true;
    }

    /// The strip at the top of the home screen pages, when there is
    /// something to say about updates.
    pub fn strip(&mut self, ui: &mut egui::Ui) {
        let ours = update::VERSION;
        match update::status() {
            Status::Downloading { version, done } => {
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(250));
                banner(ui, theme::ACCENT, theme::icon::DOWNLOAD_SIMPLE, |ui| {
                    ui.vertical(|ui| {
                        let mut title = tf("Downloading PlayLibre {version}…", &[("version", &version)]);
                        if let Some(done) = done {
                            title.push_str(&format!(" {:.0}%", done * 100.0));
                        }
                        strong(ui, &title);
                        let bar = egui::ProgressBar::new(done.unwrap_or(0.0))
                            .desired_width(ui.available_width().min(320.0))
                            .desired_height(8.0)
                            .fill(Color32::WHITE);
                        let bar = if done.is_some() { bar } else { bar.animate(true) };
                        ui.add(bar);
                        weak(ui, t("You can keep playing. PlayLibre asks before it restarts."));
                    });
                });
            }
            Status::Ready { version } if self.later || self.error.is_some() => {
                banner(ui, theme::GREEN, theme::icon::ARROW_CIRCLE_UP, |ui| {
                    ui.vertical(|ui| {
                        strong(ui, &tf("PlayLibre {version} is ready to install.", &[("version", &version)]));
                        if let Some(why) = &self.error {
                            weak(ui, &tf("Could not update: {why}", &[("why", why)]));
                        }
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if action(ui, install_label(update::install_kind())).clicked() {
                            self.error = None;
                            self.go = true;
                        }
                    });
                });
            }
            Status::Elsewhere { version, store } => {
                banner(ui, theme::AMBER, theme::icon::WARNING, |ui| {
                    ui.vertical(|ui| {
                        strong(ui, &tf("PlayLibre {version} is out. You have {ours}.", &[
                            ("version", &version),
                            ("ours", &ours),
                        ]));
                        weak(
                            ui,
                            if store {
                                t("Update PlayLibre from the store to keep playing games online.")
                            } else {
                                t("This copy can't update itself. Download the new version to keep playing games online.")
                            },
                        );
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let label = if store { t("Open the store") } else { t("Download") };
                        if action(ui, label).clicked() {
                            crate::report::open_url(update::download_page());
                        }
                    });
                });
            }
            Status::Failed { version, why } => {
                banner(ui, theme::RED, theme::icon::WARNING, |ui| {
                    ui.vertical(|ui| {
                        strong(ui, &tf("Could not download PlayLibre {version}.", &[("version", &version)]));
                        weak(ui, &why);
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if action(ui, t("Try again")).clicked() {
                            update::check_again();
                        }
                    });
                });
            }
            _ => {}
        }
    }

    /// What the small "please wait" box says while an update is checked
    /// for or downloads before joining a game.
    pub fn working() -> String {
        match update::status() {
            Status::Checking => t("Checking for updates…").to_owned(),
            Status::Downloading { version, done } => {
                let mut text = tf("Downloading PlayLibre {version}…", &[("version", &version)]);
                if let Some(done) = done {
                    text.push_str(&format!(" {:.0}%", done * 100.0));
                }
                text
            }
            Status::Ready { .. } => t("Restarting to update…").to_owned(),
            _ => t("Updating launcher…").to_owned(),
        }
    }

    /// The line on the Profile page under the version.
    pub fn profile(&mut self, ui: &mut egui::Ui) {
        let text = match update::status() {
            Status::Unknown => match update::check_error() {
                Some(why) => tf("Could not check for updates: {why}", &[("why", &why)]),
                None => return,
            },
            Status::Checking => t("Checking for updates…").to_owned(),
            Status::UpToDate => t("Up to date").to_owned(),
            Status::Downloading { version, .. } => {
                tf("Downloading PlayLibre {version}…", &[("version", &version)])
            }
            Status::Ready { version } => {
                tf("PlayLibre {version} is ready to install.", &[("version", &version)])
            }
            Status::Elsewhere { version, .. } => tf("PlayLibre {version} is out.", &[("version", &version)]),
            Status::Failed { version, .. } => {
                tf("Could not download PlayLibre {version}.", &[("version", &version)])
            }
        };
        ui.horizontal(|ui| {
            ui.weak(text);
            if !update::checking()
                && update::ready().is_none()
                && !matches!(update::status(), Status::Unknown if update::check_error().is_none())
                && ui.small_button(t("Check for updates")).clicked()
            {
                update::check_again();
            }
        });
    }

    /// Shown over a game that needs another version of PlayLibre: what is
    /// happening, and a way to get it.
    pub fn wrong_version(&mut self, ctx: &egui::Context) {
        let status = update::status();
        let text = needs_another_version(&status);
        egui::Area::new(egui::Id::new("version"))
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(Color32::from_black_alpha(190))
                    .corner_radius(10)
                    .inner_margin(egui::Margin::symmetric(22, 16))
                    .show(ui, |ui| {
                        ui.set_max_width(560.0);
                        ui.vertical_centered(|ui| {
                            ui.label(RichText::new(text).size(22.0).color(Color32::WHITE));
                            match status {
                                Status::Ready { .. } => {
                                    ui.add_space(10.0);
                                    if action(ui, install_label(update::install_kind())).clicked() {
                                        self.go = true;
                                    }
                                }
                                Status::Elsewhere { store, .. } => {
                                    ui.add_space(10.0);
                                    let label = if store { t("Open the store") } else { t("Download") };
                                    if action(ui, label).clicked() {
                                        crate::report::open_url(update::download_page());
                                    }
                                }
                                Status::Failed { .. } => {
                                    ui.add_space(10.0);
                                    if action(ui, t("Try again")).clicked() {
                                        update::check_again();
                                    }
                                }
                                _ => {}
                            }
                        });
                    });
            });
        ctx.request_repaint_after(std::time::Duration::from_millis(250));
    }
}

/// What a game that needs another version says.
fn needs_another_version(status: &Status) -> String {
    match status.clone() {
        Status::Checking => t("This game needs a newer PlayLibre. Checking for updates…").to_owned(),
        Status::Downloading { version, done } => {
            let mut text = tf("This game needs PlayLibre {version}. Downloading…", &[("version", &version)]);
            if let Some(done) = done {
                text.push_str(&format!(" {:.0}%", done * 100.0));
            }
            text
        }
        Status::Ready { version } => {
            tf("This game needs PlayLibre {version}. Restart to update.", &[("version", &version)])
        }
        Status::Elsewhere { version, store: true } => tf(
            "This game needs PlayLibre {version}. Update PlayLibre from the store.",
            &[("version", &version)],
        ),
        Status::Elsewhere { version, store: false } => tf(
            "This game needs PlayLibre {version}. Download it from playlibre.net.",
            &[("version", &version)],
        ),
        Status::Failed { version, why } => tf(
            "This game needs PlayLibre {version}. Could not download it: {why}",
            &[("version", &version), ("why", &why)],
        ),
        Status::Unknown | Status::UpToDate => {
            t("This game is on a different version of PlayLibre.").to_owned()
        }
    }
}

impl Notice {
    /// Asks before closing to install a ready update, counting down, and
    /// shows that the app is restarting while it does. `idle` is true when
    /// nothing would be lost (the home screen, nothing unsaved, no game).
    pub fn prompt(&mut self, ctx: &egui::Context, idle: bool) {
        let now = ctx.input(|i| i.time);
        if std::mem::take(&mut self.go) {
            match update::install_kind() {
                Install::Browser => {
                    if let Err(why) = update::restart() {
                        self.error = Some(why);
                    }
                    self.later = true;
                }
                _ => self.restarting = Some(now),
            }
        }
        if let Some(at) = self.restarting {
            restarting_screen(ctx);
            ctx.request_repaint();
            if now - at >= SHOW_RESTARTING {
                // Closes the app when it works.
                if let Err(why) = update::restart() {
                    self.error = Some(why);
                    self.restarting = None;
                    self.later = true;
                }
            }
            return;
        }
        let Status::Ready { version } = update::status() else {
            self.counting = None;
            return;
        };
        if self.later || !idle {
            self.counting = None;
            return;
        }
        let how = update::install_kind();
        let wait = if update::from_last_time() { WAIT_AT_START } else { WAIT };
        let since = now - *self.counting.get_or_insert(now);
        let left = (wait - since).max(0.0);
        let mut pick = None;
        egui::Modal::new(egui::Id::new("update-ready")).show(ctx, |ui| {
            ui.set_width(400.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new(theme::icon::ARROW_CIRCLE_UP).size(30.0).color(theme::GREEN));
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new(t("Update ready"))
                            .font(theme::display_bold(20.0))
                            .color(theme::HEADING),
                    );
                    ui.label(tf(
                        "PlayLibre {version} is ready to install. You have {ours}.",
                        &[("version", &version), ("ours", &update::VERSION)],
                    ));
                });
            });
            ui.add_space(10.0);
            match how {
                Install::Restart => {
                    let seconds = left.ceil() as u64;
                    ui.label(
                        RichText::new(tf("Restarting to update in {seconds}…", &[("seconds", &seconds)]))
                            .strong(),
                    );
                    ui.add(
                        egui::ProgressBar::new((since / wait).clamp(0.0, 1.0) as f32)
                            .desired_height(6.0)
                            .fill(theme::GREEN),
                    );
                    ui.weak(t("PlayLibre will close for a moment and open again on its own."));
                }
                Install::Password => {
                    ui.weak(t("Installing asks for your password, then PlayLibre opens again."));
                }
                Install::Browser => {
                    ui.weak(t("The new version downloads in your browser. Open it to install."));
                }
            }
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                if theme::block_button(
                    ui,
                    theme::Kind::Primary,
                    theme::icon::ARROW_CIRCLE_UP,
                    install_label(how),
                    34.0,
                )
                .clicked()
                {
                    pick = Some(true);
                }
                if theme::block_button(ui, theme::Kind::Plain, theme::icon::CLOCK, t("Later"), 34.0).clicked()
                {
                    pick = Some(false);
                }
            });
        });
        match pick {
            Some(true) => self.go = true,
            Some(false) => self.later = true,
            None if how == Install::Restart && left <= 0.0 => self.go = true,
            None => {}
        }
        if self.go {
            self.counting = None;
        }
        ctx.request_repaint_after(std::time::Duration::from_millis(200));
    }
}

fn install_label(how: Install) -> &'static str {
    match how {
        Install::Restart => t("Restart now"),
        Install::Password => t("Install now"),
        Install::Browser => t("Download"),
    }
}

/// Covers the window while the app closes to install.
fn restarting_screen(ctx: &egui::Context) {
    let screen = ctx.content_rect();
    egui::Area::new(egui::Id::new("update-restarting"))
        .order(egui::Order::Foreground)
        .fixed_pos(screen.min)
        .show(ctx, |ui| {
            ui.painter().rect_filled(screen, 0.0, Color32::from_rgb(18, 40, 70));
            let centre = screen.center();
            ui.painter().text(
                centre - egui::vec2(0.0, 40.0),
                egui::Align2::CENTER_CENTER,
                theme::icon::ARROW_CIRCLE_UP,
                egui::FontId::proportional(54.0),
                Color32::WHITE,
            );
            ui.painter().text(
                centre + egui::vec2(0.0, 16.0),
                egui::Align2::CENTER_CENTER,
                t("Restarting to update…"),
                theme::display_bold(26.0),
                Color32::WHITE,
            );
            ui.painter().text(
                centre + egui::vec2(0.0, 52.0),
                egui::Align2::CENTER_CENTER,
                t("PlayLibre will open again on its own in a few seconds."),
                theme::display(16.0),
                Color32::from_white_alpha(200),
            );
        });
}

fn banner(ui: &mut egui::Ui, fill: Color32, glyph: &str, body: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::new().fill(fill).corner_radius(8).inner_margin(egui::Margin::symmetric(14, 10)).show(
        ui,
        |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new(glyph).size(24.0).color(Color32::WHITE));
                body(ui);
            });
        },
    );
    ui.add_space(12.0);
}

fn strong(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).font(theme::display_bold(16.0)).color(Color32::WHITE));
}

fn weak(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).color(Color32::from_white_alpha(225)));
}

fn action(ui: &mut egui::Ui, label: &str) -> egui::Response {
    ui.add(
        egui::Button::new(RichText::new(label).font(theme::display_bold(14.0)).color(theme::HEADING))
            .fill(Color32::WHITE)
            .corner_radius(6)
            .min_size(egui::vec2(0.0, 30.0)),
    )
}
