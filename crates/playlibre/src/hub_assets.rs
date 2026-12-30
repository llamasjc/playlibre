use std::collections::{BTreeSet, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use playlibre_engine::pictures;
use playlibre_hub::{ASSET_PREFIX, HubClient, OfficialGame, asset_hash};
use playlibre_instance::serde_json::{self, Value as Json};

use crate::server::data_dir;

struct Queue {
    hub: String,
    waiting: VecDeque<String>,
    ahead: VecDeque<String>,
    taken: BTreeSet<String>,
    workers: usize,
    told: Option<Instant>,
}

static QUEUE: Mutex<Queue> = Mutex::new(Queue {
    hub: String::new(),
    waiting: VecDeque::new(),
    ahead: VecDeque::new(),
    taken: BTreeSet::new(),
    workers: 0,
    told: None,
});

const WORKERS: usize = 4;
const TELL_EVERY: Duration = Duration::from_millis(250);

pub fn dir() -> PathBuf {
    data_dir().join("assets")
}

pub fn start(hub: &str) {
    start_at(hub, dir());
    // Animation files saved by the other engine, beside a game.
    playlibre_script::set_animation_reader(Some(playlibre_rbx::animation_model));
}

fn start_at(hub: &str, dir: PathBuf) {
    let mut queue = QUEUE.lock().unwrap();
    queue.hub = hub.to_owned();
    pictures::set_hub_assets(dir, fetch);
    pictures::set_hub_ahead(fetch_ahead);
    pictures::set_library(look_up);
}

/// Library numbers waiting to be looked up on the Hub.
static NUMBERS: Mutex<(VecDeque<String>, bool)> = Mutex::new((VecDeque::new(), false));

fn look_up(number: String) {
    let mut numbers = NUMBERS.lock().unwrap();
    numbers.0.push_back(number);
    if !numbers.1 {
        numbers.1 = true;
        std::thread::spawn(look_up_all);
    }
}

/// Asks the Hub which file each library number is, one at a time.
fn look_up_all() {
    let client = HubClient::new(&QUEUE.lock().unwrap().hub);
    loop {
        let Some(number) = ({
            let mut numbers = NUMBERS.lock().unwrap();
            let next = numbers.0.pop_front();
            numbers.1 = next.is_some();
            next
        }) else {
            return;
        };
        let Ok(n) = number.parse::<u64>() else {
            pictures::library_found(&number, None);
            continue;
        };
        match client.library_item(n) {
            Ok(item) => pictures::library_found(&number, item.map(|i| i.address())),
            Err(_) => {
                // Asked again later rather than counted as missing.
                let number = number.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_secs(5));
                    pictures::library_retry(&number);
                });
            }
        }
    }
}

fn fetch(hash: String) {
    let mut queue = QUEUE.lock().unwrap();
    if queue.taken.insert(hash.clone()) {
        queue.waiting.push_back(hash);
    } else if let Some(at) = queue.ahead.iter().position(|h| *h == hash) {
        queue.ahead.remove(at);
        queue.waiting.push_back(hash);
    }
    more_workers(&mut queue);
}

fn fetch_ahead(hash: String) {
    let mut queue = QUEUE.lock().unwrap();
    if queue.taken.insert(hash.clone()) {
        queue.ahead.push_back(hash);
        more_workers(&mut queue);
    }
}

fn more_workers(queue: &mut Queue) {
    let wanted = (queue.waiting.len() + queue.ahead.len()).min(WORKERS);
    while queue.workers < wanted {
        queue.workers += 1;
        std::thread::spawn(work);
    }
}

fn work() {
    let client = HubClient::new(&QUEUE.lock().unwrap().hub);
    loop {
        let Some(hash) = ({
            let mut queue = QUEUE.lock().unwrap();
            let next = queue.waiting.pop_front().or_else(|| queue.ahead.pop_front());
            if next.is_none() {
                queue.workers -= 1;
            }
            next
        }) else {
            return;
        };
        if let Ok(bytes) = client.asset(&hash) {
            pictures::keep_hub_asset(&hash, &bytes);
        }
        let tell = {
            let mut queue = QUEUE.lock().unwrap();
            queue.taken.remove(&hash);
            let idle = queue.waiting.is_empty() && queue.ahead.is_empty();
            let tell = idle || queue.told.is_none_or(|t| t.elapsed() >= TELL_EVERY);
            if tell {
                queue.told = Some(Instant::now());
            }
            tell
        };
        if tell {
            pictures::hub_asset_arrived();
        }
    }
}

