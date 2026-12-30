//! CFrame maths answered by C functions, without mlua's per-call work: what
//! moves things about each frame makes thousands of CFrames. Anything they
//! can't answer (other kinds of arguments, mistakes) goes on to the usual
//! functions of [`crate::types`], which also say what was wrong.
#![allow(unsafe_code)]

use std::ffi::{CStr, c_int, c_void};

use mlua::{Lua, ffi};
use playlibre_instance::{CFrame, Rotation, UDim, UDim2, Vec2, Vec3};

use crate::names::{cframe, constructors, globals, gui_values};
use crate::types::{
    LuaCFrame, LuaUDim, LuaUDim2, LuaVector2, euler_xyz, nearly, rotation_rows, rotation_xyz, rotation_yxz,
};

/// The function each of these stands in for, then the CFrame metatable, as
/// itself and as a pointer.
const ORIGINAL: c_int = ffi::lua_upvalueindex(1);
const META: c_int = ffi::lua_upvalueindex(2);
const META_POINTER: c_int = ffi::lua_upvalueindex(3);

type State = *mut ffi::lua_State;

unsafe fn cframe_at(state: State, at: c_int) -> Option<CFrame> {
    unsafe {
        if !std::ptr::eq(ffi::lua_getmetatablepointer(state, at), ffi::lua_touserdata(state, META_POINTER)) {
            return None;
        }
        mlua::userdata::userdata_ptr::<LuaCFrame>(state, at).map(|cf| (*cf).0)
    }
}

unsafe fn vector_at(state: State, at: c_int) -> Option<Vec3> {
    unsafe {
        if ffi::lua_type(state, at) != ffi::LUA_TVECTOR {
            return None;
        }
        let v = ffi::lua_tovector(state, at);
        Some(Vec3::new(*v, *v.add(1), *v.add(2)))
    }
}

unsafe fn number_at(state: State, at: c_int) -> Option<f32> {
    unsafe { (ffi::lua_type(state, at) == ffi::LUA_TNUMBER).then(|| ffi::lua_tonumber(state, at) as f32) }
}

/// Three numbers from `at` on, those left out being 0.
unsafe fn angles_at(state: State, at: c_int) -> Option<[f32; 3]> {
    unsafe {
        let mut out = [0.0; 3];
        for (i, n) in out.iter_mut().enumerate() {
            let at = at + i as c_int;
            if !matches!(ffi::lua_type(state, at), ffi::LUA_TNONE | ffi::LUA_TNIL) {
                *n = number_at(state, at)?;
            }
        }
        Some(out)
    }
}

pub(crate) enum Answer {
    CFrame(CFrame),
    Vector(Vec3),
    Number(f32),
    Bool(bool),
    Numbers([f32; 12], usize),
    Axis(Vec3, f32),
}

fn three((x, y, z): (f32, f32, f32)) -> Answer {
    Answer::Numbers([x, y, z, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0], 3)
}

fn axis_angle(rot: Rotation) -> Answer {
    let [x, y, z, w] = rot.to_quat();
    let w = w.clamp(-1.0, 1.0);
    let s = (1.0 - w * w).sqrt();
    let axis = if s > 1e-6 { Vec3::new(x / s, y / s, z / s) } else { Vec3::new(1.0, 0.0, 0.0) };
    Answer::Axis(axis, 2.0 * w.acos())
}

impl From<CFrame> for Answer {
    fn from(cf: CFrame) -> Self {
        Answer::CFrame(cf)
    }
}

impl From<Rotation> for Answer {
    fn from(rot: Rotation) -> Self {
        Answer::CFrame(CFrame::new(Vec3::ZERO, rot))
    }
}

