//! `SharedTable`: a table every VM (and every parallel thread) sees the
//! same contents of, as on the reference platform. Keys are strings or
//! numbers; values are nil, booleans, numbers, vectors, strings, instances
//! and other shared tables (a plain table put in becomes a shared table).
//! Each access takes the table's lock, so `increment` and `update` are
//! atomic.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};

use mlua::{Lua, MetaMethod, UserData, UserDataMethods, Value};
use playlibre_instance::InstanceId;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Key {
    Number(u64),
    Text(Arc<[u8]>),
}

#[derive(Debug, Clone)]
enum Item {
    Bool(bool),
    Number(f64),
    Vector([f32; 3]),
    Text(Arc<[u8]>),
    Instance(InstanceId),
    Table(SharedTable),
}

impl PartialEq for Item {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Item::Bool(a), Item::Bool(b)) => a == b,
            (Item::Number(a), Item::Number(b)) => a.to_bits() == b.to_bits(),
            (Item::Vector(a), Item::Vector(b)) => a == b,
            (Item::Text(a), Item::Text(b)) => a == b,
            (Item::Instance(a), Item::Instance(b)) => a == b,
            (Item::Table(a), Item::Table(b)) => Arc::ptr_eq(&a.0, &b.0),
            _ => false,
        }
    }
}

#[derive(Debug, Default)]
struct Inner {
    items: BTreeMap<Key, Item>,
    frozen: bool,
}

/// A shared table (cheap to clone: clones share the contents).
#[derive(Debug, Clone, Default)]
pub(crate) struct SharedTable(Arc<Mutex<Inner>>);

impl SharedTable {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn frozen(&self) -> bool {
        self.lock().frozen
    }
}

fn err(text: impl Into<String>) -> mlua::Error {
    mlua::Error::runtime(text.into())
}

fn key(value: &Value) -> mlua::Result<Key> {
    match value {
        Value::Integer(n) => Ok(Key::Number((*n as f64).to_bits())),
        Value::Number(n) if n.is_nan() => Err(err("a SharedTable key can't be NaN")),
        Value::Number(n) => Ok(Key::Number((if *n == 0.0 { 0.0 } else { *n }).to_bits())),
        Value::String(s) => Ok(Key::Text((&*s.as_bytes()).into())),
        other => {
            Err(err(format!("a SharedTable key must be a string or a number, not a {}", other.type_name())))
        }
    }
}

fn key_value(lua: &Lua, key: &Key) -> mlua::Result<Value> {
    Ok(match key {
        Key::Number(bits) => Value::Number(f64::from_bits(*bits)),
        Key::Text(s) => Value::String(lua.create_string(s)?),
    })
}

/// A value to keep in a shared table (`None` for nil).
fn item(value: &Value, depth: usize) -> mlua::Result<Option<Item>> {
    Ok(Some(match value {
        Value::Nil => return Ok(None),
        Value::Boolean(b) => Item::Bool(*b),
        Value::Integer(n) => Item::Number(*n as f64),
        Value::Number(n) => Item::Number(*n),
        Value::Vector(v) => Item::Vector([v.x(), v.y(), v.z()]),
        Value::String(s) => Item::Text((&*s.as_bytes()).into()),
        Value::Table(t) => Item::Table(from_table(t, depth + 1)?),
        Value::UserData(ud) => {
            if let Ok(st) = ud.borrow::<SharedTable>() {
                Item::Table(st.clone())
            } else if let Some(id) = crate::bindings::as_instance(value) {
                Item::Instance(id)
            } else {
                return Err(err("that value can't be put in a SharedTable"));
            }
        }
        other => return Err(err(format!("a {} can't be put in a SharedTable", other.type_name()))),
    }))
}

fn from_table(t: &mlua::Table, depth: usize) -> mlua::Result<SharedTable> {
    if depth > 64 {
        return Err(err("tables put in a SharedTable can't be nested that deeply"));
    }
    let st = SharedTable::default();
    {
        let mut inner = st.lock();
        for pair in t.pairs::<Value, Value>() {
            let (k, v) = pair?;
            if let Some(v) = item(&v, depth)? {
                inner.items.insert(key(&k)?, v);
            }
        }
    }
    Ok(st)
}

fn value(lua: &Lua, item: &Item) -> mlua::Result<Value> {
    Ok(match item {
        Item::Bool(b) => Value::Boolean(*b),
        Item::Number(n) => Value::Number(*n),
        Item::Vector([x, y, z]) => Value::Vector(mlua::Vector::new(*x, *y, *z)),
        Item::Text(s) => Value::String(lua.create_string(s)?),
        Item::Instance(id) => Value::UserData(crate::bindings::push_instance(lua, *id)?),
        Item::Table(t) => Value::UserData(lua.create_userdata(t.clone())?),
    })
}

fn get(lua: &Lua, st: &SharedTable, k: &Value) -> mlua::Result<Value> {
    let k = key(k)?;
    let found = st.lock().items.get(&k).cloned();
    found.map_or(Ok(Value::Nil), |i| value(lua, &i))
}

fn set(st: &SharedTable, k: &Value, v: &Value) -> mlua::Result<()> {
    let k = key(k)?;
    let v = item(v, 0)?;
    let mut inner = st.lock();
    if inner.frozen {
        return Err(err("this SharedTable is frozen"));
    }
    match v {
        Some(v) => inner.items.insert(k, v),
        None => inner.items.remove(&k),
    };
    Ok(())
}

