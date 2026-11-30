//! What the servers of one game share while they run, as in the public API
//! docs:
//!
//! - **Messages** (`MessagingService`): a server publishes a message on a
//!   topic and every server of the game subscribed to that topic gets it.
//!   Delivery is best effort and messages are not kept for long.
//! - **Memory stores** (`MemoryStoreService`): sorted maps, hash maps and
//!   queues that every server of the game sees, whose items go away when
//!   they expire. Good for global leaderboards, matchmaking queues and
//!   anything else that has to be the same on every server right now.
//!
//! [`GameBus`] holds one game's share. The Hub keeps one for each game
//! whose servers it trusts; a game played with no Hub (on one computer, or
//! on a server the Hub doesn't trust with the game) keeps its own, so
//! scripts behave the same either way.

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap, VecDeque};

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// A topic name can be at most this long.
pub const MAX_TOPIC: usize = 80;
/// A message's data can be at most this long once encoded.
pub const MAX_MESSAGE: usize = 1024;
/// A map or queue name can be at most this long.
pub const MAX_NAME: usize = 128;
/// An item's key can be at most this long.
pub const MAX_KEY: usize = 128;
/// A text sort key can be at most this long.
pub const MAX_SORT_KEY: usize = 128;
/// An item's value can be at most this long once encoded.
pub const MAX_ITEM: usize = 32 * 1024;
/// Items last at most this many seconds (45 days).
pub const MAX_EXPIRATION: f64 = 3_888_000.0;
/// `GetRangeAsync` and `ListItemsAsync` give at most this many items, and
/// `ReadAsync` reads at most this many.
pub const MAX_COUNT: usize = 200;
/// All of one game's memory store items together can be at most this big.
pub const MAX_GAME_MEMORY: usize = 16 * 1024 * 1024;
/// Messages are kept this many seconds for servers to pick up.
pub const KEEP_MESSAGES_FOR: f64 = 60.0;
/// At most this many messages are kept for a game.
pub const MAX_KEPT_MESSAGES: usize = 4096;
/// One pick-up gets at most this many messages; the rest come next time.
pub const MAX_MESSAGES_BACK: usize = 500;

/// One message on a topic. `sent` is in seconds since 1970.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Message {
    pub topic: String,
    pub data: Value,
    pub sent: f64,
}

