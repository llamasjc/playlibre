//! `thing.name` and `thing.name = value`, answered from inside the VM. Luau
//! asks [`get`] and [`set`] before it calls `__index` or `__newindex` (see
//! `lua_setquickaccess` in vendor/luau0-src), which spares setting up a call
//! for each of the thousands of reads and writes scripts make a frame. What
//! these leave alone goes the usual way, through [`crate::fast`].
#![allow(unsafe_code)]

use std::ffi::{c_char, c_int, c_void};

use mlua::ffi;
use playlibre_instance::{InstanceId, UDim, Vec3};

use crate::bindings::{Host, LuaColor3, LuaEnumItem, LuaInstance};
use crate::cframe_fast::Answer;
use crate::fast::{self, Read};
use crate::types::{LuaCFrame, LuaUDim, LuaUDim2, LuaVector2};

/// The kinds of userdata Luau asks about, by number. (Up to [`UDIM`] they are
/// also where `fast` keeps their metatables.)
pub(crate) const INSTANCE: c_int = 0;
pub(crate) const CFRAME: c_int = 1;
pub(crate) const COLOR3: c_int = 2;
pub(crate) const VECTOR2: c_int = 3;
pub(crate) const UDIM2: c_int = 4;
pub(crate) const UDIM: c_int = 5;
pub(crate) const ENUM_ITEM: c_int = 6;
pub(crate) const KINDS: usize = 7;
/// A Vector3, which is no userdata: what Luau hands over is its numbers.
const VECTOR3: c_int = 7;
/// None of them.
pub(crate) const NO_KIND: c_int = -1;

/// `lua_QuickAnswer`.
const NONE: c_int = 0;
const NIL: c_int = 1;
const BOOLEAN: c_int = 2;
const NUMBER: c_int = 3;
const VECTOR: c_int = 4;
const STRING: c_int = 5;
const ITEM: c_int = 6;
const FOUND: c_int = 7;
const NEW: c_int = 8;

/// Room for what a new userdata contains.
const ROOM: usize = 32;

#[derive(Clone, Copy)]
#[repr(C)]
pub(crate) struct Text {
    pub(crate) data: *const c_char,
    pub(crate) len: usize,
}

#[derive(Clone, Copy)]
#[repr(C)]
pub(crate) union Payload {
    pub(crate) boolean: c_int,
    pub(crate) number: f64,
    pub(crate) vector: [f32; 3],
    pub(crate) text: Text,
    pub(crate) userdata: *const c_void,
    room: [u8; ROOM],
}

/// `lua_QuickValue`.
#[repr(C)]
pub(crate) struct Value {
    pub(crate) payload: Payload,
    drop: Option<ffi::lua_Destructor>,
    size: usize,
    pub(crate) kind: c_int,
}

impl Value {
    pub(crate) fn new(payload: Payload, kind: c_int) -> Self {
        Self { payload, drop: None, size: 0, kind }
    }
}

type Get = unsafe extern "C-unwind" fn(
    *mut c_void,
    c_int,
    *const c_void,
    c_int,
    *const c_char,
    usize,
    *mut Value,
) -> c_int;
type Set = unsafe extern "C-unwind" fn(
    *mut c_void,
    c_int,
    *const c_void,
    c_int,
    *const c_char,
    usize,
    c_int,
    *const Value,
) -> c_int;

type Equal = unsafe extern "C-unwind" fn(c_int, *const c_void, *const c_void) -> c_int;

unsafe extern "C-unwind" {
    fn lua_setquickaccess(state: *mut ffi::lua_State, host: *mut c_void, get: Get, set: Set, equal: Equal);
}

/// Has Luau ask `host`. On the stack are the metatables of the [`KINDS`] in
/// order and the table of enumeration items; all of them live as long as the
/// VM.
///
/// # Safety
/// `host` must outlive every script of the VM, and the stack be as said.
pub(crate) unsafe fn install(state: *mut ffi::lua_State, host: *const Host) {
    unsafe { lua_setquickaccess(state, host.cast_mut().cast(), get, set, equal) }
}

unsafe fn bytes<'a>(data: *const c_char, len: usize) -> &'a [u8] {
    unsafe { std::slice::from_raw_parts(data.cast::<u8>(), len) }
}

unsafe fn made<T: mlua::userdata::Spared>(out: &mut Value, kind: c_int, value: T) -> c_int {
    unsafe {
        let place = (&raw mut out.payload).cast::<c_void>();
        let (size, drop) = mlua::userdata::write_spared_userdata(place, ROOM, value);
        (out.size, out.drop, out.kind) = (size, Some(drop), kind);
        NEW
    }
}

fn number(out: &mut Value, n: f64) -> c_int {
    out.payload.number = n;
    NUMBER
}

fn vector(out: &mut Value, v: Vec3) -> c_int {
    out.payload.vector = [v.x, v.y, v.z];
    VECTOR
}