/// Names that stay as they are: animation addresses go through the
/// workspace's list of animation files instead (see [`animations`]), so
/// scripts that name an animation by its number still find it.
fn kept_as_is(key: &str) -> bool {
    key == playlibre_instance::Property::AnimationId.file_name()
        || key == playlibre_instance::ANIMATION_ASSET
        || key == playlibre_instance::ANIMATION_FILES
}

fn each_name(node: &mut Json, f: &mut dyn FnMut(&mut String)) {
    for key in ["properties", "extras"] {
        if let Some(Json::Object(map)) = node.get_mut(key) {
            for (name, value) in map.iter_mut() {
                if let Json::String(s) = value
                    && !kept_as_is(name)
                {
                    f(s);
                }
            }
        }
    }
    if let Some(Json::Array(children)) = node.get_mut("children") {
        for child in children {
            each_name(child, f);
        }
    }
}

/// Every node holding a keyframe sequence brought in for an animation
/// address: the address and the node.
fn each_sequence<'a>(node: &'a Json, out: &mut Vec<(String, &'a Json)>) {
    if let Some(Json::String(address)) =
        node.get("extras").and_then(|e| e.get(playlibre_instance::ANIMATION_ASSET))
    {
        out.push((address.clone(), node));
        return;
    }
    for child in node.get("children").and_then(Json::as_array).into_iter().flatten() {
        each_sequence(child, out);
    }
}

/// A sequence node on its own, as a model file players' computers read.
fn sequence_file(node: &Json) -> Vec<u8> {
    let mut node = node.clone();
    if let Some(Json::Object(extras)) = node.get_mut("extras") {
        extras.remove(playlibre_instance::ANIMATION_ASSET);
        if extras.is_empty() {
            node.as_object_mut().map(|n| n.remove("extras"));
        }
    }
    let doc = serde_json::json!({
        "format": playlibre_instance::place::FORMAT,
        "version": playlibre_instance::place::VERSION,
        "children": [node],
    });
    doc.to_string().into_bytes()
}

/// The game's own animations, each as a file for the Hub: the sequences
/// brought in when it was imported or dropped in, then animation files
/// beside it (`assets/<number>.rbxm`) for numbers only its scripts name.
/// Returns the files by address key.
fn animations(doc: &Json) -> HashMap<String, Vec<u8>> {
    let mut found = Vec::new();
    each_sequence(doc, &mut found);
    let mut files: HashMap<String, Vec<u8>> = found
        .into_iter()
        .map(|(address, node)| (playlibre_script::animation_key(&address), sequence_file(node)))
        .collect();
    for dir in pictures::asset_folders() {
        for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let path = entry.path();
            let (Some(number), Some(ending)) = (
                path.file_stem().and_then(|s| s.to_str()),
                path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase),
            ) else {
                continue;
            };
            if !number.bytes().all(|b| b.is_ascii_digit())
                || !pictures::ANIMATION_ENDINGS.contains(&ending.as_str())
                || files.contains_key(number)
            {
                continue;
            }
            let Ok(bytes) = std::fs::read(&path) else { continue };
            let model = if bytes.first() == Some(&b'{') {
                Some(bytes)
            } else {
                playlibre_rbx::animation_model(&bytes).map(String::into_bytes)
            };
            if let Some(model) = model {
                files.insert(number.to_owned(), model);
            }
        }
    }
    files
}

