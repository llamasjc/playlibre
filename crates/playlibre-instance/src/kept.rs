//! What an instance's own values are, shared between everything that keeps
//! a copy of them: another copy of the tree (the editor's while its game
//! plays, a clone of a model), and what a host remembers it sent. The
//! values are only copied when one of them writes.

use triomphe::Arc;

use crate::tree::{InstanceTree, slot_property, starting_props};
use crate::{ClassKind, InstanceId, NamedValues, Property, PropertyValue, Vec3};

/// The properties of an instance that differ from its class's starting values.
#[derive(Debug, Clone, Default)]
pub(crate) struct Values {
    /// Bit `n` is the property in slot `n`.
    set: u32,
    /// Their values, in slot order. The others read the class's shared
    /// starting values, so a part that only has its place, size and colour
    /// set holds three values, not nineteen.
    list: Option<Arc<[PropertyValue]>>,
}

impl Values {
    #[inline]
    pub(crate) fn list(&self) -> &[PropertyValue] {
        self.list.as_deref().unwrap_or_default()
    }

    /// The values, to write to: a copy of its own if others read them too.
    #[inline]
    pub(crate) fn list_mut(&mut self) -> &mut [PropertyValue] {
        let Some(list) = &mut self.list else { return &mut [] };
        if !list.is_unique() {
            *list = Arc::from(list.to_vec());
        }
        Arc::get_mut(list).unwrap_or_default()
    }

    #[inline]
    fn at(&self, bit: u32) -> usize {
        (self.set & (bit - 1)).count_ones() as usize
    }

    /// The value in `slot`, unless it is the class's starting one.
    #[inline]
    pub(crate) fn get(&self, slot: usize) -> Option<&PropertyValue> {
        let bit = 1u32 << slot;
        if self.set & bit == 0 { None } else { self.list().get(self.at(bit)) }
    }

    /// Where the values are, to have them fetched ahead.
    #[inline]
    pub(crate) fn place(&self) -> *const u8 {
        self.list().as_ptr().cast()
    }

    /// [`store`](Self::store) for a Vector3, written in place where the
    /// instance already has a value of its own.
    #[inline]
    pub(crate) fn store_vec3(&mut self, slot: usize, value: Vec3, start: &PropertyValue) -> bool {
        let bit = 1u32 << slot;
        if self.set & bit != 0 && !matches!(start, PropertyValue::Vec3(start) if *start == value) {
            let at = self.at(bit);
            if let Some(PropertyValue::Vec3(now)) = self.list().get(at) {
                if *now == value {
                    return false;
                }
                if let Some(now) = self.list_mut().get_mut(at) {
                    *now = PropertyValue::Vec3(value);
                }
                return true;
            }
        }
        self.store(slot, PropertyValue::Vec3(value), start)
    }

    /// Writes the property in `slot`, returning whether its value changed.
    /// A value equal to `start`, the class's starting one, is not kept.
    pub(crate) fn store(&mut self, slot: usize, value: PropertyValue, start: &PropertyValue) -> bool {
        let bit = 1u32 << slot;
        let at = self.at(bit);
        let had = self.set & bit != 0;
        let plain = value == *start;
        if had {
            if self.list()[at] == value {
                return false;
            }
            if !plain {
                self.list_mut()[at] = value;
                return true;
            }
        } else if plain {
            return false;
        }
        let len = self.list().len();
        let mut list = Vec::with_capacity(if had { len - 1 } else { len + 1 });
        match self.list.as_mut().and_then(Arc::get_mut) {
            Some(own) => {
                list.extend(own.iter_mut().map(|v| std::mem::replace(v, PropertyValue::Bool(false))))
            }
            None => list.extend_from_slice(self.list()),
        }
        if had {
            list.remove(at);
        } else {
            list.insert(at, value);
        }
        self.set ^= bit;
        self.list = (!list.is_empty()).then(|| Arc::from(list));
        true
    }

    fn shares(&self, other: &Self) -> bool {
        match (&self.list, &other.list) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        }
    }
}