/// Whether a message may be published, with why not.
pub fn check_message(topic: &str, data: &Value) -> Result<(), String> {
    if topic.is_empty() || topic.len() > MAX_TOPIC {
        return Err(format!("a topic name is 1 to {MAX_TOPIC} characters"));
    }
    let len = serde_json::to_string(data).map_or(usize::MAX, |s| s.len());
    if len > MAX_MESSAGE {
        return Err(format!("a message can be at most {MAX_MESSAGE} bytes ({len} given)"));
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MapKind {
    Sorted,
    Hash,
}

/// A sorted map item's sort key: a number or a text.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SortKey {
    Number(f64),
    Text(String),
}

/// Numbers first, then texts, then items with no sort key.
fn sort_order(a: Option<&SortKey>, b: Option<&SortKey>) -> Ordering {
    match (a, b) {
        (Some(SortKey::Number(x)), Some(SortKey::Number(y))) => x.total_cmp(y),
        (Some(SortKey::Text(x)), Some(SortKey::Text(y))) => x.cmp(y),
        (Some(SortKey::Number(_)), _) => Ordering::Less,
        (_, Some(SortKey::Number(_))) => Ordering::Greater,
        (Some(SortKey::Text(_)), None) => Ordering::Less,
        (None, Some(SortKey::Text(_))) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

/// Where a `GetRangeAsync` range starts or ends: a key, a sort key or both.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Bound {
    #[serde(default)]
    pub key: Option<String>,
    #[serde(default)]
    pub sort: Option<SortKey>,
}

impl Bound {
    /// Where an item stands against this bound.
    fn place(&self, key: &str, sort: Option<&SortKey>) -> Ordering {
        if let Some(s) = &self.sort {
            match sort_order(sort, Some(s)) {
                Ordering::Equal => self.key.as_deref().map_or(Ordering::Equal, |k| key.cmp(k)),
                other => other,
            }
        } else if let Some(k) = &self.key {
            key.cmp(k.as_str())
        } else {
            Ordering::Equal
        }
    }

    /// A bound with only a sort key takes in items with that sort key;
    /// one with a key leaves out the item it names.
    fn above(&self, key: &str, sort: Option<&SortKey>) -> bool {
        match self.place(key, sort) {
            Ordering::Greater => true,
            Ordering::Equal => self.key.is_none(),
            Ordering::Less => false,
        }
    }

    fn below(&self, key: &str, sort: Option<&SortKey>) -> bool {
        match self.place(key, sort) {
            Ordering::Less => true,
            Ordering::Equal => self.key.is_none(),
            Ordering::Greater => false,
        }
    }
}

/// One thing a script asks of the memory stores.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Op {
    /// An item's value, sort key and version.
    Get {
        kind: MapKind,
        map: String,
        key: String,
    },
    /// Sets an item; with `if_version`, only if it is still at that
    /// version (0: only if there is no such item).
    Set {
        kind: MapKind,
        map: String,
        key: String,
        value: Value,
        #[serde(default)]
        sort: Option<SortKey>,
        expiration: f64,
        #[serde(default)]
        if_version: Option<u64>,
    },
    Remove {
        kind: MapKind,
        map: String,
        key: String,
    },
    /// A sorted map's items in order, between two bounds left out.
    Range {
        map: String,
        ascending: bool,
        count: usize,
        #[serde(default)]
        lower: Option<Bound>,
        #[serde(default)]
        upper: Option<Bound>,
    },
    /// A hash map's items, `count` at a time, after the key `after`.
    List {
        map: String,
        count: usize,
        #[serde(default)]
        after: Option<String>,
    },
    Size {
        kind: MapKind,
        map: String,
    },
    QueueAdd {
        queue: String,
        value: Value,
        expiration: f64,
        #[serde(default)]
        priority: f64,
    },
    /// Reads up to `count` items, hiding them from other reads for
    /// `invisible_for` seconds unless removed.
    QueueRead {
        queue: String,
        count: usize,
        #[serde(default)]
        all_or_nothing: bool,
        invisible_for: f64,
    },
    /// Removes the items a read gave (its `id`).
    QueueRemove {
        queue: String,
        id: String,
    },
    QueueSize {
        queue: String,
        #[serde(default)]
        exclude_invisible: bool,
    },
}

/// One item of a range or list.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Row {
    pub key: String,
    pub value: Value,
    #[serde(default)]
    pub sort: Option<SortKey>,
}

/// What an [`Op`] gives back.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "answer", rename_all = "snake_case")]
pub enum Answer {
    Done,
    /// `version` is 0 when there is no such item.
    Item {
        #[serde(default)]
        value: Option<Value>,
        #[serde(default)]
        sort: Option<SortKey>,
        version: u64,
    },
    /// `existed`: the key already had an item, which was overwritten.
    Set {
        existed: bool,
        version: u64,
    },
    /// The item changed since its version was read.
    Conflict,
    Items {
        items: Vec<Row>,
        #[serde(default)]
        next: Option<String>,
    },
    Read {
        values: Vec<Value>,
        id: String,
    },
    Size {
        size: u64,
    },
    Failed {
        why: String,
    },
}

impl Answer {
    pub fn failed(why: impl Into<String>) -> Self {
        Answer::Failed { why: why.into() }
    }
}

#[derive(Debug, Clone)]
struct Entry {
    value: Value,
    sort: Option<SortKey>,
    expires: f64,
    version: u64,
    size: usize,
}

#[derive(Debug, Clone)]
struct QueueItem {
    value: Value,
    priority: f64,
    order: u64,
    expires: f64,
    visible_at: f64,
    size: usize,
}

#[derive(Debug, Clone, Default)]
struct Queue {
    /// Highest priority first, then oldest first.
    items: Vec<QueueItem>,
    /// What each read took: item numbers and when they show again.
    reads: HashMap<String, Vec<(u64, f64)>>,
}

