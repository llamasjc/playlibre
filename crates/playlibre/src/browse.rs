//! The app's side of the Hub: the Browse window, and listing a hosted
//! game so others can find it.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bevy_egui::egui::{self, RichText};
use playlibre_hub::{
    AccountUpdate, Announcer, GameInfo, HostKind, HostSigner, HubClient, Item, Listing, NewItem,
    OfficialGame, PlaceChange, PlaceInfo, Profile, Publish, Report, ServerInfo, place_message,
};
use playlibre_instance::serde_json::{self, Value as Json, json};

use crate::server::data_dir;

type Fetched = Arc<Mutex<Option<Result<Vec<ServerInfo>, String>>>>;
mod family;

type Slot<T> = Arc<Mutex<Option<Result<T, String>>>>;

#[derive(Default)]
struct ShopQuery {
    search: String,
    kind: &'static str,
    sort: &'static str,
    price: &'static str,
}

/// An item on the usual look.
pub fn item_look(item: &Item) -> Option<playlibre_engine::character::Look> {
    use playlibre_engine::character::{Clothing, CustomHat, Look};
    let mut look = Look::for_player(0);
    match item.kind.as_str() {
        "hat" => look.item = Some(Arc::new(CustomHat::from_json(&item.data)?)),
        "shirt" => look.shirt = Some(Arc::new(Clothing::from_json(&item.data)?)),
        _ => look.pants = Some(Arc::new(Clothing::from_json(&item.data)?)),
    }
    Some(look)
}

pub fn item_picture(ui: &mut egui::Ui, item: &Item, size: f32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
    ui.painter().rect_filled(rect, 6.0, egui::Color32::from_rgb(190, 226, 250));
    if let Some(look) = item_look(item) {
        look_picture(ui, rect, &look, item.kind == "hat");
    }
}

pub fn look_picture(ui: &egui::Ui, rect: egui::Rect, look: &playlibre_engine::character::Look, head: bool) {
    let (shot, (w, h)) = if head {
        (playlibre_avatar::Shot::Head, (192, 192))
    } else {
        (playlibre_avatar::Shot::Body, (192, 272))
    };
    let scale = (rect.width() / w as f32).min(rect.height() / h as f32);
    let shown = egui::Rect::from_center_size(rect.center(), egui::vec2(w as f32, h as f32) * scale);
    let texture = crate::hub_home::avatar_texture(
        ui.ctx(),
        look,
        shot,
        crate::hub_home::pixels(ui.ctx(), shown.size()),
    );
    ui.painter().image(
        texture.id(),
        shown,
        egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
        egui::Color32::WHITE,
    );
}

enum WalletAction {
    Read,
    Buy(String, u32),
}

/// A published game fetched to play: where it was saved, and whether to
/// host it for friends.
pub struct Downloaded {
    pub path: std::path::PathBuf,
    pub host: bool,
    pub edit: bool,
}

fn is_me(player_id: Option<&str>) -> bool {
    player_id.is_some_and(|id| crate::identity().is_ok_and(|me| me.player_id() == id))
}

