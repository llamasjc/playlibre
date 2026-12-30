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

#[derive(Default, Clone, Copy)]
struct Last {
    index: u64,
    generation: u64,
    back: u64,
}

impl Last {
    fn write(&self, out: &mut Vec<u8>, bits: u64, back: u64, d: [i64; 6]) {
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
        if back != self.back {
            flags |= NEW_BACK;
        }
        out.push(flags);
        if generation != self.generation {
            write_varint(out, generation);
        }
        if back != self.back {
            write_varint(out, back);
        }
        for d in d.into_iter().filter(|d| *d != 0) {
            write_varint(out, zigzag(d));
        }
    }
}

#[derive(Default)]
pub(crate) struct Snapshots {
    acked: HashMap<u64, (u64, u64, Values)>,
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
        let mut last = Last::default();
        let mut seq = self.seq;
        for (bits, q) in moves {
            let q = *q;
            let base = self.acked.get(bits).filter(|(_, at, _)| *at < step && step - at < REACH);
            let (back, d) = match base {
                Some((_, at, base)) => (step - at, diff(q, *base)),
                None => (0, q),
            };
            last.write(&mut entry, *bits, back, d);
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
            last = Last { index: bits & 0xFFFF_FFFF, generation: bits >> 32, back };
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
            if self.acked.get(&bits).is_none_or(|(s, _, _)| *s < seq) {
                self.acked.insert(bits, (seq, step, q));
            }
        }
    }

    fn forget(&mut self, step: u64) {
        if step.is_multiple_of(REACH) {
            self.acked.retain(|_, (_, at, _)| step.saturating_sub(*at) < REACH);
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
            let back = if flags & NEW_BACK != 0 { read_varint(&mut rest)? } else { last.back };
            let mut d = [0i64; 6];
            for (i, d) in d.iter_mut().enumerate() {
                if flags & (1 << i) != 0 {
                    *d = unzigzag(read_varint(&mut rest)?);
                }
            }
            last = Last { index, generation, back };
            let bits = (generation << 32) | index;
            let q = if back == 0 {
                std::array::from_fn(|i| if i < 3 { d[i] } else { wrap(d[i]) })
            } else {
                let base = step
                    .checked_sub(back)
                    .and_then(|at| self.by.get(&bits)?.iter().find(|(s, _)| *s == at))
                    .map(|(_, q)| *q);
                let Some(base) = base else {
                    snapshot.whole = false;
                    continue;
                };
                undiff(d, base)
            };
            let kept = self.by.entry(bits).or_default();
            if !kept.iter().any(|(s, _)| *s == step) {
                kept.retain(|(s, _)| s.abs_diff(step) < KEEP);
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
}
