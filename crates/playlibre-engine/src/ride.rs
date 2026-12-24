//! Keeps joined players' characters in their place on parts the host moves.
//!
//! Their computers see those parts a moment late, so a place in the world
//! they send would be behind the part by then. They also say where on the part
//! they are, and the host puts them there.

use playlibre_instance::{CFrame, InstanceId, InstanceTree, Property, Rotation, Vec3};
use web_time::Instant;

/// Seconds a character takes to get from one of its two places to the other.
const EASE: f32 = 0.2;
/// How far past a part's edges, and above it, a character still goes with it.
const BESIDE: f32 = 3.0;
const ABOVE: f32 = 24.0;

#[derive(Debug, Default)]
pub(crate) struct Ride {
    /// The part, and where on it the character is.
    on: Option<(InstanceId, Vec3)>,
    /// Where in the world that last was, and how far from where its computer said.
    spot: Vec3,
    off: Vec3,
    share: f32,
    heard: Option<Instant>,
}

fn place(tree: &InstanceTree, part: InstanceId) -> Option<CFrame> {
    let (pos, turn) = tree.pose(part)?;
    Some(CFrame::new(pos, Rotation::from_orientation(turn)))
}

/// Where on `part` the point `at` is, if a character there goes with it.
pub(crate) fn spot_on(tree: &InstanceTree, part: InstanceId, at: Vec3) -> Option<Vec3> {
    let place = place(tree, part)?;
    let spot = place.rot.transpose().apply(at - place.pos);
    goes_with(tree, part, spot).then_some(spot)
}

fn goes_with(tree: &InstanceTree, part: InstanceId, spot: Vec3) -> bool {
    let Some(size) = tree.get_vec3(part, Property::Size) else { return false };
    let up = tree.get_vec3(part, Property::Orientation).map(Rotation::from_orientation).unwrap_or_default();
    let up = up.transpose().apply(Vec3::new(0.0, 1.0, 0.0));
    let past = |spot: f32, size: f32, up: f32| {
        let (low, high) = (BESIDE - up.min(0.0) * ABOVE, BESIDE + up.max(0.0) * ABOVE);
        spot >= -size * 0.5 - low && spot <= size * 0.5 + high
    };
    tree.get_bool(part, Property::Anchored) == Some(false)
        && tree.get_bool(part, Property::CanCollide) != Some(false)
        && tree.is_descendant_of(part, tree.workspace()).unwrap_or(false)
        && !crate::net::in_body(tree, part)
        && past(spot.x, size.x, up.x)
        && past(spot.y, size.y, up.y)
        && past(spot.z, size.z, up.z)
}

impl Ride {
    /// Where the character is, when its computer has it at `pos` in the world and at `on` a part.
    pub(crate) fn put(
        &mut self,
        tree: &InstanceTree,
        pos: Vec3,
        on: Option<(InstanceId, Vec3)>,
        now: Instant,
    ) -> Vec3 {
        let gone = self.heard.map_or(0.0, |h| now.saturating_duration_since(h).as_secs_f32());
        self.heard = Some(now);
        let step = gone.min(0.1) / EASE;
        self.on = on.filter(|(part, spot)| goes_with(tree, *part, *spot));
        match self.on.and_then(|(part, spot)| Some(place(tree, part)?.point_to_world(spot))) {
            Some(spot) => {
                self.spot = spot;
                self.off = spot - pos;
                self.share = (self.share + step).min(1.0);
            }
            None => self.share = (self.share - step).max(0.0),
        }
        pos + self.off * self.share
    }

    /// The part the character is on.
    pub(crate) fn part(&self) -> Option<InstanceId> {
        self.on.map(|(part, _)| part)
    }

    /// How far the part took the character since the last look.
    pub(crate) fn went(&mut self, tree: &InstanceTree) -> Vec3 {
        let spot = self.on.and_then(|(part, spot)| Some(place(tree, part)?.point_to_world(spot)));
        let Some(spot) = spot else { return Vec3::ZERO };
        let went = spot - self.spot;
        self.spot = spot;
        went * self.share
    }
}
