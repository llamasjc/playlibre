//! The app's side of friends and presence: keeping the friends list fresh,
//! telling the Hub where this player is, pinging servers for the lists, and
//! remembering which game the home screen started.

use std::collections::HashMap;

use std::time::{Duration, Instant};

use playlibre_hub::{
    FriendAction, FriendChange, FriendState, Friends, PartyAction, PartyChange, PartyView, Person,
    PresenceUpdate, ServerInfo,
};
use playlibre_net::{Network, Pinger};

use crate::browse::Platform;
use crate::menu::{Game, Pick};
use crate::slot::{SignClock, Slot};

/// How often the friends list is fetched while the home screen shows it.
const FRIENDS_EVERY: Duration = Duration::from_secs(8);

/// How often the Hub hears this player is still online.
const PRESENCE_EVERY: Duration = Duration::from_secs(15);

/// How long a ping stays good before a list pings again.
const PING_EVERY: Duration = Duration::from_secs(20);

const LOOK_EVERY: Duration = Duration::from_secs(4);
const LOOKS: u32 = 15;

const PICKS_EVERY: Duration = Duration::from_secs(30);
const PUSH_EVERY: Duration = Duration::from_secs(20);
const PUSH_RETRY: Duration = Duration::from_secs(600);

/// A game by title, with its id when it has one: a published game's id, or
/// `starter:<name>` for a starter game.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GameRef {
    pub title: String,
    pub game_id: Option<String>,
}

/// The id a starter game's servers share.
pub fn starter_id(name: &str) -> String {
    format!("starter:{name}")
}

/// What a home screen game is, for server lists.
pub fn game_ref(game: &Game) -> GameRef {
    match game {
        Game::Blank => GameRef { title: game.label(), game_id: None },
        Game::File(path) if path.parent().is_some_and(|dir| dir.ends_with("official")) => {
            let name = game.label();
            GameRef { game_id: Some(starter_id(&name)), title: name }
        }
        Game::File(path) => {
            let stem = game.label();
            // Published games are kept as "Title (id).lrx" in downloads.
            let downloaded = path.parent().is_some_and(|dir| dir.ends_with("downloads"));
            match stem.rsplit_once(" (").filter(|_| downloaded) {
                Some((title, id)) if id.ends_with(')') => {
                    GameRef { title: title.to_owned(), game_id: Some(id.trim_end_matches(')').to_owned()) }
                }
                _ => GameRef { title: stem, game_id: None },
            }
        }
    }
}

/// A join whose server wasn't on the lists yet.
#[derive(Default)]
struct Unlisted {
    code: String,
    looks: u32,
    at: Option<Instant>,
    slot: Slot<Vec<ServerInfo>>,
}

/// Friends and presence, kept between frames.
#[derive(Default)]
pub struct Social {
    /// The game the home screen last started, so hosting lists it under
    /// that game.
    pub next_game: Option<GameRef>,
    /// The game a teleport is joining a server of (one that isn't listed).
    pub teleporting: Option<GameRef>,
    /// The join code and server id the Hub found for Play.
    pub found: Option<(String, Option<String>)>,
    /// The server joined, when it isn't listed.
    pub server_id: Option<String>,
    /// This player's server id while they host.
    pub hosting: Option<String>,
    /// The listed server this player joined, while they are in it.
    pub joined: Option<ServerInfo>,
    unlisted: Option<Unlisted>,
    was_playing: bool,
    pub friends: Friends,
    pub friends_error: Option<String>,
    friends_slot: Slot<Friends>,
    friends_busy: bool,
    friends_at: Option<Instant>,
    /// Whether the friends list has come back at least once.
    pub friends_loaded: bool,
    /// People found by name.
    pub people: Vec<Person>,
    pub people_search: String,
    people_slot: Slot<Vec<Person>>,
    /// The search the shown people came from.
    pub people_for: String,
    changed: Slot<(String, String, FriendState)>,
    /// Players whose friendship is being changed right now.
    pub changing: Vec<String>,
    /// What the Hub said to the last friend change.
    pub change_status: Option<Result<String, String>>,
    presence_at: Option<Instant>,
    presence_sent: Option<(bool, Option<String>, Option<String>, String)>,
    pinger: Option<Pinger>,
    /// Pings community hosts through a relay, so they don't learn this
    /// player's address before they even join.
    private_pinger: Option<Pinger>,
    pinged: HashMap<String, Instant>,
    /// The last signed time, so every one is newer.
    clock: SignClock,
    pub charts: playlibre_hub::Charts,
    pub for_you: Option<playlibre_hub::ForYou>,
    picks_slot: Slot<(playlibre_hub::Charts, Option<playlibre_hub::ForYou>)>,
    picks_busy: bool,
    picks_at: Option<Instant>,
    pub party: PartyView,
    party_slot: Slot<PartyView>,
    party_busy: bool,
    pub party_status: Option<Result<String, String>>,
    party_changed: Slot<(PartyView, String)>,
    followed: Option<String>,
    push_sent: Option<(String, String)>,
    push_at: Option<Instant>,
    push_slot: Slot<()>,
}

