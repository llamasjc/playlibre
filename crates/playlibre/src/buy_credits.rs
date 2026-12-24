use std::time::{Duration, Instant};

use bevy_egui::egui;
use playlibre_hub::{Checkout, CheckoutUrl, HubClient, Packs};

use crate::i18n::{t, tf};
use crate::slot::{SignClock, Slot, ask};

const WATCH_FOR: Duration = Duration::from_secs(10 * 60);

#[derive(Default)]
pub struct BuyCredits {
    open: bool,
    packs: Option<Result<Packs, String>>,
    loading: Option<Slot<Packs>>,
    going: Option<Slot<CheckoutUrl>>,
    error: Option<String>,
    paying_since: Option<Instant>,
    clock: SignClock,
}

impl BuyCredits {
    pub fn open(&mut self) {
        self.open = true;
        self.error = None;
        if !matches!(self.packs, Some(Ok(_))) {
            self.packs = None;
        }
    }

    pub fn paying(&self) -> bool {
        self.paying_since.is_some_and(|t| t.elapsed() < WATCH_FOR)
    }

    pub fn ui(&mut self, ctx: &egui::Context, hub: &HubClient, credits: Option<i64>) {
        if let Some(found) = self.loading.as_ref().and_then(|s| s.lock().unwrap().take()) {
            self.packs = Some(found);
            self.loading = None;
        }
        if let Some(found) = self.going.as_ref().and_then(|s| s.lock().unwrap().take()) {
            self.going = None;
            match found {
                Ok(c) => {
                    crate::report::open_url(&c.url);
                    self.paying_since = Some(Instant::now());
                    self.open = false;
                }
                Err(e) => self.error = Some(e),
            }
        }
        if !self.open {
            return;
        }
        if self.packs.is_none() && self.loading.is_none() {
            let hub = hub.clone();
            self.loading = Some(ask(move || hub.credit_packs()));
        }
        let mut pick = None;
        let busy = self.going.is_some();
        let shown = egui::Modal::new(egui::Id::new("buy-credits")).show(ctx, |ui| {
            ui.set_max_width(420.0);
            ui.heading(t("Buy Credits"));
            if let Some(have) = credits {
                ui.weak(tf("You have {credits} Credits", &[("credits", &have)]));
            }
            ui.add_space(8.0);
            match &self.packs {
                None => {
                    ui.spinner();
                }
                Some(Err(e)) => {
                    ui.colored_label(egui::Color32::from_rgb(220, 90, 80), e);
                }
                Some(Ok(p)) if !p.on => {
                    ui.weak(t("Not available yet."));
                }
                Some(Ok(p)) => {
                    egui::Grid::new("credit-packs").spacing([8.0, 8.0]).show(ui, |ui| {
                        for (i, pack) in p.packs.iter().enumerate() {
                            let label = format!(
                                "{}  {}\n${}.{:02}",
                                crate::theme::icon::COIN,
                                pack.credits,
                                pack.cents / 100,
                                pack.cents % 100
                            );
                            let button = egui::Button::new(label).min_size(egui::vec2(124.0, 52.0));
                            if ui.add_enabled(!busy, button).clicked() {
                                pick = Some(pack.id);
                            }
                            if i % 3 == 2 {
                                ui.end_row();
                            }
                        }
                    });
                }
            }
            if let Some(e) = &self.error {
                ui.colored_label(egui::Color32::from_rgb(220, 90, 80), e);
            }
            ui.add_space(8.0);
            if ui.button(t("Close")).clicked() {
                ui.close();
            }
        });
        if shown.should_close() {
            self.open = false;
        }
        if let Some(pack) = pick {
            self.error = None;
            let (time, hub) = (self.clock.stamp(), hub.clone());
            self.going = Some(ask(move || {
                let me = crate::identity()?;
                let player_id = me.player_id();
                let signature = me.sign(&playlibre_hub::checkout_message(&player_id, pack, time));
                hub.checkout(&Checkout { player_id, pack, time, signature })
            }));
        }
    }
}
