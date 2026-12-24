//! Game invites (`SocialService:PromptGameInvite`): a list of the player's
//! friends to invite to the server they are in. An invite is a message to
//! the friend with a `playlibre://join/` link to this server, which their
//! Messages tab shows as a Join button (see [`join_link`]).
//!
//! Only the player's own app can sign messages for them, so a prompt for
//! anyone else closes at once with nobody invited (the same as on the
//! reference platform, where only a player's own computer shows it).

use std::sync::{Arc, Mutex};

use bevy_egui::egui;
use playlibre_engine::PlaySession;
use playlibre_hub::{Friend, HubClient, NewMessage};

type Slot<T> = Arc<Mutex<Option<Result<T, String>>>>;

/// The start of the link an invite carries.
const LINK: &str = "playlibre://join/";

/// The invite message sent to a friend: with a link to the server when it
/// fits in a message, otherwise only the game's name (the friend can still
/// join from their Friends tab while the server is listed).
pub fn invite_text(game: &str, code: &str) -> String {
    let game: String = game.chars().filter(|c| !c.is_control()).take(80).collect();
    let game = if game.trim().is_empty() { "a game".to_owned() } else { game.trim().to_owned() };
    let with_link = format!("Come play {game} with me! {LINK}{code}");
    if with_link.chars().count() <= playlibre_hub::MAX_MESSAGE {
        with_link
    } else {
        format!("Come play {game} with me! Join me from your Friends tab.")
    }
}

/// The join code of an invite link in a message, if it has one.
pub fn join_link(text: &str) -> Option<String> {
    let start = text.find(LINK)?;
    let link = text[start..].split_whitespace().next()?;
    match crate::url_handler::parse(link)? {
        crate::url_handler::Launch::Join(code) if playlibre_net::is_join_code(&code) => Some(code),
        _ => None,
    }
}

#[derive(Default)]
pub struct Invites {
    /// The prompt is showing.
    open: bool,
    /// Friends invited from the prompt that is showing: account id, and
    /// their `UserId` in games.
    invited: Vec<(String, i64)>,
    /// Invites on their way: account id, and their `UserId` once sent.
    sending: Vec<(String, Slot<i64>)>,
    error: Option<String>,
    clock: i64,
}

impl Invites {
    /// Run every frame with the play session, if there is one. `code` is
    /// the join code of the server this player is in, when there is one.
    pub fn tick(&mut self, session: Option<&mut PlaySession>, code: Option<&str>, signed_in: bool) {
        let Some(session) = session else {
            *self = Self { clock: self.clock, ..Self::default() };
            return;
        };
        let can = signed_in && code.is_some();
        session.set_invites_allowed(can);
        if session.take_invite_prompt() && !self.open {
            if can {
                self.open = true;
                self.invited.clear();
                self.error = None;
            } else {
                session.invite_prompt_closed(&[]);
            }
        }
        let mut done = Vec::new();
        self.sending.retain(|(id, slot)| match slot.lock().unwrap().take() {
            Some(result) => {
                done.push((id.clone(), result));
                false
            }
            None => true,
        });
        for (id, result) in done {
            match result {
                Ok(user_id) => self.invited.push((id, user_id)),
                Err(e) => self.error = Some(e),
            }
        }
    }

    /// Draws the prompt, when it is open. Closing it tells the game whom
    /// the player invited.
    pub fn ui(
        &mut self,
        ctx: &egui::Context,
        session: Option<&mut PlaySession>,
        hub: &HubClient,
        friends: &[Friend],
        code: Option<&str>,
        game: &str,
    ) {
        use crate::i18n::t;
        let Some(session) = session else { return };
        if !self.open {
            return;
        }
        let Some(code) = code else {
            // The server stopped being joinable: nothing more can be sent.
            self.close(session);
            return;
        };
        let mut friends: Vec<&Friend> = friends.iter().collect();
        friends.sort_by_key(|f| (!f.online, f.name.to_lowercase()));
        let mut invite = None;
        let mut close = false;
        egui::Modal::new(egui::Id::new("game-invite-prompt")).show(ctx, |ui| {
            ui.set_max_width(380.0);
            ui.heading(t("Invite friends"));
            ui.weak(t("They get a message with a link that brings them into this server."));
            ui.add_space(6.0);
            if friends.is_empty() {
                ui.label(t("Add friends on the Friends tab to invite them."));
            }
            egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                for friend in &friends {
                    ui.horizontal(|ui| {
                        let dot = if friend.online { crate::theme::GREEN } else { crate::theme::MUTED };
                        ui.colored_label(dot, "●");
                        ui.label(&friend.name);
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let id = friend.player_id.as_str();
                            if self.invited.iter().any(|(i, _)| i == id) {
                                ui.weak(t("Invited"));
                            } else if self.sending.iter().any(|(i, _)| i == id) {
                                ui.weak(t("Sending…"));
                            } else if ui.button(t("Invite")).clicked() {
                                invite = Some(friend.player_id.clone());
                            }
                        });
                    });
                }
            });
            if let Some(e) = &self.error {
                ui.colored_label(crate::theme::RED, e);
            }
            ui.add_space(8.0);
            close = ui.button(t("Done")).clicked();
        });
        if let Some(to) = invite {
            self.error = None;
            let now = playlibre_hub::hub_now_ms();
            self.clock = now.max(self.clock + 1);
            let (time, hub, text) = (self.clock, hub.clone(), invite_text(game, code));
            let id = to.clone();
            let slot: Slot<i64> = Arc::default();
            let out = slot.clone();
            std::thread::spawn(move || {
                let result = crate::identity().and_then(|me| {
                    let from_id = me.player_id();
                    let signature = me.sign(&playlibre_hub::message_message(&from_id, &to, &text, time));
                    let user_id = hub.user_id_or_first(&to);
                    hub.send_message(&NewMessage { from_id, to_id: to, text, time, signature })
                        .map(|_| user_id)
                });
                *out.lock().unwrap() = Some(result);
            });
            self.sending.push((id, slot));
        }
        if close {
            self.close(session);
        }
    }

    fn close(&mut self, session: &mut PlaySession) {
        self.open = false;
        let invited: Vec<i64> = self.invited.drain(..).map(|(_, user_id)| user_id).collect();
        session.invite_prompt_closed(&invited);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invites_carry_a_link_that_joins() {
        let code = format!("{}abcdefgh", playlibre_net::CODE_PREFIX);
        let text = invite_text("Obby\nRun", &code);
        assert_eq!(text, format!("Come play ObbyRun with me! playlibre://join/{code}"));
        assert_eq!(join_link(&text), Some(code.clone()));
        assert_eq!(join_link(&format!("{text} see you")), Some(code));
        // Only join codes become a Join button.
        assert_eq!(join_link("playlibre://join/http%3A%2F%2Fexample.com"), None);
        assert_eq!(join_link("no link here"), None);
        // A code too long for a message leaves the link out.
        let long = format!("{}{}", playlibre_net::CODE_PREFIX, "a".repeat(600));
        let text = invite_text("Obby", &long);
        assert!(text.chars().count() <= playlibre_hub::MAX_MESSAGE && join_link(&text).is_none());
    }
}
