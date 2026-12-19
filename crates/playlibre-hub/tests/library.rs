use playlibre_hub::{
    AccountUpdate, HubClient, LibraryChange, LibraryItem, LibraryKind, LibraryUpload, ModAction, ModChange,
    Report, account_message, add_owner, asset_hash, library_change_message, library_upload_message,
    moderate_message, moderation_message, open_db, player_id_of, report_message, sign, start,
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

    fn upload(
        &self,
        hub: &HubClient,
        kind: LibraryKind,
        name: &str,
        listed: bool,
        file: &[u8],
    ) -> Result<LibraryItem, String> {
        let time = self.tick();
        hub.library_upload(&LibraryUpload {
            player_id: self.id.clone(),
            time,
            kind,
            name: name.into(),
            about: "made for testing".into(),
            listed,
            file: data_encoding::BASE64.encode(file),
            signature: sign(
                &self.key,
                &library_upload_message(&self.id, time, kind, name, "made for testing", listed, file),
            ),
        })
    }

    fn change(
        &self,
        hub: &HubClient,
        number: u64,
        name: &str,
        listed: bool,
        remove: bool,
    ) -> Result<Option<LibraryItem>, String> {
        let mut c = LibraryChange {
            player_id: self.id.clone(),
            time: self.tick(),
            name: name.into(),
            about: String::new(),
            listed,
            remove,
            signature: String::new(),
        };
        c.signature = sign(&self.key, &library_change_message(number, &c));
        hub.change_library(number, &c)
    }

    fn mine(&self, hub: &HubClient) -> Vec<LibraryItem> {
        let time = self.tick();
        hub.my_library(&self.id, time, &sign(&self.key, &playlibre_hub::creator_message(&self.id, time)))
            .unwrap()
    }

    fn report(&self, hub: &HubClient, number: u64) {
        let time = self.tick();
        let target = number.to_string();
        hub.report(&Report {
            reporter_id: self.id.clone(),
            kind: "asset".into(),
            target: target.clone(),
            reason: "not ok".into(),
            evidence: String::new(),
            server_id: None,
            time,
            signature: sign(&self.key, &report_message(&self.id, "asset", &target, "not ok", "", time)),
        })
        .unwrap();
    }

    fn take_down(&self, hub: &HubClient, number: u64) -> Result<(), String> {
        let mut c = ModChange {
            moderator_id: self.id.clone(),
            action: ModAction::Remove,
            kind: "asset".into(),
            target: number.to_string(),
            player_id: String::new(),
            reason: "not allowed".into(),
            hours: 0,
            time: self.tick(),
            signature: String::new(),
        };
        c.signature = sign(&self.key, &moderate_message(&c));
        hub.moderate(&c)
    }
}

fn png(r: u8) -> Vec<u8> {
    let mut out = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(8, 4, image::Rgba([r, 0, 0, 255])))
        .write_to(&mut out, image::ImageFormat::Png)
        .unwrap();
    out.into_inner()
}

const OBJ: &[u8] = b"v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n";
const ANIM: &[u8] = br#"{"format":"playlibre-place","version":1,"children":[{"class":"KeyframeSequence","name":"Wave","children":[]}]}"#;

