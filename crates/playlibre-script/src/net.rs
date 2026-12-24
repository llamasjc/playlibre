//! What scripts need to play over a network: remote events and remote
//! functions that cross between the server and the players' computers.
//!
//! The runtime never touches a socket. Scripts' sends pile up as
//! [`NetMessage`]s for the engine to take, and the engine hands back what
//! arrived from the other side. Values cross as JSON (see [`encode`]), with
//! instances written as `{"$i": id}` in this runtime's ids; the engine
//! changes those to the other side's ids with [`map_instances`].

use std::collections::HashMap;

use mlua::{Function, Lua, MultiValue, Table, Value};
use playlibre_instance::serde_json::{self, Value as Json, json};
use playlibre_instance::{CFrame, Color3, EnumKind, InstanceId, Rotation, UDim, UDim2, Vec2, Vec3};

use crate::ScriptError;
use crate::bindings::{LuaColor3, LuaEnumItem, SignalKind, as_instance, host, push_instance, take_errors};
use crate::compat::LuaBrickColor;
use crate::effects::{LuaColorSequence, LuaNumberRange, LuaNumberSequence};
use crate::types::{LuaCFrame, LuaUDim, LuaUDim2, LuaVector2};

/// Which side of a game this runtime is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NetRole {
    /// One computer: the server and the only player at once.
    #[default]
    Solo,
    /// The game's server, which other computers join.
    Server,
    /// A player's computer, joined to a server.
    Client,
}

/// The class scripts see for a `RemoteEvent` made as an unreliable one.
pub const UNRELIABLE_REMOTE_EVENT: &str = "UnreliableRemoteEvent";

/// The most bytes an unreliable event's arguments may take on the wire, as
/// the public API docs give it. Bigger ones are dropped, with a warning.
pub const UNRELIABLE_LIMIT: usize = 1000;

/// Whether `remote` is an `UnreliableRemoteEvent`: its events may be lost
/// or arrive out of order, so they go on the datagram lane.
pub fn is_unreliable(tree: &playlibre_instance::InstanceTree, remote: InstanceId) -> bool {
    tree.extras(remote).ok().and_then(|e| e.get(crate::names::STAND_IN)).is_some_and(
        |name| matches!(name, playlibre_instance::PropertyValue::String(n) if n == UNRELIABLE_REMOTE_EVENT),
    )
}

/// How many bytes `args` take on the wire.
pub fn wire_size(args: &Json) -> usize {
    serde_json::to_vec(args).map_or(usize::MAX, |b| b.len())
}

/// Whether an event fired on `remote` with `args` is dropped for being
/// over [`UNRELIABLE_LIMIT`]; says so in the Output when it is.
pub(crate) fn dropped_for_size(lua: &Lua, remote: InstanceId, args: &MultiValue) -> mlua::Result<bool> {
    if !is_unreliable(&host(lua).tree.borrow(), remote) {
        return Ok(false);
    }
    let size = wire_size(&encode_args(lua, args)?);
    if size <= UNRELIABLE_LIMIT {
        return Ok(false);
    }
    let text = format!(
        "Unreliable event dropped: its payload is {size} bytes, {} over the {UNRELIABLE_LIMIT}-byte limit",
        size - UNRELIABLE_LIMIT
    );
    host(lua).output.borrow_mut().push(crate::OutputLine { level: crate::OutputLevel::Warn, text });
    Ok(true)
}

/// Something a script sent to the other side.
#[derive(Debug, Clone, PartialEq)]
pub enum NetMessage {
    /// `FireServer`, on a client.
    ServerEvent { remote: InstanceId, args: Json },
    /// `FireClient` (to `player`) or `FireAllClients` (`player` is `None`), on the server.
    ClientEvent { remote: InstanceId, player: Option<InstanceId>, args: Json },
    /// `InvokeServer`, on a client. The answer comes back numbered `call`.
    Invoke { call: u64, remote: InstanceId, args: Json },
    /// The server's answer to `player`'s call numbered `call`: the values
    /// returned, or the error message when not `ok`.
    InvokeResult { call: u64, player: InstanceId, ok: bool, values: Json },
}

