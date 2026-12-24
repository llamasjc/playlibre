use std::time::Duration;

use bevy::platform::collections::{HashMap, HashSet};
use playlibre_instance::{ClassKind, InstanceId, InstanceTree, Vec3};
use playlibre_script::{VelocityRequest, names};
use web_time::Instant;

pub(crate) const REACH: f32 = 40.0;
pub(crate) const KEEP: f32 = 50.0;
const CLOSER: f32 = 5.0;
pub(crate) const MOST: usize = 64;
pub(crate) const EVERY: u32 = 10;
pub(crate) const COOL: Duration = Duration::from_secs(1);
pub(crate) const MOST_SPEED: f32 = 500.0;
pub(crate) const MOST_SPIN: f32 = 100.0;
/// The most parts that move together and are given to whoever is nearest.
pub(crate) const MOST_PARTS: usize = 400;
/// After this many pushes by the host's scripts in a row, the host moves it.
pub(crate) const MOST_PUSHES: u32 = 4;
const PUSHES_APART: Duration = Duration::from_millis(250);

#[derive(Debug, Clone)]
pub(crate) struct Owned {
    pub player: InstanceId,
    pub heard: bool,
    pub placed: (Vec3, Vec3),
    pub velocity: Vec3,
    pub spin: Vec3,
    /// The first of the roots that joints hold together with this one.
    pub unit: InstanceId,
    pub parts: Vec<InstanceId>,
    pub travel: Option<crate::net::Allowance>,
    pub pushes: Option<(u32, Instant)>,
}

impl Owned {
    /// Counts a push at `now`; false when there were too many in a row.
    pub fn pushed(&mut self, now: Instant) -> bool {
        let run = self.pushes.filter(|(_, at)| now.saturating_duration_since(*at) < PUSHES_APART);
        let count = run.map_or(1, |(n, _)| n + 1);
        self.pushes = Some((count, now));
        count < MOST_PUSHES
    }
}

/// What the host's scripts did to the speed of a part a player moves.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct Push {
    pub set: Option<Vec3>,
    pub add: Vec3,
    pub spin: Option<Vec3>,
}

impl Push {
    pub fn on(&self, velocity: Vec3) -> Vec3 {
        self.set.unwrap_or(velocity) + self.add
    }
}

#[derive(Default)]
pub(crate) struct Owners {
    pub explicit: HashMap<InstanceId, Option<InstanceId>>,
    pub owned: HashMap<InstanceId, Owned>,
    pub cool: HashMap<InstanceId, Instant>,
    pub pushed: HashMap<InstanceId, Push>,
    /// Those a player's computer can't move or moved too far.
    pub refused: HashSet<InstanceId>,
    pub seats: Vec<(InstanceId, InstanceId)>,
    pub frame: u32,
    pub loose: crate::net::LooseParts,
}
#[derive(Debug, Clone, Copy)]
pub(crate) struct Candidate {
    pub player: InstanceId,
    pub at: Vec3,
    pub remote: bool,
}
pub(crate) fn choose(
    current: Option<InstanceId>,
    at: Vec3,
    players: &[Candidate],
    explicit: Option<Option<InstanceId>>,
) -> Option<InstanceId> {
    match explicit {
        Some(Some(p)) => return players.iter().any(|c| c.player == p && c.remote).then_some(p),
        Some(None) => return None,
        None => {}
    }
    let distance = |c: &Candidate| (c.at - at).length();
    let best = players
        .iter()
        .map(|c| (c, distance(c)))
        .filter(|(_, d)| *d <= REACH)
        .min_by(|a, b| a.1.total_cmp(&b.1));
    let kept =
        current.and_then(|p| players.iter().find(|c| c.player == p && c.remote)).map(|c| (c, distance(c)));
    match (kept, best) {
        (Some((c, d)), Some((_, b))) if d <= KEEP && b + CLOSER >= d => Some(c.player),
        (Some((c, d)), None) if d <= KEEP => Some(c.player),
        (_, Some((c, _))) => c.remote.then_some(c.player),
        _ => None,
    }
}