impl Social {
    /// The round trip to a server's host in milliseconds, once measured.
    /// Asks for a new measure when the last one is old. `private` pings
    /// through a relay, as a private join would go.
    pub fn ping(&mut self, code: &str, private: bool) -> Option<Result<u32, String>> {
        let (slot, network) = if private {
            (&mut self.private_pinger, Network::Private)
        } else {
            (&mut self.pinger, Network::Internet)
        };
        if slot.is_none() {
            *slot = Pinger::start(network).ok();
        }
        let pinger = slot.as_ref()?;
        let key = format!("{}{code}", if private { "private:" } else { "" });
        if self.pinged.get(&key).is_none_or(|at| at.elapsed() > PING_EVERY) {
            self.pinged.insert(key, Instant::now());
            pinger.ping(code);
        }
        pinger.result(code).map(|r| r.map(|d| d.as_millis().max(1) as u32))
    }

    /// Whether `player_id` is a friend.
    pub fn is_friend(&self, player_id: &str) -> bool {
        self.friends.friends.iter().any(|f| f.player_id == player_id)
    }

    /// Whether this player asked `player_id` and is waiting.
    pub fn asked(&self, player_id: &str) -> bool {
        self.friends.outgoing.iter().any(|p| p.player_id == player_id)
    }

    /// Whether `player_id` asked this player.
    pub fn asked_by(&self, player_id: &str) -> bool {
        self.friends.incoming.iter().any(|p| p.player_id == player_id)
    }

    /// Friends' names in the server `server_id`.
    pub fn friends_in(&self, server_id: &str) -> Vec<&playlibre_hub::Friend> {
        self.friends
            .friends
            .iter()
            .filter(|f| f.server.as_ref().is_some_and(|s| s.server_id == server_id))
            .collect()
    }
}

impl Platform {
    /// Keeps friends and presence up to date; call once a frame.
    /// `playing` is whether a game is running.
    pub fn social_tick(&mut self, playing: bool) {
        let social = &mut self.social;
        if let Some(result) = social.friends_slot.lock().unwrap().take() {
            social.friends_busy = false;
            match result {
                Ok(friends) => {
                    social.friends = friends;
                    social.friends_error = None;
                    social.friends_loaded = true;
                }
                Err(e) => social.friends_error = Some(e),
            }
        }
        if let Some(result) = social.people_slot.lock().unwrap().take() {
            social.people = result.unwrap_or_default();
        }
        if let Some(result) = social.changed.lock().unwrap().take() {
            match result {
                Ok((id, name, state)) => {
                    social.changing.retain(|c| *c != id);
                    social.change_status = Some(Ok(match state {
                        FriendState::Requested => format!("Friend request sent to {name}."),
                        FriendState::Friends => format!("You and {name} are friends now."),
                        FriendState::None => format!("{name} is not on your friends list any more."),
                    }));
                }
                Err(e) => {
                    social.changing.clear();
                    social.change_status = Some(Err(e));
                }
            }
            social.friends_at = None;
        }
        if let Some(result) = social.party_slot.lock().unwrap().take() {
            social.party_busy = false;
            if let Ok(party) = result {
                social.party = party;
            }
        }
        if let Some(result) = social.party_changed.lock().unwrap().take() {
            social.party_status = Some(result.map(|(party, said)| {
                social.party = party;
                said
            }));
        }
        let mut picked = false;
        if let Some(result) = social.picks_slot.lock().unwrap().take() {
            social.picks_busy = false;
            if let Ok((charts, for_you)) = result {
                social.charts = charts;
                social.for_you = for_you;
                picked = true;
            }
        }
        if social.was_playing && !playing {
            social.joined = None;
            social.next_game = None;
            social.server_id = None;
            social.unlisted = None;
        }
        social.was_playing = playing;
        if picked {
            self.keep_lists();
        }
        if self.account.is_some()
            && !self.social.friends_busy
            && self.social.friends_at.is_none_or(|at| at.elapsed() > FRIENDS_EVERY)
        {
            self.refresh_friends();
            if !self.social.party_busy {
                self.refresh_party();
            }
        }
        if !playing
            && !self.social.picks_busy
            && self.social.picks_at.is_none_or(|at| at.elapsed() > PICKS_EVERY)
        {
            self.refresh_picks();
        }
        if playing {
            self.look_for_joined();
        }
        self.send_presence(playing);
        self.send_push_token();
    }

