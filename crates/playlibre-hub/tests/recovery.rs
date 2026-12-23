use std::sync::{Arc, Mutex};

use playlibre_hub::{
    AccountUpdate, EmailCode, HubClient, HubOptions, Mail, NEEDS_CODE, SIGNED_OUT, TwoStepSet,
    account_message, email_code_message, new_two_step_secret, player_id_of, seal_password_with,
    security_message, sign, start_with, two_step_code, two_step_message,
};

fn time() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64
}

fn ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64
}

type Outbox = Arc<Mutex<Vec<(String, String)>>>;

fn hub() -> (playlibre_hub::RunningHub, HubClient, Outbox) {
    let outbox: Outbox = Arc::default();
    let options = HubOptions { mail: Mail::Outbox(outbox.clone()), ..Default::default() };
    let running = start_with("127.0.0.1:0".parse().unwrap(), None, options).unwrap();
    let client = HubClient::new(&running.url());
    (running, client, outbox)
}

fn account(hub: &HubClient, outbox: &Outbox, key: &[u8; 32], name: &str, password: &str) {
    let id = player_id_of(key);
    let look = serde_json::json!({});
    let t = time();
    hub.update_account(&AccountUpdate {
        work: Some(playlibre_hub::account_work(&id, name)),
        email: Some(format!("{name}@example.com")),
        under_13: false,
        terms: playlibre_hub::TERMS_VERSION,
        player_id: id.clone(),
        name: name.into(),
        about: String::new(),
        signature: sign(key, &account_message(&id, name, "", &look, t)),
        look,
        time: t,
    })
    .unwrap();
    let (_, code) = outbox.lock().unwrap().pop().unwrap();
    let t = ms();
    hub.verify_email(&EmailCode {
        player_id: id.clone(),
        signature: sign(key, &email_code_message(&id, &code, t)),
        code,
        time: t,
    })
    .unwrap();
    hub.set_password(&seal_password_with(key, password, time(), 19 * 1024, 2).unwrap()).unwrap();
}

fn security(
    hub: &HubClient,
    key: &[u8; 32],
    session: Option<&str>,
) -> Result<playlibre_hub::Security, String> {
    let id = player_id_of(key);
    let t = ms();
    hub.security_on(&id, t, &sign(key, &security_message(&id, t)), session)
}

fn two_step_on(hub: &HubClient, key: &[u8; 32]) -> (String, Vec<String>) {
    let secret = new_two_step_secret();
    let mut set = TwoStepSet {
        player_id: player_id_of(key),
        secret: Some(secret.clone()),
        code: two_step_code(&secret, time() - 30).unwrap(),
        time: time(),
        signature: String::new(),
    };
    set.signature = sign(key, &two_step_message(&set));
    let codes = hub.set_two_step(&set).unwrap();
    (secret, codes)
}

#[test]
fn recovery_codes_stand_in_for_the_app_once_each() {
    let (_running, hub, outbox) = hub();
    let alice = [21u8; 32];
    account(&hub, &outbox, &alice, "alice", "correct horse battery");
    let (_, codes) = two_step_on(&hub, &alice);
    assert_eq!(codes.len(), playlibre_hub::RECOVERY_CODES);
    assert_eq!(security(&hub, &alice, None).unwrap().recovery_codes_left, 10);

    assert_eq!(hub.sign_in("alice", "correct horse battery", None).unwrap_err(), NEEDS_CODE);
    assert!(
        hub.sign_in("alice", "correct horse battery", Some("aaaaa-bbbbb")).unwrap_err().contains("recovery")
    );
    let shouted = codes[0].to_uppercase();
    assert_eq!(hub.sign_in("alice", "correct horse battery", Some(&shouted)).unwrap(), alice);
    assert!(hub.sign_in("alice", "correct horse battery", Some(&codes[0])).is_err());
    assert_eq!(security(&hub, &alice, None).unwrap().recovery_codes_left, 9);

    let fresh = hub.recovery_codes(&alice).unwrap();
    assert_eq!(security(&hub, &alice, None).unwrap().recovery_codes_left, 10);
    assert!(hub.sign_in("alice", "correct horse battery", Some(&codes[1])).is_err());
    assert_eq!(hub.sign_in("alice", "correct horse battery", Some(&fresh[0])).unwrap(), alice);
    assert!(hub.recovery_codes(&[22u8; 32]).is_err());
}