/// Everything about the Hub the editor keeps between frames.
pub struct Platform {
    pub badges: crate::groups::Badges,
    pub awards: crate::awards::Awards,
    /// Game passes bought inside games.
    pub shop: crate::game_passes::Shop,
    pub lookups: Option<crate::hub_lookups::Lookups>,
    /// Web requests from server scripts while playing or hosting.
    pub web: Option<crate::web_requests::WebRequests>,
    /// Game invite prompts (`SocialService:PromptGameInvite`).
    pub invites: crate::game_invites::Invites,
    pub buy_credits: crate::buy_credits::BuyCredits,
    /// Teleports scripts send this player on.
    pub teleport: crate::teleport::Teleporter,
    /// Community servers this player hosts from the app.
    pub host: crate::hosting::Host,
    /// The Hub's address ([`playlibre_hub::hub_address`]). It isn't
    /// something to change in the app: there is one Hub.
    pub hub_address: String,
    pub open: bool,
    pub search: String,
    pub name: String,
    servers: Vec<ServerInfo>,
    error: Option<String>,
    offline: Option<crate::offline::Offline>,
    fetched: Fetched,
    fetching: bool,
    last_fetch: Option<Instant>,
    /// Keeps a hosted game on the list.
    pub announcer: Option<Announcer>,
    /// Published games on the Hub.
    games: Vec<GameInfo>,
    games_error: Option<String>,
    fetched_games: Slot<Vec<GameInfo>>,
    official: Vec<OfficialGame>,
    fetched_official: Slot<Vec<OfficialGame>>,
    /// A published game being fetched to play, and its title.
    downloading: Option<String>,
    downloaded: Slot<Downloaded>,
    download_error: Option<String>,
    editing: bool,
    pub playing_mine: bool,
    /// Play, asking the Hub for one of its own servers: the game's title,
    /// and the join code once there is one (`None`: the Hub runs none).
    finding: Option<String>,
    found: Slot<Option<(String, Option<String>)>>,
    stop_finding: Arc<std::sync::atomic::AtomicBool>,
    /// Why the Hub couldn't find a server, shown on the game's page.
    pub find_error: Option<String>,
    /// Publishing this editor's game: what the Hub said, once it has.
    publishing: bool,
    published: Slot<(String, String)>,
    pub published_game: Option<String>,
    pub publish_games: Option<Vec<PublishGame>>,
    publish_games_slot: Slot<Vec<GameInfo>>,
    publish_games_loading: bool,
    pub publish_status: Option<Result<String, String>>,
    pub publish_places: Option<(String, Vec<PlaceInfo>)>,
    publish_places_slot: Slot<(String, Vec<PlaceInfo>)>,
    /// This player's account on the Hub: the name and words to claim, and
    /// what the Hub last said.
    pub account_name: String,
    pub account_about: String,
    /// The Hub the account was last looked up on.
    account_hub: Option<String>,
    account_found: Slot<Option<Profile>>,
    account_look: Option<Json>,
    account_checked: Option<Instant>,
    account_time: i64,
    look_to_save: Option<Json>,
    look_saving: bool,
    look_saved: Slot<()>,
    /// Why the last avatar change didn't reach the Hub, if it didn't.
    pub look_error: Option<String>,
    /// The Hub said this computer has no account: a guest, who plays
    /// with the usual look and can't pick another.
    guest: bool,
    account_saved: Slot<String>,
    account_busy: bool,
    pub account: Option<Profile>,
    pub account_offline: bool,
    offline_name: Option<Option<String>>,
    pub account_status: Option<Result<String, String>>,
    /// Accounts saved on this computer to switch between (read again when None).
    saved_accounts: Option<Vec<crate::accounts::Saved>>,
    /// A password being set for the account, typed twice.
    password: String,
    password_again: String,
    agreed_terms: bool,
    /// Signing in to an account with its name and password.
    sign_in_name: String,
    signing_in: Option<String>,
    pub signed_in_as: Option<String>,
    sign_in_password: String,
    password_busy: bool,
    password_done: Slot<String>,
    pub password_status: Option<Result<String, String>>,
    /// The Hub asked for a two-step code when signing in, typed here.
    sign_in_code: String,
    needs_code: bool,
    /// Why the account in use must set a new password before going on, if it
    /// signed in with one too easy to guess (read again when None).
    weak_password: Option<Option<String>>,
    /// How the account is kept safe, as the Hub says (only to its owner).
    security: Option<playlibre_hub::Security>,
    security_found: Slot<playlibre_hub::Security>,
    /// Turning two-step sign-in on: the new secret, and a code from the app.
    two_step_secret: Option<String>,
    two_step_code: String,
    two_step_done: Slot<String>,
    /// The email for a new account, or one being added; and the code mailed to it.
    account_email: String,
    email_code: String,
    email_busy: bool,
    email_done: Slot<String>,
    email_status: Option<Result<String, String>>,
    two_step_status: Option<Result<String, String>>,
    reset_open: bool,
    reset_sent: bool,
    reset_code: String,
    reset_two_step: String,
    reset_password: String,
    reset_again: String,
    reset_done: Slot<String>,
    recovery_codes: Option<Vec<String>>,
    recovery_done: Slot<Vec<String>>,
    out_password: String,
    out_code: String,
    moved_done: Slot<String>,
    close_name: String,
    close_done: Slot<String>,
    data_done: Slot<String>,
    data_status: Option<Result<String, String>>,
    ctx_copy: Option<String>,
    /// The catalog: things to wear that people made.
    pub items: Vec<Item>,
    fetched_items: Slot<Vec<Item>>,
    shop_query: ShopQuery,
    shop_key: Option<String>,
    shop_fetched: Option<Instant>,
    shop_list: Vec<Item>,
    shop_found: Slot<Vec<Item>>,
    shop_error: Option<String>,
    item_shared: Slot<String>,
    wallet: Option<playlibre_hub::Wallet>,
    wallet_found: Slot<playlibre_hub::Wallet>,
    wallet_busy: bool,
    wallet_error: Option<String>,
    wallet_fetched: Option<Instant>,
    wallet_time: i64,
    /// What the Hub said about the last report.
    reported: Slot<String>,
    /// What the last report was about ("server", "player", …).
    reported_kind: Option<&'static str>,
    pub report_status: Option<Result<String, String>>,
    /// The player, game or item whose ⚑ was pressed: its kind, id, name and what was seen.
    reporting: Option<(&'static str, String, String, String)>,
    /// The ban, mute or warning being appealed, and why.
    appealing: Option<(&'static str, i64)>,
    appeal_text: String,
    appeal_done: Slot<String>,
    appeal_status: Option<Result<String, String>>,
    /// What the Hub said about the last item shared, for the editor's output.
    pub item_status: Option<Result<String, String>>,
    /// Friends, online status, pings and the game being played.
    pub social: crate::social::Social,
    family: family::FamilyUi,
    pub chats: crate::messages::Chats,
    /// The client [`client`](Self::client) hands out, for the address it's
    /// for: making one sets up its connections, and the UI asks for one
    /// several times a frame.
    kept_client: std::cell::RefCell<Option<(String, HubClient)>>,
}

impl Default for Platform {
    fn default() -> Self {
        Self {
            kept_client: Default::default(),
            badges: Default::default(),
            hub_address: playlibre_hub::hub_address(),
            open: false,
            search: String::new(),
            name: "Player".into(),
            servers: Vec::new(),
            error: None,
            offline: None,
            fetched: Arc::default(),
            fetching: false,
            last_fetch: None,
            announcer: None,
            games: Vec::new(),
            games_error: None,
            fetched_games: Arc::default(),
            official: Vec::new(),
            fetched_official: Arc::default(),
            downloading: None,
            downloaded: Arc::default(),
            download_error: None,
            editing: false,
            playing_mine: false,
            finding: None,
            found: Arc::default(),
            stop_finding: Arc::default(),
            find_error: None,
            publishing: false,
            published: Arc::default(),
            published_game: None,
            publish_games: None,
            publish_games_slot: Arc::default(),
            publish_games_loading: false,
            publish_status: None,
            publish_places: None,
            publish_places_slot: Arc::default(),
            account_name: String::new(),
            account_about: String::new(),
            account_hub: None,
            account_found: Arc::default(),
            account_look: None,
            account_checked: None,
            account_time: 0,
            look_to_save: None,
            look_saving: false,
            look_saved: Arc::default(),
            look_error: None,
            guest: false,
            saved_accounts: None,
            account_saved: Arc::default(),
            account_busy: false,
            account: None,
            account_offline: false,
            offline_name: None,
            account_status: None,
            password: String::new(),
            password_again: String::new(),
            agreed_terms: false,
            sign_in_name: String::new(),
            signing_in: None,
            signed_in_as: None,
            sign_in_password: String::new(),
            password_busy: false,
            password_done: Arc::default(),
            password_status: None,
            sign_in_code: String::new(),
            weak_password: None,
            needs_code: false,
            security: None,
            security_found: Arc::default(),
            two_step_secret: None,
            two_step_code: String::new(),
            two_step_done: Arc::default(),
            account_email: String::new(),
            email_code: String::new(),
            email_busy: false,
            email_done: Arc::default(),
            email_status: None,
            two_step_status: None,
            reset_open: false,
            reset_sent: false,
            reset_code: String::new(),
            reset_two_step: String::new(),
            reset_password: String::new(),
            reset_again: String::new(),
            reset_done: Arc::default(),
            recovery_codes: None,
            recovery_done: Arc::default(),
            out_password: String::new(),
            out_code: String::new(),
            moved_done: Arc::default(),
            close_name: String::new(),
            close_done: Arc::default(),
            data_done: Arc::default(),
            data_status: None,
            ctx_copy: None,
            items: Vec::new(),
            fetched_items: Arc::default(),
            shop_query: ShopQuery::default(),
            shop_key: None,
            shop_fetched: None,
            shop_list: Vec::new(),
            shop_found: Arc::default(),
            shop_error: None,
            item_shared: Arc::default(),
            wallet: None,
            shop: Default::default(),
            lookups: None,
            web: None,
            invites: Default::default(),
            buy_credits: Default::default(),
            teleport: Default::default(),
            host: Default::default(),
            wallet_found: Arc::default(),
            wallet_busy: false,
            wallet_error: None,
            wallet_fetched: None,
            wallet_time: 0,
            reported: Arc::default(),
            reported_kind: None,
            report_status: None,
            reporting: None,
            appealing: None,
            appeal_text: String::new(),
            appeal_done: Arc::default(),
            appeal_status: None,
            item_status: None,
            social: crate::social::Social::default(),
            family: family::FamilyUi::default(),
            chats: crate::messages::Chats::default(),
            awards: Default::default(),
        }
    }
}

impl Platform {
    /// Who you play as: your account's name, or "Player" before you claim one.
    pub fn player_name(&self) -> String {
        self.known_name().unwrap_or_else(|| "Player".to_owned())
    }

    /// The account's name, or offline the name it last had on this computer.
    pub fn known_name(&self) -> Option<String> {
        if let Some(a) = &self.account {
            return Some(a.name.clone());
        }
        self.account_offline.then(|| self.offline_name.clone().flatten()).flatten()
    }

    /// Starts with the Hub ([`playlibre_hub::hub_address`]).
    pub fn start() -> Self {
        Self::default()
    }

    pub(crate) fn client(&self) -> HubClient {
        let mut kept = self.kept_client.borrow_mut();
        match kept.as_ref() {
            Some((address, client)) if *address == self.hub_address => client.clone(),
            _ => kept.insert((self.hub_address.clone(), HubClient::new(&self.hub_address))).1.clone(),
        }
    }

    /// Lists a game this editor just started hosting.
    pub fn announce(&mut self, server_id: String, game: String) {
        // The game picked on the home screen, if that's what is hosted.
        let (game, game_id) = match self.social.next_game.clone() {
            Some(next) => (next.title, next.game_id),
            None => (game, None),
        };
        self.social.hosting = Some(server_id.clone());
        let listing = Listing {
            name: format!("{}'s game", self.name.trim()),
            game,
            code: None,
            players: 1,
            max_players: 0,
            kind: HostKind::Player,
            game_id,
            game_version: None,
            reachable: None,
        };
        // Signed, so the list shows this player's account as the host.
        let host = crate::identity().ok().map(|me| HostSigner {
            player_id: me.player_id(),
            sign: Arc::new(move |message: &[u8]| me.sign(message)),
        });
        self.announcer = Some(Announcer::start_signed(self.client(), server_id, listing, host));
    }

    /// Keeps the listing current; call once a frame.
    pub fn tick(&mut self, hosting: Option<(Option<String>, usize)>) {
        match (hosting, &self.announcer) {
            (Some((code, joined)), Some(announcer)) => announcer.update(|l| {
                if code.is_some() {
                    l.code = code;
                }
                l.players = joined as u32 + 1;
            }),
            (None, Some(_)) => {
                self.announcer = None;
                self.social.hosting = None;
            }
            _ => {}
        }
        if let Some(result) = self.fetched_games.lock().unwrap().take() {
            match result {
                Ok(games) => {
                    self.games = games;
                    self.games_error = None;
                    self.keep_lists();
                }
                Err(e) => self.games_error = Some(e),
            }
        }
        if let Some(Ok(official)) = self.fetched_official.lock().unwrap().take() {
            self.official = official;
            self.keep_lists();
        }
        if let Some(Ok(items)) = self.fetched_items.lock().unwrap().take() {
            self.items = items;
        }
        let taken = self.wallet_found.lock().unwrap().take();
        if let Some(result) = taken {
            self.wallet_busy = false;
            match result {
                Ok(wallet) => {
                    self.wallet = Some(wallet);
                    self.wallet_error = None;
                }
                Err(e) => self.wallet_error = Some(e),
            }
        }
        if let Some(result) = self.reported.lock().unwrap().take() {
            self.report_status = Some(result);
        }
        let taken = self.appeal_done.lock().unwrap().take();
        if let Some(result) = taken {
            if result.is_ok() {
                self.appealing = None;
                self.appeal_text.clear();
                self.fetch_security();
            }
            self.appeal_status = Some(result);
        }
        if let Some(result) = self.item_shared.lock().unwrap().take() {
            self.item_status = Some(result);
            self.last_fetch = None;
        }
        let taken = self.account_found.lock().unwrap().take();
        if let Some(result) = taken {
            self.account_busy = false;
            if result.is_ok() {
                self.account_offline = false;
            }
            match result {
                Ok(Some(mut profile)) => {
                    self.guest = false;
                    let old = self.account.take().filter(|a| a.player_id == profile.player_id);
                    if let Some(old) = &old {
                        if self.account_name == old.name {
                            self.account_name = profile.name.clone();
                        }
                        if self.account_about == old.about {
                            self.account_about = profile.about.clone();
                        }
                        if let Some(look) = &self.look_to_save {
                            profile.look = look.clone();
                        }
                    } else {
                        // Kept on this computer, to switch back to after signing out.
                        if crate::accounts::remember(&profile.name).is_ok() {
                            self.saved_accounts = None;
                        }
                        self.account_name = profile.name.clone();
                        self.account_about = profile.about.clone();
                        self.look_to_save = None;
                        self.fetch_security();
                        self.family.fetch(self.client());
                    }
                    if old.is_none_or(|o| o.look != profile.look) && profile.look.is_object() {
                        self.account_look = Some(profile.look.clone());
                    }
                    self.account = Some(profile);
                }
                Ok(None) => {
                    self.account = None;
                    self.look_to_save = None;
                    // A guest: back to the usual look, once.
                    if !self.guest {
                        self.guest = true;
                        self.account_look = Some(Json::Null);
                    }
                }
                Err(e) if e == playlibre_hub::SIGNED_OUT => self.signed_out(),
                Err(e) => {
                    if !self.account_offline {
                        self.account_offline = true;
                        let me = crate::identity().ok().map(|me| me.player_id());
                        self.offline_name = Some(
                            crate::accounts::saved()
                                .into_iter()
                                .find(|a| Some(&a.player_id) == me.as_ref())
                                .map(|a| a.name),
                        );
                    }
                    self.account_status = Some(Err(e));
                }
            }
        }
        if let Some(result) = self.account_saved.lock().unwrap().take() {
            self.account_busy = false;
            if result.is_ok() {
                // Look again, for the games and the name as the Hub has it.
                self.account_hub = None;
                self.account_email.clear();
                self.password.clear();
                self.password_again.clear();
            }
            self.account_status = Some(result);
        }
        self.family.tick();
        if self.community_hidden() {
            self.servers.retain(|s| !is_community(s));
        }
        let taken = self.security_found.lock().unwrap().take();
        match taken {
            Some(Ok(security)) => self.security = Some(security),
            Some(Err(e)) if e == playlibre_hub::SIGNED_OUT => self.signed_out(),
            _ => {}
        }
        let taken = self.recovery_done.lock().unwrap().take();
        match taken {
            Some(Ok(codes)) => {
                self.recovery_codes = Some(codes);
                self.fetch_security();
            }
            Some(Err(e)) => self.two_step_status = Some(Err(e)),
            None => {}
        }
        let taken = self.moved_done.lock().unwrap().take();
        if let Some(result) = taken {
            self.password_busy = false;
            match result {
                Ok(said) => {
                    self.out_password.clear();
                    self.out_code.clear();
                    self.account_changed(Ok(said));
                }
                Err(e) => self.two_step_status = Some(Err(e)),
            }
        }
        let taken = self.close_done.lock().unwrap().take();
        if let Some(result) = taken {
            self.password_busy = false;
            match result {
                Ok(said) => {
                    self.close_name.clear();
                    let done = crate::accounts::signed_out().map(|()| said);
                    self.account_changed(done);
                }
                Err(e) => self.data_status = Some(Err(e)),
            }
        }
        let taken = self.data_done.lock().unwrap().take();
        if let Some(result) = taken {
            match result {
                Ok(json) => {
                    self.ctx_copy = Some(json);
                    self.data_status = Some(Ok("Copied.".to_owned()));
                }
                Err(e) => self.data_status = Some(Err(e)),
            }
        }
        let taken = self.reset_done.lock().unwrap().take();
        if let Some(result) = taken {
            self.password_busy = false;
            self.reset_sent |= result.is_ok();
            self.password_status = Some(result);
        }
        let taken = self.two_step_done.lock().unwrap().take();
        if let Some(result) = taken {
            self.password_busy = false;
            if result.is_ok() {
                self.two_step_secret = None;
                self.two_step_code.clear();
                self.fetch_security();
            }
            self.two_step_status = Some(result);
        }
        let taken = self.email_done.lock().unwrap().take();
        if let Some(result) = taken {
            self.email_busy = false;
            if result.is_ok() {
                self.email_code.clear();
                self.fetch_security();
            }
            self.email_status = Some(result);
        }
        if let Some(result) = self.password_done.lock().unwrap().take() {
            self.password_busy = false;
            self.needs_code = matches!(&result, Err(e) if e == playlibre_hub::NEEDS_CODE);
            let signing_in = self.signing_in.take();
            if result.is_ok() {
                self.signed_in_as = signing_in;
                self.password.clear();
                self.password_again.clear();
                self.sign_in_password.clear();
                self.sign_in_code.clear();
                self.reset_open = false;
                self.reset_sent = false;
                self.reset_code.clear();
                self.reset_two_step.clear();
                self.reset_password.clear();
                self.reset_again.clear();
                // A sign-in may have changed whose account this is.
                self.account_hub = None;
            }
            self.weak_password = None;
            self.password_status = Some(result);
        }
        let published = self.published.lock().unwrap().take();
        if let Some(result) = published {
            self.publishing = false;
            self.publish_status = Some(result.map(|(said, id)| {
                self.published_game = Some(id);
                said
            }));
            self.publish_games = None;
            self.load_publish_games();
            if let Some((game_id, _)) = self.publish_places.take() {
                self.load_places(&game_id);
            }
        }
        if let Some(Ok(places)) = self.publish_places_slot.lock().unwrap().take() {
            self.publish_places = Some(places);
        }
        if let Some(result) = self.publish_games_slot.lock().unwrap().take() {
            self.publish_games_loading = false;
            self.publish_games = Some(publish_games(self.client().url(), result.unwrap_or_default()));
        }
        if let Some(result) = self.fetched.lock().unwrap().take() {
            self.fetching = false;
            match result {
                Ok(servers) => {
                    self.servers = servers;
                    self.error = None;
                    self.offline = None;
                }
                Err(e) => {
                    self.offline = Some(crate::offline::Offline::from_error(&e));
                    self.servers.clear();
                    self.error = Some(e);
                }
            }
        }
    }

    pub fn offline(&self) -> Option<crate::offline::Offline> {
        self.offline
    }

    pub(crate) fn keep_lists(&self) {
        crate::offline::save(&crate::offline::Saved {
            games: self.games.clone(),
            official: self.official.clone(),
            charts: self.social.charts.clone(),
            for_you: self.social.for_you.clone(),
        });
    }

    /// Made-up lists for tests, with the Hub out of reach.
    #[cfg(test)]
    pub(crate) fn fake_lists(&mut self, games: Vec<GameInfo>, official: Vec<OfficialGame>) {
        self.hub_address = "http://127.0.0.1:9".into();
        self.games = games;
        self.official = official;
        self.last_fetch = Some(Instant::now() + Duration::from_secs(3600));
    }

    /// Looks again when the lists are more than a few seconds old.
    pub fn refresh_if_old(&mut self) {
        if self.last_fetch.is_none_or(|t| t.elapsed() > Duration::from_secs(5)) {
            self.refresh();
        }
    }

    pub fn refresh(&mut self) {
        if self.fetching {
            return;
        }
        if self.last_fetch.is_none() && self.games.is_empty() && self.official.is_empty() {
            let saved = crate::offline::load();
            self.games = saved.games;
            self.official = saved.official;
            if self.social.charts.charts.is_empty() {
                self.social.charts = saved.charts;
                self.social.for_you = saved.for_you;
            }
        }
        self.fetching = true;
        self.last_fetch = Some(Instant::now());
        let client = self.client();
        let search = self.search.clone();
        let out = self.fetched.clone();
        let games = self.fetched_games.clone();
        let items = self.fetched_items.clone();
        let official = self.fetched_official.clone();
        std::thread::spawn(move || {
            *out.lock().unwrap() = Some(client.servers(&search));
            *games.lock().unwrap() = Some(client.games(&search));
            *official.lock().unwrap() = Some(client.official());
            *items.lock().unwrap() = Some(client.catalog(""));
        });
    }

    /// Publishes `place` (a saved game) to the Hub as `title`, or puts out
    /// a new version if this computer published it before under `key`.
    pub(crate) fn set_sign_in_name(&mut self, name: &str) {
        self.sign_in_name = name.to_owned();
    }

    pub fn load_publish_games(&mut self) {
        if self.publish_games_loading {
            return;
        }
        self.publish_games_loading = true;
        let client = self.client();
        let out = self.publish_games_slot.clone();
        std::thread::spawn(move || {
            let result = crate::identity().and_then(|me| {
                let id = me.player_id();
                let time = playlibre_hub::hub_now_ms();
                client.my_games(&id, time, &me.sign(&playlibre_hub::creator_message(&id, time)))
            });
            *out.lock().unwrap() = Some(result);
        });
    }

    pub fn load_places(&mut self, game_id: &str) {
        if self.publish_places.as_ref().is_some_and(|(id, _)| id == game_id) {
            return;
        }
        self.publish_places = None;
        let client = self.client();
        let id = game_id.to_owned();
        let out = self.publish_places_slot.clone();
        std::thread::spawn(move || {
            let result = client.places(&id).map(|places| (id, places));
            *out.lock().unwrap() = Some(result);
        });
    }

    pub fn publish_place(
        &mut self,
        key: String,
        game_id: String,
        place_id: i64,
        name: String,
        place: String,
    ) {
        if self.publishing {
            return;
        }
        self.publishing = true;
        self.publish_status = None;
        let client = self.client();
        let hub = client.url().to_owned();
        let out = self.published.clone();
        std::thread::spawn(move || {
            let result = crate::identity().and_then(|me| {
                let place = crate::hub_assets::upload(&client, &place)?;
                let mut change = PlaceChange {
                    player_id: me.player_id(),
                    time: playlibre_hub::hub_now_ms(),
                    place_id,
                    name: name.clone(),
                    place: Some(place),
                    signature: String::new(),
                };
                change.signature = me.sign(&place_message(&change.player_id, &game_id, &change));
                let places = client.change_place(&game_id, &change)?;
                let done = match place_id {
                    0 => places.iter().filter(|p| p.name == name).max_by_key(|p| p.place_id),
                    id => places.iter().find(|p| p.place_id == id),
                }
                .ok_or("The Hub didn't keep the place.")?;
                let mut known = read_published();
                let title = known
                    .values()
                    .find(|m| m["hub"] == hub.as_str() && m["game_id"] == game_id.as_str())
                    .and_then(|m| m["title"].as_str())
                    .unwrap_or_default()
                    .to_owned();
                known.insert(
                    key,
                    json!({ "hub": hub, "game_id": game_id, "title": title, "place_id": done.place_id }),
                );
                let _ = std::fs::create_dir_all(data_dir())
                    .and_then(|_| std::fs::write(published_file(), Json::Object(known).to_string()));
                let said = if done.version == 1 {
                    format!("Added {}.", done.name)
                } else {
                    format!("Version {} of {} is out.", done.version, done.name)
                };
                Ok((said, game_id.clone()))
            });
            *out.lock().unwrap() = Some(result);
        });
    }

    pub fn publish(
        &mut self,
        key: String,
        target: Option<String>,
        title: String,
        description: String,
        place: String,
    ) {
        if self.publishing {
            return;
        }
        self.publishing = true;
        self.publish_status = None;
        let client = self.client();
        let author = self.name.trim().to_owned();
        let out = self.published.clone();
        std::thread::spawn(move || {
            let place = match crate::hub_assets::upload(&client, &place) {
                Ok(place) => place,
                Err(e) => {
                    *out.lock().unwrap() = Some(Err(e));
                    return;
                }
            };
            // The copy hosts the creator lets host it get: every script made
            // as hard to read as it can be (see `shield::harden`).
            let host_place = host_copy(&place);
            let hub = client.url().to_owned();
            let mut known = read_published();
            let secret = target.as_deref().and_then(|id| {
                known
                    .values()
                    .filter(|m| m["hub"] == hub.as_str() && m["game_id"] == id)
                    .find_map(|m| m["secret"].as_str())
                    .map(str::to_owned)
            });
            let me = crate::identity().ok();
            let signed = |game: &mut Publish, into: bool| {
                if let Some(me) = &me {
                    game.author_id = Some(me.player_id());
                    let message = match &game.game_id {
                        Some(id) if into => playlibre_hub::publish_into_message(id, &game.secret),
                        _ => playlibre_hub::publish_message(&game.secret),
                    };
                    game.author_signature = Some(me.sign(&message));
                }
            };
            let mut game = Publish {
                game_id: target.clone(),
                secret: secret.clone().unwrap_or_else(playlibre_hub::new_secret),
                title: title.clone(),
                author,
                description,
                place,
                author_id: None,
                author_signature: None,
                host_place,
            };
            signed(&mut game, secret.is_none());
            let mut result = client.publish(&game);
            if game.game_id.is_some() && result.as_ref().is_err_and(|e| e.contains("someone else published"))
            {
                game.secret = playlibre_hub::new_secret();
                signed(&mut game, true);
                result = client.publish(&game);
            }
            if result.as_ref().is_err_and(|e| e.contains("no published game")) {
                game.game_id = None;
                game.secret = playlibre_hub::new_secret();
                signed(&mut game, false);
                result = client.publish(&game);
            }
            let said = result.map(|done| {
                for m in known.values_mut() {
                    if m["hub"] == hub.as_str()
                        && m["game_id"] == done.game_id.as_str()
                        && m["place_id"].is_null()
                    {
                        m["secret"] = json!(game.secret);
                    }
                }
                known.insert(
                    key,
                    json!({ "hub": hub, "game_id": done.game_id, "secret": game.secret, "title": title }),
                );
                let _ = std::fs::create_dir_all(data_dir())
                    .and_then(|_| std::fs::write(published_file(), Json::Object(known).to_string()));
                let said = if done.version == 1 {
                    "Published. Anyone can find it Online.".to_owned()
                } else {
                    format!("Version {} is out.", done.version)
                };
                (said, done.game_id)
            });
            *out.lock().unwrap() = Some(said);
        });
    }

    /// Reports a game or item (`kind`) to the Hub, signed as this player.
    fn report(&mut self, kind: &'static str, target: String, reason: &'static str, evidence: String) {
        let client = self.client();
        // A player reported from a game: the server it happened on, so
        // moderators see where, and who hosted it.
        let server_id = match kind {
            "player" => self.social.joined.as_ref().map(|s| s.server_id.clone()),
            _ => None,
        };
        let out = self.reported.clone();
        self.reported_kind = Some(kind);
        std::thread::spawn(move || {
            let result = crate::identity().and_then(|me| {
                let reporter_id = me.player_id();
                let time = playlibre_hub::hub_now_ms() / 1000;
                let message = playlibre_hub::report_message_on(
                    &reporter_id,
                    kind,
                    &target,
                    reason,
                    &evidence,
                    time,
                    server_id.as_deref(),
                );
                let report = Report {
                    signature: me.sign(&message),
                    reporter_id,
                    kind: kind.into(),
                    target,
                    reason: reason.into(),
                    evidence,
                    time,
                    server_id,
                };
                client.report(&report)?;
                Ok(if kind == "player" || kind == "server" {
                    "Thanks, a moderator will look at it.".to_owned()
                } else {
                    "Thanks, the Hub has your report. Enough reports hide it until someone looks.".to_owned()
                })
            });
            *out.lock().unwrap() = Some(result);
        });
    }

    /// Shares a hat made in the editor in the catalog, signed as this player.
    pub fn share_hat(&mut self, hat: &playlibre_engine::character::CustomHat) {
        let client = self.client();
        let (name, data) = (hat.name.trim().to_owned(), hat.to_json());
        let out = self.item_shared.clone();
        std::thread::spawn(move || {
            let result = crate::identity().and_then(|me| {
                let creator_id = me.player_id();
                let time = playlibre_hub::hub_now_ms() / 1000;
                let signature = me.sign(&playlibre_hub::item_message(&creator_id, &name, "hat", &data, time));
                let item = NewItem { creator_id, name, kind: "hat".into(), data, time, signature };
                let shared = client.share_item(&item)?;
                Ok(format!("{} is in the Marketplace.", shared.name))
            });
            *out.lock().unwrap() = Some(result);
        });
    }

    fn wallet_send(&mut self, action: WalletAction) {
        if self.wallet_busy {
            return;
        }
        self.wallet_busy = true;
        self.wallet_fetched = Some(Instant::now());
        let now = playlibre_hub::hub_now_ms();
        self.wallet_time = now.max(self.wallet_time + 1);
        let (time, client, out) = (self.wallet_time, self.client(), self.wallet_found.clone());
        std::thread::spawn(move || {
            let result = crate::identity().and_then(|me| {
                let player_id = me.player_id();
                match action {
                    WalletAction::Read => client.wallet(
                        &player_id,
                        time,
                        &me.sign(&playlibre_hub::wallet_message(&player_id, time)),
                    ),
                    WalletAction::Buy(item_id, price) => {
                        let signature =
                            me.sign(&playlibre_hub::buy_message(&player_id, &item_id, price, time));
                        client.buy_item(&playlibre_hub::Buy { player_id, item_id, price, time, signature })
                    }
                }
            });
            *out.lock().unwrap() = Some(result);
        });
    }

    /// Reads the wallet again when it is a minute old.
    fn keep_wallet_fresh(&mut self) {
        let every = Duration::from_secs(if self.buy_credits.paying() { 4 } else { 60 });
        if self.account.is_some() && self.wallet_fetched.is_none_or(|t| t.elapsed() > every) {
            self.wallet_send(WalletAction::Read);
        }
    }

    /// The signed-in account's Credits and their name, for the top bar.
    pub fn balance(&mut self) -> Option<(i64, String)> {
        self.keep_wallet_fresh();
        self.account.as_ref()?;
        self.wallet.as_ref().map(|w| (w.balance, w.currency.clone()))
    }

    fn is_mine(&self, game_id: &str) -> bool {
        self.games.iter().any(|g| g.game_id == game_id && is_me(g.author_id.as_deref()))
    }

    pub fn is_admin(&self) -> bool {
        self.account.as_ref().is_some_and(|p| p.admin)
    }

    /// Whether this account may put hats in the catalog: for now only
    /// Hat-Makers (the Hub's owners give it out, and are ones themselves).
    pub fn may_make_items(&self) -> bool {
        self.account.as_ref().is_some_and(|p| p.hat_maker || p.admin)
    }

    fn wallet_row(&mut self, ui: &mut egui::Ui) {
        if self.account.is_none() {
            return;
        }
        self.keep_wallet_fresh();
        ui.horizontal(|ui| match &self.wallet {
            Some(w) => {
                ui.strong(format!("{} {}", w.balance, w.currency));
                match w.may_spend {
                    Some(0) => {
                        ui.label(RichText::new("Spending is off").color(crate::theme::MUTED));
                    }
                    Some(left) => {
                        ui.label(
                            RichText::new(format!("{left} left to spend this month"))
                                .color(crate::theme::MUTED),
                        );
                    }
                    None => {}
                }
            }
            None => {
                ui.spinner();
            }
        });
        if let Some(e) = &self.wallet_error {
            ui.colored_label(egui::Color32::from_rgb(220, 90, 80), e);
        }
    }

    /// What the signed-in account owns or made, to wear.
    pub fn inventory(&mut self) -> Vec<Item> {
        self.keep_wallet_fresh();
        self.wallet.as_ref().map(|w| w.items.clone()).unwrap_or_default()
    }

    pub fn inventory_loading(&self) -> bool {
        self.account.is_some() && self.wallet.is_none()
    }

    fn has_item(&self, item: &Item) -> bool {
        self.account.as_ref().is_some_and(|a| a.player_id == item.creator_id)
            || self.wallet.as_ref().is_some_and(|w| w.owned.contains(&item.item_id))
    }

    fn shop_refresh(&mut self) {
        let q = &self.shop_query;
        let key = format!("{}|{}|{}|{}", q.search.trim(), q.kind, q.sort, q.price);
        if self.shop_key.as_ref() == Some(&key)
            && self.shop_fetched.is_some_and(|t| t.elapsed() < Duration::from_secs(30))
        {
            return;
        }
        self.shop_key = Some(key);
        self.shop_fetched = Some(Instant::now());
        let (client, out) = (self.client(), self.shop_found.clone());
        let (search, kind, sort, price) = (q.search.trim().to_owned(), q.kind, q.sort, q.price);
        std::thread::spawn(move || {
            *out.lock().unwrap() = Some(client.shop(&search, kind, sort, price));
        });
    }

    /// The Marketplace tab: hats and clothes to buy or get.
    pub fn market_ui(&mut self, ui: &mut egui::Ui) {
        /// A card's width: 150 inside, the margins and its edge.
        const MARKET_CARD: f32 = 150.0 + 2.0 * 10.0 + 2.0;
        use crate::i18n::t;
        if let Some(found) = self.shop_found.lock().unwrap().take() {
            match found {
                Ok(list) => {
                    self.shop_list = list;
                    self.shop_error = None;
                }
                Err(e) => self.shop_error = Some(e),
            }
        }
        self.shop_refresh();
        crate::theme::heading(ui, t("Marketplace"));
        ui.horizontal(|ui| {
            let typed = ui.add(
                egui::TextEdit::singleline(&mut self.shop_query.search)
                    .hint_text(t("Search"))
                    .desired_width(260.0),
            );
            if typed.lost_focus() {
                self.shop_key = None;
            }
        });
        ui.add_space(6.0);
        let q = &mut self.shop_query;
        for (choices, chosen) in [
            (&[("", "All"), ("hat", "Hats")][..], &mut q.kind),
            (&[("", "Any price"), ("free", "Free"), ("paid", "Paid")][..], &mut q.price),
            (
                &[
                    ("", "Popular"),
                    ("new", "New"),
                    ("cheap", "Lowest price"),
                    ("dear", "Highest price"),
                    ("name", "Name"),
                ][..],
                &mut q.sort,
            ),
        ] {
            ui.horizontal_wrapped(|ui| {
                for (value, label) in choices {
                    if ui.selectable_label(*chosen == *value, t(label)).clicked() {
                        *chosen = *value;
                    }
                }
            });
        }
        ui.add_space(6.0);
        self.wallet_row(ui);
        if let Some(e) = &self.shop_error {
            crate::report::error(ui, e);
        } else if self.shop_list.is_empty() {
            ui.label(RichText::new(t("Nothing here yet.")).color(crate::theme::MUTED));
        }
        let mut buying = None;
        let mut reporting = None;
        let list = self.shop_list.clone();
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(12.0, 12.0);
            for item in &list {
                // A card is a frame, which the row doesn't wrap by itself:
                // start the next row when this card wouldn't fit (a tall,
                // narrow window would otherwise push cards off its edge).
                if ui.cursor().min.x > ui.max_rect().left() + 1.0
                    && ui.cursor().min.x + MARKET_CARD > ui.max_rect().right()
                {
                    ui.end_row();
                }
                let has = self.has_item(item);
                crate::theme::panel().inner_margin(10.0).show(ui, |ui| {
                    ui.set_width(150.0);
                    ui.vertical(|ui| {
                        item_picture(ui, item, 150.0);
                        ui.strong(&item.name);
                        let kind = match item.kind.as_str() {
                            "hat" => t("Hat"),
                            "shirt" => t("Shirt"),
                            _ => t("Trousers"),
                        };
                        ui.label(
                            RichText::new(format!("{kind} · {}", item.creator))
                                .small()
                                .color(crate::theme::MUTED),
                        );
                        let price = if item.price == 0 {
                            t("Free").to_owned()
                        } else {
                            format!("{} {}", crate::theme::icon::COIN, item.price)
                        };
                        ui.label(RichText::new(price).strong());
                        ui.horizontal(|ui| {
                            if self.account.is_none() {
                                ui.add_enabled(false, egui::Button::new(t("Get")));
                            } else if has {
                                ui.add_enabled(false, egui::Button::new(t("Owned")));
                            } else {
                                let label = if item.price == 0 {
                                    t("Get").to_owned()
                                } else {
                                    crate::i18n::tf("Buy for {price}", &[("price", &item.price)])
                                };
                                if ui.add_enabled(!self.wallet_busy, egui::Button::new(label)).clicked() {
                                    buying = Some((item.item_id.clone(), item.price));
                                }
                            }
                            if report_button(ui, "item") {
                                reporting =
                                    Some(("item", item.item_id.clone(), item.name.clone(), String::new()));
                            }
                        });
                    });
                });
            }
        });
        if reporting.is_some() {
            self.reporting = reporting;
            self.report_status = None;
        }
        self.report_row(ui);
        if let Some((id, price)) = buying {
            self.wallet_send(WalletAction::Buy(id, price));
        }
    }

