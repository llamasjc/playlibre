use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use playlibre_engine::net::{KnownUserId, UserIdLookup};
use playlibre_engine::{PlaySession, pictures};
use playlibre_hub::{ASSET_PREFIX, AssetKind, GroupRole, HubClient, asset_hash};
use playlibre_instance::serde_json::{Value, json};

/// How long an answer about a player's `UserId` is good for.
const KNOWN_FOR: Duration = Duration::from_secs(60);

/// Asks the Hub for the `UserId` of players who join, off the game's thread.
/// When the Hub doesn't answer, it is the one their key starts out with.
pub fn user_ids(hub: HubClient) -> UserIdLookup {
    type Known = HashMap<String, (Instant, KnownUserId)>;
    let known: Arc<Mutex<Known>> = Arc::default();
    Box::new(move |account| {
        let mut list = known.lock().unwrap();
        if let Some((at, user_id)) = list.get(account)
            && (*user_id == KnownUserId::Asking || at.elapsed() < KNOWN_FOR)
        {
            return *user_id;
        }
        list.retain(|_, (at, _)| at.elapsed() < KNOWN_FOR);
        list.insert(account.to_owned(), (Instant::now(), KnownUserId::Asking));
        let (hub, known, account) = (hub.clone(), known.clone(), account.to_owned());
        std::thread::spawn(move || {
            let answer = match hub.user_id(&account).or_else(|_| hub.user_id(&account)) {
                Ok(Some(user_id)) => KnownUserId::Is(user_id),
                Ok(None) => KnownUserId::Nobody,
                Err(_) => KnownUserId::Is(playlibre_hub::user_id_of(&account)),
            };
            known.lock().unwrap().insert(account, (Instant::now(), answer));
        });
        KnownUserId::Asking
    })
}

type Done = Arc<Mutex<Vec<Answer>>>;

enum Answer {
    Lookup(String, Option<Value>),
    Item(i64, String, Option<Value>),
    Bought(i64, String, bool),
}

pub struct Lookups {
    hub: HubClient,
    busy: HashSet<String>,
    done: Done,
}

impl Lookups {
    pub fn new(hub: HubClient) -> Self {
        Self { hub, busy: HashSet::new(), done: Arc::default() }
    }

    pub fn url(&self) -> &str {
        self.hub.url()
    }

    fn spawn(&self, work: impl FnOnce(&HubClient) -> Answer + Send + 'static) {
        let (hub, done) = (self.hub.clone(), self.done.clone());
        std::thread::spawn(move || {
            let answer = work(&hub);
            done.lock().unwrap().push(answer);
        });
    }

    fn account(session: &PlaySession, user: i64, local_account: Option<&str>) -> Option<String> {
        let player = session.player_with_user_id(user)?;
        if Some(player) == session.local_player() {
            local_account.map(str::to_owned)
        } else {
            session.account_of(player)
        }
    }

