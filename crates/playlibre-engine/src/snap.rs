use std::collections::VecDeque;

use bevy::platform::collections::HashMap;

pub(crate) const MARK: u8 = 0x02;
pub(crate) const ACK: u8 = 0x03;

const SCALE: f32 = 1024.0;
const HALF_TURN: i64 = 18_000;
const REACH: u64 = 64;
const KEEP: u64 = 2 * REACH;
const SENT: usize = 256;
const NEW_GENERATION: u8 = 1 << 6;
const NEW_BACK: u8 = 1 << 7;

pub(crate) type Values = [i64; 6];
type Part = (u64, Vec<(u64, Values)>);

pub(crate) fn write_varint(out: &mut Vec<u8>, mut n: u64) {
    while n >= 0x80 {
        out.push(n as u8 | 0x80);
        n >>= 7;
    }
    out.push(n as u8);
}

pub(crate) fn read_varint(bytes: &mut &[u8]) -> Option<u64> {
    let mut n = 0u64;
    for shift in (0..64).step_by(7) {
        let (&b, rest) = bytes.split_first()?;
        *bytes = rest;
        n |= u64::from(b & 0x7F) << shift;
        if b < 0x80 {
            return Some(n);
        }
    }
    None
}

fn zigzag(n: i64) -> u64 {
    ((n << 1) ^ (n >> 63)) as u64
}

fn unzigzag(n: u64) -> i64 {
    (n >> 1) as i64 ^ -((n & 1) as i64)
}

fn wrap(n: i64) -> i64 {
    n.wrapping_add(HALF_TURN).rem_euclid(2 * HALF_TURN) - HALF_TURN
}

fn turn(degrees: f32) -> i64 {
    let degrees = if degrees.abs() <= 180.0 { degrees } else { (degrees + 180.0).rem_euclid(360.0) - 180.0 };
    wrap((degrees * 100.0).round() as i64)
}

pub(crate) fn quantize(v: [f32; 6]) -> Option<Values> {
    if !v.iter().all(|v| v.is_finite()) {
        return None;
    }
    Some([
        (v[0] * SCALE).round() as i64,
        (v[1] * SCALE).round() as i64,
        (v[2] * SCALE).round() as i64,
        turn(v[3]),
        turn(v[4]),
        turn(v[5]),
    ])
}

pub(crate) fn values(q: Values) -> [f32; 6] {
    let mut v = [0f32; 6];
    for (i, v) in v.iter_mut().enumerate() {
        *v = if i < 3 { (q[i] as f64 / f64::from(SCALE)) as f32 } else { q[i] as f32 / 100.0 };
    }
    v
}

fn diff(q: Values, base: Values) -> [i64; 6] {
    std::array::from_fn(|i| if i < 3 { q[i].wrapping_sub(base[i]) } else { wrap(q[i] - base[i]) })
}

fn undiff(d: [i64; 6], base: Values) -> Values {
    std::array::from_fn(|i| {
        if i < 3 { base[i].wrapping_add(d[i]) } else { wrap(base[i].wrapping_add(wrap(d[i]))) }
    })
}

fn predict(base: Values, at: u64, prior: Values, prior_at: u64, step: u64) -> Values {
    let span = i128::from(at.saturating_sub(prior_at).max(1));
    let gap = i128::from(step.saturating_sub(at));
    std::array::from_fn(|i| {
        let v = if i < 3 { base[i].wrapping_sub(prior[i]) } else { wrap(base[i].wrapping_sub(prior[i])) };
        let ahead = (i128::from(v).saturating_mul(gap).saturating_mul(2).saturating_add(span))
            .div_euclid(2 * span)
            .clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64;
        if i < 3 { base[i].wrapping_add(ahead) } else { wrap(base[i].wrapping_add(wrap(ahead))) }
    })
}

#[derive(Default, Clone, Copy)]
struct Last {
    index: u64,
    generation: u64,
    back: u64,
    prior: u64,
}