#[test]
fn sessions_are_listed_and_signing_out_everywhere_drops_every_other_key() {
    let (_running, hub, outbox) = hub();
    let bob = [31u8; 32];
    account(&hub, &outbox, &bob, "bob", "blue kettle on mars");
    let home = hub.start_session(&bob, "Windows").unwrap();
    let (key, _) = hub.sign_in_on("bob", "blue kettle on mars", None, Some("Android")).unwrap();
    assert_eq!(key, bob);

    let seen = security(&hub, &bob, Some(&home)).unwrap();
    assert_eq!(seen.sessions.len(), 2);
    assert!(seen.sessions.iter().any(|s| s.device == "Windows" && s.this));
    assert!(seen.sessions.iter().any(|s| s.device == "Android" && !s.this));

    assert!(hub.sign_out_everywhere(&bob, "bob", "wrong kettle on mars", None, Some("Windows")).is_err());
    let (new, session) =
        hub.sign_out_everywhere(&bob, "bob", "blue kettle on mars", None, Some("Windows")).unwrap();
    assert_ne!(new, bob);
    assert_eq!(hub.profile("bob").unwrap().unwrap().player_id, player_id_of(&new));
    assert_eq!(security(&hub, &bob, None).unwrap_err(), SIGNED_OUT);
    assert_eq!(hub.profile(&player_id_of(&bob)).unwrap_err(), SIGNED_OUT);
    assert!(hub.start_session(&bob, "Android").is_err());
    let now = security(&hub, &new, Some(&session)).unwrap();
    assert_eq!(now.sessions.len(), 1);
    assert!(now.sessions[0].this && now.email_verified && now.has_password);
    assert_eq!(hub.sign_in("bob", "blue kettle on mars", None).unwrap(), new);
}

#[test]
fn a_forgotten_password_is_reset_by_email() {
    let (_running, hub, outbox) = hub();
    let cara = [41u8; 32];
    account(&hub, &outbox, &cara, "cara", "dragonfly sunset 42");
    let (secret, codes) = two_step_on(&hub, &cara);
    let friend = [42u8; 32];
    account(&hub, &outbox, &friend, "dave", "tq8#Lm2vZr!p");

    assert!(hub.finish_reset("cara", "123456", None, "a brand new phrase", None).is_err());
    hub.ask_reset("CARA").unwrap();
    let (to, code) = outbox.lock().unwrap().pop().unwrap();
    assert_eq!(to, "cara@example.com");
    assert!(hub.ask_reset("cara").unwrap_err().contains("just sent"));
    assert!(hub.ask_reset("nobody").is_err());

    let wrong = if code == "000000" { "111111" } else { "000000" };
    assert!(
        hub.finish_reset("cara", wrong, None, "a brand new phrase", None)
            .unwrap_err()
            .contains("not the code")
    );
    assert_eq!(hub.finish_reset("cara", &code, None, "a brand new phrase", None).unwrap_err(), NEEDS_CODE);
    let (key, _) =
        hub.finish_reset("cara", &code, Some(&codes[3]), "a brand new phrase", Some("Firefox")).unwrap();

    assert!(hub.sign_in("cara", "dragonfly sunset 42", Some(&codes[4])).is_err());
    let app = two_step_code(&secret, time()).unwrap();
    assert_eq!(hub.sign_in("cara", "a brand new phrase", Some(&app)).unwrap(), key);
    assert_eq!(security(&hub, &cara, None).unwrap_err(), SIGNED_OUT);
    let s = security(&hub, &key, None).unwrap();
    assert!(s.two_step && s.email_verified);
    assert_eq!(s.recovery_codes_left, 9);
    assert!(hub.finish_reset("cara", &code, Some(&codes[5]), "another new phrase", None).is_err());
}

