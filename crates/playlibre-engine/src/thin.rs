//! How many frames apart things far from a phone's camera, or out of its
//! view, are brought up to date.

use playlibre_instance::Vec3;

/// The camera on a phone.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Eye {
    pub at: Vec3,
    pub ahead: Vec3,
}

const SIDE: f32 = 0.25;
const CLOSE: f32 = 15.0;
const BANDS: [(f32, u64); 3] = [(40.0, 1), (100.0, 2), (200.0, 3)];
const FARTHEST: u64 = 4;
const UNSEEN: u64 = 8;

impl Eye {
    pub fn new(at: Vec3, ahead: Vec3) -> Self {
        Self { at, ahead: ahead.normalize_or_zero() }
    }

    pub fn sees(&self, at: Vec3, size: f32) -> bool {
        let to = at - self.at;
        let d = to.length();
        d <= size || to.dot(self.ahead) >= SIDE * d - size
    }

    /// Frames apart for something at `at`, `size` studs across from its middle.
    pub fn every(&self, at: Vec3, size: f32) -> u64 {
        let near = ((at - self.at).length() - size).max(0.0);
        let every = BANDS.iter().find(|(d, _)| near < *d).map_or(FARTHEST, |(_, n)| *n);
        if self.sees(at, size) || near < CLOSE { every } else { (every * 2).clamp(FARTHEST, UNSEEN) }
    }
}

pub fn due(frame: u64, key: u64, every: u64) -> bool {
    every <= 1 || frame.wrapping_add(key).is_multiple_of(every)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn eye() -> Eye {
        Eye::new(Vec3::ZERO, Vec3::new(0.0, 0.0, -1.0))
    }

    #[test]
    fn near_and_seen_every_frame() {
        assert_eq!(eye().every(Vec3::new(0.0, 0.0, -20.0), 2.0), 1);
        assert_eq!(eye().every(Vec3::new(0.0, 0.0, 10.0), 2.0), 1);
    }

    #[test]
    fn far_and_behind_less_often() {
        let e = eye();
        assert_eq!(e.every(Vec3::new(0.0, 0.0, -70.0), 2.0), 2);
        assert_eq!(e.every(Vec3::new(0.0, 0.0, -500.0), 2.0), 4);
        assert_eq!(e.every(Vec3::new(0.0, 0.0, 70.0), 2.0), 4);
        assert_eq!(e.every(Vec3::new(0.0, 0.0, 500.0), 2.0), 8);
        assert!(!e.sees(Vec3::new(0.0, 0.0, 50.0), 2.0));
        assert!(e.sees(Vec3::new(0.0, 0.0, 50.0), 60.0));
    }

    #[test]
    fn each_gets_its_turn() {
        let hits = (0..8).filter(|f| due(*f, 3, 4)).count();
        assert_eq!(hits, 2);
        assert!((0..8).all(|f| due(f, 3, 1)));
    }
}
