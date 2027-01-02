use playlibre_hub::{
    HubClient, ModAction, ModChange, Publish, add_owner, moderate_message, moderation_message, new_secret,
    open_db, sign, start,
};

mod common;

use common::Player;

fn publish(hub: &HubClient, title: &str) -> String {
    hub.publish(&Publish {
        game_id: None,
        secret: new_secret(),
        title: title.into(),
        author: "Alice".into(),
        description: String::new(),
        place: r#"{"version":1,"root":{}}"#.into(),
        author_id: None,
        author_signature: None,
        host_place: None,
    })
    .unwrap()
    .game_id
}

impl Player {
    fn act(&self, hub: &HubClient, action: ModAction, kind: &str, target: &str) -> Result<(), String> {
        let mut c = ModChange {
            moderator_id: self.id.clone(),
            action,
            kind: kind.into(),
            target: target.into(),
            player_id: String::new(),
            reason: String::new(),
            hours: 0,
            time: self.tick(),
            signature: String::new(),
        };
        c.signature = sign(&self.key, &moderate_message(&c));
        hub.moderate(&c)
    }

    fn board(&self, hub: &HubClient) -> playlibre_hub::Dashboard {
        let time = self.tick();
        hub.dashboard(&self.id, time, &sign(&self.key, &moderation_message(&self.id, time))).unwrap()
    }
}

#[test]
fn new_games_wait_for_review() {
    let dir = std::env::temp_dir().join(format!("playlibre-review-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let data = dir.join("hub.sqlite");
    let running = start("127.0.0.1:0".parse().unwrap(), Some(&data)).unwrap();
    let hub = HubClient::new(&running.url());
    let boss = Player::claimed(&hub, 31, "Boss");
    add_owner(&open_db(Some(&data)).unwrap(), "Boss").unwrap();

    let kart = publish(&hub, "Kart");
    let board = boss.board(&hub);
    assert!(!board.review_first);
    assert_eq!(board.review.len(), 1);
    assert!(!board.review[0].held);
    let listed = |id: &str| hub.games("").unwrap().iter().any(|g| g.game_id == id);
    assert!(listed(&kart));

    boss.act(&hub, ModAction::Approve, "game", &kart).unwrap();
    assert!(boss.board(&hub).review.is_empty());
    assert!(boss.act(&hub, ModAction::Approve, "game", &kart).is_err());

    boss.act(&hub, ModAction::ReviewFirst, "", "").unwrap();
    let chess = publish(&hub, "Chess");
    let junk = publish(&hub, "Junk");
    assert!(!listed(&chess) && !listed(&junk));
    let board = boss.board(&hub);
    assert!(board.review_first);
    assert_eq!(board.review.len(), 2);
    assert!(board.review.iter().all(|w| w.held));

    boss.act(&hub, ModAction::Approve, "game", &chess).unwrap();
    assert!(listed(&chess));
    boss.act(&hub, ModAction::Remove, "game", &junk).unwrap();
    assert!(hub.game(&junk).is_err());
    assert!(boss.board(&hub).review.is_empty());

    boss.act(&hub, ModAction::ReviewAfter, "", "").unwrap();
    assert!(!boss.board(&hub).review_first);
    drop(running);
    let _ = std::fs::remove_dir_all(&dir);
}
