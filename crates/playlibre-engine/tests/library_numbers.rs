//! Asset numbers with no file beside the game are looked up in the
//! creators' library on the Hub, then fetched like any Hub file.

use std::sync::Mutex;

use playlibre_engine::pictures;
use playlibre_script::AnimationFile;

static ASKED: Mutex<Vec<String>> = Mutex::new(Vec::new());
static FETCHED: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn look_up(number: String) {
    ASKED.lock().unwrap().push(number);
}

fn fetch(hash: String) {
    FETCHED.lock().unwrap().push(hash);
}

#[test]
fn numbers_resolve_through_the_library() {
    let dir = std::env::temp_dir().join(format!("playlibre-library-numbers-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("assets")).unwrap();
    std::fs::write(dir.join("assets/5.png"), b"\x89PNG beside the game").unwrap();
    pictures::set_folders(vec![dir.clone()]);
    pictures::set_hub_assets(dir.join("cache"), fetch);
    pictures::set_library(look_up);

    // A file beside the game wins, and the Hub isn't asked.
    assert_eq!(pictures::bytes_for("rbxassetid://5").unwrap(), b"\x89PNG beside the game");
    assert!(ASKED.lock().unwrap().is_empty());

    // Another number is asked about once, and waits.
    assert!(pictures::bytes_for("rbxassetid://77").is_none());
    assert!(pictures::bytes_for_kind("rbxassetid://77", &["ogg"]).is_none());
    assert_eq!(*ASKED.lock().unwrap(), vec!["77".to_owned()]);

    // The Hub says which file it is: that file is fetched, then used.
    let hash = "ab".repeat(32);
    let arrivals = pictures::arrivals();
    pictures::library_found("77", Some(format!("asset://{hash}.png")));
    assert!(pictures::arrivals() > arrivals, "caches are told to look again");
    assert_eq!(pictures::library_address("77").as_deref(), Some(format!("asset://{hash}.png").as_str()));
    assert!(pictures::bytes_for("rbxassetid://77").is_none());
    assert_eq!(*FETCHED.lock().unwrap(), vec![hash.clone()]);
    pictures::keep_hub_asset(&hash, b"\x89PNG from the library");
    assert_eq!(pictures::bytes_for("rbxassetid://77").unwrap(), b"\x89PNG from the library");
    assert_eq!(pictures::bytes_for_kind("rbxassetid://77", &["ogg"]).unwrap(), b"\x89PNG from the library");

    // Animations wait for the Hub's answer, then play or count as missing.
    assert_eq!(pictures::animation_file("rbxassetid://78"), AnimationFile::Waiting);
    pictures::library_found("78", None);
    assert_eq!(pictures::animation_file("rbxassetid://78"), AnimationFile::Missing);
    pictures::library_found("79", Some(format!("asset://{hash}.anim")));
    assert_eq!(
        pictures::animation_file("rbxassetid://79"),
        AnimationFile::Ready(b"\x89PNG from the library".to_vec())
    );

    // An answer that isn't a Hub file is ignored.
    pictures::library_found("80", Some("file:///etc/passwd".into()));
    assert!(pictures::bytes_for("rbxassetid://80").is_none());
    assert_eq!(pictures::library_file("80"), pictures::LibraryFile::Missing);

    // A failed lookup is asked again.
    assert_eq!(pictures::library_file("81"), pictures::LibraryFile::Waiting);
    pictures::library_retry("81");
    assert_eq!(pictures::library_file("81"), pictures::LibraryFile::Waiting);
    assert_eq!(ASKED.lock().unwrap().iter().filter(|n| *n == "81").count(), 2);

    let _ = std::fs::remove_dir_all(&dir);
}