#[derive(Debug, Default)]
pub(crate) struct NetState {
    pub(crate) role: NetRole,
    /// The player on this computer, once the engine has said who it is.
    pub(crate) local_player: Option<InstanceId>,
    pub(crate) outbox: Vec<NetMessage>,
    next_call: u64,
    /// Answers to this client's calls that have arrived.
    results: HashMap<u64, (bool, Json)>,
    clock: ServerClock,
}

/// Seconds since 1970 by this computer's clock.
pub(crate) fn local_time() -> f64 {
    web_time::SystemTime::now().duration_since(web_time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

impl NetState {
    /// Notes that the server's clock read `server` (seconds since 1970)
    /// when it sent the message that just came, which answers one sent when
    /// this computer's clock read `asked`, if it answers any.
    pub(crate) fn hear_clock(&mut self, server: f64, asked: Option<f64>) {
        self.clock.hear(web_time::Instant::now(), local_time(), server, asked);
    }

    /// Forgets the readings (a new server).
    pub(crate) fn forget_clock(&mut self) {
        self.clock = ServerClock::default();
    }

    /// `workspace:GetServerTimeNow()`: the server's clock, read from here.
    pub(crate) fn server_time(&self) -> f64 {
        local_time() + self.server_ahead()
    }

    /// How far [`Self::server_time`] is ahead of this computer's clock.
    pub(crate) fn server_ahead(&self) -> f64 {
        if self.role == NetRole::Client { self.clock.ahead(web_time::Instant::now()) } else { 0.0 }
    }
}

/// How far the server's clock is ahead of this computer's, worked out
/// from the messages that carry its readings.
///
/// A reading is late by however long its message took to come, which can't
/// be known, but the server's clock is at least as far ahead as every
/// reading says. A question sent there and answered tells the other half:
/// the clock can't have read more than the answer says when the question
/// left. The truth lies between the highest of the first and the lowest of
/// the second, and the middle is off by half the difference between the
/// quickest trips there and back, whatever the delay itself.
///
/// Going by the readings alone, every player's clock ran late by their
/// delay, and whatever a game places by the time (a boss, bullets) stood
/// somewhere else on each player's screen.
#[derive(Debug, Default)]
struct ServerClock {
    /// The readings heard lately: when each came, and the least and (for
    /// an answer) the most the server's clock can be ahead by it.
    heard: Vec<(web_time::Instant, f64, Option<f64>)>,
    /// How many questions were answered so far.
    answers: u32,
    /// How far ahead scripts were told it is, and when that was so.
    told: Option<(web_time::Instant, f64)>,
    /// How far ahead it is by what was heard.
    goal: f64,
}

impl ServerClock {
    /// How long a reading counts for.
    const WINDOW: std::time::Duration = std::time::Duration::from_secs(30);
    /// After this many answers the clock scripts read no longer jumps to
    /// what a new one says, but goes there gradually.
    const SETTLED: u32 = 5;
    /// How much faster or slower than real time it then runs at most.
    const MOST_SKEW: f64 = 0.05;
    /// Further out than this (seconds) it jumps all the same.
    const RESYNC: f64 = 1.0;

    fn hear(&mut self, now: web_time::Instant, local: f64, server: f64, asked: Option<f64>) {
        if !server.is_finite() {
            return;
        }
        let least = server - local;
        // (An answer to something not asked yet is no answer.)
        let most = asked.map(|a| server - a).filter(|m| m.is_finite() && *m >= least);
        self.heard.retain(|(at, ..)| now.saturating_duration_since(*at) < Self::WINDOW);
        self.heard.push((now, least, most));
        let told = self.ahead(now);
        let least = self.heard.iter().map(|(_, l, _)| *l).fold(f64::NEG_INFINITY, f64::max);
        let most = self.heard.iter().filter_map(|(.., m)| *m).reduce(f64::min);
        self.goal = most.map_or(least, |most| (least + most) / 2.0);
        let jump = self.answers < Self::SETTLED || (self.goal - told).abs() > Self::RESYNC;
        self.answers += u32::from(asked.is_some());
        self.told = Some((now, if jump { self.goal } else { told }));
    }

    fn ahead(&self, now: web_time::Instant) -> f64 {
        let Some((at, told)) = self.told else { return 0.0 };
        let most = now.saturating_duration_since(at).as_secs_f64() * Self::MOST_SKEW;
        told + (self.goal - told).clamp(-most, most)
    }
}

pub(crate) fn role(lua: &Lua) -> NetRole {
    host(lua).net.borrow().role
}

pub(crate) fn send(lua: &Lua, message: NetMessage) {
    host(lua).net.borrow_mut().outbox.push(message);
}

fn runtime_err(message: impl Into<String>) -> mlua::Error {
    mlua::Error::runtime(message.into())
}

// ---------------------------------------------------------------------------
// Values on the wire
// ---------------------------------------------------------------------------

fn number(n: f64) -> Json {
    match serde_json::Number::from_f64(n) {
        Some(n) => Json::Number(n),
        None if n.is_nan() => json!({ "$n": "nan" }),
        None => json!({ "$n": if n > 0.0 { "inf" } else { "-inf" } }),
    }
}

fn bytes(b: &[u8]) -> Json {
    Json::String(data_encoding::BASE64.encode(b))
}

fn floats(values: &[f32]) -> Json {
    Json::Array(values.iter().map(|v| number(f64::from(*v))).collect())
}

/// A script value as JSON for sending. Tables become lists or objects;
/// instances, vectors, colours, CFrames, UDims and enum items are tagged
/// objects like `{"$v3": [x, y, z]}`.
pub fn encode(lua: &Lua, value: &Value) -> mlua::Result<Json> {
    encode_in(lua, value, &mut Vec::new())
}

/// The tables around the one being copied.
type Path = Vec<*const std::ffi::c_void>;

fn enter(path: &mut Path, table: &Table) -> mlua::Result<()> {
    let at = table.to_pointer();
    if path.len() > 100 || path.contains(&at) {
        return Err(runtime_err("tables cannot be cyclic"));
    }
    path.push(at);
    Ok(())
}

fn encode_in(lua: &Lua, value: &Value, path: &mut Path) -> mlua::Result<Json> {
    Ok(match value {
        Value::Nil => Json::Null,
        Value::Boolean(b) => Json::Bool(*b),
        Value::Integer(n) => number(*n as f64),
        Value::Number(n) => number(*n),
        Value::String(s) => match s.to_str() {
            Ok(text) => Json::String(text.to_owned()),
            Err(_) => json!({ "$s": bytes(&s.as_bytes()) }),
        },
        Value::Buffer(b) => json!({ "$b": bytes(&b.to_vec()) }),
        Value::Table(table) if has_type(table) => match crate::items::as_text(lua, value) {
            Some(text) => json!({ "$t": text }),
            None => Json::Null,
        },
        Value::Table(table) => {
            enter(path, table)?;
            let len = table.raw_len();
            let pairs: Vec<(Value, Value)> = table.pairs::<Value, Value>().collect::<mlua::Result<_>>()?;
            let json = if pairs.len() == len || len > 0 && pairs.iter().any(|(k, _)| k.is_string()) {
                let items: mlua::Result<Vec<Json>> =
                    (1..=len).map(|i| encode_in(lua, &table.raw_get::<Value>(i)?, path)).collect();
                Json::Array(items?)
            } else {
                let mut map = serde_json::Map::new();
                for (k, v) in pairs {
                    let key = match k {
                        Value::String(s) => s.to_str()?.to_owned(),
                        Value::Integer(n) => n.to_string(),
                        Value::Number(n) => n.to_string(),
                        other => {
                            return Err(runtime_err(format!(
                                "tables sent over the network can't have {} keys",
                                other.type_name()
                            )));
                        }
                    };
                    map.insert(key, encode_in(lua, &v, path)?);
                }
                Json::Object(map)
            };
            path.pop();
            json
        }
        Value::Vector(v) => json!({ "$v3": floats(&[v.x(), v.y(), v.z()]) }),
        Value::UserData(ud) => {
            if let Some(id) = as_instance(value) {
                json!({ "$i": id.to_bits() })
            } else if let Ok(c) = ud.borrow::<LuaColor3>() {
                json!({ "$c3": floats(&[c.0.r, c.0.g, c.0.b]) })
            } else if let Ok(v) = ud.borrow::<LuaVector2>() {
                json!({ "$v2": floats(&[v.0.x, v.0.y]) })
            } else if let Ok(u) = ud.borrow::<LuaUDim2>() {
                let u = u.0;
                json!({ "$u2": floats(&[u.x_scale, u.x_offset, u.y_scale, u.y_offset]) })
            } else if let Ok(u) = ud.borrow::<LuaUDim>() {
                json!({ "$u": floats(&[u.0.scale, u.0.offset]) })
            } else if let Ok(c) = ud.borrow::<LuaCFrame>() {
                let CFrame { pos, rot } = c.0;
                let mut all = vec![pos.x, pos.y, pos.z];
                for axis in [rot.x, rot.y, rot.z] {
                    all.extend([axis.x, axis.y, axis.z]);
                }
                json!({ "$cf": floats(&all) })
            } else if let Ok(e) = ud.borrow::<LuaEnumItem>() {
                json!({ "$e": [e.0.kind().kind_name(), e.0.file_name()] })
            } else if let Ok(r) = ud.borrow::<LuaNumberRange>() {
                json!({ "$nr": floats(&[r.0.x, r.0.y]) })
            } else if let Ok(seq) = ud.borrow::<LuaNumberSequence>() {
                let points: Vec<f32> = seq.0.iter().flat_map(|&(t, v)| [t, v]).collect();
                json!({ "$ns": floats(&points) })
            } else if let Ok(seq) = ud.borrow::<LuaColorSequence>() {
                let points: Vec<f32> = seq.0.iter().flat_map(|&(t, c)| [t, c.r, c.g, c.b]).collect();
                json!({ "$cs": floats(&points) })
            } else if let Ok(b) = ud.borrow::<LuaBrickColor>() {
                json!({ "$bc": b.0 })
            } else {
                match crate::items::as_text(lua, value) {
                    Some(text) => json!({ "$t": text }),
                    None => Json::Null,
                }
            }
        }
        _ => Json::Null,
    })
}

/// Whether `typeof` gives the table a name of its own.
fn has_type(table: &Table) -> bool {
    table.metatable().is_some_and(|m| m.contains_key("__typeof").unwrap_or(false))
}

/// `args` as whoever gets them sees them: tables are copies.
pub(crate) fn copy_args(lua: &Lua, args: MultiValue) -> mlua::Result<MultiValue> {
    if !args.iter().any(Value::is_table) {
        return Ok(args);
    }
    args.into_iter().map(|v| copy_value(lua, v, &mut Path::new())).collect()
}

fn copy_value(lua: &Lua, value: Value, path: &mut Path) -> mlua::Result<Value> {
    let Value::Table(table) = &value else { return Ok(value) };
    // Fonts and the like are tables here.
    if has_type(table) {
        return Ok(value);
    }
    enter(path, table)?;
    let len = table.raw_len();
    let copy = lua.create_table_with_capacity(len, 0)?;
    table.for_each::<Value, Value>(|k, v| {
        if len > 0 && k.is_string() {
            return Ok(());
        }
        copy.raw_set(k, copy_value(lua, v, path)?)
    })?;
    path.pop();
    Ok(Value::Table(copy))
}

/// Script arguments as a JSON list.
pub(crate) fn encode_args(lua: &Lua, args: &MultiValue) -> mlua::Result<Json> {
    Ok(Json::Array(args.iter().map(|v| encode(lua, v)).collect::<mlua::Result<_>>()?))
}

fn tagged<'a>(map: &'a serde_json::Map<String, Json>, tag: &str) -> Option<&'a Json> {
    if map.len() == 1 { map.get(tag) } else { None }
}

