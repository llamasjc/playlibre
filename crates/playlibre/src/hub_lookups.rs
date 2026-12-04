use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use playlibre_engine::{PlaySession, pictures};
use playlibre_hub::{ASSET_PREFIX, AssetKind, GroupRole, HubClient, asset_hash};
use playlibre_instance::serde_json::{Value, json};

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
                "Owner": owner.map(|o| json!({ "Id": playlibre_hub::user_id_of(&o.player_id), "Name": o.name })),
                "Roles": roles,
            }))
        }
        "friend" => {
            let (a, b) = rest.split_once(':')?;
            let a = hub.profile(a).ok()??;
            let b = hub.profile(b).ok()??;
            Some(Value::Bool(hub.are_friends(&a.player_id, &b.player_id).ok()?))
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
        "user_id": playlibre_hub::user_id_of(&p.player_id),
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
    fn user_ids_match_the_engine() {
        for id in ["", "abc", "0123456789abcdef"] {
            assert_eq!(playlibre_hub::user_id_of(id), playlibre_engine::session::user_id_for_key(id));
        }
    }
}