impl Last {
    fn write(&self, out: &mut Vec<u8>, bits: u64, (back, prior): (u64, u64), d: [i64; 6]) {
        out.clear();
        let (index, generation) = (bits & 0xFFFF_FFFF, bits >> 32);
        write_varint(out, index - self.index);
        let mut flags = 0;
        for (i, d) in d.iter().enumerate() {
            if *d != 0 {
                flags |= 1 << i;
            }
        }
        if generation != self.generation {
            flags |= NEW_GENERATION;
        }
        let new_back = (back, prior) != (self.back, self.prior);
        if new_back {
            flags |= NEW_BACK;
        }
        out.push(flags);
        if generation != self.generation {
            write_varint(out, generation);
        }
        if new_back {
            write_varint(out, back);
            write_varint(out, prior);
        }
        for d in d.into_iter().filter(|d| *d != 0) {
            write_varint(out, zigzag(d));
        }
    }
}

#[derive(Clone, Copy)]
struct Acked {
    seq: u64,
    step: u64,
    q: Values,
    prior: Option<(u64, Values)>,
}

#[derive(Default)]
pub(crate) struct Snapshots {
    acked: HashMap<u64, Acked>,
    sent: VecDeque<(u64, Part)>,
    seq: u64,
}

pub(crate) struct Written {
    pub(crate) bodies: Vec<Vec<u8>>,
    step: u64,
    parts: Vec<Part>,
}

impl Snapshots {
    #[cfg(test)]
    pub(crate) fn write(
        &self,
        step: u64,
        clock: f64,
        moves: &[(u64, [f32; 6])],
        room: Option<usize>,
    ) -> Written {
        let mut order: Vec<(u64, Values)> =
            moves.iter().filter_map(|(bits, v)| Some((*bits, quantize(*v)?))).collect();
        order.sort_unstable_by_key(|(bits, _)| bits & 0xFFFF_FFFF);
        self.write_quantized(step, clock, &order, room)
    }

    /// [`write`](Self::write) for moves already quantized and in order of index.
    pub(crate) fn write_quantized(
        &self,
        step: u64,
        clock: f64,
        moves: &[(u64, Values)],
        room: Option<usize>,
    ) -> Written {
        let mut written = Written { bodies: Vec::new(), step, parts: Vec::new() };
        let mut entry = Vec::with_capacity(48);
        let mut guess = Vec::with_capacity(48);
        let mut last = Last::default();
        let mut seq = self.seq;
        for (bits, q) in moves {
            let q = *q;
            let base = self.acked.get(bits).filter(|a| a.step < step && step - a.step < REACH);
            let (mut back, mut d) = match base {
                Some(a) => ((step - a.step, 0), diff(q, a.q)),
                None => ((0, 0), q),
            };
            last.write(&mut entry, *bits, back, d);
            if let Some(a) = base
                && let Some((prior_at, prior)) = a.prior.filter(|(s, _)| *s < a.step && step - s < REACH)
            {
                let ahead = diff(q, predict(a.q, a.step, prior, prior_at, step));
                let by = (step - a.step, a.step - prior_at);
                last.write(&mut guess, *bits, by, ahead);
                if guess.len() < entry.len() {
                    (back, d) = (by, ahead);
                    std::mem::swap(&mut entry, &mut guess);
                }
            }
            let full =
                written.bodies.last().is_none_or(|b| room.is_some_and(|room| b.len() + entry.len() > room));
            if full {
                seq += 1;
                let mut body = vec![MARK];
                write_varint(&mut body, seq);
                write_varint(&mut body, step);
                body.extend_from_slice(&clock.to_le_bytes());
                written.bodies.push(body);
                written.parts.push((seq, Vec::new()));
                last = Last::default();
                last.write(&mut entry, *bits, back, d);
            }
            if let (Some(body), Some(part)) = (written.bodies.last_mut(), written.parts.last_mut()) {
                body.extend_from_slice(&entry);
                part.1.push((*bits, q));
            }
            last = Last { index: bits & 0xFFFF_FFFF, generation: bits >> 32, back: back.0, prior: back.1 };
        }
        written
    }

    pub(crate) fn sent(&mut self, written: Written) {
        let step = written.step;
        for part in written.parts {
            self.seq = self.seq.max(part.0);
            self.sent.push_back((part.0, (step, part.1)));
        }
        while self.sent.len() > SENT {
            self.sent.pop_front();
        }
        self.forget(step);
    }