#[test]
fn a_sign_in_from_a_new_address_is_mailed() {
    let (_running, hub, outbox) = hub();
    account(&hub, &outbox, &[61u8; 32], "newplace", "correct horse battery");
    outbox.lock().unwrap().clear();
    hub.sign_in("newplace", "correct horse battery", None).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert_eq!(
        outbox.lock().unwrap().as_slice(),
        [("newplace@example.com".to_owned(), "sign-in".to_owned())]
    );
    hub.sign_in("newplace", "correct horse battery", None).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert_eq!(outbox.lock().unwrap().len(), 1);
}

#[test]
fn security_changes_are_mailed() {
    let (_running, hub, outbox) = hub();
    let key = [62u8; 32];
    account(&hub, &outbox, &key, "careful", "correct horse battery");
    outbox.lock().unwrap().clear();
    hub.set_password(&seal_password_with(&key, "another long password", time() + 1, 19 * 1024, 2).unwrap())
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert_eq!(
        outbox.lock().unwrap().as_slice(),
        [("careful@example.com".to_owned(), "password".to_owned())]
    );
    hub.close_account(&key).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert_eq!(outbox.lock().unwrap().last().unwrap().1, "closed");
}

#[test]
fn everything_moves_to_the_new_key() {
    let path = std::env::temp_dir().join(format!("playlibre-moves-{}.sqlite", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let outbox: Outbox = Arc::default();
    let options = HubOptions { mail: Mail::Outbox(outbox.clone()), ..Default::default() };
    let running = start_with("127.0.0.1:0".parse().unwrap(), Some(&path), options).unwrap();
    let hub = HubClient::new(&running.url());
    let eve = [71u8; 32];
    let old = player_id_of(&eve);
    account(&hub, &outbox, &eve, "eve", "correct horse battery");
    let old_number = playlibre_hub::user_id_of(&old).to_string();
    assert_eq!(hub.profile(&old_number).unwrap().unwrap().name, "eve");

    let owned = [
        (
            "serials",
            "owner_id",
            "INSERT INTO serials (item_id, serial, owner_id, time) VALUES ('hat', 1, ?1, 0)",
        ),
        (
            "resale",
            "seller_id",
            "INSERT INTO resale (item_id, serial, seller_id, price, time) VALUES ('hat', 1, ?1, 5, 0)",
        ),
        (
            "private_servers",
            "owner_id",
            "INSERT INTO private_servers (code, game_id, owner_id, name, created) VALUES ('abc', 'g', ?1, 'Mine', 0)",
        ),
        (
            "purchases",
            "seller_id",
            "INSERT INTO purchases (buyer_id, seller_id, item_id, kind, amount, time) VALUES ('fan', ?1, 'pass-1', 'pass', 5, 0)",
        ),
        (
            "purchases",
            "buyer_id",
            "INSERT INTO purchases (buyer_id, seller_id, item_id, kind, amount, time) VALUES (?1, 'shop', 'hat', 'item', 5, 0)",
        ),
        (
            "follows",
            "target",
            "INSERT INTO follows (player_id, kind, target, time) VALUES ('fan', 'creator', ?1, 0)",
        ),
        ("blocks", "blocked_id", "INSERT INTO blocks (player_id, blocked_id, time) VALUES ('fan', ?1, 0)"),
        (
            "host_grants",
            "host_id",
            "INSERT INTO host_grants (game_id, host_id, granted_by, time) VALUES ('g', ?1, 'x', 0)",
        ),
    ];
    let db = playlibre_hub::open_db(Some(&path)).unwrap();
    for (_, _, sql) in owned {
        db.execute(sql, [&old]).unwrap();
    }
    let (new, _) = hub.sign_out_everywhere(&eve, "eve", "correct horse battery", None, None).unwrap();
    let new = player_id_of(&new);
    let holds = |table: &str, column: &str, id: &str| -> i64 {
        let sql = format!("SELECT COUNT(*) FROM {table} WHERE {column} = ?1");
        db.query_row(&sql, [id], |r| r.get(0)).unwrap()
    };
    for (table, column, _) in owned {
        assert_eq!((holds(table, column, &old), holds(table, column, &new)), (0, 1), "{table}.{column}");
    }
    // Games keep what they save by the UserId, so it stays the one they had,
    // and whoever still has the old key doesn't get it.
    let first = playlibre_hub::user_id_of(&old);
    assert_eq!(hub.user_id(&new), Ok(Some(first)));
    assert_eq!(hub.user_id(&old), Ok(None));
    assert_eq!(hub.user_id("nobody"), Ok(Some(playlibre_hub::user_id_of("nobody"))));
    assert_eq!(hub.profile(&new).unwrap().unwrap().user_id(), first);
    // A number an older Hub gave them after moving finds them too.
    for number in [old_number, playlibre_hub::user_id_of(&new).to_string()] {
        assert_eq!(hub.profile(&number).unwrap().unwrap().player_id, new);
    }

    // What an older Hub left behind catches up when the Hub next starts.
    for (table, column, _) in owned {
        db.execute(&format!("UPDATE {table} SET {column} = ?1 WHERE {column} = ?2"), [&old, &new]).unwrap();
    }
    db.execute("UPDATE moved SET whole = 0", []).unwrap();
    drop(running);
    drop(playlibre_hub::open_db(Some(&path)).unwrap());
    for (table, column, _) in owned {
        assert_eq!((holds(table, column, &old), holds(table, column, &new)), (0, 1), "{table}.{column}");
    }
    // Accounts an older Hub gave a new UserId keep the one with things saved
    // in games: the newest, and an older one only when nothing newer has any.
    let user_id = || -> i64 {
        db.query_row("SELECT user_id FROM accounts WHERE name = 'eve'", [], |r| r.get(0)).unwrap()
    };
    let again = || {
        db.execute("UPDATE moved SET numbered = 0", []).unwrap();
        drop(playlibre_hub::open_db(Some(&path)).unwrap());
        user_id()
    };
    let save = |number: i64| {
        let sql =
            "INSERT INTO game_data (game_id, store, key, value, size, seq) VALUES ('g', 's', ?1, '1', 1, 1)";
        db.execute(sql, [format!("Player_{number}")]).unwrap();
    };
    let second = playlibre_hub::user_id_of(&new);
    assert_eq!(again(), second);
    save(first);
    assert_eq!(again(), first);
    save(second);
    assert_eq!(again(), second);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn a_reset_code_allows_few_guesses_at_the_second_step() {
    let (_running, hub, outbox) = hub();
    let gus = [72u8; 32];
    account(&hub, &outbox, &gus, "gus", "correct horse battery");
    let (_, codes) = two_step_on(&hub, &gus);
    hub.ask_reset("gus").unwrap();
    let (_, code) = outbox.lock().unwrap().pop().unwrap();
    let reset = |second: Option<&str>| hub.finish_reset("gus", &code, second, "a brand new phrase", None);
    // Being asked for the second code uses up nothing.
    for _ in 0..8 {
        assert_eq!(reset(None).unwrap_err(), NEEDS_CODE);
    }
    let guesses =
        (0..12).take_while(|_| !reset(Some("aaaaa-bbbbb")).unwrap_err().contains("run out")).count();
    assert!((1..12).contains(&guesses), "{guesses}");
    assert!(reset(Some(&codes[0])).is_err());
}