    /// Tells the Hub an item was put on, for its count.
    pub fn wore(&self, item_id: &str) {
        let (client, id) = (self.client(), item_id.to_owned());
        std::thread::spawn(move || {
            let _ = client.wore(&id);
        });
    }

    /// Asks why, when the ⚑ beside a game or hat was pressed, and shows
    /// what the Hub said about the report.
    /// Starts reporting a player met in a game.
    pub fn report_player(&mut self, name: &str, evidence: String) {
        self.reporting = Some(("player", name.to_owned(), name.to_owned(), evidence));
        self.report_status = None;
    }

    /// Starts reporting a server on the list.
    pub fn report_server(&mut self, server: &ServerInfo) {
        self.reporting = Some(("server", server.server_id.clone(), server.name.clone(), String::new()));
        self.report_status = None;
    }

    pub fn reporting_server(&self) -> bool {
        self.reporting.as_ref().is_some_and(|r| r.0 == "server")
            || (self.report_status.is_some() && self.reported_kind == Some("server"))
    }

    pub fn reporting_player(&self) -> bool {
        self.reporting.as_ref().is_some_and(|r| r.0 == "player") || self.report_status.is_some()
    }

    pub(crate) fn report_row(&mut self, ui: &mut egui::Ui) {
        if let Some((kind, target, name, evidence)) = self.reporting.clone() {
            let mut done = false;
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(format!("{} Report {name} for:", crate::theme::icon::FLAG)).strong());
                for reason in REPORT_REASONS {
                    if ui.button(reason).clicked() {
                        self.report(kind, target.clone(), reason, evidence.clone());
                        done = true;
                    }
                }
                if ui.button("Cancel").clicked() {
                    done = true;
                }
            });
            if done {
                self.reporting = None;
            }
        }
        self.show_report_status(ui);
    }

    fn show_report_status(&self, ui: &mut egui::Ui) {
        match &self.report_status {
            Some(Ok(said)) => {
                ui.colored_label(crate::theme::GREEN, said);
            }
            Some(Err(why)) => {
                crate::report::error(ui, why);
            }
            None => {}
        }
    }

    pub fn account_known(&self) -> bool {
        !self.account_busy && self.account_hub.as_deref() == Some(self.hub_address.as_str())
    }

    /// The account's look when it first arrives or changes on the Hub (it
    /// was saved on the website or another computer), or `Null` once the
    /// Hub says this computer has no account.
    pub fn take_account_look(&mut self) -> Option<Json> {
        self.account_look.take()
    }

    /// Whether the Hub said this computer has no account. Guests play with
    /// the usual look; picking a look needs an account.
    pub fn is_guest(&self) -> bool {
        self.account.is_none() && self.guest
    }

    pub fn save_look(&mut self, look: Json) {
        if let Some(account) = &mut self.account
            && account.look != look
        {
            account.look = look.clone();
            self.look_to_save = Some(look);
        }
    }

    fn signed_time(&mut self) -> i64 {
        let now = playlibre_hub::hub_now_ms() / 1000;
        self.account_time = now.max(self.account_time + 1);
        self.account_time
    }

    fn send_look(&mut self) {
        let saved = self.look_saved.lock().unwrap().take();
        if let Some(result) = saved {
            self.look_saving = false;
            match result {
                Ok(()) => self.look_error = None,
                Err(e) if e == playlibre_hub::SIGNED_OUT => self.signed_out(),
                Err(e) => {
                    // Not saved: look the account up again, so this computer
                    // goes back to the look the Hub (and so everyone) has.
                    self.look_error = Some(e);
                    self.account_checked = None;
                }
            }
        }
        if self.look_saving || self.account_busy {
            return;
        }
        let (Some(account), Some(look)) = (&self.account, self.look_to_save.take()) else { return };
        let (name, about) = (account.name.clone(), account.about.clone());
        let time = self.signed_time();
        self.look_saving = true;
        let client = self.client();
        let out = self.look_saved.clone();
        std::thread::spawn(move || {
            let result = crate::identity().and_then(|me| {
                let player_id = me.player_id();
                let message = playlibre_hub::account_message(&player_id, &name, &about, &look, time);
                client.update_account(&AccountUpdate {
                    work: None,
                    email: None,
                    under_13: false,
                    terms: 0,
                    signature: me.sign(&message),
                    player_id,
                    name,
                    about,
                    look,
                    time,
                })
            });
            *out.lock().unwrap() = Some(result);
        });
    }

    /// Looks up this player's account on the Hub, once for each Hub.
    pub fn refresh_account(&mut self) {
        self.account_checked = None;
        self.look_up_account();
    }

    pub fn look_up_account(&mut self) {
        self.send_look();
        let same_hub = self.account_hub.as_deref() == Some(self.hub_address.as_str());
        let recent = self.account_checked.is_some_and(|at| at.elapsed() < Duration::from_secs(30));
        if self.account_busy || self.look_saving || self.look_to_save.is_some() || (same_hub && recent) {
            return;
        }
        self.account_checked = Some(Instant::now());
        self.account_hub = Some(self.hub_address.clone());
        self.account_busy = true;
        let client = self.client();
        let out = self.account_found.clone();
        std::thread::spawn(move || {
            let result = crate::identity().and_then(|me| client.profile(&me.player_id()));
            *out.lock().unwrap() = Some(result);
        });
    }

    /// Claims the account name (or saves changes), with `look` as the avatar.
    fn save_account(&mut self, look: Json) {
        if self.account_busy {
            return;
        }
        self.account_busy = true;
        self.account_status = None;
        let client = self.client();
        let (name, about) = (self.account_name.trim().to_owned(), self.account_about.trim().to_owned());
        let new = self.account.is_none();
        let under_13 = new && self.family.under_13();
        let email = Some(self.account_email.trim().to_owned()).filter(|e| new && !under_13 && !e.is_empty());
        let birthday = self.family.ready().filter(|_| new);
        let out = self.account_saved.clone();
        let time = self.signed_time();
        let password = new.then(|| (self.password.clone(), self.signed_time()));
        self.look_to_save = None;
        std::thread::spawn(move || {
            let result = crate::identity().and_then(|me| {
                let player_id = me.player_id();
                let message = playlibre_hub::account_message(&player_id, &name, &about, &look, time);
                let account = AccountUpdate {
                    // Only a new account needs the bot check worked out.
                    work: new.then(|| playlibre_hub::account_work(&player_id, &name)),
                    email: email.clone(),
                    under_13,
                    terms: if new { playlibre_hub::TERMS_VERSION } else { 0 },
                    signature: me.sign(&message),
                    player_id,
                    name: name.clone(),
                    about,
                    look,
                    time,
                };
                client.update_account(&account)?;
                if let Some((born, parent)) = birthday {
                    family::set_birthday(&client, born, parent)?;
                }
                if let Some((password, time)) = password {
                    client.set_password(&playlibre_hub::seal_password(&me.secret_bytes(), &password, time)?)?;
                }
                Ok(match &email {
                    Some(email) => format!(
                        "Welcome, {name}! We sent a code to {email}: type it below to prove the email is yours."
                    ),
                    None => format!("Saved. You are {name}."),
                })
            });
            *out.lock().unwrap() = Some(result);
        });
    }

    /// Seals this computer's identity key with the password typed, and
    /// keeps it on the Hub for signing in elsewhere.
    fn set_password(&mut self) {
        if self.password_busy {
            return;
        }
        self.password_busy = true;
        self.password_status = None;
        let client = self.client();
        let password = self.password.clone();
        let out = self.password_done.clone();
        std::thread::spawn(move || {
            let result = crate::identity().and_then(|me| {
                let time = playlibre_hub::hub_now_ms() / 1000;
                let set = playlibre_hub::seal_password(&me.secret_bytes(), &password, time)?;
                client.set_password(&set)?;
                crate::accounts::clear_weak_password();
                Ok("Password set. Sign in with your name and it on any computer.".to_owned())
            });
            *out.lock().unwrap() = Some(result);
        });
    }

    /// Signs in with a name and password, and keeps that account's key on
    /// this computer in place of the one here (which is kept beside it).
    fn sign_in(&mut self) {
        if self.password_busy {
            return;
        }
        self.password_busy = true;
        self.password_status = None;
        let client = self.client();
        let (name, password) = (self.sign_in_name.trim().to_owned(), self.sign_in_password.clone());
        self.signing_in = Some(name.clone());
        let code = Some(self.sign_in_code.trim().to_owned()).filter(|c| !c.is_empty());
        let out = self.password_done.clone();
        std::thread::spawn(move || {
            let result = client.sign_in_on(&name, &password, code.as_deref(), Some(&device_name())).and_then(|(key, session)| {
                let me = playlibre_net::Identity::from_secret_bytes(&key);
                crate::accounts::set_session(&me.player_id(), &session);
                let kept = me
                    .save_replacing(&crate::identity_path())
                    .map_err(|e| format!("Signed in, but could not save the key here: {e}"))?;
                // The password typed is checked again here, so an account
                // with an easy one has to pick a better one to go on.
                if let Some(why) = playlibre_hub::password_problem(&password, &name) {
                    crate::accounts::mark_weak_password(&me.player_id(), &why)?;
                }
                Ok(match kept {
                    Some(old) => format!(
                        "Signed in as {name}. This computer's old key is kept at {}, in case you need it.",
                        old.display()
                    ),
                    None => format!("Signed in as {name}. This computer already had that account."),
                })
            });
            *out.lock().unwrap() = Some(result);
        });
    }

    /// Gives the account the email typed (or sends a new code to it).
    fn send_email_code(&mut self, email: String) {
        if self.email_busy {
            return;
        }
        self.email_busy = true;
        self.email_status = None;
        let client = self.client();
        let out = self.email_done.clone();
        std::thread::spawn(move || {
            let result = crate::identity().and_then(|me| {
                let time = playlibre_hub_now_ms();
                let set = playlibre_hub::EmailSet {
                    player_id: me.player_id(),
                    signature: me.sign(&playlibre_hub::email_message(&me.player_id(), &email, time)),
                    email: email.clone(),
                    time,
                };
                let sent = client.set_email(&set)?;
                Ok(if sent.verified {
                    format!("{email} is already proved.")
                } else if sent.sent {
                    format!("We sent a code to {email}. Type it below.")
                } else {
                    format!("Saved {email}. (The Hub can't send mail yet, so there's no code.)")
                })
            });
            *out.lock().unwrap() = Some(result);
        });
    }

    /// Sends in the code from the mail.
    fn verify_email_code(&mut self) {
        if self.email_busy {
            return;
        }
        self.email_busy = true;
        self.email_status = None;
        let client = self.client();
        let code = self.email_code.trim().to_owned();
        let out = self.email_done.clone();
        std::thread::spawn(move || {
            let result = crate::identity().and_then(|me| {
                let time = playlibre_hub_now_ms();
                client.verify_email(&playlibre_hub::EmailCode {
                    player_id: me.player_id(),
                    signature: me.sign(&playlibre_hub::email_code_message(&me.player_id(), &code, time)),
                    code,
                    time,
                })?;
                Ok("Your email is proved. Thanks!".to_owned())
            });
            *out.lock().unwrap() = Some(result);
        });
    }

    /// The account's email: add one, prove it with the mailed code, or see it's done.
    fn email_ui(&mut self, ui: &mut egui::Ui) {
        let Some(security) = self.security.clone() else { return };
        ui.add_space(10.0);
        ui.label(RichText::new("Email").strong());
        match &security.email {
            Some(email) if security.email_verified => {
                ui.colored_label(crate::theme::GREEN, format!("{email} (proved)"));
            }
            Some(email) if security.sends_mail => {
                ui.colored_label(
                    crate::theme::AMBER,
                    format!("Not proved yet: type the code we mailed to {email}."),
                );
                ui.horizontal(|ui| {
                    ui.label("Code from the mail");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.email_code).char_limit(6).desired_width(70.0),
                    );
                    let ready = self.email_code.trim().len() == 6 && !self.email_busy;
                    if ui.add_enabled(ready, egui::Button::new("Prove it")).clicked() {
                        self.verify_email_code();
                    }
                    if ui.add_enabled(!self.email_busy, egui::Button::new("Send again")).clicked() {
                        self.send_email_code(email.clone());
                    }
                });
            }
            Some(email) => {
                ui.label(RichText::new(email).color(crate::theme::TEXT));
            }
            None => {
                ui.colored_label(
                    crate::theme::AMBER,
                    "Your account has no email yet. Add one, so you can prove the account is yours.",
                );
            }
        }
        // A new address, for an account without one or to change it.
        ui.horizontal(|ui| {
            let label = if security.email.is_some() { "New email" } else { "Your email" };
            ui.label(label);
            ui.add(
                egui::TextEdit::singleline(&mut self.account_email)
                    .char_limit(254)
                    .hint_text("you@example.com")
                    .desired_width(220.0),
            );
            let email = self.account_email.trim().to_owned();
            let ready = playlibre_hub::valid_email(&email) && !self.email_busy;
            let button = if security.sends_mail { "Send code" } else { "Save" };
            if ui.add_enabled(ready, egui::Button::new(button)).clicked() {
                self.send_email_code(email);
                self.account_email.clear();
            }
            if self.email_busy {
                ui.spinner();
            }
        });
        match &self.email_status {
            Some(Ok(said)) => {
                ui.colored_label(crate::theme::GREEN, said);
            }
            Some(Err(why)) => {
                crate::report::error(ui, why);
            }
            None => {}
        }
    }

    fn standing_ui(&mut self, ui: &mut egui::Ui) {
        let Some(standing) = self.security.as_ref().map(|s| s.standing.clone()) else { return };
        let mut rows: Vec<(&'static str, i64, String)> = Vec::new();
        let lasts = |left: Option<i64>| match left {
            None => "for good".to_owned(),
            Some(secs) => format!("{} left", ago(secs).trim_end_matches(" ago")),
        };
        if let Some(b) = &standing.banned {
            rows.push(("ban", 0, format!("Banned: {} ({})", b.reason, lasts(b.left_secs))));
        }
        if let Some(m) = &standing.muted {
            rows.push(("mute", 0, format!("Muted: {} ({})", m.reason, lasts(m.left_secs))));
        }
        for w in &standing.warnings {
            rows.push(("warning", w.warning_id, format!("Warning: {} ({})", w.reason, ago(w.secs_ago))));
        }
        if rows.is_empty() {
            return;
        }
        ui.add_space(10.0);
        ui.label(RichText::new("Standing").strong());
        for (kind, warning_id, label) in rows {
            let sent = standing
                .appeals
                .iter()
                .find(|a| a.kind == kind && (kind != "warning" || a.warning_id == Some(warning_id)));
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(crate::theme::AMBER, &label);
                match sent {
                    Some(a) => {
                        let state = match a.state.as_str() {
                            "accepted" => "Appeal accepted",
                            "denied" => "Appeal denied",
                            _ => "Appeal sent",
                        };
                        let reply = if a.reply.is_empty() { String::new() } else { format!(": {}", a.reply) };
                        ui.label(RichText::new(format!("{state}{reply}")).color(crate::theme::MUTED));
                    }
                    None if self.appealing != Some((kind, warning_id))
                        && ui.small_button("Appeal").clicked() =>
                    {
                        self.appealing = Some((kind, warning_id));
                        self.appeal_text.clear();
                        self.appeal_status = None;
                    }
                    None => {}
                }
            });
            if sent.is_none() && self.appealing == Some((kind, warning_id)) {
                ui.add(
                    egui::TextEdit::multiline(&mut self.appeal_text)
                        .char_limit(playlibre_hub::MAX_APPEAL)
                        .hint_text("Why should it be lifted?")
                        .desired_rows(3),
                );
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(!self.appeal_text.trim().is_empty(), egui::Button::new("Send"))
                        .clicked()
                    {
                        self.send_appeal(kind, warning_id);
                    }
                    if ui.button("Cancel").clicked() {
                        self.appealing = None;
                    }
                });
            }
        }
        match &self.appeal_status {
            Some(Ok(said)) => {
                ui.colored_label(crate::theme::GREEN, said);
            }
            Some(Err(why)) => {
                crate::report::error(ui, why);
            }
            None => {}
        }
    }

    fn send_appeal(&mut self, kind: &'static str, warning_id: i64) {
        let client = self.client();
        let text = self.appeal_text.trim().to_owned();
        let out = self.appeal_done.clone();
        std::thread::spawn(move || {
            let result = crate::identity().and_then(|me| {
                let player_id = me.player_id();
                let time = playlibre_hub_now_ms();
                let signature =
                    me.sign(&playlibre_hub::appeal_message(&player_id, kind, warning_id, &text, time));
                client.appeal(&playlibre_hub::AppealAsk {
                    player_id,
                    kind: kind.into(),
                    warning_id,
                    text,
                    time,
                    signature,
                })?;
                Ok("Sent. A moderator will look at it.".to_owned())
            });
            *out.lock().unwrap() = Some(result);
        });
    }

    /// Asks the Hub how this account is kept safe (only its owner may).
    fn fetch_security(&mut self) {
        let client = self.client();
        let out = self.security_found.clone();
        std::thread::spawn(move || {
            let result = crate::identity().and_then(|me| {
                let id = me.player_id();
                let session = crate::accounts::session().or_else(|| {
                    let session = client.start_session(&me.secret_bytes(), &device_name()).ok()?;
                    crate::accounts::set_session(&id, &session);
                    Some(session)
                });
                let time = playlibre_hub_now_ms();
                let signature = me.sign(&playlibre_hub::security_message(&id, time));
                client.security_on(&id, time, &signature, session.as_deref())
            });
            *out.lock().unwrap() = Some(result);
        });
    }

    /// Turns two-step sign-in on (with `secret`) or off, with a code from the app.
    fn change_two_step(&mut self, secret: Option<String>) {
        if self.password_busy {
            return;
        }
        self.password_busy = true;
        self.two_step_status = None;
        let client = self.client();
        let code = self.two_step_code.trim().to_owned();
        let out = self.two_step_done.clone();
        let codes_out = self.recovery_done.clone();
        std::thread::spawn(move || {
            let result = crate::identity().and_then(|me| {
                let turning_on = secret.is_some();
                let mut set = playlibre_hub::TwoStepSet {
                    player_id: me.player_id(),
                    secret,
                    code,
                    time: playlibre_hub_now_ms() / 1000,
                    signature: String::new(),
                };
                set.signature = me.sign(&playlibre_hub::two_step_message(&set));
                let codes = client.set_two_step(&set)?;
                if !codes.is_empty() {
                    *codes_out.lock().unwrap() = Some(Ok(codes));
                }
                Ok(if turning_on {
                    "Two-step sign-in is on. Signing in on another computer now needs a code from your app."
                        .to_owned()
                } else {
                    "Two-step sign-in is off.".to_owned()
                })
            });
            *out.lock().unwrap() = Some(result);
        });
    }

    fn signed_out(&mut self) {
        let said = crate::accounts::signed_out().map(|()| "This device was signed out.".to_owned());
        self.account_changed(said);
    }

    fn new_recovery_codes(&mut self) {
        let client = self.client();
        let out = self.recovery_done.clone();
        std::thread::spawn(move || {
            let result = crate::identity().and_then(|me| client.recovery_codes(&me.secret_bytes()));
            *out.lock().unwrap() = Some(result);
        });
    }

    fn sign_out_everywhere(&mut self) {
        if self.password_busy {
            return;
        }
        self.password_busy = true;
        self.two_step_status = None;
        let client = self.client();
        let name = self.account.as_ref().map(|a| a.name.clone()).unwrap_or_default();
        let password = self.out_password.clone();
        let code = Some(self.out_code.trim().to_owned()).filter(|c| !c.is_empty());
        let out = self.moved_done.clone();
        std::thread::spawn(move || {
            let result = crate::identity().and_then(|me| {
                let (key, session) = client.sign_out_everywhere(
                    &me.secret_bytes(),
                    &name,
                    &password,
                    code.as_deref(),
                    Some(&device_name()),
                )?;
                crate::accounts::moved_to(&key)?;
                crate::accounts::set_session(&playlibre_hub::player_id_of(&key), &session);
                Ok("Signed out everywhere else.".to_owned())
            });
            *out.lock().unwrap() = Some(result);
        });
    }

    fn close_account(&mut self) {
        if self.password_busy {
            return;
        }
        self.password_busy = true;
        self.data_status = None;
        let client = self.client();
        let out = self.close_done.clone();
        std::thread::spawn(move || {
            let result = crate::identity()
                .and_then(|me| client.close_account(&me.secret_bytes()))
                .map(|()| "Account closed.".to_owned());
            *out.lock().unwrap() = Some(result);
        });
    }

    fn fetch_my_data(&mut self) {
        self.data_status = None;
        let client = self.client();
        let out = self.data_done.clone();
        std::thread::spawn(move || {
            let result = crate::identity().and_then(|me| client.my_data(&me.secret_bytes()));
            *out.lock().unwrap() = Some(result);
        });
    }

    fn ask_reset(&mut self) {
        if self.password_busy {
            return;
        }
        self.password_busy = true;
        self.password_status = None;
        let client = self.client();
        let name = self.sign_in_name.trim().to_owned();
        let out = self.reset_done.clone();
        std::thread::spawn(move || {
            let result = client.ask_reset(&name).map(|()| "Code sent. Check your email.".to_owned());
            *out.lock().unwrap() = Some(result);
        });
    }

    fn finish_reset(&mut self) {
        if self.password_busy {
            return;
        }
        self.password_busy = true;
        self.password_status = None;
        let client = self.client();
        let name = self.sign_in_name.trim().to_owned();
        let code = self.reset_code.trim().to_owned();
        let two_step = Some(self.reset_two_step.trim().to_owned()).filter(|c| !c.is_empty());
        let password = self.reset_password.clone();
        let out = self.password_done.clone();
        std::thread::spawn(move || {
            let result = client
                .finish_reset(&name, &code, two_step.as_deref(), &password, Some(&device_name()))
                .and_then(|(key, session)| {
                    let me = playlibre_net::Identity::from_secret_bytes(&key);
                    me.save_replacing(&crate::identity_path())
                        .map_err(|e| format!("Could not save the key here: {e}"))?;
                    crate::accounts::set_session(&me.player_id(), &session);
                    Ok(format!("Password reset. Signed in as {name}."))
                });
            *out.lock().unwrap() = Some(result);
        });
    }

    fn reset_ui(&mut self, ui: &mut egui::Ui) {
        if !self.reset_open {
            if ui.small_button("Forgot password?").clicked() {
                self.reset_open = true;
                self.reset_sent = false;
                self.password_status = None;
            }
            return;
        }
        let name_ok = playlibre_hub::valid_account_name(self.sign_in_name.trim());
        ui.horizontal(|ui| {
            let label = if self.reset_sent { "Send again" } else { "Email me a code" };
            if ui.add_enabled(name_ok && !self.password_busy, egui::Button::new(label)).clicked() {
                self.ask_reset();
            }
            if ui.small_button("Cancel").clicked() {
                self.reset_open = false;
            }
        });
        if !self.reset_sent {
            return;
        }
        egui::Grid::new("account-reset-grid").num_columns(2).show(ui, |ui| {
            ui.label("Code from the email");
            ui.add(egui::TextEdit::singleline(&mut self.reset_code).char_limit(6));
            ui.end_row();
            if self.needs_code {
                ui.label("Two-step or recovery code");
                ui.add(egui::TextEdit::singleline(&mut self.reset_two_step).char_limit(12));
                ui.end_row();
            }
            ui.label("New password");
            password_box(ui, &mut self.reset_password, None);
            ui.end_row();
            ui.label("Again");
            password_box(ui, &mut self.reset_again, None);
            ui.end_row();
        });
        let problem = playlibre_hub::password_problem(&self.reset_password, self.sign_in_name.trim())
            .or_else(|| (self.reset_password != self.reset_again).then(|| "the two don't match".to_owned()));
        let ready = problem.is_none() && self.reset_code.trim().len() == 6 && !self.password_busy;
        if ui.add_enabled(ready, egui::Button::new("Reset password")).clicked() {
            self.finish_reset();
        }
        if let Some(problem) = problem.filter(|_| !self.reset_password.is_empty()) {
            ui.colored_label(crate::theme::AMBER, format!("Not yet: {problem}."));
        }
    }

    /// Two-step sign-in and recent sign-ins, for an account with a password.
    fn security_ui(&mut self, ui: &mut egui::Ui) {
        let Some(security) = self.security.clone() else { return };
        ui.add_space(10.0);
        ui.label(RichText::new("Two-step sign-in").strong());
        if !security.has_password {
            ui.label(RichText::new("Set a password first.").color(crate::theme::MUTED));
        } else if security.two_step {
            ui.colored_label(
                crate::theme::GREEN,
                "On: signing in on another computer needs a code from your app.",
            );
            ui.horizontal(|ui| {
                ui.label("Code from the app");
                ui.add(
                    egui::TextEdit::singleline(&mut self.two_step_code).char_limit(12).desired_width(70.0),
                );
                let ready = self.two_step_code.trim().len() >= 6 && !self.password_busy;
                if ui.add_enabled(ready, egui::Button::new("Turn off")).clicked() {
                    self.change_two_step(None);
                }
            });
        } else if let Some(secret) = self.two_step_secret.clone() {
            ui.label(
                RichText::new(
                    "Add PlayLibre to an authenticator app (Google Authenticator, Authy, 1Password…) with this setup key, then type the 6-digit code it shows.",
                )
                .color(crate::theme::MUTED),
            );
            ui.horizontal(|ui| {
                ui.label(RichText::new(&secret).monospace().color(crate::theme::TEXT));
                if ui.small_button("Copy").clicked() {
                    ui.ctx().copy_text(secret.clone());
                }
                if ui
                    .small_button("Copy link")
                    .on_hover_text("An otpauth:// link, for apps that take one")
                    .clicked()
                {
                    let link =
                        playlibre_hub::two_step_link(&secret, self.account_name.trim(), &self.hub_address);
                    ui.ctx().copy_text(link);
                }
            });
            ui.horizontal(|ui| {
                ui.label("Code from the app");
                ui.add(egui::TextEdit::singleline(&mut self.two_step_code).char_limit(7).desired_width(70.0));
                let ready = self.two_step_code.trim().len() >= 6 && !self.password_busy;
                if ui.add_enabled(ready, egui::Button::new("Turn on")).clicked() {
                    self.change_two_step(Some(secret.clone()));
                }
                if ui.button("Cancel").clicked() {
                    self.two_step_secret = None;
                }
            });
        } else {
            ui.label(
                RichText::new(
                    "Off. Turn it on so a stolen password alone can't get anyone into your account.",
                )
                .color(crate::theme::MUTED),
            );
            if ui.button("Set up two-step sign-in").clicked() {
                self.two_step_secret = Some(playlibre_hub::new_two_step_secret());
                self.two_step_code.clear();
            }
        }
        match &self.two_step_status {
            Some(Ok(said)) => {
                ui.colored_label(crate::theme::GREEN, said);
            }
            Some(Err(why)) => {
                crate::report::error(ui, why);
            }
            None => {}
        }
        if security.two_step {
            ui.horizontal(|ui| {
                ui.label(format!("Recovery codes left: {}", security.recovery_codes_left));
                if ui.small_button("New codes").clicked() {
                    self.new_recovery_codes();
                }
            });
        }
        if let Some(codes) = self.recovery_codes.clone() {
            egui::Frame::group(ui.style()).show(ui, |ui| {
                for code in &codes {
                    ui.label(RichText::new(code).monospace().color(crate::theme::TEXT));
                }
                ui.horizontal(|ui| {
                    if ui.small_button("Copy").clicked() {
                        ui.ctx().copy_text(codes.join("\n"));
                    }
                    if ui.small_button("Done").clicked() {
                        self.recovery_codes = None;
                    }
                });
            });
        }
        ui.add_space(6.0);
        ui.label(RichText::new("Devices").strong());
        for session in &security.sessions {
            let this = if session.this { " (this one)" } else { "" };
            ui.label(format!(
                "  • {}{this}, {}, {}",
                session.device,
                session.from,
                ago(session.seen_secs_ago)
            ));
        }
        if security.has_password {
            ui.horizontal(|ui| {
                ui.label("Password");
                password_box(ui, &mut self.out_password, Some(140.0));
                if security.two_step {
                    ui.label("Code");
                    ui.add(egui::TextEdit::singleline(&mut self.out_code).char_limit(12).desired_width(90.0));
                }
                let ready = !self.out_password.is_empty()
                    && (!security.two_step || !self.out_code.trim().is_empty())
                    && !self.password_busy;
                if ui.add_enabled(ready, egui::Button::new("Sign out everywhere")).clicked() {
                    self.sign_out_everywhere();
                }
            });
        }
        if let Some(json) = self.ctx_copy.take() {
            ui.ctx().copy_text(json);
        }
        ui.add_space(6.0);
        ui.label(RichText::new("Your data").strong());
        ui.horizontal(|ui| {
            if ui.button("Copy my data").clicked() {
                self.fetch_my_data();
            }
        });
        let name = self.account.as_ref().map(|a| a.name.clone()).unwrap_or_default();
        ui.horizontal(|ui| {
            ui.label("Type your name to close your account");
            ui.add(egui::TextEdit::singleline(&mut self.close_name).desired_width(120.0));
            let ready = !name.is_empty() && self.close_name.trim() == name && !self.password_busy;
            if ui.add_enabled(ready, egui::Button::new("Close account")).clicked() {
                self.close_account();
            }
        });
        match &self.data_status {
            Some(Ok(said)) => {
                ui.colored_label(crate::theme::GREEN, said);
            }
            Some(Err(why)) => crate::report::error(ui, why),
            None => {}
        }
    }

    /// Why the account in use has to set a new password before going on:
    /// it signed in with one too easy to guess.
    pub fn weak_password(&mut self) -> Option<String> {
        self.weak_password.get_or_insert_with(crate::accounts::weak_password).clone()
    }

    /// The whole page while the account must change its password: a new
    /// one, typed twice, and nothing else until it is set.
    pub fn new_password_ui(&mut self, ui: &mut egui::Ui, why: &str) {
        crate::theme::heading(ui, "Pick a new password");
        ui.colored_label(
            crate::theme::AMBER,
            format!("Your password is too easy to guess ({why}). Set a new one to keep playing."),
        );
        ui.label(
            RichText::new(
                "Use at least 10 characters that aren't a common password or your name. A few unrelated words work well. It is worked into a key on this computer and never sent to the Hub.",
            )
            .color(crate::theme::MUTED),
        );
        ui.add_space(8.0);
        let name = self
            .account
            .as_ref()
            .map(|a| a.name.clone())
            .unwrap_or_else(|| self.account_name.trim().to_owned());
        egui::Grid::new("new-password").num_columns(2).show(ui, |ui| {
            ui.label("New password");
            password_box(ui, &mut self.password, None);
            ui.end_row();
            ui.label("Again");
            password_box(ui, &mut self.password_again, None);
            ui.end_row();
        });
        let problem = playlibre_hub::password_problem(&self.password, &name)
            .or_else(|| (self.password != self.password_again).then(|| "the two don't match".to_owned()));
        ui.horizontal(|ui| {
            let ready = problem.is_none() && !self.password_busy;
            if ui.add_enabled(ready, egui::Button::new("Set password")).clicked() {
                self.set_password();
            }
            if self.password_busy {
                ui.spinner();
            }
        });
        if let Some(problem) = problem.filter(|_| !self.password.is_empty()) {
            ui.colored_label(crate::theme::AMBER, format!("Not yet: {problem}."));
        }
        if let Some(Err(why)) = &self.password_status {
            crate::report::error(ui, why);
        }
    }

    /// The password part of the Avatar tab: set one, or sign in with one.
    fn password_ui(&mut self, ui: &mut egui::Ui) {
        if self.account.is_some() {
            self.email_ui(ui);
        }
        ui.add_space(10.0);
        if self.account.is_some() {
            ui.label(RichText::new("Password").strong());
            ui.label(
                RichText::new(
                    "Set a password to sign in to this account on another computer, or to get it back if this one breaks. It is worked into a key on this computer and never sent to the Hub.",
                )
                .color(crate::theme::MUTED),
            );
            egui::Grid::new("account-password").num_columns(2).show(ui, |ui| {
                ui.label("New password");
                password_box(ui, &mut self.password, None);
                ui.end_row();
                ui.label("Again");
                password_box(ui, &mut self.password_again, None);
                ui.end_row();
            });
            let problem = playlibre_hub::password_problem(&self.password, self.account_name.trim())
                .or_else(|| (self.password != self.password_again).then(|| "the two don't match".to_owned()));
            ui.horizontal(|ui| {
                let ready = problem.is_none() && !self.password_busy;
                if ui.add_enabled(ready, egui::Button::new("Set password")).clicked() {
                    self.set_password();
                }
                if self.password_busy {
                    ui.spinner();
                }
            });
            if let Some(problem) = problem.filter(|_| !self.password.is_empty()) {
                ui.colored_label(crate::theme::AMBER, format!("Not yet: {problem}."));
            }
            self.security_ui(ui);
        }
        self.standing_ui(ui);
        let header = if self.account.is_some() {
            "Sign in to a different account"
        } else {
            "Already have an account?"
        };
        egui::CollapsingHeader::new(RichText::new(header).strong())
            .id_salt("account-sign-in")
            .default_open(self.account.is_none())
            .show(ui, |ui| {
                ui.label(
                    RichText::new(
                        "Sign in with the name and password you set on another computer. This computer then uses that account; its own key is kept beside it, so nothing is lost.",
                    )
                    .color(crate::theme::MUTED),
                );
                egui::Grid::new("account-sign-in-grid").num_columns(2).show(ui, |ui| {
                    ui.label("Name");
                    ui.add(egui::TextEdit::singleline(&mut self.sign_in_name).char_limit(20));
                    ui.end_row();
                    ui.label("Password");
                    password_box(ui, &mut self.sign_in_password, None);
                    ui.end_row();
                    if self.needs_code {
                        ui.label("Code from your app");
                        ui.add(egui::TextEdit::singleline(&mut self.sign_in_code).char_limit(12));
                        ui.end_row();
                    }
                });
                ui.horizontal(|ui| {
                    let ready = playlibre_hub::valid_account_name(self.sign_in_name.trim())
                        && !self.sign_in_password.is_empty()
                        && !self.password_busy;
                    if ui.add_enabled(ready, egui::Button::new("Sign in")).clicked() {
                        self.sign_in();
                    }
                    if self.password_busy {
                        ui.spinner();
                    }
                });
                self.reset_ui(ui);
            });
        match &self.password_status {
            Some(Ok(said)) => {
                ui.colored_label(crate::theme::GREEN, said);
            }
            Some(Err(why)) => {
                crate::report::error(ui, why);
            }
            None => {}
        }
    }

    /// Forgets everything about the account in use, after switching or
    /// signing out, so the new one is looked up afresh.
    fn account_changed(&mut self, said: Result<String, String>) {
        self.account = None;
        self.guest = false;
        self.look_error = None;
        self.account_name.clear();
        self.account_about.clear();
        self.account_hub = None;
        self.account_status = None;
        self.security = None;
        self.two_step_secret = None;
        self.recovery_codes = None;
        self.password_status = Some(said);
        self.saved_accounts = None;
        self.weak_password = None;
        self.family.forget();
    }

    /// The accounts saved on this computer: switch to one, or sign out.
    fn switch_ui(&mut self, ui: &mut egui::Ui) {
        let saved = self.saved_accounts.get_or_insert_with(crate::accounts::saved).clone();
        let current = self.account.as_ref().map(|a| a.player_id.clone());
        let others: Vec<_> = saved.iter().filter(|s| Some(&s.player_id) != current.as_ref()).collect();
        if others.is_empty() && self.account.is_none() {
            return;
        }
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            if let Some(account) = &self.account {
                ui.label(RichText::new(format!("Signed in as {}", account.name)).strong());
            } else {
                ui.label(RichText::new("Not signed in").strong());
            }
            let mut picked = None;
            for other in &others {
                if ui.button(format!("Switch to {}", other.name)).clicked() {
                    picked = Some((other.player_id.clone(), other.name.clone()));
                }
            }
            if let Some((id, name)) = picked {
                let said = crate::accounts::switch_to(&id).map(|()| format!("Switched to {name}."));
                self.account_changed(said);
            }
            if let Some(name) = self.account.as_ref().map(|a| a.name.clone())
                && ui
                    .button("Sign out")
                    .on_hover_text(
                        "Make another account or sign in to one. This account stays saved on this computer, \
                         so you can switch back to it.",
                    )
                    .clicked()
            {
                let said = crate::accounts::sign_out(Some(&name)).map(|()| {
                    format!("Signed out of {name}. Make a new account below, or sign in to another one.")
                });
                self.account_changed(said);
            }
        });
    }

    /// The account part of the Avatar tab. `look` is the avatar as saved.
    pub fn account_ui(&mut self, ui: &mut egui::Ui) {
        self.look_up_account();
        ui.label(RichText::new("Your account").font(crate::theme::display(17.0)));
        let about = if self.account.is_some() {
            "You play, host and join games as this name, games you publish show it, and others can find \
             your page. Set a password below to use it on other computers too."
        } else {
            "Make an account: pick a name. You play as it, games you publish show it, and others can find \
             your page."
        };
        ui.label(RichText::new(about).color(crate::theme::MUTED));
        self.switch_ui(ui);
        ui.add_space(6.0);
        egui::Grid::new("account").num_columns(2).show(ui, |ui| {
            ui.label("Name");
            ui.add(
                egui::TextEdit::singleline(&mut self.account_name)
                    .char_limit(20)
                    .hint_text("3 to 20 letters"),
            );
            ui.end_row();
            if self.account.is_some() {
                ui.label("About you");
                ui.add(egui::TextEdit::multiline(&mut self.account_about).desired_rows(2).char_limit(300));
                ui.end_row();
            } else {
                ui.label("Password");
                password_box(ui, &mut self.password, None);
                ui.end_row();
                ui.label("Password again");
                password_box(ui, &mut self.password_again, None);
                ui.end_row();
                self.family.birthday_rows(ui);
                if !self.family.under_13() {
                    ui.label("Email");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.account_email)
                            .char_limit(254)
                            .hint_text("you@example.com, kept private"),
                    );
                    ui.end_row();
                }
            }
        });
        let name = self.account_name.trim().to_owned();
        let problem = if !playlibre_hub::valid_account_name(&name) {
            Some("A name is 3 to 20 letters, digits or underscores, with at least one letter.".to_owned())
        } else if self.account.is_some() {
            None
        } else if let Some(why) = playlibre_hub::password_problem(&self.password, &name) {
            Some(format!("Not yet: {why}."))
        } else if self.password != self.password_again {
            Some("The passwords don't match.".to_owned())
        } else if !self.family.under_13() && !playlibre_hub::valid_email(self.account_email.trim()) {
            Some(
                "Add your email too: the Hub mails it a code to prove it's yours. No one else sees it."
                    .to_owned(),
            )
        } else if let Some(problem) = self.family.problem() {
            Some(problem)
        } else if !self.agreed_terms {
            Some("Agree to the Terms first.".to_owned())
        } else {
            None
        };
        let valid = problem.is_none();
        if self.account.is_none() {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                ui.checkbox(&mut self.agreed_terms, "I agree to the ");
                if ui.link("Terms").clicked() {
                    crate::report::open_url("https://playlibre.net/terms");
                }
            });
        }
        ui.horizontal(|ui| {
            let label = if self.account.is_some() { "Save changes" } else { "Make an account" };
            if ui.add_enabled(valid && !self.account_busy, egui::Button::new(label)).clicked() {
                // A new account starts with the usual look for its name (as
                // one made on the website does); an old one keeps its own.
                let look = match &self.account {
                    Some(account) => account.look.clone(),
                    None => playlibre_avatar::look_of(&Json::Null, &name).to_json(),
                };
                self.save_account(look);
            }
            if self.account_busy {
                ui.spinner();
            }
        });
        if let Some(problem) = problem.filter(|_| !name.is_empty()) {
            ui.colored_label(crate::theme::AMBER, problem);
        }
        match &self.account_status {
            Some(Ok(said)) => {
                ui.colored_label(crate::theme::GREEN, said);
            }
            Some(Err(why)) => {
                crate::report::error(ui, why);
            }
            None => {}
        }
        if let Some(profile) = &self.account {
            let games = match profile.games.len() {
                0 => "no published games yet".to_owned(),
                1 => "1 published game".to_owned(),
                n => format!("{n} published games"),
            };
            ui.horizontal(|ui| {
                ui.label(format!("Your page: {} (#{}) · {games}", profile.name, profile.number));
                if let Some(badge) = &profile.badge {
                    crate::groups::badge(ui, badge);
                }
            });
            if profile.admin {
                ui.colored_label(crate::theme::AMBER, "You are an admin of the Hub.");
            } else if profile.verified {
                ui.colored_label(crate::theme::LINK, "Your account is verified.");
            }
            for game in &profile.games {
                ui.label(format!(
                    "  • {} (version {}, played {} times)",
                    game.title, game.version, game.plays
                ));
            }
        }
        if self.account.is_some() {
            self.my_badges_ui(ui);
            let client = self.client();
            self.family.parent_ui(ui, client);
        }
        self.password_ui(ui);
    }

    pub fn needs_birthday(&self) -> bool {
        self.account.is_some() && self.family.family.as_ref().is_some_and(|f| !f.has_birthday)
    }

    pub fn birthday_page(&mut self, ui: &mut egui::Ui) {
        let client = self.client();
        self.family.birthday_page(ui, client);
    }

    /// Whether a publish is on its way.
    pub fn is_publishing(&self) -> bool {
        self.publishing
    }

    pub fn take_edit(&mut self) -> Option<Result<std::path::PathBuf, String>> {
        if !self.editing {
            return None;
        }
        let result = self.downloaded.lock().unwrap().take()?;
        self.downloading = None;
        self.editing = false;
        Some(result.map(|done| done.path))
    }

    /// A published game that has finished downloading, to play.
    pub fn take_download(&mut self) -> Option<Downloaded> {
        let result = self.downloaded.lock().unwrap().take()?;
        self.downloading = None;
        self.editing = false;
        match result {
            Ok(done) => Some(done),
            Err(e) => {
                self.download_error = Some(e);
                None
            }
        }
    }

    /// Whether the lists have come in from the Hub at least once.
    pub fn listed(&self) -> bool {
        self.last_fetch.is_some() && !self.fetching
    }

    /// The live servers the Hub listed last.
    /// Whether community servers are kept from this player: under-13
    /// accounts, and players whose age the app doesn't know (not signed in,
    /// or their birthday not loaded yet). Those servers run on strangers'
    /// computers, so children only play on PlayLibre's own and their
    /// friends'.
    pub fn community_hidden(&self) -> bool {
        self.account.is_none() || self.family.family.as_ref().is_none_or(|f| f.under_13 || !f.has_birthday)
    }

    /// Whether the signed-in player is under 13, as the Hub says.
    pub fn under_13(&self) -> bool {
        self.family.family.as_ref().is_some_and(|f| f.under_13)
    }

    /// Whether joining goes through a relay only, so the host never sees
    /// this player's address: always for community servers when the
    /// player keeps their address private (the usual), and for anyone's
    /// server but PlayLibre's own when the player is under 13.
    pub fn private_join(&self, server: Option<&ServerInfo>, keep_private: bool) -> bool {
        let official = server.is_some_and(|s| s.hub_server || s.kind == playlibre_hub::HostKind::Official);
        let community = server.is_some_and(is_community);
        !official && ((community && keep_private) || self.family.family.as_ref().is_some_and(|f| f.under_13))
    }

    pub fn servers(&self) -> &[ServerInfo] {
        &self.servers
    }

    /// The published games the Hub listed last.
    pub fn games(&self) -> &[GameInfo] {
        &self.games
    }

    /// Whether a published game is being fetched, and its title.
    pub fn downloading(&self) -> Option<&str> {
        self.downloading.as_deref()
    }

    pub fn download_error(&self) -> Option<&str> {
        self.download_error.as_deref()
    }

    /// Play: asks the Hub for one of its own servers of `game_id` (it finds
    /// one with room or starts one), in the background. The answer comes
    /// from [`take_found`](Self::take_found).
    pub fn find_server(&mut self, game_id: &str, title: &str) {
        self.find_server_with(game_id, title, None);
    }

    /// [`find_server`](Self::find_server), on a server of its own: a
    /// private server's code.
    pub fn find_server_with(&mut self, game_id: &str, title: &str, access_code: Option<String>) {
        if self.finding.is_some() {
            return;
        }
        self.finding = Some(title.to_owned());
        self.playing_mine = self.is_mine(game_id);
        self.find_error = None;
        *self.found.lock().unwrap() = None;
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.stop_finding = stop.clone();
        let client = self.client();
        let mut request = playlibre_hub::PlayRequest {
            game_id: game_id.to_owned(),
            ticket: playlibre_hub::new_secret(),
            access_code,
            ..Default::default()
        };
        if let Ok(me) = crate::identity()
            && self.account.is_some()
        {
            request.signature = Some(me.sign(&playlibre_hub::play_message(&me.player_id(), &request.ticket)));
            request.player_id = Some(me.player_id());
        }
        let out = self.found.clone();
        std::thread::spawn(move || {
            let started = Instant::now();
            let result = loop {
                if stop.load(std::sync::atomic::Ordering::Relaxed) {
                    return;
                }
                match client.play(&request) {
                    Ok(None) => break Ok(None),
                    Ok(Some(answer)) if answer.code.is_some() => {
                        break Ok(answer.code.map(|c| (c, answer.server_id)));
                    }
                    Ok(Some(_)) if started.elapsed() > Duration::from_secs(90) => {
                        break Err("The server took too long to start. Try again in a minute.".to_owned());
                    }
                    Ok(Some(_)) => std::thread::sleep(Duration::from_millis(1500)),
                    Err(e) => break Err(e),
                }
            };
            *out.lock().unwrap() = Some(result);
        });
    }

    /// The title of the game a server is being found for, while it is.
    pub fn finding_server(&self) -> Option<&str> {
        self.finding.as_deref()
    }

    /// Stops waiting for a server.
    pub fn stop_finding(&mut self) {
        self.stop_finding.store(true, std::sync::atomic::Ordering::Relaxed);
        self.finding = None;
    }

    /// What finding a server came to, once it has: `Some(Some(code))` to
    /// join, `Some(None)` when the Hub runs no servers of its own. Errors
    /// land in [`find_error`](Self::find_error).
    pub fn take_found(&mut self) -> Option<Option<String>> {
        self.finding.as_ref()?;
        let result = self.found.lock().unwrap().take()?;
        self.finding = None;
        match result {
            Ok(found) => {
                self.social.found = found.clone();
                Some(found.map(|(code, _)| code))
            }
            Err(e) => {
                self.find_error = Some(e);
                None
            }
        }
    }

    pub fn official(&self) -> &[OfficialGame] {
        &self.official
    }

    pub fn get_official(&mut self, game: &OfficialGame, host: bool) {
        if self.downloading.is_some() {
            return;
        }
        self.downloading = Some(game.name.clone());
        self.playing_mine = false;
        self.download_error = None;
        let client = self.client();
        let game = game.clone();
        let out = self.downloaded.clone();
        std::thread::spawn(move || {
            let result = crate::hub_assets::get_official(&client, &game).map(|path| Downloaded {
                path,
                host,
                edit: false,
            });
            *out.lock().unwrap() = Some(result);
        });
    }

    /// Fetches a published game to play (or host, with `host`).
    pub fn get_game(&mut self, game: &GameInfo, host: bool) {
        self.download(game, host);
    }

    fn download(&mut self, game: &GameInfo, host: bool) {
        if self.downloading.is_some() {
            return;
        }
        self.downloading = Some(game.title.clone());
        self.playing_mine = is_me(game.author_id.as_deref());
        self.download_error = None;
        let client = self.client();
        let (id, title, version, offline) =
            (game.game_id.clone(), game.title.clone(), game.version, game.offline);
        let proof = crate::identity()
            .ok()
            .map(|me| playlibre_hub::DownloadProof::new(&id, me.player_id(), |m| me.sign(m)));
        let out = self.downloaded.clone();
        std::thread::spawn(move || {
            let dir = data_dir().join("downloads");
            let safe: String =
                title.chars().map(|c| if c.is_alphanumeric() || c == ' ' { c } else { '_' }).collect();
            let path = dir.join(format!("{} ({id}).lrx", safe.trim()));
            let stamp = dir.join(format!("{id}.version"));
            let cached = path.exists()
                && std::fs::read_to_string(&stamp).is_ok_and(|v| v.trim() == version.to_string());
            let result = if cached {
                Ok(Downloaded { path, host, edit: false })
            } else {
                match client.download(&id, proof.as_ref()) {
                    Ok(text) => crate::hub_assets::write(&path, &text).map(|()| {
                        let _ = std::fs::write(&stamp, version.to_string());
                        Downloaded { path, host, edit: false }
                    }),
                    Err(_) if offline && path.exists() => Ok(Downloaded { path, host, edit: false }),
                    Err(e) => Err(e),
                }
            };
            *out.lock().unwrap() = Some(result);
        });
    }

    pub fn get_to_edit(&mut self, game_id: &str, place_id: Option<i64>) {
        if self.downloading.is_some() {
            return;
        }
        self.editing = true;
        let hub = self.client().url().to_owned();
        let known = read_published();
        let title = known
            .values()
            .find(|m| m["hub"] == hub.as_str() && m["game_id"] == game_id)
            .and_then(|m| m["title"].as_str())
            .unwrap_or(game_id)
            .to_owned();
        self.downloading = Some(title);
        self.playing_mine = true;
        self.download_error = None;
        let client = self.client();
        let id = game_id.to_owned();
        let out = self.downloaded.clone();
        std::thread::spawn(move || {
            let result = crate::identity().and_then(|me| {
                let player = me.player_id();
                let time = playlibre_hub::hub_now_ms();
                let mine = client.my_games(
                    &player,
                    time,
                    &me.sign(&playlibre_hub::creator_message(&player, time)),
                )?;
                let game = mine
                    .into_iter()
                    .find(|g| g.game_id == id)
                    .ok_or_else(|| "That isn't one of your games.".to_owned())?;
                let place = match place_id {
                    Some(place_id) => Some(
                        client
                            .places(&id)?
                            .into_iter()
                            .find(|p| p.place_id == place_id)
                            .ok_or_else(|| "That game has no such place.".to_owned())?,
                    ),
                    None => None,
                };
                let (text, path, record) = match place.filter(|p| !p.start) {
                    Some(place) => {
                        let for_id = playlibre_hub::place_download_id(place.place_id);
                        let proof = playlibre_hub::DownloadProof::new(&for_id, me.player_id(), |m| me.sign(m));
                        let text = client.download_place(place.place_id, Some(&proof))?;
                        let path = edit_path(&crate::games_dir(), &format!("{} {}", game.title, place.name));
                        let record =
                            json!({ "hub": hub, "game_id": id, "title": game.title, "place_id": place.place_id });
                        (text, path, record)
                    }
                    None => {
                        let proof = playlibre_hub::DownloadProof::new(&id, me.player_id(), |m| me.sign(m));
                        let text = client.download(&id, Some(&proof))?;
                        let path = edit_path(&crate::games_dir(), &game.title);
                        (text, path, json!({ "hub": hub, "game_id": id, "title": game.title }))
                    }
                };
                crate::hub_assets::write(&path, &text)?;
                let mut known = read_published();
                known.insert(path.display().to_string(), record);
                std::fs::create_dir_all(data_dir())
                    .and_then(|_| std::fs::write(published_file(), Json::Object(known).to_string()))
                    .map_err(|e| e.to_string())?;
                Ok(Downloaded { path, host: false, edit: true })
            });
            *out.lock().unwrap() = Some(result);
        });
    }

    /// The published games, as rows with Play and Play with friends.
    pub fn published_list(&mut self, ui: &mut egui::Ui) {
        if self.last_fetch.is_none_or(|t| t.elapsed() > Duration::from_secs(5)) {
            self.refresh();
        }
        if let Some(error) = self.games_error.as_ref().filter(|_| self.offline.is_none()) {
            crate::report::error(ui, error);
        } else if self.games.is_empty() {
            ui.label(if self.fetching {
                "Looking…"
            } else {
                "No games are published yet. Publish one from the editor's File menu."
            });
        }
        if let Some(error) = &self.download_error {
            crate::report::error(ui, error);
        }
        if let Some(title) = &self.downloading {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(format!("Getting {title}…"));
            });
        }
        let mut chosen = None;
        let mut search = None;
        let mut reporting = None;
        egui::ScrollArea::vertical().id_salt("published").max_height(300.0).show(ui, |ui| {
            egui::Grid::new("published-games").num_columns(4).striped(true).spacing([16.0, 6.0]).show(
                ui,
                |ui| {
                    if !self.games.is_empty() {
                        ui.strong("Game");
                        ui.strong("By");
                        ui.strong("Plays");
                        ui.label("");
                        ui.end_row();
                    }
                    for game in &self.games {
                        let about = if game.description.is_empty() {
                            format!("Version {}", game.version)
                        } else {
                            format!("{}\n\nVersion {}", game.description, game.version)
                        };
                        ui.label(&game.title).on_hover_text(about);
                        let by = ui.link(&game.author);
                        if by.clicked() {
                            search = Some(game.author.clone());
                        }
                        if game.author_id.is_some() {
                            by.on_hover_text("Their account. Click for all their games");
                        }
                        ui.label(game.plays.to_string());
                        ui.horizontal(|ui| {
                            let free = self.downloading.is_none();
                            if ui
                                .add_enabled(
                                    free,
                                    egui::Button::new(format!("{} Play", crate::theme::icon::PLAY)),
                                )
                                .clicked()
                            {
                                chosen = Some((game.clone(), false));
                            }
                            if ui
                                .add_enabled(
                                    free,
                                    egui::Button::new(format!(
                                        "{} With friends",
                                        crate::theme::icon::USERS_THREE
                                    )),
                                )
                                .on_hover_text("Host it, so friends can join you")
                                .clicked()
                            {
                                chosen = Some((game.clone(), true));
                            }
                            if report_button(ui, "game") {
                                reporting =
                                    Some(("game", game.game_id.clone(), game.title.clone(), String::new()));
                            }
                        });
                        ui.end_row();
                    }
                },
            );
        });
        if let Some((game, host)) = chosen {
            self.download(&game, host);
        }
        if reporting.is_some() {
            self.reporting = reporting;
            self.report_status = None;
        }
        self.report_row(ui);
        if let Some(author) = search {
            self.search = author;
            self.refresh();
        }
        if !self.search.is_empty() {
            ui.horizontal(|ui| {
                ui.label(format!("Showing games matching “{}”", self.search));
                if ui.small_button("Show all").clicked() {
                    self.search.clear();
                    self.refresh();
                }
            });
        }
    }

    /// The hosted games, as rows with a Join button each. Returns the join
    /// code and name to join with when one is pressed. Looks again every
    /// few seconds.
    pub fn list(&mut self, ui: &mut egui::Ui) -> Option<(String, String)> {
        if self.last_fetch.is_none_or(|t| t.elapsed() > Duration::from_secs(5)) {
            self.refresh();
        }
        let mut join = None;
        if let Some(error) = &self.error {
            crate::report::error(ui, error);
        } else if self.servers.is_empty() {
            ui.label(if self.fetching {
                "Looking…"
            } else {
                "No games are being hosted right now. Press Host to start one."
            });
        }
        egui::ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
            egui::Grid::new("browse-servers").num_columns(4).striped(true).spacing([16.0, 6.0]).show(
                ui,
                |ui| {
                    if !self.servers.is_empty() {
                        ui.strong("Server");
                        ui.strong("Game");
                        ui.strong("Players");
                        ui.label("");
                        ui.end_row();
                    }
                    for server in &self.servers {
                        let hover = match &server.host {
                            _ if server.admin_host => {
                                format!(
                                    "{} host · run by a PlayLibre admin (checked by the Hub)",
                                    server.kind.label()
                                )
                            }
                            Some(host) => format!(
                                "{} host · hosted by {host} (checked by the Hub)",
                                server.kind.label()
                            ),
                            None => format!("{} host", server.kind.label()),
                        };
                        ui.label(&server.name).on_hover_text(hover);
                        ui.label(&server.game);
                        let players = if server.max_players > 0 {
                            format!("{}/{}", server.players, server.max_players)
                        } else {
                            server.players.to_string()
                        };
                        ui.label(players);
                        let full = server.max_players > 0 && server.players >= server.max_players;
                        if ui.add_enabled(!full, egui::Button::new("Join")).clicked() {
                            join = Some((server.code.clone(), self.name.trim().to_owned()));
                        }
                        ui.end_row();
                    }
                },
            );
        });
        join
    }

    /// The Browse window. Returns the join code and name to join with when
    /// a Join button is pressed.
    pub fn window(&mut self, ctx: &egui::Context) -> Option<(String, String)> {
        if !self.open {
            return None;
        }
        if self.last_fetch.is_none_or(|t| t.elapsed() > Duration::from_secs(5)) {
            self.refresh();
        }
        let mut join = None;
        let mut open = self.open;
        egui::Window::new(format!("{} Browse games", crate::theme::icon::GLOBE_HEMISPHERE_WEST))
            .open(&mut open)
            .default_width(560.0)
            .show(ctx, |ui| {
                egui::Grid::new("browse-settings").num_columns(2).show(ui, |ui| {
                    ui.label("Search");
                    if ui.text_edit_singleline(&mut self.search).changed() {
                        self.last_fetch = None;
                    }
                    ui.end_row();
                    // You play as your account's name; it can't be typed over here.
                    if let Some(account) = &self.account {
                        self.name = account.name.clone();
                    }
                    ui.label("Playing as");
                    ui.label(RichText::new(self.name.trim()).strong());
                    ui.end_row();
                });
                ui.separator();
                if let Some(picked) = self.list(ui) {
                    join = Some(picked);
                }
                ui.horizontal(|ui| {
                    if ui.button(format!("{} Refresh", crate::theme::icon::ARROW_CLOCKWISE)).clicked() {
                        self.refresh();
                    }
                    if let Some(status) = self.announcer.as_ref().and_then(Announcer::status) {
                        ui.label(RichText::new(format!("Your game: {status}")).small());
                    }
                });
            });
        self.open = open && join.is_none();
        join
    }
}