fn float_list(json: &Json, len: usize) -> Option<Vec<f32>> {
    let items = json.as_array().filter(|a| a.len() == len)?;
    items.iter().map(|v| v.as_f64().map(|f| f as f32)).collect()
}

/// A list of floats whose length is a multiple of `each`, at most `most` long.
fn float_groups(json: &Json, each: usize, most: usize) -> Option<Vec<f32>> {
    let items = json.as_array().filter(|a| a.len() % each == 0 && a.len() <= most)?;
    items.iter().map(|v| v.as_f64().map(|f| f as f32)).collect()
}

fn unbytes(json: &Json) -> Option<Vec<u8>> {
    data_encoding::BASE64.decode(json.as_str()?.as_bytes()).ok()
}

/// Turns [`encode`]'s JSON back into a script value. Instances that don't
/// exist here become `nil`.
pub fn decode(lua: &Lua, json: &Json) -> mlua::Result<Value> {
    Ok(match json {
        Json::Null => Value::Nil,
        Json::Bool(b) => Value::Boolean(*b),
        Json::Number(n) => Value::Number(n.as_f64().unwrap_or(0.0)),
        Json::String(s) => Value::String(lua.create_string(s)?),
        Json::Array(items) => {
            if items.iter().all(Json::is_number) {
                let numbers = items.iter().map(|n| n.as_f64().unwrap_or(0.0));
                return Ok(Value::Table(lua.create_sequence_from(numbers)?));
            }
            let values: Vec<Value> =
                items.iter().map(|item| decode(lua, item)).collect::<mlua::Result<_>>()?;
            Value::Table(lua.create_sequence_from(values)?)
        }
        Json::Object(map) => {
            if let Some(bits) = tagged(map, "$i").and_then(Json::as_u64) {
                let id = InstanceId::from_bits(bits);
                let alive = {
                    let host = host(lua);
                    let tree = host.tree.borrow();
                    tree.exists(id) && !tree.is_destroyed(id).unwrap_or(true)
                };
                return Ok(if alive { Value::UserData(push_instance(lua, id)?) } else { Value::Nil });
            }
            if let Some(n) = tagged(map, "$n").and_then(Json::as_str) {
                return Ok(Value::Number(match n {
                    "inf" => f64::INFINITY,
                    "-inf" => f64::NEG_INFINITY,
                    _ => f64::NAN,
                }));
            }
            if let Some(b) = tagged(map, "$s").and_then(unbytes) {
                return Ok(Value::String(lua.create_string(b)?));
            }
            if let Some(b) = tagged(map, "$b").and_then(unbytes) {
                return Ok(Value::Buffer(lua.create_buffer(b)?));
            }
            if let Some(text) = tagged(map, "$t").and_then(Json::as_str) {
                return crate::items::from_text(lua, text);
            }
            if let Some(v) = tagged(map, "$nr").and_then(|j| float_list(j, 2)) {
                return Ok(Value::UserData(lua.create_userdata(LuaNumberRange(Vec2::new(v[0], v[1])))?));
            }
            if let Some(v) = tagged(map, "$ns").and_then(|j| float_groups(j, 2, 40)) {
                let points = v.chunks(2).map(|p| (p[0], p[1])).collect();
                return Ok(Value::UserData(lua.create_userdata(LuaNumberSequence(points))?));
            }
            if let Some(v) = tagged(map, "$cs").and_then(|j| float_groups(j, 4, 80)) {
                let points = v.chunks(4).map(|p| (p[0], Color3::new(p[1], p[2], p[3]))).collect();
                return Ok(Value::UserData(lua.create_userdata(LuaColorSequence(points))?));
            }
            if let Some(i) = tagged(map, "$bc").and_then(Json::as_u64) {
                return Ok(match crate::compat::brick_color(i as usize) {
                    Some(b) => Value::UserData(lua.create_userdata(b)?),
                    None => Value::Nil,
                });
            }
            if let Some(v) = tagged(map, "$v3").and_then(|j| float_list(j, 3)) {
                return Ok(crate::bindings::vector_value(Vec3::new(v[0], v[1], v[2])));
            }
            if let Some(v) = tagged(map, "$c3").and_then(|j| float_list(j, 3)) {
                return Ok(Value::UserData(lua.create_userdata(LuaColor3(Color3::new(v[0], v[1], v[2])))?));
            }
            if let Some(v) = tagged(map, "$v2").and_then(|j| float_list(j, 2)) {
                return Ok(Value::UserData(lua.create_userdata(LuaVector2(Vec2::new(v[0], v[1])))?));
            }
            if let Some(v) = tagged(map, "$u2").and_then(|j| float_list(j, 4)) {
                let u = UDim2::new(v[0], v[1], v[2], v[3]);
                return Ok(Value::UserData(lua.create_userdata(LuaUDim2(u))?));
            }
            if let Some(v) = tagged(map, "$u").and_then(|j| float_list(j, 2)) {
                return Ok(Value::UserData(lua.create_userdata(LuaUDim(UDim::new(v[0], v[1])))?));
            }
            if let Some(v) = tagged(map, "$cf").and_then(|j| float_list(j, 12)) {
                let axis = |i: usize| Vec3::new(v[i], v[i + 1], v[i + 2]);
                let rot = Rotation { x: axis(3), y: axis(6), z: axis(9) };
                return Ok(Value::UserData(lua.create_userdata(LuaCFrame(CFrame::new(axis(0), rot)))?));
            }
            if let Some(pair) = tagged(map, "$e").and_then(Json::as_array).filter(|a| a.len() == 2) {
                let (kind, name) = (pair[0].as_str().unwrap_or(""), pair[1].as_str().unwrap_or(""));
                let item =
                    EnumKind::ALL.iter().find(|k| k.kind_name() == kind).and_then(|k| k.from_file_name(name));
                return Ok(match item {
                    Some(item) => crate::bindings::enum_item(lua, item)?,
                    None => Value::Nil,
                });
            }
            let table = lua.create_table_with_capacity(0, map.len())?;
            for (k, v) in map {
                table.raw_set(k.as_str(), decode(lua, v)?)?;
            }
            Value::Table(table)
        }
    })
}

