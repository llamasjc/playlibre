//! A player with a key of their own, for tests of a running Hub.
#![allow(dead_code)]

use playlibre_hub::{AccountUpdate, HubClient, account_message, player_id_of, sign};

pub struct Player {
    pub key: [u8; 32],
    pub id: String,
    pub clock: std::cell::Cell<i64>,
}

impl Player {
    pub fn new(seed: u8) -> Self {
        let key = [seed; 32];
        let clock = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis();
        Self { key, id: player_id_of(&key), clock: std::cell::Cell::new(clock as i64) }
    }

    /// One who has an account.
    pub fn claimed(hub: &HubClient, seed: u8, name: &str) -> Self {
        let player = Self::new(seed);
        player.claim(hub, name);
        player
    }

    /// A time newer than the last one this player signed.
    pub fn tick(&self) -> i64 {
        self.clock.set(self.clock.get() + 1);
        self.clock.get()
    }

    pub fn claim(&self, hub: &HubClient, name: &str) {
        let time = self.tick() / 1000;
        let look = serde_json::json!({});
        hub.update_account(&AccountUpdate {
            player_id: self.id.clone(),
            name: name.into(),
            about: String::new(),
            look: look.clone(),
            time,
            signature: sign(&self.key, &account_message(&self.id, name, "", &look, time)),
            work: Some(playlibre_hub::account_work(&self.id, name)),
            email: None,
            under_13: false,
            terms: playlibre_hub::TERMS_VERSION,
        })
        .unwrap();
    }
}
