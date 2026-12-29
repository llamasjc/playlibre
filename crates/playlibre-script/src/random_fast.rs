//! `Random`'s numbers, given by C functions without mlua's per-call work.
#![allow(unsafe_code)]

use std::ffi::{CStr, c_int, c_void};

use mlua::{Lua, ffi};

use crate::world::LuaRandom;

const META_POINTER: c_int = ffi::lua_upvalueindex(1);
const META: c_int = ffi::lua_upvalueindex(1);
const SLOW_NEW: c_int = ffi::lua_upvalueindex(2);

type State = *mut ffi::lua_State;

unsafe fn number_at(state: State, at: c_int) -> Option<f64> {
    unsafe { (ffi::lua_type(state, at) == ffi::LUA_TNUMBER).then(|| ffi::lua_tonumber(state, at)) }
}

unsafe fn whole_at(state: State, at: c_int) -> Option<i64> {
    unsafe { number_at(state, at) }.filter(|n| n.fract() == 0.0 && n.abs() < 1e15).map(|n| n as i64)
}

unsafe extern "C-unwind" fn namecall(state: State) -> c_int {
    unsafe {
        let name = ffi::lua_namecallatom(state, std::ptr::null_mut());
        if name.is_null() {
            ffi::luaL_error(state, c"attempt to call a Random value".as_ptr());
        }
        let answer = (|| {
            if !std::ptr::eq(ffi::lua_getmetatablepointer(state, 1), ffi::lua_touserdata(state, META_POINTER))
            {
                return None;
            }
            let random = &*mlua::userdata::userdata_ptr::<LuaRandom>(state, 1)?;
            match (CStr::from_ptr(name).to_bytes(), ffi::lua_gettop(state) - 1) {
                (b"NextNumber", 0) => Some(random.number(0.0, 1.0)),
                (b"NextNumber", 2) => Some(random.number(number_at(state, 2)?, number_at(state, 3)?)),
                (b"NextInteger", 2) => {
                    let (min, max) = (whole_at(state, 2)?, whole_at(state, 3)?);
                    (min <= max).then(|| random.integer(min, max) as f64)
                }
                _ => None,
            }
        })();
        if let Some(n) = answer {
            ffi::lua_pushnumber(state, n);
            return 1;
        }
        ffi::luaL_checkstack(state, 2, std::ptr::null());
        ffi::lua_getfield(state, 1, name);
        if ffi::lua_type(state, -1) == ffi::LUA_TNIL {
            ffi::luaL_error(state, c"attempt to call missing method '%s' of Random".as_ptr(), name);
        }
        ffi::lua_insert(state, 1);
        ffi::lua_call(state, ffi::lua_gettop(state) - 1, ffi::LUA_MULTRET);
        ffi::lua_gettop(state)
    }
}

unsafe extern "C-unwind" fn new(state: State) -> c_int {
    unsafe {
        if ffi::lua_gettop(state) == 1 && ffi::lua_type(state, 1) == ffi::LUA_TNUMBER {
            let seed = ffi::lua_tonumber(state, 1).to_bits();
            mlua::userdata::push_owned_userdata(state, LuaRandom::new(seed), META);
            return 1;
        }
        ffi::luaL_checkstack(state, 1, std::ptr::null());
        ffi::lua_pushvalue(state, SLOW_NEW);
        ffi::lua_insert(state, 1);
        ffi::lua_call(state, ffi::lua_gettop(state) - 1, ffi::LUA_MULTRET);
        ffi::lua_gettop(state)
    }
}

pub(crate) fn install(lua: &Lua) -> mlua::Result<()> {
    let probe = lua.create_userdata(LuaRandom::new(0))?;
    unsafe {
        lua.exec_raw::<()>(probe, |state| {
            ffi::lua_getmetatable(state, 1);
            let readonly = ffi::lua_getreadonly(state, 2);
            ffi::lua_setreadonly(state, 2, 0);
            ffi::lua_pushlightuserdata(state, ffi::lua_topointer(state, 2) as *mut c_void);
            ffi::lua_pushcclosurek(state, namecall, c"__namecall".as_ptr(), 1, None);
            ffi::lua_setfield(state, 2, c"__namecall".as_ptr());
            ffi::lua_setreadonly(state, 2, readonly);
            ffi::lua_getglobal(state, c"Random".as_ptr());
            ffi::lua_pushvalue(state, 2);
            ffi::lua_getfield(state, 3, c"new".as_ptr());
            ffi::lua_pushcclosurek(state, new, c"new".as_ptr(), 2, None);
            ffi::lua_setfield(state, 3, c"new".as_ptr());
            ffi::lua_settop(state, 0);
        })
    }
}