pub(crate) fn decode_args(lua: &Lua, json: &Json) -> mlua::Result<MultiValue> {
    let mut out = MultiValue::new();
    for item in json.as_array().map(Vec::as_slice).unwrap_or_default() {
        out.push_back(decode(lua, item)?);
    }
    Ok(out)
}

/// Rewrites every instance in [`encode`]'s JSON with `map`, for sending it
/// to a computer whose ids differ. Instances `map` doesn't know become `null`.
pub fn map_instances(json: &mut Json, map: &mut impl FnMut(InstanceId) -> Option<InstanceId>) {
    match json {
        Json::Array(items) => items.iter_mut().for_each(|item| map_instances(item, map)),
        Json::Object(object) => {
            if let Some(bits) = tagged(object, "$i").and_then(Json::as_u64) {
                *json = match map(InstanceId::from_bits(bits)) {
                    Some(id) => json!({ "$i": id.to_bits() }),
                    None => Json::Null,
                };
                return;
            }
            object.values_mut().for_each(|v| map_instances(v, map));
        }
        _ => {}
    }
}

// ---------------------------------------------------------------------------
// What arrives from the other side
// ---------------------------------------------------------------------------

/// A client fired `remote` with `args`: fires `OnServerEvent(player, ...)`.
pub(crate) fn server_event(
    lua: &Lua,
    remote: InstanceId,
    player: InstanceId,
    args: &Json,
) -> Vec<ScriptError> {
    match decode_args(lua, args) {
        Ok(args) => crate::services::fire_args(lua, SignalKind::ServerEvent(remote), Some(player), args),
        Err(err) => report(lua, err),
    }
    take_errors(lua)
}

