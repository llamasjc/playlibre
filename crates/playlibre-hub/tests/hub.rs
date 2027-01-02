//! A Hub on this computer, with hosts announcing themselves to it.

use std::time::{Duration, Instant};

use playlibre_hub::{Announcer, Heartbeat, HostKind, HubClient, Listing, new_secret, start};

fn beat(id: &str, secret: &str, kind: HostKind, players: u32) -> Heartbeat {
    Heartbeat {
        server_id: id.into(),
        secret: secret.into(),
        name: format!("{id} server"),
        game: "Obby Tower".into(),
        code: format!("lrx1{id}"),
        players,
        max_players: 10,
        kind,
        game_id: None,
        host_id: None,
        host_signature: None,
        game_version: None,
        reachable: None,
    }
}

#[test]
fn hosts_announce_and_players_find_them() {
    let hub = start("127.0.0.1:0".parse().unwrap(), None).unwrap();
    let client = HubClient::new(&hub.url());
    assert_eq!(client.status().unwrap().servers, 0);

    let (a, b, c) = (new_secret(), new_secret(), new_secret());
    client.heartbeat(&beat("player", &b, HostKind::Player, 2)).unwrap();
    assert!(client.heartbeat(&beat("official", &a, HostKind::Official, 9)).is_err());
    assert!(client.heartbeat(&beat("community", &c, HostKind::Community, 1)).is_err());

    let list = client.servers("").unwrap();
    let ids: Vec<&str> = list.iter().map(|s| s.server_id.as_str()).collect();
    assert_eq!(ids, ["player"]);
    assert_eq!(list[0].code, "lrx1player");
    assert_eq!(client.status().unwrap().players, 2);

    // Someone else cannot take over a listed server.
    assert!(client.heartbeat(&beat("player", &new_secret(), HostKind::Player, 0)).is_err());
    // Updates replace the listing.
    client.heartbeat(&beat("player", &b, HostKind::Player, 5)).unwrap();
    let list = client.servers("player").unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].players, 5);
    assert!(client.servers("nothing like this").unwrap().is_empty());

    client.remove("player", &b).unwrap();
    assert!(client.servers("").unwrap().is_empty());
}