/// What most instances have none of, kept apart so they don't each carry
/// room for it (a big map has tens of thousands of parts).
#[derive(Debug, Clone, Default)]
pub(crate) struct Rare {
    /// Values scripts and the editor attach by name.
    pub(crate) attributes: NamedValues,
    /// Properties of the API-style class that playlibre has no setting
    /// for, kept by their script name so files and scripts don't lose them.
    pub(crate) extras: NamedValues,
    /// Labels for grouping instances, kept sorted.
    pub(crate) tags: Vec<String>,
    /// For a joint the server's own player turned with a local script.
    pub(crate) turned: Option<Box<Turned>>,
}

/// A joint that a local script turned on the computer that is the server too:
/// the other players aren't told, as each computer's local scripts turn joints
/// for its own screen.
#[derive(Debug, Clone, Default)]
pub(crate) struct Turned {
    /// The C0 and C1 (position, orientation) the others are to have, where it
    /// is another one here.
    pub(crate) shared: [Option<(Vec3, Vec3)>; 2],
    /// Its `Transform` is a local script's too.
    pub(crate) transform: bool,
}

/// The two halves of a joint's C0 and of its C1.
pub(crate) const JOINT_HALVES: [(Property, Property); 2] =
    [(Property::C0Position, Property::C0Orientation), (Property::C1Position, Property::C1Orientation)];

/// What an instance without any of [`Rare`] reads.
static NONE_RARE: std::sync::LazyLock<Rare> = std::sync::LazyLock::new(Rare::default);

/// A [`Rare`] shared as [`Values`] are, or none.
#[derive(Debug, Clone, Default)]
pub(crate) struct SharedRare(Option<Arc<Rare>>);

impl SharedRare {
    #[inline]
    pub(crate) fn get(&self) -> &Rare {
        self.0.as_deref().unwrap_or(&NONE_RARE)
    }

    pub(crate) fn make(&mut self) -> &mut Rare {
        Arc::make_mut(self.0.get_or_insert_with(Arc::default))
    }

    fn shares(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        }
    }
}

/// An instance as it was: its class, name, properties, attributes, extras
/// and tags (not its place in the tree, nor a terrain's cells). Holds next
/// to nothing of its own until either side changes.
#[derive(Debug, Clone)]
pub struct Kept {
    class: ClassKind,
    name: compact_str::CompactString,
    values: Values,
    rare: SharedRare,
}

impl Kept {
    pub(crate) fn new(
        class: ClassKind,
        name: compact_str::CompactString,
        values: Values,
        rare: SharedRare,
    ) -> Self {
        Self { class, name, values, rare }
    }