/// The server fired `remote` at this computer: fires `OnClientEvent(...)`.
pub(crate) fn client_event(lua: &Lua, remote: InstanceId, args: &Json) -> Vec<ScriptError> {
    match decode_args(lua, args) {
        Ok(args) => crate::services::fire_args(lua, SignalKind::ClientEvent(remote), None, args),
        Err(err) => report(lua, err),
    }
    take_errors(lua)
}

fn report(lua: &Lua, err: mlua::Error) {
    host(lua).errors.borrow_mut().push(ScriptError { script: "network".into(), message: err.to_string() });
}

/// A client called `remote:InvokeServer(...)`: runs `OnServerInvoke` in its
/// own thread (so it may wait) and sends the answer when it returns.
pub(crate) fn serve_invoke(
    lua: &Lua,
    call: u64,
    remote: InstanceId,
    player: InstanceId,
    args: &Json,
) -> Vec<ScriptError> {
    let result = (|| -> mlua::Result<()> {
        let serve: Function = lua.named_registry_value(crate::calls::INVOKE_SERVE_FN)?;
        let mut all = MultiValue::new();
        all.push_back(Value::UserData(push_instance(lua, remote)?));
        all.push_back(Value::Number(call as f64));
        all.push_back(Value::UserData(push_instance(lua, player)?));
        all.extend(decode_args(lua, args)?);
        crate::bindings::spawn(lua, serve, all, "network", None)
    })();
    if let Err(err) = result {
        report(lua, err);
    }
    take_errors(lua)
}