/// The copy of a saved place that hosts get: the same place with every
/// script hardened. `None` if it can't be read (then nobody else can host
/// that version).
pub(crate) fn host_copy(place_text: &str) -> Option<String> {
    let (tree, _) = playlibre_instance::place::load(place_text).ok()?;
    let mut tree = tree;
    playlibre_script::shield::harden_place(&mut tree);
    playlibre_instance::place::save(&tree).ok()
}

/// Where this computer remembers the games it published (and the secrets
/// that let it put out new versions).
fn published_file() -> std::path::PathBuf {
    data_dir().join("published.json")
}

fn read_published() -> serde_json::Map<String, Json> {
    std::fs::read_to_string(published_file())
        .ok()
        .and_then(|t| serde_json::from_str::<Json>(&t).ok())
        .and_then(|j| j.as_object().cloned())
        .unwrap_or_default()
}

#[derive(Debug, Clone, PartialEq)]
pub struct PublishGame {
    pub game_id: String,
    pub title: String,
    pub description: String,
}

pub(crate) fn published_game(hub: &str, key: &str) -> Option<String> {
    read_published()
        .get(key)
        .filter(|m| m["hub"] == hub)
        .and_then(|m| m["game_id"].as_str())
        .map(str::to_owned)
}

fn publish_games(hub: &str, mine: Vec<GameInfo>) -> Vec<PublishGame> {
    let mut games: Vec<PublishGame> = mine
        .into_iter()
        .map(|g| PublishGame { game_id: g.game_id, title: g.title, description: g.description })
        .collect();
    for (key, m) in read_published() {
        let Some(id) = m["game_id"].as_str().filter(|_| m["hub"] == hub) else { continue };
        if games.iter().any(|g| g.game_id == id) {
            continue;
        }
        let title = m["title"].as_str().map(str::to_owned).unwrap_or_else(|| {
            std::path::Path::new(&key).file_stem().map_or_else(
                || key.trim_start_matches("untitled:").to_owned(),
                |s| s.to_string_lossy().into_owned(),
            )
        });
        games.push(PublishGame { game_id: id.to_owned(), title, description: String::new() });
    }
    games
}