#[test]
fn an_announcer_lists_a_game_once_it_has_a_code() {
    let hub = start("127.0.0.1:0".parse().unwrap(), None).unwrap();
    let client = HubClient::new(&hub.url());
    let announcer = Announcer::start(
        client.clone(),
        "alice".into(),
        Listing { name: "Alice's game".into(), game: "Kart race".into(), ..Default::default() },
    );
    std::thread::sleep(Duration::from_millis(700));
    assert!(client.servers("").unwrap().is_empty(), "listed before it had a code");
    announcer.update(|l| l.code = Some("lrx1abc".into()));
    let start = Instant::now();
    while client.servers("").unwrap().is_empty() {
        assert!(start.elapsed() < Duration::from_secs(5), "never listed");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(announcer.status().unwrap().starts_with("Listed on"));
    drop(announcer);
    let start = Instant::now();
    while !client.servers("").unwrap().is_empty() {
        assert!(start.elapsed() < Duration::from_secs(5), "still listed after stopping");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn addresses_are_tidied() {
    assert_eq!(HubClient::new("192.168.1.106").url(), "http://192.168.1.106:7430");
    assert_eq!(HubClient::new("http://hub.example.com/").url(), "http://hub.example.com:7430");
    assert_eq!(HubClient::new("https://hub.example.com:443").url(), "https://hub.example.com:443");
    assert_eq!(HubClient::new("localhost:9000").url(), "http://localhost:9000");
    // HTTPS goes to its usual port, as behind a web server it does.
    assert_eq!(HubClient::new("https://hub.example.com/").url(), "https://hub.example.com");
}

#[test]
fn games_are_published_found_downloaded_and_updated() {
    use playlibre_hub::{DownloadProof, Publish, player_id_of, publish_message, sign};
    let hub = start("127.0.0.1:0".parse().unwrap(), None).unwrap();
    let client = HubClient::new(&hub.url());
    let secret = new_secret();
    let alice = [3; 32];
    let game = |id: Option<String>, secret: &str, place: &str| Publish {
        game_id: id,
        secret: secret.into(),
        title: "Lava Tower".into(),
        author: "Alice".into(),
        description: "Climb before the lava does".into(),
        place: place.into(),
        author_id: Some(player_id_of(&alice)),
        author_signature: Some(sign(&alice, &publish_message(secret))),
        host_place: None,
    };
    let proof = |id: &str, key: &[u8; 32]| DownloadProof::new(id, player_id_of(key), |m| sign(key, m));
    let first = client.publish(&game(None, &secret, r#"{"version":1,"root":{}}"#)).unwrap();
    assert_eq!(first.version, 1);
    assert_eq!(client.status().unwrap().games, 1);

    let list = client.games("lava").unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].title, "Lava Tower");
    assert_eq!(list[0].author, "Alice");
    assert!(client.games("kart").unwrap().is_empty());

    // The place (server scripts and all) goes to its creator only: players
    // join a server of it instead.
    assert!(client.download(&first.game_id, None).unwrap_err().contains("only its creator"));
    assert!(client.download(&first.game_id, Some(&proof(&first.game_id, &[4; 32]))).is_err());
    let mine = proof(&first.game_id, &alice);
    assert_eq!(client.download(&first.game_id, Some(&mine)).unwrap(), r#"{"version":1,"root":{}}"#);
    assert_eq!(client.games("").unwrap()[0].plays, 1);

    // A new version from whoever published it; no one else can replace it.
    let second =
        client.publish(&game(Some(first.game_id.clone()), &secret, r#"{"version":1,"root":{"x":1}}"#));
    assert_eq!(second.unwrap().version, 2);
    let stolen = client.publish(&game(Some(first.game_id.clone()), &new_secret(), "{}"));
    assert!(stolen.unwrap_err().contains("someone else"));
    assert_eq!(client.download(&first.game_id, Some(&mine)).unwrap(), r#"{"version":1,"root":{"x":1}}"#);

    // Only saved games are taken.
    assert!(client.publish(&game(None, &secret, "not a game")).is_err());
    let untitled = Publish { title: " ".into(), ..game(None, &secret, "{}") };
    assert!(client.publish(&untitled).is_err());

    client.unpublish(&first.game_id, &secret).unwrap();
    assert!(client.games("").unwrap().is_empty());
    assert!(client.download(&first.game_id, Some(&mine)).is_err());
}

#[test]
fn players_claim_names_and_their_signed_games_show_them() {
    use playlibre_hub::{
        AccountUpdate, Publish, account_message, player_id_of, publish_into_message, publish_message, sign,
    };
    let hub = start("127.0.0.1:0".parse().unwrap(), None).unwrap();
    let client = HubClient::new(&hub.url());
    let (alice_key, ana_key) = ([7u8; 32], [9u8; 32]);
    let (alice, ana) = (player_id_of(&alice_key), player_id_of(&ana_key));
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
    let account = |key: &[u8; 32], id: &str, name: &str, time: i64| {
        let look = serde_json::json!({ "hat": "Crown" });
        AccountUpdate {
            player_id: id.into(),
            name: name.into(),
            about: "I build obbies".into(),
            signature: sign(key, &account_message(id, name, "I build obbies", &look, time)),
            look,
            time,
            work: Some(playlibre_hub::account_work(id, name)),
            email: None,
            under_13: false,
            terms: playlibre_hub::TERMS_VERSION,
        }
    };
    client.update_account(&account(&alice_key, &alice, "Alice", now)).unwrap();
    // Names are one per Hub, whatever the case, and checked.
    assert!(client.update_account(&account(&ana_key, &ana, "alice", now)).unwrap_err().contains("already"));
    assert!(client.update_account(&account(&ana_key, &ana, "a b", now)).is_err());
    // No one can change someone else's account, or bring back an old change.
    let mut forged = account(&ana_key, &alice, "Alice2", now + 1);
    forged.signature = sign(&ana_key, b"anything");
    assert!(client.update_account(&forged).is_err());
    assert!(client.update_account(&account(&alice_key, &alice, "Alice", now)).is_err());
    client.update_account(&account(&alice_key, &alice, "AliceBuilds", now + 1)).unwrap();

    // A game signed by Alice shows his account name, and his page lists it.
    let secret = new_secret();
    let game = Publish {
        game_id: None,
        secret: secret.clone(),
        title: "Lava Tower".into(),
        author: "whatever".into(),
        description: String::new(),
        place: "{}".into(),
        author_id: Some(alice.clone()),
        author_signature: Some(sign(&alice_key, &publish_message(&secret))),
        host_place: None,
    };
    client.publish(&game).unwrap();
    let listed = &client.games("AliceBuilds").unwrap()[0];
    assert_eq!(listed.author, "AliceBuilds");
    assert_eq!(listed.author_id.as_deref(), Some(alice.as_str()));
    let page = client.profile("alicebuilds").unwrap().expect("found by name");
    assert_eq!(page.player_id, alice);
    assert_eq!(page.look["hat"], "Crown");
    assert_eq!(page.games.len(), 1);
    assert_eq!(client.people("alice").unwrap().len(), 1);
    assert!(client.profile("nobody").unwrap().is_none());

    // Claiming to be Alice without his key doesn't work.
    let other = new_secret();
    let fake = Publish {
        secret: other.clone(),
        author_signature: Some(sign(&ana_key, &publish_message(&other))),
        ..game.clone()
    };
    assert!(client.publish(&fake).is_err());

    // From another computer, without the secret, Alice can still publish into his game.
    let id = client.games("AliceBuilds").unwrap()[0].game_id.clone();
    let fresh = new_secret();
    let into = |secret: &str, key: &[u8; 32]| Publish {
        game_id: Some(id.clone()),
        secret: secret.into(),
        author_signature: Some(sign(key, &publish_into_message(&id, secret))),
        ..game.clone()
    };
    let other = new_secret();
    assert!(client.publish(&into(&other, &ana_key)).is_err());
    let plain = Publish {
        game_id: Some(id.clone()),
        secret: fresh.clone(),
        author_signature: Some(sign(&alice_key, &publish_message(&fresh))),
        ..game.clone()
    };
    assert!(client.publish(&plain).is_err());
    assert_eq!(client.publish(&into(&fresh, &alice_key)).unwrap().version, 2);
    assert_eq!(client.publish(&plain).unwrap().version, 3);
    let old = Publish { game_id: Some(id.clone()), ..game };
    assert!(client.publish(&old).is_err());
}

#[test]
fn creators_share_hats_and_others_find_and_wear_them() {
    use playlibre_hub::{NewItem, add_owner, item_message, open_db, player_id_of, sign, unlist_message};
    let dir = std::env::temp_dir().join(format!("playlibre-hats-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let path = dir.join("hub.sqlite");
    let hub = start("127.0.0.1:0".parse().unwrap(), Some(&path)).unwrap();
    let client = HubClient::new(&hub.url());
    let key = [3u8; 32];
    let me = player_id_of(&key);
    let hat = serde_json::json!({ "name": "Top hat", "parts": [{ "size": [1, 1, 1], "at": [0, 1, 0], "color": [0, 0, 0] }] });
    let item = |name: &str, data: serde_json::Value, signer: &[u8; 32]| NewItem {
        creator_id: me.clone(),
        name: name.into(),
        kind: "hat".into(),
        signature: sign(signer, &item_message(&me, name, "hat", &data, 5)),
        data,
        time: 5,
    };
    // Only Hat-Makers (owners are ones) make hats for now.
    assert!(client.share_item(&item("Top hat", hat.clone(), &key)).unwrap_err().contains("Hat-Makers"));
    add_owner(&open_db(Some(&path)).unwrap(), &me).unwrap();
    let shared = client.share_item(&item("Top hat", hat.clone(), &key)).unwrap();
    assert_eq!(shared.creator, "Someone");
    // Signed by someone else, or not a hat: turned away.
    assert!(client.share_item(&item("Fake", hat.clone(), &[4u8; 32])).is_err());
    assert!(client.share_item(&item("Shoe", serde_json::json!({ "laces": 2 }), &key)).is_err());
    let found: Vec<_> =
        client.catalog("top hat").unwrap().into_iter().filter(|i| i.creator_id == me).collect();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].data, hat);
    client.wore(&shared.item_id).unwrap();
    assert_eq!(client.catalog("").unwrap().iter().find(|i| i.item_id == shared.item_id).unwrap().wears, 1);

    // Only the creator takes it out.
    assert!(client.unlist(&shared.item_id, &sign(&[4u8; 32], &unlist_message(&shared.item_id))).is_err());
    client.unlist(&shared.item_id, &sign(&key, &unlist_message(&shared.item_id))).unwrap();
    assert!(client.catalog("").unwrap().iter().all(|i| i.item_id != shared.item_id));
}

#[test]
fn reported_games_drop_off_until_whoever_runs_the_hub_clears_them() {
    use playlibre_hub::{HIDE_AFTER_REPORTS, Publish, Report, open_db, player_id_of, report_message, sign};
    let dir = std::env::temp_dir().join(format!("playlibre-hub-reports-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let db_path = dir.join("hub.sqlite");
    let hub = start("127.0.0.1:0".parse().unwrap(), Some(&db_path)).unwrap();
    let client = HubClient::new(&hub.url());
    let game = Publish {
        game_id: None,
        secret: new_secret(),
        title: "Rude game".into(),
        author: "x".into(),
        description: String::new(),
        place: "{}".into(),
        author_id: None,
        author_signature: None,
        host_place: None,
    };
    let id = client.publish(&game).unwrap().game_id;
    let report = |key: u8, reason: &str| {
        let secret = [key; 32];
        let me = player_id_of(&secret);
        Report {
            signature: sign(&secret, &report_message(&me, "game", &id, reason, "", 1)),
            reporter_id: me,
            kind: "game".into(),
            target: id.clone(),
            reason: reason.into(),
            evidence: String::new(),
            time: 1,
            server_id: None,
        }
    };
    // The same player reporting twice counts once.
    client.report(&report(1, "rude")).unwrap();
    client.report(&report(1, "very rude")).unwrap();
    assert_eq!(client.games("").unwrap().len(), 1);
    // A forged report doesn't count.
    let mut forged = report(2, "rude");
    forged.reporter_id = player_id_of(&[9; 32]);
    assert!(client.report(&forged).is_err());
    for key in 2..=HIDE_AFTER_REPORTS as u8 {
        client.report(&report(key, "rude")).unwrap();
    }
    assert!(client.games("").unwrap().is_empty(), "hidden once enough players report it");
    assert!(client.download(&id, None).is_err());

    // Whoever runs the Hub sees why, and can put it back.
    let db = open_db(Some(&db_path)).unwrap();
    let reported = playlibre_hub::reports(&db);
    assert_eq!(reported.len(), 1);
    assert!(reported[0].hidden);
    assert_eq!(reported[0].name.as_deref(), Some("Rude game"));
    assert!(reported[0].reasons.contains(&"very rude".to_owned()));
    playlibre_hub::clear_reports(&db, "game", &id).unwrap();
    assert_eq!(client.games("").unwrap().len(), 1);
    playlibre_hub::take_down(&db, "game", &id).unwrap();
    assert!(client.games("").unwrap().is_empty());
    drop(hub);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn web_pages_may_call_the_hub() {
    let hub = start("127.0.0.1:0".parse().unwrap(), None).unwrap();
    let agent = ureq::Agent::from(ureq::Agent::config_builder().proxy(None).build());
    let answer = agent.get(&hub.url()).header("Origin", "https://playlibre.net").call().unwrap();
    assert_eq!(answer.headers().get("access-control-allow-origin").unwrap(), "*");
    let preflight = agent
        .options(format!("{}/accounts", hub.url()))
        .header("Origin", "https://playlibre.net")
        .header("Access-Control-Request-Method", "POST")
        .header("Access-Control-Request-Headers", "content-type")
        .call()
        .unwrap();
    assert!(
        preflight.headers().get("access-control-allow-methods").unwrap().to_str().unwrap().contains("POST")
    );
}

#[test]
fn assets_are_kept_by_hash_and_handed_back() {
    let hub = start("127.0.0.1:0".parse().unwrap(), None).unwrap();
    let client = HubClient::new(&hub.url());
    let picture = b"\x89PNG not really a picture".to_vec();
    let hash = playlibre_hub::asset_hash(&picture);
    let hashes = [hash.clone()];
    assert_eq!(client.missing_assets(&hashes).unwrap(), hashes);
    assert!(client.asset(&hash).is_err());
    assert_eq!(client.put_asset(&picture).unwrap(), hash);
    assert_eq!(client.put_asset(&picture).unwrap(), hash);
    assert!(client.missing_assets(&hashes).unwrap().is_empty());
    assert_eq!(client.asset(&hash).unwrap(), picture);
    let wrong = ureq::post(format!("{}/assets/{hash}", hub.url())).send(&b"something else"[..]);
    assert!(wrong.is_err());
}

#[test]
fn official_games_come_from_the_hub() {
    let dir = std::env::temp_dir().join(format!("playlibre-official-{}", new_secret()));
    let path = dir.join("hub.sqlite");
    let db = playlibre_hub::open_db(Some(&path)).unwrap();
    let chess = playlibre_hub::StarterPlace {
        name: "Chess".into(),
        about: "Chess".into(),
        symbol: String::new(),
        place: r#"{"format":"playlibre-place","children":[]}"#.into(),
    };
    playlibre_hub::set_official(&db, std::slice::from_ref(&chess)).unwrap();
    drop(db);
    let hub = start("127.0.0.1:0".parse().unwrap(), Some(&path)).unwrap();
    let client = HubClient::new(&hub.url());
    let list = client.official().unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].name, "Chess");
    assert_eq!(list[0].hash, playlibre_hub::asset_hash(chess.place.as_bytes()));
    assert_eq!(client.official_place("Chess").unwrap(), chess.place);
    assert!(client.official_place("Nothing").is_err());
    drop(hub);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn the_hub_tells_apps_about_its_relay() {
    let hub = start("127.0.0.1:0".parse().unwrap(), None).unwrap();
    assert_eq!(HubClient::new(&hub.url()).status().unwrap().relay, None);
    let options =
        playlibre_hub::HubOptions { relay_url: Some("https://hub.example.net".into()), ..Default::default() };
    let hub = playlibre_hub::start_with("127.0.0.1:0".parse().unwrap(), None, options).unwrap();
    assert_eq!(
        HubClient::new(&hub.url()).status().unwrap().relay.as_deref(),
        Some("https://hub.example.net")
    );
    assert_eq!(HubClient::new(&hub.url()).status().unwrap().relays, ["https://hub.example.net"]);
    assert!(HubClient::new(&hub.url()).health().unwrap().ok);
}

#[test]
fn a_server_id_with_stray_spaces_takes_nobodys_listing() {
    let hub = start("127.0.0.1:0".parse().unwrap(), None).unwrap();
    let client = HubClient::new(&hub.url());
    let secret = new_secret();
    client.heartbeat(&beat("player", &secret, HostKind::Player, 2)).unwrap();
    for id in [" player", "player ", "player\n"] {
        let mut theft = beat(id, &new_secret(), HostKind::Player, 9);
        theft.code = "lrx1thief".into();
        assert!(client.heartbeat(&theft).is_err(), "{id:?}");
    }
    let list = client.servers("").unwrap();
    assert_eq!((list.len(), list[0].code.as_str(), list[0].players), (1, "lrx1player", 2));
    client.heartbeat(&beat("player", &secret, HostKind::Player, 3)).unwrap();
}

#[test]
fn an_unsigned_update_leaves_a_game_with_its_author() {
    use playlibre_hub::{Publish, player_id_of, publish_message, sign};
    let path = std::env::temp_dir().join(format!("playlibre-unsigned-{}.sqlite", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let hub = start("127.0.0.1:0".parse().unwrap(), Some(&path)).unwrap();
    let client = HubClient::new(&hub.url());
    let (secret, key) = (new_secret(), [4u8; 32]);
    let me = player_id_of(&key);
    let mut game = Publish {
        game_id: None,
        secret: secret.clone(),
        title: "Tower".into(),
        author: "Ann".into(),
        description: String::new(),
        place: "{}".into(),
        author_id: Some(me.clone()),
        author_signature: Some(sign(&key, &publish_message(&secret))),
        host_place: None,
    };
    let id = client.publish(&game).unwrap().game_id;
    (game.game_id, game.author_id, game.author_signature) = (Some(id.clone()), None, None);
    assert_eq!(client.publish(&game).unwrap().version, 2);
    assert_eq!(client.game(&id).unwrap().author_id, Some(me.clone()));
    // Nor does leaving the name off get a banned player's game back up.
    let db = playlibre_hub::open_db(Some(&path)).unwrap();
    db.execute("INSERT INTO banned (player_id, reason, since) VALUES (?1, 'x', 0)", [&me]).unwrap();
    assert!(client.publish(&game).unwrap_err().contains("banned"));
    drop(hub);
    let _ = std::fs::remove_file(&path);
}