    pub fn tick(&mut self, session: &mut PlaySession, local_account: Option<&str>) {
        session.set_lookups_on(true);
        for key in session.take_lookups() {
            if !self.busy.insert(key.clone()) {
                continue;
            }
            let account = key
                .strip_prefix("owns:")
                .and_then(|rest| rest.split_once(':'))
                .and_then(|(user, _)| user.parse().ok())
                .and_then(|user| Self::account(session, user, local_account));
            self.spawn(move |hub| {
                let answer = look_up(hub, &key, account);
                Answer::Lookup(key, answer)
            });
        }
        for (user, item) in session.take_item_prompts() {
            self.spawn(move |hub| {
                let info = hub.item(&item).ok().map(|i| {
                    json!({ "kind": "item", "id": i.item_id, "name": i.name, "about": "", "price": i.price })
                });
                Answer::Item(user, item, info)
            });
        }
        let mut others = Vec::new();
        for (player, answer) in session.take_player_answers() {
            if answer.get("kind").and_then(Value::as_str) != Some("item") {
                others.push((player, answer));
                continue;
            }
            let Some(item) = answer.get("id").and_then(Value::as_str).map(str::to_owned) else { continue };
            let Some(user) = session.user_id_of(player) else { continue };
            let bought = answer.get("bought").and_then(Value::as_bool) == Some(true);
            match Self::account(session, user, local_account).filter(|_| bought) {
                Some(account) => self.spawn(move |hub| {
                    let owned = hub.owns_item(&item, &account).unwrap_or(false);
                    Answer::Bought(user, item, owned)
                }),
                None => session.item_prompt_finished(user, &item, false),
            }
        }
        session.put_back_answers(others);
        let done = std::mem::take(&mut *self.done.lock().unwrap());
        for answer in done {
            match answer {
                Answer::Lookup(key, value) => {
                    self.busy.remove(&key);
                    session.answer_lookup(&key, value);
                }
                Answer::Item(user, item, None) => session.item_prompt_finished(user, &item, false),
                Answer::Item(user, item, Some(ask)) => {
                    let player = session.player_with_user_id(user);
                    match player {
                        Some(p) if session.is_joined() || Some(p) == session.local_player() => {
                            session.put_back_asks(vec![ask])
                        }
                        Some(p) => session.ask_player(p, ask),
                        None => session.item_prompt_finished(user, &item, false),
                    }
                }
                Answer::Bought(user, item, owned) => session.item_prompt_finished(user, &item, owned),
            }
        }
    }
}

fn look_up(hub: &HubClient, key: &str, account: Option<String>) -> Option<Value> {
    let (kind, rest) = key.split_once(':')?;
    match kind {
        "user" => {
            let user: i64 = rest.parse().ok()?;
            let p = hub.profile(&user.to_string()).ok()??;
            Some(user_json(&p))
        }
        "name" => {
            let p = hub.profile(rest).ok()??;
            Some(user_json(&p))
        }
        "thumb" => {
            let (user, shot) = rest.split_once(':')?;
            let shot = playlibre_avatar::Shot::named(shot)?;
            let p = hub.profile(user).ok()??;
            let look = playlibre_avatar::look_of(&p.look, &p.name);
            let bytes = playlibre_avatar::render(&look, shot, 180, 180).png();
            let hash = asset_hash(&bytes);
            pictures::keep_hub_asset(&hash, &bytes);
            pictures::hub_asset_arrived();
            Some(Value::String(format!("{ASSET_PREFIX}{hash}.png")))
        }
        "groups" => {
            let p = hub.profile(rest).ok()??;
            let groups = hub.player_groups(&p.player_id).ok()?;
            Some(Value::Array(
                groups
                    .into_iter()
                    .map(|g| {
                        let (rank, role) = rank_of(g.role);
                        json!({
                            "Id": g.number,
                            "Name": g.name,
                            "Rank": rank,
                            "Role": role,
                            "IsPrimary": g.primary,
                            "IsInClan": false,
                            "EmblemId": 0,
                            "EmblemUrl": "",
                        })
                    })
                    .collect(),
            ))
        }
        "group" => {
            let page = hub.group_by_number(rest.parse().ok()?).ok()?;
            let owner = page.members.iter().find(|m| m.role == playlibre_hub::GroupRole::Owner);
            let roles: Vec<Value> = [GroupRole::Member, GroupRole::Admin, GroupRole::Owner]
                .into_iter()
                .map(|r| {
                    let (rank, name) = rank_of(r);
                    json!({ "Name": name, "Rank": rank })
                })
                .collect();
            Some(json!({
                "Id": playlibre_hub::user_id_of(&page.group.group_id),
                "Name": page.group.name,
                "Description": page.group.about,
                "EmblemUrl": "",
                "Owner": owner.map(|o| json!({ "Id": hub.user_id_or_first(&o.player_id), "Name": o.name })),
                "Roles": roles,
            }))
        }
        "friend" => {
            let (a, b) = rest.split_once(':')?;
            let a = hub.profile(a).ok()??;
            let b = hub.profile(b).ok()??;
            Some(Value::Bool(hub.are_friends(&a.player_id, &b.player_id).ok()?))
        }
        "libinfo" => {
            let item = hub.library_item(rest.parse().ok()?).ok()??;
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or_default();
            let created = iso_time(now - item.created_secs_ago.max(0));
            Some(json!({
                "Name": item.name,
                "Description": item.about,
                "AssetTypeId": item.kind.asset_type(),
                "IsPublicDomain": item.listed,
                "Created": created,
                "CreatorId": hub.user_id_or_first(&item.creator_id),
                "CreatorName": item.creator.unwrap_or_default(),
            }))
        }
        "places" => {
            let game = hub.game(rest).ok()?;
            let places = hub.places(&game.game_id).ok()?;
            Some(Value::Array(
                places.into_iter().map(|p| json!({ "Name": p.name, "PlaceId": p.place_id })).collect(),
            ))
        }
        "asset" => {
            let data = hub.market_data(rest).ok()?;
            (data.kind == AssetKind::Model).then_some(Value::String(data.data))
        }
        "owns" => {
            let (user, item) = rest.split_once(':')?;
            let account = match account {
                Some(a) => a,
                None => hub.profile(user).ok()??.player_id,
            };
            Some(Value::Bool(hub.owns_item(item, &account).unwrap_or(false)))
        }
        _ => None,
    }
}