pub(crate) fn edit_path(dir: &std::path::Path, title: &str) -> std::path::PathBuf {
    let safe: String = title.chars().map(|c| if c.is_alphanumeric() || c == ' ' { c } else { '_' }).collect();
    let safe = match safe.trim() {
        "" => "game",
        s => s,
    };
    (1..)
        .map(|n| dir.join(if n == 1 { format!("{safe}.lrx") } else { format!("{safe} {n}.lrx") }))
        .find(|p| !p.exists())
        .unwrap()
}

pub(crate) fn published_files(hub: &str) -> std::collections::HashMap<String, std::path::PathBuf> {
    read_published()
        .into_iter()
        .filter(|(key, m)| m["hub"] == hub && !key.starts_with("untitled:"))
        .filter_map(|(key, m)| {
            let place = match m["place_id"].as_i64() {
                Some(id) => format!(":{id}"),
                None => String::new(),
            };
            Some((format!("{}{place}", m["game_id"].as_str()?), std::path::PathBuf::from(key)))
        })
        .collect()
}

pub(crate) fn published_place(hub: &str, key: &str) -> Option<i64> {
    read_published().get(key).filter(|m| m["hub"] == hub).and_then(|m| m["place_id"].as_i64())
}

/// The reasons a game or hat can be reported for.
const REPORT_REASONS: [&str; 4] = [
    "Rude, hateful or bullying",
    "Sexual or not OK for kids",
    "A scam or a cheat",
    "Something else that's wrong",
];