fn text(out: &mut Value, data: *const u8, len: usize) -> c_int {
    out.payload.text = Text { data: data.cast(), len };
    STRING
}

unsafe fn answer(host: &Host, out: &mut Value, value: Read) -> c_int {
    unsafe {
        match value {
            Read::Nil => NIL,
            Read::Bool(b) => {
                out.payload.boolean = b as c_int;
                BOOLEAN
            }
            Read::Number(n) => number(out, n),
            Read::Vector(v) => vector(out, v),
            Read::Kept(data, len) => text(out, data, len),
            Read::Static(s) => text(out, s.as_ptr(), s.len()),
            // (Gone when this returns.)
            Read::Text(_) => NONE,
            Read::Instance(id) => match host.objects.get(id) {
                Some(object) => {
                    out.payload.userdata = object;
                    FOUND
                }
                None => NONE,
            },
            Read::Enum(item) => {
                out.payload.number = crate::bindings::enum_key(item) as f64;
                ITEM
            }
            Read::CFrame(cf) => made(out, CFRAME, LuaCFrame(cf)),
            Read::Color3(c) => made(out, COLOR3, LuaColor3(c)),
            Read::Vector2(v) => made(out, VECTOR2, LuaVector2(v)),
            Read::UDim2(u) => made(out, UDIM2, LuaUDim2(u)),
            Read::UDim(u) => made(out, UDIM, LuaUDim(u)),
        }
    }
}

/// `lua_QuickGet`: what field `key` of the userdata with `contents` is.
///
/// What it hands back as text stays where it is until Luau has copied it:
/// nothing between touches the tree.
unsafe extern "C-unwind" fn get(
    host: *mut c_void,
    kind: c_int,
    contents: *const c_void,
    atom: c_int,
    key: *const c_char,
    len: usize,
    out: *mut Value,
) -> c_int {
    unsafe {
        let out = &mut *out;
        macro_rules! value {
            ($t:ty) => {
                match mlua::userdata::userdata_in::<$t>(contents) {
                    Some(value) => (*value).0,
                    None => return NONE,
                }
            };
        }
        if kind == INSTANCE {
            let host = &*(host as *const Host);
            let id: InstanceId = value!(LuaInstance);
            return match fast::read_quick(host, id, usize::try_from(atom).ok(), bytes(key, len)) {
                Some(value) => answer(host, out, value),
                None => NONE,
            };
        }
        let key = bytes(key, len);
        match kind {
            // (Worked out as `vector.magnitude` and `vector.normalize` do.)
            VECTOR3 => {
                let [x, y, z] = *(contents as *const [f32; 3]);
                let length = (x * x + y * y + z * z).sqrt();
                match key {
                    b"Magnitude" | b"magnitude" => number(out, length.into()),
                    b"Unit" | b"unit" if x == 0.0 && y == 0.0 && z == 0.0 => vector(out, Vec3::new(x, y, z)),
                    b"Unit" | b"unit" => {
                        let by = 1.0 / length;
                        vector(out, Vec3::new(x * by, y * by, z * by))
                    }
                    _ => NONE,
                }
            }
            ENUM_ITEM => match key {
                b"Name" => {
                    let name = crate::names::enum_item_name(value!(LuaEnumItem));
                    text(out, name.as_ptr(), name.len())
                }
                _ => NONE,
            },
            CFRAME => match crate::cframe_fast::field(&value!(LuaCFrame), key) {
                Some(Answer::Vector(v)) => vector(out, v),
                Some(Answer::Number(n)) => number(out, n.into()),
                Some(Answer::CFrame(cf)) => made(out, CFRAME, LuaCFrame(cf)),
                Some(Answer::Bool(_) | Answer::Numbers(..) | Answer::Axis(..)) | None => NONE,
            },
            VECTOR2 => match key {
                b"X" => number(out, value!(LuaVector2).x.into()),
                b"Y" => number(out, value!(LuaVector2).y.into()),
                b"Magnitude" => {
                    let v = value!(LuaVector2);
                    number(out, v.x.hypot(v.y).into())
                }
                _ => NONE,
            },
            UDIM2 => {
                let of = value!(LuaUDim2);
                match key {
                    b"X" => made(out, UDIM, LuaUDim(UDim::new(of.x_scale, of.x_offset))),
                    b"Y" => made(out, UDIM, LuaUDim(UDim::new(of.y_scale, of.y_offset))),
                    _ => NONE,
                }
            }
            UDIM => match key {
                b"Scale" => number(out, value!(LuaUDim).scale.into()),
                b"Offset" => number(out, value!(LuaUDim).offset.into()),
                _ => NONE,
            },
            COLOR3 => match key {
                b"R" => number(out, value!(LuaColor3).r.into()),
                b"G" => number(out, value!(LuaColor3).g.into()),
                b"B" => number(out, value!(LuaColor3).b.into()),
                _ => NONE,
            },
            _ => NONE,
        }
    }
}