#[derive(Debug, Clone)]
struct Kept {
    seq: u64,
    /// The server (run) that published it.
    from: String,
    at: f64,
    message: Message,
}

/// One game's messages and memory stores.
#[derive(Debug, Default)]
pub struct GameBus {
    maps: HashMap<(MapKind, String), BTreeMap<String, Entry>>,
    queues: HashMap<String, Queue>,
    /// How many bytes all items take.
    used: usize,
    /// Versions, queue item numbers and read ids come from here.
    counter: u64,
    last_sweep: f64,
    messages: VecDeque<Kept>,
    seq: u64,
}

fn encoded_len(value: &Value) -> usize {
    serde_json::to_string(value).map_or(usize::MAX, |s| s.len())
}

fn check_name(what: &str, name: &str, most: usize) -> Result<(), String> {
    if name.len() > most {
        return Err(format!("{what} can be at most {most} characters"));
    }
    Ok(())
}

fn check_expiration(seconds: f64) -> Result<(), String> {
    if !(seconds > 0.0 && seconds <= MAX_EXPIRATION) {
        return Err(format!("the expiration must be more than 0 and at most {MAX_EXPIRATION} seconds"));
    }
    Ok(())
}

fn check_value(value: &Value) -> Result<usize, String> {
    if value.is_null() {
        return Err("a memory store can't hold nil".into());
    }
    let len = encoded_len(value);
    if len > MAX_ITEM {
        return Err(format!("an item's value can be at most {MAX_ITEM} bytes ({len} given)"));
    }
    Ok(len)
}

fn check_count(count: usize) -> Result<(), String> {
    if count == 0 || count > MAX_COUNT {
        return Err(format!("the count must be 1 to {MAX_COUNT}"));
    }
    Ok(())
}

impl GameBus {
    pub fn new() -> Self {
        Self::default()
    }

    /// Nothing is kept: the Hub may forget this game.
    pub fn is_empty(&self) -> bool {
        self.maps.is_empty() && self.queues.is_empty() && self.messages.is_empty()
    }

    /// How many bytes this game's items take.
    pub fn used(&self) -> usize {
        self.used
    }

    /// The number of the newest message.
    pub fn seq(&self) -> u64 {
        self.seq
    }

    fn next(&mut self) -> u64 {
        self.counter += 1;
        self.counter
    }

    /// Does `op`. `now` is in seconds (any fixed start, as long as it only
    /// goes forward).
    pub fn run(&mut self, op: Op, now: f64) -> Answer {
        if now - self.last_sweep > 10.0 {
            self.sweep(now);
        }
        match self.try_run(op, now) {
            Ok(answer) => answer,
            Err(why) => Answer::Failed { why },
        }
    }