/// A time as scripts read it: `2026-12-15T19:49:31Z`.
fn iso_time(secs: i64) -> String {
    // Days since 1970 to a calendar date (Howard Hinnant's civil_from_days).
    let z = secs.div_euclid(86_400) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    let s = secs.rem_euclid(86_400);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", s / 3600, s / 60 % 60, s % 60)
}

fn rank_of(role: GroupRole) -> (u8, &'static str) {
    match role {
        GroupRole::Member => (1, "Member"),
        GroupRole::Admin => (254, "Admin"),
        GroupRole::Owner => (255, "Owner"),
    }
}

fn user_json(p: &playlibre_hub::Profile) -> Value {
    let look = playlibre_avatar::look_of(&p.look, &p.name);
    let worn = look.worn();
    let c = |c: playlibre_instance::Color3| json!([c.r, c.g, c.b]);
    json!({
        "name": p.name,
        "user_id": p.user_id(),
        "days": p.joined_secs_ago / 86_400,
        "verified": p.verified,
        "colors": {
            "Head": c(worn.skin),
            "Torso": c(worn.torso),
            "LeftArm": c(worn.arms),
            "RightArm": c(worn.arms),
            "LeftLeg": c(worn.legs),
            "RightLeg": c(worn.legs),
        },
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn times_read_as_scripts_expect() {
        assert_eq!(super::iso_time(0), "1970-01-01T00:00:00Z");
        assert_eq!(super::iso_time(1_797_364_171), "2026-12-15T19:49:31Z");
    }

    #[test]
    fn user_ids_of_joining_players_come_from_the_hub_or_their_key() {
        use playlibre_engine::net::KnownUserId;
        let running = playlibre_hub::start("127.0.0.1:0".parse().unwrap(), None).unwrap();
        // One Hub that answers, and one that isn't there.
        for url in [running.url(), "http://127.0.0.1:1".to_owned()] {
            let user_ids = super::user_ids(playlibre_hub::HubClient::new(&url));
            assert_eq!(user_ids("some-key"), KnownUserId::Asking);
            let answer = (0..500).find_map(|_| {
                std::thread::sleep(std::time::Duration::from_millis(10));
                Some(user_ids("some-key")).filter(|known| *known != KnownUserId::Asking)
            });
            assert_eq!(answer, Some(KnownUserId::Is(playlibre_hub::user_id_of("some-key"))));
        }
    }

    #[test]
    fn user_ids_match_the_engine() {
        for id in ["", "abc", "0123456789abcdef"] {
            assert_eq!(playlibre_hub::user_id_of(id), playlibre_engine::session::user_id_for_key(id));
        }
    }
}
