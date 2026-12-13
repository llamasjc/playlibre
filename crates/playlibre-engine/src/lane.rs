//! The fast lane: small messages that may be lost or arrive out of order,
//! sent as single UDP datagrams beside a game's connection.
//!
//! Everything a connection carries arrives, in order, so one lost packet
//! holds up everything behind it until it is sent again. That's right for
//! the world's changes, but wrong for things that are out of date by the
//! time they would arrive: where a part is this step, where a player's
//! character went, an `UnreliableRemoteEvent`. Those go here instead,
//! each datagram on its own, so a lost one costs only itself.
//!
//! A datagram is one byte saying what it is ([`MARK`]), the connection's
//! eight-byte id, an eight-byte number, then one JSON message sealed with
//! ChaCha20-Poly1305. The keys come from the connection's own key exchange
//! (one per direction, never the connection's own keys), the id from its
//! handshake hash, and the number is never used twice, so a datagram can't
//! be read, changed, replayed or passed off as another connection's.
//!
//! Through an internet tunnel the datagrams travel as QUIC datagrams (see
//! `playlibre_net`), so they stay unreliable and unordered there too.
//!
//! Neither side counts on the lane: until a datagram has come back from
//! the other side, and whenever none has for a while (a firewall, an older
//! copy of PlayLibre), everything goes over the connection as before.

use std::time::Duration;
use web_time::Instant;

use blake2::{Blake2s256, Digest};
use chacha20poly1305::aead::{AeadInPlace, KeyInit};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce, Tag};

use crate::net::Side;

/// The first byte of every datagram (and its version).
pub(crate) const MARK: u8 = 0xD1;
/// The longest datagram sent. QUIC carries datagrams of about 1,150 bytes
/// on the smallest paths it allows, so this fits anywhere.
pub(crate) const MAX_DATAGRAM: usize = 1100;
const HEADER: usize = 1 + 8 + 8;
const TAG: usize = 16;
/// The most message one datagram holds.
pub(crate) const ROOM: usize = MAX_DATAGRAM - HEADER - TAG;
/// How long the lane counts as working after the last datagram from the
/// other side: each side says hello on it every [`HELLO_EVERY`].
pub(crate) const LANE_SILENCE: Duration = Duration::from_secs(3);
pub(crate) const HELLO_EVERY: Duration = Duration::from_secs(1);
/// How often a side that hasn't heard back yet tries again.
const PROBE_EVERY: Duration = Duration::from_millis(200);

/// Numbers further back than this behind the newest one are refused.
const WINDOW: u64 = 64;

/// One connection's lane: its keys, id and numbers.
pub(crate) struct Lane {
    id: [u8; 8],
    seal: ChaCha20Poly1305,
    open: ChaCha20Poly1305,
    next: u64,
    /// The newest number taken in, and which of the [`WINDOW`] before it were.
    top: u64,
    seen: u64,
    heard: Option<Instant>,
    said: Option<Instant>,
}

/// A key of its own for the lane, from one of the key exchange's.
fn lane_key(key: &[u8; 32], label: &[u8]) -> ChaCha20Poly1305 {
    let mut hash = Blake2s256::new();
    hash.update(b"playlibre lane v1 ");
    hash.update(label);
    hash.update(key);
    ChaCha20Poly1305::new(Key::from_slice(&hash.finalize()))
}

fn nonce(number: u64) -> Nonce {
    let mut bytes = [0u8; 12];
    bytes[4..].copy_from_slice(&number.to_le_bytes());
    Nonce::clone_from_slice(&bytes)
}

/// The connection id a datagram names, if it is one of ours.
pub(crate) fn id_of(datagram: &[u8]) -> Option<[u8; 8]> {
    (datagram.len() >= HEADER + TAG && datagram[0] == MARK).then(|| datagram[1..9].try_into().unwrap())
}

impl Lane {
    /// The lane for one end of a connection, from its key exchange: the
    /// two keys it split into (the joining side's sending key first) and
    /// its handshake hash.
    pub(crate) fn new(side: Side, split: ([u8; 32], [u8; 32]), hash: &[u8]) -> Self {
        let joining_says = lane_key(&split.0, b"joining");
        let hosting_says = lane_key(&split.1, b"hosting");
        let (seal, open) = match side {
            Side::Joining => (joining_says, hosting_says),
            Side::Hosting => (hosting_says, joining_says),
        };
        let mut id = [0u8; 8];
        let digest = Blake2s256::new().chain_update(b"playlibre lane id").chain_update(hash).finalize();
        id.copy_from_slice(&digest[..8]);
        Self { id, seal, open, next: 1, top: 0, seen: 0, heard: None, said: None }
    }

    pub(crate) fn id(&self) -> [u8; 8] {
        self.id
    }

    /// `message` sealed into a datagram, unless it's too long for one.
    pub(crate) fn seal(&mut self, message: &[u8], now: Instant) -> Option<Vec<u8>> {
        if message.len() > ROOM {
            return None;
        }
        let number = self.next;
        self.next += 1;
        let mut out = Vec::with_capacity(HEADER + message.len() + TAG);
        out.push(MARK);
        out.extend_from_slice(&self.id);
        out.extend_from_slice(&number.to_le_bytes());
        out.extend_from_slice(message);
        let (header, body) = out.split_at_mut(HEADER);
        let tag = self.seal.encrypt_in_place_detached(&nonce(number), header, body).ok()?;
        out.extend_from_slice(&tag);
        self.said = Some(now);
        crate::net::count_out(out.len());
        Some(out)
    }

