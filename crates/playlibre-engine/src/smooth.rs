//! Smooth movement of what the host moves, on a joined computer.
//!
//! Every move the host sends is stamped with the host's clock. A joined
//! computer keeps the last few moves of each part and draws the part a
//! little in the past (the *delay*), between the two moves around that
//! moment. Moves then show at the pace the host made them, however
//! unevenly the network delivers them: a late or lost move is covered by
//! the ones around it. When the newest move is older than the moment
//! drawn (moves stopped coming), the part carries on along its last
//! heading for a short while at most, then waits.
//!
//! The delay follows the network: it is about one and a half of the
//! host's step apart, plus twice how unevenly moves arrive, kept between
//! [`LEAST_DELAY`] and [`MOST_DELAY`]. A part the host moves only now and
//! then (a script that sets it twice a second) is drawn further behind,
//! by its own [`Track::lag`], so it still goes smoothly from one place
//! to the next instead of hopping.
//!
//! A part a script here moves itself is left to that script until the
//! host moves it again (as the host's word on a property counts only
//! when it changes).

use std::collections::VecDeque;

use playlibre_instance::{Rotation, Vec3};

/// The least and most a joined computer draws moves behind the host, in
/// seconds.
pub const LEAST_DELAY: f64 = 0.05;
pub const MOST_DELAY: f64 = 0.35;
/// How long past its newest move a part may carry on along its heading,
/// in seconds (lost or late moves); after that it waits for the next.
pub const MOST_AHEAD: f64 = 0.1;
/// How many moves are kept for each part.
const KEPT: usize = 16;
/// The most a part moved only now and then is drawn further behind.
pub const MOST_LAG: f64 = 0.6;
const SETTLE: f64 = 0.1;
const MOST_EASE: f32 = 8.0;
/// A part that got nothing new for this long is forgotten.
const FORGET: f64 = 1.0;
/// How quickly the moment drawn may speed up or slow down to follow a
/// changed delay or clock: 10% faster or slower than real time at most.
const MOST_SKEW: f64 = 0.1;
/// A moment drawn this far from where it should be jumps there.
const RESYNC: f64 = 0.5;
/// How much each new reading moves the averages.
const AVERAGE: f64 = 0.05;
/// How quickly (seconds a second) the clock offset may grow again after
/// its lowest reading, for clocks that drift and routes that change.
const RELAX: f64 = 0.01;

/// The host's clock as seen from here, and the moment being drawn.
#[derive(Debug, Clone)]
pub struct Timeline {
    /// The lowest recent `arrival - stamp` (the fastest a move came).
    offset: Option<f64>,
    /// When `offset` was last read, here.
    offset_at: f64,
    /// How much later than the fastest moves usually arrive.
    jitter: f64,
    /// How far apart (host seconds) the host's stamps usually are.
    interval: f64,
    /// The newest stamp heard.
    newest: f64,
    /// The host moment being drawn, once started.
    shown: Option<f64>,
    /// Local time of the last [`advance`](Self::advance).
    shown_at: f64,
}

impl Default for Timeline {
    fn default() -> Self {
        Self {
            offset: None,
            offset_at: 0.0,
            jitter: 0.0,
            interval: 1.0 / 60.0,
            newest: f64::NEG_INFINITY,
            shown: None,
            shown_at: 0.0,
        }
    }
}

impl Timeline {
    /// Notes that a message stamped `stamp` (host seconds) arrived at
    /// `local` (seconds here).
    pub fn heard(&mut self, stamp: f64, local: f64) {
        if !stamp.is_finite() || !local.is_finite() {
            return;
        }
        let sample = local - stamp;
        match self.offset {
            None => self.offset = Some(sample),
            Some(offset) => {
                let relaxed = offset + RELAX * (local - self.offset_at).max(0.0);
                let offset = relaxed.min(sample);
                self.offset = Some(offset);
                self.jitter += ((sample - offset) - self.jitter) * AVERAGE;
            }
        }
        self.offset_at = local;
        if stamp > self.newest {
            if self.newest.is_finite() {
                let gap = (stamp - self.newest).min(0.5);
                self.interval += (gap - self.interval) * AVERAGE;
            }
            self.newest = stamp;
        }
    }