    pub(crate) fn delivered(&mut self, written: Written) {
        let step = written.step;
        for (seq, entries) in written.parts {
            self.seq = self.seq.max(seq);
            self.take(seq, step, entries);
        }
        self.forget(step);
    }

    pub(crate) fn ack(&mut self, seq: u64) {
        if let Some(i) = self.sent.iter().position(|s| s.0 == seq)
            && let Some((seq, (step, entries))) = self.sent.remove(i)
        {
            self.take(seq, step, entries);
        }
    }

    fn take(&mut self, seq: u64, step: u64, entries: Vec<(u64, Values)>) {
        for (bits, q) in entries {
            let was = self.acked.get(&bits).copied();
            if was.is_none_or(|a| a.seq < seq) {
                let prior = was.and_then(|a| if a.step < step { Some((a.step, a.q)) } else { a.prior });
                self.acked.insert(bits, Acked { seq, step, q, prior });
            }
        }
    }

    fn forget(&mut self, step: u64) {
        if step.is_multiple_of(REACH) {
            self.acked.retain(|_, a| step.saturating_sub(a.step) < REACH);
        }
    }
}

pub(crate) struct Snapshot {
    pub(crate) seq: u64,
    pub(crate) step: u64,
    pub(crate) clock: f64,
    pub(crate) moves: Vec<(u64, [f32; 6])>,
    pub(crate) whole: bool,
}

#[derive(Default)]
pub(crate) struct Bases {
    by: HashMap<u64, Vec<(u64, Values)>>,
    reads: u64,
}

impl Bases {
    pub(crate) fn read(&mut self, body: &[u8]) -> Option<Snapshot> {
        let mut rest = body.strip_prefix(&[MARK])?;
        let seq = read_varint(&mut rest)?;
        let step = read_varint(&mut rest)?;
        let clock = f64::from_le_bytes(rest.get(..8)?.try_into().ok()?);
        rest = &rest[8..];
        let mut snapshot = Snapshot { seq, step, clock, moves: Vec::new(), whole: true };
        let mut last = Last::default();
        while !rest.is_empty() {
            let index = last.index.checked_add(read_varint(&mut rest)?).filter(|i| *i <= 0xFFFF_FFFF)?;
            let (&flags, more) = rest.split_first()?;
            rest = more;
            let generation =
                if flags & NEW_GENERATION != 0 { read_varint(&mut rest)? } else { last.generation };
            let (back, prior) = if flags & NEW_BACK != 0 {
                (read_varint(&mut rest)?, read_varint(&mut rest)?)
            } else {
                (last.back, last.prior)
            };
            let mut d = [0i64; 6];
            for (i, d) in d.iter_mut().enumerate() {
                if flags & (1 << i) != 0 {
                    *d = unzigzag(read_varint(&mut rest)?);
                }
            }
            last = Last { index, generation, back, prior };
            let bits = (generation << 32) | index;
            let q = if back == 0 {
                std::array::from_fn(|i| if i < 3 { d[i] } else { wrap(d[i]) })
            } else {
                let kept = self.by.get(&bits);
                let find = |at: u64| kept?.iter().rev().find(|(s, _)| *s == at).map(|(_, q)| *q);
                let at = step.checked_sub(back);
                let base = match (at, prior) {
                    (Some(at), 0) => find(at),
                    (Some(at), prior) => at
                        .checked_sub(prior)
                        .and_then(|prior_at| Some(predict(find(at)?, at, find(prior_at)?, prior_at, step))),
                    (None, _) => None,
                };
                let Some(base) = base else {
                    snapshot.whole = false;
                    continue;
                };
                undiff(d, base)
            };
            let kept = self.by.entry(bits).or_default();
            if kept.last().is_none_or(|(s, _)| *s < step) || !kept.iter().any(|(s, _)| *s == step) {
                if kept.first().is_some_and(|(s, _)| s.abs_diff(step) >= KEEP) {
                    kept.retain(|(s, _)| s.abs_diff(step) < KEEP);
                }
                kept.push((step, q));
            }
            snapshot.moves.push((bits, values(q)));
        }
        self.reads += 1;
        if self.reads.is_multiple_of(1024) {
            self.by.retain(|_, kept| {
                kept.retain(|(s, _)| s.abs_diff(step) < KEEP);
                !kept.is_empty()
            });
        }
        Some(snapshot)
    }
}

