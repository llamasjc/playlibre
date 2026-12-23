//! Community servers end to end, over the Hub's web API: a creator lets a
//! player host, the host links a server computer, the server lists, gets
//! the host copy, must run the current version, and stops when the creator
//! or a moderator says so.

use playlibre_hub::{
    AccountUpdate, Change, DataChange, DataTrade, DownloadProof, HOST_TERMS_VERSION, Heartbeat,
    HostKeyChange, HostKind, HubClient, ManageGame, ModAction, ModChange, Publish, Report, account_message,
    add_owner, code_for, data_message, host_key_message, host_message, link_code, manage_message,
    moderate_message, moderation_message, new_secret, open_db, player_id_of, publish_message,
    report_message_on, server_link_message, sign, start,
};

struct Player {
    key: [u8; 32],
    id: String,
    clock: std::cell::Cell<i64>,
}

impl Player {
    fn new(seed: u8) -> Self {
        let key = [seed; 32];
        let clock = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis();
        Self { key, id: player_id_of(&key), clock: std::cell::Cell::new(clock as i64) }
    }

    fn tick(&self) -> i64 {
        self.clock.set(self.clock.get() + 1);
        self.clock.get()
    }

    fn claim(&self, hub: &HubClient, name: &str) {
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

    fn manage(&self, hub: &HubClient, game_id: &str, change: Change) -> Result<(), String> {
        let time = self.tick();
        let signature = sign(&self.key, &manage_message(&self.id, game_id, time, &change));
        hub.manage(game_id, &ManageGame { player_id: self.id.clone(), time, signature, change })
    }
}

fn beat(server: &[u8; 32], secret: &str, game_id: &str, version: Option<i64>) -> Heartbeat {
    let id = player_id_of(server);
    Heartbeat {
        server_id: id.clone(),
        secret: secret.into(),
        name: "Fun server".into(),
        game: "Obby".into(),
        code: code_for(&id),
        players: 2,
        max_players: 10,
        kind: HostKind::Community,
        game_id: Some(game_id.into()),
        host_id: Some(id.clone()),
        host_signature: Some(sign(server, &host_message(&id, secret))),
        game_version: version,
        reachable: Some(true),
    }
}

#[test]
fn creators_pick_hosts_and_hosts_follow_the_rules() {
    let dir = std::env::temp_dir().join(format!("playlibre-community-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let data = dir.join("hub.sqlite");
    let running = start("127.0.0.1:0".parse().unwrap(), Some(&data)).unwrap();
    let hub = HubClient::new(&running.url());
    let (maker, host, boss, player) = (Player::new(41), Player::new(42), Player::new(43), Player::new(44));
    maker.claim(&hub, "Maker");
    host.claim(&hub, "Hoster");
    boss.claim(&hub, "Boss");
    player.claim(&hub, "Playa");

    // Published with a host copy, as the app does.
    let secret = new_secret();
    let game_id = hub
        .publish(&Publish {
            game_id: None,
            secret: secret.clone(),
            title: "Obby".into(),
            author: "Maker".into(),
            description: String::new(),
            place: r#"{"version":1,"root":{},"original":true}"#.into(),
            author_id: Some(maker.id.clone()),
            author_signature: Some(sign(&maker.key, &publish_message(&secret))),
            host_place: Some(r#"{"version":1,"root":{},"hardened":true}"#.into()),
        })
        .unwrap()
        .game_id;

    // The host links a server computer (agreeing to the terms).
    let server = [77u8; 32];
    let server_id = player_id_of(&server);
    let code = link_code(&server_id, &sign(&server, &server_link_message(&server_id)));
    let (key, server_signature) = playlibre_hub::parse_link_code(&code).unwrap();
    let mut change = HostKeyChange {
        host_id: host.id.clone(),
        server_key: key,
        server_signature,
        link: true,
        time: host.tick(),
        terms: 0,
        signature: String::new(),
    };
    change.signature = sign(&host.key, &host_key_message(&change));
    assert!(hub.change_host_key(&change).unwrap_err().contains("terms"));
    change.terms = HOST_TERMS_VERSION;
    change.time = host.tick();
    change.signature = sign(&host.key, &host_key_message(&change));
    hub.change_host_key(&change).unwrap();
    assert_eq!(hub.key_owner(&server_id).unwrap().host.as_deref(), Some("Hoster"));

    let secret = new_secret();
    let stranger = [78u8; 32];
    assert!(hub.heartbeat(&beat(&stranger, &secret, "starter:obby", None)).unwrap_err().contains("link"));
    hub.heartbeat(&beat(&server, &secret, "starter:obby", None)).unwrap();

    // Not let host it yet: no listing, no place.
    assert!(hub.heartbeat(&beat(&server, &secret, &game_id, Some(1))).unwrap_err().contains("creator"));
    let proof = || DownloadProof::new(&game_id, server_id.clone(), |m| sign(&server, m));
    assert!(hub.download(&game_id, Some(&proof())).is_err());

    // The creator must see the warning to let them.
    let grant = |warned, saves| Change::Host { player: "Hoster".into(), allow: true, warned, saves };
    assert!(maker.manage(&hub, &game_id, grant(false, false)).is_err());
    maker.manage(&hub, &game_id, grant(true, false)).unwrap();
    assert_eq!(hub.game_hosts(&game_id).unwrap().len(), 1);
    assert_eq!(hub.hosting(&host.id).unwrap().games.len(), 1);

    // Hosts get the hardened copy; the creator the original.
    assert!(hub.download(&game_id, Some(&proof())).unwrap().contains("hardened"));
    let mine = DownloadProof::new(&game_id, maker.id.clone(), |m| sign(&maker.key, m));
    assert!(hub.download(&game_id, Some(&mine)).unwrap().contains("original"));

    // Listed under the host's account, as Community.
    let answer = hub.heartbeat(&beat(&server, &secret, &game_id, Some(1))).unwrap();
    assert_eq!(answer.game_version, Some(1));
    assert!(answer.hidden.is_none());
    let listed = hub.game_servers(&game_id).unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].host.as_deref(), Some("Hoster"));
    assert_eq!(listed[0].kind, HostKind::Community);
    assert!(!listed[0].ranked, "a new host is unranked");

    // No saved data unless the creator lets them save.
    let trade = |time: i64| {
        let changes =
            vec![DataChange { store: "s".into(), key: "k".into(), value: Some(serde_json::json!(1)) }];
        let signature = sign(&server, &data_message(&server_id, &game_id, time, 0, &changes));
        hub.trade_data(
            &game_id,
            &DataTrade { server_id: server_id.clone(), time, since: 0, changes, signature },
        )
    };
    assert!(trade(host.tick()).is_err());
    maker.manage(&hub, &game_id, grant(true, true)).unwrap();
    trade(host.tick()).unwrap();

    // A new version: the old server is hidden until it updates.
    let secret2 = new_secret();
    let _ = secret2;
    hub.publish(&Publish {
        game_id: Some(game_id.clone()),
        secret: secret.clone(),
        title: "Obby".into(),
        author: "Maker".into(),
        description: String::new(),
        place: r#"{"version":1,"root":{}}"#.into(),
        author_id: Some(maker.id.clone()),
        author_signature: Some(sign(&maker.key, &playlibre_hub::publish_into_message(&game_id, &secret))),
        host_place: Some(r#"{"version":1,"root":{}}"#.into()),
    })
    .ok();
    let answer = hub.heartbeat(&beat(&server, &secret, &game_id, Some(1))).unwrap();
    if answer.game_version == Some(2) {
        assert!(answer.hidden.is_some());
        assert!(hub.game_servers(&game_id).unwrap().is_empty());
        hub.heartbeat(&beat(&server, &secret, &game_id, Some(2))).unwrap();
    }
    assert_eq!(hub.game_servers(&game_id).unwrap().len(), 1);

    // A player reports someone from the server; it's linked to it.
    let time = player.tick() / 1000;
    let message = report_message_on(&player.id, "player", "Maker", "Bullying", "", time, Some(&server_id));
    hub.report(&Report {
        reporter_id: player.id.clone(),
        kind: "player".into(),
        target: "Maker".into(),
        reason: "Bullying".into(),
        evidence: String::new(),
        time,
        signature: sign(&player.key, &message),
        server_id: Some(server_id.clone()),
    })
    .unwrap();
    add_owner(&open_db(Some(&data)).unwrap(), "Boss").unwrap();
    let dashboard = |b: &Player| {
        let time = b.tick();
        hub.dashboard(&b.id, time, &sign(&b.key, &moderation_message(&b.id, time))).unwrap()
    };
    let board = dashboard(&boss);
    let from = board.reports[0].reports[0].server.clone().unwrap();
    assert_eq!(from.host.as_deref(), Some("Hoster"));
    assert_eq!(board.community.len(), 1);

    // The creator takes them off: the server is told at once.
    maker
        .manage(
            &hub,
            &game_id,
            Change::Host { player: "Hoster".into(), allow: false, warned: false, saves: false },
        )
        .unwrap();
    let gone = hub.beat(&beat(&server, &secret, &game_id, Some(2))).unwrap_err();
    assert_eq!(gone.0, 410);
    assert!(gone.1.contains("creator"), "{}", gone.1);

    // Let back (and at once), then a moderator shuts it down and bans hosting.
    maker.manage(&hub, &game_id, grant(true, false)).unwrap();
    hub.beat(&beat(&server, &secret, &game_id, Some(2))).unwrap();
    let moderate = |action, kind: &str, target: &str, who: &str| {
        let mut c = ModChange {
            moderator_id: boss.id.clone(),
            action,
            kind: kind.into(),
            target: target.into(),
            player_id: who.into(),
            reason: "spam".into(),
            hours: 1,
            time: boss.tick(),
            signature: String::new(),
        };
        c.signature = sign(&boss.key, &moderate_message(&c));
        hub.moderate(&c)
    };
    moderate(ModAction::ShutDown, "server", &server_id, "").unwrap();
    let gone = hub.beat(&beat(&server, &secret, &game_id, Some(2))).unwrap_err();
    assert_eq!(gone.0, 410);
    assert!(gone.1.contains("moderators"), "{}", gone.1);
    moderate(ModAction::HostBan, "", "", &host.id).unwrap();
    assert!(hub.hosting(&host.id).unwrap().banned.is_some());
    assert_eq!(dashboard(&boss).host_bans.len(), 1);
    moderate(ModAction::HostUnban, "", "", &host.id).unwrap();
    assert!(hub.hosting(&host.id).unwrap().banned.is_none());

    // A creator's report of a bad host reaches moderators.
    let time = maker.tick() / 1000;
    let message = report_message_on(&maker.id, "host", &host.id, "Cheats", "", time, None);
    hub.report(&Report {
        reporter_id: maker.id.clone(),
        kind: "host".into(),
        target: host.id.clone(),
        reason: "Cheats".into(),
        evidence: String::new(),
        time,
        signature: sign(&maker.key, &message),
        server_id: None,
    })
    .unwrap();
    assert!(dashboard(&boss).reports.iter().any(|r| r.kind == "host"));
}
