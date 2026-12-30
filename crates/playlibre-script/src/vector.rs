//! Vector3's members, on Luau's vector type.
#![allow(unsafe_code)]

use std::ffi::c_int;

use mlua::{Lua, Table, ffi};

const METHODS: c_int = ffi::lua_upvalueindex(1);

const LUAU_METHODS: &str = r##"
local vector, type, select, math = vector, type, select, math
local abs = math.abs
local methods = {}
function methods.Dot(a, b) if type(b) ~= "vector" then error("Dot expects a Vector3", 2) end; return vector.dot(a, b) end
function methods.Cross(a, b) if type(b) ~= "vector" then error("Cross expects a Vector3", 2) end; return vector.cross(a, b) end
function methods.Lerp(a, b, t) if type(b) ~= "vector" then error("Lerp expects a Vector3", 2) end; return a + (b - a) * t end
function methods.Min(a, ...)
	for i = 1, select("#", ...) do local b = select(i, ...); if type(b) ~= "vector" then error("Min expects a Vector3", 2) end; a = vector.min(a, b) end
	return a
end
function methods.Max(a, ...)
	for i = 1, select("#", ...) do local b = select(i, ...); if type(b) ~= "vector" then error("Max expects a Vector3", 2) end; a = vector.max(a, b) end
	return a
end
function methods.Abs(a) return vector.abs(a) end
function methods.Floor(a) return vector.floor(a) end
function methods.Ceil(a) return vector.ceil(a) end
function methods.Sign(a) return vector.sign(a) end
function methods.FuzzyEq(a, b, eps)
	if type(b) ~= "vector" then error("FuzzyEq expects a Vector3", 2) end
	eps = eps or 1e-5
	local d = a - b
	return abs(d.x) <= eps and abs(d.y) <= eps and abs(d.z) <= eps
end
function methods.Angle(a, b, axis)
	if type(b) ~= "vector" then error("Angle expects a Vector3", 2) end
	local m = vector.magnitude(a) * vector.magnitude(b)
	if m == 0 then return 0 end
	local angle = math.acos(math.clamp(vector.dot(a, b) / m, -1, 1))
	if type(axis) == "vector" and vector.dot(vector.cross(a, b), axis) < 0 then
		return -angle
	end
	return angle
end
return methods
"##;

pub(crate) fn install(lua: &Lua) -> mlua::Result<()> {
    let methods: Table = lua.load(LUAU_METHODS).set_name("=Vector3").eval()?;
    let mt = lua.create_table()?;
    mt.set("__type", "Vector3")?;
    mt.set("__tostring", lua.create_function(|_, v: mlua::Vector| Ok(crate::bindings::vector_text(v)))?)?;
    unsafe {
        lua.exec_raw::<()>((&mt, methods), |state| {
            for (name, f) in
                [(c"__index", index as ffi::lua_CFunction), (c"__namecall", namecall as ffi::lua_CFunction)]
            {
                ffi::lua_pushvalue(state, 2);
                ffi::lua_pushcclosured(state, f, name.as_ptr(), 1);
                ffi::lua_rawsetfield(state, 1, name.as_ptr());
            }
        })?;
    }
    lua.set_type_metatable::<mlua::Vector>(Some(mt));
    Ok(())
}

unsafe fn vector_at(state: *mut ffi::lua_State, at: c_int) -> Option<[f32; 3]> {
    unsafe {
        let v = ffi::lua_tovector(state, at);
        (!v.is_null()).then(|| [*v, *v.add(1), *v.add(2)])
    }
}