pub(crate) fn acks(seqs: &[u64], room: usize) -> Vec<Vec<u8>> {
    let mut out: Vec<Vec<u8>> = Vec::new();
    let mut one = Vec::with_capacity(10);
    for seq in seqs {
        one.clear();
        write_varint(&mut one, *seq);
        match out.last_mut() {
            Some(last) if last.len() + one.len() <= room => last.extend_from_slice(&one),
            _ => {
                let mut body = vec![ACK];
                body.extend_from_slice(&one);
                out.push(body);
            }
        }
    }
    out
}

pub(crate) fn read_acks(body: &[u8]) -> Option<Vec<u64>> {
    let mut rest = body.strip_prefix(&[ACK])?;
    let mut seqs = Vec::new();
    while !rest.is_empty() {
        seqs.push(read_varint(&mut rest)?);
    }
    Some(seqs)
}

pub(crate) const PARTS: u8 = 0x04;
const SPEED_SCALE: f32 = 512.0;
const MOST: i64 = 1 << 40;

pub(crate) type Row = [f32; 12];

fn quantize_row(row: &Row) -> Option<[i64; 12]> {
    if !row.iter().all(|v| v.is_finite()) {
        return None;
    }
    let fixed = |v: f32, scale: f32| ((v * scale).round() as i64).clamp(-MOST, MOST);
    Some(std::array::from_fn(|i| match i {
        0..3 => fixed(row[i], SCALE),
        3..6 => turn(row[i]),
        _ => fixed(row[i], SPEED_SCALE),
    }))
}

pub(crate) fn write_parts(
    rows: &[(u64, Row)],
    room: usize,
    mut n: impl FnMut() -> u64,
) -> Vec<(Vec<u8>, usize)> {
    let mut order: Vec<(u64, [i64; 12])> =
        rows.iter().filter_map(|(bits, row)| Some((*bits, quantize_row(row)?))).collect();
    order.sort_unstable_by_key(|(bits, _)| *bits);
    let mut out: Vec<(Vec<u8>, usize)> = Vec::new();
    let mut entry = Vec::with_capacity(64);
    let (mut last_bits, mut last_at) = (0u64, [0i64; 3]);
    for (bits, q) in order {
        let write = |entry: &mut Vec<u8>, last_bits: u64, last_at: [i64; 3]| {
            entry.clear();
            write_varint(entry, bits - last_bits);
            let d: [i64; 12] = std::array::from_fn(|i| if i < 3 { q[i] - last_at[i] } else { q[i] });
            let flags = d.iter().enumerate().filter(|(_, d)| **d != 0).fold(0u64, |f, (i, _)| f | 1 << i);
            write_varint(entry, flags);
            for d in d.into_iter().filter(|d| *d != 0) {
                write_varint(entry, zigzag(d));
            }
        };
        write(&mut entry, last_bits, last_at);
        if out.last().is_none_or(|(b, _)| b.len() + entry.len() > room) {
            let mut body = vec![PARTS];
            write_varint(&mut body, n());
            out.push((body, 0));
            write(&mut entry, 0, [0; 3]);
        }
        if let Some((body, count)) = out.last_mut() {
            body.extend_from_slice(&entry);
            *count += 1;
        }
        (last_bits, last_at) = (bits, [q[0], q[1], q[2]]);
    }
    out
}