    /// The message in a datagram from the other side, and whether it is
    /// the newest yet. `None` for anything else: someone else's, changed
    /// on the way, or one already taken in.
    pub(crate) fn open(&mut self, datagram: &[u8], now: Instant) -> Option<(Vec<u8>, bool)> {
        if id_of(datagram)? != self.id {
            return None;
        }
        let number = u64::from_le_bytes(datagram[9..17].try_into().ok()?);
        if number == 0
            || (number <= self.top
                && (self.top - number >= WINDOW || self.seen & (1 << (self.top - number)) != 0))
        {
            return None;
        }
        let (header, rest) = datagram.split_at(HEADER);
        let (body, tag) = rest.split_at(rest.len() - TAG);
        let mut body = body.to_vec();
        self.open.decrypt_in_place_detached(&nonce(number), header, &mut body, Tag::from_slice(tag)).ok()?;
        let newest = number > self.top;
        if newest {
            let shift = number - self.top;
            self.seen = if shift >= WINDOW { 0 } else { self.seen << shift };
            self.seen |= 1;
            self.top = number;
        } else {
            self.seen |= 1 << (self.top - number);
        }
        self.heard = Some(now);
        crate::net::count_in(datagram.len());
        Some((body, newest))
    }

    /// Whether the other side's datagrams are getting through, so ours
    /// may go this way.
    pub(crate) fn up(&self, now: Instant) -> bool {
        self.heard.is_some_and(|at| now.saturating_duration_since(at) < LANE_SILENCE)
    }

    /// Whether it's time to say hello on the lane: often until the other
    /// side answers, then every [`HELLO_EVERY`].
    pub(crate) fn due_hello(&self, now: Instant) -> bool {
        let every = if self.up(now) { HELLO_EVERY } else { PROBE_EVERY };
        self.said.is_none_or(|at| now.saturating_duration_since(at) >= every)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair() -> (Lane, Lane) {
        let split = ([7u8; 32], [9u8; 32]);
        (Lane::new(Side::Joining, split, b"hash"), Lane::new(Side::Hosting, split, b"hash"))
    }

    #[test]
    fn datagrams_open_once_each_in_any_order() {
        let (mut guest, mut host) = pair();
        let now = Instant::now();
        let a = guest.seal(b"{\"t\":\"a\"}", now).unwrap();
        let b = guest.seal(b"{\"t\":\"b\"}", now).unwrap();
        assert!(!host.up(now));
        assert_eq!(host.open(&b, now).unwrap(), (b"{\"t\":\"b\"}".to_vec(), true));
        assert_eq!(host.open(&a, now).unwrap(), (b"{\"t\":\"a\"}".to_vec(), false));
        assert!(host.open(&a, now).is_none(), "a replayed datagram is refused");
        assert!(host.open(&b, now).is_none());
        assert!(host.up(now));
        // Each side has its own key: our own datagrams don't open here.
        let mine = host.seal(b"x", now).unwrap();
        assert!(host.open(&mine, now).is_none());
        assert_eq!(guest.open(&mine, now).unwrap().0, b"x");
    }

    #[test]
    fn a_changed_or_foreign_datagram_is_refused() {
        let (mut guest, mut host) = pair();
        let now = Instant::now();
        let mut d = guest.seal(b"hello", now).unwrap();
        let last = d.len() - 1;
        d[last] ^= 1;
        assert!(host.open(&d, now).is_none());
        let mut other = Lane::new(Side::Joining, ([1u8; 32], [2u8; 32]), b"other");
        let theirs = other.seal(b"hello", now).unwrap();
        assert!(host.open(&theirs, now).is_none());
        assert!(guest.seal(&vec![b'x'; ROOM + 1], now).is_none());
        assert_eq!(guest.seal(&vec![b'x'; ROOM], now).unwrap().len(), MAX_DATAGRAM);
    }

    #[test]
    fn very_old_datagrams_are_refused() {
        let (mut guest, mut host) = pair();
        let now = Instant::now();
        let first = guest.seal(b"1", now).unwrap();
        let mut last = Vec::new();
        for _ in 0..WINDOW + 1 {
            last = guest.seal(b"n", now).unwrap();
        }
        assert!(host.open(&last, now).is_some());
        assert!(host.open(&first, now).is_none());
    }

    #[test]
    fn the_lane_goes_quiet_and_probes_again() {
        let (mut guest, mut host) = pair();
        let now = Instant::now();
        assert!(guest.due_hello(now));
        let d = guest.seal(b"hi", now).unwrap();
        assert!(!guest.due_hello(now));
        assert!(guest.due_hello(now + PROBE_EVERY));
        host.open(&d, now).unwrap();
        assert!(host.up(now + Duration::from_secs(2)));
        assert!(!host.up(now + LANE_SILENCE));
    }
}