fn sign(v: f32) -> f32 {
    if v > 0.0 {
        1.0
    } else if v < 0.0 {
        -1.0
    } else {
        0.0
    }
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

unsafe fn bytes<'a>(s: *const std::ffi::c_char) -> &'a [u8] {
    if s.is_null() { b"" } else { unsafe { std::ffi::CStr::from_ptr(s) }.to_bytes() }
}

unsafe fn no_member(state: *mut ffi::lua_State, name: *const std::ffi::c_char) -> ! {
    unsafe { ffi::luaL_error(state, c"%s is not a valid member of Vector3".as_ptr(), name) }
}

unsafe extern "C-unwind" fn index(state: *mut ffi::lua_State) -> c_int {
    unsafe {
        if ffi::lua_type(state, 2) == ffi::LUA_TSTRING
            && let Some(v) = vector_at(state, 1)
        {
            let number = match bytes(ffi::lua_tostring(state, 2)) {
                b"Magnitude" | b"magnitude" => Some(dot(v, v).sqrt()),
                b"Unit" | b"unit" => {
                    if v == [0.0; 3] {
                        ffi::lua_settop(state, 1);
                    } else {
                        let by = 1.0 / dot(v, v).sqrt();
                        ffi::lua_pushvector(state, v[0] * by, v[1] * by, v[2] * by);
                    }
                    return 1;
                }
                b"X" | b"x" => Some(v[0]),
                b"Y" | b"y" => Some(v[1]),
                b"Z" | b"z" => Some(v[2]),
                _ => None,
            };
            if let Some(n) = number {
                ffi::lua_pushnumber(state, f64::from(n));
                return 1;
            }
            ffi::lua_pushvalue(state, 2);
            if ffi::lua_rawget(state, METHODS) != ffi::LUA_TNIL {
                return 1;
            }
        }
        no_member(state, ffi::luaL_tolstring(state, 2, std::ptr::null_mut()))
    }
}

unsafe extern "C-unwind" fn namecall(state: *mut ffi::lua_State) -> c_int {
    unsafe {
        let name = ffi::lua_namecallatom(state, std::ptr::null_mut());
        let method = bytes(name);
        let count = ffi::lua_gettop(state);
        if let Some(a) = vector_at(state, 1) {
            if let Some(b) = vector_at(state, 2) {
                match method {
                    b"Dot" => {
                        ffi::lua_pushnumber(state, f64::from(dot(a, b)));
                        return 1;
                    }
                    b"Cross" => {
                        ffi::lua_pushvector(
                            state,
                            a[1] * b[2] - a[2] * b[1],
                            a[2] * b[0] - a[0] * b[2],
                            a[0] * b[1] - a[1] * b[0],
                        );
                        return 1;
                    }
                    b"Lerp" if ffi::lua_type(state, 3) == ffi::LUA_TNUMBER => {
                        let t = ffi::lua_tonumber(state, 3) as f32;
                        let at = |i: usize| a[i] + (b[i] - a[i]) * t;
                        ffi::lua_pushvector(state, at(0), at(1), at(2));
                        return 1;
                    }
                    _ => {}
                }
            }
            let each = |f: fn(f32) -> f32| [f(a[0]), f(a[1]), f(a[2])];
            let one = match (method, count) {
                (b"Abs", 1) => Some(each(f32::abs)),
                (b"Floor", 1) => Some(each(f32::floor)),
                (b"Ceil", 1) => Some(each(f32::ceil)),
                (b"Sign", 1) => Some(each(sign)),
                (b"Min" | b"Max", _) => (2..=count).try_fold(a, |mut r, at| {
                    let b = vector_at(state, at)?;
                    for i in 0..3 {
                        if (method == b"Min" && b[i] < r[i]) || (method == b"Max" && b[i] > r[i]) {
                            r[i] = b[i];
                        }
                    }
                    Some(r)
                }),
                _ => None,
            };
            if let Some([x, y, z]) = one {
                ffi::lua_pushvector(state, x, y, z);
                return 1;
            }
            if method == b"FuzzyEq"
                && let Some(b) = vector_at(state, 2)
                && matches!(ffi::lua_type(state, 3), ffi::LUA_TNONE | ffi::LUA_TNIL | ffi::LUA_TNUMBER)
            {
                let eps = if ffi::lua_type(state, 3) == ffi::LUA_TNUMBER {
                    ffi::lua_tonumber(state, 3)
                } else {
                    1e-5
                };
                let near = (0..3).all(|i| f64::from((a[i] - b[i]).abs()) <= eps);
                ffi::lua_pushboolean(state, near.into());
                return 1;
            }
            let last = match method {
                b"Dot" | b"Cross" | b"Lerp" | b"FuzzyEq" | b"Angle" => 2,
                b"Min" | b"Max" => count,
                _ => 1,
            };
            for at in 2..=last {
                if ffi::lua_type(state, at) != ffi::LUA_TVECTOR {
                    ffi::luaL_error(state, c"%s expects a Vector3".as_ptr(), name);
                }
            }
            if !method.is_empty() {
                ffi::lua_pushstring_(state, name);
                if ffi::lua_rawget(state, METHODS) != ffi::LUA_TNIL {
                    ffi::lua_insert(state, 1);
                    ffi::lua_call(state, count, ffi::LUA_MULTRET);
                    return ffi::lua_gettop(state);
                }
            }
        }
        no_member(state, if name.is_null() { c"nil".as_ptr() } else { name })
    }
}