pub(crate) fn read_parts(body: &[u8]) -> Option<(u64, Vec<(u64, Row)>)> {
    let mut rest = body.strip_prefix(&[PARTS])?;
    let n = read_varint(&mut rest)?;
    let mut rows = Vec::new();
    let (mut last_bits, mut last_at) = (0u64, [0i64; 3]);
    while !rest.is_empty() {
        let bits = last_bits.checked_add(read_varint(&mut rest)?)?;
        let flags = read_varint(&mut rest)?;
        let mut q = [0i64; 12];
        for (i, q) in q.iter_mut().enumerate() {
            if flags & (1 << i) != 0 {
                *q = unzigzag(read_varint(&mut rest)?).clamp(-MOST, MOST);
            }
        }
        for i in 0..3 {
            q[i] = (q[i] + last_at[i]).clamp(-MOST, MOST);
        }
        (last_bits, last_at) = (bits, [q[0], q[1], q[2]]);
        let row = std::array::from_fn(|i| match i {
            0..3 => (q[i] as f64 / f64::from(SCALE)) as f32,
            3..6 => wrap(q[i]) as f32 / 100.0,
            _ => q[i] as f32 / SPEED_SCALE,
        });
        rows.push((bits, row));
    }
    Some((n, rows))
}

pub(crate) const MOVE: u8 = 0x05;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Move {
    pub(crate) model: u64,
    pub(crate) seq: u64,
    pub(crate) n: u64,
    pub(crate) warps: u64,
    pub(crate) pos: [f32; 3],
    pub(crate) yaw: f32,
    pub(crate) vel: [f32; 3],
    pub(crate) on: u8,
    pub(crate) part: Option<u64>,
    pub(crate) at: Option<[f32; 3]>,
}

fn write_fixed(out: &mut Vec<u8>, v: f32, scale: f32) {
    write_varint(out, zigzag(((v * scale).round() as i64).clamp(-MOST, MOST)));
}

fn read_fixed(rest: &mut &[u8], scale: f32) -> Option<f32> {
    Some((unzigzag(read_varint(rest)?).clamp(-MOST, MOST) as f64 / f64::from(scale)) as f32)
}

pub(crate) fn write_move(m: &Move) -> Option<Vec<u8>> {
    let all = m.pos.iter().chain(&m.vel).chain(m.at.iter().flatten()).chain([&m.yaw]);
    if !all.into_iter().all(|v| v.is_finite()) {
        return None;
    }
    let mut out = Vec::with_capacity(48);
    out.push(MOVE);
    out.push(u8::from(m.part.is_some()) | u8::from(m.at.is_some()) << 1);
    for n in [m.model, m.seq, m.n, m.warps] {
        write_varint(&mut out, n);
    }
    for v in m.pos {
        write_fixed(&mut out, v, SCALE);
    }
    write_varint(&mut out, zigzag(turn(m.yaw)));
    for v in m.vel {
        write_fixed(&mut out, v, SPEED_SCALE);
    }
    out.push(m.on);
    if let Some(part) = m.part {
        write_varint(&mut out, part);
    }
    for v in m.at.iter().flatten() {
        write_fixed(&mut out, *v, SCALE);
    }
    Some(out)
}

