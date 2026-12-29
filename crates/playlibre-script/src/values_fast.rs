//! `Color3`, `UDim2`, `UDim` and `Vector2` made by C functions, without
//! mlua's per-call work. Anything else goes on to the usual functions.
#![allow(unsafe_code)]

use std::ffi::{CStr, c_int};

use mlua::{Lua, ffi};
use playlibre_instance::{Color3, UDim, UDim2, Vec2};

use crate::bindings::LuaColor3;
use crate::names::{constructors, globals, gui_values};
use crate::types::{LuaUDim, LuaUDim2, LuaVector2};

const ORIGINAL: c_int = ffi::lua_upvalueindex(1);
const META: c_int = ffi::lua_upvalueindex(2);

type State = *mut ffi::lua_State;

/// Up to `N` numbers, those left out being 0.
unsafe fn numbers<const N: usize>(state: State) -> Option<[f32; N]> {
    unsafe {
        if ffi::lua_gettop(state) > N as c_int {
            return None;
        }
        let mut out = [0.0; N];
        for (i, n) in out.iter_mut().enumerate() {
            match ffi::lua_type(state, i as c_int + 1) {
                ffi::LUA_TNUMBER => *n = ffi::lua_tonumber(state, i as c_int + 1) as f32,
                ffi::LUA_TNONE | ffi::LUA_TNIL => {}
                _ => return None,
            }
        }
        Some(out)
    }
}

unsafe fn give<T: mlua::userdata::Spared>(state: State, value: Option<T>) -> c_int {
    unsafe {
        match value {
            Some(value) => {
                mlua::userdata::push_spared_userdata(state, value, META);
                1
            }
            None => {
                let args = ffi::lua_gettop(state);
                ffi::luaL_checkstack(state, 2, std::ptr::null());
                ffi::lua_pushvalue(state, ORIGINAL);
                ffi::lua_insert(state, 1);
                ffi::lua_call(state, args, ffi::LUA_MULTRET);
                ffi::lua_gettop(state)
            }
        }
    }
}

unsafe extern "C-unwind" fn color3_new(state: State) -> c_int {
    unsafe { give(state, numbers(state).map(|[r, g, b]| LuaColor3(Color3::new(r, g, b)))) }
}

unsafe extern "C-unwind" fn color3_from_rgb(state: State) -> c_int {
    unsafe {
        let made = numbers(state).map(|[r, g, b]| LuaColor3(Color3::new(r / 255.0, g / 255.0, b / 255.0)));
        give(state, made)
    }
}

unsafe extern "C-unwind" fn vector2_new(state: State) -> c_int {
    unsafe { give(state, numbers(state).map(|[x, y]| LuaVector2(Vec2::new(x, y)))) }
}

unsafe extern "C-unwind" fn udim2_new(state: State) -> c_int {
    unsafe { give(state, numbers(state).map(|[xs, xo, ys, yo]| LuaUDim2(UDim2::new(xs, xo, ys, yo)))) }
}

unsafe extern "C-unwind" fn udim2_from_scale(state: State) -> c_int {
    unsafe { give(state, numbers(state).map(|[x, y]| LuaUDim2(UDim2::new(x, 0.0, y, 0.0)))) }
}

unsafe extern "C-unwind" fn udim2_from_offset(state: State) -> c_int {
    unsafe { give(state, numbers(state).map(|[x, y]| LuaUDim2(UDim2::new(0.0, x, 0.0, y)))) }
}

unsafe extern "C-unwind" fn udim_new(state: State) -> c_int {
    unsafe { give(state, numbers(state).map(|[s, o]| LuaUDim(UDim::new(s, o)))) }
}

type Maker = (&'static str, &'static CStr, ffi::lua_CFunction);

fn swap(lua: &Lua, lib: &str, probe: mlua::AnyUserData, makers: &[Maker]) -> mlua::Result<()> {
    let lib: mlua::Table = lua.globals().get(lib)?;
    for &(key, name, function) in makers {
        let original: mlua::Function = lib.get(key)?;
        let quick: mlua::Function = unsafe {
            lua.exec_raw((original, probe.clone()), |state| {
                ffi::lua_getmetatable(state, 2);
                ffi::lua_remove(state, 2);
                ffi::lua_pushcclosurek(state, function, name.as_ptr(), 2, None);
            })?
        };
        lib.set(key, quick)?;
    }
    Ok(())
}

pub(crate) fn install(lua: &Lua) -> mlua::Result<()> {
    let color3 = lua.create_userdata(LuaColor3(Color3::new(0.0, 0.0, 0.0)))?;
    swap(
        lua,
        globals::COLOR3,
        color3,
        &[(constructors::NEW, c"new", color3_new), (constructors::FROM_RGB, c"fromRGB", color3_from_rgb)],
    )?;
    let vector2 = lua.create_userdata(LuaVector2(Vec2::ZERO))?;
    swap(lua, globals::VECTOR2, vector2, &[(constructors::NEW, c"new", vector2_new)])?;
    let udim2 = lua.create_userdata(LuaUDim2(UDim2::default()))?;
    swap(
        lua,
        globals::UDIM2,
        udim2,
        &[
            (constructors::NEW, c"new", udim2_new),
            (gui_values::FROM_SCALE, c"fromScale", udim2_from_scale),
            (gui_values::FROM_OFFSET, c"fromOffset", udim2_from_offset),
        ],
    )?;
    let udim = lua.create_userdata(LuaUDim(UDim::default()))?;
    swap(lua, globals::UDIM, udim, &[(constructors::NEW, c"new", udim_new)])
}
