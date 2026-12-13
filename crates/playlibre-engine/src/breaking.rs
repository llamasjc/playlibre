//! Breakable parts: shattering them into loose pieces, and clearing the
//! pieces away again.

use std::collections::{HashMap, VecDeque};

use playlibre_instance::{ClassKind, InstanceId, InstanceTree, Property, PropertyValue, Rotation, Vec3};

use crate::physics::Physics;

/// The most pieces one part breaks into.
const MOST_PIECES: usize = 27;
/// No piece is thinner than this, in studs.
const THINNEST: f32 = 0.4;
/// How long pieces stay before they go, in seconds.
const PIECE_LIFE: f32 = 6.0;
/// How long pieces take to fade out at the end of their life.
const FADE: f32 = 1.0;
/// Fading goes in this many steps, so few changes are sent.
const FADE_STEPS: f32 = 4.0;
/// The most pieces in the world at once: the oldest go first.
const MOST_ALIVE: usize = 400;
/// How often breakable parts are looked for, in seconds.
const LOOK_EVERY: f32 = 1.0;
/// Pieces of a shattered part fly apart this fast, in studs per second.
const SCATTER: f32 = 8.0;

#[derive(Debug)]
struct Piece {
    id: InstanceId,
    age: f32,
    transparency: f32,
}

/// Breakable parts and the pieces left by broken ones.
#[derive(Debug, Default)]
pub struct Breaking {
    breakable: Vec<InstanceId>,
    look_in: f32,
    pieces: VecDeque<Piece>,
    seed: u64,
}

impl Breaking {
    /// The breakable parts, as of the last look.
    pub fn breakable(&self) -> &[InstanceId] {
        &self.breakable
    }

    /// Looks for breakable parts now and then.
    pub fn look(&mut self, tree: &InstanceTree, dt: f32) {
        self.look_in -= dt;
        if self.look_in > 0.0 {
            return;
        }
        self.look_in = LOOK_EVERY;
        self.breakable = tree
            .descendants_of_class(tree.workspace(), ClassKind::Part)
            .into_iter()
            .filter(|p| tree.get_bool(*p, Property::Breakable) == Some(true))
            .collect();
    }

    /// Breakable parts among `pairs` that started touching something
    /// faster than their break speed, going by `before`, the velocities
    /// before the step.
    pub fn hit(
        &self,
        tree: &InstanceTree,
        pairs: &[(InstanceId, InstanceId)],
        before: &HashMap<InstanceId, Vec3>,
    ) -> Vec<InstanceId> {
        let speed = |id: &InstanceId| before.get(id).copied().unwrap_or_default();
        let mut hit = Vec::new();
        for (a, b) in pairs {
            let closing = (speed(a) - speed(b)).length();
            for part in [a, b] {
                if tree.get_bool(*part, Property::Breakable) == Some(true)
                    && closing >= tree.get_number(*part, Property::BreakSpeed).unwrap_or(50.0) as f32
                    && !hit.contains(part)
                {
                    hit.push(*part);
                }
            }
        }
        hit
    }

    /// Shatters `part` into loose pieces that fly apart from `from` (its
    /// middle if `None`), and returns them. The part itself is destroyed.
    pub fn shatter(
        &mut self,
        tree: &mut InstanceTree,
        physics: &mut Physics,
        part: InstanceId,
        from: Option<Vec3>,
    ) -> Vec<InstanceId> {
        if tree.is_destroyed(part).unwrap_or(true) || tree.class(part) != Ok(ClassKind::Part) {
            return Vec::new();
        }
        let (Some(pos), Some(size)) =
            (tree.get_vec3(part, Property::Position), tree.get_vec3(part, Property::Size))
        else {
            return Vec::new();
        };
        let orientation = tree.get_vec3(part, Property::Orientation).unwrap_or_default();
        let turn = Rotation::from_orientation(orientation);
        let parent = tree.parent(part).ok().flatten().unwrap_or(tree.workspace());
        let copied: Vec<(Property, PropertyValue)> = [
            Property::Color,
            Property::Material,
            Property::Transparency,
            Property::Reflectance,
            Property::CastShadow,
            Property::CanCollide,
            Property::CanTouch,
            Property::CanQuery,
            Property::CollisionGroup,
        ]
        .into_iter()
        .filter_map(|p| tree.get(part, p).ok().map(|v| (p, v)))
        .collect();
        let transparency = tree.get_number(part, Property::Transparency).unwrap_or(0.0) as f32;
        let moving = physics.velocity(part);
        let from = from.unwrap_or(pos);
        let _ = tree.destroy(part);

        self.seed = self.seed.wrapping_add(part.to_bits() | 1);
        let mut rng = self.seed;
        let mut next = move || {
            rng = rng.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = rng;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            ((z ^ (z >> 31)) >> 40) as f32 / (1u64 << 24) as f32
        };

        let mut pieces = Vec::new();
        for (centre, piece_size) in cut(size, &mut next) {
            let Ok(id) = tree.create(ClassKind::Part, "Piece") else { continue };
            let at = pos + turn.apply(centre);
            let _ = tree.set(id, Property::Size, PropertyValue::Vec3(piece_size));
            let _ = tree.set(id, Property::Position, PropertyValue::Vec3(at));
            let _ = tree.set(id, Property::Orientation, PropertyValue::Vec3(orientation));
            let _ = tree.set(id, Property::Anchored, PropertyValue::Bool(false));
            for (p, v) in &copied {
                let _ = tree.set(id, *p, v.clone());
            }
            let _ = tree.set_parent(id, Some(parent));
            let jitter = Vec3::new(next() - 0.5, next() - 0.5, next() - 0.5);
            let out = (at - from).normalize_or_zero();
            let away = if out == Vec3::ZERO { Vec3::new(0.0, 1.0, 0.0) } else { out } + jitter;
            physics.set_velocity(id, moving + away * SCATTER);
            let spin = Vec3::new(next() - 0.5, next() - 0.5, next() - 0.5) * 8.0;
            physics.set_angular_velocity(id, spin);
            self.pieces.push_back(Piece { id, age: 0.0, transparency });
            pieces.push(id);
        }
        while self.pieces.len() > MOST_ALIVE {
            if let Some(old) = self.pieces.pop_front() {
                let _ = tree.destroy(old.id);
            }
        }
        self.breakable.retain(|p| *p != part);
        pieces
    }