/// Pushes the answer, or without one asks the original function.
#[inline(always)]
unsafe fn give(state: State, answer: Option<Answer>) -> c_int {
    unsafe {
        match answer {
            Some(Answer::CFrame(cf)) => mlua::userdata::push_spared_userdata(state, LuaCFrame(cf), META),
            Some(Answer::Vector(v)) => ffi::lua_pushvector(state, v.x, v.y, v.z),
            Some(Answer::Number(n)) => ffi::lua_pushnumber(state, f64::from(n)),
            Some(Answer::Bool(b)) => ffi::lua_pushboolean(state, b.into()),
            Some(Answer::Numbers(numbers, count)) => {
                ffi::luaL_checkstack(state, count as c_int, std::ptr::null());
                for n in &numbers[..count] {
                    ffi::lua_pushnumber(state, f64::from(*n));
                }
                return count as c_int;
            }
            Some(Answer::Axis(axis, angle)) => {
                ffi::luaL_checkstack(state, 2, std::ptr::null());
                ffi::lua_pushvector(state, axis.x, axis.y, axis.z);
                ffi::lua_pushnumber(state, f64::from(angle));
                return 2;
            }
            None => {
                let args = ffi::lua_gettop(state);
                ffi::luaL_checkstack(state, 2, std::ptr::null());
                ffi::lua_pushvalue(state, ORIGINAL);
                ffi::lua_insert(state, 1);
                ffi::lua_call(state, args, ffi::LUA_MULTRET);
                return ffi::lua_gettop(state);
            }
        }
        1
    }
}

unsafe extern "C-unwind" fn multiply(state: State) -> c_int {
    unsafe {
        let answer = cframe_at(state, 1).and_then(|a| match cframe_at(state, 2) {
            Some(b) => Some(Answer::CFrame(a * b)),
            None => vector_at(state, 2).map(|v| Answer::Vector(a.point_to_world(v))),
        });
        give(state, answer)
    }
}

unsafe extern "C-unwind" fn add(state: State) -> c_int {
    unsafe {
        let answer = (|| {
            let (cf, by) = (cframe_at(state, 1)?, vector_at(state, 2)?);
            Some(CFrame::new(cf.pos + by, cf.rot).into())
        })();
        give(state, answer)
    }
}

unsafe extern "C-unwind" fn subtract(state: State) -> c_int {
    unsafe {
        let answer = (|| {
            let (cf, by) = (cframe_at(state, 1)?, vector_at(state, 2)?);
            Some(CFrame::new(cf.pos - by, cf.rot).into())
        })();
        give(state, answer)
    }
}

/// What `cf.key` is, for the members read most.
#[inline]
pub(crate) fn field(cf: &CFrame, key: &[u8]) -> Option<Answer> {
    Some(match key {
        b"Position" => Answer::Vector(cf.pos),
        b"X" => Answer::Number(cf.pos.x),
        b"Y" => Answer::Number(cf.pos.y),
        b"Z" => Answer::Number(cf.pos.z),
        b"LookVector" => Answer::Vector(-cf.rot.z),
        b"RightVector" | b"XVector" => Answer::Vector(cf.rot.x),
        b"UpVector" | b"YVector" => Answer::Vector(cf.rot.y),
        b"ZVector" => Answer::Vector(cf.rot.z),
        b"Rotation" => cf.rot.into(),
        _ => return None,
    })
}

unsafe extern "C-unwind" fn index(state: State) -> c_int {
    unsafe {
        let answer = (|| {
            if ffi::lua_type(state, 2) != ffi::LUA_TSTRING {
                return None;
            }
            let mut len = 0;
            let key = ffi::lua_tolstring(state, 2, &mut len);
            let key = std::slice::from_raw_parts(key.cast::<u8>(), len);
            field(&cframe_at(state, 1)?, key)
        })();
        give(state, answer)
    }
}