    fn try_run(&mut self, op: Op, now: f64) -> Result<Answer, String> {
        Ok(match op {
            Op::Get { kind, map, key } => match self.live(kind, &map, &key, now) {
                Some(e) => {
                    Answer::Item { value: Some(e.value.clone()), sort: e.sort.clone(), version: e.version }
                }
                None => Answer::Item { value: None, sort: None, version: 0 },
            },
            Op::Set { kind, map, key, value, sort, expiration, if_version } => {
                check_name("a map name", &map, MAX_NAME)?;
                if key.is_empty() || key.len() > MAX_KEY {
                    return Err(format!("a key is 1 to {MAX_KEY} characters"));
                }
                check_expiration(expiration)?;
                let sort = if kind == MapKind::Hash { None } else { sort };
                let sort_len = match &sort {
                    Some(SortKey::Text(t)) if t.len() > MAX_SORT_KEY => {
                        return Err(format!("a sort key can be at most {MAX_SORT_KEY} characters"));
                    }
                    Some(SortKey::Number(n)) if !n.is_finite() => {
                        return Err("a sort key must be a finite number or a string".into());
                    }
                    Some(SortKey::Text(t)) => t.len(),
                    Some(SortKey::Number(_)) => 8,
                    None => 0,
                };
                let size = check_value(&value)? + key.len() + sort_len;
                let (old_version, old_size) =
                    self.live(kind, &map, &key, now).map_or((0, 0), |e| (e.version, e.size));
                if if_version.is_some_and(|v| v != old_version) {
                    return Ok(Answer::Conflict);
                }
                if self.used - old_size + size > MAX_GAME_MEMORY {
                    return Err("this game's memory stores are full".into());
                }
                let version = self.next();
                self.used = self.used - old_size + size;
                let entry = Entry { value, sort, expires: now + expiration, version, size };
                self.maps.entry((kind, map)).or_default().insert(key, entry);
                Answer::Set { existed: old_version != 0, version }
            }
            Op::Remove { kind, map, key } => {
                if let Some(items) = self.maps.get_mut(&(kind, map.clone())) {
                    if let Some(e) = items.remove(&key) {
                        self.used -= e.size;
                    }
                    if items.is_empty() {
                        self.maps.remove(&(kind, map));
                    }
                }
                Answer::Done
            }
            Op::Range { map, ascending, count, lower, upper } => {
                check_count(count)?;
                let mut rows: Vec<Row> = self
                    .maps
                    .get(&(MapKind::Sorted, map))
                    .into_iter()
                    .flat_map(|items| items.iter())
                    .filter(|(k, e)| {
                        e.expires > now
                            && lower.as_ref().is_none_or(|b| b.above(k, e.sort.as_ref()))
                            && upper.as_ref().is_none_or(|b| b.below(k, e.sort.as_ref()))
                    })
                    .map(|(k, e)| Row { key: k.clone(), value: e.value.clone(), sort: e.sort.clone() })
                    .collect();
                rows.sort_by(|a, b| {
                    sort_order(a.sort.as_ref(), b.sort.as_ref()).then_with(|| a.key.cmp(&b.key))
                });
                if !ascending {
                    rows.reverse();
                }
                rows.truncate(count);
                Answer::Items { items: rows, next: None }
            }
            Op::List { map, count, after } => {
                check_count(count)?;
                let mut rows = Vec::new();
                let mut more = false;
                if let Some(items) = self.maps.get(&(MapKind::Hash, map)) {
                    let start = match &after {
                        Some(a) => std::ops::Bound::Excluded(a.clone()),
                        None => std::ops::Bound::Unbounded,
                    };
                    for (k, e) in items.range((start, std::ops::Bound::Unbounded)) {
                        if e.expires <= now {
                            continue;
                        }
                        if rows.len() == count {
                            more = true;
                            break;
                        }
                        rows.push(Row { key: k.clone(), value: e.value.clone(), sort: None });
                    }
                }
                let next = if more { rows.last().map(|r| r.key.clone()) } else { None };
                Answer::Items { items: rows, next }
            }
            Op::Size { kind, map } => {
                let size = self
                    .maps
                    .get(&(kind, map))
                    .map_or(0, |items| items.values().filter(|e| e.expires > now).count());
                Answer::Size { size: size as u64 }
            }
            Op::QueueAdd { queue, value, expiration, priority } => {
                check_name("a queue name", &queue, MAX_NAME)?;
                check_expiration(expiration)?;
                if !priority.is_finite() {
                    return Err("a priority must be a finite number".into());
                }
                let size = check_value(&value)?;
                if self.used + size > MAX_GAME_MEMORY {
                    return Err("this game's memory stores are full".into());
                }
                self.used += size;
                let order = self.next();
                let q = self.queues.entry(queue).or_default();
                let at = q.items.iter().position(|i| i.priority < priority).unwrap_or(q.items.len());
                q.items.insert(
                    at,
                    QueueItem { value, priority, order, expires: now + expiration, visible_at: now, size },
                );
                Answer::Done
            }
            Op::QueueRead { queue, count, all_or_nothing, invisible_for } => {
                check_count(count)?;
                if !(0.0..=MAX_EXPIRATION).contains(&invisible_for) {
                    return Err("the invisibility timeout is out of range".into());
                }
                let id = self.next().to_string();
                let Some(q) = self.queues.get_mut(&queue) else {
                    return Ok(Answer::Read { values: Vec::new(), id: String::new() });
                };
                let ready: Vec<usize> = q
                    .items
                    .iter()
                    .enumerate()
                    .filter(|(_, i)| i.expires > now && i.visible_at <= now)
                    .map(|(n, _)| n)
                    .take(count)
                    .collect();
                if ready.is_empty() || (all_or_nothing && ready.len() < count) {
                    return Ok(Answer::Read { values: Vec::new(), id: String::new() });
                }
                let mut values = Vec::with_capacity(ready.len());
                let mut taken = Vec::with_capacity(ready.len());
                for n in ready {
                    let item = &mut q.items[n];
                    item.visible_at = now + invisible_for;
                    values.push(item.value.clone());
                    taken.push((item.order, item.visible_at));
                }
                q.reads.insert(id.clone(), taken);
                Answer::Read { values, id }
            }
            Op::QueueRemove { queue, id } => {
                let Some(q) = self.queues.get_mut(&queue) else { return Ok(Answer::Done) };
                let Some(taken) = q.reads.remove(&id) else { return Ok(Answer::Done) };
                let mut freed = 0;
                // Only items still hidden by that read: one that showed
                // again may have been read by someone else.
                q.items.retain(|i| {
                    let gone = taken.iter().any(|&(order, until)| i.order == order && i.visible_at == until);
                    if gone {
                        freed += i.size;
                    }
                    !gone
                });
                if q.items.is_empty() && q.reads.is_empty() {
                    self.queues.remove(&queue);
                }
                self.used -= freed;
                Answer::Done
            }
            Op::QueueSize { queue, exclude_invisible } => {
                let size = self.queues.get(&queue).map_or(0, |q| {
                    q.items
                        .iter()
                        .filter(|i| i.expires > now && (!exclude_invisible || i.visible_at <= now))
                        .count()
                });
                Answer::Size { size: size as u64 }
            }
        })
    }

