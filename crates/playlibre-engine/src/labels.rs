//! Names and health bars over characters' heads, as humanoids' settings
//! ask: `DisplayDistanceType`, `NameDisplayDistance`,
//! `HealthDisplayDistance`, `HealthDisplayType`, `NameOcclusion` and
//! `DisplayName`, with the viewing player's own display distances.

use bevy::tasks::{ComputeTaskPool, ParallelSlice};
use playlibre_instance::geometry::raycast_close;
use playlibre_instance::{ClassKind, InstanceId, InstanceTree, Property, PropertyValue, Vec3};

/// The usual display distance, in studs.
const USUAL_DISTANCE: f64 = 100.0;
/// How far over the top of the head the label sits, in studs.
const ABOVE_HEAD: f32 = 1.2;

/// One label to draw.
#[derive(Debug, Clone, PartialEq)]
pub struct Label {
    /// The humanoid it is for.
    pub humanoid: InstanceId,
    pub head: InstanceId,
    /// Where it goes (just over the head).
    pub at: Vec3,
    /// The name, when it shows.
    pub name: Option<String>,
    /// How much health is left, 0 to 1, when the bar shows.
    pub health: Option<f32>,
}

// Enum values, as scripts' enumerations number them.
const VIEWER: f64 = 0.0;
const SUBJECT: f64 = 1.0;
const NO_DISPLAY: f64 = 2.0;
const WHEN_DAMAGED: f64 = 0.0;
const ALWAYS_ON: f64 = 1.0;
const ALWAYS_OFF: f64 = 2.0;
const NO_OCCLUSION: f64 = 0.0;
const ENEMY_OCCLUSION: f64 = 1.0;

fn number(tree: &InstanceTree, id: InstanceId, key: &str) -> Option<f64> {
    match tree.get_extra(id, key) {
        Ok(Some(PropertyValue::Number(n))) => Some(n),
        _ => None,
    }
}

fn text(tree: &InstanceTree, id: InstanceId, key: &str) -> Option<String> {
    match tree.get_extra(id, key) {
        Ok(Some(PropertyValue::String(s))) if !s.is_empty() => Some(s),
        _ => None,
    }
}

/// The viewing player's name and health display distances (theirs, or
/// the starter player's for everyone).
fn viewer_distances(tree: &InstanceTree, viewer: Option<InstanceId>) -> (f64, f64) {
    let starter = tree.service(ClassKind::StarterPlayer);
    let pick = |key| {
        viewer
            .and_then(|p| number(tree, p, key))
            .or_else(|| starter.and_then(|s| number(tree, s, key)))
            .unwrap_or(USUAL_DISTANCE)
    };
    (pick("NameDisplayDistance"), pick("HealthDisplayDistance"))
}

/// The player whose character `model` is.
fn player_of(tree: &InstanceTree, model: InstanceId) -> Option<InstanceId> {
    let players = tree.service(ClassKind::Players)?;
    tree.children(players)
        .ok()?
        .iter()
        .copied()
        .find(|p| tree.get_ref(*p, Property::Character) == Some(model))
}

/// Whether two players are on different teams.
fn enemies(tree: &InstanceTree, a: Option<InstanceId>, b: Option<InstanceId>) -> bool {
    let (Some(a), Some(b)) = (a, b) else { return false };
    let neutral = |p| tree.get_bool(p, Property::Neutral).unwrap_or(true);
    if neutral(a) || neutral(b) {
        return false;
    }
    tree.get_color(a, Property::TeamColor) != tree.get_color(b, Property::TeamColor)
}

const SIGHT_FOR: f64 = 0.1;

#[derive(Default)]
pub struct Sight {
    kept: std::collections::HashMap<InstanceId, (f64, bool)>,
}

impl Sight {
    pub fn hidden(&mut self, now: f64, humanoid: InstanceId, cast: &mut dyn FnMut() -> bool) -> bool {
        if let Some(hidden) = self.kept(now, humanoid) {
            return hidden;
        }
        let hidden = cast();
        self.keep(now, humanoid, hidden);
        hidden
    }

    fn kept(&self, now: f64, humanoid: InstanceId) -> Option<bool> {
        let after = SIGHT_FOR * (1.0 + (humanoid.to_bits() % 16) as f64 / 32.0);
        let &(then, hidden) = self.kept.get(&humanoid)?;
        (0.0..after).contains(&(now - then)).then_some(hidden)
    }

    fn keep(&mut self, now: f64, humanoid: InstanceId, hidden: bool) {
        if self.kept.len() > 4096 {
            self.kept.retain(|_, (then, _)| (0.0..SIGHT_FOR * 2.0).contains(&(now - *then)));
        }
        self.kept.insert(humanoid, (now, hidden));
    }
}

/// The labels to draw for a player viewing from `eye`. `viewer` is the
/// viewing player and `own` their character, which gets no label.
pub fn labels(
    tree: &InstanceTree,
    eye: Vec3,
    viewer: Option<InstanceId>,
    own: Option<InstanceId>,
) -> Vec<Label> {
    labels_with(tree, eye, viewer, own, None)
}

