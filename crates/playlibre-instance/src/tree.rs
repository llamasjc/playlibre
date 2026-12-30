//! The tree itself: storage, hierarchy and the change journal.

use std::fmt;

use crate::kept::{Rare, SharedRare, Values};
use crate::{CFrame, ClassKind, Color3, EnumValue, PartShape, Property, PropertyValue, Rotation, Vec3};

/// A generational handle to an instance.
///
/// Ids are cheap to copy and compare. An id stays valid while its instance
/// exists, including after it is destroyed (so scripts can still read a
/// destroyed instance's properties). Only [`InstanceTree::purge_destroyed`]
/// retires ids; a retired id never resolves again, even after its slot is
/// reused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct InstanceId {
    index: u32,
    generation: u32,
}

impl InstanceId {
    /// The id as one number, for sending to another computer.
    pub fn to_bits(self) -> u64 {
        (u64::from(self.generation) << 32) | u64::from(self.index)
    }

    /// The id [`to_bits`](Self::to_bits) made.
    pub fn from_bits(bits: u64) -> Self {
        Self { index: bits as u32, generation: (bits >> 32) as u32 }
    }
}

impl fmt::Display for InstanceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "#{}v{}", self.index, self.generation)
    }
}

/// Something that happened to the tree, recorded so other systems (the
/// renderer, replication) can catch up without diffing the whole tree.
#[derive(Debug, Clone, PartialEq)]
pub enum Change {
    Created(InstanceId),
    Reparented {
        id: InstanceId,
        old_parent: Option<InstanceId>,
        new_parent: Option<InstanceId>,
    },
    PropertyChanged {
        id: InstanceId,
        property: Property,
    },
    Destroyed(InstanceId),
    AttributeChanged {
        id: InstanceId,
        name: String,
    },
    TagAdded {
        id: InstanceId,
        tag: String,
    },
    TagRemoved {
        id: InstanceId,
        tag: String,
    },
    /// An instance in the game got or lost a tag, or one with the tag came
    /// into the game or left it.
    TagHere {
        id: InstanceId,
        tag: String,
        here: bool,
    },
    /// A terrain's cells changed.
    VoxelsChanged(InstanceId),
    /// The Value of a value object that keeps it by name (a CFrameValue's or
    /// a BrickColorValue's) changed.
    ValueChanged(InstanceId),
}

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum TreeError {
    #[error("instance {0} no longer exists")]
    Dead(InstanceId),
    #[error("the parent of {0} is locked and cannot be changed")]
    ParentLocked(InstanceId),
    #[error("cannot parent {child} to {parent}: it would create a cycle")]
    WouldCycle { child: InstanceId, parent: InstanceId },
    #[error("{0:?} cannot be created directly")]
    NotCreatable(ClassKind),
    #[error("{class:?} has no property {property:?}")]
    NoSuchProperty { class: ClassKind, property: Property },
    #[error("{property:?} expects a {expected}, got a {got}")]
    WrongType { property: Property, expected: &'static str, got: &'static str },
    #[error("attributes can't hold a {0}")]
    BadAttribute(&'static str),
    #[error("the game already has {MOST_INSTANCES} instances, the most there can be")]
    TooMany,
}

/// The most instances scripts and other computers may fill a tree with.
/// Real games have up to about a million; past this a script making parts
/// in a loop (or a host saying there are billions) would take all the
/// computer's memory, so making more fails instead, as an error a script
/// can catch. The engine's own instances (players, characters) don't count
/// against it, so a full game still lets people join.
pub const MOST_INSTANCES: usize =
    if cfg!(any(target_os = "android", target_os = "ios")) { 2_000_000 } else { 6_000_000 };

pub type Result<T> = std::result::Result<T, TreeError>;

#[derive(Debug, Clone)]
struct InstanceData {
    class: ClassKind,
    /// Kept inside the instance when short (almost every name is), so a
    /// name needs no memory of its own.
    name: compact_str::CompactString,
    parent: Option<InstanceId>,
    children: Vec<InstanceId>,
    parent_locked: bool,
    destroyed: bool,
    /// Whether it stands in for another class (see [`STAND_IN`]).
    stands_in: bool,
    /// The properties that differ from the class's starting values, and what
    /// most instances have none of. Both shared with copies of the tree
    /// until one of them writes (see [`crate::kept`]).
    values: Values,
    rare: SharedRare,
    /// A terrain's cells (none for everything else).
    voxels: Option<Box<crate::voxels::Voxels>>,
    /// Changes whenever a property does (see [`InstanceTree::revision`]).
    revision: u64,
    /// The same, but not for `Position` and `Orientation`.
    still: u64,
    /// The same, but not for a GUI object's `Position`.
    look: u64,
    shape: u64,
    /// Where it was last put in the moved, touched and arranged logs.
    logged: [u64; 3],
}

/// The extra naming the class an instance was made as, when it stands in for
/// one with no kind here.
pub const STAND_IN: &str = "ClassName";
/// The extras a joint's `Transform` is kept in.
pub const TRANSFORM: [&str; 2] = ["TransformPosition", "TransformOrientation"];

/// What anything but a terrain reads as its cells.
static NO_VOXELS: std::sync::LazyLock<crate::voxels::Voxels> = std::sync::LazyLock::new(Default::default);

/// Revisions come from one counter for every tree, so a revision number
/// always means the same property values, even across undo snapshots.
static NEXT_REVISION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn next_revision() -> u64 {
    NEXT_REVISION.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// Tells the logs of one tree from those of any other, also one put in its
/// place in memory (another game opened, an edit undone): how far a reader got
/// in the one says nothing about the other. One more than it is never used.
#[derive(Debug)]
struct Epoch(u64);

impl Epoch {
    fn new() -> Self {
        Self(next_revision() << 1)
    }
}

/// (A copy goes its own way from here on.)
impl Clone for Epoch {
    fn clone(&self) -> Self {
        Self::new()
    }
}

impl InstanceData {
    fn new(class: ClassKind, name: String) -> Self {
        let revision = next_revision();
        Self {
            class,
            name: name.into(),
            parent: None,
            children: Vec::new(),
            parent_locked: false,
            stands_in: false,
            destroyed: false,
            values: Values::default(),
            rare: SharedRare::default(),
            voxels: None,
            revision,
            still: revision,
            look: revision,
            shape: revision,
            logged: [u64::MAX; 3],
        }
    }

    #[inline]
    fn prop(&self, property: Property) -> Option<&PropertyValue> {
        let layouts = layouts();
        let slot = layouts.slot(self.class, property)?;
        self.values.get(slot).or_else(|| layouts.starting(self.class).get(slot))
    }

    /// Writes the property in `slot`, returning whether its value changed.
    fn store(&mut self, slot: usize, value: PropertyValue) -> bool {
        self.values.store(slot, value, &starting_props(self.class)[slot])
    }

    #[inline]
    fn rare(&self) -> &Rare {
        self.rare.get()
    }
}

/// Where each class keeps its properties: a slot number for each property
/// it has, the property in each slot, and the value each slot starts with.
struct Layouts {
    /// One row of slot numbers a class, `stride` wide ([`NO_SLOT`] for a
    /// property the class doesn't have).
    stride: usize,
    slots: Vec<u8>,
    properties: Vec<Box<[Property]>>,
    starting: Vec<Box<[PropertyValue]>>,
}

const NO_SLOT: u8 = u8::MAX;

fn layouts() -> &'static Layouts {
    static LAYOUTS: std::sync::OnceLock<Layouts> = std::sync::OnceLock::new();
    LAYOUTS.get_or_init(|| {
        let classes = ClassKind::ALL.iter().chain(std::iter::once(&ClassKind::Other));
        let stride = classes.clone().flat_map(|c| c.properties()).map(|p| *p as usize + 1).max().unwrap_or(0);
        let rows = classes.clone().map(|c| *c as usize + 1).max().unwrap_or(0);
        let mut slots = vec![NO_SLOT; rows * stride];
        let mut properties: Vec<Box<[Property]>> = vec![Box::default(); rows];
        let mut starting: Vec<Box<[PropertyValue]>> = vec![Box::default(); rows];
        for &class in classes {
            let present: Vec<(Property, PropertyValue)> = class
                .properties()
                .iter()
                .filter(|p| **p != Property::Name)
                .filter_map(|p| Some((*p, class.default_value(*p)?)))
                .collect();
            // (An instance marks the values it has of its own with a bit each.)
            assert!(present.len() <= 32, "{class:?} has more than 32 properties");
            for (i, (p, _)) in present.iter().enumerate() {
                slots[class as usize * stride + *p as usize] = i as u8;
            }
            properties[class as usize] = present.iter().map(|(p, _)| *p).collect();
            starting[class as usize] = present.into_iter().map(|(_, v)| v).collect();
        }
        Layouts { stride, slots, properties, starting }
    })
}

impl Layouts {
    #[inline]
    fn slot(&self, class: ClassKind, property: Property) -> Option<usize> {
        let p = property as usize;
        if p >= self.stride {
            return None;
        }
        let at = *self.slots.get(class as usize * self.stride + p)?;
        (at != NO_SLOT).then_some(usize::from(at))
    }

    #[inline]
    fn starting(&self, class: ClassKind) -> &[PropertyValue] {
        self.starting.get(class as usize).map_or(&[], |s| &s[..])
    }
}

/// The values every instance of `class` starts with, one a slot.
pub(crate) fn starting_props(class: ClassKind) -> &'static [PropertyValue] {
    layouts().starting(class)
}

impl ClassKind {
    #[inline]
    pub fn starting_value(self, property: Property) -> Option<&'static PropertyValue> {
        starting_props(self).get(prop_slot(self, property)?)
    }
}

/// The property in `slot` of instances of `class`.
#[inline]
pub(crate) fn slot_property(class: ClassKind, slot: usize) -> Option<Property> {
    layouts().properties.get(class as usize)?.get(slot).copied()
}

/// `property`'s slot in instances of `class`.
#[inline]
pub(crate) fn prop_slot(class: ClassKind, property: Property) -> Option<usize> {
    layouts().slot(class, property)
}

#[derive(Debug, Clone)]
struct Slot {
    generation: u32,
    data: Option<InstanceData>,
}

/// A slot's generation, and its class with what it stands in for, unless the
/// slot is empty or that isn't all there is to say (see
/// [`InstanceTree::kind`]).
#[derive(Debug, Clone, Copy)]
struct Kind {
    generation: u32,
    class: Option<ClassKind>,
    stands_in: StandIn,
}

impl Kind {
    fn of(slot: &Slot) -> Self {
        let known = slot.data.as_ref().filter(|d| d.class != ClassKind::Other).and_then(|d| {
            let stands_in = match d.stands_in.then(|| d.rare().extras.get(STAND_IN)) {
                None => StandIn::NONE,
                Some(Some(PropertyValue::String(name))) => StandIn::called(name)?,
                Some(_) => return None,
            };
            Some((d.class, stands_in))
        });
        let stands_in = known.map_or(StandIn::NONE, |(_, stands_in)| stands_in);
        Self { generation: slot.generation, class: known.map(|(class, _)| class), stands_in }
    }
}

/// The name of the class an instance stands in for (see [`STAND_IN`]), as a
/// small number that is the same for the whole run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct StandIn(u16);

/// Their names, from number 1 on.
static STAND_INS: std::sync::RwLock<Vec<&'static str>> = std::sync::RwLock::new(Vec::new());

/// There are far fewer such classes: more than this only come from a file
/// that makes names up, and those get no number.
const MOST_STAND_INS: usize = 512;

impl StandIn {
    /// It stands in for nothing.
    pub const NONE: Self = Self(0);

    fn called(name: &str) -> Option<Self> {
        let number = |names: &[&str]| names.iter().position(|known| *known == name);
        let known = number(&STAND_INS.read().unwrap_or_else(std::sync::PoisonError::into_inner));
        let at = known.or_else(|| {
            let mut names = STAND_INS.write().unwrap_or_else(std::sync::PoisonError::into_inner);
            number(&names).or_else(|| {
                let room = names.len() < MOST_STAND_INS && name.len() <= 64;
                room.then(|| {
                    names.push(Box::leak(name.into()));
                    names.len() - 1
                })
            })
        });
        at.map(|at| Self(at as u16 + 1))
    }

    /// The class's name, if it stands in for one.
    pub fn name(self) -> Option<&'static str> {
        let at = usize::from(self.0).checked_sub(1)?;
        STAND_INS.read().unwrap_or_else(std::sync::PoisonError::into_inner).get(at).copied()
    }

    /// The number, for tables: 0 if it stands in for nothing.
    #[inline]
    pub fn number(self) -> usize {
        usize::from(self.0)
    }
}

/// A world's instance tree.
#[derive(Debug, Clone)]
pub struct InstanceTree {
    slots: Vec<Slot>,
    /// What [`kind`](Self::kind) says for each slot, packed
    /// tight: scripts that look through a whole map ask it of every object,
    /// and each slot's own data is mostly not in the processor's cache.
    kinds: Vec<Kind>,
    free: Vec<u32>,
    root: InstanceId,
    workspace: InstanceId,
    /// One per [`ClassKind::SERVICES`], in the same order.
    services: Vec<InstanceId>,
    changes: Vec<Change>,
    changes_taken: u64,
    /// Instances whose place in the world may have changed (moved, resized,
    /// reparented, destroyed), for spatial indexes to catch up on.
    moved: Vec<InstanceId>,
    /// Where in the whole history `moved[0]` is (old entries are dropped).
    moved_base: usize,
    /// Instances whose properties, attributes or tags changed.
    touched: Vec<InstanceId>,
    /// Where in the whole history `touched[0]` is (old entries are dropped).
    touched_base: usize,
    /// The entries of `moved` that did more than move: made, resized,
    /// reparented, destroyed, (un)anchored or given another shape.
    arranged: Vec<InstanceId>,
    /// Where in the whole history `arranged[0]` is (old entries are dropped).
    arranged_base: usize,
    epoch: Epoch,
    /// How far into each log (moved, touched, arranged) anyone has read: an entry
    /// past that still waits for every reader, so the same instance needn't
    /// go in again.
    read_up_to: [Mark; 3],
    /// Each tag and the instances that carry it (some may have been
    /// destroyed since), so finding tagged instances doesn't walk the game.
    tag_index: foldhash::HashMap<String, foldhash::HashSet<InstanceId>>,
    tag_changes: u64,
    tagged_cache: Cache<TaggedCache>,
    /// A new number whenever something in the workspace is reparented or
    /// destroyed (or something moves in or out of it), one no other tree had.
    structure: u64,
    /// Bumped whenever anything at all is reparented or destroyed.
    structure_all: u64,
    /// How many times `destroy` destroyed something.
    destroys: u64,
    /// The workspace's descendants of each class, kept while nothing in it
    /// is reparented: many systems ask for them every frame.
    class_cache: Cache<ClassCache>,
    /// The same for the whole game.
    root_cache: Cache<ClassCache>,
    lists: Cache<KeptLists>,
    renames: u64,
    /// The game's instances by class, kept up to date as they come and go.
    classes: ClassIndex,
    /// Where the workspace's parts are, for raycasts.
    part_index: Cache<crate::geometry::PartIndex>,
    /// How many instances of each class (by number) exist, destroyed but not
    /// yet purged ones included: a class with none needs no looking for.
    kind_counts: Vec<u32>,
    /// For parents with many children that someone looked a child up in by
    /// name: the first child of each name. Dropped for a parent whenever its
    /// children or their names change, and rebuilt when next asked.
    child_names: Cache<foldhash::HashMap<InstanceId, foldhash::HashMap<String, InstanceId>>>,
    nav: Cache<crate::pathfind::NavMeshes>,
    /// What someone keeps the list of descendants of, each with a number
    /// that changes when that list does (see [`Self::watch_descendants`]).
    watched: Cache<foldhash::HashMap<InstanceId, u64>>,
}

