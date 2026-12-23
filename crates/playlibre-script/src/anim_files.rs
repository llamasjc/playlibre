//! Animation files: the keyframe sequence an animation address plays,
//! when no script or file reader registered one for it. A published game
//! keeps its own animations in the server's storage, which players'
//! computers never get, so the workspace says which Hub file each address
//! is (see [`playlibre_instance::ANIMATION_FILES`]) and players fetch them.
//! Playing a game from a folder, a file `assets/<number>.rbxm` beside it
//! works too, even for an address only a script names.
//!
//! The app says where files come from ([`set_animation_files`]) and how
//! to read the other engine's files ([`set_animation_reader`]); this side
//! keeps track of what is still on its way.

use std::collections::{HashMap, HashSet};
use std::sync::RwLock;

use playlibre_instance::{ClassKind, InstanceId, InstanceTree, PropertyValue, place};

/// What the app found for an animation file's name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AnimationFile {
    /// Its bytes: a PlayLibre model holding the sequence, or a file the
    /// reader understands.
    Ready(Vec<u8>),
    /// On its way (from the Hub): look again soon.
    Waiting,
    /// There is none.
    Missing,
}

/// Finds an animation file by name (see [`set_animation_files`]).
pub type FindFile = fn(&str) -> AnimationFile;
/// Reads another engine's animation file (see [`set_animation_reader`]).
pub type ReadFile = fn(&[u8]) -> Option<String>;

static FILES: RwLock<Option<FindFile>> = RwLock::new(None);
static READER: RwLock<Option<ReadFile>> = RwLock::new(None);

/// Says where animation files are found by name: an address such as
/// `rbxassetid://123`, or a Hub file such as `asset://<hash>.anim`.
pub fn set_animation_files(find: Option<FindFile>) {
    *FILES.write().unwrap_or_else(|e| e.into_inner()) = find;
}

/// Says how to turn an animation file saved by another engine into a
/// PlayLibre model holding its keyframe sequence.
pub fn set_animation_reader(read: Option<ReadFile>) {
    *READER.write().unwrap_or_else(|e| e.into_inner()) = read;
}

/// How often files still on their way are looked for again, in seconds.
const LOOK_AGAIN: f64 = 0.5;
/// How long a file is waited for before it counts as missing.
const GIVE_UP: f64 = 60.0;

/// What was looked for, by address key (see `keyframes::id_key`).
#[derive(Default)]
pub(crate) struct Files {
    /// On their way, and since when.
    pub waiting: HashMap<String, (String, f64)>,
    missing: HashSet<String>,
    next_look: f64,
    /// The workspace's list of files, as last fetched ahead of time.
    listed: String,
    /// Where sequences read from files are kept: outside the game, so
    /// scripts and players' computers don't see them.
    holder: Option<InstanceId>,
}

/// What looking up a file gave.
pub(crate) enum Found {
    Sequence(InstanceId),
    Waiting,
    Missing,
}

/// The file name the workspace gives for address key `key`.
fn listed_name(tree: &InstanceTree, key: &str) -> Option<String> {
    let list = listed(tree)?;
    let map: serde_json::Map<String, serde_json::Value> = serde_json::from_str(&list).ok()?;
    map.get(key).and_then(|v| v.as_str()).map(str::to_owned)
}

fn listed(tree: &InstanceTree) -> Option<String> {
    match tree.get_extra(tree.workspace(), playlibre_instance::ANIMATION_FILES) {
        Ok(Some(PropertyValue::String(list))) => Some(list),
        _ => None,
    }
}

impl Files {
    /// Looks for the file address `id` (key `key`) plays, now `now`. A
    /// file on its way is only looked for again with `again` (every
    /// [`LOOK_AGAIN`] seconds, not every frame something asks).
    pub(crate) fn find(
        &mut self,
        tree: &mut InstanceTree,
        id: &str,
        key: &str,
        now: f64,
        again: bool,
    ) -> Found {
        if self.missing.contains(key) {
            return Found::Missing;
        }
        if !again && self.waiting.contains_key(key) {
            return Found::Waiting;
        }
        let Some(files) = *FILES.read().unwrap_or_else(|e| e.into_inner()) else { return Found::Missing };
        let name = listed_name(tree, key).unwrap_or_else(|| id.trim().to_owned());
        if name.is_empty() {
            return Found::Missing;
        }
        match files(&name) {
            AnimationFile::Ready(bytes) => {
                self.waiting.remove(key);
                match self.read(tree, &bytes) {
                    Some(sequence) => Found::Sequence(sequence),
                    None => {
                        self.missing.insert(key.to_owned());
                        Found::Missing
                    }
                }
            }
            AnimationFile::Waiting => {
                let since = self.waiting.entry(key.to_owned()).or_insert_with(|| (id.to_owned(), now)).1;
                if now - since > GIVE_UP {
                    self.waiting.remove(key);
                    self.missing.insert(key.to_owned());
                    return Found::Missing;
                }
                Found::Waiting
            }
            AnimationFile::Missing => {
                self.waiting.remove(key);
                self.missing.insert(key.to_owned());
                Found::Missing
            }
        }
    }

    pub(crate) fn later(&mut self, id: &str, key: &str, now: f64) -> Found {
        if self.missing.contains(key) {
            return Found::Missing;
        }
        self.waiting.entry(key.to_owned()).or_insert_with(|| (id.to_owned(), now));
        Found::Waiting
    }

    pub(crate) fn holder(&self) -> Option<InstanceId> {
        self.holder
    }

    /// Makes the sequence a file holds, outside the game.
    fn read(&mut self, tree: &mut InstanceTree, bytes: &[u8]) -> Option<InstanceId> {
        let text = if bytes.first() == Some(&b'{') {
            String::from_utf8(bytes.to_vec()).ok()?
        } else {
            let read = (*READER.read().unwrap_or_else(|e| e.into_inner()))?;
            read(bytes)?
        };
        let holder = match self.holder.filter(|h| tree.is_destroyed(*h) == Ok(false)) {
            Some(h) => h,
            None => {
                let h = tree.create(ClassKind::Folder, "Animation files").ok()?;
                self.holder = Some(h);
                h
            }
        };
        let (made, _) = place::insert_model(tree, &text, holder).ok()?;
        made.first().copied()
    }

    /// Whether it is time to look for waiting files again (or to fetch
    /// the workspace's files ahead of time), now `now`.
    pub(crate) fn due(&mut self, now: f64) -> bool {
        if now < self.next_look {
            return false;
        }
        self.next_look = now + LOOK_AGAIN;
        true
    }

    /// Starts fetching every file the workspace lists, once each time the
    /// list changes, so animations are ready before scripts play them.
    /// Returns the addresses (and their keys) to look up now.
    pub(crate) fn new_listed(&mut self, tree: &InstanceTree) -> Vec<String> {
        let Some(list) = listed(tree) else { return Vec::new() };
        if list == self.listed {
            return Vec::new();
        }
        let keys: Vec<String> = serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(&list)
            .map(|m| m.keys().cloned().collect())
            .unwrap_or_default();
        self.listed = list;
        // A new list may name files that weren't there before.
        self.missing.clear();
        keys
    }
}
