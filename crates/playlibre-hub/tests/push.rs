//! Push notifications to phones.

use std::time::{Duration, Instant};

use playlibre_hub::{
    FriendAction, FriendChange, HubClient, HubOptions, NewMessage, Push, PushDevice, PushPlatform, PushSent,
    friend_message, message_message, push_message, sign, start, start_with,
};

mod common;

use common::Player;

const IOS: &str = "a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f90";

fn device(hub: &HubClient, p: &Player, platform: PushPlatform, token: &str, on: bool) -> Result<(), String> {
    let mut d = PushDevice {
        player_id: p.id.clone(),
        platform,
        token: token.into(),
        on,
        time: p.tick(),
        signature: String::new(),
    };
    d.signature = sign(&p.key, &push_message(&d));
    hub.push_device(&d)
}

fn friend(hub: &HubClient, from: &Player, to: &Player) {
    let time = from.tick();
    hub.change_friend(&FriendChange {
        player_id: from.id.clone(),
        other_id: to.id.clone(),
        action: FriendAction::Add,
        time,
        signature: sign(&from.key, &friend_message(&from.id, &to.id, FriendAction::Add, time)),
    })
    .unwrap();
}

fn wait(sent: &std::sync::Mutex<Vec<PushSent>>, count: usize) -> Vec<PushSent> {
    let start = Instant::now();
    while sent.lock().unwrap().len() < count && start.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(50));
    }
    std::thread::sleep(Duration::from_millis(700));
    std::mem::take(&mut *sent.lock().unwrap())
}

#[test]
fn phones_hear_about_friend_requests_and_messages() {
    let (push, sent) = Push::outbox();
    let options = HubOptions { no_limits: true, push, ..HubOptions::default() };
    let running = start_with("127.0.0.1:0".parse().unwrap(), None, options).unwrap();
    let hub = HubClient::new(&running.url());
    let maker = Player::claimed(&hub, 61, "maker");
    let fan = Player::claimed(&hub, 62, "fan");
    let other = Player::claimed(&hub, 63, "other");

    assert!(device(&hub, &fan, PushPlatform::Ios, "not hex", true).is_err());
    let mut forged = PushDevice {
        player_id: fan.id.clone(),
        platform: PushPlatform::Android,
        token: "tok".into(),
        on: true,
        time: fan.tick(),
        signature: String::new(),
    };
    forged.signature = sign(&maker.key, &push_message(&forged));
    assert!(hub.push_device(&forged).is_err());

    device(&hub, &fan, PushPlatform::Android, "fcm:token_1", true).unwrap();
    device(&hub, &fan, PushPlatform::Ios, IOS, true).unwrap();
    friend(&hub, &maker, &fan);
    let got = wait(&sent, 2);
    assert_eq!(got.len(), 2, "{got:?}");
    assert!(got.iter().all(|s| s.text == "maker wants to be friends" && s.link == "/friends"));
    assert!(got.iter().any(|s| s.platform == PushPlatform::Ios && s.token == IOS));

    friend(&hub, &fan, &maker);
    let time = maker.tick();
    hub.send_message(&NewMessage {
        from_id: maker.id.clone(),
        to_id: fan.id.clone(),
        text: "hi".into(),
        time,
        signature: sign(&maker.key, &message_message(&maker.id, &fan.id, "hi", time)),
    })
    .unwrap();
    let got = wait(&sent, 2);
    assert_eq!(got.len(), 2, "{got:?}");
    assert!(got.iter().all(|s| s.text == "New message from maker"));

    // A phone signed in to another account gets only that one's.
    device(&hub, &other, PushPlatform::Android, "fcm:token_1", true).unwrap();
    device(&hub, &fan, PushPlatform::Ios, IOS, false).unwrap();
    friend(&hub, &maker, &other);
    let got = wait(&sent, 1);
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!(got[0].text, "maker wants to be friends");
    assert_eq!(got[0].token, "fcm:token_1");
}

#[test]
fn a_hub_without_push_takes_no_phones() {
    let running = start("127.0.0.1:0".parse().unwrap(), None).unwrap();
    let hub = HubClient::new(&running.url());
    let fan = Player::claimed(&hub, 64, "fan");
    assert!(device(&hub, &fan, PushPlatform::Android, "fcm:token", true).is_err());
    device(&hub, &fan, PushPlatform::Android, "fcm:token", false).unwrap();
}