    /// Finds the joined server on the Hub's list when it wasn't there yet.
    fn look_for_joined(&mut self) {
        let client = self.client();
        let social = &mut self.social;
        let Some(unlisted) = &mut social.unlisted else { return };
        let found = unlisted.slot.lock().unwrap().take().and_then(Result::ok);
        if let Some(server) = found.and_then(|list| list.into_iter().find(|s| s.code.trim() == unlisted.code))
        {
            social.next_game = Some(GameRef { title: server.game.clone(), game_id: server.game_id.clone() });
            social.joined = Some(server);
            social.unlisted = None;
            return;
        }
        if unlisted.at.is_some_and(|at| at.elapsed() < LOOK_EVERY) {
            return;
        }
        if unlisted.looks >= LOOKS {
            social.unlisted = None;
            return;
        }
        unlisted.looks += 1;
        unlisted.at = Some(Instant::now());
        let out = unlisted.slot.clone();
        let game_id = social.next_game.as_ref().and_then(|g| g.game_id.clone());
        std::thread::spawn(move || {
            let result = match game_id {
                Some(id) => client.game_servers(&id),
                None => client.servers(""),
            };
            *out.lock().unwrap() = Some(result);
        });
    }

    pub fn refresh_picks(&mut self) {
        let time = self.social.clock.stamp();
        self.social.picks_busy = true;
        self.social.picks_at = Some(Instant::now());
        let client = self.client();
        let signed_in = self.account.is_some();
        let out = self.social.picks_slot.clone();
        std::thread::spawn(move || {
            let result = client.charts().map(|charts| {
                let for_you = signed_in.then(|| crate::identity().ok()).flatten().and_then(|me| {
                    let id = me.player_id();
                    client.for_you(&id, time, &me.sign(&playlibre_hub::for_you_message(&id, time))).ok()
                });
                (charts, for_you)
            });
            *out.lock().unwrap() = Some(result);
        });
    }

    fn send_push_token(&mut self) {
        let social = &mut self.social;
        if let Some(result) = social.push_slot.lock().unwrap().take()
            && result.is_err()
        {
            social.push_sent = None;
            social.push_at = Some(Instant::now() + PUSH_RETRY - PUSH_EVERY);
        }
        if social.push_at.is_some_and(|at| at.elapsed() < PUSH_EVERY) {
            return;
        }
        social.push_at = Some(Instant::now());
        let Some(player_id) = self.account.as_ref().map(|a| a.player_id.clone()) else { return };
        let Some((platform, token)) = crate::push::token() else { return };
        let sent = Some((player_id, token.clone()));
        if self.social.push_sent == sent {
            return;
        }
        self.social.push_sent = sent;
        self.push_device(platform, token, true, Some(self.social.push_slot.clone()));
    }

    /// Stops notifications on this phone for the account signed in now.
    pub fn push_off(&mut self) {
        if self.social.push_sent.take().is_some()
            && let Some((platform, token)) = crate::push::token()
        {
            self.push_device(platform, token, false, None);
        }
    }

    fn push_device(
        &mut self,
        platform: playlibre_hub::PushPlatform,
        token: String,
        on: bool,
        out: Option<Slot<()>>,
    ) {
        let time = self.social.clock.stamp();
        let client = self.client();
        let Ok(me) = crate::identity() else { return };
        let mut device = playlibre_hub::PushDevice {
            player_id: me.player_id(),
            platform,
            token,
            on,
            time,
            signature: String::new(),
        };
        device.signature = me.sign(&playlibre_hub::push_message(&device));
        std::thread::spawn(move || {
            let result = client.push_device(&device);
            if let Some(out) = out {
                *out.lock().unwrap() = Some(result);
            }
        });
    }

    /// Fetches the friends list again now.
    pub fn refresh_friends(&mut self) {
        let time = self.social.clock.stamp();
        self.social.friends_busy = true;
        self.social.friends_at = Some(Instant::now());
        let client = self.client();
        let out = self.social.friends_slot.clone();
        std::thread::spawn(move || {
            let result = crate::identity().and_then(|me| {
                let id = me.player_id();
                let signature = me.sign(&playlibre_hub::friends_list_message(&id, time));
                client.friends(&id, time, &signature)
            });
            *out.lock().unwrap() = Some(result);
        });
    }