    /// Ages the pieces: old ones fade out and go.
    pub fn clear_pieces(&mut self, tree: &mut InstanceTree, dt: f32) {
        self.pieces.retain_mut(|piece| {
            if tree.is_destroyed(piece.id).unwrap_or(true) {
                return false;
            }
            let was = fade_step(piece.age);
            piece.age += dt;
            if piece.age >= PIECE_LIFE {
                let _ = tree.destroy(piece.id);
                return false;
            }
            let now = fade_step(piece.age);
            if now != was {
                let t = piece.transparency + (1.0 - piece.transparency) * now / FADE_STEPS;
                let _ = tree.set(piece.id, Property::Transparency, PropertyValue::Number(t as f64));
            }
            true
        });
    }

    /// How many pieces are left.
    pub fn piece_count(&self) -> usize {
        self.pieces.len()
    }
}

fn fade_step(age: f32) -> f32 {
    (((age - (PIECE_LIFE - FADE)) / FADE).clamp(0.0, 1.0) * FADE_STEPS).floor()
}

/// Cuts a box of `size` into blocks: their middles (from the box's middle)
/// and sizes.
fn cut(size: Vec3, next: &mut impl FnMut() -> f32) -> Vec<(Vec3, Vec3)> {
    let size = Vec3::new(size.x.max(0.05), size.y.max(0.05), size.z.max(0.05));
    let edge = (size.x * size.y * size.z / MOST_PIECES as f32).cbrt().max(THINNEST);
    let count = |s: f32| ((s / edge).round() as usize).clamp(1, 3);
    let mut splits = [Vec::new(), Vec::new(), Vec::new()];
    for (s, splits) in [size.x, size.y, size.z].into_iter().zip(splits.iter_mut()) {
        let n = count(s);
        let cell = s / n as f32;
        let mut cuts = vec![-s / 2.0];
        for i in 1..n {
            cuts.push(-s / 2.0 + cell * (i as f32 + (next() - 0.5) * 0.5));
        }
        cuts.push(s / 2.0);
        *splits = cuts.windows(2).map(|w| ((w[0] + w[1]) / 2.0, w[1] - w[0])).collect();
    }
    let mut blocks = Vec::new();
    for &(x, sx) in &splits[0] {
        for &(y, sy) in &splits[1] {
            for &(z, sz) in &splits[2] {
                blocks.push((Vec3::new(x, y, z), Vec3::new(sx, sy, sz)));
            }
        }
    }
    blocks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pieces_fill_the_box() {
        let mut n = 0.3;
        let mut next = || {
            n = (n * 7.1f32).fract();
            n
        };
        let size = Vec3::new(6.0, 4.0, 1.0);
        let blocks = cut(size, &mut next);
        assert!(blocks.len() > 4 && blocks.len() <= MOST_PIECES);
        let volume: f32 = blocks.iter().map(|(_, s)| s.x * s.y * s.z).sum();
        assert!((volume - 24.0).abs() < 0.01);
        for (c, s) in blocks {
            assert!(
                c.x.abs() + s.x / 2.0 <= 3.001
                    && c.y.abs() + s.y / 2.0 <= 2.001
                    && c.z.abs() + s.z / 2.0 <= 0.501
            );
        }
    }
}