/// `cframe:Method(...)`. Without this, Luau looks the method up with
/// `__index`, which is what this stands in for and asks for the others.
unsafe extern "C-unwind" fn namecall(state: State) -> c_int {
    unsafe {
        let name = ffi::lua_namecallatom(state, std::ptr::null_mut());
        let answer = (|| {
            if name.is_null() {
                return None;
            }
            let cf = cframe_at(state, 1)?;
            let args = ffi::lua_gettop(state) - 1;
            Some(match (CStr::from_ptr(name).to_bytes(), args) {
                (b"Inverse", _) => cf.inverse().into(),
                (b"ToObjectSpace", 1) => (cf.inverse() * cframe_at(state, 2)?).into(),
                (b"ToWorldSpace", 1) => (cf * cframe_at(state, 2)?).into(),
                (b"PointToWorldSpace", 1) => Answer::Vector(cf.point_to_world(vector_at(state, 2)?)),
                (b"PointToObjectSpace", 1) => {
                    Answer::Vector(cf.inverse().point_to_world(vector_at(state, 2)?))
                }
                (b"VectorToWorldSpace", 1) => Answer::Vector(cf.rot.apply(vector_at(state, 2)?)),
                (b"VectorToObjectSpace", 1) => Answer::Vector(cf.rot.transpose().apply(vector_at(state, 2)?)),
                (b"FuzzyEq", 1) => Answer::Bool(nearly(cf, cframe_at(state, 2)?, None)),
                (b"FuzzyEq", 2) => Answer::Bool(nearly(cf, cframe_at(state, 2)?, Some(number_at(state, 3)?))),
                (b"Lerp", 2) => cf.lerp(cframe_at(state, 2)?, number_at(state, 3)?).into(),
                (b"ToOrientation" | b"ToEulerAnglesYXZ", 0) => {
                    let d = cf.rot.to_orientation();
                    three((d.x.to_radians(), d.y.to_radians(), d.z.to_radians()))
                }
                (b"ToEulerAnglesXYZ", 0) => three(euler_xyz(cf.rot)),
                (b"GetComponents" | b"components", 0) => {
                    let (p, r) = (cf.pos, cf.rot);
                    let all = [p.x, p.y, p.z, r.x.x, r.y.x, r.z.x, r.x.y, r.y.y, r.z.y, r.x.z, r.y.z, r.z.z];
                    Answer::Numbers(all, 12)
                }
                (b"ToAxisAngle" | b"toAxisAngle", 0) => axis_angle(cf.rot),
                (b"Orthonormalize", 0) => CFrame::new(cf.pos, Rotation::from_quat(cf.rot.to_quat())).into(),
                (b"AngleBetween", 1) => {
                    let [_, _, _, w] = (cf.rot.transpose() * cframe_at(state, 2)?.rot).to_quat();
                    Answer::Number(2.0 * w.abs().clamp(0.0, 1.0).acos())
                }
                _ => return None,
            })
        })();
        if answer.is_none() && !name.is_null() {
            ffi::luaL_checkstack(state, 3, std::ptr::null());
            ffi::lua_pushvalue(state, ORIGINAL);
            ffi::lua_pushvalue(state, 1);
            ffi::lua_pushstring(state, name);
            ffi::lua_call(state, 2, 1);
            if ffi::lua_type(state, -1) == ffi::LUA_TNIL {
                ffi::luaL_error(state, c"attempt to call missing method '%s' of CFrame".as_ptr(), name);
            }
            ffi::lua_insert(state, 1);
            ffi::lua_call(state, ffi::lua_gettop(state) - 1, ffi::LUA_MULTRET);
            return ffi::lua_gettop(state);
        }
        give(state, answer)
    }
}

unsafe extern "C-unwind" fn new(state: State) -> c_int {
    unsafe {
        let answer = match ffi::lua_gettop(state) {
            0 => Some(CFrame::IDENTITY),
            1 => vector_at(state, 1).map(|at| CFrame::new(at, Rotation::IDENTITY)),
            2 => vector_at(state, 1)
                .and_then(|at| vector_at(state, 2).map(|target| CFrame::look_at(at, target))),
            3 => (|| {
                let at = Vec3::new(number_at(state, 1)?, number_at(state, 2)?, number_at(state, 3)?);
                Some(CFrame::new(at, Rotation::IDENTITY))
            })(),
            _ => None,
        };
        give(state, answer.map(Answer::from))
    }
}