    fn live(&self, kind: MapKind, map: &str, key: &str, now: f64) -> Option<&Entry> {
        self.maps.get(&(kind, map.to_owned()))?.get(key).filter(|e| e.expires > now)
    }

    /// Lets go of expired items, old messages and reads nobody removed.
    pub fn sweep(&mut self, now: f64) {
        self.last_sweep = now;
        let mut freed = 0;
        self.maps.retain(|_, items| {
            items.retain(|_, e| {
                let keep = e.expires > now;
                if !keep {
                    freed += e.size;
                }
                keep
            });
            !items.is_empty()
        });
        self.queues.retain(|_, q| {
            q.items.retain(|i| {
                let keep = i.expires > now;
                if !keep {
                    freed += i.size;
                }
                keep
            });
            q.reads.retain(|_, taken| taken.iter().any(|&(_, until)| until > now));
            !q.items.is_empty() || !q.reads.is_empty()
        });
        self.used -= freed;
        self.forget_old_messages(now);
    }

    fn forget_old_messages(&mut self, now: f64) {
        while self
            .messages
            .front()
            .is_some_and(|m| now - m.at > KEEP_MESSAGES_FOR || self.messages.len() > MAX_KEPT_MESSAGES)
        {
            self.messages.pop_front();
        }
    }

    /// Keeps a message for the game's other servers. `from` names the
    /// server (run) that sent it, which doesn't get it back.
    pub fn publish(&mut self, from: &str, message: Message, now: f64) -> Result<(), String> {
        check_message(&message.topic, &message.data)?;
        self.seq += 1;
        self.messages.push_back(Kept { seq: self.seq, from: from.to_owned(), at: now, message });
        self.forget_old_messages(now);
        Ok(())
    }