    pub fn class(&self) -> ClassKind {
        self.class
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn set_name(&mut self, name: &str) {
        self.name = name.into();
    }

    /// Every property and its value, in the class's order. The name is not
    /// among them.
    pub fn properties(&self) -> impl Iterator<Item = (Property, &PropertyValue)> {
        starting_props(self.class).iter().enumerate().filter_map(|(slot, start)| {
            Some((slot_property(self.class, slot)?, self.values.get(slot).unwrap_or(start)))
        })
    }

    /// The same, but only those that differ from the class's starting values.
    pub fn own_properties(&self) -> impl Iterator<Item = (Property, &PropertyValue)> {
        slots(self.values.set)
            .filter_map(|slot| Some((slot_property(self.class, slot)?, self.values.get(slot)?)))
    }

    pub fn get(&self, property: Property) -> Option<&PropertyValue> {
        let slot = crate::tree::prop_slot(self.class, property)?;
        self.values.get(slot).or_else(|| starting_props(self.class).get(slot))
    }

    /// Puts back what local scripts here changed for this screen alone, so
    /// that it is as the other players are to have it.
    pub fn as_shared(mut self) -> Self {
        let Some(turned) = self.rare.get().turned.clone() else { return self };
        for ((pos, turn), shared) in JOINT_HALVES.into_iter().zip(turned.shared) {
            let Some(shared) = shared else { continue };
            for (property, value) in [(pos, shared.0), (turn, shared.1)] {
                self.put(property, PropertyValue::Vec3(value));
            }
        }
        if turned.transform {
            let extras = &mut self.rare.make().extras;
            for name in crate::tree::TRANSFORM {
                extras.remove(name);
            }
        }
        self
    }

    pub fn put(&mut self, property: Property, value: PropertyValue) {
        let slot = crate::tree::prop_slot(self.class, property);
        if let Some((slot, start)) = slot.and_then(|s| Some((s, starting_props(self.class).get(s)?))) {
            self.values.store(slot, value, start);
        }
    }

    pub fn attributes(&self) -> &NamedValues {
        &self.rare.get().attributes
    }

    pub fn extras(&self) -> &NamedValues {
        &self.rare.get().extras
    }

    pub fn tags(&self) -> &[String] {
        &self.rare.get().tags
    }

    /// Calls `changed` with each property `id` now has another value for,
    /// in the class's order, and takes the new value over where it says so.
    pub fn follow(
        &mut self,
        tree: &InstanceTree,
        id: InstanceId,
        changed: impl FnMut(Property, &PropertyValue) -> bool,
    ) {
        self.follow_slots(tree, id, u32::MAX, changed);
    }

    /// [`follow`](Self::follow) for `Position` and `Orientation` alone.
    pub fn follow_place(
        &mut self,
        tree: &InstanceTree,
        id: InstanceId,
        changed: impl FnMut(Property, &PropertyValue) -> bool,
    ) {
        let places = [Property::Position, Property::Orientation]
            .into_iter()
            .filter_map(|p| crate::tree::prop_slot(self.class, p))
            .fold(0, |all, slot| all | 1u32 << slot);
        self.follow_slots(tree, id, places, changed);
    }

    fn follow_slots(
        &mut self,
        tree: &InstanceTree,
        id: InstanceId,
        among: u32,
        mut changed: impl FnMut(Property, &PropertyValue) -> bool,
    ) {
        let Some(now) = tree.values(id) else { return };
        if self.values.shares(now) {
            return;
        }
        let starting = starting_props(self.class);
        for slot in slots((self.values.set | now.set) & among) {
            let (Some(property), Some(start)) = (slot_property(self.class, slot), starting.get(slot)) else {
                continue;
            };
            let new = now.get(slot).unwrap_or(start);
            if new != self.values.get(slot).unwrap_or(start) && changed(property, new) {
                self.values.store(slot, new.clone(), start);
            }
        }
    }

    /// Takes over `id`'s attributes, extras and tags if any of them changed,
    /// returning what they were.
    pub fn follow_named(&mut self, tree: &InstanceTree, id: InstanceId) -> Option<Self> {
        let now = tree.rare(id)?;
        if self.rare.shares(now) {
            return None;
        }
        let was = Self {
            class: self.class,
            name: self.name.clone(),
            values: Values::default(),
            rare: std::mem::replace(&mut self.rare, now.clone()),
        };
        Some(was)
    }
}

/// The slots marked in `set`, lowest first.
fn slots(mut set: u32) -> impl Iterator<Item = usize> {
    std::iter::from_fn(move || {
        let slot = set.trailing_zeros();
        (slot < 32).then(|| {
            set &= set - 1;
            slot as usize
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(tree: &mut InstanceTree) -> InstanceId {
        let part = tree.create(ClassKind::Part, "Wall").unwrap();
        tree.set(part, Property::Size, PropertyValue::Vec3(Vec3::new(4.0, 5.0, 6.0))).unwrap();
        tree.set_attribute(part, "Owner", Some(PropertyValue::String("Bea".into()))).unwrap();
        part
    }

    #[test]
    fn copies_share_values_until_one_writes() {
        let mut tree = InstanceTree::new();
        let part = part(&mut tree);
        let copy = tree.clone();
        assert!(tree.values(part).unwrap().shares(copy.values(part).unwrap()));
        assert!(tree.rare(part).unwrap().shares(copy.rare(part).unwrap()));
        tree.set(part, Property::Size, PropertyValue::Vec3(Vec3::ONE)).unwrap();
        tree.set_attribute(part, "Owner", Some(PropertyValue::String("Cy".into()))).unwrap();
        assert_eq!(copy.get_vec3(part, Property::Size), Some(Vec3::new(4.0, 5.0, 6.0)));
        assert_eq!(copy.get_attribute(part, "Owner"), Ok(Some(PropertyValue::String("Bea".into()))));
        assert_eq!(tree.get_vec3(part, Property::Size), Some(Vec3::ONE));
    }

    #[test]
    fn a_kept_instance_says_what_changed_once() {
        let mut tree = InstanceTree::new();
        let part = part(&mut tree);
        let mut kept = tree.keep(part).unwrap();
        let mut seen = Vec::new();
        kept.follow(&tree, part, |p, _| {
            seen.push(p);
            true
        });
        assert!(seen.is_empty());
        assert!(kept.follow_named(&tree, part).is_none());

        tree.set(part, Property::Position, PropertyValue::Vec3(Vec3::ONE)).unwrap();
        tree.set(part, Property::Transparency, PropertyValue::Number(0.5)).unwrap();
        tree.add_tag(part, "Lava").unwrap();
        // Left alone where it isn't taken over.
        kept.follow(&tree, part, |_, _| false);
        kept.follow_place(&tree, part, |p, v| {
            seen.push(p);
            assert_eq!(*v, PropertyValue::Vec3(Vec3::ONE));
            true
        });
        kept.follow(&tree, part, |p, _| {
            seen.push(p);
            true
        });
        assert_eq!(seen, [Property::Position, Property::Transparency]);
        assert!(kept.follow_named(&tree, part).is_some_and(|was| was.tags().is_empty()));
        assert_eq!(kept.tags(), ["Lava"]);
        kept.follow(&tree, part, |p, _| panic!("{p:?} was taken over already"));
    }

    #[test]
    fn a_joint_turned_here_is_kept_as_the_others_have_it() {
        let mut tree = InstanceTree::new();
        let joint = tree.create(ClassKind::Motor6D, "RootJoint").unwrap();
        let up = |y| PropertyValue::Vec3(Vec3::new(0.0, y, 0.0));
        let [(c0, _), (c1, _)] = JOINT_HALVES;
        tree.set(joint, c0, up(1.0)).unwrap();
        tree.note_turn(joint, false, true);
        tree.set(joint, c0, up(2.0)).unwrap();
        tree.note_turn(joint, false, true);
        tree.set(joint, c0, up(3.0)).unwrap();
        tree.note_transform(joint, true);
        tree.set_extra(joint, crate::tree::TRANSFORM[0], Some(up(5.0))).unwrap();
        assert!(tree.turned_here(joint, c0) && !tree.turned_here(joint, c1));
        let shared = tree.keep(joint).unwrap().as_shared();
        assert_eq!(shared.get(c0), Some(&up(1.0)));
        assert!(shared.extras().is_empty());
        assert_eq!(tree.get_vec3(joint, c0), Some(Vec3::new(0.0, 3.0, 0.0)));

        tree.note_turn(joint, false, false);
        tree.set(joint, c0, up(4.0)).unwrap();
        assert!(!tree.turned_here(joint, c0));
        assert_eq!(tree.keep(joint).unwrap().as_shared().get(c0), Some(&up(4.0)));
    }

    #[test]
    fn values_come_and_go_by_slot() {
        let start = PropertyValue::Number(0.0);
        let mut values = Values::default();
        for slot in [5, 0, 31, 9] {
            assert!(values.store(slot, PropertyValue::Number(slot as f64 + 1.0), &start));
        }
        let shared = values.clone();
        assert!(values.store(5, start.clone(), &start));
        assert!(!values.store(5, start.clone(), &start));
        assert_eq!(values.get(5), None);
        assert_eq!(values.get(9), Some(&PropertyValue::Number(10.0)));
        assert_eq!(values.get(31), Some(&PropertyValue::Number(32.0)));
        assert_eq!(shared.get(5), Some(&PropertyValue::Number(6.0)));
        for slot in [0, 9, 31] {
            assert!(values.store(slot, start.clone(), &start));
        }
        assert!(values.list.is_none());
    }
}