/// The server answered this computer's call numbered `call`.
pub(crate) fn invoke_result(lua: &Lua, call: u64, ok: bool, values: Json) {
    host(lua).net.borrow_mut().results.insert(call, (ok, values));
}

// ---------------------------------------------------------------------------
// Host functions for the invoke prelude
// ---------------------------------------------------------------------------

/// `send(remote, ...)`: on a client, sends the call and returns its number;
/// elsewhere returns nothing, and the call is answered here.
pub(crate) fn send_invoke_fn(lua: &Lua) -> mlua::Result<Function> {
    lua.create_function(|lua, args: MultiValue| {
        if role(lua) != NetRole::Client {
            return Ok(None);
        }
        let mut args = args.into_iter();
        let remote = args
            .next()
            .as_ref()
            .and_then(as_instance)
            .ok_or_else(|| runtime_err("call it with a colon, like remote:InvokeServer()"))?;
        let rest: MultiValue = args.collect();
        let args = encode_args(lua, &rest)?;
        let host = host(lua);
        let mut net = host.net.borrow_mut();
        net.next_call += 1;
        let call = net.next_call;
        net.outbox.push(NetMessage::Invoke { call, remote, args });
        Ok(Some(call))
    })
}

/// `poll(call)`: whether the answer has arrived, whether it worked, and the
/// values (a packed table) or the error message.
pub(crate) fn poll_invoke_fn(lua: &Lua) -> mlua::Result<Function> {
    lua.create_function(|lua, call: u64| {
        let Some((ok, values)) = host(lua).net.borrow_mut().results.remove(&call) else {
            return Ok((false, false, Value::Nil));
        };
        if !ok {
            let message = values.as_str().unwrap_or("the server's OnServerInvoke failed").to_owned();
            return Ok((true, false, Value::String(lua.create_string(&message)?)));
        }
        let table = lua.create_table()?;
        let items = values.as_array().cloned().unwrap_or_default();
        for (i, item) in items.iter().enumerate() {
            table.raw_set(i + 1, decode(lua, item)?)?;
        }
        table.raw_set("n", items.len())?;
        Ok((true, true, Value::Table(table)))
    })
}

