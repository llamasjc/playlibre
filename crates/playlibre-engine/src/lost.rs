//! Things scripts took out of the game without destroying them
//! (`part.Parent = nil`, or a new instance never put anywhere) and then
//! forgot. No script can reach them any more, so they are destroyed, and
//! freed like everything else that is (see `PlaySession::tidy`, which does
//! a small share of this each step). Otherwise a game that removes its
//! bullets this way would keep every one for as long as it ran.

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use playlibre_instance::{InstanceId, InstanceTree};

use crate::PlaySession;

/// A family is an instance outside the game and everything inside it.
#[derive(Default)]
pub(crate) struct Lost {
    /// The tops of the families nothing is known to need, so far.
    tops: Vec<InstanceId>,
    /// Each member of those, and its family's top.
    of: HashMap<InstanceId, InstanceId>,
    /// How far through the tree has been searched for what names them.
    searched_to: usize,
}

impl Lost {
    /// Looks for families in some of the tree's places.
    pub(crate) fn look(&mut self, tree: &InstanceTree, places: Range<usize>) {
        if places.start == 0 {
            self.tops.clear();
        }
        self.tops.extend(tree.loose_in(places));
    }

    /// Leaves out the families that something outside them names in a
    /// property, in some of the tree's places.
    fn leave_named(&mut self, tree: &InstanceTree, places: Range<usize>) {
        let of = &self.of;
        let mut named = HashSet::new();
        tree.visit_refs_in(places, |from, to| {
            if let Some(top) = of.get(&to)
                && of.get(&from) != Some(top)
            {
                named.insert(*top);
            }
        });
        if !named.is_empty() {
            self.tops.retain(|top| !named.contains(top));
        }
    }
}

impl PlaySession {
    /// The families of `tops`: every member with its top, without those a
    /// script can still reach.
    fn unreachable(&self, tops: &[InstanceId]) -> HashMap<InstanceId, InstanceId> {
        let tree = self.runtime.tree().borrow();
        let mut of = HashMap::new();
        for top in tops {
            if tree.is_destroyed(*top) == Ok(false) && tree.parent(*top) == Ok(None) {
                of.insert(*top, *top);
                let _ = tree.visit_descendants(*top, |id| {
                    of.insert(id, *top);
                });
            }
        }
        let ids: Vec<InstanceId> = of.keys().copied().collect();
        drop(tree);
        let held: HashSet<InstanceId> = self
            .runtime
            .held_outside(&ids)
            .into_iter()
            .chain(ids.into_iter().filter(|id| self.is_the_hosts(*id)))
            .filter_map(|id| of.get(&id).copied())
            .collect();
        of.retain(|_, top| !held.contains(top));
        of
    }

    /// Step `step` of `steps` of leaving out the families still needed.
    pub(crate) fn sift_lost(&mut self, step: u32, steps: u32) {
        if step == 0 {
            let of = self.unreachable(&self.lost.tops);
            self.lost.tops.retain(|top| of.contains_key(top));
            self.lost.of = of;
            self.lost.searched_to = 0;
        }
        if self.lost.tops.is_empty() {
            return;
        }
        let tree = self.runtime.tree().borrow();
        let from = self.lost.searched_to;
        let left = tree.len_slots().saturating_sub(from);
        self.lost.searched_to = from + left.div_ceil((steps - step) as usize);
        self.lost.leave_named(&tree, from..self.lost.searched_to);
    }

    /// Destroys a share of the families left, with `steps` left to do so.
    pub(crate) fn destroy_lost(&mut self, steps: u32) {
        self.lost.of = HashMap::new();
        if self.lost.tops.is_empty() {
            return;
        }
        let share = self.lost.tops.len().div_ceil(steps as usize);
        let share = self.lost.tops.split_off(self.lost.tops.len() - share);
        let still = self.unreachable(&share);
        let mut tree = self.runtime.tree().borrow_mut();
        for top in share {
            if still.contains_key(&top) {
                let _ = tree.destroy(top);
            }
        }
    }

    /// All of it at once.
    pub(crate) fn destroy_lost_now(&mut self) {
        {
            let tree = self.runtime.tree().borrow();
            self.lost.look(&tree, 0..tree.len_slots());
        }
        self.sift_lost(0, 1);
        self.destroy_lost(1);
    }
}
