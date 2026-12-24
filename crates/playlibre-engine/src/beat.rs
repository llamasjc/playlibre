//! A beat 60 times a second, however many frames are drawn.
//!
//! Upkeep that goes a small step at a time (looking over a share of the
//! parts, tidying up, asking scripts for a setting) was made for 60 frames a
//! second. Done every frame it takes several times as long at 300, and
//! nobody can tell that it goes faster.

/// How long a beat lasts, in seconds.
const BEAT: f64 = 1.0 / 60.0;

#[derive(Debug, Clone, Copy)]
#[cfg_attr(feature = "view", derive(bevy::prelude::Resource))]
pub(crate) struct Beat {
    waited: f64,
    due: bool,
    count: u32,
}

impl Default for Beat {
    /// (The first frame always has a beat.)
    fn default() -> Self {
        Self { waited: BEAT, due: true, count: 0 }
    }
}

impl Beat {
    /// Counts a frame that took `dt` seconds. Slower than 60 frames a
    /// second, and just above it, every frame has a beat.
    pub(crate) fn frame(&mut self, dt: f64) {
        self.waited += dt.max(0.0);
        self.due = self.waited >= BEAT * 0.9;
        if self.due {
            // (One that came a little early makes the next wait longer.)
            self.waited = (self.waited - BEAT).clamp(-BEAT * 0.1, BEAT * 0.5);
            self.count = self.count.wrapping_add(1);
        }
    }

    /// Whether this frame has a beat.
    pub(crate) fn due(&self) -> bool {
        self.due
    }

    /// Whether it has one, and it is the `every`th.
    #[cfg(feature = "view")]
    pub(crate) fn every(&self, every: u32) -> bool {
        self.due && self.count.is_multiple_of(every)
    }

    /// How many beats there were.
    pub(crate) fn count(&self) -> u32 {
        self.count
    }
}

#[cfg(feature = "view")]
pub(crate) fn count_frame(
    mut beat: bevy::prelude::ResMut<Beat>,
    time: bevy::prelude::Res<bevy::time::Time<bevy::time::Real>>,
) {
    beat.frame(time.delta_secs_f64());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn beats(fps: f64, seconds: f64) -> u32 {
        let mut beat = Beat::default();
        (0..(fps * seconds) as u32).for_each(|_| beat.frame(1.0 / fps));
        beat.count()
    }

    #[test]
    fn slow_frames_all_have_a_beat_and_fast_ones_share_them() {
        assert_eq!(beats(30.0, 10.0), 300);
        assert_eq!(beats(60.0, 10.0), 600);
        for fps in [75.0, 144.0, 240.0, 500.0, 1000.0] {
            let n = beats(fps, 10.0);
            assert!((598..=602).contains(&n), "{n} beats in 10 s at {fps} fps");
        }
    }
}