pub fn labels_with(
    tree: &InstanceTree,
    eye: Vec3,
    viewer: Option<InstanceId>,
    own: Option<InstanceId>,
    mut sight: Option<(&mut Sight, f64)>,
) -> Vec<Label> {
    let humanoids = tree.descendants_of_class(tree.workspace(), ClassKind::Humanoid);
    if humanoids.is_empty() {
        return Vec::new();
    }
    let (viewer_names, viewer_health) = viewer_distances(tree, viewer);
    let mut out = Vec::new();
    let mut checks = Vec::new();
    for h in humanoids {
        let Some(model) = tree.parent(h).ok().flatten().filter(|m| tree.class(*m) == Ok(ClassKind::Model))
        else {
            continue;
        };
        if Some(model) == own {
            continue;
        }
        let kind = number(tree, h, "DisplayDistanceType").unwrap_or(VIEWER);
        if kind == NO_DISPLAY {
            continue;
        }
        let Some(head) = tree
            .find_first_child(model, "Head")
            .ok()
            .flatten()
            .filter(|p| tree.class(*p).is_ok_and(|c| c.is_physical()))
        else {
            continue;
        };
        let (Some(pos), Some(size)) =
            (tree.get_vec3(head, Property::Position), tree.get_vec3(head, Property::Size))
        else {
            continue;
        };
        if tree.get_number(head, Property::Transparency).unwrap_or(0.0) >= 1.0 {
            continue;
        }
        let health = tree.get_number(h, Property::Health).unwrap_or(100.0);
        let max = tree.get_number(h, Property::MaxHealth).unwrap_or(100.0);
        if health <= 0.0 {
            continue;
        }
        let (name_reach, health_reach) = if kind == SUBJECT {
            (
                number(tree, h, "NameDisplayDistance").unwrap_or(USUAL_DISTANCE),
                number(tree, h, "HealthDisplayDistance").unwrap_or(USUAL_DISTANCE),
            )
        } else {
            (viewer_names, viewer_health)
        };
        let distance = f64::from((pos - eye).length());
        let player = player_of(tree, model);
        let name = (distance <= name_reach).then(|| {
            text(tree, h, "DisplayName")
                .or_else(|| player.and_then(|p| text(tree, p, "DisplayName")))
                .unwrap_or_else(|| tree.name(model).unwrap_or_default().to_owned())
        });
        let shows_health = match number(tree, h, "HealthDisplayType").unwrap_or(WHEN_DAMAGED) {
            ALWAYS_ON => true,
            ALWAYS_OFF => false,
            _ => health < max,
        };
        let health = (shows_health && distance <= health_reach && max > 0.0)
            .then(|| (health / max).clamp(0.0, 1.0) as f32);
        if name.as_deref().is_none_or(str::is_empty) && health.is_none() {
            continue;
        }
        let at = pos + Vec3::new(0.0, size.y / 2.0 + ABOVE_HEAD, 0.0);
        let occlusion = number(tree, h, "NameOcclusion").unwrap_or(2.0);
        let hides =
            occlusion != NO_OCCLUSION && (occlusion != ENEMY_OCCLUSION || enemies(tree, viewer, player));
        if hides {
            match sight.as_ref().and_then(|(sight, now)| sight.kept(*now, h)) {
                Some(true) => continue,
                Some(false) => {}
                None => checks.push((out.len(), pos, model)),
            }
        }
        out.push(Label { humanoid: h, head, at, name: name.filter(|n| !n.is_empty()), health });
    }
    if checks.is_empty() {
        return out;
    }
    let mut gone = vec![false; out.len()];
    for (check, hidden) in checks.iter().zip(hidden(tree, eye, own, &checks)) {
        gone[check.0] = hidden;
        if let Some((sight, now)) = sight.as_mut() {
            sight.keep(*now, out[check.0].humanoid, hidden);
        }
    }
    let mut gone = gone.into_iter();
    out.retain(|_| !gone.next().unwrap_or(false));
    out
}

const SHARED_CHECKS: usize = 16;

fn hidden(
    tree: &InstanceTree,
    eye: Vec3,
    own: Option<InstanceId>,
    checks: &[(usize, Vec3, InstanceId)],
) -> Vec<bool> {
    tree.with_part_index(|index| {
        let blocked = |&(_, pos, model): &(usize, Vec3, InstanceId)| {
            let solid = |p: InstanceId| {
                !tree.is_descendant_of(p, model).unwrap_or(false)
                    && own.is_none_or(|o| !tree.is_descendant_of(p, o).unwrap_or(false))
                    && tree.get_number(p, Property::Transparency).unwrap_or(0.0) < 0.01
            };
            raycast_close(tree, index, eye, (pos - eye) * 0.98, solid).is_some()
        };
        match ComputeTaskPool::try_get() {
            Some(pool) if checks.len() >= SHARED_CHECKS && pool.thread_num() > 1 => {
                let size = checks.len().div_ceil(pool.thread_num() * 4).max(2);
                checks
                    .par_chunk_map(pool, size, |_, part| part.iter().map(blocked).collect::<Vec<_>>())
                    .concat()
            }
            _ => checks.iter().map(blocked).collect(),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sight_is_kept_a_moment() {
        let mut sight = Sight::default();
        let h = InstanceId::from_bits(7);
        let mut casts = 0;
        let mut hidden = true;
        for frame in 0..30 {
            let mut cast = || {
                casts += 1;
                hidden
            };
            assert!(sight.hidden(f64::from(frame) / 100.0, h, &mut cast));
        }
        assert!((2..=3).contains(&casts), "{casts}");
        hidden = false;
        let mut cast = || hidden;
        assert!(!sight.hidden(1.0, h, &mut cast));
    }
}