/// Puts the game's animations on the Hub and lists them on the workspace
/// (see [`playlibre_instance::ANIMATION_FILES`]), so players' computers can
/// fetch them: the sequences themselves stay in the server's storage.
fn upload_animations(client: &HubClient, doc: &mut Json) -> Result<(), String> {
    let files = animations(doc);
    if files.is_empty() {
        return Ok(());
    }
    let hashes: Vec<String> = files.values().map(|b| asset_hash(b)).collect();
    let missing = client.missing_assets(&hashes)?;
    let mut list = serde_json::Map::new();
    for (key, bytes) in &files {
        let hash = asset_hash(bytes);
        if missing.contains(&hash) {
            client.put_asset(bytes)?;
        }
        list.insert(key.clone(), Json::String(format!("{ASSET_PREFIX}{hash}.anim")));
    }
    let workspace = playlibre_instance::ClassKind::Workspace.file_name();
    let node = doc
        .get_mut("children")
        .and_then(Json::as_array_mut)
        .and_then(|c| c.iter_mut().find(|n| n.get("class").and_then(Json::as_str) == Some(workspace)))
        .and_then(Json::as_object_mut)
        .ok_or("the game has no workspace")?;
    let extras = node.entry("extras").or_insert_with(|| Json::Object(Default::default()));
    if let Json::Object(extras) = extras {
        let text = Json::Object(list).to_string();
        extras.insert(playlibre_instance::ANIMATION_FILES.to_owned(), Json::String(text));
    }
    Ok(())
}

pub fn upload(client: &HubClient, place: &str) -> Result<String, String> {
    let mut doc: Json = serde_json::from_str(place).map_err(|e| e.to_string())?;
    upload_animations(client, &mut doc)?;
    let mut files: HashMap<String, (String, String, Vec<u8>)> = HashMap::new();
    each_name(&mut doc, &mut |name| {
        if !files.contains_key(name.as_str())
            && let Some((bytes, ending)) = pictures::local_file(name)
        {
            files.insert(name.clone(), (asset_hash(&bytes), ending, bytes));
        }
    });
    if files.is_empty() {
        return Ok(doc.to_string());
    }
    let hashes: Vec<String> = files.values().map(|(h, ..)| h.clone()).collect();
    let missing = client.missing_assets(&hashes)?;
    for (hash, _, bytes) in files.values() {
        if missing.contains(hash) {
            client.put_asset(bytes)?;
        }
    }
    each_name(&mut doc, &mut |name| {
        if let Some((hash, ending, _)) = files.get(name.as_str()) {
            *name = format!("{ASSET_PREFIX}{hash}.{ending}");
        }
    });
    Ok(doc.to_string())
}

pub fn official_dir() -> PathBuf {
    data_dir().join("official")
}

pub fn official_file(name: &str) -> PathBuf {
    let safe: String = name.chars().map(|c| if c.is_alphanumeric() || c == ' ' { c } else { '_' }).collect();
    official_dir().join(format!("{}.lrx", safe.trim()))
}

pub fn cached_official(game: &OfficialGame) -> Option<PathBuf> {
    let path = official_file(&game.name);
    let text = std::fs::read(&path).ok()?;
    (asset_hash(&text) == game.hash).then_some(path)
}

pub fn get_official(client: &HubClient, game: &OfficialGame) -> Result<PathBuf, String> {
    if let Some(path) = cached_official(game) {
        return Ok(path);
    }
    let path = official_file(&game.name);
    let text = match client.official_place(&game.name) {
        Ok(text) => text,
        Err(_) if path.exists() => return Ok(path),
        Err(e) => return Err(e),
    };
    write(&path, &text)?;
    Ok(path)
}