unsafe extern "C-unwind" fn angles_xyz(state: State) -> c_int {
    unsafe {
        let answer = angles_at(state, 1).map(|[x, y, z]| rotation_xyz(x, y, z).into());
        give(state, answer)
    }
}

unsafe extern "C-unwind" fn angles_yxz(state: State) -> c_int {
    unsafe {
        let answer = angles_at(state, 1).map(|[x, y, z]| rotation_yxz(x, y, z).into());
        give(state, answer)
    }
}

unsafe extern "C-unwind" fn from_axis_angle(state: State) -> c_int {
    unsafe {
        let answer = (|| {
            let rot = Rotation::about_axis(vector_at(state, 1)?, number_at(state, 2)?);
            Some(rot.into())
        })();
        give(state, answer)
    }
}

unsafe extern "C-unwind" fn from_orientation(state: State) -> c_int {
    unsafe {
        let answer = angles_at(state, 1).map(|[x, y, z]| {
            let degrees = Vec3::new(x, y, z) * std::f32::consts::FRAC_1_PI * 180.0;
            Rotation::from_orientation(degrees).into()
        });
        give(state, answer)
    }
}

unsafe extern "C-unwind" fn look_at(state: State) -> c_int {
    unsafe {
        let answer = (|| Some(CFrame::look_at(vector_at(state, 1)?, vector_at(state, 2)?).into()))();
        give(state, answer)
    }
}

unsafe extern "C-unwind" fn look_along(state: State) -> c_int {
    unsafe {
        let answer = (|| {
            let (at, way) = (vector_at(state, 1)?, vector_at(state, 2)?);
            Some(CFrame::look_at(at, at + way).into())
        })();
        give(state, answer)
    }
}

unsafe extern "C-unwind" fn from_matrix(state: State) -> c_int {
    unsafe {
        let answer = (|| {
            let (at, x, y) = (vector_at(state, 1)?, vector_at(state, 2)?, vector_at(state, 3)?);
            let z = match ffi::lua_type(state, 4) {
                ffi::LUA_TNONE | ffi::LUA_TNIL => x.cross(y),
                _ => vector_at(state, 4)?,
            };
            let rot = rotation_rows([x.x, y.x, z.x, x.y, y.y, z.y, x.z, y.z, z.z]);
            Some(CFrame::new(at, rot).into())
        })();
        give(state, answer)
    }
}