    /// How far behind the host moves are drawn now, in seconds.
    pub fn delay(&self) -> f64 {
        (self.interval * 1.5 + self.jitter * 2.0).clamp(LEAST_DELAY, MOST_DELAY)
    }

    /// The host moment to draw at `local`: it runs with this computer's
    /// clock, a little faster or slower while it catches up with where
    /// it should be. `None` before anything was heard.
    pub fn advance(&mut self, local: f64) -> Option<f64> {
        let offset = self.offset?;
        let goal = local - offset - self.delay();
        let shown = match self.shown {
            Some(shown) => {
                let dt = (local - self.shown_at).max(0.0);
                let next = shown + dt;
                if (goal - next).abs() > RESYNC {
                    goal
                } else {
                    let most = dt * MOST_SKEW;
                    next + (goal - next).clamp(-most, most)
                }
            }
            None => goal,
        };
        self.shown = Some(shown);
        self.shown_at = local;
        Some(shown)
    }

    /// The newest stamp heard.
    pub fn newest(&self) -> Option<f64> {
        self.newest.is_finite().then_some(self.newest)
    }

    /// The moment last drawn (host seconds).
    pub fn shown(&self) -> Option<f64> {
        self.shown
    }
}

/// One move of a part: where it was at a host moment.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Snap {
    pub at: f64,
    pub position: Vec3,
    pub orientation: Vec3,
}

/// A part's recent moves, oldest first.
#[derive(Debug, Clone, Default)]
pub struct Track {
    snaps: VecDeque<Snap>,
    /// How far apart (host seconds) this part's moves usually are.
    gap: Option<f64>,
    /// How much further behind than the others this part is drawn.
    lag: f64,
    /// The moment last drawn.
    last: Option<f64>,
    off: Vec3,
    guess: Option<(Vec3, Vec3, f64)>,
    /// Where it was last put, to tell when something else moved it.
    pub drawn: Option<(Vec3, Vec3)>,
    /// Where it was the frame before.
    pub before: Option<(Vec3, Vec3)>,
}

impl Track {
    /// A track for a part that is at `now` (where it's drawn) at host
    /// moment `shown`, and moves to `snap`.
    pub fn starting(shown: Option<f64>, position: Vec3, orientation: Vec3, snap: Snap) -> Self {
        let mut snaps = VecDeque::with_capacity(4);
        // It sets off from where it's drawn now, or (when the moment drawn
        // is already past the move, or unknown) one step before the move.
        let from = shown.filter(|s| *s < snap.at).unwrap_or(snap.at - 1.0 / 60.0);
        snaps.push_back(Snap { at: from, position, orientation });
        snaps.push_back(snap);
        Self { snaps, ..Self::default() }
    }

    /// A track that holds still at `snap`.
    pub fn at(snap: Snap) -> Self {
        Self {
            snaps: VecDeque::from([snap]),
            drawn: Some((snap.position, snap.orientation)),
            ..Self::default()
        }
    }

    /// How much further behind than the others this part is drawn now.
    #[cfg(test)]
    pub fn lag(&self) -> f64 {
        self.lag
    }

    /// Adds a move; one older than the newest is put in its place in time,
    /// and one with the same stamp replaces it.
    pub fn push(&mut self, snap: Snap) {
        if let Some(newest) = self.snaps.back().filter(|n| n.at < snap.at) {
            let gap = snap.at - newest.at;
            self.gap = (gap <= FORGET).then(|| self.gap.map_or(gap, |g| g + (gap - g) * 0.3));
        }
        match self.snaps.iter().rposition(|s| s.at <= snap.at) {
            Some(i) if self.snaps[i].at == snap.at => self.snaps[i] = snap,
            Some(i) => self.snaps.insert(i + 1, snap),
            None => self.snaps.push_front(snap),
        }
        while self.snaps.len() > KEPT {
            self.snaps.pop_front();
        }
    }