    pub fn refresh_party(&mut self) {
        let time = self.social.clock.stamp();
        self.social.party_busy = true;
        let client = self.client();
        let out = self.social.party_slot.clone();
        std::thread::spawn(move || {
            let result = crate::identity().and_then(|me| {
                let id = me.player_id();
                client.party(&id, time, &me.sign(&playlibre_hub::party_view_message(&id, time)))
            });
            *out.lock().unwrap() = Some(result);
        });
    }

    pub fn change_party(&mut self, action: PartyAction, target: &str, done: String) {
        let time = self.social.clock.stamp();
        self.social.party_status = None;
        let client = self.client();
        let out = self.social.party_changed.clone();
        let target = target.to_owned();
        std::thread::spawn(move || {
            let result = crate::identity().and_then(|me| {
                let player_id = me.player_id();
                let signature = me.sign(&playlibre_hub::party_message(&player_id, action, &target, time));
                client.change_party(&PartyChange { player_id, action, target, time, signature })
            });
            *out.lock().unwrap() = Some(result.map(|party| (party, done)));
        });
    }

    pub fn party_follow(&mut self) -> Option<String> {
        let me = self.account.as_ref()?.player_id.clone();
        let party = self.social.party.party.as_ref()?;
        let leader = party.leader().filter(|l| l.player_id != me)?;
        let Some(server) = &leader.server else {
            self.social.followed = None;
            return None;
        };
        let here =
            self.social.joined.as_ref().map(|s| s.server_id.as_str()).or(self.social.hosting.as_deref());
        if here == Some(server.server_id.as_str())
            || self.social.followed.as_deref() == Some(server.server_id.as_str())
            || server.players >= server.max_players
        {
            return None;
        }
        self.social.followed = Some(server.server_id.clone());
        Some(server.code.clone())
    }

    pub fn playing_game_id(&self, playing: bool) -> Option<String> {
        if !playing {
            return None;
        }
        match &self.social.joined {
            Some(server) => server.game_id.clone(),
            None => self.social.next_game.as_ref().and_then(|g| g.game_id.clone()),
        }
    }

    /// Tells the Hub this player is online and where, when that changes
    /// and every little while.
    fn send_presence(&mut self, playing: bool) {
        let social = &self.social;
        let (game, game_id, server_id) = if !playing {
            (None, None, None)
        } else if let Some(server) = &social.joined {
            (Some(server.game.clone()), server.game_id.clone(), Some(server.server_id.clone()))
        } else {
            let next = social.next_game.clone();
            (
                Some(next.as_ref().map_or_else(|| "a game".to_owned(), |g| g.title.clone())),
                next.and_then(|g| g.game_id),
                social.server_id.clone().or_else(|| social.hosting.clone()),
            )
        };
        let state = (true, game.clone(), server_id.clone(), self.hub_address.clone());
        let due = self.social.presence_at.is_none_or(|at| at.elapsed() > PRESENCE_EVERY);
        if !due && self.social.presence_sent.as_ref() == Some(&state) {
            return;
        }
        if self.social.presence_at.is_some_and(|at| at.elapsed() < Duration::from_secs(1)) {
            // Changes settle before they're sent.
            return;
        }
        self.social.presence_at = Some(Instant::now());
        self.social.presence_sent = Some(state);
        let time = self.social.clock.stamp();
        let client = self.client();
        std::thread::spawn(move || {
            let Ok(me) = crate::identity() else { return };
            let mut update = PresenceUpdate {
                player_id: me.player_id(),
                online: true,
                game,
                game_id,
                server_id,
                time,
                signature: String::new(),
            };
            update.signature = me.sign(&playlibre_hub::presence_message(&update));
            let _ = client.presence(&update);
        });
    }

    /// Sends a friend request (or accepts theirs) with `Add`; unfriends,
    /// declines or takes a request back with `Remove`.
    pub fn change_friend(&mut self, other_id: &str, name: &str, action: FriendAction) {
        let time = self.social.clock.stamp();
        self.social.changing.push(other_id.to_owned());
        self.social.change_status = None;
        let client = self.client();
        let out = self.social.changed.clone();
        let (other_id, name) = (other_id.to_owned(), name.to_owned());
        std::thread::spawn(move || {
            let result = crate::identity().and_then(|me| {
                let player_id = me.player_id();
                let signature = me.sign(&playlibre_hub::friend_message(&player_id, &other_id, action, time));
                let change = FriendChange { player_id, other_id: other_id.clone(), action, time, signature };
                client.change_friend(&change).map(|state| (other_id, name, state))
            });
            *out.lock().unwrap() = Some(result);
        });
    }