/// How many of those there are at most, before they all start over.
const MOST_WATCHED: usize = 8192;

/// A cache the tree fills in as it is read. Behind a lock, so that a tree
/// can be read from several threads at once (scripts of different Actors
/// read the game in parallel).
#[derive(Default)]
struct Cache<T>(std::sync::Mutex<T>);

type KeptLists = foldhash::HashMap<&'static str, ((u64, u64), Vec<InstanceId>)>;

type TaggedCache = foldhash::HashMap<String, (u64, std::sync::Arc<[InstanceId]>)>;

impl<T> Cache<T> {
    fn borrow_mut(&self) -> std::sync::MutexGuard<'_, T> {
        // A panic while it was held leaves a cache, not the tree, half
        // done; every user checks it is up to date before trusting it.
        self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl<T: Clone> Clone for Cache<T> {
    fn clone(&self) -> Self {
        Cache(std::sync::Mutex::new(self.borrow_mut().clone()))
    }
}

impl<T: fmt::Debug> fmt::Debug for Cache<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.borrow_mut().fmt(f)
    }
}

#[derive(Debug, Default)]
struct Mark(std::sync::atomic::AtomicUsize);

impl Mark {
    #[inline]
    fn raise(&self, to: usize) {
        if self.get() < to {
            self.0.fetch_max(to, std::sync::atomic::Ordering::Relaxed);
        }
    }

    #[inline]
    fn get(&self) -> usize {
        self.0.load(std::sync::atomic::Ordering::Relaxed)
    }
}

impl Clone for Mark {
    fn clone(&self) -> Self {
        Mark(std::sync::atomic::AtomicUsize::new(self.get()))
    }
}

/// A class lookup among the workspace's children goes through the class
/// index when it has more children than this and few of the class.
const FEW_CHILDREN: usize = 16;

/// Parents with fewer children than this are searched in order instead.
const CHILD_NAME_INDEX_MIN: usize = 32;

#[derive(Debug, Clone, Default)]
struct ClassCache {
    structure: Option<u64>,
    /// Everything under the workspace, in tree order.
    all: Vec<InstanceId>,
    /// The class numbers each looked-up class takes in.
    fits: foldhash::HashMap<ClassKind, Vec<u16>>,
    /// Lookups with the class stamp they were made at (they hold while no
    /// instance of theirs came or went).
    kept: foldhash::HashMap<ClassKind, (u64, Vec<InstanceId>)>,
    /// The same for what is in one service, by service and class.
    in_services: foldhash::HashMap<(InstanceId, ClassKind), (u64, Vec<InstanceId>)>,
    /// For each class [`InstanceTree::stand_ins`] was asked about, the stamp
    /// and what it found by the class stood in for.
    stand_ins: foldhash::HashMap<ClassKind, (u64, NamedLists)>,
}

/// Instances listed by the name of the class they stand in for.
type NamedLists = Vec<(String, Vec<InstanceId>)>;

fn numbers_of(fits: &mut foldhash::HashMap<ClassKind, Vec<u16>>, class: ClassKind) -> &[u16] {
    fits.entry(class)
        .or_insert_with(|| ClassKind::ALL.iter().filter(|c| c.is_a(class)).map(|c| *c as u16).collect())
}

/// The game's instances by class, kept as they come and go, so a class
/// lookup in the workspace or the whole game needs no walk. A game that adds
/// and removes things every frame (items on belts) made each lookup walk
/// tens of thousands of instances every frame before.
#[derive(Debug, Clone, Default)]
struct ClassIndex {
    /// For each class number, its instances in the workspace and the order
    /// they came in (one moved within comes in again, at the end).
    world: Vec<foldhash::HashMap<InstanceId, u32>>,
    /// The same for the rest of the game, outside the workspace.
    rest: Vec<foldhash::HashMap<InstanceId, u32>>,
    /// For each class number, the clock when one of its instances last came
    /// into, left or moved in the workspace: a lookup since then still holds.
    world_stamps: Vec<u64>,
    /// The same for the whole game.
    game_stamps: Vec<u64>,
    clock: u64,
    next: u32,
}

/// Where an instance is, for [`ClassIndex`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    World,
    Rest,
    Nowhere,
}

impl ClassIndex {
    fn slot(&mut self, number: usize) {
        if self.world.len() <= number {
            self.world.resize_with(number + 1, Default::default);
            self.rest.resize_with(number + 1, Default::default);
            self.world_stamps.resize(number + 1, 0);
            self.game_stamps.resize(number + 1, 0);
        }
    }

    /// `moved` (a subtree, in tree order, with class numbers) went from one place to another.
    fn update(&mut self, moved: &[(InstanceId, usize)], from: Place, to: Place) {
        self.clock += 1;
        for &(id, number) in moved {
            self.slot(number);
            match from {
                Place::World => drop(self.world[number].remove(&id)),
                Place::Rest => drop(self.rest[number].remove(&id)),
                Place::Nowhere => {}
            }
            if to != Place::Nowhere && self.next == u32::MAX {
                self.renumber();
            }
            match to {
                Place::World => drop(self.world[number].insert(id, self.next)),
                Place::Rest => drop(self.rest[number].insert(id, self.next)),
                Place::Nowhere => {}
            }
            self.next += 1;
            if from == Place::World || to == Place::World {
                self.world_stamps[number] = self.clock;
            }
            self.game_stamps[number] = self.clock;
        }
    }

    /// Numbers the instances 0, 1, 2... again, in the same order, when the
    /// numbers run out (after billions of comings and goings).
    fn renumber(&mut self) {
        let mut all: Vec<(u32, bool, usize, InstanceId)> = Vec::new();
        for (world, maps) in [(true, &self.world), (false, &self.rest)] {
            for (number, members) in maps.iter().enumerate() {
                all.extend(members.iter().map(|(id, at)| (*at, world, number, *id)));
            }
        }
        all.sort_unstable_by_key(|(at, ..)| *at);
        self.next = 0;
        for (_, world, number, id) in all {
            let maps = if world { &mut self.world } else { &mut self.rest };
            maps[number].insert(id, self.next);
            self.next += 1;
        }
    }

    /// The instances of the class numbers `fits` in the workspace (or the
    /// whole game), in the order they came in.
    fn gather(&self, fits: &[u16], game: bool) -> Vec<InstanceId> {
        let maps: &[&Vec<foldhash::HashMap<InstanceId, u32>>] =
            if game { &[&self.world, &self.rest] } else { &[&self.world] };
        let mut found: Vec<(u32, InstanceId)> = Vec::new();
        for map in maps {
            for n in fits {
                if let Some(members) = map.get(usize::from(*n)) {
                    found.extend(members.iter().map(|(id, at)| (*at, *id)));
                }
            }
        }
        found.sort_unstable_by_key(|(at, _)| *at);
        found.into_iter().map(|(_, id)| id).collect()
    }

    /// `id`, of class number `number`, now stands in for another class: if it
    /// is in the game, lookups of its class are made again.
    fn renamed(&mut self, id: InstanceId, number: usize) {
        let holds = |maps: &[foldhash::HashMap<InstanceId, u32>]| {
            maps.get(number).is_some_and(|members| members.contains_key(&id))
        };
        let in_world = holds(&self.world);
        if !in_world && !holds(&self.rest) {
            return;
        }
        self.clock += 1;
        if in_world {
            self.world_stamps[number] = self.clock;
        }
        self.game_stamps[number] = self.clock;
    }

    fn stamp(&self, fits: &[u16], game: bool) -> u64 {
        let stamps = if game { &self.game_stamps } else { &self.world_stamps };
        fits.iter().filter_map(|n| stamps.get(usize::from(*n))).max().copied().unwrap_or(0)
    }
}

// Scripts read one tree from several threads at once.
const _: () = {
    const fn sync<T: Sync + Send>() {}
    sync::<InstanceTree>();
};

impl Default for InstanceTree {
    fn default() -> Self {
        Self::new()
    }
}

/// Position and Orientation.
type PosAndTurn = (Vec3, Vec3);

impl InstanceTree {
    /// Creates a tree with a root and every service ([`ClassKind::SERVICES`]).
    /// None of them can be reparented or destroyed.
    pub fn new() -> Self {
        let mut tree = Self {
            slots: Vec::new(),
            kinds: Vec::new(),
            free: Vec::new(),
            root: InstanceId { index: 0, generation: 0 },
            workspace: InstanceId { index: 0, generation: 0 },
            services: Vec::new(),
            moved: Vec::new(),
            moved_base: 0,
            touched: Vec::new(),
            touched_base: 0,
            arranged: Vec::new(),
            epoch: Epoch::new(),
            arranged_base: 0,
            read_up_to: Default::default(),
            changes: Vec::new(),
            changes_taken: 0,
            tag_index: Default::default(),
            tag_changes: 0,
            tagged_cache: Default::default(),
            structure: next_revision(),
            structure_all: 0,
            destroys: 0,
            class_cache: Default::default(),
            root_cache: Default::default(),
            lists: Default::default(),
            renames: 0,
            classes: Default::default(),
            part_index: Default::default(),
            kind_counts: Vec::new(),
            child_names: Default::default(),
            nav: Default::default(),
            watched: Default::default(),
        };
        tree.root = tree.alloc(InstanceData::new(ClassKind::DataModel, "Game".into()));
        tree.data_mut(tree.root).expect("root exists").parent_locked = true;
        for &class in ClassKind::SERVICES {
            let name = match class {
                ClassKind::Workspace => "Workspace",
                ClassKind::Players => "Players",
                ClassKind::ReplicatedStorage => "ReplicatedStorage",
                ClassKind::StarterGui => "StarterGui",
                ClassKind::Lighting => "Lighting",
                ClassKind::ServerScriptService => "ServerScriptService",
                ClassKind::StarterPack => "StarterPack",
                ClassKind::Teams => "Teams",
                ClassKind::ServerStorage => "ServerStorage",
                ClassKind::StarterPlayer => "StarterPlayer",
                ClassKind::MaterialService => "MaterialService",
                ClassKind::SoundService => "SoundService",
                _ => unreachable!("every service has a name"),
            };
            let id = tree.alloc(InstanceData::new(class, name.into()));
            tree.set_parent(id, Some(tree.root)).expect("fresh services can be parented");
            tree.data_mut(id).expect("service exists").parent_locked = true;
            tree.services.push(id);
        }
        tree.workspace = tree.services[0];
        // Until now the workspace stood in for the root: the services are
        // in the game, not in the workspace.
        tree.classes = ClassIndex::default();
        let services: Vec<(InstanceId, usize)> = ClassKind::SERVICES
            .iter()
            .zip(&tree.services)
            .map(|(class, id)| (*id, *class as usize))
            .collect();
        tree.classes.update(&services, Place::Nowhere, Place::Rest);
        // The starter player's two script folders come with it.
        let starter = tree.service(ClassKind::StarterPlayer).expect("the starter player is a service");
        for (class, name) in [
            (ClassKind::StarterPlayerScripts, "StarterPlayerScripts"),
            (ClassKind::StarterCharacterScripts, "StarterCharacterScripts"),
        ] {
            let id = tree.alloc(InstanceData::new(class, name.into()));
            tree.set_parent(id, Some(starter)).expect("fresh folders can be parented");
            tree.data_mut(id).expect("folder exists").parent_locked = true;
        }
        tree.changes.clear();
        tree
    }

    /// The service of class `class`, if it is a service.
    pub fn service(&self, class: ClassKind) -> Option<InstanceId> {
        ClassKind::SERVICES.iter().position(|c| *c == class).map(|i| self.services[i])
    }

    /// One of the starter player's script folders
    /// ([`StarterPlayerScripts`](ClassKind::StarterPlayerScripts) or
    /// [`StarterCharacterScripts`](ClassKind::StarterCharacterScripts)).
    pub fn starter_scripts(&self, class: ClassKind) -> Option<InstanceId> {
        if !matches!(class, ClassKind::StarterPlayerScripts | ClassKind::StarterCharacterScripts) {
            return None;
        }
        let starter = self.service(ClassKind::StarterPlayer)?;
        self.find_first_child_of_class(starter, class).ok().flatten()
    }

    pub fn root(&self) -> InstanceId {
        self.root
    }

    #[inline]
    pub fn workspace(&self) -> InstanceId {
        self.workspace
    }

    /// How many instances the tree holds, counting destroyed ones not yet purged.
    #[inline]
    pub fn held(&self) -> usize {
        self.slots.len() - self.free.len()
    }

    /// Gives back most of the spare room left after filling a tree in one go
    /// (opening a game), keeping enough for the players and things a game
    /// makes as it starts.
    pub fn trim(&mut self) {
        let len = self.slots.len();
        self.slots.shrink_to(len + len / 16 + 256);
        self.kinds.shrink_to(len + len / 16 + 256);
        self.free.shrink_to_fit();
    }

    fn alloc(&mut self, data: InstanceData) -> InstanceId {
        let number = data.class as usize;
        if self.kind_counts.len() <= number {
            self.kind_counts.resize(number + 1, 0);
        }
        self.kind_counts[number] += 1;
        let tags = (!data.rare().tags.is_empty()).then(|| data.rare().tags.clone());
        let id = if let Some(index) = self.free.pop() {
            let slot = &mut self.slots[index as usize];
            slot.data = Some(data);
            self.kinds[index as usize] = Kind::of(slot);
            InstanceId { index, generation: slot.generation }
        } else {
            let index = u32::try_from(self.slots.len()).expect("fewer than 2^32 instances");
            let slot = Slot { generation: 0, data: Some(data) };
            self.kinds.push(Kind::of(&slot));
            self.slots.push(slot);
            InstanceId { index, generation: 0 }
        };
        for tag in tags.into_iter().flatten() {
            self.tag_index.entry(tag).or_default().insert(id);
            self.tag_changes += 1;
        }
        id
    }