pub(crate) fn read_move(body: &[u8]) -> Option<Move> {
    let mut rest = body.strip_prefix(&[MOVE])?;
    let (&flags, more) = rest.split_first()?;
    rest = more;
    let mut n = [0u64; 4];
    for n in &mut n {
        *n = read_varint(&mut rest)?;
    }
    let mut pos = [0f32; 3];
    for v in &mut pos {
        *v = read_fixed(&mut rest, SCALE)?;
    }
    let yaw = wrap(unzigzag(read_varint(&mut rest)?)) as f32 / 100.0;
    let mut vel = [0f32; 3];
    for v in &mut vel {
        *v = read_fixed(&mut rest, SPEED_SCALE)?;
    }
    let (&on, more) = rest.split_first()?;
    rest = more;
    let part = if flags & 1 != 0 { Some(read_varint(&mut rest)?) } else { None };
    let at = if flags & 2 != 0 {
        let mut at = [0f32; 3];
        for v in &mut at {
            *v = read_fixed(&mut rest, SCALE)?;
        }
        Some(at)
    } else {
        None
    };
    rest.is_empty().then_some(Move {
        model: n[0],
        seq: n[1],
        n: n[2],
        warps: n[3],
        pos,
        yaw,
        vel,
        on,
        part,
        at,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn moves(n: u64, t: f32) -> Vec<(u64, [f32; 6])> {
        (0..n)
            .map(|i| {
                let x = i as f32 * 3.5 + t * 16.0;
                ((7 << 32) | (1000 + i), [x, -12.125 + t, 1e5, 0.0, (t * 40.0) % 360.0 - 180.0, -179.99])
            })
            .collect()
    }

    fn close(a: [f32; 6], b: [f32; 6]) {
        for i in 0..3 {
            assert!((a[i] - b[i]).abs() <= 0.5 / SCALE + a[i].abs() * 1e-6, "{a:?} {b:?}");
        }
        for i in 3..6 {
            let d = (a[i] - b[i]).rem_euclid(360.0);
            assert!(d.min(360.0 - d) < 6e-3, "{a:?} {b:?}");
        }
    }

    #[test]
    fn moves_go_whole_then_as_small_changes_once_acked() {
        let mut host = Snapshots::default();
        let mut guest = Bases::default();
        let first = moves(200, 0.0);
        let written = host.write(1, 0.5, &first, Some(1000));
        assert!(written.bodies.len() > 1);
        assert!(written.bodies.iter().all(|b| b.len() <= 1000));
        let big: usize = written.bodies.iter().map(Vec::len).sum();
        let bodies = written.bodies.clone();
        host.sent(written);
        let mut got = Vec::new();
        for body in &bodies {
            let snap = guest.read(body).unwrap();
            assert!(snap.whole);
            assert_eq!((snap.step, snap.clock), (1, 0.5));
            host.ack(snap.seq);
            got.extend(snap.moves);
        }
        assert_eq!(got.len(), 200);
        for (a, b) in first.iter().zip(&got) {
            assert_eq!(a.0, b.0);
            close(a.1, b.1);
        }
        let next = moves(200, 1.0 / 60.0);
        let written = host.write(2, 0.52, &next, Some(1000));
        let small: usize = written.bodies.iter().map(Vec::len).sum();
        assert!(small * 5 < big * 3, "{small} {big}");
        let bodies = written.bodies.clone();
        host.sent(written);
        let mut got = Vec::new();
        for body in &bodies {
            let snap = guest.read(body).unwrap();
            assert!(snap.whole);
            got.extend(snap.moves);
        }
        for (a, b) in next.iter().zip(&got) {
            close(a.1, b.1);
        }
    }

    #[test]
    fn a_lost_snapshot_is_never_a_base() {
        let mut host = Snapshots::default();
        let mut guest = Bases::default();
        let one = host.write(1, 0.0, &moves(3, 0.0), None);
        let body = one.bodies[0].clone();
        host.sent(one);
        host.ack(guest.read(&body).unwrap().seq);
        let lost = host.write(2, 0.0, &moves(3, 1.0), None);
        host.sent(lost);
        let three = moves(3, 2.0);
        let written = host.write(3, 0.0, &three, None);
        let body = written.bodies[0].clone();
        host.sent(written);
        let snap = guest.read(&body).unwrap();
        assert!(snap.whole);
        for (a, b) in three.iter().zip(&snap.moves) {
            close(a.1, b.1);
        }
    }

    #[test]
    fn a_missing_base_leaves_the_snapshot_unacked() {
        let mut host = Snapshots::default();
        let mut guest = Bases::default();
        let one = host.write(1, 0.0, &moves(2, 0.0), None);
        host.delivered(one);
        let two = host.write(2, 0.0, &moves(2, 1.0), None);
        let snap = guest.read(&two.bodies[0]).unwrap();
        assert!(!snap.whole);
        assert!(snap.moves.is_empty());
    }

    #[test]
    fn old_bases_go_out_of_use() {
        let mut host = Snapshots::default();
        let one = host.write(1, 0.0, &moves(1, 0.0), None);
        host.delivered(one);
        let late = host.write(1 + REACH, 0.0, &moves(1, 0.0), None);
        let snap = Bases::default().read(&late.bodies[0]).unwrap();
        assert!(snap.whole);
        assert_eq!(snap.moves.len(), 1);
    }

    #[test]
    fn turns_wrap_around() {
        let mut host = Snapshots::default();
        let mut guest = Bases::default();
        let a = [(5, [0.0, 0.0, 0.0, 179.99, -179.99, 180.0])];
        let written = host.write(1, 0.0, &a, None);
        let body = written.bodies[0].clone();
        host.sent(written);
        host.ack(guest.read(&body).unwrap().seq);
        let b = [(5, [0.0, 0.0, 0.0, -179.99, 179.99, -180.0])];
        let written = host.write(2, 0.0, &b, None);
        let snap = guest.read(&written.bodies[0]).unwrap();
        assert!(written.bodies[0].len() <= 20);
        close(b[0].1, snap.moves[0].1);
    }

    #[test]
    fn acks_fit_and_read_back() {
        let seqs: Vec<u64> = (1..2000).collect();
        let bodies = acks(&seqs, 100);
        assert!(bodies.iter().all(|b| b.len() <= 100));
        let back: Vec<u64> = bodies.iter().flat_map(|b| read_acks(b).unwrap()).collect();
        assert_eq!(back, seqs);
    }

    #[test]
    fn broken_bodies_are_refused() {
        let host = Snapshots::default();
        let written = host.write(9, 1.0, &moves(4, 0.0), None);
        for cut in 1..written.bodies[0].len() - 1 {
            let mut guest = Bases::default();
            if let Some(snap) = guest.read(&written.bodies[0][..cut]) {
                assert!(snap.moves.len() < 4);
            }
        }
    }

    #[test]
    fn odd_bytes_read_without_panicking() {
        let mut bases = Bases::default();
        let mut seed = 0x1234_5678_9abc_def1u64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for (step, back) in [(4, 0), (5, 1)] {
            let mut huge = vec![MARK];
            write_varint(&mut huge, step);
            write_varint(&mut huge, step);
            huge.extend_from_slice(&1.0f64.to_le_bytes());
            write_varint(&mut huge, 7);
            huge.push(0x3F | NEW_BACK);
            write_varint(&mut huge, back);
            write_varint(&mut huge, 0);
            for _ in 0..6 {
                write_varint(&mut huge, u64::MAX - 1);
            }
            assert!(bases.read(&huge).is_some());
        }
        let mut good = Snapshots::default().write(5, 1.0, &moves(20, 0.0), None).bodies.remove(0);
        good.truncate(40);
        for _ in 0..20_000 {
            let mut body = if next() % 2 == 0 { good.clone() } else { vec![MARK] };
            for _ in 0..next() % 64 {
                body.push(if next() % 3 == 0 { 0xFF } else { next() as u8 });
            }
            if let Some(b) = body.get_mut(next() as usize % 48) {
                *b = next() as u8;
            }
            let _ = bases.read(&body);
            body[0] = ACK;
            let _ = read_acks(&body);
        }
    }

    #[test]
    fn part_moves_fill_datagrams_and_read_back_close() {
        let rows: Vec<(u64, Row)> = (0..100u64)
            .map(|i| {
                let f = i as f32;
                let bits = (i % 3) << 32 | (i * 7 + 40);
                (
                    bits,
                    [
                        f * 2.5 - 30.0,
                        1.5,
                        f * 0.25,
                        0.0,
                        f * 3.4 - 170.0,
                        0.0,
                        8.0,
                        0.0,
                        -0.01 * f,
                        0.0,
                        0.0,
                        0.0,
                    ],
                )
            })
            .collect();
        let mut n = 0;
        let bodies = write_parts(&rows, 400, || {
            n += 1;
            n
        });
        assert!(bodies.len() > 1 && bodies.iter().all(|(b, _)| b.len() <= 400));
        assert_eq!(bodies.iter().map(|(_, c)| c).sum::<usize>(), rows.len());
        let mut read = Vec::new();
        for (i, (body, count)) in bodies.iter().enumerate() {
            let (seq, got) = read_parts(body).unwrap();
            assert_eq!((seq, got.len()), (i as u64 + 1, *count));
            read.extend(got);
        }
        read.sort_by_key(|(bits, _)| *bits);
        let mut want = rows.clone();
        want.sort_by_key(|(bits, _)| *bits);
        for ((a, x), (b, y)) in read.iter().zip(&want) {
            assert_eq!(a, b);
            for (i, (x, y)) in x.iter().zip(y).enumerate() {
                assert!((x - y).abs() < if (3..6).contains(&i) { 0.006 } else { 0.002 }, "{i}: {x} {y}");
            }
        }
        let json: usize = rows.iter().map(|(_, r)| 13 + r.len() * 7).sum();
        assert!(bodies.iter().map(|(b, _)| b.len()).sum::<usize>() * 3 < json);
    }

    #[test]
    fn broken_part_moves_read_as_nothing() {
        assert!(read_parts(&[PARTS]).is_none());
        assert!(read_parts(&[PARTS, 1, 5, 0xFF]).is_none());
        assert!(read_parts(&[MARK, 1]).is_none());
        let rows = [(9u64, [f32::INFINITY; 12])];
        assert!(write_parts(&rows, 400, || 1).is_empty());
    }

    #[test]
    fn steady_moves_cost_almost_nothing_once_two_are_acked() {
        let mut host = Snapshots::default();
        let mut guest = Bases::default();
        let mut plain = 0;
        for step in 1..=12u64 {
            let t = step as f32 / 60.0;
            let now = moves(50, t);
            let written = host.write(step, f64::from(t), &now, None);
            let bytes: usize = written.bodies.iter().map(Vec::len).sum();
            let bodies = written.bodies.clone();
            host.sent(written);
            for body in &bodies {
                let snap = guest.read(body).unwrap();
                assert!(snap.whole);
                for (a, b) in now.iter().zip(&snap.moves) {
                    assert_eq!(a.0, b.0);
                    close(a.1, b.1);
                }
                if step % 3 == 0 {
                    host.ack(snap.seq);
                }
            }
            if step == 4 {
                plain = bytes;
            }
            if step > 6 {
                assert!(bytes * 3 < plain * 2, "{bytes} {plain}");
            }
        }
    }

    #[test]
    fn predicted_moves_read_back_over_a_reliable_connection() {
        let mut host = Snapshots::default();
        let mut guest = Bases::default();
        for step in 1..=40u64 {
            let t = (step as f32 * 0.37).sin() * 3.0 + step as f32 * 0.2;
            let now = moves(9, t);
            let written = host.write(step, 0.0, &now, None);
            let snap = guest.read(&written.bodies[0]).unwrap();
            host.delivered(written);
            assert!(snap.whole);
            for (a, b) in now.iter().zip(&snap.moves) {
                close(a.1, b.1);
            }
        }
    }

    #[test]
    fn moves_go_small_and_read_back() {
        let m = Move {
            model: (3 << 32) | 77,
            seq: 2,
            n: 9001,
            warps: 1,
            pos: [12.5, -3.25, 1e5],
            yaw: -179.5,
            vel: [16.0, -50.0, 0.0],
            on: 2,
            part: Some((1 << 32) | 5),
            at: Some([0.5, 1.0, -2.0]),
        };
        let body = write_move(&m).unwrap();
        assert!(body.len() < 48, "{}", body.len());
        let back = read_move(&body).unwrap();
        assert_eq!(
            (back.model, back.seq, back.n, back.warps, back.on, back.part),
            (m.model, 2, 9001, 1, 2, m.part)
        );
        for (a, b) in back
            .pos
            .iter()
            .chain(&back.vel)
            .chain(back.at.iter().flatten())
            .zip(m.pos.iter().chain(&m.vel).chain(m.at.iter().flatten()))
        {
            assert!((a - b).abs() < 0.002, "{a} {b}");
        }
        assert!((back.yaw - m.yaw).abs() < 0.006);
        let still = Move { part: None, at: None, ..m };
        assert_eq!(read_move(&write_move(&still).unwrap()).unwrap().at, None);
        for cut in 0..body.len() {
            assert!(read_move(&body[..cut]).is_none());
        }
        assert!(write_move(&Move { yaw: f32::NAN, ..m }).is_none());
        assert!(read_move(&[MARK, 0]).is_none());
    }
}