fn clone_of(st: &SharedTable, deep: bool, freeze: bool) -> SharedTable {
    let inner = st.lock();
    let items = inner
        .items
        .iter()
        .map(|(k, v)| {
            let v = match v {
                Item::Table(t) if deep => Item::Table(clone_of(t, true, freeze)),
                other => other.clone(),
            };
            (k.clone(), v)
        })
        .collect();
    SharedTable(Arc::new(Mutex::new(Inner { items, frozen: freeze })))
}

impl UserData for SharedTable {
    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_meta_method(MetaMethod::Index, |lua, this, k: Value| get(lua, this, &k));
        m.add_meta_method(MetaMethod::NewIndex, |_, this, (k, v): (Value, Value)| set(this, &k, &v));
        m.add_meta_method(MetaMethod::Len, |_, this, ()| Ok(this.lock().items.len()));
        m.add_meta_method(MetaMethod::Eq, |_, this, other: mlua::AnyUserData| {
            Ok(other.borrow::<SharedTable>().is_ok_and(|o| Arc::ptr_eq(&this.0, &o.0)))
        });
        m.add_meta_method(MetaMethod::ToString, |_, _, ()| Ok("SharedTable"));
        // `for k, v in st do`: over the contents as they are when it starts.
        m.add_meta_method(MetaMethod::Iter, |lua, this, ()| {
            let snapshot = lua.create_table()?;
            let entries: Vec<(Key, Item)> =
                this.lock().items.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
            for (k, v) in entries {
                snapshot.raw_set(key_value(lua, &k)?, value(lua, &v)?)?;
            }
            let next: mlua::Function = lua.globals().get("next")?;
            Ok((next, snapshot))
        });
    }
}

/// The `SharedTable` library and `SharedTableRegistry`'s functions.
pub(crate) fn install(lua: &Lua) -> mlua::Result<()> {
    let lib = lua.create_table()?;
    lib.set(
        "new",
        lua.create_function(|lua, t: Option<mlua::Table>| {
            let st = match t {
                Some(t) => from_table(&t, 0)?,
                None => SharedTable::default(),
            };
            lua.create_userdata(st)
        })?,
    )?;
    lib.set(
        "clear",
        lua.create_function(|_, st: mlua::UserDataRef<SharedTable>| {
            let mut inner = st.lock();
            if inner.frozen {
                return Err(err("this SharedTable is frozen"));
            }
            inner.items.clear();
            Ok(())
        })?,
    )?;
    lib.set(
        "clone",
        lua.create_function(|lua, (st, deep): (mlua::UserDataRef<SharedTable>, Option<bool>)| {
            lua.create_userdata(clone_of(&st, deep.unwrap_or(false), false))
        })?,
    )?;
    lib.set(
        "cloneAndFreeze",
        lua.create_function(|lua, (st, deep): (mlua::UserDataRef<SharedTable>, Option<bool>)| {
            lua.create_userdata(clone_of(&st, deep.unwrap_or(false), true))
        })?,
    )?;
    lib.set("isFrozen", lua.create_function(|_, st: mlua::UserDataRef<SharedTable>| Ok(st.frozen()))?)?;
    lib.set("size", lua.create_function(|_, st: mlua::UserDataRef<SharedTable>| Ok(st.lock().items.len()))?)?;
    lib.set(
        "increment",
        lua.create_function(|_, (st, k, by): (mlua::UserDataRef<SharedTable>, Value, f64)| {
            let k = key(&k)?;
            let mut inner = st.lock();
            if inner.frozen {
                return Err(err("this SharedTable is frozen"));
            }
            let old = match inner.items.get(&k) {
                None => 0.0,
                Some(Item::Number(n)) => *n,
                Some(_) => return Err(err("SharedTable.increment needs a number there")),
            };
            inner.items.insert(k, Item::Number(old + by));
            Ok(old)
        })?,
    )?;
    // Atomic: `f` runs outside the lock, and its answer is only kept if the
    // value didn't change meanwhile (otherwise `f` runs again).
    lib.set(
        "update",
        lua.create_function(|lua, (st, k, f): (mlua::UserDataRef<SharedTable>, Value, mlua::Function)| {
            let key = key(&k)?;
            for _ in 0..1000 {
                let old = st.lock().items.get(&key).cloned();
                let given = old.as_ref().map_or(Ok(Value::Nil), |i| value(lua, i))?;
                let new = item(&f.call::<Value>(given)?, 0)?;
                let mut inner = st.lock();
                if inner.frozen {
                    return Err(err("this SharedTable is frozen"));
                }
                if inner.items.get(&key) == old.as_ref() {
                    match new {
                        Some(v) => inner.items.insert(key, v),
                        None => inner.items.remove(&key),
                    };
                    return Ok(());
                }
            }
            Err(err("SharedTable.update kept losing to other threads"))
        })?,
    )?;
    lib.set_readonly(true);
    lua.globals().set("SharedTable", lib)?;
    Ok(())
}

/// `SharedTableRegistry:GetSharedTable(name)`: the table of that name,
/// made empty the first time.
pub(crate) fn registry_get(lua: &Lua, name: String) -> mlua::Result<mlua::AnyUserData> {
    let registry = crate::bindings::host(lua).lanes.registry.clone();
    let st = registry.lock().unwrap_or_else(|e| e.into_inner()).entry(name).or_default().clone();
    lua.create_userdata(st)
}

/// `SharedTableRegistry:SetSharedTable(name, table)` (nil removes it).
pub(crate) fn registry_set(
    lua: &Lua,
    name: String,
    st: Option<mlua::UserDataRef<SharedTable>>,
) -> mlua::Result<()> {
    let registry = crate::bindings::host(lua).lanes.registry.clone();
    let mut map = registry.lock().unwrap_or_else(|e| e.into_inner());
    match st {
        Some(st) => map.insert(name, st.clone()),
        None => map.remove(&name),
    };
    Ok(())
}
