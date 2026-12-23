//! What is kept to answer quickly agrees with the tree, whatever happens.

use playlibre_instance::{ClassKind, InstanceId, InstanceTree};

/// A small run of numbers, the same every time.
struct Numbers(u64);

impl Numbers {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((self.0 >> 33) as usize) % n
    }
}

#[test]
fn a_watched_list_is_the_same_while_its_number_is() {
    const KINDS: [ClassKind; 4] = [ClassKind::Folder, ClassKind::Part, ClassKind::Model, ClassKind::Decal];
    let mut tree = InstanceTree::new();
    let mut numbers = Numbers(7);
    let mut all: Vec<InstanceId> = vec![tree.workspace()];
    let mut seen: Vec<(InstanceId, u64, Vec<InstanceId>)> = Vec::new();
    let (mut kept, mut changed) = (0, 0);
    for _ in 0..4000 {
        let (a, b) = (all[numbers.below(all.len())], all[numbers.below(all.len())]);
        match numbers.below(12) {
            0..=4 => {
                let kind = KINDS[numbers.below(KINDS.len())];
                let new = tree.create(kind, "New").unwrap();
                if tree.set_parent(new, Some(a)).is_ok() {
                    all.push(new);
                }
            }
            5..=7 => {
                let _ = tree.set_parent(a, (numbers.below(4) > 0).then_some(b));
            }
            8 if a != tree.workspace() => {
                let _ = tree.destroy(a);
            }
            9 => {
                if let Ok(copy) = tree.clone_subtree(a)
                    && tree.set_parent(copy, Some(b)).is_ok()
                {
                    all.push(copy);
                }
            }
            10 => {
                tree.purge_destroyed();
                all.retain(|&id| tree.exists(id));
            }
            _ => {
                if let Ok(list) = tree.descendants(a) {
                    let stamp = tree.watch_descendants(a);
                    seen.retain(|(id, ..)| *id != a);
                    seen.push((a, stamp, list));
                }
            }
        }
        seen.retain(|(id, stamp, list)| {
            let same = tree.watched_descendants(*id) == Some(*stamp);
            if same && tree.exists(*id) {
                assert_eq!(tree.descendants(*id).unwrap(), *list);
                kept += 1;
            } else {
                changed += 1;
            }
            same
        });
        for &id in &all {
            let class = tree.class(id).ok();
            assert_eq!(tree.plain_class(id), class);
        }
    }
    assert!(kept > 1000 && changed > 100, "{kept} {changed}");
}

#[test]
fn an_object_that_comes_and_goes_elsewhere_changes_nothing() {
    let mut tree = InstanceTree::new();
    let workspace = tree.workspace();
    let [map, inside, other] = ["Map", "Inside", "Other"].map(|name| {
        let id = tree.create(ClassKind::Folder, name).unwrap();
        tree.set_parent(id, Some(workspace)).unwrap();
        id
    });
    tree.set_parent(inside, Some(map)).unwrap();
    assert_eq!(tree.watched_descendants(map), None);
    let stamp = tree.watch_descendants(map);
    tree.set_parent(other, None).unwrap();
    tree.set_parent(map, None).unwrap();
    tree.set_name(inside, "Renamed").unwrap();
    assert_eq!(tree.watched_descendants(map), Some(stamp));
    tree.set_parent(other, Some(inside)).unwrap();
    assert_ne!(tree.watched_descendants(map), Some(stamp));
    let stamp = tree.watch_descendants(map);
    tree.destroy(other).unwrap();
    assert_ne!(tree.watched_descendants(map), Some(stamp));
}
