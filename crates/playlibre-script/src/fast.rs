//! Instance property reads and writes answered by C functions on the
//! instance metatable, without mlua's per-call work. Anything they can't
//! answer goes on to the usual `__index` and `__newindex`.
#![allow(unsafe_code)]

use std::cell::RefCell;
use std::ffi::{c_int, c_void};

use mlua::{Lua, ffi};
use playlibre_instance::{CFrame, ClassKind, InstanceId, Property, PropertyValue, Vec3};

use crate::bindings::{Host, LuaInstance, host};
use crate::types::LuaCFrame;

type Names = foldhash::HashMap<Box<[u8]>, Property>;

/// Member names known to be plain properties, by class.
#[derive(Default)]
pub(crate) struct Members {
    reads: RefCell<Vec<Names>>,
    writes: RefCell<Vec<Names>>,
}

impl Members {
    fn find(list: &RefCell<Vec<Names>>, class: ClassKind, key: &[u8]) -> Option<Property> {
        list.borrow().get(class as usize)?.get(key).copied()
    }

    fn note(list: &RefCell<Vec<Names>>, class: ClassKind, key: &str, property: Property) {
        let mut list = list.borrow_mut();
        let i = class as usize;
        if list.len() <= i {
            list.resize_with(i + 1, Names::default);
        }
        if !list[i].contains_key(key.as_bytes()) {
            list[i].insert(key.as_bytes().into(), property);
        }
    }

    pub(crate) fn note_read(&self, class: ClassKind, key: &str, property: Property) {
        Self::note(&self.reads, class, key, property);
    }

    pub(crate) fn note_write(&self, class: ClassKind, key: &str, property: Property) {
        Self::note(&self.writes, class, key, property);
    }
}

const CACHE: c_int = ffi::lua_upvalueindex(2);
const HOST: c_int = ffi::lua_upvalueindex(3);
const META: c_int = ffi::lua_upvalueindex(4);
const CFRAME_META: c_int = ffi::lua_upvalueindex(5);

pub(crate) fn install(lua: &Lua) -> mlua::Result<()> {
    let probe = lua.create_userdata(LuaInstance(InstanceId::from_bits(0)))?;
    let cframe = lua.create_userdata(LuaCFrame(CFrame::IDENTITY))?;
    let cache: mlua::Table = lua.named_registry_value(crate::bindings::INSTANCE_CACHE)?;
    let host = host(lua) as *const Host as *mut c_void;
    unsafe {
        lua.exec_raw::<()>((probe, cache, cframe), |state| {
            ffi::lua_getmetatable(state, 3);
            let cframe_meta = ffi::lua_topointer(state, 4) as *mut c_void;
            ffi::lua_settop(state, 2);
            ffi::lua_getmetatable(state, 1);
            let meta = ffi::lua_topointer(state, 3) as *mut c_void;
            let readonly = ffi::lua_getreadonly(state, 3);
            ffi::lua_setreadonly(state, 3, 0);
            let both: [(&std::ffi::CStr, ffi::lua_CFunction); 2] =
                [(c"__index", index), (c"__newindex", new_index)];
            for (name, f) in both {
                ffi::lua_rawgetfield(state, 3, name.as_ptr());
                ffi::lua_pushvalue(state, 2);
                ffi::lua_pushlightuserdata(state, host);
                ffi::lua_pushlightuserdata(state, meta);
                ffi::lua_pushlightuserdata(state, cframe_meta);
                ffi::lua_pushcclosurek(state, f, name.as_ptr(), 5, None);
                ffi::lua_rawsetfield(state, 3, name.as_ptr());
            }
            ffi::lua_setreadonly(state, 3, readonly);
            ffi::lua_settop(state, 0);
        })
    }
}

unsafe fn instance<'a>(state: *mut ffi::lua_State) -> Option<(InstanceId, &'a Host)> {
    unsafe {
        if !std::ptr::eq(ffi::lua_getmetatablepointer(state, 1), ffi::lua_touserdata(state, META)) {
            return None;
        }
        let ud = mlua::userdata::userdata_ptr::<LuaInstance>(state, 1)?;
        Some(((*ud).0, &*(ffi::lua_touserdata(state, HOST) as *const Host)))
    }
}

unsafe fn key<'a>(state: *mut ffi::lua_State) -> Option<&'a [u8]> {
    unsafe {
        if ffi::lua_type(state, 2) != ffi::LUA_TSTRING {
            return None;
        }
        let mut len = 0;
        let s = ffi::lua_tolstring(state, 2, &mut len);
        Some(std::slice::from_raw_parts(s as *const u8, len))
    }
}

enum Read {
    Nil,
    Bool(bool),
    Number(f64),
    Vector(Vec3),
    Text(String),
    Instance(InstanceId),
}

fn read(host: &Host, id: InstanceId, key: &[u8]) -> Option<Read> {
    let tree = host.tree.try_borrow().ok()?;
    if key == b"Name" {
        return Some(Read::Text(tree.name(id).ok()?.to_owned()));
    }
    if key == b"Parent" {
        return tree.parent(id).ok()?.map(Read::Instance);
    }
    let class = tree.class(id).ok()?;
    let property = Members::find(&host.fast.reads, class, key)?;
    Some(match tree.get(id, property).ok()? {
        PropertyValue::Bool(b) => Read::Bool(b),
        PropertyValue::Number(n) => Read::Number(n),
        PropertyValue::Vec3(v) => Read::Vector(v),
        PropertyValue::String(s) => Read::Text(s),
        PropertyValue::Ref(Some(r)) => Read::Instance(r),
        PropertyValue::Ref(None) => Read::Nil,
        _ => return None,
    })
}