type Function = (&'static CStr, ffi::lua_CFunction);

const OPERATORS: [Function; 4] =
    [(c"__mul", multiply), (c"__add", add), (c"__sub", subtract), (c"__index", index)];

const MAKERS: [(&str, Function); 9] = [
    (constructors::NEW, (c"new", new)),
    (cframe::ANGLES, (c"Angles", angles_xyz)),
    (cframe::FROM_EULER_ANGLES_XYZ, (c"fromEulerAnglesXYZ", angles_xyz)),
    (cframe::FROM_EULER_ANGLES_YXZ, (c"fromEulerAnglesYXZ", angles_yxz)),
    (cframe::LOOK_AT, (c"lookAt", look_at)),
    ("lookAlong", (c"lookAlong", look_along)),
    (cframe::FROM_MATRIX, (c"fromMatrix", from_matrix)),
    (cframe::FROM_AXIS_ANGLE, (c"fromAxisAngle", from_axis_angle)),
    (cframe::FROM_ORIENTATION, (c"fromOrientation", from_orientation)),
];

/// Pushes `function` standing in for the one on top of the stack, which it
/// replaces. The metatable is at `meta`.
unsafe fn stand_in(state: State, meta: c_int, (name, function): Function) {
    unsafe {
        ffi::lua_pushvalue(state, meta);
        ffi::lua_pushlightuserdata(state, ffi::lua_topointer(state, meta) as *mut c_void);
        ffi::lua_pushcclosurek(state, function, name.as_ptr(), 3, None);
    }
}

/// Pushes a value made of a few numbers, those left out being 0.
unsafe fn made_of<T: mlua::userdata::Spared>(state: State, make: impl FnOnce([f32; 4]) -> T) -> c_int {
    unsafe {
        let numbers = (|| {
            let mut out = [0.0; 4];
            for (at, n) in (1..=ffi::lua_gettop(state)).zip(&mut out) {
                if ffi::lua_type(state, at) != ffi::LUA_TNIL {
                    *n = number_at(state, at)?;
                }
            }
            Some(out)
        })();
        match numbers {
            Some(numbers) => {
                mlua::userdata::push_spared_userdata(state, make(numbers), META);
                1
            }
            None => give(state, None),
        }
    }
}

unsafe extern "C-unwind" fn vector2(state: State) -> c_int {
    unsafe { made_of(state, |[x, y, ..]| LuaVector2(Vec2::new(x, y))) }
}

unsafe extern "C-unwind" fn udim(state: State) -> c_int {
    unsafe { made_of(state, |[scale, offset, ..]| LuaUDim(UDim::new(scale, offset))) }
}

unsafe extern "C-unwind" fn udim2(state: State) -> c_int {
    unsafe { made_of(state, |[xs, xo, ys, yo]| LuaUDim2(UDim2::new(xs, xo, ys, yo))) }
}

unsafe extern "C-unwind" fn udim2_scale(state: State) -> c_int {
    unsafe { made_of(state, |[x, y, ..]| LuaUDim2(UDim2::new(x, 0.0, y, 0.0))) }
}

unsafe extern "C-unwind" fn udim2_offset(state: State) -> c_int {
    unsafe { made_of(state, |[x, y, ..]| LuaUDim2(UDim2::new(0.0, x, 0.0, y))) }
}

unsafe fn vector2_at(state: State, at: c_int) -> Option<Vec2> {
    unsafe {
        if !std::ptr::eq(ffi::lua_getmetatablepointer(state, at), ffi::lua_touserdata(state, META_POINTER)) {
            return None;
        }
        mlua::userdata::userdata_ptr::<LuaVector2>(state, at).map(|v| (*v).0)
    }
}

/// Sums on two Vector2s, or on one and a number that stands for both parts.
unsafe fn sum(state: State, of: impl Fn(f32, f32) -> f32) -> c_int {
    unsafe {
        let operand = |at| vector2_at(state, at).or_else(|| number_at(state, at).map(|n| Vec2::new(n, n)));
        match (operand(1), operand(2)) {
            (Some(a), Some(b)) => {
                let made = LuaVector2(Vec2::new(of(a.x, b.x), of(a.y, b.y)));
                mlua::userdata::push_spared_userdata(state, made, META);
                1
            }
            _ => give(state, None),
        }
    }
}

unsafe extern "C-unwind" fn add_vector2(state: State) -> c_int {
    unsafe { sum(state, |a, b| a + b) }
}

unsafe extern "C-unwind" fn subtract_vector2(state: State) -> c_int {
    unsafe { sum(state, |a, b| a - b) }
}

unsafe extern "C-unwind" fn multiply_vector2(state: State) -> c_int {
    unsafe { sum(state, |a, b| a * b) }
}

unsafe extern "C-unwind" fn divide_vector2(state: State) -> c_int {
    unsafe { sum(state, |a, b| a / b) }
}

const VECTOR2_OPERATORS: [Function; 4] = [
    (c"__add", add_vector2),
    (c"__sub", subtract_vector2),
    (c"__mul", multiply_vector2),
    (c"__div", divide_vector2),
];

/// The same for what makes a Vector2, UDim and UDim2, once their libraries
/// are there.
pub(crate) fn install_makers(lua: &Lua) -> mlua::Result<()> {
    let g = lua.globals();
    let quicker = |lib: &str, probe: mlua::AnyUserData, makers: &[(&str, Function)]| -> mlua::Result<()> {
        let lib: mlua::Table = g.get(lib)?;
        for (key, function) in makers {
            let original: mlua::Function = lib.get(*key)?;
            lib.set(*key, quick_maker(lua, &probe, original, *function)?)?;
        }
        Ok(())
    };
    let probe = lua.create_userdata(LuaVector2(Vec2::ZERO))?;
    quicker(globals::VECTOR2, probe.clone(), &[(constructors::NEW, (c"new", vector2))])?;
    put_on(lua, probe, &VECTOR2_OPERATORS)?;
    let probe = lua.create_userdata(LuaUDim(UDim::default()))?;
    quicker(globals::UDIM, probe, &[(constructors::NEW, (c"new", udim))])?;
    let probe = lua.create_userdata(LuaUDim2(UDim2::default()))?;
    let makers = [
        (constructors::NEW, (c"new", udim2 as ffi::lua_CFunction)),
        (gui_values::FROM_SCALE, (c"fromScale", udim2_scale)),
        (gui_values::FROM_OFFSET, (c"fromOffset", udim2_offset)),
    ];
    quicker(globals::UDIM2, probe, &makers)
}

/// `function` standing in for `original`, which makes what `probe` is.
fn quick_maker(
    lua: &Lua,
    probe: &mlua::AnyUserData,
    original: mlua::Function,
    function: Function,
) -> mlua::Result<mlua::Function> {
    unsafe {
        lua.exec_raw((probe.clone(), original), |state| {
            ffi::lua_getmetatable(state, 1);
            ffi::lua_insert(state, 1);
            stand_in(state, 1, function);
            ffi::lua_replace(state, 1);
            ffi::lua_settop(state, 1);
        })
    }
}

pub(crate) fn install(lua: &Lua) -> mlua::Result<()> {
    let lib: mlua::Table = lua.globals().get(globals::CFRAME)?;
    let probe = lua.create_userdata(LuaCFrame(CFrame::IDENTITY))?;
    for (key, function) in MAKERS {
        let original: mlua::Function = lib.get(key)?;
        lib.set(key, quick_maker(lua, &probe, original, function)?)?;
    }
    unsafe {
        lua.exec_raw::<()>(probe.clone(), |state| {
            ffi::lua_getmetatable(state, 1);
            let readonly = ffi::lua_getreadonly(state, 2);
            ffi::lua_setreadonly(state, 2, 0);
            // (Set the usual way, so Luau notices there is one now.)
            ffi::lua_rawgetfield(state, 2, c"__index".as_ptr());
            stand_in(state, 2, (c"__namecall", namecall));
            ffi::lua_setfield(state, 2, c"__namecall".as_ptr());
            ffi::lua_setreadonly(state, 2, readonly);
            ffi::lua_settop(state, 0);
        })?;
    }
    put_on(lua, probe, &OPERATORS)
}

/// Puts `functions` in place of those in the metatable of `probe`'s type.
fn put_on(lua: &Lua, probe: mlua::AnyUserData, functions: &[Function]) -> mlua::Result<()> {
    unsafe {
        lua.exec_raw::<()>(probe, |state| {
            ffi::lua_getmetatable(state, 1);
            let readonly = ffi::lua_getreadonly(state, 2);
            ffi::lua_setreadonly(state, 2, 0);
            for &function in functions {
                if ffi::lua_rawgetfield(state, 2, function.0.as_ptr()) == ffi::LUA_TFUNCTION {
                    stand_in(state, 2, function);
                    ffi::lua_rawsetfield(state, 2, function.0.as_ptr());
                } else {
                    ffi::lua_pop(state, 1);
                }
            }
            ffi::lua_setreadonly(state, 2, readonly);
            ffi::lua_settop(state, 0);
        })
    }
}