    #[inline]
    fn data(&self, id: InstanceId) -> Result<&InstanceData> {
        self.slots
            .get(id.index as usize)
            .filter(|slot| slot.generation == id.generation)
            .and_then(|slot| slot.data.as_ref())
            .ok_or(TreeError::Dead(id))
    }

    #[inline]
    fn data_mut(&mut self, id: InstanceId) -> Result<&mut InstanceData> {
        self.slots
            .get_mut(id.index as usize)
            .filter(|slot| slot.generation == id.generation)
            .and_then(|slot| slot.data.as_mut())
            .ok_or(TreeError::Dead(id))
    }

    /// Creates a new, unparented instance.
    pub fn create(&mut self, class: ClassKind, name: impl Into<String>) -> Result<InstanceId> {
        if !class.is_creatable() {
            return Err(TreeError::NotCreatable(class));
        }
        let id = self.alloc(InstanceData::new(class, name.into()));
        self.changes.push(Change::Created(id));
        Ok(id)
    }

    /// Whether `id` still refers to an instance (destroyed or not).
    #[inline]
    pub fn exists(&self, id: InstanceId) -> bool {
        self.data(id).is_ok()
    }

    /// Whether `id` has been destroyed.
    #[inline]
    pub fn is_destroyed(&self, id: InstanceId) -> Result<bool> {
        Ok(self.data(id)?.destroyed)
    }

    #[inline]
    pub fn class(&self, id: InstanceId) -> Result<ClassKind> {
        Ok(self.data(id)?.class)
    }

    /// A property's value where it is kept, or `None` if the instance has no
    /// such property (its name is not one here).
    #[inline]
    pub fn value(&self, id: InstanceId, property: Property) -> Option<&PropertyValue> {
        self.data(id).ok()?.prop(property)
    }

    /// The class of an instance that is just that class: `None` for one of
    /// a class with no kind here, or that stands in for another class.
    #[inline]
    pub fn plain_class(&self, id: InstanceId) -> Option<ClassKind> {
        self.kind(id).filter(|(_, stands_in)| *stands_in == StandIn::NONE).map(|(class, _)| class)
    }

    /// The class of an instance and what it stands in for: `None` for one of
    /// a class with no kind here.
    #[inline]
    pub fn kind(&self, id: InstanceId) -> Option<(ClassKind, StandIn)> {
        let kind = self.kinds.get(id.index as usize).filter(|kind| kind.generation == id.generation)?;
        Some((kind.class?, kind.stands_in))
    }

    /// Where an instance's class is kept, for asking the processor for it
    /// ahead of its use.
    #[inline]
    pub fn place_of_class(&self, id: InstanceId) -> *const u8 {
        self.kinds.get(id.index as usize).map_or(std::ptr::null(), |kind| std::ptr::from_ref(kind).cast())
    }

    /// The same for the rest of what is known about it.
    #[inline]
    pub fn place_of(&self, id: InstanceId) -> std::ops::Range<*const u8> {
        let i = id.index as usize;
        let all = self.slots.get(i..i + 1).unwrap_or_default().as_ptr_range();
        all.start.cast()..all.end.cast()
    }

    /// The same for its properties' values.
    #[inline]
    pub fn place_of_values(&self, id: InstanceId) -> *const u8 {
        self.data(id).map_or(std::ptr::null(), |data| data.values.place())
    }

    #[inline]
    pub fn name(&self, id: InstanceId) -> Result<&str> {
        Ok(&self.data(id)?.name)
    }

    #[inline]
    pub fn parent(&self, id: InstanceId) -> Result<Option<InstanceId>> {
        Ok(self.data(id)?.parent)
    }

    #[inline]
    pub fn children(&self, id: InstanceId) -> Result<&[InstanceId]> {
        Ok(&self.data(id)?.children)
    }

    /// The first direct child called `name`, in child order.
    pub fn find_first_child(&self, id: InstanceId, name: &str) -> Result<Option<InstanceId>> {
        let data = self.data(id)?;
        if data.children.len() < CHILD_NAME_INDEX_MIN {
            return Ok(data
                .children
                .iter()
                .copied()
                .find(|child| self.data(*child).is_ok_and(|c| c.name == name)));
        }
        // A big folder (`workspace.Map.Part` in a map of thousands): one
        // look in a table instead of comparing every child's name.
        let mut index = self.child_names.borrow_mut();
        let names = index.entry(id).or_insert_with(|| {
            let mut names = foldhash::HashMap::default();
            for child in &data.children {
                if let Ok(c) = self.data(*child) {
                    names.entry(c.name.to_string()).or_insert(*child);
                }
            }
            names
        });
        Ok(names.get(name).copied())
    }

    /// Forgets the child-name table of `parent` (its children or their names changed).
    fn children_renamed(&self, parent: Option<InstanceId>) {
        if let Some(parent) = parent {
            let mut index = self.child_names.borrow_mut();
            if !index.is_empty() {
                index.remove(&parent);
            }
        }
    }

    /// The first direct child of class `class` (or a subclass of it).
    pub fn find_first_child_of_class(&self, id: InstanceId, class: ClassKind) -> Result<Option<InstanceId>> {
        let data = self.data(id)?;
        if id == self.workspace && data.children.len() > FEW_CHILDREN {
            let mut cache = self.class_cache.borrow_mut();
            let fits = numbers_of(&mut cache.fits, class);
            let mut members =
                fits.iter().filter_map(|n| self.classes.world.get(usize::from(*n))).flat_map(|m| m.keys());
            let mut found = None;
            let mut few = true;
            for (n, member) in members.by_ref().enumerate() {
                if n >= FEW_CHILDREN {
                    few = false;
                    break;
                }
                if self.data(*member).is_ok_and(|m| m.parent == Some(id)) {
                    if found.is_some() {
                        few = false;
                        break;
                    }
                    found = Some(*member);
                }
            }
            if few {
                return Ok(found);
            }
        }
        Ok(data.children.iter().copied().find(|child| self.data(*child).is_ok_and(|c| c.class.is_a(class))))
    }

    /// All descendants of `id` in depth-first pre-order, not including `id`.
    pub fn descendants(&self, id: InstanceId) -> Result<Vec<InstanceId>> {
        let mut out = Vec::new();
        self.visit_descendants(id, |d| out.push(d))?;
        Ok(out)
    }

    /// Adds `id`'s descendants, in tree order, to the end of `out` (a list
    /// kept between calls needs no new memory each time).
    pub fn descendants_into(&self, id: InstanceId, out: &mut Vec<InstanceId>) -> Result<()> {
        self.visit_descendants(id, |d| out.push(d))
    }

    /// Calls `visit` with each of `id`'s descendants, in tree order, without
    /// making a list of them.
    pub fn visit_descendants(&self, id: InstanceId, mut visit: impl FnMut(InstanceId)) -> Result<()> {
        // Where the walk is in each level's children: as deep as the tree,
        // which is rarely more than a few dozen.
        let mut levels: smallvec::SmallVec<[(&[InstanceId], usize); 32]> = smallvec::SmallVec::new();
        levels.push((&self.data(id)?.children, 0));
        while let Some((children, at)) = levels.last_mut() {
            let Some(&next) = children.get(*at) else {
                levels.pop();
                continue;
            };
            *at += 1;
            visit(next);
            if let Ok(data) = self.data(next)
                && !data.children.is_empty()
            {
                levels.push((&data.children, 0));
            }
        }
        Ok(())
    }

    /// Whether `id` is a strict descendant of `ancestor`.
    #[inline]
    pub fn is_descendant_of(&self, id: InstanceId, ancestor: InstanceId) -> Result<bool> {
        let mut current = self.data(id)?.parent;
        while let Some(parent) = current {
            if parent == ancestor {
                return Ok(true);
            }
            current = self.data(parent)?.parent;
        }
        Ok(false)
    }

    /// Moves `id` under `new_parent`, or detaches it with `None`.
    pub fn set_parent(&mut self, id: InstanceId, new_parent: Option<InstanceId>) -> Result<()> {
        let data = self.data(id)?;
        if data.parent_locked {
            return Err(TreeError::ParentLocked(id));
        }
        let old_parent = data.parent;
        if old_parent == new_parent {
            return Ok(());
        }
        if let Some(parent) = new_parent {
            if self.data(parent)?.destroyed {
                return Err(TreeError::ParentLocked(id));
            }
            if parent == id || self.is_descendant_of(parent, id)? {
                return Err(TreeError::WouldCycle { child: id, parent });
            }
        }

        if let Some(old) = old_parent {
            self.data_mut(old)?.children.retain(|c| *c != id);
        }
        if let Some(parent) = new_parent {
            self.data_mut(parent)?.children.push(id);
        }
        self.children_renamed(old_parent);
        self.children_renamed(new_parent);
        let in_world = |p: Option<InstanceId>| {
            p.is_some_and(|p| {
                p == self.workspace || self.is_descendant_of(p, self.workspace).unwrap_or(false)
            })
        };
        let place = |p: Option<InstanceId>| {
            if in_world(p) {
                Place::World
            } else if p
                .is_some_and(|p| p == self.root || self.is_descendant_of(p, self.root).unwrap_or(false))
            {
                Place::Rest
            } else {
                Place::Nowhere
            }
        };
        let (from, to) = (place(old_parent), place(new_parent));
        self.data_mut(id)?.parent = new_parent;
        self.note_under(old_parent);
        self.note_under(new_parent);
        if from == Place::World || to == Place::World {
            self.structure = next_revision();
        }
        let mut crossed: Vec<(InstanceId, String)> = Vec::new();
        if from != Place::Nowhere || to != Place::Nowhere {
            let mut moved = vec![id];
            moved.extend(self.descendants(id).unwrap_or_default());
            if !self.tag_index.is_empty()
                && moved.iter().any(|m| self.data(*m).is_ok_and(|d| !d.rare().tags.is_empty()))
            {
                self.tag_changes += 1;
                if (from == Place::Nowhere) != (to == Place::Nowhere) {
                    crossed = moved
                        .iter()
                        .flat_map(|m| self.tags(*m).unwrap_or_default().iter().map(|t| (*m, t.clone())))
                        .collect();
                }
            }
            let moved: Vec<(InstanceId, usize)> = moved
                .into_iter()
                .filter_map(|each| self.data(each).ok().map(|d| (each, d.class as usize)))
                .collect();
            self.classes.update(&moved, from, to);
        }
        self.structure_all += 1;
        self.changes.push(Change::Reparented { id, old_parent, new_parent });
        let here = to != Place::Nowhere;
        self.changes.extend(crossed.into_iter().map(|(id, tag)| Change::TagHere { id, tag, here }));
        self.note_arranged(id);
        Ok(())
    }

    /// Destroys `id` and all its descendants: each is detached, its parent
    /// is locked, and a [`Change::Destroyed`] is recorded. Their data stays
    /// readable until [`purge_destroyed`](Self::purge_destroyed).
    pub fn destroy(&mut self, id: InstanceId) -> Result<()> {
        let data = self.data(id)?;
        if data.destroyed {
            return Ok(());
        }
        if data.parent_locked {
            return Err(TreeError::ParentLocked(id));
        }
        self.set_parent(id, None)?;
        self.structure_all += 1;
        self.destroys += 1;
        let mut doomed = self.descendants(id)?;
        doomed.insert(0, id);
        // Destroy leaves first so observers never see a destroyed parent with live children.
        for victim in doomed.into_iter().rev() {
            self.children_renamed(Some(victim));
            let children = std::mem::take(&mut self.data_mut(victim)?.children);
            if !children.is_empty() {
                self.note_under(Some(victim));
            }
            for child in children {
                let child_data = self.data_mut(child)?;
                child_data.parent = None;
            }
            let data = self.data_mut(victim)?;
            data.parent = None;
            data.parent_locked = true;
            data.destroyed = true;
            self.changes.push(Change::Destroyed(victim));
            self.note_arranged(victim);
        }
        Ok(())
    }

    /// Goes up each time something is destroyed, so a caller can tell
    /// whether anything it holds might have been since it last looked.
    pub fn destroy_count(&self) -> u64 {
        self.destroys
    }

    /// Frees every destroyed instance. Their ids stop resolving.
    ///
    /// Call this only when nothing (such as a script) can still hold one of
    /// those ids, or accept that such holders will see [`TreeError::Dead`].
    pub fn purge_destroyed(&mut self) -> usize {
        let doomed = self.destroyed();
        self.purge(&doomed)
    }

    /// Every destroyed instance not purged yet.
    pub fn destroyed(&self) -> Vec<InstanceId> {
        self.destroyed_in(0..self.slots.len()).collect()
    }