unsafe fn push(state: *mut ffi::lua_State, value: Read) -> bool {
    unsafe {
        match value {
            Read::Nil => ffi::lua_pushnil(state),
            Read::Bool(b) => ffi::lua_pushboolean(state, b as c_int),
            Read::Number(n) => ffi::lua_pushnumber(state, n),
            Read::Vector(v) => ffi::lua_pushvector(state, v.x, v.y, v.z),
            Read::Text(s) => {
                ffi::lua_pushlstring(state, s.as_ptr() as *const _, s.len());
            }
            Read::Instance(id) => {
                ffi::lua_pushnumber(state, id.to_bits() as f64);
                if ffi::lua_rawget(state, CACHE) != ffi::LUA_TUSERDATA {
                    ffi::lua_pop(state, 1);
                    return false;
                }
            }
        }
        true
    }
}

unsafe extern "C-unwind" fn index(state: *mut ffi::lua_State) -> c_int {
    unsafe {
        let value = match (instance(state), key(state)) {
            (Some((id, host)), Some(key)) => read(host, id, key),
            _ => None,
        };
        if let Some(value) = value
            && push(state, value)
        {
            return 1;
        }
        ffi::lua_settop(state, 2);
        ffi::lua_pushvalue(state, ffi::lua_upvalueindex(1));
        ffi::lua_insert(state, 1);
        ffi::lua_call(state, 2, 1);
        1
    }
}

unsafe fn incoming(state: *mut ffi::lua_State, property: Property) -> Option<PropertyValue> {
    unsafe {
        Some(match (property.expected_kind(), ffi::lua_type(state, 3)) {
            ("number", ffi::LUA_TNUMBER) => PropertyValue::Number(ffi::lua_tonumber(state, 3)),
            ("bool", ffi::LUA_TBOOLEAN) => PropertyValue::Bool(ffi::lua_toboolean(state, 3) != 0),
            ("Vec3", ffi::LUA_TVECTOR) => {
                let v = ffi::lua_tovector(state, 3);
                PropertyValue::Vec3(Vec3::new(*v, *v.add(1), *v.add(2)))
            }
            ("string", ffi::LUA_TSTRING) => {
                let mut len = 0;
                let s = ffi::lua_tolstring(state, 3, &mut len);
                let bytes = std::slice::from_raw_parts(s as *const u8, len);
                PropertyValue::String(String::from_utf8_lossy(bytes).into_owned())
            }
            _ => return None,
        })
    }
}

fn write(
    host: &Host,
    id: InstanceId,
    key: &[u8],
    value: impl FnOnce(Property) -> Option<PropertyValue>,
) -> bool {
    if crate::parallel::active() {
        return false;
    }
    let Ok(mut tree) = host.tree.try_borrow_mut() else { return false };
    let Ok(class) = tree.class(id) else { return false };
    let Some(property) = Members::find(&host.fast.writes, class, key) else { return false };
    let Some(value) = value(property) else { return false };
    if tree.set(id, property, value).is_err() {
        return false;
    }
    if matches!(property, Property::Position | Property::Orientation) {
        crate::bindings::note_move(host, id);
    }
    true
}

unsafe fn incoming_cframe(state: *mut ffi::lua_State) -> Option<CFrame> {
    unsafe {
        if !std::ptr::eq(ffi::lua_getmetatablepointer(state, 3), ffi::lua_touserdata(state, CFRAME_META)) {
            return None;
        }
        mlua::userdata::userdata_ptr::<LuaCFrame>(state, 3).map(|cf| (*cf).0)
    }
}

fn write_cframe(host: &Host, id: InstanceId, cf: CFrame) -> bool {
    if crate::parallel::active() {
        return false;
    }
    let Ok(mut tree) = host.tree.try_borrow_mut() else { return false };
    let Ok(class) = tree.class(id) else { return false };
    if !class.is_physical() {
        return false;
    }
    if tree.set(id, Property::Position, PropertyValue::Vec3(cf.pos)).is_err() {
        return false;
    }
    let _ = tree.set(id, Property::Orientation, PropertyValue::Vec3(cf.rot.to_orientation()));
    drop(tree);
    crate::bindings::note_move(host, id);
    true
}

unsafe extern "C-unwind" fn new_index(state: *mut ffi::lua_State) -> c_int {
    unsafe {
        let done = match (instance(state), key(state)) {
            (Some((id, host)), Some(b"CFrame")) => {
                incoming_cframe(state).is_some_and(|cf| write_cframe(host, id, cf))
            }
            (Some((id, host)), Some(key)) => write(host, id, key, |p| incoming(state, p)),
            _ => false,
        };
        if done {
            return 0;
        }
        ffi::lua_settop(state, 3);
        ffi::lua_pushvalue(state, ffi::lua_upvalueindex(1));
        ffi::lua_insert(state, 1);
        ffi::lua_call(state, 3, 0);
        0
    }
}