/// A small ⚑ button to report a `what` ("game" or "hat").
fn report_button(ui: &mut egui::Ui, what: &str) -> bool {
    ui.small_button(crate::theme::icon::FLAG).on_hover_text(format!("Report this {what}")).clicked()
}

fn password_box(ui: &mut egui::Ui, text: &mut String, width: Option<f32>) {
    let width = width.unwrap_or(ui.spacing().text_edit_width);
    ui.add(egui::TextEdit::singleline(text).password(true).char_limit(256).desired_width(width));
    text.retain(|c| !matches!(c, '\r' | '\n'));
}

fn device_name() -> String {
    match std::env::consts::OS {
        "windows" => "Windows",
        "macos" => "macOS",
        "linux" => "Linux",
        "android" => "Android",
        "ios" => "iOS",
        other => other,
    }
    .to_owned()
}

fn playlibre_hub_now_ms() -> i64 {
    playlibre_hub::hub_now_ms()
}

/// "3 minutes ago" and the like.
pub(crate) fn ago(secs: i64) -> String {
    let (n, unit) = match secs.max(0) {
        s if s < 60 => return "just now".into(),
        s if s < 3600 => (s / 60, "minute"),
        s if s < 86_400 => (s / 3600, "hour"),
        s => (s / 86_400, "day"),
    };
    format!("{n} {unit}{} ago", if n == 1 { "" } else { "s" })
}

/// A server a player runs for their community, not one of PlayLibre's own.
pub fn is_community(server: &ServerInfo) -> bool {
    server.kind == playlibre_hub::HostKind::Community && !server.hub_server
}