    /// Messages on `topics` after number `after` that `me` didn't send,
    /// with the number to ask after next time and whether more are
    /// waiting. With no `after` (a server's first ask) it gives none: a
    /// server hears what is published once it is listening.
    pub fn messages_after(
        &self,
        after: Option<u64>,
        me: &str,
        topics: &[String],
    ) -> (u64, Vec<Message>, bool) {
        let Some(after) = after else { return (self.seq, Vec::new(), false) };
        let mut out = Vec::new();
        let mut reached = after.max(self.messages.front().map_or(self.seq, |m| m.seq.saturating_sub(1)));
        let start = self.messages.partition_point(|m| m.seq <= after);
        for kept in self.messages.range(start..) {
            if out.len() == MAX_MESSAGES_BACK {
                return (reached, out, true);
            }
            reached = kept.seq;
            if kept.from != me && topics.contains(&kept.message.topic) {
                out.push(kept.message.clone());
            }
        }
        (self.seq.max(reached), out, false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn set(bus: &mut GameBus, key: &str, value: i64, sort: Option<SortKey>) -> Answer {
        bus.run(
            Op::Set {
                kind: MapKind::Sorted,
                map: "m".into(),
                key: key.into(),
                value: json!(value),
                sort,
                expiration: 60.0,
                if_version: None,
            },
            0.0,
        )
    }

    fn keys(answer: Answer) -> Vec<String> {
        match answer {
            Answer::Items { items, .. } => items.into_iter().map(|r| r.key).collect(),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn sorted_maps_order_numbers_then_texts_then_none() {
        let mut bus = GameBus::new();
        set(&mut bus, "none", 1, None);
        set(&mut bus, "text", 1, Some(SortKey::Text("someString".into())));
        set(&mut bus, "p5", 1, Some(SortKey::Number(1.0)));
        set(&mut bus, "p4", 1, Some(SortKey::Number(1.0)));
        set(&mut bus, "low", 1, Some(SortKey::Number(-1.0)));
        set(&mut bus, "pi", 1, Some(SortKey::Number(3.5)));
        let all = |ascending| Op::Range { map: "m".into(), ascending, count: 200, lower: None, upper: None };
        assert_eq!(keys(bus.run(all(true), 1.0)), ["low", "p4", "p5", "pi", "text", "none"]);
        assert_eq!(keys(bus.run(all(false), 1.0)), ["none", "text", "pi", "p5", "p4", "low"]);
        // Paging: the last item is the next page's left-out lower bound.
        let page = Op::Range {
            map: "m".into(),
            ascending: true,
            count: 2,
            lower: Some(Bound { key: Some("p4".into()), sort: Some(SortKey::Number(1.0)) }),
            upper: None,
        };
        assert_eq!(keys(bus.run(page, 1.0)), ["p5", "pi"]);
    }

    #[test]
    fn set_says_whether_it_overwrote_and_versions_guard_updates() {
        let mut bus = GameBus::new();
        assert!(matches!(set(&mut bus, "a", 1, None), Answer::Set { existed: false, .. }));
        assert!(matches!(set(&mut bus, "a", 2, None), Answer::Set { existed: true, .. }));
        let Answer::Item { version, .. } =
            bus.run(Op::Get { kind: MapKind::Sorted, map: "m".into(), key: "a".into() }, 1.0)
        else {
            panic!()
        };
        let guarded = |v| Op::Set {
            kind: MapKind::Sorted,
            map: "m".into(),
            key: "a".into(),
            value: json!(3),
            sort: None,
            expiration: 60.0,
            if_version: Some(v),
        };
        assert!(matches!(bus.run(guarded(version), 1.0), Answer::Set { .. }));
        assert_eq!(bus.run(guarded(version), 1.0), Answer::Conflict);
    }

    #[test]
    fn items_expire() {
        let mut bus = GameBus::new();
        set(&mut bus, "a", 1, None);
        let get = || Op::Get { kind: MapKind::Sorted, map: "m".into(), key: "a".into() };
        assert!(matches!(bus.run(get(), 59.0), Answer::Item { version: 1.., .. }));
        assert!(matches!(bus.run(get(), 61.0), Answer::Item { version: 0, .. }));
        bus.sweep(61.0);
        assert_eq!(bus.used(), 0);
        assert!(bus.is_empty());
    }

    #[test]
    fn queues_hide_read_items_until_removed_or_timed_out() {
        let mut bus = GameBus::new();
        for (v, p) in [(1, 0.0), (2, 5.0), (3, 0.0)] {
            bus.run(Op::QueueAdd { queue: "q".into(), value: json!(v), expiration: 60.0, priority: p }, 0.0);
        }
        let read =
            |n| Op::QueueRead { queue: "q".into(), count: n, all_or_nothing: false, invisible_for: 10.0 };
        let Answer::Read { values, id } = bus.run(read(2), 0.0) else { panic!() };
        assert_eq!(values, [json!(2), json!(1)]);
        let Answer::Read { values, .. } = bus.run(read(5), 1.0) else { panic!() };
        assert_eq!(values, [json!(3)]);
        let size = |ex| Op::QueueSize { queue: "q".into(), exclude_invisible: ex };
        assert_eq!(bus.run(size(true), 2.0), Answer::Size { size: 0 });
        bus.run(Op::QueueRemove { queue: "q".into(), id }, 2.0);
        assert_eq!(bus.run(size(false), 2.0), Answer::Size { size: 1 });
        // Not removed: shows again after the timeout.
        let Answer::Read { values, .. } = bus.run(read(5), 12.0) else { panic!() };
        assert_eq!(values, [json!(3)]);
        let all = Op::QueueRead { queue: "q".into(), count: 2, all_or_nothing: true, invisible_for: 1.0 };
        assert!(matches!(bus.run(all, 30.0), Answer::Read { values, .. } if values.is_empty()));
    }

    #[test]
    fn hash_maps_list_in_pages() {
        let mut bus = GameBus::new();
        for k in ["a", "b", "c"] {
            bus.run(
                Op::Set {
                    kind: MapKind::Hash,
                    map: "h".into(),
                    key: k.into(),
                    value: json!(k),
                    sort: Some(SortKey::Number(1.0)),
                    expiration: 60.0,
                    if_version: None,
                },
                0.0,
            );
        }
        let Answer::Items { items, next } = bus.run(Op::List { map: "h".into(), count: 2, after: None }, 0.0)
        else {
            panic!()
        };
        assert_eq!(items.len(), 2);
        assert!(items.iter().all(|r| r.sort.is_none()));
        let Answer::Items { items, next } = bus.run(Op::List { map: "h".into(), count: 2, after: next }, 0.0)
        else {
            panic!()
        };
        assert_eq!(items[0].key, "c");
        assert_eq!(next, None);
    }

    #[test]
    fn limits_are_kept() {
        let mut bus = GameBus::new();
        let big = "x".repeat(MAX_ITEM + 1);
        let op = Op::QueueAdd { queue: "q".into(), value: json!(big), expiration: 60.0, priority: 0.0 };
        assert!(matches!(bus.run(op, 0.0), Answer::Failed { .. }));
        let op = Op::QueueAdd {
            queue: "q".into(),
            value: json!(1),
            expiration: MAX_EXPIRATION + 1.0,
            priority: 0.0,
        };
        assert!(matches!(bus.run(op, 0.0), Answer::Failed { .. }));
        assert!(check_message(&"t".repeat(MAX_TOPIC + 1), &json!(1)).is_err());
        assert!(check_message("t", &json!("x".repeat(MAX_MESSAGE))).is_err());
        assert!(check_message("t", &json!({"a": 1})).is_ok());
    }

    #[test]
    fn messages_reach_other_servers_listening_on_the_topic() {
        let mut bus = GameBus::new();
        let topics = vec!["news".to_string()];
        let (start, none, _) = bus.messages_after(None, "b", &topics);
        assert!(none.is_empty());
        let m = |t: &str| Message { topic: t.into(), data: json!(t), sent: 0.0 };
        bus.publish("a", m("news"), 0.0).unwrap();
        bus.publish("a", m("other"), 0.0).unwrap();
        bus.publish("b", m("news"), 0.0).unwrap();
        let (next, got, more) = bus.messages_after(Some(start), "b", &topics);
        assert_eq!(got, [m("news")]);
        assert!(!more);
        assert!(bus.messages_after(Some(next), "b", &topics).1.is_empty());
        // Old messages go.
        bus.sweep(KEEP_MESSAGES_FOR + 1.0);
        assert!(bus.messages_after(Some(start), "c", &topics).1.is_empty());
    }
}
