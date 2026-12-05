use std::time::Duration;

use bevy::platform::collections::{HashMap, HashSet};
use playlibre_instance::{ClassKind, InstanceId, InstanceTree, Vec3};
use playlibre_script::names;
use web_time::Instant;

pub(crate) const REACH: f32 = 40.0;
pub(crate) const KEEP: f32 = 50.0;
const CLOSER: f32 = 5.0;
pub(crate) const MOST: usize = 64;
pub(crate) const EVERY: u32 = 10;
pub(crate) const COOL: Duration = Duration::from_secs(1);
pub(crate) const MOST_SPEED: f32 = 500.0;
pub(crate) const MOST_SPIN: f32 = 100.0;

#[derive(Debug, Clone, Copy)]
pub(crate) struct Owned {
    pub player: InstanceId,
    pub heard: bool,
    pub placed: (Vec3, Vec3),
    pub velocity: Vec3,
    pub spin: Vec3,
}

#[derive(Default)]
pub(crate) struct Owners {
    pub explicit: HashMap<InstanceId, Option<InstanceId>>,
    pub owned: HashMap<InstanceId, Owned>,
    pub cool: HashMap<InstanceId, Instant>,
    pub pushed: HashSet<InstanceId>,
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
    if t.name(part) == Ok(names::character::ROOT_PART)
        || t.class(part).is_ok_and(|c| matches!(c, ClassKind::Seat | ClassKind::VehicleSeat))
    {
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

impl Owners {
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
    fn a_script_choice_wins() {
        let a = Candidate { player: id(1), at: at(0.0), remote: true };
        let b = Candidate { player: id(2), at: at(500.0), remote: true };
        assert_eq!(choose(None, at(0.0), &[a, b], Some(Some(id(2)))), Some(id(2)));
        assert_eq!(choose(Some(id(1)), at(0.0), &[a, b], Some(None)), None);
        assert_eq!(choose(None, at(0.0), &[a, b], Some(Some(id(9)))), None);
    }
}