    /// Those of [`destroyed`](Self::destroyed) in some of the tree's
    /// [`len_slots`](Self::len_slots) places, to look a few at a time.
    pub fn destroyed_in(&self, places: std::ops::Range<usize>) -> impl Iterator<Item = InstanceId> + '_ {
        let end = places.end.min(self.slots.len());
        let start = places.start.min(end);
        self.slots[start..end]
            .iter()
            .zip(start..)
            .filter(|(slot, _)| slot.data.as_ref().is_some_and(|d| d.destroyed))
            .map(|(slot, index)| InstanceId { index: index as u32, generation: slot.generation })
    }

    /// Instances outside the game that were not destroyed (nothing is their
    /// parent), in some of the tree's [`len_slots`](Self::len_slots) places.
    pub fn loose_in(&self, places: std::ops::Range<usize>) -> impl Iterator<Item = InstanceId> + '_ {
        let end = places.end.min(self.slots.len());
        let start = places.start.min(end);
        self.slots[start..end]
            .iter()
            .zip(start..)
            .map(|(slot, index)| (slot, InstanceId { index: index as u32, generation: slot.generation }))
            .filter(|(slot, id)| {
                *id != self.root && slot.data.as_ref().is_some_and(|d| d.parent.is_none() && !d.destroyed)
            })
            .map(|(_, id)| id)
    }

    /// Calls `visit` with every instance in some of the tree's places that
    /// names another in a property (a weld its parts), and the one it names.
    pub fn visit_refs_in(
        &self,
        places: std::ops::Range<usize>,
        mut visit: impl FnMut(InstanceId, InstanceId),
    ) {
        let end = places.end.min(self.slots.len());
        let start = places.start.min(end);
        for (slot, index) in self.slots[start..end].iter().zip(start..) {
            let Some(data) = slot.data.as_ref() else { continue };
            let extras = data.rare().extras.iter().map(|(_, value)| value);
            for value in data.values.list().iter().chain(extras) {
                if let PropertyValue::Ref(Some(target)) = value {
                    visit(InstanceId { index: index as u32, generation: slot.generation }, *target);
                }
            }
        }
    }

    /// Calls `visit` with every text property and extra of the live
    /// instances in some of the tree's places.
    pub fn visit_strings_in(&self, places: std::ops::Range<usize>, mut visit: impl FnMut(&str)) {
        let end = places.end.min(self.slots.len());
        let start = places.start.min(end);
        for slot in &self.slots[start..end] {
            let Some(data) = slot.data.as_ref().filter(|d| !d.destroyed) else { continue };
            let extras = data.rare().extras.iter().map(|(_, value)| value);
            for value in data.values.list().iter().chain(extras) {
                if let PropertyValue::String(s) = value {
                    visit(s);
                }
            }
        }
    }

    /// How many places for instances the tree has, taken or free.
    pub fn len_slots(&self) -> usize {
        self.slots.len()
    }

    /// Frees those of `ids` that are destroyed (live ones are left alone)
    /// and says how many. Their ids stop resolving, as with
    /// [`purge_destroyed`](Self::purge_destroyed): a long game frees what it
    /// destroyed this way once nothing holds it any more.
    pub fn purge(&mut self, ids: &[InstanceId]) -> usize {
        let mut purged = 0;
        for id in ids {
            let Some(slot) = self.slots.get_mut(id.index as usize) else { continue };
            if slot.generation != id.generation || !slot.data.as_ref().is_some_and(|d| d.destroyed) {
                continue;
            }
            for tag in slot.data.as_ref().map(|d| d.rare().tags.as_slice()).unwrap_or_default() {
                if let Some(set) = self.tag_index.get_mut(tag) {
                    set.remove(id);
                    self.tag_changes += 1;
                }
            }
            if let Some(count) = slot.data.as_ref().and_then(|d| self.kind_counts.get_mut(d.class as usize)) {
                *count = count.saturating_sub(1);
            }
            slot.data = None;
            slot.generation = slot.generation.wrapping_add(1);
            self.kinds[id.index as usize] = Kind::of(slot);
            self.free.push(id.index);
            purged += 1;
        }
        purged
    }

    /// Reads a property.
    pub fn get(&self, id: InstanceId, property: Property) -> Result<PropertyValue> {
        let data = self.data(id)?;
        if property == Property::Name {
            return Ok(PropertyValue::String(data.name.to_string()));
        }
        data.prop(property).cloned().ok_or(TreeError::NoSuchProperty { class: data.class, property })
    }

    /// Writes a property, recording a change only if the value differs.
    pub fn set(&mut self, id: InstanceId, property: Property, value: PropertyValue) -> Result<()> {
        let data = self.data_mut(id)?;
        let class = data.class;
        let wrong_type = |value: &PropertyValue| TreeError::WrongType {
            property,
            expected: property.expected_kind(),
            got: value.kind_name(),
        };
        if property == Property::OtherClass {
            self.renames += 1;
        }
        let data = self.data_mut(id)?;
        let changed = if property == Property::Name {
            match value {
                PropertyValue::String(v) => {
                    let renamed = data.name != v;
                    if renamed {
                        data.name = v.into();
                    }
                    if renamed {
                        let parent = data.parent;
                        self.children_renamed(parent);
                    }
                    renamed
                }
                other => return Err(wrong_type(&other)),
            }
        } else {
            let slot = prop_slot(class, property).ok_or(TreeError::NoSuchProperty { class, property })?;
            if !starting_props(class)[slot].same_kind(&value) {
                return Err(wrong_type(&value));
            }
            let value = match (property, value) {
                (
                    Property::Transparency
                    | Property::Reflectance
                    | Property::BackgroundTransparency
                    | Property::LightEmission
                    | Property::Opacity
                    | Property::FillTransparency
                    | Property::OutlineTransparency
                    | Property::TextTransparency,
                    PropertyValue::Number(t),
                ) => PropertyValue::Number(t.clamp(0.0, 1.0)),
                (Property::NumberValue, PropertyValue::Number(n)) if class == ClassKind::IntValue => {
                    PropertyValue::Number(n.round())
                }
                (Property::ClockTime, PropertyValue::Number(n)) => PropertyValue::Number(n.rem_euclid(24.0)),
                (
                    Property::HoldDuration
                    | Property::MaxActivationDistance
                    | Property::MaxDistance
                    | Property::Range
                    | Property::BlastRadius
                    | Property::BlastPressure
                    | Property::RespawnTime
                    | Property::Gravity
                    | Property::StreamingTargetRadius
                    | Property::StreamingMinRadius
                    | Property::MaxSpeed
                    | Property::Torque
                    | Property::TurnSpeed
                    | Property::CharacterWalkSpeed
                    | Property::CharacterJumpPower
                    | Property::FogStart
                    | Property::FogEnd
                    | Property::MaxForce
                    | Property::MaxVelocity
                    | Property::Responsiveness
                    | Property::Length
                    | Property::FreeLength
                    | Property::Stiffness
                    | Property::Damping
                    | Property::Thickness
                    | Property::BodyPower
                    | Property::BodyDamping
                    | Property::MotorMaxTorque
                    | Property::AngularSpeed
                    | Property::ServoMaxTorque
                    | Property::MaxTorque
                    | Property::StudsPerTileU
                    | Property::StudsPerTileV
                    | Property::PlaybackSpeed
                    | Property::Rate
                    | Property::EffectSize
                    | Property::Drag
                    | Property::Heat
                    | Property::BorderSizePixel
                    | Property::ScrollBarThickness
                    | Property::AspectRatio
                    | Property::Scale,
                    PropertyValue::Number(n),
                ) => PropertyValue::Number(n.max(0.0)),
                (Property::LayoutOrder | Property::ZIndex, PropertyValue::Number(n)) => {
                    PropertyValue::Number(n.round())
                }
                (Property::Throttle | Property::Steer, PropertyValue::Number(n)) => {
                    PropertyValue::Number(n.round().clamp(-1.0, 1.0))
                }
                (Property::ThrottleFloat | Property::SteerFloat, PropertyValue::Number(n)) => {
                    PropertyValue::Number(if n.is_nan() { 0.0 } else { n.clamp(-1.0, 1.0) })
                }
                (Property::FieldOfView, PropertyValue::Number(n)) => {
                    PropertyValue::Number(n.clamp(1.0, 120.0))
                }
                (Property::Angle, PropertyValue::Number(n)) => PropertyValue::Number(n.clamp(0.0, 180.0)),
                (_, v) => v,
            };
            data.store(slot, value)
        };
        if changed {
            let data = self.data_mut(id)?;
            data.revision = next_revision();
            if !matches!(property, Property::Position | Property::Orientation) {
                data.still = data.revision;
            }
            if property != Property::GuiPosition {
                data.look = data.revision;
            }
            if !property.paints_only() {
                data.shape = data.revision;
            }
            self.note_touched(id);
            self.changes.push(Change::PropertyChanged { id, property });
            match property {
                Property::Position | Property::Orientation => self.note_moved(id),
                Property::Size | Property::Shape | Property::Anchored => self.note_arranged(id),
                _ => {}
            }
            self.sync_vehicle_input(id, property)?;
        }
        Ok(())
    }

    /// A vehicle seat's whole-number `Throttle`/`Steer` and their `Float`
    /// versions say the same thing: setting one sets the other (the whole
    /// number is the float rounded).
    fn sync_vehicle_input(&mut self, id: InstanceId, property: Property) -> Result<()> {
        let (partner, whole) = match property {
            Property::Throttle => (Property::ThrottleFloat, true),
            Property::Steer => (Property::SteerFloat, true),
            Property::ThrottleFloat => (Property::Throttle, false),
            Property::SteerFloat => (Property::Steer, false),
            _ => return Ok(()),
        };
        let (Some(value), Some(other)) = (self.get_number(id, property), self.get_number(id, partner)) else {
            return Ok(());
        };
        // Only when they disagree, so 0.7 and 1 stay as they are.
        let (agree, want) =
            if whole { (other.round() == value, value) } else { (value.round() == other, value.round()) };
        if !agree {
            self.set(id, partner, PropertyValue::Number(want))?;
        }
        Ok(())
    }

    /// A number that changes every time one of `id`'s properties, attributes
    /// or tags does, so
    /// a mirror of the tree (like the renderer) can skip instances that
    /// haven't changed since it last looked.
    pub fn revision(&self, id: InstanceId) -> Result<u64> {
        Ok(self.data(id)?.revision)
    }

    /// [`revision`](Self::revision), left alone when only `Position` or
    /// `Orientation` changes.
    pub fn still_revision(&self, id: InstanceId) -> Result<u64> {
        Ok(self.data(id)?.still)
    }

    /// [`revision`](Self::revision), left alone when only a GUI object's
    /// `Position` changes.
    pub fn look_revision(&self, id: InstanceId) -> Result<u64> {
        Ok(self.data(id)?.look)
    }

    pub fn shape_revision(&self, id: InstanceId) -> Result<u64> {
        Ok(self.data(id)?.shape)
    }

    pub(crate) fn values(&self, id: InstanceId) -> Option<&Values> {
        self.data(id).ok().map(|data| &data.values)
    }

    pub(crate) fn rare(&self, id: InstanceId) -> Option<&SharedRare> {
        self.data(id).ok().map(|data| &data.rare)
    }

    /// `id` as it is now, to compare with later (see [`crate::Kept`]).
    pub fn keep(&self, id: InstanceId) -> Option<crate::Kept> {
        let data = self.data(id).ok()?;
        Some(crate::Kept::new(data.class, data.name.clone(), data.values.clone(), data.rare.clone()))
    }

    /// Notes that a local script (or, not `here`, one of the server's) is
    /// about to turn the joint `id`: by its C1 when `second`, else its C0.
    /// Only for the computer that is the server too. What a local script
    /// gives it is for this screen, and [`turned_here`](Self::turned_here).
    pub fn note_turn(&mut self, id: InstanceId, second: bool, here: bool) {
        let (pos, turn) = crate::kept::JOINT_HALVES[usize::from(second)];
        let noted =
            |rare: &Rare| rare.turned.as_ref().is_some_and(|t| t.shared[usize::from(second)].is_some());
        let Ok(data) = self.data(id) else { return };
        if noted(data.rare()) == here {
            return;
        }
        let shared = self.get_vec3(id, pos).zip(self.get_vec3(id, turn)).filter(|_| here);
        let Ok(data) = self.data_mut(id) else { return };
        data.rare.make().turned.get_or_insert_default().shared[usize::from(second)] = shared;
        data.revision = next_revision();
        data.still = data.revision;
        data.look = data.revision;
        data.shape = data.revision;
        self.note_touched(id);
    }

    /// The same for its `Transform`.
    pub fn note_transform(&mut self, id: InstanceId, here: bool) {
        let Ok(data) = self.data_mut(id) else { return };
        if data.rare().turned.as_ref().is_some_and(|t| t.transform) != here {
            data.rare.make().turned.get_or_insert_default().transform = here;
        }
    }

    /// Whether `id` is a joint whose `property` was last set by a local script
    /// on the computer that is the server too, and so isn't for the others.
    pub fn turned_here(&self, id: InstanceId, property: Property) -> bool {
        let Some(turned) = self.data(id).ok().and_then(|data| data.rare().turned.as_ref()) else {
            return false;
        };
        crate::kept::JOINT_HALVES
            .iter()
            .zip(&turned.shared)
            .any(|((pos, turn), shared)| shared.is_some() && (property == *pos || property == *turn))
    }

    /// What the others are to have where that is so.
    pub fn turned_for_others(&self, id: InstanceId) -> impl Iterator<Item = (Property, Vec3)> {
        let turned = self.data(id).ok().and_then(|data| data.rare().turned.as_ref());
        let shared = turned.map_or([None; 2], |t| t.shared);
        crate::kept::JOINT_HALVES
            .into_iter()
            .zip(shared)
            .filter_map(|((pos, turn), shared)| shared.map(|s| [(pos, s.0), (turn, s.1)]))
            .flatten()
    }

    /// Whether the same goes for its `Transform`.
    pub fn transformed_here(&self, id: InstanceId) -> bool {
        self.data(id).is_ok_and(|data| data.rare().turned.as_ref().is_some_and(|t| t.transform))
    }

    /// Every attribute on `id`, sorted by name.
    pub fn attributes(&self, id: InstanceId) -> Result<&crate::NamedValues> {
        Ok(&self.data(id)?.rare().attributes)
    }

    pub fn get_attribute(&self, id: InstanceId, name: &str) -> Result<Option<PropertyValue>> {
        Ok(self.attribute(id, name)?.cloned())
    }

    /// The same without a copy.
    pub fn attribute(&self, id: InstanceId, name: &str) -> Result<Option<&PropertyValue>> {
        Ok(self.data(id)?.rare().attributes.get(name))
    }

    /// Sets an attribute, or removes it with `None`. Links and enum values
    /// can't be attributes.
    pub fn set_attribute(&mut self, id: InstanceId, name: &str, value: Option<PropertyValue>) -> Result<()> {
        if let Some(v @ (PropertyValue::Ref(_) | PropertyValue::Enum(_))) = &value {
            return Err(TreeError::BadAttribute(v.kind_name()));
        }
        let data = self.data_mut(id)?;
        let changed = match value {
            Some(v) => data.rare.make().attributes.insert(name.to_owned(), v.clone()).as_ref() != Some(&v),
            None if data.rare().attributes.contains_key(name) => {
                data.rare.make().attributes.remove(name).is_some()
            }
            None => false,
        };
        if changed {
            let data = self.data_mut(id)?;
            data.revision = next_revision();
            data.still = data.revision;
            data.look = data.revision;
            data.shape = data.revision;
            self.note_touched(id);
            self.changes.push(Change::AttributeChanged { id, name: name.to_owned() });
        }
        Ok(())
    }

    /// Every kept property playlibre has no setting for (see
    /// [`set_extra`](Self::set_extra)), sorted by name.
    pub fn extras(&self, id: InstanceId) -> Result<&crate::NamedValues> {
        Ok(&self.data(id)?.rare().extras)
    }

    pub fn get_extra(&self, id: InstanceId, name: &str) -> Result<Option<PropertyValue>> {
        Ok(self.data(id)?.rare().extras.get(name).cloned())
    }

    /// A kept property that is on or off.
    pub fn extra_bool(&self, id: InstanceId, name: &str) -> Option<bool> {
        match self.data(id).ok()?.rare().extras.get(name)? {
            PropertyValue::Bool(on) => Some(*on),
            _ => None,
        }
    }

    /// A kept property that is a number, which may be infinite or NaN.
    pub fn extra_number(&self, id: InstanceId, name: &str) -> Option<f64> {
        match self.data(id).ok()?.rare().extras.get(name)? {
            PropertyValue::Number(n) => Some(*n),
            _ => None,
        }
    }

    /// [`extra_number`](Self::extra_number), unless it is infinite or NaN.
    pub fn extra_finite(&self, id: InstanceId, name: &str) -> Option<f64> {
        self.extra_number(id, name).filter(|n| n.is_finite())
    }

    /// A kept property that is text, borrowed.
    pub fn extra_text(&self, id: InstanceId, name: &str) -> Option<&str> {
        match self.data(id).ok()?.rare().extras.get(name)? {
            PropertyValue::String(text) => Some(text),
            _ => None,
        }
    }

    /// Keeps a property playlibre has no setting for, such as a dialog's
    /// prompt, by its script name; `None` forgets it. Enumeration items and
    /// brick colours are kept as their numbers.
    pub fn set_extra(&mut self, id: InstanceId, name: &str, value: Option<PropertyValue>) -> Result<()> {
        if name == STAND_IN {
            self.data_mut(id)?.stands_in = value.is_some();
        }
        let data = self.data_mut(id)?;
        let changed = match value {
            Some(v) if data.rare().extras.get(name) == Some(&v) => false,
            Some(v) => match data.rare.make().extras.get_mut(name) {
                Some(kept) => {
                    *kept = v;
                    true
                }
                None => {
                    data.rare.make().extras.insert(name.to_owned(), v);
                    true
                }
            },
            None if data.rare().extras.contains_key(name) => data.rare.make().extras.remove(name).is_some(),
            None => false,
        };
        if changed {
            data.revision = next_revision();
            data.still = data.revision;
            data.look = data.revision;
            data.shape = data.revision;
            let class = data.class;
            if name == "ClassName" {
                self.renames += 1;
            }
            self.note_touched(id);
            if name == "Value" && matches!(class, ClassKind::CFrameValue | ClassKind::BrickColorValue) {
                self.changes.push(Change::ValueChanged(id));
            }
            if name == STAND_IN {
                self.classes.renamed(id, class as usize);
                let at = id.index as usize;
                self.kinds[at] = Kind::of(&self.slots[at]);
            }
        }
        Ok(())
    }

    /// [`set_extra`](Self::set_extra) for what changes every frame by
    /// itself: nothing is told of it.
    pub fn set_extra_quietly(&mut self, id: InstanceId, name: &str, value: PropertyValue) -> Result<()> {
        let extras = &mut self.data_mut(id)?.rare.make().extras;
        match extras.get_mut(name) {
            Some(kept) => *kept = value,
            None => {
                extras.insert(name.to_owned(), value);
            }
        }
        Ok(())
    }

    /// A terrain's cells.
    pub fn voxels(&self, id: InstanceId) -> Result<&crate::voxels::Voxels> {
        Ok(self.data(id)?.voxels.as_deref().unwrap_or(&NO_VOXELS))
    }

    /// Changes a terrain's cells. Anything but a terrain is left alone.
    pub fn edit_voxels<R>(
        &mut self,
        id: InstanceId,
        edit: impl FnOnce(&mut crate::voxels::Voxels) -> R,
    ) -> Result<Option<R>> {
        let data = self.data_mut(id)?;
        if data.class != ClassKind::Terrain {
            return Ok(None);
        }
        let voxels = data.voxels.get_or_insert_default();
        let before = voxels.version();
        let out = edit(voxels);
        if voxels.version() != before {
            data.revision = next_revision();
            data.still = data.revision;
            data.look = data.revision;
            data.shape = data.revision;
            self.changes.push(Change::VoxelsChanged(id));
            self.note_touched(id);
        }
        Ok(Some(out))
    }

    /// The workspace's terrain, if it has one.
    pub fn terrain(&self) -> Option<InstanceId> {
        // Asked many times a step: a game without terrain (most of them)
        // needn't look through every child of a big workspace to find none.
        if self.kind_counts.get(ClassKind::Terrain as usize).is_none_or(|n| *n == 0) {
            return None;
        }
        self.find_first_child_of_class(self.workspace, ClassKind::Terrain).ok().flatten()
    }

    /// The workspace's terrain, made if there isn't one yet.
    pub fn terrain_or_make(&mut self) -> Result<InstanceId> {
        if let Some(t) = self.terrain() {
            return Ok(t);
        }
        let t = self.create(ClassKind::Terrain, "Terrain")?;
        self.set_parent(t, Some(self.workspace))?;
        Ok(t)
    }

    /// The tags on `id`, sorted.
    pub fn tags(&self, id: InstanceId) -> Result<&[String]> {
        Ok(&self.data(id)?.rare().tags)
    }

    pub fn has_tag(&self, id: InstanceId, tag: &str) -> Result<bool> {
        Ok(self.data(id)?.rare().tags.binary_search_by(|t| t.as_str().cmp(tag)).is_ok())
    }

    pub fn add_tag(&mut self, id: InstanceId, tag: &str) -> Result<()> {
        let data = self.data_mut(id)?;
        if let Err(at) = data.rare().tags.binary_search_by(|t| t.as_str().cmp(tag)) {
            data.rare.make().tags.insert(at, tag.to_owned());
            self.tag_index.entry(tag.to_owned()).or_default().insert(id);
            self.tag_changes += 1;
            let data = self.data_mut(id)?;
            data.revision = next_revision();
            data.still = data.revision;
            data.look = data.revision;
            data.shape = data.revision;
            self.note_touched(id);
            self.changes.push(Change::TagAdded { id, tag: tag.to_owned() });
            if self.is_descendant_of(id, self.root).unwrap_or(false) {
                self.changes.push(Change::TagHere { id, tag: tag.to_owned(), here: true });
            }
        }
        Ok(())
    }

    pub fn remove_tag(&mut self, id: InstanceId, tag: &str) -> Result<()> {
        let data = self.data_mut(id)?;
        if let Ok(at) = data.rare().tags.binary_search_by(|t| t.as_str().cmp(tag)) {
            data.rare.make().tags.remove(at);
            if let Some(set) = self.tag_index.get_mut(tag) {
                set.remove(&id);
            }
            self.tag_changes += 1;
            let data = self.data_mut(id)?;
            data.revision = next_revision();
            data.still = data.revision;
            data.look = data.revision;
            data.shape = data.revision;
            self.note_touched(id);
            self.changes.push(Change::TagRemoved { id, tag: tag.to_owned() });
            if self.is_descendant_of(id, self.root).unwrap_or(false) {
                self.changes.push(Change::TagHere { id, tag: tag.to_owned(), here: false });
            }
        }
        Ok(())
    }

    /// Every live instance in the game (under the root) with `tag`, in tree order.
    pub fn tagged(&self, tag: &str) -> Vec<InstanceId> {
        self.tagged_shared(tag).to_vec()
    }

    /// [`tagged`](Self::tagged), kept until a tagged instance comes, goes or moves.
    pub fn tagged_shared(&self, tag: &str) -> std::sync::Arc<[InstanceId]> {
        let stamp = self.tag_changes;
        if let Some((at, ids)) = self.tagged_cache.borrow_mut().get(tag)
            && *at == stamp
        {
            return ids.clone();
        }
        let ids: std::sync::Arc<[InstanceId]> = self.find_tagged(tag).into();
        let mut cache = self.tagged_cache.borrow_mut();
        if cache.len() > 256 {
            cache.clear();
        }
        cache.insert(tag.to_owned(), (stamp, ids.clone()));
        ids
    }

    fn find_tagged(&self, tag: &str) -> Vec<InstanceId> {
        let Some(set) = self.tag_index.get(tag) else { return Vec::new() };
        let mut found: Vec<(Vec<usize>, InstanceId)> = Vec::new();
        let mut places: foldhash::HashMap<InstanceId, usize> = Default::default();
        for &id in set {
            if !self.has_tag(id, tag).unwrap_or(false) || self.data(id).is_ok_and(|d| d.destroyed) {
                continue;
            }
            // Where it is in the tree: its place among its siblings, all the way up.
            let mut path = Vec::new();
            let mut at = id;
            let mut under_root = false;
            while let Ok(Some(parent)) = self.parent(at) {
                let place = match places.get(&at) {
                    Some(&p) => p,
                    None => {
                        let siblings = self.children(parent).unwrap_or_default();
                        for (i, s) in siblings.iter().enumerate() {
                            places.insert(*s, i);
                        }
                        places.get(&at).copied().unwrap_or(usize::MAX)
                    }
                };
                path.push(place);
                if parent == self.root {
                    under_root = true;
                    break;
                }
                at = parent;
            }
            if under_root {
                path.reverse();
                found.push((path, id));
            }
        }
        found.sort();
        found.into_iter().map(|(_, id)| id).collect()
    }

    /// A property's value, borrowed (no copy). `Name` isn't stored here.
    #[inline]
    pub fn peek(&self, id: InstanceId, property: Property) -> Option<&PropertyValue> {
        self.data(id).ok()?.prop(property)
    }

    /// Position and Orientation together.
    #[inline]
    pub fn pose(&self, id: InstanceId) -> Option<(Vec3, Vec3)> {
        let data = self.data(id).ok()?;
        match (data.prop(Property::Position)?, data.prop(Property::Orientation)?) {
            (PropertyValue::Vec3(p), PropertyValue::Vec3(o)) => Some((*p, *o)),
            _ => None,
        }
    }

    /// Which way a part (or an attachment, in its part) is turned.
    #[inline]
    pub fn turn(&self, id: InstanceId) -> Rotation {
        Rotation::from_orientation(self.get_vec3(id, Property::Orientation).unwrap_or_default())
    }

    /// Where a part (or an attachment, in its part) is and which way it is turned.
    #[inline]
    pub fn part_cframe(&self, id: InstanceId) -> Option<CFrame> {
        Some(CFrame::new(self.get_vec3(id, Property::Position)?, self.turn(id)))
    }

    /// A part's shape: a block, unless it says otherwise.
    #[inline]
    pub fn part_shape(&self, id: InstanceId) -> PartShape {
        match self.get_enum(id, Property::Shape) {
            Some(EnumValue::Shape(shape)) => shape,
            _ => PartShape::Block,
        }
    }

    /// [`revision`](Self::revision), [`still_revision`](Self::still_revision)
    /// and [`pose`](Self::pose) with one look at the instance.
    #[inline]
    pub fn moved_to(&self, id: InstanceId) -> Option<(u64, u64, Option<PosAndTurn>)> {
        let data = self.data(id).ok()?;
        let pose = match (data.prop(Property::Position), data.prop(Property::Orientation)) {
            (Some(PropertyValue::Vec3(p)), Some(PropertyValue::Vec3(o))) => Some((*p, *o)),
            _ => None,
        };
        Some((data.revision, data.still, pose))
    }

    /// Sets Position and Orientation together, as two [`set`](Self::set)s would.
    pub fn set_pose(&mut self, id: InstanceId, pos: Vec3, orientation: Vec3) -> Result<()> {
        let data = self.data_mut(id)?;
        let class = data.class;
        let mut changed = [false; 2];
        for (at, (property, v)) in
            [(Property::Position, pos), (Property::Orientation, orientation)].into_iter().enumerate()
        {
            let slot = prop_slot(class, property).ok_or(TreeError::NoSuchProperty { class, property })?;
            let start = &starting_props(class)[slot];
            if !matches!(start, PropertyValue::Vec3(_)) {
                return Err(TreeError::WrongType { property, expected: "Vec3", got: start.kind_name() });
            }
            changed[at] = data.values.store_vec3(slot, v, start);
        }
        if changed == [false; 2] {
            return Ok(());
        }
        data.revision = next_revision();
        data.look = data.revision;
        data.shape = data.revision;
        self.note_touched(id);
        self.note_moved(id);
        if changed[0] {
            self.changes.push(Change::PropertyChanged { id, property: Property::Position });
        }
        if changed[1] {
            self.changes.push(Change::PropertyChanged { id, property: Property::Orientation });
        }
        Ok(())
    }

    /// A string property, borrowed.
    #[inline]
    pub fn get_str(&self, id: InstanceId, property: Property) -> Option<&str> {
        match self.peek(id, property)? {
            PropertyValue::String(v) => Some(v.as_str()),
            _ => None,
        }
    }

    /// Typed read of a `Vec3` property.
    #[inline]
    pub fn get_vec3(&self, id: InstanceId, property: Property) -> Option<Vec3> {
        match self.peek(id, property)? {
            PropertyValue::Vec3(v) => Some(*v),
            _ => None,
        }
    }

    /// Typed read of a 2D vector property.
    #[inline]
    pub fn get_vec2(&self, id: InstanceId, property: Property) -> Option<crate::Vec2> {
        match self.peek(id, property)? {
            PropertyValue::Vec2(v) => Some(*v),
            _ => None,
        }
    }

    /// Typed read of a number property.
    #[inline]
    pub fn get_number(&self, id: InstanceId, property: Property) -> Option<f64> {
        match self.peek(id, property)? {
            PropertyValue::Number(v) => Some(*v),
            _ => None,
        }
    }

    /// Typed read of a bool property.
    #[inline]
    pub fn get_bool(&self, id: InstanceId, property: Property) -> Option<bool> {
        match self.peek(id, property)? {
            PropertyValue::Bool(v) => Some(*v),
            _ => None,
        }
    }

    /// Typed read of a colour property.
    #[inline]
    pub fn get_color(&self, id: InstanceId, property: Property) -> Option<Color3> {
        match self.peek(id, property)? {
            PropertyValue::Color3(v) => Some(*v),
            _ => None,
        }
    }

    /// Typed read of an enum property.
    #[inline]
    pub fn get_enum(&self, id: InstanceId, property: Property) -> Option<EnumValue> {
        match self.peek(id, property)? {
            PropertyValue::Enum(v) => Some(*v),
            _ => None,
        }
    }

    /// Typed read of a link property.
    #[inline]
    pub fn get_ref(&self, id: InstanceId, property: Property) -> Option<InstanceId> {
        match self.peek(id, property)? {
            PropertyValue::Ref(v) => *v,
            _ => None,
        }
    }

    /// Typed read of a string property.
    pub fn get_string(&self, id: InstanceId, property: Property) -> Option<String> {
        match self.peek(id, property)? {
            PropertyValue::String(v) => Some(v.clone()),
            _ => None,
        }
    }

    /// Deep-copies `id` and its descendants. The copy is unparented. Links
    /// between instances inside the copy point at their copies, so a cloned
    /// model's welds hold the cloned parts.
    pub fn clone_subtree(&mut self, id: InstanceId) -> Result<InstanceId> {
        let mut copies = foldhash::HashMap::default();
        let new_id = self.clone_inner(id, &mut copies)?;
        for &copy in copies.values() {
            let data = self.data_mut(copy)?;
            let moved = |v: &PropertyValue| match v {
                PropertyValue::Ref(Some(target)) => copies.get(target).copied(),
                _ => None,
            };
            if data.values.list().iter().any(|v| moved(v).is_some()) {
                for value in data.values.list_mut() {
                    if let Some(copy) = moved(value) {
                        *value = PropertyValue::Ref(Some(copy));
                    }
                }
            }
        }
        Ok(new_id)
    }

    /// Whether `id` is copied by [`Self::clone_subtree`] (a script can set
    /// `Archivable` off).
    pub fn archivable(&self, id: InstanceId) -> bool {
        self.extra_bool(id, "Archivable") != Some(false)
    }

    fn clone_inner(
        &mut self,
        id: InstanceId,
        copies: &mut foldhash::HashMap<InstanceId, InstanceId>,
    ) -> Result<InstanceId> {
        let (new_id, children) = self.clone_one(id, copies)?;
        let mut stack = vec![(new_id, children.into_iter())];
        while let Some((copy, children)) = stack.last_mut() {
            let copy = *copy;
            match children.next() {
                Some(child) => {
                    if self.data(child)?.destroyed || !self.archivable(child) {
                        continue;
                    }
                    let (child_copy, grandchildren) = self.clone_one(child, copies)?;
                    stack.push((child_copy, grandchildren.into_iter()));
                }
                None => {
                    stack.pop();
                    if let Some(&(parent, _)) = stack.last() {
                        self.set_parent(copy, Some(parent))?;
                    }
                }
            }
        }
        Ok(new_id)
    }

    fn clone_one(
        &mut self,
        id: InstanceId,
        copies: &mut foldhash::HashMap<InstanceId, InstanceId>,
    ) -> Result<(InstanceId, Vec<InstanceId>)> {
        let source = self.data(id)?;
        if !source.class.is_creatable() {
            return Err(TreeError::NotCreatable(source.class));
        }
        let mut copy = source.clone();
        let children = std::mem::take(&mut copy.children);
        copy.parent = None;
        copy.parent_locked = false;
        copy.destroyed = false;
        // The logs know the copy under its own id, not yet in any of them.
        copy.logged = [u64::MAX; 3];
        let new_id = self.alloc(copy);
        copies.insert(id, new_id);
        self.changes.push(Change::Created(new_id));
        Ok((new_id, children))
    }

    /// Everything under the workspace, in tree order (cached while nothing
    /// is reparented or destroyed).
    pub fn workspace_descendants(&self) -> Vec<InstanceId> {
        let mut cache = self.class_cache.borrow_mut();
        self.refresh_class_cache(&mut cache);
        cache.all.clone()
    }

    fn refresh_class_cache(&self, cache: &mut ClassCache) {
        self.refresh_cache(cache, self.workspace, self.structure);
    }

    fn refresh_cache(&self, cache: &mut ClassCache, ancestor: InstanceId, structure: u64) {
        if cache.structure != Some(structure) {
            cache.all.clear();
            let mut stack: Vec<InstanceId> =
                self.data(ancestor).map(|d| d.children.iter().rev().copied().collect()).unwrap_or_default();
            while let Some(next) = stack.pop() {
                if let Ok(data) = self.data(next) {
                    cache.all.push(next);
                    stack.extend(data.children.iter().rev().copied());
                }
            }
            cache.structure = Some(structure);
        }
    }

    /// All live instances that are, or inherit from, `class` under `ancestor`,
    /// in tree order. Under the workspace or the whole game they come from an
    /// index instead of a walk, in the order they came in, which is tree
    /// order unless something was moved within. Under a service the walk is
    /// kept until one of the class comes, goes or moves in the game.
    /// [`descendants_of_class`](Self::descendants_of_class) into `out`, which
    /// keeps its room from call to call.
    pub fn descendants_of_class_into(
        &self,
        ancestor: InstanceId,
        class: ClassKind,
        out: &mut Vec<InstanceId>,
    ) {
        out.clear();
        if ancestor == self.workspace || ancestor == self.root || self.services.contains(&ancestor) {
            out.extend_from_slice(&self.descendants_of_class(ancestor, class));
            return;
        }
        let _ = self.visit_descendants(ancestor, |id| {
            if self.class(id).is_ok_and(|c| c.is_a(class)) {
                out.push(id);
            }
        });
    }

    pub fn descendants_of_class(&self, ancestor: InstanceId, class: ClassKind) -> Vec<InstanceId> {
        let indexed = if ancestor == self.workspace {
            Some((&self.class_cache, false))
        } else if ancestor == self.root {
            Some((&self.root_cache, true))
        } else {
            None
        };
        if let Some((cell, game)) = indexed {
            let index = &self.classes;
            let mut cache = cell.borrow_mut();
            let ClassCache { fits, kept, .. } = &mut *cache;
            let fits = numbers_of(fits, class);
            // None of the class anywhere: nothing to look through.
            if !fits.iter().any(|c| self.kind_counts.get(*c as usize).is_some_and(|n| *n > 0)) {
                return Vec::new();
            }
            let stamp = index.stamp(fits, game);
            if let Some((at, found)) = kept.get(&class)
                && *at == stamp
            {
                return found.clone();
            }
            let found = index.gather(fits, game);
            kept.insert(class, (stamp, found.clone()));
            return found;
        }
        let walk = || {
            let mut found = Vec::new();
            let _ = self.visit_descendants(ancestor, |id| {
                if self.class(id).is_ok_and(|c| c.is_a(class)) {
                    found.push(id);
                }
            });
            found
        };
        if !self.services.contains(&ancestor) {
            return walk();
        }
        let mut cache = self.root_cache.borrow_mut();
        let ClassCache { fits, in_services, .. } = &mut *cache;
        let stamp = self.classes.stamp(numbers_of(fits, class), true);
        let (at, kept) = in_services.entry((ancestor, class)).or_insert_with(|| (stamp, walk()));
        if *at != stamp {
            (*at, *kept) = (stamp, walk());
        }
        kept.clone()
    }

    /// The instances of `class` in the game that stand in for the class named
    /// `name` (their [`STAND_IN`] extra), in the order they came in. Kept
    /// until one of `class` comes, goes, moves in the game or stands in for
    /// something else, so asking every frame costs next to nothing.
    pub fn stand_ins(&self, class: ClassKind, name: &str) -> Vec<InstanceId> {
        let mut cache = self.root_cache.borrow_mut();
        let ClassCache { fits, stand_ins, .. } = &mut *cache;
        let fits = numbers_of(fits, class);
        let stamp = self.classes.stamp(fits, true);
        let (at, kept) = stand_ins.entry(class).or_insert_with(|| (stamp, Vec::new()));
        if *at != stamp {
            *at = stamp;
            kept.clear();
        }
        if let Some((_, found)) = kept.iter().find(|(n, _)| n == name) {
            return found.clone();
        }
        let mut found = self.classes.gather(fits, true);
        found.retain(|id| {
            self.extras(*id)
                .is_ok_and(|e| matches!(e.get(STAND_IN), Some(PropertyValue::String(s)) if s == name))
        });
        kept.push((name.to_owned(), found.clone()));
        found
    }

    /// The game's instances of `class` that `fits`, kept under `key` until
    /// one of the class comes or goes or is given another class's name:
    /// `fits` may only look at those.
    pub fn kept_list(
        &self,
        key: &'static str,
        class: ClassKind,
        fits: impl Fn(&Self, InstanceId) -> bool,
    ) -> Vec<InstanceId> {
        let kinds: Vec<u16> = ClassKind::ALL.iter().filter(|c| c.is_a(class)).map(|c| *c as u16).collect();
        let stamp = (self.classes.stamp(&kinds, true), self.renames);
        if let Some((at, list)) = self.lists.borrow_mut().get(key)
            && *at == stamp
        {
            return list.clone();
        }
        let list: Vec<InstanceId> =
            self.descendants_of_class(self.root, class).into_iter().filter(|id| fits(self, *id)).collect();
        self.lists.borrow_mut().insert(key, (stamp, list.clone()));
        list
    }

    /// Whether `id` already waits unread in log `log`; if not, notes where
    /// it goes in (at `at`).
    #[inline]
    fn logged(&mut self, log: usize, id: InstanceId, base: usize, at: usize) -> bool {
        let read = self.read_up_to[log].get();
        let Ok(data) = self.data_mut(id) else { return false };
        let last = data.logged[log];
        if last != u64::MAX && last >= base as u64 && last >= read as u64 {
            return true;
        }
        data.logged[log] = at as u64;
        false
    }

    fn note_touched(&mut self, id: InstanceId) {
        // A long log drops its older half, as the moved log does.
        if self.touched.len() >= 1 << 18 {
            let dropped = 1 << 17;
            self.touched.drain(..dropped);
            self.touched_base += dropped;
        }
        let (base, at) = (self.touched_base, self.touched_base + self.touched.len());
        if !self.logged(1, id, base, at) {
            self.touched.push(id);
        }
    }

    /// The log of instances whose properties, attributes or tags changed (a
    /// mirror like the renderer copies only those): its epoch and the
    /// entries from `from` on. The epoch comes back different from
    /// [`touched_epoch`](Self::touched_epoch) when those entries are gone,
    /// so everything must be looked at again.
    pub fn touched_since(&self, from: usize) -> (u64, &[InstanceId]) {
        self.read_up_to[1].raise(self.touched_base + self.touched.len());
        match from.checked_sub(self.touched_base).and_then(|at| self.touched.get(at..)) {
            Some(entries) => (self.epoch.0, entries),
            None => (self.epoch.0 + 1, &[]),
        }
    }

    /// A copy whose logs count as this tree's own, for a reader that goes
    /// through the copy (on another thread) and then follows this one.
    pub fn clone_to_follow(&self) -> Self {
        Self { epoch: Epoch(self.epoch.0), ..self.clone() }
    }

    pub fn touched_epoch(&self) -> u64 {
        self.epoch.0
    }

    /// How long the touched log is now (where to read from next time).
    pub fn touched_len(&self) -> usize {
        let len = self.touched_base + self.touched.len();
        self.read_up_to[1].raise(len);
        len
    }

    /// A number that changes whenever something in the workspace is
    /// reparented or destroyed, or moves in or out of it.
    pub fn workspace_structure(&self) -> u64 {
        self.structure
    }

    /// A number that stays the same as long as `id` has the same
    /// descendants in the same order, whatever happens elsewhere in the
    /// game. Asking starts watching it; see [`Self::watched_descendants`].
    pub fn watch_descendants(&self, id: InstanceId) -> u64 {
        let mut watched = self.watched.borrow_mut();
        if watched.len() >= MOST_WATCHED && !watched.contains_key(&id) {
            watched.clear();
        }
        // (Never given out before, in this tree or another.)
        *watched.entry(id).or_insert_with(next_revision)
    }

    /// That number, if someone is watching `id`'s descendants already.
    pub fn watched_descendants(&self, id: InstanceId) -> Option<u64> {
        self.watched.borrow_mut().get(&id).copied()
    }

    /// Something came or went right under `parent`.
    fn note_under(&mut self, parent: Option<InstanceId>) {
        let watched = self.watched.0.get_mut().unwrap_or_else(std::sync::PoisonError::into_inner);
        if watched.is_empty() {
            return;
        }
        let mut at = parent;
        while let Some(id) = at {
            if let Some(stamp) = watched.get_mut(&id) {
                *stamp = next_revision();
            }
            at = self
                .slots
                .get(id.index as usize)
                .filter(|slot| slot.generation == id.generation)
                .and_then(|slot| slot.data.as_ref()?.parent);
        }
    }

    /// A number that changes whenever anything is reparented or destroyed.
    pub fn game_structure(&self) -> u64 {
        self.structure_all
    }

    fn note_moved(&mut self, id: InstanceId) {
        // A long log drops its older half. Readers that keep up (every
        // frame) never notice; one that fell further behind starts over.
        // (Starting the whole log over used to make every index rebuild
        // from scratch every few seconds in a busy game.)
        if self.moved.len() >= 1 << 18 {
            let dropped = 1 << 17;
            self.moved.drain(..dropped);
            self.moved_base += dropped;
        }
        let (base, at) = (self.moved_base, self.moved_base + self.moved.len());
        if !self.logged(0, id, base, at) {
            self.moved.push(id);
        }
    }

    /// Notes in both logs what did more than change where it is.
    fn note_arranged(&mut self, id: InstanceId) {
        self.note_moved(id);
        if self.arranged.len() >= 1 << 18 {
            let dropped = 1 << 17;
            self.arranged.drain(..dropped);
            self.arranged_base += dropped;
        }
        let (base, at) = (self.arranged_base, self.arranged_base + self.arranged.len());
        if !self.logged(2, id, base, at) {
            self.arranged.push(id);
        }
    }

    pub fn with_part_index<R>(&self, f: impl FnOnce(&crate::geometry::PartIndex) -> R) -> R {
        let mut index = self.part_index.borrow_mut();
        index.refresh(self);
        f(&index)
    }

    /// [`PartIndex::visit_ray`] over the workspace's parts.
    pub fn visit_ray(&self, origin: Vec3, dir: Vec3, reach: f32, visit: impl FnMut(InstanceId, f32) -> bool) {
        let mut index = self.part_index.borrow_mut();
        index.refresh(self);
        index.visit_ray_close(origin, dir, reach, visit);
    }

    /// The parts of the workspace that might be in the box from `lo` to `hi`.
    pub fn parts_near_box(&self, lo: Vec3, hi: Vec3) -> Vec<InstanceId> {
        let mut index = self.part_index.borrow_mut();
        index.refresh(self);
        index.near_box(lo, hi)
    }

    /// [`find_path`](crate::pathfind::find_path) among everything but
    /// characters, on the world's navmesh.
    pub fn find_path(
        &self,
        start: Vec3,
        goal: Vec3,
        agent: crate::pathfind::Agent,
    ) -> Option<Vec<crate::pathfind::Waypoint>> {
        self.nav.borrow_mut().find_path(self, &|lo, hi| self.parts_near_box(lo, hi), start, goal, agent)
    }

    /// [`find_path`](Self::find_path) with an index of the workspace's parts
    /// that is already up to date.
    pub fn find_path_in(
        &self,
        index: &crate::geometry::PartIndex,
        start: Vec3,
        goal: Vec3,
        agent: crate::pathfind::Agent,
    ) -> Option<Vec<crate::pathfind::Waypoint>> {
        self.nav.borrow_mut().find_path(self, &|lo, hi| index.near_box(lo, hi), start, goal, agent)
    }

    /// How many navmesh tiles are baked.
    pub fn nav_tiles(&self) -> usize {
        self.nav.borrow_mut().tiles()
    }

    /// The log of instances that may have moved: its epoch and the entries
    /// from `from` on. The epoch comes back different from
    /// [`moved_epoch`](Self::moved_epoch) when those entries are gone, so
    /// everything must be looked at again.
    #[inline]
    pub fn moved_since(&self, from: usize) -> (u64, &[InstanceId]) {
        self.read_up_to[0].raise(self.moved_base + self.moved.len());
        match from.checked_sub(self.moved_base).and_then(|at| self.moved.get(at..)) {
            Some(entries) => (self.epoch.0, entries),
            // What it wanted was dropped (or it read another tree): start over.
            None => (self.epoch.0 + 1, &[]),
        }
    }

    /// The moved log's epoch now, to compare [`moved_since`](Self::moved_since)'s with.
    #[inline]
    pub fn moved_epoch(&self) -> u64 {
        self.epoch.0
    }

    #[inline]
    pub fn moved_end(&self) -> usize {
        self.moved_base + self.moved.len()
    }

    /// How long the moved log is now (where to read from next time).
    #[inline]
    pub fn moved_len(&self) -> usize {
        let len = self.moved_base + self.moved.len();
        self.read_up_to[0].raise(len);
        len
    }

    /// The part of the moved log that matters to whoever only keeps what is
    /// in the world, not where: instances made, resized, reparented,
    /// destroyed, (un)anchored or given another shape, but not those that
    /// only went somewhere else (in many games thousands do each frame).
    /// Read as [`moved_since`](Self::moved_since) is.
    #[inline]
    pub fn arranged_since(&self, from: usize) -> (u64, &[InstanceId]) {
        self.read_up_to[2].raise(self.arranged_base + self.arranged.len());
        match from.checked_sub(self.arranged_base).and_then(|at| self.arranged.get(at..)) {
            Some(entries) => (self.epoch.0, entries),
            None => (self.epoch.0 + 1, &[]),
        }
    }

    #[inline]
    pub fn arranged_epoch(&self) -> u64 {
        self.epoch.0
    }

    /// How long the arranged log is now (where to read from next time).
    #[inline]
    pub fn arranged_len(&self) -> usize {
        let len = self.arranged_base + self.arranged.len();
        self.read_up_to[2].raise(len);
        len
    }

    /// Convenience for renaming.
    pub fn set_name(&mut self, id: InstanceId, name: impl Into<String>) -> Result<()> {
        self.set(id, Property::Name, PropertyValue::String(name.into()))
    }
    /// What changed since the changes were last taken.
    pub fn changes(&self) -> &[Change] {
        &self.changes
    }

    /// Takes every change recorded since the last call.
    pub fn drain_changes(&mut self) -> Vec<Change> {
        self.changes_taken += self.changes.len() as u64;
        std::mem::take(&mut self.changes)
    }

    /// How many changes were ever taken with [`take_changes`](Self::take_changes)
    /// or [`drain_changes`](Self::drain_changes).
    pub fn changes_taken(&self) -> u64 {
        self.changes_taken
    }

    /// How many changes were ever recorded.
    pub fn changes_made(&self) -> u64 {
        self.changes_taken + self.changes.len() as u64
    }

    /// Moves every change recorded since the last call into `into` (emptied
    /// first), keeping both buffers' room.
    pub fn take_changes(&mut self, into: &mut Vec<Change>) {
        if into.capacity() > 1 << 14 {
            *into = Vec::new();
        }
        into.clear();
        self.changes_taken += self.changes.len() as u64;
        std::mem::swap(&mut self.changes, into);
    }

    /// Forgets every change recorded since the last call.
    pub fn clear_changes(&mut self) {
        self.changes_taken += self.changes.len() as u64;
        self.changes.clear();
    }

    /// Runs `edit` without recording the changes it makes.
    pub fn without_changes(&mut self, edit: impl FnOnce(&mut Self)) {
        let kept = self.changes.len();
        edit(self);
        self.changes.truncate(kept);
    }

    /// Number of live slots (destroyed but unpurged instances included).
    pub fn len(&self) -> usize {
        self.held()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {

    use super::*;

    fn part(tree: &mut InstanceTree, name: &str) -> InstanceId {
        tree.create(ClassKind::Part, name).unwrap()
    }

    #[test]
    fn the_arranged_log_leaves_out_what_only_moves() {
        let mut tree = InstanceTree::new();
        let part = tree.create(ClassKind::Part, "Part").unwrap();
        let ws = tree.workspace();
        let mut logged = |change: &mut dyn FnMut(&mut InstanceTree)| {
            let (moved, arranged) = (tree.moved_len(), tree.arranged_len());
            change(&mut tree);
            let has = |log: &[InstanceId]| log.contains(&part);
            (has(tree.moved_since(moved).1), has(tree.arranged_since(arranged).1))
        };
        let v = PropertyValue::Vec3(Vec3::new(1.0, 2.0, 3.0));
        assert_eq!(logged(&mut |t| t.set_parent(part, Some(ws)).unwrap()), (true, true));
        assert_eq!(logged(&mut |t| t.set(part, Property::Position, v.clone()).unwrap()), (true, false));
        assert_eq!(logged(&mut |t| t.set(part, Property::Orientation, v.clone()).unwrap()), (true, false));
        let still = Vec3::ZERO;
        assert_eq!(logged(&mut |t| t.set_pose(part, still, still).unwrap()), (true, false));
        assert_eq!(logged(&mut |t| t.set(part, Property::Size, v.clone()).unwrap()), (true, true));
        let held = PropertyValue::Bool(true);
        assert_eq!(logged(&mut |t| t.set(part, Property::Anchored, held.clone()).unwrap()), (true, true));
        assert_eq!(logged(&mut |t| t.destroy(part).unwrap()), (true, true));
    }

    #[test]
    fn kept_lists_follow_what_comes_goes_and_is_renamed() {
        let mut tree = InstanceTree::new();
        let named = |t: &InstanceTree, id| {
            t.extras(id).is_ok_and(
                |e| matches!(e.get("ClassName"), Some(PropertyValue::String(s)) if s == "VideoFrame"),
            )
        };
        let list = |t: &InstanceTree| t.kept_list("video", ClassKind::Frame, named);
        assert!(list(&tree).is_empty());
        let a = tree.create(ClassKind::Frame, "a").unwrap();
        tree.set_parent(a, Some(tree.workspace())).unwrap();
        assert!(list(&tree).is_empty());
        tree.set_extra(a, "ClassName", Some(PropertyValue::String("VideoFrame".into()))).unwrap();
        assert_eq!(list(&tree), vec![a]);
        assert_eq!(list(&tree), vec![a]);
        tree.set_parent(a, None).unwrap();
        assert!(list(&tree).is_empty());
    }

    #[test]
    fn new_tree_has_locked_root_and_workspace() {
        let mut tree = InstanceTree::new();
        let (root, ws) = (tree.root(), tree.workspace());
        assert_eq!(tree.class(root).unwrap(), ClassKind::DataModel);
        assert_eq!(tree.parent(ws).unwrap(), Some(root));
        assert_eq!(tree.children(root).unwrap()[0], ws);
        let players = tree.service(ClassKind::Players).unwrap();
        assert_eq!(tree.class(players).unwrap(), ClassKind::Players);
        assert_eq!(tree.destroy(players), Err(TreeError::ParentLocked(players)));
        assert_eq!(tree.set_parent(ws, None), Err(TreeError::ParentLocked(ws)));
        assert_eq!(tree.destroy(root), Err(TreeError::ParentLocked(root)));
        assert!(tree.drain_changes().is_empty());
    }

    #[test]
    fn singletons_are_not_creatable() {
        let mut tree = InstanceTree::new();
        assert_eq!(
            tree.create(ClassKind::Workspace, "w"),
            Err(TreeError::NotCreatable(ClassKind::Workspace))
        );
    }

    #[test]
    fn parenting_and_lookup() {
        let mut tree = InstanceTree::new();
        let ws = tree.workspace();
        let folder = tree.create(ClassKind::Folder, "Stuff").unwrap();
        let a = part(&mut tree, "A");
        let b = part(&mut tree, "B");
        tree.set_parent(folder, Some(ws)).unwrap();
        tree.set_parent(a, Some(folder)).unwrap();
        tree.set_parent(b, Some(folder)).unwrap();

        assert_eq!(tree.children(folder).unwrap(), &[a, b]);
        assert_eq!(tree.find_first_child(folder, "B").unwrap(), Some(b));
        assert_eq!(tree.find_first_child(folder, "C").unwrap(), None);
        assert_eq!(tree.find_first_child_of_class(ws, ClassKind::Folder).unwrap(), Some(folder));
        assert_eq!(tree.descendants(ws).unwrap(), vec![folder, a, b]);
        assert!(tree.is_descendant_of(a, ws).unwrap());
        assert!(!tree.is_descendant_of(ws, a).unwrap());

        // Moving keeps child lists consistent.
        tree.set_parent(a, Some(ws)).unwrap();
        assert_eq!(tree.children(folder).unwrap(), &[b]);
        assert_eq!(tree.children(ws).unwrap(), &[folder, a]);
    }

    #[test]
    fn class_lookup_among_many_workspace_children() {
        let mut tree = InstanceTree::new();
        let ws = tree.workspace();
        let walk = |tree: &InstanceTree, class: ClassKind| {
            tree.children(ws).unwrap().iter().copied().find(|c| tree.class(*c).is_ok_and(|k| k.is_a(class)))
        };
        for n in 0..40 {
            let p = part(&mut tree, &format!("P{n}"));
            tree.set_parent(p, Some(ws)).unwrap();
        }
        assert_eq!(tree.find_first_child_of_class(ws, ClassKind::Camera).unwrap(), None);
        let folder = tree.create(ClassKind::Folder, "F").unwrap();
        tree.set_parent(folder, Some(ws)).unwrap();
        let inner = tree.create(ClassKind::Camera, "Inner").unwrap();
        tree.set_parent(inner, Some(folder)).unwrap();
        assert_eq!(tree.find_first_child_of_class(ws, ClassKind::Camera).unwrap(), None);
        let second = tree.create(ClassKind::Camera, "B").unwrap();
        tree.set_parent(second, Some(ws)).unwrap();
        assert_eq!(tree.find_first_child_of_class(ws, ClassKind::Camera).unwrap(), Some(second));
        let first = tree.create(ClassKind::Camera, "A").unwrap();
        tree.set_parent(first, Some(ws)).unwrap();
        tree.set_parent(second, None).unwrap();
        tree.set_parent(second, Some(ws)).unwrap();
        for class in
            [ClassKind::Camera, ClassKind::Folder, ClassKind::Part, ClassKind::Model, ClassKind::Terrain]
        {
            assert_eq!(tree.find_first_child_of_class(ws, class).unwrap(), walk(&tree, class), "{class:?}");
        }
        tree.set_parent(first, None).unwrap();
        assert_eq!(tree.find_first_child_of_class(ws, ClassKind::Camera).unwrap(), Some(second));
    }
    #[test]
    fn cycles_are_rejected() {
        let mut tree = InstanceTree::new();
        let outer = tree.create(ClassKind::Folder, "Outer").unwrap();
        let inner = tree.create(ClassKind::Folder, "Inner").unwrap();
        tree.set_parent(inner, Some(outer)).unwrap();
        assert_eq!(
            tree.set_parent(outer, Some(inner)),
            Err(TreeError::WouldCycle { child: outer, parent: inner })
        );
        assert_eq!(
            tree.set_parent(outer, Some(outer)),
            Err(TreeError::WouldCycle { child: outer, parent: outer })
        );
    }

    #[test]
    fn class_lookups_follow_parts_coming_and_going() {
        let mut tree = InstanceTree::new();
        let ws = tree.workspace();
        let count = |t: &InstanceTree, c| t.descendants_of_class(ws, c).len();
        assert_eq!(count(&tree, ClassKind::Part), 0);
        let a = tree.create(ClassKind::Part, "A").unwrap();
        tree.set_parent(a, Some(ws)).unwrap();
        let weld = tree.create(ClassKind::WeldConstraint, "W").unwrap();
        tree.set_parent(weld, Some(ws)).unwrap();
        assert_eq!(count(&tree, ClassKind::Part), 1);
        assert_eq!(count(&tree, ClassKind::WeldConstraint), 1);
        // A model built outside, then moved in with its parts.
        let model = tree.create(ClassKind::Model, "M").unwrap();
        let b = tree.create(ClassKind::Part, "B").unwrap();
        tree.set_parent(b, Some(model)).unwrap();
        assert_eq!(count(&tree, ClassKind::Part), 1);
        tree.set_parent(model, Some(ws)).unwrap();
        assert_eq!(tree.descendants_of_class(ws, ClassKind::Part), vec![a, b]);
        // The weld list still holds; a part leaving changes the part list.
        assert_eq!(count(&tree, ClassKind::WeldConstraint), 1);
        tree.destroy(a).unwrap();
        assert_eq!(tree.descendants_of_class(ws, ClassKind::Part), vec![b]);
        tree.set_parent(model, None).unwrap();
        assert_eq!(count(&tree, ClassKind::Part), 0);
        assert_eq!(count(&tree, ClassKind::WeldConstraint), 1);
        tree.destroy(weld).unwrap();
        assert_eq!(count(&tree, ClassKind::WeldConstraint), 0);
    }

    #[test]
    fn class_lookups_follow_moves_between_the_workspace_and_storage() {
        let mut tree = InstanceTree::new();
        let (ws, root) = (tree.workspace(), tree.root());
        let storage = tree.service(ClassKind::ReplicatedStorage).unwrap();
        let model = tree.create(ClassKind::Model, "M").unwrap();
        let a = tree.create(ClassKind::Part, "A").unwrap();
        let b = tree.create(ClassKind::Part, "B").unwrap();
        tree.set_parent(a, Some(model)).unwrap();
        tree.set_parent(b, Some(model)).unwrap();
        // Nowhere yet: in neither.
        assert!(tree.descendants_of_class(root, ClassKind::Part).is_empty());
        tree.set_parent(model, Some(storage)).unwrap();
        assert!(tree.descendants_of_class(ws, ClassKind::Part).is_empty());
        assert_eq!(tree.descendants_of_class(root, ClassKind::Part), vec![a, b]);
        // (The workspace is a model too.)
        assert_eq!(tree.descendants_of_class(root, ClassKind::Model), vec![ws, model]);
        tree.set_parent(model, Some(ws)).unwrap();
        assert_eq!(tree.descendants_of_class(ws, ClassKind::Part), vec![a, b]);
        assert_eq!(tree.descendants_of_class(root, ClassKind::Part), vec![a, b]);
        // Moved within the workspace: still there once.
        let folder = tree.create(ClassKind::Folder, "F").unwrap();
        tree.set_parent(folder, Some(ws)).unwrap();
        tree.set_parent(a, Some(folder)).unwrap();
        assert_eq!(tree.descendants_of_class(ws, ClassKind::Part), vec![b, a]);
        tree.destroy(b).unwrap();
        assert_eq!(tree.descendants_of_class(ws, ClassKind::Part), vec![a]);
        assert_eq!(tree.descendants_of_class(root, ClassKind::Part), vec![a]);
        tree.set_parent(folder, None).unwrap();
        assert!(tree.descendants_of_class(ws, ClassKind::Part).is_empty());
        assert!(tree.descendants_of_class(root, ClassKind::Part).is_empty());
        // The services are in the game, not in the workspace.
        assert_eq!(tree.descendants_of_class(root, ClassKind::Workspace), vec![ws]);
        assert!(tree.descendants_of_class(ws, ClassKind::Workspace).is_empty());
    }

    #[test]
    fn whats_in_a_service_is_found_again_after_it_changes() {
        let mut tree = InstanceTree::new();
        let store = tree.service(ClassKind::ReplicatedStorage).unwrap();
        let sounds = |tree: &InstanceTree| tree.descendants_of_class(store, ClassKind::Sound);
        assert!(sounds(&tree).is_empty());
        let folder = tree.create(ClassKind::Folder, "Folder").unwrap();
        let a = tree.create(ClassKind::Sound, "A").unwrap();
        let b = tree.create(ClassKind::Sound, "B").unwrap();
        tree.set_parent(folder, Some(store)).unwrap();
        tree.set_parent(b, Some(store)).unwrap();
        assert_eq!(sounds(&tree), vec![b]);
        tree.set_parent(a, Some(folder)).unwrap();
        assert_eq!(sounds(&tree), vec![a, b]);
        // Out of the game with what's in it, and back in after it.
        tree.set_parent(folder, None).unwrap();
        assert_eq!(sounds(&tree), vec![b]);
        tree.set_parent(folder, Some(store)).unwrap();
        assert_eq!(sounds(&tree), vec![b, a]);
        tree.set_parent(b, Some(tree.workspace())).unwrap();
        assert_eq!(sounds(&tree), vec![a]);
        tree.destroy(folder).unwrap();
        assert!(sounds(&tree).is_empty());
    }

    #[test]
    fn stand_ins_are_found_again_after_they_change() {
        let mut tree = InstanceTree::new();
        let ws = tree.workspace();
        let gui = tree.service(ClassKind::Players).unwrap();
        let videos = |tree: &InstanceTree| tree.stand_ins(ClassKind::Frame, "VideoFrame");
        let named = |name: &str| Some(PropertyValue::String(name.to_owned()));
        let frames: Vec<InstanceId> = (0..4)
            .map(|i| {
                let f = tree.create(ClassKind::Frame, format!("F{i}")).unwrap();
                tree.set_parent(f, Some(if i % 2 == 0 { ws } else { gui })).unwrap();
                f
            })
            .collect();
        assert!(videos(&tree).is_empty());
        // Named after it came into the game, in the world and outside it.
        tree.set_extra(frames[1], STAND_IN, named("VideoFrame")).unwrap();
        assert_eq!(videos(&tree), vec![frames[1]]);
        tree.set_extra(frames[0], STAND_IN, named("VideoFrame")).unwrap();
        assert_eq!(videos(&tree), vec![frames[0], frames[1]]);
        tree.set_extra(frames[2], STAND_IN, named("CanvasGroup")).unwrap();
        assert_eq!(videos(&tree), vec![frames[0], frames[1]]);
        assert_eq!(tree.stand_ins(ClassKind::Frame, "CanvasGroup"), vec![frames[2]]);
        // A copy isn't in the game until it has a parent there.
        let copy = tree.clone_subtree(frames[1]).unwrap();
        assert_eq!(videos(&tree), vec![frames[0], frames[1]]);
        tree.set_parent(copy, Some(frames[3])).unwrap();
        assert_eq!(videos(&tree), vec![frames[0], frames[1], copy]);
        // What it sits in goes, and it names something else, or nothing.
        tree.destroy(frames[3]).unwrap();
        assert_eq!(videos(&tree), vec![frames[0], frames[1]]);
        tree.set_extra(frames[0], STAND_IN, named("CanvasGroup")).unwrap();
        assert_eq!(videos(&tree), vec![frames[1]]);
        tree.set_extra(frames[1], STAND_IN, None).unwrap();
        assert!(videos(&tree).is_empty());
    }

    #[test]
    fn the_class_index_numbers_again_when_it_runs_out() {
        let mut tree = InstanceTree::new();
        let ws = tree.workspace();
        let parts: Vec<InstanceId> =
            (0..3).map(|i| tree.create(ClassKind::Part, format!("P{i}")).unwrap()).collect();
        tree.set_parent(parts[0], Some(ws)).unwrap();
        tree.classes.next = u32::MAX - 1;
        tree.set_parent(parts[1], Some(ws)).unwrap();
        tree.set_parent(parts[2], Some(ws)).unwrap();
        assert_eq!(tree.descendants_of_class(ws, ClassKind::Part), parts);
        assert!(tree.classes.next < 100);
    }

    #[test]
    fn destroy_detaches_locks_and_keeps_data_readable() {
        let mut tree = InstanceTree::new();
        let ws = tree.workspace();
        let model = tree.create(ClassKind::Model, "Car").unwrap();
        let wheel = part(&mut tree, "Wheel");
        tree.set_parent(model, Some(ws)).unwrap();
        tree.set_parent(wheel, Some(model)).unwrap();
        tree.drain_changes();

        tree.destroy(model).unwrap();
        assert!(tree.children(ws).unwrap().is_empty());
        assert_eq!(tree.parent(wheel).unwrap(), None);
        assert!(tree.is_destroyed(wheel).unwrap());
        assert_eq!(tree.name(wheel).unwrap(), "Wheel");
        assert_eq!(tree.set_parent(wheel, Some(ws)), Err(TreeError::ParentLocked(wheel)));

        let changes = tree.drain_changes();
        assert!(changes.contains(&Change::Destroyed(model)));
        assert!(changes.contains(&Change::Destroyed(wheel)));
        let wheel_pos = changes.iter().position(|c| *c == Change::Destroyed(wheel)).unwrap();
        let model_pos = changes.iter().position(|c| *c == Change::Destroyed(model)).unwrap();
        assert!(wheel_pos < model_pos, "children are destroyed before parents");

        // Destroying twice is harmless.
        tree.destroy(model).unwrap();
    }

    #[test]
    fn purged_ids_never_resolve_again() {
        let mut tree = InstanceTree::new();
        let old = part(&mut tree, "Old");
        tree.destroy(old).unwrap();
        assert_eq!(tree.purge_destroyed(), 1);
        assert_eq!(tree.name(old), Err(TreeError::Dead(old)));

        let new = part(&mut tree, "New");
        assert_ne!(old, new, "the reused slot gets a new generation");
        assert_eq!(tree.name(old), Err(TreeError::Dead(old)));
        assert_eq!(tree.name(new).unwrap(), "New");
    }

    #[test]
    fn properties_are_typed_and_class_checked() {
        let mut tree = InstanceTree::new();
        let p = part(&mut tree, "P");
        let folder = tree.create(ClassKind::Folder, "F").unwrap();
        tree.drain_changes();

        tree.set(p, Property::Position, PropertyValue::Vec3(Vec3::new(1.0, 2.0, 3.0))).unwrap();
        assert_eq!(tree.get(p, Property::Position).unwrap(), PropertyValue::Vec3(Vec3::new(1.0, 2.0, 3.0)));
        assert_eq!(
            tree.set(p, Property::Position, PropertyValue::Bool(true)),
            Err(TreeError::WrongType { property: Property::Position, expected: "Vec3", got: "bool" })
        );
        assert_eq!(
            tree.get(folder, Property::Position),
            Err(TreeError::NoSuchProperty { class: ClassKind::Folder, property: Property::Position })
        );

        // Setting the same value again records nothing.
        tree.set(p, Property::Position, PropertyValue::Vec3(Vec3::new(1.0, 2.0, 3.0))).unwrap();
        assert_eq!(
            tree.drain_changes(),
            vec![Change::PropertyChanged { id: p, property: Property::Position }]
        );
    }

    #[test]
    fn a_copy_of_something_that_just_changed_is_logged_too() {
        let mut tree = InstanceTree::new();
        let ws = tree.workspace();
        let part = tree.create(ClassKind::Part, "Part").unwrap();
        tree.set_parent(part, Some(ws)).unwrap();
        tree.set(part, Property::Anchored, PropertyValue::Bool(true)).unwrap();
        let copy = tree.clone_subtree(part).unwrap();
        tree.set_parent(copy, Some(ws)).unwrap();
        tree.set(copy, Property::Anchored, PropertyValue::Bool(false)).unwrap();
        assert!(tree.moved_since(0).1.contains(&copy));
        assert!(tree.touched_since(0).1.contains(&copy));
        assert!(tree.arranged_since(0).1.contains(&copy));
    }

    #[test]
    fn clone_subtree_copies_everything_but_the_parent() {
        let mut tree = InstanceTree::new();
        let ws = tree.workspace();
        let model = tree.create(ClassKind::Model, "Car").unwrap();
        let wheel = part(&mut tree, "Wheel");
        tree.set_parent(model, Some(ws)).unwrap();
        tree.set_parent(wheel, Some(model)).unwrap();
        tree.set(wheel, Property::Size, PropertyValue::Vec3(Vec3::ONE)).unwrap();

        let copy = tree.clone_subtree(model).unwrap();
        assert_ne!(copy, model);
        assert_eq!(tree.parent(copy).unwrap(), None);
        let wheel_copy = tree.find_first_child(copy, "Wheel").unwrap().unwrap();
        assert_ne!(wheel_copy, wheel);
        assert_eq!(tree.get_vec3(wheel_copy, Property::Size), Some(Vec3::ONE));
        assert_eq!(tree.children(model).unwrap(), &[wheel], "original untouched");
        assert_eq!(tree.clone_subtree(ws), Err(TreeError::NotCreatable(ClassKind::Workspace)));

        // Links inside the copy point at the copied instances; links out stay.
        let weld = tree.create(ClassKind::WeldConstraint, "Weld").unwrap();
        tree.set_parent(weld, Some(model)).unwrap();
        tree.set(weld, Property::Part0, PropertyValue::Ref(Some(wheel))).unwrap();
        tree.set(weld, Property::Part1, PropertyValue::Ref(Some(ws))).unwrap();
        let copy = tree.clone_subtree(model).unwrap();
        let weld_copy = tree.find_first_child(copy, "Weld").unwrap().unwrap();
        let wheel_copy = tree.find_first_child(copy, "Wheel").unwrap().unwrap();
        assert_eq!(tree.get_ref(weld_copy, Property::Part0), Some(wheel_copy));
        assert_eq!(tree.get_ref(weld_copy, Property::Part1), Some(ws));
    }

    #[test]
    fn defaults_follow_the_class() {
        let mut tree = InstanceTree::new();
        let spawn = tree.create(ClassKind::SpawnLocation, "Spawn").unwrap();
        let hum = tree.create(ClassKind::Humanoid, "Humanoid").unwrap();
        assert_eq!(tree.get_bool(spawn, Property::Anchored), Some(true));
        assert_eq!(tree.get_number(hum, Property::WalkSpeed), Some(16.0));
        assert!(ClassKind::SpawnLocation.is_physical());
    }

    #[test]
    fn int_values_round_and_enums_are_kind_checked() {
        use crate::{Material, PartShape};
        let mut tree = InstanceTree::new();
        let coins = tree.create(ClassKind::IntValue, "Coins").unwrap();
        tree.set(coins, Property::NumberValue, PropertyValue::Number(2.6)).unwrap();
        assert_eq!(tree.get_number(coins, Property::NumberValue), Some(3.0));
        let p = part(&mut tree, "P");
        tree.set(p, Property::Shape, PropertyValue::Enum(EnumValue::Shape(PartShape::Ball))).unwrap();
        assert!(matches!(
            tree.set(p, Property::Shape, PropertyValue::Enum(EnumValue::Material(Material::Neon))),
            Err(TreeError::WrongType { .. })
        ));
    }

    #[test]
    fn class_hierarchy() {
        assert!(ClassKind::Workspace.is_a(ClassKind::Model));
        assert!(ClassKind::Part.is_a(ClassKind::Part));
        assert!(!ClassKind::Part.is_a(ClassKind::Model));
    }

    #[test]
    fn long_touched_log_keeps_what_readers_have_not_read() {
        let mut tree = InstanceTree::new();
        let a = part(&mut tree, "A");
        let mut read = tree.touched_len();
        for i in 0..(1 << 19) {
            tree.set(a, Property::Position, PropertyValue::Vec3(Vec3::new(i as f32 + 1.0, 0.0, 0.0)))
                .unwrap();
            let (epoch, touched) = tree.touched_since(read);
            assert_eq!(epoch, tree.touched_epoch());
            assert_eq!(touched, &[a]);
            read = tree.touched_len();
        }
        assert_ne!(tree.touched_since(0).0, tree.touched_epoch());
    }

    #[test]
    fn a_log_is_never_taken_for_another_trees() {
        let mut tree = InstanceTree::new();
        part(&mut tree, "A");
        let (epoch, read) = (tree.touched_epoch(), tree.touched_len());
        assert_eq!(tree.clone_to_follow().touched_since(read).0, epoch);
        for other in [tree.clone(), InstanceTree::new()] {
            for since in [other.touched_since(0).0, other.moved_since(0).0, other.arranged_since(0).0] {
                assert_ne!(since, epoch);
            }
            assert_ne!(other.touched_since(usize::MAX).0, epoch);
        }
        // Nor is how the workspace is put together, after as many changes.
        let mut other = tree.clone();
        for game in [&mut tree, &mut other] {
            let new = part(game, "B");
            game.set_parent(new, Some(game.workspace())).unwrap();
        }
        assert_ne!(tree.workspace_structure(), other.workspace_structure());
    }
}