pub(crate) fn free_part(t: &InstanceTree, part: InstanceId) -> bool {
    if t.name(part) == Ok(names::character::ROOT_PART) {
        return false;
    }
    let mut up = t.parent(part).ok().flatten();
    for _ in 0..2 {
        let Some(p) = up else { break };
        if t.class(p).is_ok_and(|c| matches!(c, ClassKind::Accessory | ClassKind::Tool))
            || t.find_first_child_of_class(p, ClassKind::Humanoid).ok().flatten().is_some()
        {
            return false;
        }
        up = t.parent(p).ok().flatten();
    }
    true
}

/// The roots that `links` hold together with `root`, in order.
pub(crate) fn unit(root: InstanceId, links: &HashMap<InstanceId, Vec<InstanceId>>) -> Vec<InstanceId> {
    let mut found = vec![root];
    let mut seen = HashSet::from([root]);
    let mut next = 0;
    while let Some(at) = found.get(next).copied() {
        next += 1;
        found.extend(links.get(&at).into_iter().flatten().copied().filter(|r| seen.insert(*r)));
    }
    found.sort_unstable();
    found
}

impl Owners {
    /// A script of the host's changes how fast `root` goes.
    pub fn push(&mut self, root: InstanceId, request: VelocityRequest) {
        let owned = self.owned.get_mut(&root);
        if owned.is_none() && !self.cool.contains_key(&root) {
            return;
        }
        let push = self.pushed.entry(root).or_default();
        match request {
            VelocityRequest::Set(v) => (push.set, push.add) = (Some(v), Vec3::ZERO),
            VelocityRequest::Add(dv) => push.add = push.add + dv,
            VelocityRequest::Spin(v) => push.spin = Some(v),
        }
        if let Some(owned) = owned {
            match request {
                VelocityRequest::Set(v) => owned.velocity = v,
                VelocityRequest::Add(dv) => owned.velocity = owned.velocity + dv,
                VelocityRequest::Spin(v) => owned.spin = v,
            }
        }
    }

    pub fn owners(&self) -> std::collections::HashMap<InstanceId, InstanceId> {
        self.owned.iter().map(|(part, o)| (*part, o.player)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: u64) -> InstanceId {
        InstanceId::from_bits(n)
    }

    fn at(x: f32) -> Vec3 {
        Vec3::new(x, 0.0, 0.0)
    }

    #[test]
    fn the_nearest_player_owns_a_part_and_keeps_it_until_another_is_clearly_nearer() {
        let a = Candidate { player: id(1), at: at(0.0), remote: true };
        let b = Candidate { player: id(2), at: at(10.0), remote: true };
        assert_eq!(choose(None, at(3.0), &[a, b], None), Some(id(1)));
        assert_eq!(choose(Some(id(1)), at(6.0), &[a, b], None), Some(id(1)));
        assert_eq!(choose(Some(id(1)), at(9.0), &[a, b], None), Some(id(2)));
        assert_eq!(choose(None, at(100.0), &[a, b], None), None);
        assert_eq!(choose(Some(id(1)), at(45.0), &[a], None), Some(id(1)));
        assert_eq!(choose(Some(id(1)), at(55.0), &[a], None), None);
    }

    #[test]
    fn the_hosts_player_owns_for_the_host() {
        let host = Candidate { player: id(1), at: at(0.0), remote: false };
        let guest = Candidate { player: id(2), at: at(20.0), remote: true };
        assert_eq!(choose(None, at(2.0), &[host, guest], None), None);
        assert_eq!(choose(None, at(18.0), &[host, guest], None), Some(id(2)));
    }

    #[test]
    fn what_joints_hold_together_goes_to_one_player() {
        let links = HashMap::from([
            (id(1), vec![id(2), id(3)]),
            (id(2), vec![id(1)]),
            (id(3), vec![id(1), id(4)]),
            (id(4), vec![id(3)]),
        ]);
        assert_eq!(unit(id(4), &links), [id(1), id(2), id(3), id(4)]);
        assert_eq!(unit(id(9), &links), [id(9)]);
    }

    #[test]
    fn a_script_choice_wins() {
        let a = Candidate { player: id(1), at: at(0.0), remote: true };
        let b = Candidate { player: id(2), at: at(500.0), remote: true };
        assert_eq!(choose(None, at(0.0), &[a, b], Some(Some(id(2)))), Some(id(2)));
        assert_eq!(choose(Some(id(1)), at(0.0), &[a, b], Some(None)), None);
        assert_eq!(choose(None, at(0.0), &[a, b], Some(Some(id(9)))), None);
    }
}