/// `lua_QuickEqual`: whether two userdata of a kind are equal.
unsafe extern "C-unwind" fn equal(kind: c_int, a: *const c_void, b: *const c_void) -> c_int {
    unsafe fn same<T: 'static, V: PartialEq>(
        a: *const c_void,
        b: *const c_void,
        value: impl Fn(&T) -> V,
    ) -> bool {
        // SAFETY: Luau hands over two userdata with the metatable of `T`.
        unsafe {
            match (mlua::userdata::userdata_in::<T>(a), mlua::userdata::userdata_in::<T>(b)) {
                (Some(a), Some(b)) => value(&*a) == value(&*b),
                _ => false,
            }
        }
    }
    let same = unsafe {
        match kind {
            INSTANCE => same(a, b, |v: &LuaInstance| v.0),
            CFRAME => same(a, b, |v: &LuaCFrame| v.0),
            COLOR3 => same(a, b, |v: &LuaColor3| v.0),
            VECTOR2 => same(a, b, |v: &LuaVector2| v.0),
            UDIM2 => same(a, b, |v: &LuaUDim2| v.0),
            UDIM => same(a, b, |v: &LuaUDim| v.0),
            ENUM_ITEM => same(a, b, |v: &LuaEnumItem| v.0),
            _ => false,
        }
    };
    same as c_int
}

/// `lua_QuickSet`: sets field `key` of the instance with `contents`.
unsafe extern "C-unwind" fn set(
    host: *mut c_void,
    _kind: c_int,
    contents: *const c_void,
    atom: c_int,
    key: *const c_char,
    len: usize,
    type_: c_int,
    value: *const Value,
) -> c_int {
    unsafe {
        let Some(id) = mlua::userdata::userdata_in::<LuaInstance>(contents) else { return 0 };
        let given = Given { type_, value: &*value };
        let host = &*(host as *const Host);
        fast::write_quick(host, (*id).0, usize::try_from(atom).ok(), bytes(key, len), given) as c_int
    }
}

/// The value a script sets something to.
#[derive(Clone, Copy)]
pub(crate) struct Given<'a> {
    pub(crate) type_: c_int,
    pub(crate) value: &'a Value,
}

/// (Which field of the payload there is goes by `type_`, and what a userdata
/// contains by its kind.)
impl<'a> Given<'a> {
    #[inline]
    pub(crate) fn is_nil(self) -> bool {
        self.type_ == ffi::LUA_TNIL
    }

    #[inline]
    pub(crate) fn boolean(self) -> Option<bool> {
        // SAFETY: as said.
        if self.type_ == ffi::LUA_TBOOLEAN { Some(unsafe { self.value.payload.boolean } != 0) } else { None }
    }

    #[inline]
    pub(crate) fn number(self) -> Option<f64> {
        // SAFETY: as said.
        if self.type_ == ffi::LUA_TNUMBER { Some(unsafe { self.value.payload.number }) } else { None }
    }

    #[inline]
    pub(crate) fn vector(self) -> Option<Vec3> {
        if self.type_ != ffi::LUA_TVECTOR {
            return None;
        }
        // SAFETY: as said.
        let [x, y, z] = unsafe { self.value.payload.vector };
        Some(Vec3::new(x, y, z))
    }

    #[inline]
    pub(crate) fn text(self) -> Option<&'a [u8]> {
        // SAFETY: as said. The string is on the script's stack meanwhile.
        (self.type_ == ffi::LUA_TSTRING).then(|| unsafe {
            let Text { data, len } = self.value.payload.text;
            bytes(data, len)
        })
    }

    #[inline]
    fn userdata<T: 'static>(self, kind: c_int) -> Option<&'a T> {
        if self.type_ != ffi::LUA_TUSERDATA || self.value.kind != kind {
            return None;
        }
        // SAFETY: as said.
        unsafe { mlua::userdata::userdata_in::<T>(self.value.payload.userdata).map(|v| &*v) }
    }

    pub(crate) fn instance(self) -> Option<InstanceId> {
        self.userdata::<LuaInstance>(INSTANCE).map(|v| v.0)
    }

    pub(crate) fn cframe(self) -> Option<playlibre_instance::CFrame> {
        self.userdata::<LuaCFrame>(CFRAME).map(|v| v.0)
    }

    pub(crate) fn color3(self) -> Option<playlibre_instance::Color3> {
        self.userdata::<LuaColor3>(COLOR3).map(|v| v.0)
    }

    pub(crate) fn vector2(self) -> Option<playlibre_instance::Vec2> {
        self.userdata::<LuaVector2>(VECTOR2).map(|v| v.0)
    }

    pub(crate) fn udim2(self) -> Option<playlibre_instance::UDim2> {
        self.userdata::<LuaUDim2>(UDIM2).map(|v| v.0)
    }

    pub(crate) fn enum_item(self) -> Option<playlibre_instance::EnumValue> {
        self.userdata::<LuaEnumItem>(ENUM_ITEM).map(|v| v.0)
    }
}