#[test]
fn creators_put_files_up_and_games_find_them_by_number() {
    let dir = std::env::temp_dir().join(format!("playlibre-library-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let data = dir.join("hub.sqlite");
    let running = start("127.0.0.1:0".parse().unwrap(), Some(&data)).unwrap();
    let hub = HubClient::new(&running.url());
    let (maker, other) = (Player::new(41), Player::new(42));
    maker.claim(&hub, "Maker");
    other.claim(&hub, "Other");

    let sign = maker.upload(&hub, LibraryKind::Image, "Shop sign", true, &png(200)).unwrap();
    assert_eq!(sign.kind, LibraryKind::Image);
    assert_eq!(sign.ending, "png");
    assert_eq!(sign.creator.as_deref(), Some("Maker"));
    assert_eq!(sign.content_id(), format!("rbxassetid://{}", sign.number));
    // The kept picture is the one drawn again, fetched like any Hub file.
    let bytes = hub.asset(&sign.hash).unwrap();
    assert_eq!(asset_hash(&bytes), sign.hash);
    assert!(image::load_from_memory(&bytes).is_ok());

    let ding = maker.upload(&hub, LibraryKind::Sound, "Ding", false, b"OggS\0\x02 a sound").unwrap();
    let rock = maker.upload(&hub, LibraryKind::Mesh, "Rock", true, OBJ).unwrap();
    let wave = maker.upload(&hub, LibraryKind::Animation, "Wave", true, ANIM).unwrap();
    assert_eq!((ding.ending.as_str(), rock.ending.as_str(), wave.ending.as_str()), ("ogg", "obj", "anim"));
    assert!(sign.number < ding.number && ding.number < rock.number);

    // A file that isn't what it says is turned away.
    assert!(maker.upload(&hub, LibraryKind::Sound, "Fake", true, &png(1)).unwrap_err().contains("OGG"));
    // So is a forged signature.
    let mut forged = LibraryUpload {
        player_id: maker.id.clone(),
        time: other.tick(),
        kind: LibraryKind::Image,
        name: "Not mine".into(),
        about: String::new(),
        listed: true,
        file: data_encoding::BASE64.encode(&png(9)),
        signature: String::new(),
    };
    forged.signature = playlibre_hub::sign(
        &other.key,
        &library_upload_message(&maker.id, forged.time, forged.kind, "Not mine", "", true, &png(9)),
    );
    assert!(hub.library_upload(&forged).is_err());

    // Every file resolves by number, listed or not.
    assert_eq!(hub.library_item(ding.number).unwrap().unwrap().address(), ding.address());
    assert!(hub.library_item(999_999).unwrap().is_none());
    // Only listed ones are shown when looking through.
    let listed = hub.library("", None, "", None).unwrap();
    assert!(listed.iter().any(|i| i.number == sign.number));
    assert!(!listed.iter().any(|i| i.number == ding.number));
    let meshes = hub.library("", Some(LibraryKind::Mesh), "", None).unwrap();
    assert_eq!(meshes.iter().map(|i| i.number).collect::<Vec<_>>(), vec![rock.number]);
    assert_eq!(hub.library("shop", None, "Maker", None).unwrap().len(), 1);
    assert_eq!(maker.mine(&hub).len(), 4);
    assert!(other.mine(&hub).is_empty());

    // Only the creator renames, lists or takes out.
    assert!(other.change(&hub, sign.number, "Mine now", true, false).is_err());
    let renamed = maker.change(&hub, ding.number, "Bell", true, false).unwrap().unwrap();
    assert_eq!((renamed.name.as_str(), renamed.listed), ("Bell", true));
    assert!(maker.change(&hub, rock.number, "Rock", true, true).unwrap().is_none());
    assert!(hub.library_item(rock.number).unwrap().is_none());
    assert_eq!(maker.mine(&hub).len(), 3);

    // Reported enough, a file stops resolving until a moderator looks.
    for seed in [51, 52, 53] {
        let p = Player::new(seed);
        p.report(&hub, sign.number);
    }
    assert!(hub.library_item(sign.number).unwrap().is_none());

    // A moderator sees new uploads, and taking one down blocks its file.
    let boss = Player::new(60);
    boss.claim(&hub, "Boss");
    add_owner(&open_db(Some(&data)).unwrap(), "Boss").unwrap();
    let time = boss.tick();
    let board = hub
        .dashboard(&boss.id, time, &playlibre_hub::sign(&boss.key, &moderation_message(&boss.id, time)))
        .unwrap();
    assert!(board.uploads.iter().any(|i| i.number == wave.number));
    let queued = board.reports.iter().find(|q| q.kind == "asset").unwrap();
    assert!(queued.text.as_deref().unwrap().contains("Shop sign"));
    assert_eq!(queued.author.as_deref(), Some("Maker"));
    boss.take_down(&hub, sign.number).unwrap();
    assert!(hub.asset(&sign.hash).is_err());
    let again = other.upload(&hub, LibraryKind::Image, "Same file", true, &png(200)).unwrap_err();
    assert!(again.contains("moderator"), "{again}");
    assert!(hub.put_asset(&hub.asset(&wave.hash).unwrap()).is_ok());
    assert!(hub.missing_assets(std::slice::from_ref(&sign.hash)).unwrap().is_empty());

    drop(running);
    let _ = std::fs::remove_dir_all(&dir);
}
