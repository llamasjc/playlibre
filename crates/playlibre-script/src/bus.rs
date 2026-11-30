//! `MessagingService` and `MemoryStoreService`, shared by every server of
//! the game (see [`playlibre_bus`]).
//!
//! A game with no Hub keeps its own [`GameBus`] and gets answers at once.
//! Once the host links the runtime to the Hub ([`crate::ScriptRuntime::link_bus`]),
//! memory store calls are queued for the host to send, and the calling
//! script waits for the answer; published messages are also queued, and
//! messages other servers publish come back through
//! [`crate::ScriptRuntime::deliver_bus_messages`].

use std::collections::HashMap;
use std::time::Instant;

use mlua::{Function, Lua, MultiValue, Table, Value};
use playlibre_bus::{Answer, GameBus, Message, Op};

use crate::bindings::host;
use crate::names::compat::{DATA, DISCONNECT, MESSAGING_SERVICE, SENT};
use crate::services::{from_json, to_json};

fn runtime_err(message: impl Into<String>) -> mlua::Error {
    mlua::Error::runtime(message.into())
}

/// Where `MessagingService` keeps its subscribers: topic, then a list of callbacks.
const TOPICS_KEY: &str = "playlibre.messaging.topics";

/// A runtime's way to the game's shared messages and memory stores.
pub(crate) struct BusLink {
    /// The game's own share while it isn't linked to the Hub.
    local: Option<GameBus>,
    started: Instant,
    next_ticket: u64,
    ops: Vec<(u64, Op)>,
    messages: Vec<Message>,
    answers: HashMap<u64, Answer>,
}

impl Default for BusLink {
    fn default() -> Self {
        Self {
            local: Some(GameBus::new()),
            started: Instant::now(),
            next_ticket: 1,
            ops: Vec::new(),
            messages: Vec::new(),
            answers: HashMap::new(),
        }
    }
}

impl BusLink {
    pub(crate) fn link(&mut self) {
        self.local = None;
    }

    pub(crate) fn take(&mut self) -> (Vec<Message>, Vec<(u64, Op)>) {
        (std::mem::take(&mut self.messages), std::mem::take(&mut self.ops))
    }

    pub(crate) fn answer(&mut self, ticket: u64, answer: Answer) {
        if ticket < self.next_ticket {
            self.answers.insert(ticket, answer);
        }
    }
}

fn unix_seconds() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

fn topics(lua: &Lua) -> mlua::Result<Table> {
    match lua.named_registry_value::<Value>(TOPICS_KEY)? {
        Value::Table(t) => Ok(t),
        _ => {
            let t = lua.create_table()?;
            lua.set_named_registry_value(TOPICS_KEY, t.clone())?;
            Ok(t)
        }
    }
}

/// `MessagingService:SubscribeAsync(topic, callback)`.
pub(crate) fn subscribe(lua: &Lua, topic: String, f: Function) -> mlua::Result<Table> {
    if topic.is_empty() || topic.len() > playlibre_bus::MAX_TOPIC {
        return Err(runtime_err(format!("a topic name is 1 to {} characters", playlibre_bus::MAX_TOPIC)));
    }
    let all = topics(lua)?;
    let list: Table = match all.get::<Value>(topic.as_str())? {
        Value::Table(l) => l,
        _ => {
            let l = lua.create_table()?;
            all.set(topic.as_str(), l.clone())?;
            l
        }
    };
    list.raw_push(f.clone())?;
    let connection = lua.create_table()?;
    connection.set(
        DISCONNECT,
        lua.create_function(move |_, _: Value| {
            for i in 1..=list.raw_len() {
                if list.raw_get::<Value>(i)? == Value::Function(f.clone()) {
                    list.raw_remove(i)?;
                    break;
                }
            }
            if list.raw_len() == 0 {
                all.raw_set(topic.as_str(), Value::Nil)?;
            }
            Ok(())
        })?,
    )?;
    Ok(connection)
}

/// `MessagingService:PublishAsync(topic, data)`: this server's subscribers
/// get it now, the game's other servers once the host sends it.
pub(crate) fn publish(lua: &Lua, topic: String, data: Value) -> mlua::Result<()> {
    let data = to_json(&data, 0)?;
    playlibre_bus::check_message(&topic, &data).map_err(runtime_err)?;
    let message = Message { topic, data, sent: unix_seconds() };
    {
        let host = host(lua);
        let mut bus = host.bus.borrow_mut();
        if bus.local.is_none() {
            bus.messages.push(message.clone());
        }
    }
    deliver(lua, &message)
}

/// Hands `message` to every callback subscribed to its topic.
pub(crate) fn deliver(lua: &Lua, message: &Message) -> mlua::Result<()> {
    let Value::Table(list) = topics(lua)?.get::<Value>(message.topic.as_str())? else { return Ok(()) };
    let callbacks: Vec<Function> = list.sequence_values::<Function>().collect::<mlua::Result<_>>()?;
    for f in callbacks {
        let m = lua.create_table()?;
        m.set(DATA, from_json(lua, &message.data)?)?;
        m.set(SENT, message.sent)?;
        crate::bindings::spawn(lua, f, MultiValue::from_iter([Value::Table(m)]), MESSAGING_SERVICE, None)?;
    }
    Ok(())
}

/// The topics this server's scripts listen on.
pub(crate) fn subscribed(lua: &Lua) -> Vec<String> {
    let Ok(all) = topics(lua) else { return Vec::new() };
    all.pairs::<String, Table>()
        .filter_map(Result::ok)
        .filter(|(_, list)| list.raw_len() > 0)
        .map(|(topic, _)| topic)
        .collect()
}

fn answer_value(lua: &Lua, answer: &Answer) -> mlua::Result<Value> {
    let json = serde_json::to_value(answer).map_err(|e| runtime_err(e.to_string()))?;
    from_json(lua, &json)
}

/// Adds `bus_call` and `bus_poll` to the lenient layer, for the memory
/// store objects written in Luau. `bus_call(op)` gives `true, answer` when
/// the answer is ready and `false, ticket` when it must be waited for;
/// `bus_poll(ticket)` gives the answer once it has come.
pub(crate) fn add_to_layer(lua: &Lua, layer: &Table) -> mlua::Result<()> {
    layer.set(
        "bus_call",
        lua.create_function(|lua, op: Value| {
            let json = to_json(&op, 0)?;
            let op: Op = serde_json::from_value(json)
                .map_err(|e| runtime_err(format!("bad memory store call: {e}")))?;
            let host = host(lua);
            let mut bus = host.bus.borrow_mut();
            let now = bus.started.elapsed().as_secs_f64();
            if let Some(local) = &mut bus.local {
                let answer = local.run(op, now);
                drop(bus);
                return Ok((true, answer_value(lua, &answer)?));
            }
            let ticket = bus.next_ticket;
            bus.next_ticket += 1;
            bus.ops.push((ticket, op));
            Ok((false, Value::Number(ticket as f64)))
        })?,
    )?;
    layer.set(
        "bus_poll",
        lua.create_function(|lua, ticket: f64| {
            let answer = host(lua).bus.borrow_mut().answers.remove(&(ticket as u64));
            match answer {
                Some(a) => answer_value(lua, &a),
                None => Ok(Value::Nil),
            }
        })?,
    )?;
    Ok(())
}