    /// Looks for people by name (this player too, shown as them).
    pub fn find_people(&mut self) {
        let search = self.social.people_search.trim().to_owned();
        self.social.people_for = search.clone();
        if search.is_empty() {
            self.social.people.clear();
            return;
        }
        let client = self.client();
        let out = self.social.people_slot.clone();
        std::thread::spawn(move || {
            let result = client.people(&search);
            *out.lock().unwrap() = Some(result);
        });
    }

    /// Notes what the home screen is about to start, so presence and
    /// hosting can say which game and server it is.
    pub fn picked(&mut self, pick: &Pick) {
        match pick {
            Pick::Play(game) | Pick::Host(game) | Pick::Edit(game) => {
                self.social.next_game = Some(game_ref(game));
                self.social.joined = None;
                self.social.server_id = None;
                self.social.unlisted = None;
            }
            Pick::Join { code, .. } => {
                let code = code.trim();
                let party = self
                    .social
                    .party
                    .party
                    .iter()
                    .flat_map(|p| p.members.iter().filter_map(|m| m.server.as_ref()));
                let listed = self
                    .servers()
                    .iter()
                    .chain(self.social.friends.friends.iter().filter_map(|f| f.server.as_ref()))
                    .chain(party)
                    .find(|s| s.code.trim() == code)
                    .cloned();
                let again = self.social.unlisted.take().is_some_and(|u| u.code == code);
                let known = self.social.next_game.take().filter(|_| again);
                let known_id = self.social.server_id.take().filter(|_| again);
                let found = self.social.found.take().filter(|(c, _)| c.trim() == code);
                self.social.server_id =
                    found.and_then(|(_, id)| id).or(known_id).filter(|_| listed.is_none());
                let teleporting = self.social.teleporting.take().or(known);
                self.social.next_game = listed
                    .as_ref()
                    .map(|s| GameRef { title: s.game.clone(), game_id: s.game_id.clone() })
                    .or(teleporting);
                self.social.unlisted =
                    listed.is_none().then(|| Unlisted { code: code.to_owned(), ..Default::default() });
                self.social.joined = listed;
            }
            Pick::Browse => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn games_know_their_ids() {
        let starter = Game::File("/data/official/Kart race.lrx".into());
        assert_eq!(game_ref(&starter).game_id.as_deref(), Some("starter:Kart race"));
        let downloaded = std::path::PathBuf::from("/data/downloads/Tower of fun (abc123).lrx");
        let got = game_ref(&Game::File(downloaded));
        assert_eq!(got.title, "Tower of fun");
        assert_eq!(got.game_id.as_deref(), Some("abc123"));
        let mine = game_ref(&Game::File("/games/Mine (old).lrx".into()));
        assert_eq!((mine.title.as_str(), mine.game_id), ("Mine (old)", None));
    }

    #[test]
    fn a_server_that_just_started_is_found_after_joining() {
        let running = playlibre_hub::start("127.0.0.1:0".parse().unwrap(), None).unwrap();
        let mut platform = Platform::default();
        platform.hub_address = running.url();
        let key = [7; 32];
        let id = playlibre_hub::player_id_of(&key);
        let code = playlibre_hub::code_for(&id);
        let join = Pick::Join { code: code.clone(), name: "Ana".into() };
        let game = GameRef { title: "Tower".into(), game_id: Some("starter:Tower".into()) };
        platform.social.teleporting = Some(game.clone());
        platform.picked(&join);
        platform.picked(&join);
        assert_eq!(platform.social.next_game, Some(game));

        let beat = playlibre_hub::Heartbeat {
            server_id: id.clone(),
            secret: playlibre_hub::new_secret(),
            name: "Ana's game".into(),
            game: "Tower".into(),
            code,
            players: 1,
            max_players: 8,
            kind: playlibre_hub::HostKind::Player,
            game_id: Some("starter:Tower".into()),
            host_id: None,
            host_signature: None,
            game_version: None,
            reachable: None,
        };
        platform.client().heartbeat(&playlibre_hub::signed_heartbeat(&key, beat)).unwrap();
        let until = Instant::now() + Duration::from_secs(10);
        while platform.social.joined.is_none() && Instant::now() < until {
            platform.look_for_joined();
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(platform.social.joined.as_ref().map(|s| s.server_id.as_str()), Some(id.as_str()));

        platform.picked(&Pick::Join { code: "other".into(), name: "Ana".into() });
        assert_eq!(platform.social.next_game, None);
    }
}