    /// How fast `at` went along with it in the last frame, `dt` seconds long.
    pub fn carries(&self, at: Vec3, dt: f32) -> Vec3 {
        let (Some(was), Some(now)) = (self.before, self.drawn) else { return Vec3::ZERO };
        if was == now || dt <= 0.0 {
            return Vec3::ZERO;
        }
        let turn = Rotation::from_orientation(now.1) * Rotation::from_orientation(was.1).transpose();
        (now.0 + turn.apply(at - was.0) - at) * (1.0 / dt)
    }

    /// The newest move.
    pub fn newest(&self) -> Option<&Snap> {
        self.snaps.back()
    }

    /// Where the part is to be drawn when the others are drawn at host
    /// moment `t`, `delay` behind the host, and whether it can be
    /// forgotten (it has stood still a good while). Moves older than the
    /// one before the moment drawn are dropped.
    pub fn sample(&mut self, t: f64, delay: f64) -> Option<(Vec3, Vec3, bool)> {
        let step = self.last.map_or(0.0, |l| (t - l).max(0.0));
        self.last = Some(t);
        let want = self.gap.map_or(0.0, |g| (g * 1.25 - delay).clamp(0.0, MOST_LAG));
        let most = step * MOST_SKEW;
        self.lag += (want - self.lag).clamp(-most, most);
        // While it waits at its newest move, it can fall further behind at
        // once without showing: it then sets off on the next move from
        // there, rather than hopping most of the way.
        if let Some(newest) = self.snaps.back()
            && want > self.lag
            && t - self.lag > newest.at
        {
            self.lag = want.min(t - newest.at);
        }
        let (position, orientation, rested, going) = self.at_moment(t - self.lag)?;
        let newest = self.snaps.back().map_or(f64::NEG_INFINITY, |n| n.at);
        self.off = self.off * (-step / SETTLE).exp() as f32;
        if let Some((was, speed, from)) = self.guess.take()
            && (going.is_none() || from != newest)
        {
            let off = self.off + was + speed * step as f32 - position;
            self.off = if off.length() < MOST_EASE { off } else { Vec3::ZERO };
        }
        if self.off.length() < 0.01 {
            self.off = Vec3::ZERO;
        }
        self.guess = going.map(|speed| (position, speed, newest));
        let settled = self.off == Vec3::ZERO;
        let forget = rested && settled && t - self.lag - newest > FORGET;
        Some((position + self.off, orientation, forget))
    }

    /// Where the part is at host moment `t`, and whether it rests there
    /// (nothing newer to go to, and done carrying on).
    fn at_moment(&mut self, t: f64) -> Option<(Vec3, Vec3, bool, Option<Vec3>)> {
        while self.snaps.len() > 3 && self.snaps[2].at <= t {
            self.snaps.pop_front();
        }
        let first = *self.snaps.front()?;
        if t <= first.at || self.snaps.len() == 1 {
            let rested = self.snaps.len() == 1 && t >= first.at;
            return Some((first.position, first.orientation, rested, None));
        }
        let i = self.snaps.iter().rposition(|s| s.at <= t).unwrap_or(0);
        if i + 1 < self.snaps.len() {
            let (a, b) = (self.snaps[i], self.snaps[i + 1]);
            let before = i.checked_sub(1).map(|j| self.snaps[j]);
            let after = self.snaps.get(i + 2).copied();
            let span = b.at - a.at;
            let k = ((t - a.at) / span) as f32;
            let along = (b.position - a.position) / span as f32;
            let from = slope(before, a, Some(b)).unwrap_or(along) * span as f32;
            let to = slope(Some(a), b, after).unwrap_or(along) * span as f32;
            let turn = Rotation::from_orientation(a.orientation)
                .slerp(Rotation::from_orientation(b.orientation), k)
                .to_orientation();
            return Some((curve(a.position, from, b.position, to, k), turn, false, None));
        }
        // Past the newest move: carry on along the last heading a little.
        let n = self.snaps.len();
        let (a, b) = (self.snaps[n - 2], self.snaps[n - 1]);
        let ahead = t - b.at;
        let span = b.at - a.at;
        let still = (b.position - a.position).length() < 1e-4;
        // Only parts moved every step or so carry on: one moved now and
        // then waits (its lag covers the time between its moves).
        if still || !(1.0 / 240.0..=0.25).contains(&span) || ahead >= MOST_AHEAD * 4.0 {
            return Some((b.position, b.orientation, true, None));
        }
        let velocity = (b.position - a.position) / span as f32;
        let position = b.position + velocity * ahead.min(MOST_AHEAD) as f32;
        let speed = if ahead < MOST_AHEAD { velocity } else { Vec3::ZERO };
        Some((position, b.orientation, false, Some(speed)))
    }
}