pub fn write(path: &Path, text: &str) -> Result<(), String> {
    let part = path.with_extension("part");
    path.parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|_| std::fs::write(&part, text))
        .and_then(|_| std::fs::rename(&part, path))
        .map_err(|e| format!("could not keep the game: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_games_animations_go_to_the_hub_and_are_listed_for_players() {
        use playlibre_instance::{ClassKind, InstanceTree, Property, PropertyValue, place};
        let hub = playlibre_hub::start("127.0.0.1:0".parse().unwrap(), None).unwrap();
        let client = HubClient::new(&hub.url());
        let mut tree = InstanceTree::new();
        let storage = tree.service(ClassKind::ServerStorage).unwrap();
        let sequence = tree.create(ClassKind::Folder, "Slash").unwrap();
        tree.set_parent(sequence, Some(storage)).unwrap();
        let address = PropertyValue::String("rbxassetid://91".into());
        tree.set_extra(sequence, playlibre_instance::ANIMATION_ASSET, Some(address.clone())).unwrap();
        let animation = tree.create(ClassKind::Animation, "Slash").unwrap();
        tree.set(animation, Property::AnimationId, address).unwrap();
        tree.set_parent(animation, Some(tree.workspace())).unwrap();
        let published = upload(&client, &place::save(&tree).unwrap()).unwrap();

        let (back, _) = place::load(&published).unwrap();
        let ws = back.workspace();
        let Ok(Some(PropertyValue::String(list))) = back.get_extra(ws, playlibre_instance::ANIMATION_FILES)
        else {
            panic!("no list in {published}");
        };
        let list: serde_json::Map<String, Json> = serde_json::from_str(&list).unwrap();
        let name = list["91"].as_str().unwrap();
        let hash = name.strip_prefix(ASSET_PREFIX).and_then(|n| n.strip_suffix(".anim")).unwrap();
        // The address itself stays, so scripts naming the number still match.
        let kept = back.find_first_child(ws, "Slash").unwrap().unwrap();
        assert_eq!(back.get_string(kept, Property::AnimationId).as_deref(), Some("rbxassetid://91"));
        // The file is the sequence on its own, without the server's mark.
        let file = String::from_utf8(client.asset(hash).unwrap()).unwrap();
        assert!(!file.contains(playlibre_instance::ANIMATION_ASSET), "{file}");
        let mut player = InstanceTree::new();
        let at = player.workspace();
        let (made, _) = place::insert_model(&mut player, &file, at).unwrap();
        assert_eq!(player.name(made[0]).unwrap(), "Slash");
    }

    #[test]
    fn published_files_go_to_the_hub_and_come_back() {
        let hub = playlibre_hub::start("127.0.0.1:0".parse().unwrap(), None).unwrap();
        let client = HubClient::new(&hub.url());
        let root = std::env::temp_dir().join(format!("playlibre-assets-{}", playlibre_hub::new_secret()));
        let game = root.join("game");
        std::fs::create_dir_all(game.join("assets")).unwrap();
        let picture = playlibre_engine::pictures::PICTURES[0].1;
        std::fs::write(game.join("logo.png"), picture).unwrap();
        std::fs::write(game.join("assets").join("77.png"), picture).unwrap();
        pictures::set_folders(vec![game.clone()]);
        let place = r#"{"children":[{"class":"ImageLabel","name":"logo.png","properties":{"image":"logo.png"},
            "children":[{"class":"Decal","name":"D","properties":{"texture":"rbxassetid://77"}}]}]}"#;
        let published = upload(&client, place).unwrap();
        let hash = asset_hash(picture);
        let name = format!("{ASSET_PREFIX}{hash}.png");
        assert_eq!(published.matches(&name).count(), 2, "{published}");
        assert!(published.contains(r#""name":"logo.png""#));
        assert_eq!(client.asset(&hash).unwrap(), picture);

        let cache = root.join("cache");
        start_at(&hub.url(), cache.clone());
        let before = pictures::arrivals();
        assert!(pictures::bytes_for(&name).is_none());
        let waited = std::time::Instant::now();
        while pictures::arrivals() == before && waited.elapsed() < std::time::Duration::from_secs(10) {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert_eq!(pictures::bytes_for(&name).as_deref(), Some(picture));
        // Kept sealed: nothing in the folder is the picture itself.
        let kept = std::fs::read(cache.join(format!("{hash}.sealed"))).unwrap();
        assert!(!cache.join(&hash).exists());
        assert!(!kept.windows(16).any(|w| picture.windows(16).next() == Some(w)));

        let other = pictures::PICTURES[1].1;
        client.put_asset(other).unwrap();
        let hash = asset_hash(other);
        let name = format!("{ASSET_PREFIX}{hash}.png");
        pictures::fetch_ahead(&name);
        let waited = std::time::Instant::now();
        while !cache.join(format!("{hash}.sealed")).exists()
            && waited.elapsed() < std::time::Duration::from_secs(10)
        {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert_eq!(pictures::bytes_for(&name).as_deref(), Some(other));
        let _ = std::fs::remove_dir_all(root);
    }
}
