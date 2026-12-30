//! Numbers for the names the engine knows (its properties and classes). Luau
//! keeps a string's number with the string, so that finding a property by its
//! name takes one look in a list instead of a search by the name's letters.
#![allow(unsafe_code)]

use std::ffi::{c_char, c_int};
use std::sync::OnceLock;

use mlua::{Lua, ffi};
use playlibre_instance::{ClassKind, Property};

use crate::names;

/// What Luau keeps for a string that has none.
const NO_ATOM: c_int = -1;

/// The first numbers are of names that are no plain property, but asked for
/// as often.
const FIRST: [&str; 11] = [
    "Name",
    "Parent",
    "ClassName",
    "CFrame",
    "LocalTransparencyModifier",
    "C0",
    "C1",
    "CurrentCamera",
    "ViewportSize",
    "WorldPosition",
    "Transform",
];
pub(crate) const NAME: usize = 0;
pub(crate) const PARENT: usize = 1;
pub(crate) const CLASS_NAME: usize = 2;
pub(crate) const CFRAME: usize = 3;
pub(crate) const FADE: usize = 4;
pub(crate) const C0: usize = 5;
pub(crate) const C1: usize = 6;
pub(crate) const CURRENT_CAMERA: usize = 7;
pub(crate) const VIEWPORT_SIZE: usize = 8;
pub(crate) const WORLD_POSITION: usize = 9;
pub(crate) const TRANSFORM: usize = 10;

struct Known {
    names: Vec<&'static [u8]>,
    numbers: foldhash::HashMap<&'static [u8], i16>,
}

fn known() -> &'static Known {
    static KNOWN: OnceLock<Known> = OnceLock::new();
    KNOWN.get_or_init(|| {
        let mut known = Known { names: Vec::new(), numbers: Default::default() };
        let properties = Property::ALL.iter().map(|p| names::property_name(*p));
        let classes = ClassKind::ALL.iter().map(|c| names::class_name(*c));
        // The families of classes, which no object is of itself.
        let families = [
            "Instance",
            "Object",
            "PVInstance",
            "BasePart",
            "FormFactorPart",
            "GuiObject",
            "GuiBase",
            "GuiBase2d",
            "GuiButton",
            "GuiLabel",
            "LayerCollector",
            "ValueBase",
            "LuaSourceContainer",
            "BaseScript",
            "JointInstance",
            "Light",
            "Constraint",
            "BodyMover",
            "BackpackItem",
            "Accoutrement",
            "TriangleMeshPart",
            "DataModelMesh",
            "UIComponent",
            "UILayout",
            "UIConstraint",
        ];
        for name in FIRST.into_iter().chain(properties).chain(classes).chain(families) {
            let next = known.names.len() as i16;
            if *known.numbers.entry(name.as_bytes()).or_insert(next) == next {
                known.names.push(name.as_bytes());
            }
        }
        known
    })
}

/// How many names have a number: they are all below it.
pub(crate) fn count() -> usize {
    known().names.len()
}

pub(crate) fn atom_of(name: &[u8]) -> Option<usize> {
    known().numbers.get(name).map(|n| *n as usize)
}

unsafe extern "C-unwind" fn number_of(_: *mut ffi::lua_State, text: *const c_char, len: usize) -> i16 {
    // SAFETY: Luau hands over the string it is about to number.
    let text = unsafe { std::slice::from_raw_parts(text.cast::<u8>(), len) };
    known().numbers.get(text).copied().unwrap_or(NO_ATOM as i16)
}

/// Has Luau ask for the number of each string it is asked for.
pub(crate) fn install(lua: &Lua) -> mlua::Result<()> {
    // SAFETY: only a field of the state's callbacks is set, to a function
    // that touches nothing of the state's.
    unsafe {
        lua.exec_raw::<()>((), |state| {
            (*ffi::lua_callbacks(state)).useratom = Some(number_of);
        })
    }
}

/// The number of the string at `at`, if it is one of the names known.
///
/// # Safety
/// `state` must be a running Luau state with something at `at`.
#[inline(always)]
pub(crate) unsafe fn atom_at(state: *mut ffi::lua_State, at: c_int) -> Option<usize> {
    unsafe {
        if ffi::lua_type(state, at) != ffi::LUA_TSTRING {
            return None;
        }
        let mut atom = NO_ATOM;
        ffi::lua_tostringatom(state, at, &mut atom);
        usize::try_from(atom).ok()
    }
}
