//! Keeping a player's address from the people who host community servers:
//! joining through a relay, so the host only ever sees the relay's address.
//! On unless the player turns it off (it adds a little lag).

use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use bevy_egui::egui;

use crate::i18n::t;

fn off_path() -> PathBuf {
    crate::server::data_dir().join("show-address")
}

fn flag() -> &'static AtomicBool {
    static ON: OnceLock<AtomicBool> = OnceLock::new();
    ON.get_or_init(|| AtomicBool::new(!off_path().exists()))
}

/// Whether the player keeps their address from community hosts.
pub fn on() -> bool {
    flag().load(Ordering::Relaxed)
}

fn set(on: bool) {
    flag().store(on, Ordering::Relaxed);
    if on {
        let _ = std::fs::remove_file(off_path());
    } else {
        let _ = std::fs::create_dir_all(crate::server::data_dir());
        let _ = std::fs::write(off_path(), "");
    }
}

/// The setting, as a checkbox. Players under 13 can't turn it off.
pub fn toggle(ui: &mut egui::Ui, under_13: bool) {
    let mut kept = on() || under_13;
    let changed = ui
        .add_enabled(!under_13, egui::Checkbox::new(&mut kept, t("Hide my IP address from community hosts")))
        .on_hover_text(t(
            "Join community servers through PlayLibre's relay, so whoever runs them never sees your address. It can add a little lag.",
        ))
        .changed();
    if changed {
        set(kept);
    }
}

/// The network to join a server on.
pub fn network(private: bool) -> playlibre_net::Network {
    if private { playlibre_net::Network::Private } else { playlibre_net::Network::Internet }
}

/// Uses the relay the Hub at `hub` runs, if it runs one, for every
/// connection made from now on. Asks in the background.
pub fn use_hub_relay(hub: String) {
    let _ = std::thread::Builder::new().name("hub-relay".into()).spawn(move || {
        if let Ok(status) = playlibre_hub::HubClient::new(&hub).status() {
            let relays =
                if status.relays.is_empty() { status.relay.into_iter().collect() } else { status.relays };
            if !relays.is_empty() {
                playlibre_net::use_relays(&relays);
            }
        }
    });
}