fn slope(before: Option<Snap>, at: Snap, after: Option<Snap>) -> Option<Vec3> {
    let speed = |a: Snap, b: Snap| (b.at > a.at).then(|| (b.position - a.position) / (b.at - a.at) as f32);
    let came = before.and_then(|b| speed(b, at));
    let goes = after.and_then(|a| speed(at, a));
    match (came, goes) {
        (Some(c), Some(g)) if c.dot(g) < 0.0 => Some(Vec3::ZERO),
        (Some(c), Some(g)) => {
            let mean = (c + g) * 0.5;
            let most = c.length().min(g.length()) * 3.0;
            let length = mean.length();
            Some(if length > most { mean * (most / length) } else { mean })
        }
        _ => None,
    }
}

fn curve(a: Vec3, from: Vec3, b: Vec3, to: Vec3, k: f32) -> Vec3 {
    let (k2, k3) = (k * k, k * k * k);
    a * (2.0 * k3 - 3.0 * k2 + 1.0) + from * (k3 - 2.0 * k2 + k) + b * (3.0 * k2 - 2.0 * k3) + to * (k3 - k2)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap(at: f64, x: f32) -> Snap {
        Snap { at, position: Vec3::new(x, 0.0, 0.0), orientation: Vec3::ZERO }
    }

    #[test]
    fn moves_are_drawn_between_the_two_around_the_moment() {
        let mut track = Track::at(snap(0.0, 0.0));
        track.push(snap(0.1, 10.0));
        let (at, _, rested, _) = track.at_moment(0.05).unwrap();
        assert!((at.x - 5.0).abs() < 1e-4);
        assert!(!rested);
    }

    #[test]
    fn a_late_move_takes_its_place_in_time() {
        let mut track = Track::at(snap(0.0, 0.0));
        track.push(snap(0.2, 20.0));
        track.push(snap(0.1, 13.0));
        let (at, _, _, _) = track.at_moment(0.1).unwrap();
        assert!((at.x - 13.0).abs() < 1e-4);
    }

    #[test]
    fn a_part_carries_on_only_a_little_past_its_newest_move() {
        let mut track = Track::at(snap(0.0, 0.0));
        track.push(snap(0.1, 1.0));
        // 10 studs a second, so 0.1 s ahead at most is one stud on.
        let (at, _, rested, _) = track.at_moment(0.15).unwrap();
        assert!((at.x - 1.5).abs() < 1e-3, "{at:?}");
        assert!(!rested);
        let (at, _, _, _) = track.at_moment(0.3).unwrap();
        assert!((at.x - 2.0).abs() < 1e-3, "{at:?}");
        // Then it waits where its last move put it.
        let (at, _, rested, _) = track.at_moment(1.0).unwrap();
        assert!((at.x - 1.0).abs() < 1e-3);
        assert!(rested);
    }

    #[test]
    fn a_part_that_stopped_rests_without_overshooting() {
        let mut track = Track::at(snap(0.0, 0.0));
        track.push(snap(0.1, 1.0));
        // The host says where it stopped: the same place, later.
        track.push(snap(0.15, 1.0));
        let (at, _, _, _) = track.at_moment(0.2).unwrap();
        assert!((at.x - 1.0).abs() < 1e-4);
    }

    #[test]
    fn a_part_moved_twice_a_second_goes_smoothly_rather_than_hopping() {
        // A script on the host puts a part 4 studs on every half second.
        let delay = 0.05;
        let mut track = Track::at(snap(0.0, 0.0));
        let mut shown = Vec::new();
        let mut next = 1;
        for frame in 0..600 {
            let t = frame as f64 / 60.0;
            // Each move arrives `delay` after it was made, as the moment
            // drawn sees it.
            while f64::from(next) * 0.5 <= t + delay {
                track.push(snap(f64::from(next) * 0.5, next as f32 * 4.0));
                next += 1;
            }
            shown.push(track.sample(t, delay).unwrap().0.x);
        }
        // Once it has found the pace, it never moves much more in a frame
        // than its speed (8 studs a second) allows, and never backward.
        let steps: Vec<f32> = shown.windows(2).skip(120).map(|w| w[1] - w[0]).collect();
        let most = steps.iter().copied().fold(0.0f32, f32::max);
        assert!(most < 8.0 / 60.0 * 1.3, "biggest step {most}");
        assert!(steps.iter().all(|s| *s >= -1e-4));
        assert!(track.lag() > 0.3 && track.lag() <= MOST_LAG);
    }

    #[test]
    fn the_moment_drawn_runs_smoothly_through_uneven_arrivals() {
        let mut line = Timeline::default();
        // Moves made 1/60 s apart arrive in uneven bunches.
        let mut shown = Vec::new();
        let mut local: f64 = 0.0;
        for step in 0..600 {
            let stamp = step as f64 / 60.0;
            let late = [0.0, 0.03, 0.0, 0.05, 0.01, 0.0][step % 6];
            local = local.max(100.0 + stamp + 0.04 + late);
            line.heard(stamp, local);
            shown.push(line.advance(local).unwrap());
        }
        // After settling, the moment drawn never goes backward and never
        // jumps ahead by much more than the time that passed.
        for pair in shown[120..].windows(2) {
            assert!(pair[1] >= pair[0] - 1e-9);
        }
        let delay = line.delay();
        assert!((LEAST_DELAY..=MOST_DELAY).contains(&delay));
        assert!(delay > 0.05, "jitter should raise the delay: {delay}");
    }

    #[test]
    fn a_part_going_round_a_corner_does_not_jerk() {
        let mut track = Track::at(Snap { at: 0.0, position: Vec3::ZERO, orientation: Vec3::ZERO });
        for i in 1..=12 {
            let at = f64::from(i) * 0.05;
            let position =
                if i <= 6 { Vec3::new(i as f32, 0.0, 0.0) } else { Vec3::new(6.0, 0.0, (i - 6) as f32) };
            track.push(Snap { at, position, orientation: Vec3::ZERO });
        }
        let at = |t: f64| track.clone().at_moment(t).unwrap().0;
        let dt = 1.0 / 2000.0;
        let speed = |t: f64| (at(t + dt) - at(t)) / dt as f32;
        let before = speed(0.3 - dt * 1.5);
        let after = speed(0.3 + dt * 0.5);
        assert!((after - before).length() < 2.0, "{before:?} {after:?}");
    }

    #[test]
    fn a_late_move_after_carrying_on_eases_back_instead_of_hopping() {
        let mut track = Track::at(snap(0.0, 0.0));
        for i in 1..=6 {
            track.push(snap(f64::from(i) / 60.0, i as f32 * 0.5));
        }
        let mut shown = Vec::new();
        for frame in 0..60 {
            let t = 0.1 + f64::from(frame) / 120.0;
            if frame == 12 {
                for i in 7..=20 {
                    track.push(snap(f64::from(i) / 60.0, 3.0 + (i - 6) as f32 * 0.1));
                }
            }
            shown.push(track.sample(t, 0.05).unwrap().0.x);
        }
        let most = shown.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
        assert!(most < 0.3, "biggest step {most}: {shown:?}");
        let at = (60..240).map(|frame| track.sample(0.1 + f64::from(frame) / 120.0, 0.05).unwrap().0).last();
        assert!(at.is_some_and(|at| (at.x - 4.4).abs() < 1e-3), "{at:?}");
    }
}