/// `reply(call, player, ok, ...)`: sends the answer to a client's call.
pub(crate) fn reply_fn(lua: &Lua) -> mlua::Result<Function> {
    lua.create_function(|lua, args: MultiValue| {
        let mut args = args.into_iter();
        let call = match args.next() {
            Some(Value::Number(n)) => n as u64,
            Some(Value::Integer(n)) => n as u64,
            _ => return Err(runtime_err("reply needs a call number")),
        };
        let player =
            args.next().as_ref().and_then(as_instance).ok_or_else(|| runtime_err("reply needs a player"))?;
        let ok = matches!(args.next(), Some(Value::Boolean(true)));
        let rest: MultiValue = args.collect();
        let (ok, values) = if ok {
            match encode_args(lua, &rest) {
                Ok(values) => (true, values),
                Err(err) => (false, Json::String(err.to_string())),
            }
        } else {
            // Only what went wrong goes to the player: never the server's
            // stack traceback (its scripts' names and lines).
            let message = match rest.front() {
                Some(Value::String(s)) => s.to_str().map(|s| s.to_owned()).unwrap_or_default(),
                Some(Value::Error(err)) => match err.as_ref() {
                    mlua::Error::CallbackError { cause, .. } => cause.to_string(),
                    other => other.to_string(),
                },
                _ => "OnServerInvoke failed".to_owned(),
            };
            let message = message.split("\nstack traceback").next().unwrap_or_default().to_owned();
            (false, Json::String(message))
        };
        send(lua, NetMessage::InvokeResult { call, player, ok, values });
        Ok(())
    })
}
