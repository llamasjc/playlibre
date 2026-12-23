//! Instance property reads and writes answered by C functions on the
//! instance metatable, without mlua's per-call work. Anything they can't
//! answer goes on to the usual `__index` and `__newindex`.
#![allow(unsafe_code)]

use std::cell::{Cell, RefCell};
use std::ffi::{c_int, c_void};

use mlua::{Lua, ffi};
use playlibre_instance::{
    CFrame, ClassKind, Color3, EnumValue, InstanceId, InstanceTree, PartShape, Property, PropertyValue,
    Rotation, UDim, UDim2, Vec2, Vec3,
};

use crate::bindings::{Host, LuaInstance, host};
use crate::bindings::{LuaColor3, LuaEnumItem};
use crate::gui_layout::Ask;
use crate::names;
use crate::types::{LuaCFrame, LuaUDim, LuaUDim2, LuaVector2};

type Names = foldhash::HashMap<Box<[u8]>, Property>;

/// How many child names each class remembers: games name children after
/// players and numbers without end.
const MOST_CHILD_NAMES: usize = 4096;

/// Member names known to be plain properties, by class.
#[derive(Default)]
pub(crate) struct Members {
    reads: RefCell<Vec<Names>>,
    writes: RefCell<Vec<Names>>,
    /// Names that reach a child when nothing else has them.
    children: RefCell<Vec<foldhash::HashSet<Box<[u8]>>>>,
    /// Whether any script listens for a part's `LocalTransparencyModifier`.
    pub(crate) fade_heard: Cell<bool>,
    kinds: RefCell<Vec<foldhash::HashMap<Box<[u8]>, bool>>>,
    methods: RefCell<foldhash::HashSet<usize>>,
    lists: RefCell<Vec<LongList>>,
    /// Whether anything was ever put in an object that only stands in for
    /// an instance.
    pub(crate) stand_in_parents: Cell<bool>,
    /// Members only the class database knows, by class and name, with what
    /// they start as: `None` for those the usual way has to answer.
    plain: RefCell<foldhash::HashMap<Box<[u8]>, Vec<PlainMember>>>,
}

type PlainMember = (Box<str>, Option<PropertyValue>);

/// From how many objects on what `GetDescendants` gave is remembered, and
/// for how many of the things asked about last.
const LONG_LIST: usize = 256;
const MOST_LISTS: usize = 4;

/// Everything under `root`, as of the tree's `structure`: scripts that look
/// through a whole map a few times a second got the same long list, put
/// together one object at a time, each time.
struct LongList {
    root: InstanceId,
    structure: u64,
    ids: Vec<InstanceId>,
    /// The table to copy, made once the same list is asked for again.
    table: Option<c_int>,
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

    /// `instance.key` was a child: no member of the class is called that.
    pub(crate) fn note_child(&self, class: ClassKind, key: &str) {
        let mut list = self.children.borrow_mut();
        let i = class as usize;
        if list.len() <= i {
            list.resize_with(i + 1, Default::default);
        }
        if list[i].len() < MOST_CHILD_NAMES && !list[i].contains(key.as_bytes()) {
            list[i].insert(key.as_bytes().into());
        }
    }

    pub(crate) fn knows_plain(&self, class: &str, key: &str) -> bool {
        self.plain.borrow().get(key.as_bytes()).is_some_and(|of| of.iter().any(|(c, _)| &**c == class))
    }

    pub(crate) fn note_plain(&self, class: &str, key: &str, start: Option<PropertyValue>) {
        let mut plain = self.plain.borrow_mut();
        let of = plain.entry(key.as_bytes().into()).or_default();
        match of.iter_mut().find(|(c, _)| &**c == class) {
            Some(known) => known.1 = start,
            None => of.push((class.into(), start)),
        }
    }

    /// What such a member of `id` reads as.
    fn plain_member(
        &self,
        tree: &InstanceTree,
        id: InstanceId,
        class: ClassKind,
        key: &[u8],
    ) -> Option<PropertyValue> {
        let plain = self.plain.borrow();
        let of = plain.get(key)?;
        let extras = tree.extras(id).ok()?;
        let other = match extras.get(names::STAND_IN) {
            Some(PropertyValue::String(name)) => name.clone(),
            _ if class == ClassKind::Other => match tree.get(id, Property::OtherClass).ok()? {
                PropertyValue::String(name) => name,
                _ => return None,
            },
            _ => String::new(),
        };
        let name = if other.is_empty() { names::class_name(class) } else { &other };
        let start = of.iter().find(|(c, _)| &**c == name)?.1.as_ref()?;
        match extras.get(std::str::from_utf8(key).ok()?) {
            None => Some(start.clone()),
            Some(kept) => {
                (std::mem::discriminant(kept) == std::mem::discriminant(start)).then(|| kept.clone())
            }
        }
    }

    fn is_child(&self, class: ClassKind, key: &[u8]) -> bool {
        self.children.borrow().get(class as usize).is_some_and(|names| names.contains(key))
    }

    fn is_method(&self, key: &[u8]) -> bool {
        self.methods.borrow().contains(&(key.as_ptr() as usize))
    }

    fn is_a(&self, class: ClassKind, name: &[u8]) -> Option<bool> {
        let i = class as usize;
        if let Some(&answer) = self.kinds.borrow().get(i).and_then(|m| m.get(name)) {
            return Some(answer);
        }
        let text = std::str::from_utf8(name).ok()?;
        let answer = names::is_a_family(class, text).unwrap_or_else(|| match names::class_from_name(text) {
            Some(other) => class.is_a(other),
            None => crate::reflection::class_is_a(names::class_name(class), text),
        });
        let mut kinds = self.kinds.borrow_mut();
        if kinds.len() <= i {
            kinds.resize_with(i + 1, Default::default);
        }
        if kinds[i].len() < 256 {
            kinds[i].insert(name.into(), answer);
        }
        Some(answer)
    }
}

const CACHE: c_int = ffi::lua_upvalueindex(2);
const HOST: c_int = ffi::lua_upvalueindex(3);
const META: c_int = ffi::lua_upvalueindex(4);
const CFRAME_META: c_int = ffi::lua_upvalueindex(5);
const METHODS: c_int = ffi::lua_upvalueindex(6);
const TYPES: c_int = ffi::lua_upvalueindex(7);
const W_TYPES: c_int = ffi::lua_upvalueindex(6);

const CFRAME: ffi::lua_Integer = 1;
const COLOR3: ffi::lua_Integer = 2;
const VECTOR2: ffi::lua_Integer = 3;
const UDIM2: ffi::lua_Integer = 4;
const UDIM: ffi::lua_Integer = 5;
/// Where the table of enumeration items is, after the metatables.
const ENUMS: ffi::lua_Integer = 6;
const ENUM_ITEM: ffi::lua_Integer = 7;
/// Where `WaitForChild` is, after those.
const WAIT_FOR_CHILD: ffi::lua_Integer = 8;
/// Where the layer's methods for each instance are (`L.bound` in lenient.luau).
const BOUND: ffi::lua_Integer = 9;

type Method = (&'static std::ffi::CStr, ffi::lua_CFunction);

const QUICK: [Method; 10] = [
    (c"IsA", is_a),
    (c"GetAttribute", get_attribute),
    (c"SetAttribute", set_attribute),
    (c"FindFirstChild", find_first_child),
    (c"FindFirstChildOfClass", find_first_child_of_class),
    (c"FindFirstChildWhichIsA", find_first_child_which_is_a),
    (c"IsDescendantOf", is_descendant_of),
    (c"FindFirstAncestorOfClass", find_first_ancestor_of_class),
    (c"GetChildren", get_children),
    (c"GetDescendants", get_descendants),
];

pub(crate) fn install(lua: &Lua) -> mlua::Result<()> {
    let probe = lua.create_userdata(LuaInstance(InstanceId::from_bits(0)))?;
    let cache: mlua::Table = lua.named_registry_value(crate::bindings::INSTANCE_CACHE)?;
    let host = host(lua) as *const Host as *mut c_void;
    let types = lua.create_sequence_from([
        lua.create_userdata(LuaCFrame(CFrame::IDENTITY))?,
        lua.create_userdata(LuaColor3(Color3::new(0.0, 0.0, 0.0)))?,
        lua.create_userdata(LuaVector2(Vec2::new(0.0, 0.0)))?,
        lua.create_userdata(LuaUDim2(UDim2::default()))?,
        lua.create_userdata(LuaUDim(UDim::default()))?,
    ])?;
    let wait: mlua::Function = lua.named_registry_value(crate::bindings::WAIT_FOR_CHILD_FN)?;
    types.raw_set(WAIT_FOR_CHILD, wait)?;
    let layer: mlua::Table = lua.named_registry_value(crate::lenient::LAYER_KEY)?;
    types.raw_set(BOUND, layer.get::<mlua::Table>("bound")?)?;
    let enums = crate::bindings::enum_items(lua)?;
    let item = crate::bindings::enum_item(lua, EnumValue::Shape(PartShape::Block))?;
    unsafe {
        let (mut meta, mut cframe_meta) = (std::ptr::null_mut(), std::ptr::null_mut());
        lua.exec_raw::<()>((probe, cache, types, enums, item), |state| {
            ffi::lua_getmetatable(state, 5);
            ffi::lua_rawseti(state, 3, ENUM_ITEM);
            ffi::lua_pop(state, 1);
            ffi::lua_rawseti(state, 3, ENUMS);
            for i in 1..=5 {
                ffi::lua_rawgeti(state, 3, i);
                ffi::lua_getmetatable(state, -1);
                ffi::lua_rawseti(state, 3, i);
                ffi::lua_pop(state, 1);
            }
            ffi::lua_rawgeti(state, 3, CFRAME);
            cframe_meta = ffi::lua_topointer(state, -1) as *mut c_void;
            ffi::lua_pop(state, 1);
            ffi::lua_getmetatable(state, 1);
            meta = ffi::lua_topointer(state, 4) as *mut c_void;
            let readonly = ffi::lua_getreadonly(state, 4);
            ffi::lua_setreadonly(state, 4, 0);
            ffi::lua_rawgetfield(state, 4, c"__mlua_methods".as_ptr());
            let methods_readonly = ffi::lua_getreadonly(state, 5);
            ffi::lua_setreadonly(state, 5, 0);
            for (name, f) in QUICK {
                ffi::lua_rawgetfield(state, 5, name.as_ptr());
                if ffi::lua_type(state, -1) != ffi::LUA_TFUNCTION {
                    ffi::lua_pop(state, 1);
                    continue;
                }
                ffi::lua_pushvalue(state, 2);
                ffi::lua_pushlightuserdata(state, host);
                ffi::lua_pushlightuserdata(state, meta);
                ffi::lua_pushcclosurek(state, f, name.as_ptr(), 4, None);
                ffi::lua_rawsetfield(state, 5, name.as_ptr());
            }
            {
                let props: foldhash::HashSet<&str> =
                    Property::ALL.iter().map(|p| names::property_name(*p)).collect();
                let mut methods = (*(host as *const Host)).fast.methods.borrow_mut();
                ffi::lua_pushnil(state);
                while ffi::lua_next(state, 5) != 0 {
                    if let Some(k) = text_at(state, -2)
                        && !std::str::from_utf8(k).is_ok_and(|k| props.contains(k))
                    {
                        methods.insert(k.as_ptr() as usize);
                    }
                    ffi::lua_pop(state, 1);
                }
            }
            // `thing:Method()` finds the method in this table (see
            // vendor/luau0-src) without calling `index` for it.
            ffi::lua_createtable(state, 0, 128);
            ffi::lua_pushnil(state);
            while ffi::lua_next(state, 5) != 0 {
                let method = text_at(state, -2).is_some_and(|k| (*(host as *const Host)).fast.is_method(k));
                if method {
                    ffi::lua_pushvalue(state, -2);
                    ffi::lua_insert(state, -2);
                    ffi::lua_rawset(state, 6);
                } else {
                    ffi::lua_pop(state, 1);
                }
            }
            ffi::lua_rawgeti(state, 3, WAIT_FOR_CHILD);
            ffi::lua_rawsetfield(state, 6, c"WaitForChild".as_ptr());
            ffi::lua_setreadonly(state, 6, 1);
            // (Set the usual way, so Luau notices there is one now.)
            ffi::lua_setfield(state, 4, c"__namecall".as_ptr());
            ffi::lua_setreadonly(state, 5, methods_readonly);
            ffi::lua_rawgetfield(state, 4, c"__mlua_index".as_ptr());
            ffi::lua_pushvalue(state, 2);
            ffi::lua_pushlightuserdata(state, host);
            ffi::lua_pushlightuserdata(state, meta);
            ffi::lua_pushlightuserdata(state, cframe_meta);
            ffi::lua_pushvalue(state, 5);
            ffi::lua_pushvalue(state, 3);
            ffi::lua_pushcclosurek(state, index, c"__index".as_ptr(), 7, None);
            ffi::lua_rawsetfield(state, 4, c"__index".as_ptr());
            ffi::lua_rawgetfield(state, 4, c"__newindex".as_ptr());
            ffi::lua_pushvalue(state, 2);
            ffi::lua_pushlightuserdata(state, host);
            ffi::lua_pushlightuserdata(state, meta);
            ffi::lua_pushlightuserdata(state, cframe_meta);
            ffi::lua_pushvalue(state, 3);
            ffi::lua_pushcclosurek(state, new_index, c"__newindex".as_ptr(), 6, None);
            ffi::lua_rawsetfield(state, 4, c"__newindex".as_ptr());
            ffi::lua_setreadonly(state, 4, readonly);
            ffi::lua_settop(state, 0);
        })?;
        let mover: mlua::Function = lua.exec_raw((), |state| {
            ffi::lua_pushlightuserdata(state, host);
            ffi::lua_pushlightuserdata(state, meta);
            ffi::lua_pushlightuserdata(state, cframe_meta);
            ffi::lua_pushcclosurek(state, move_parts, c"move_parts".as_ptr(), 3, None);
        })?;
        layer.set("move_parts", mover)
    }
}

unsafe fn instance_at(state: *mut ffi::lua_State, at: c_int, meta: c_int) -> Option<InstanceId> {
    unsafe {
        if !std::ptr::eq(ffi::lua_getmetatablepointer(state, at), ffi::lua_touserdata(state, meta)) {
            return None;
        }
        mlua::userdata::userdata_ptr::<LuaInstance>(state, at).map(|ud| (*ud).0)
    }
}

unsafe fn instance<'a>(state: *mut ffi::lua_State) -> Option<(InstanceId, &'a Host)> {
    unsafe {
        let id = instance_at(state, 1, META)?;
        Some((id, &*(ffi::lua_touserdata(state, HOST) as *const Host)))
    }
}

unsafe fn text_at<'a>(state: *mut ffi::lua_State, at: c_int) -> Option<&'a [u8]> {
    unsafe {
        if ffi::lua_type(state, at) != ffi::LUA_TSTRING {
            return None;
        }
        let mut len = 0;
        let s = ffi::lua_tolstring(state, at, &mut len);
        Some(std::slice::from_raw_parts(s.cast::<u8>(), len))
    }
}

unsafe fn key<'a>(state: *mut ffi::lua_State) -> Option<&'a [u8]> {
    unsafe { text_at(state, 2) }
}

/// Text on its way to a script: copied out of the tree, since making a Lua
/// string can run a collection, but without a trip to the allocator.
type Text = smallvec::SmallVec<[u8; 64]>;

enum Read {
    Nil,
    Bool(bool),
    Number(f64),
    Vector(Vec3),
    Text(Text),
    Static(&'static str),
    Instance(InstanceId),
    CFrame(CFrame),
    Color3(Color3),
    Vector2(Vec2),
    UDim2(UDim2),
    UDim(UDim),
    Enum(EnumValue),
}

fn cframe_of(tree: &InstanceTree, id: InstanceId) -> Option<CFrame> {
    let pos = tree.get_vec3(id, Property::Position)?;
    let orientation = tree.get_vec3(id, Property::Orientation).unwrap_or_default();
    Some(CFrame::new(pos, Rotation::from_orientation(orientation)))
}

/// Members made up from something else that games read every frame. `None`
/// for the rest, and for what the usual way has to answer.
fn worked_out(
    host: &Host,
    tree: &InstanceTree,
    id: InstanceId,
    class: ClassKind,
    key: &[u8],
) -> Option<Read> {
    match key {
        b"LocalPlayer" if class == ClassKind::Players => {
            crate::services::local_player_in(host, tree).map(Read::Instance)
        }
        b"C0" | b"C1" => {
            let key = std::str::from_utf8(key).ok()?;
            let (pos, turn) = crate::compat::joint_halves(class, key)?;
            let turn = Rotation::from_orientation(tree.get_vec3(id, turn).unwrap_or_default());
            Some(Read::CFrame(CFrame::new(tree.get_vec3(id, pos).unwrap_or_default(), turn)))
        }
        b"AssemblyLinearVelocity" if class.is_physical() => {
            Some(Read::Vector(crate::world::velocity_in(host, id)))
        }
        b"AssemblyAngularVelocity" if class.is_physical() => {
            Some(Read::Vector(crate::world::spin_in(host, id)))
        }
        b"WorldPosition"
            if class == ClassKind::Attachment && !playlibre_instance::skin::is_bone(tree, id) =>
        {
            let offset = tree.get_vec3(id, Property::Position).unwrap_or_default();
            let part = tree.parent(id).ok()?.filter(|p| tree.class(*p).is_ok_and(ClassKind::is_physical));
            Some(Read::Vector(match part {
                Some(part) => cframe_of(tree, part)?.point_to_world(offset),
                None => offset,
            }))
        }
        _ => match host.fast.plain_member(tree, id, class, key)? {
            PropertyValue::Bool(b) => Some(Read::Bool(b)),
            PropertyValue::Number(n) => Some(Read::Number(n)),
            _ => None,
        },
    }
}

fn read(host: &Host, id: InstanceId, key: &[u8]) -> Option<Read> {
    let tree = host.tree.try_borrow().ok()?;
    if key == b"Name" {
        return Some(Read::Text(Text::from_slice(tree.name(id).ok()?.as_bytes())));
    }
    if key == b"Parent" {
        return match tree.parent(id).ok()? {
            Some(parent) => Some(Read::Instance(parent)),
            None => (!host.fast.stand_in_parents.get()).then_some(Read::Nil),
        };
    }
    if key == b"ClassName" {
        return tree.plain_class(id).map(|c| Read::Static(names::class_name(c)));
    }
    let class = tree.class(id).ok()?;
    if key == b"CurrentCamera" && class == ClassKind::Workspace {
        return tree.find_first_child_of_class(id, ClassKind::Camera).ok()?.map(Read::Instance);
    }
    if key == b"ViewportSize" && class == ClassKind::Camera {
        let size = crate::parallel::readings().map_or_else(|| host.world.borrow().viewport, |r| r.viewport);
        return Some(Read::Vector2(size));
    }
    if key == b"CFrame" {
        if !crate::bindings::has_cframe(class) {
            return None;
        }
        return cframe_of(&tree, id).map(Read::CFrame);
    }
    let ask = match key {
        b"AbsoluteSize" => Some(Ask::Size),
        b"AbsolutePosition" => Some(Ask::Place),
        _ => None,
    };
    if let Some(ask) = ask {
        return crate::gui_layout::absolute(host, &tree, id, ask).map(Read::Vector2);
    }
    if key == b"LocalTransparencyModifier" && class.is_physical() {
        return match tree.extras(id).ok()?.get("LocalTransparencyModifier") {
            Some(PropertyValue::Number(n)) => Some(Read::Number(*n)),
            Some(_) => None,
            None => Some(Read::Number(0.0)),
        };
    }
    let Some(property) = Members::find(&host.fast.reads, class, key) else {
        if let Some(made) = worked_out(host, &tree, id, class, key) {
            return Some(made);
        }
        if class == ClassKind::Other || !host.fast.is_child(class, key) {
            return None;
        }
        let name = std::str::from_utf8(key).ok()?;
        return tree.find_first_child(id, name).ok()?.map(Read::Instance);
    };
    Some(match tree.get(id, property).ok()? {
        PropertyValue::Bool(b) => Read::Bool(b),
        PropertyValue::Number(n) => Read::Number(n),
        PropertyValue::Vec3(v) => Read::Vector(v),
        PropertyValue::String(s) => Read::Text(Text::from_vec(s.into_bytes())),
        PropertyValue::Ref(Some(r)) => Read::Instance(r),
        PropertyValue::Ref(None) => Read::Nil,
        PropertyValue::Color3(c) => Read::Color3(c),
        PropertyValue::Vec2(v) => Read::Vector2(v),
        PropertyValue::UDim2(u) => Read::UDim2(u),
        PropertyValue::UDim(u) => Read::UDim(u),
        PropertyValue::Enum(e) => Read::Enum(e),
    })
}

#[cold]
#[inline(never)]
unsafe fn push_typed<T: 'static>(
    state: *mut ffi::lua_State,
    types: c_int,
    which: ffi::lua_Integer,
    value: T,
) {
    unsafe {
        ffi::lua_rawgeti(state, types, which);
        let meta = ffi::lua_gettop(state);
        mlua::userdata::push_owned_userdata(state, value, meta);
        ffi::lua_remove(state, meta);
    }
}

unsafe fn push(state: *mut ffi::lua_State, value: Read) -> bool {
    unsafe { push_with(state, value, 0) }
}

#[inline(always)]
unsafe fn push_with(state: *mut ffi::lua_State, value: Read, types: c_int) -> bool {
    unsafe {
        match value {
            Read::CFrame(_)
            | Read::Color3(_)
            | Read::Vector2(_)
            | Read::UDim2(_)
            | Read::UDim(_)
            | Read::Enum(_)
                if types == 0 =>
            {
                return false;
            }
            Read::Enum(item) => {
                ffi::lua_rawgeti(state, types, ENUMS);
                let found = ffi::lua_rawgeti(state, -1, crate::bindings::enum_key(item));
                ffi::lua_remove(state, -2);
                if found != ffi::LUA_TUSERDATA {
                    ffi::lua_pop(state, 1);
                    return false;
                }
            }
            Read::CFrame(cf) => push_typed(state, types, CFRAME, LuaCFrame(cf)),
            Read::Color3(c) => push_typed(state, types, COLOR3, LuaColor3(c)),
            Read::Vector2(v) => push_typed(state, types, VECTOR2, LuaVector2(v)),
            Read::UDim2(u) => push_typed(state, types, UDIM2, LuaUDim2(u)),
            Read::UDim(u) => push_typed(state, types, UDIM, LuaUDim(u)),
            Read::Nil => ffi::lua_pushnil(state),
            Read::Bool(b) => ffi::lua_pushboolean(state, b as c_int),
            Read::Number(n) => ffi::lua_pushnumber(state, n),
            Read::Vector(v) => ffi::lua_pushvector(state, v.x, v.y, v.z),
            Read::Text(s) => {
                ffi::lua_pushlstring(state, s.as_ptr() as *const _, s.len());
            }
            Read::Static(s) => {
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
        let host = &*(ffi::lua_touserdata(state, HOST) as *const Host);
        if key(state).is_some_and(|k| host.fast.is_method(k)) {
            ffi::lua_settop(state, 2);
            ffi::lua_pushvalue(state, 2);
            if ffi::lua_rawget(state, METHODS) != ffi::LUA_TNIL {
                return 1;
            }
        }
        if let Some((id, host)) = instance(state)
            && let Some(key) = key(state)
            && let Some(value) = read(host, id, key)
            && push_with(state, value, TYPES)
        {
            return 1;
        }
        ffi::lua_settop(state, 2);
        ffi::lua_pushvalue(state, 2);
        if ffi::lua_rawget(state, METHODS) != ffi::LUA_TNIL {
            return 1;
        }
        ffi::lua_settop(state, 2);
        if push_bound(state) {
            return 1;
        }
        ffi::lua_pushvalue(state, ffi::lua_upvalueindex(1));
        ffi::lua_insert(state, 1);
        ffi::lua_call(state, 2, 1);
        1
    }
}

/// The method the lenient layer made for `instance.key` when it was first
/// asked for, if it was one. (Finding it again takes a look at everything
/// else the instance could have by that name.)
unsafe fn push_bound(state: *mut ffi::lua_State) -> bool {
    unsafe {
        let Some((id, _)) = instance(state) else { return false };
        ffi::lua_rawgeti(state, TYPES, BOUND);
        ffi::lua_pushnumber(state, id.to_bits() as f64);
        if ffi::lua_rawget(state, 3) == ffi::LUA_TTABLE {
            ffi::lua_pushvalue(state, 2);
            if ffi::lua_rawget(state, 4) == ffi::LUA_TFUNCTION {
                return true;
            }
        }
        ffi::lua_settop(state, 2);
        false
    }
}

const ORIGINAL: c_int = ffi::lua_upvalueindex(1);
const M_CACHE: c_int = ffi::lua_upvalueindex(2);
const M_HOST: c_int = ffi::lua_upvalueindex(3);
const M_META: c_int = ffi::lua_upvalueindex(4);

unsafe fn method_self<'a>(state: *mut ffi::lua_State) -> Option<(InstanceId, &'a Host)> {
    unsafe {
        let id = instance_at(state, 1, M_META)?;
        Some((id, &*(ffi::lua_touserdata(state, M_HOST) as *const Host)))
    }
}

unsafe fn original(state: *mut ffi::lua_State) -> c_int {
    unsafe {
        let n = ffi::lua_gettop(state);
        ffi::lua_pushvalue(state, ORIGINAL);
        ffi::lua_insert(state, 1);
        ffi::lua_call(state, n, ffi::LUA_MULTRET);
        ffi::lua_gettop(state)
    }
}

unsafe fn push_found(state: *mut ffi::lua_State, found: Option<Option<InstanceId>>) -> c_int {
    unsafe {
        match found {
            Some(None) => {
                ffi::lua_pushnil(state);
                1
            }
            Some(Some(id)) => {
                ffi::lua_pushnumber(state, id.to_bits() as f64);
                if ffi::lua_rawget(state, M_CACHE) == ffi::LUA_TUSERDATA {
                    return 1;
                }
                ffi::lua_pop(state, 1);
                original(state)
            }
            None => original(state),
        }
    }
}

unsafe extern "C-unwind" fn is_a(state: *mut ffi::lua_State) -> c_int {
    unsafe {
        let answer = (|| {
            let (id, host) = method_self(state)?;
            let name = text_at(state, 2)?;
            let class = host.tree.try_borrow().ok()?.plain_class(id)?;
            host.fast.is_a(class, name)
        })();
        match answer {
            Some(b) => {
                ffi::lua_pushboolean(state, b as c_int);
                1
            }
            None => original(state),
        }
    }
}

unsafe extern "C-unwind" fn get_attribute(state: *mut ffi::lua_State) -> c_int {
    unsafe {
        let value = (|| {
            let (id, host) = method_self(state)?;
            let name = std::str::from_utf8(text_at(state, 2)?).ok()?;
            let tree = host.tree.try_borrow().ok()?;
            Some(match tree.attribute(id, name).ok()? {
                None => Read::Nil,
                Some(PropertyValue::Bool(b)) => Read::Bool(*b),
                Some(PropertyValue::Number(n)) => Read::Number(*n),
                Some(PropertyValue::Vec3(v)) => Read::Vector(*v),
                Some(PropertyValue::String(s)) if !s.starts_with('\u{1}') => {
                    Read::Text(Text::from_slice(s.as_bytes()))
                }
                _ => return None,
            })
        })();
        match value {
            Some(value) => {
                push(state, value);
                1
            }
            None => original(state),
        }
    }
}

/// Sets an attribute to a plain value. One that isn't there yet goes the
/// usual way, which looks at its name first.
unsafe extern "C-unwind" fn set_attribute(state: *mut ffi::lua_State) -> c_int {
    unsafe {
        let done = (|| {
            if crate::parallel::active() || ffi::lua_gettop(state) != 3 {
                return None;
            }
            let (id, host) = method_self(state)?;
            let name = std::str::from_utf8(text_at(state, 2)?).ok()?;
            let value = match ffi::lua_type(state, 3) {
                ffi::LUA_TBOOLEAN => PropertyValue::Bool(ffi::lua_toboolean(state, 3) != 0),
                ffi::LUA_TNUMBER => PropertyValue::Number(ffi::lua_tonumber(state, 3)),
                ffi::LUA_TVECTOR => {
                    let v = ffi::lua_tovector(state, 3);
                    PropertyValue::Vec3(Vec3::new(*v, *v.add(1), *v.add(2)))
                }
                ffi::LUA_TSTRING => {
                    let text = std::str::from_utf8(text_at(state, 3)?).ok()?;
                    let tree = host.tree.try_borrow().ok()?;
                    if matches!(tree.attribute(id, name), Ok(Some(PropertyValue::String(s))) if s == text) {
                        return Some(());
                    }
                    PropertyValue::String(text.to_owned())
                }
                _ => return None,
            };
            let mut tree = host.tree.try_borrow_mut().ok()?;
            tree.attribute(id, name).ok()??;
            tree.set_attribute(id, name, Some(value)).ok()
        })();
        match done {
            Some(()) => 0,
            None => original(state),
        }
    }
}

unsafe extern "C-unwind" fn find_first_child(state: *mut ffi::lua_State) -> c_int {
    unsafe {
        let found = (|| {
            let (id, host) = method_self(state)?;
            let name = std::str::from_utf8(text_at(state, 2)?).ok()?;
            if ffi::lua_toboolean(state, 3) != 0 {
                return None;
            }
            host.tree.try_borrow().ok()?.find_first_child(id, name).ok()
        })();
        push_found(state, found)
    }
}

unsafe fn first_child(
    state: *mut ffi::lua_State,
    test: impl Fn(&Host, ClassKind, &[u8]) -> Option<bool>,
) -> Option<Option<InstanceId>> {
    unsafe {
        let (id, host) = method_self(state)?;
        let name = text_at(state, 2)?;
        let tree = host.tree.try_borrow().ok()?;
        for &child in tree.children(id).ok()? {
            if test(host, tree.plain_class(child)?, name)? {
                return Some(Some(child));
            }
        }
        Some(None)
    }
}

unsafe extern "C-unwind" fn find_first_child_of_class(state: *mut ffi::lua_State) -> c_int {
    unsafe {
        let found = first_child(state, |_, class, name| Some(names::class_name(class).as_bytes() == name));
        push_found(state, found)
    }
}

unsafe extern "C-unwind" fn find_first_child_which_is_a(state: *mut ffi::lua_State) -> c_int {
    unsafe {
        if ffi::lua_toboolean(state, 3) != 0 {
            return original(state);
        }
        let found = first_child(state, |host, class, name| host.fast.is_a(class, name));
        push_found(state, found)
    }
}

unsafe extern "C-unwind" fn find_first_ancestor_of_class(state: *mut ffi::lua_State) -> c_int {
    unsafe {
        let found = (|| {
            let (id, host) = method_self(state)?;
            let name = text_at(state, 2)?;
            let tree = host.tree.try_borrow().ok()?;
            let mut at = tree.parent(id).ok()?;
            while let Some(id) = at {
                if names::class_name(tree.plain_class(id)?).as_bytes() == name {
                    break;
                }
                at = tree.parent(id).ok()?;
            }
            Some(at)
        })();
        push_found(state, found)
    }
}

/// Leaves a table of the objects for `ids`, in order, on the stack. The
/// first argument is an instance.
unsafe fn push_list(state: *mut ffi::lua_State, ids: &[InstanceId]) {
    unsafe {
        ffi::luaL_checkstack(state, 6, std::ptr::null());
        ffi::lua_getmetatable(state, 1);
        let meta = ffi::lua_gettop(state);
        ffi::lua_createtable(state, ids.len() as c_int, 0);
        for (i, id) in ids.iter().enumerate() {
            let key = id.to_bits() as f64;
            ffi::lua_pushnumber(state, key);
            if ffi::lua_rawget(state, M_CACHE) != ffi::LUA_TUSERDATA {
                ffi::lua_pop(state, 1);
                mlua::userdata::push_owned_userdata(state, LuaInstance(*id), meta);
                ffi::lua_pushnumber(state, key);
                ffi::lua_pushvalue(state, -2);
                ffi::lua_rawset(state, M_CACHE);
            }
            ffi::lua_rawseti(state, meta + 1, i as ffi::lua_Integer + 1);
        }
    }
}

unsafe extern "C-unwind" fn get_children(state: *mut ffi::lua_State) -> c_int {
    unsafe {
        let ids: Option<smallvec::SmallVec<[InstanceId; 32]>> = (|| {
            let (id, host) = method_self(state)?;
            Some(host.tree.try_borrow().ok()?.children(id).ok()?.into())
        })();
        let Some(ids) = ids else { return original(state) };
        push_list(state, &ids);
        1
    }
}

/// Leaves a copy of the remembered list of everything under `root` on the
/// stack, if nothing in the game came, went or moved to another parent since.
unsafe fn push_remembered(state: *mut ffi::lua_State, host: &Host, root: InstanceId, structure: u64) -> bool {
    unsafe {
        let lists = host.fast.lists.borrow();
        let table = lists.iter().find(|l| l.root == root && l.structure == structure).and_then(|l| l.table);
        drop(lists);
        let Some(table) = table else { return false };
        ffi::luaL_checkstack(state, 2, std::ptr::null());
        ffi::lua_rawgeti(state, ffi::LUA_REGISTRYINDEX, table.into());
        ffi::lua_clonetable(state, -1);
        true
    }
}

/// The same for a list just put together as `ids`, which it remembers
/// otherwise.
unsafe fn push_same(
    state: *mut ffi::lua_State,
    host: &Host,
    root: InstanceId,
    structure: u64,
    ids: &[InstanceId],
) -> bool {
    unsafe {
        let mut lists = host.fast.lists.borrow_mut();
        let at = lists.iter().position(|l| l.root == root);
        if let Some(at) = at
            && lists[at].ids == ids
        {
            lists[at].structure = structure;
            let known = lists[at].table.is_some();
            drop(lists);
            if !known {
                push_list(state, ids);
                let table = ffi::lua_ref(state, -1);
                host.fast.lists.borrow_mut()[at].table = Some(table);
            }
            return push_remembered(state, host, root, structure);
        }
        let old = match at {
            Some(at) => Some(lists.remove(at)),
            None => (lists.len() >= MOST_LISTS).then(|| lists.remove(0)),
        };
        lists.push(LongList { root, structure, ids: ids.to_vec(), table: None });
        drop(lists);
        if let Some(table) = old.and_then(|l| l.table) {
            ffi::lua_unref(state, table);
        }
        false
    }
}

unsafe extern "C-unwind" fn get_descendants(state: *mut ffi::lua_State) -> c_int {
    unsafe {
        let asked = method_self(state)
            .and_then(|(id, host)| Some((id, host, host.tree.try_borrow().ok()?.game_structure())));
        if let Some((id, host, structure)) = asked
            && push_remembered(state, host, id, structure)
        {
            return 1;
        }
        let ids = (|| {
            let (id, host) = method_self(state)?;
            let tree = host.tree.try_borrow().ok()?;
            // The workspace's list is kept by the tree between changes, and
            // one that long is filled faster from Luau.
            if id == tree.workspace() {
                return None;
            }
            tree.descendants(id).ok()
        })();
        let Some(ids) = ids else { return original(state) };
        if ids.len() >= LONG_LIST
            && let Some((id, host, structure)) = asked
            && push_same(state, host, id, structure, &ids)
        {
            return 1;
        }
        push_list(state, &ids);
        1
    }
}

unsafe extern "C-unwind" fn is_descendant_of(state: *mut ffi::lua_State) -> c_int {
    unsafe {
        let answer = (|| {
            let (id, host) = method_self(state)?;
            let other = instance_at(state, 2, M_META)?;
            host.tree.try_borrow().ok()?.is_descendant_of(id, other).ok()
        })();
        match answer {
            Some(b) => {
                ffi::lua_pushboolean(state, b as c_int);
                1
            }
            None => original(state),
        }
    }
}

/// The value being set, when it is a `T` (whose metatable is `which` of the types).
unsafe fn typed<T: Copy + 'static>(state: *mut ffi::lua_State, which: ffi::lua_Integer) -> Option<T> {
    unsafe {
        ffi::lua_rawgeti(state, W_TYPES, which);
        let same = std::ptr::eq(ffi::lua_getmetatablepointer(state, 3), ffi::lua_topointer(state, -1));
        ffi::lua_pop(state, 1);
        if !same {
            return None;
        }
        mlua::userdata::userdata_ptr::<T>(state, 3).map(|v| *v)
    }
}

unsafe fn incoming(state: *mut ffi::lua_State, property: Property) -> Option<PropertyValue> {
    unsafe {
        if let Some(kind) = property.enum_kind() {
            if ffi::lua_type(state, 3) != ffi::LUA_TUSERDATA {
                return None;
            }
            let item = typed::<LuaEnumItem>(state, ENUM_ITEM)?.0;
            return (item.kind() == kind).then_some(PropertyValue::Enum(item));
        }
        Some(match (property.expected_kind(), ffi::lua_type(state, 3)) {
            ("number", ffi::LUA_TNUMBER) => PropertyValue::Number(ffi::lua_tonumber(state, 3)),
            ("bool", ffi::LUA_TBOOLEAN) => PropertyValue::Bool(ffi::lua_toboolean(state, 3) != 0),
            ("Vec3", ffi::LUA_TVECTOR) => {
                let v = ffi::lua_tovector(state, 3);
                PropertyValue::Vec3(Vec3::new(*v, *v.add(1), *v.add(2)))
            }
            ("Color3", ffi::LUA_TUSERDATA) => PropertyValue::Color3(typed::<LuaColor3>(state, COLOR3)?.0),
            ("UDim2", ffi::LUA_TUSERDATA) => PropertyValue::UDim2(typed::<LuaUDim2>(state, UDIM2)?.0),
            ("Vec2", ffi::LUA_TUSERDATA) => PropertyValue::Vec2(typed::<LuaVector2>(state, VECTOR2)?.0),
            ("string", ffi::LUA_TSTRING) => {
                let mut len = 0;
                let s = ffi::lua_tolstring(state, 3, &mut len);
                let bytes = std::slice::from_raw_parts(s.cast::<u8>(), len);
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

unsafe fn cframe_at(state: *mut ffi::lua_State, at: c_int, meta: c_int) -> Option<CFrame> {
    unsafe {
        if !std::ptr::eq(ffi::lua_getmetatablepointer(state, at), ffi::lua_touserdata(state, meta)) {
            return None;
        }
        mlua::userdata::userdata_ptr::<LuaCFrame>(state, at).map(|cf| (*cf).0)
    }
}

fn pose(host: &Host, tree: &mut InstanceTree, id: InstanceId, cf: CFrame) -> bool {
    let done = tree.class(id).is_ok_and(ClassKind::is_physical)
        && tree.set_pose(id, cf.pos, cf.rot.to_orientation()).is_ok();
    if done {
        crate::bindings::note_move(host, id);
    }
    done
}

/// Whether `id` already is in `parent`, so that putting it there does nothing.
fn same_parent(host: &Host, id: InstanceId, parent: Option<InstanceId>) -> bool {
    let Ok(tree) = host.tree.try_borrow() else { return false };
    tree.parent(id) == Ok(parent)
        && parent != Some(tree.root())
        && tree.is_destroyed(id) == Ok(false)
        // (Without a parent it may be in an object that only stands in for
        // an instance.)
        && (parent.is_some() || !host.fast.stand_in_parents.get())
}

/// Whether a member only the class database knows already is `value`.
fn same_plain(host: &Host, id: InstanceId, key: &[u8], value: &PropertyValue) -> bool {
    let Ok(tree) = host.tree.try_borrow() else { return false };
    let Ok(class) = tree.class(id) else { return false };
    host.fast.plain_member(&tree, id, class, key).as_ref() == Some(value)
}

fn write_cframe(host: &Host, id: InstanceId, cf: CFrame) -> bool {
    if crate::parallel::active() {
        return false;
    }
    let Ok(mut tree) = host.tree.try_borrow_mut() else { return false };
    pose(host, &mut tree, id, cf)
}

/// Sets a part's `LocalTransparencyModifier`, unless a script would hear of it.
fn write_fade(host: &Host, id: InstanceId, fade: f64) -> bool {
    if crate::parallel::active() || host.fast.fade_heard.get() {
        return false;
    }
    let Ok(mut tree) = host.tree.try_borrow_mut() else { return false };
    tree.plain_class(id).is_some_and(ClassKind::is_physical)
        && tree.set_extra(id, "LocalTransparencyModifier", Some(PropertyValue::Number(fade))).is_ok()
}

/// `move_parts(parts, cframes, from)`: puts each part from number `from` on
/// at its CFrame, and says which it stopped at: the first past the end, or
/// one this can't do.
unsafe extern "C-unwind" fn move_parts(state: *mut ffi::lua_State) -> c_int {
    const HOST: c_int = ffi::lua_upvalueindex(1);
    const META: c_int = ffi::lua_upvalueindex(2);
    const CFRAME_META: c_int = ffi::lua_upvalueindex(3);
    unsafe {
        let mut i = ffi::lua_tonumber(state, 3) as ffi::lua_Integer;
        ffi::lua_settop(state, 2);
        let host = &*(ffi::lua_touserdata(state, HOST) as *const Host);
        if !crate::parallel::active()
            && ffi::lua_type(state, 1) == ffi::LUA_TTABLE
            && ffi::lua_type(state, 2) == ffi::LUA_TTABLE
            && let Ok(mut tree) = host.tree.try_borrow_mut()
        {
            loop {
                ffi::lua_rawgeti(state, 1, i);
                ffi::lua_rawgeti(state, 2, i);
                let moved = (|| {
                    let id = instance_at(state, 3, META)?;
                    let cf = cframe_at(state, 4, CFRAME_META)?;
                    pose(host, &mut tree, id, cf).then_some(())
                })();
                ffi::lua_settop(state, 2);
                if moved.is_none() {
                    break;
                }
                i += 1;
            }
        }
        ffi::lua_pushnumber(state, i as f64);
        1
    }
}

unsafe extern "C-unwind" fn new_index(state: *mut ffi::lua_State) -> c_int {
    unsafe {
        let done = match (instance(state), key(state)) {
            (Some((id, host)), Some(b"CFrame")) => {
                cframe_at(state, 3, CFRAME_META).is_some_and(|cf| write_cframe(host, id, cf))
            }
            (Some((id, host)), Some(b"LocalTransparencyModifier")) => {
                ffi::lua_type(state, 3) == ffi::LUA_TNUMBER
                    && write_fade(host, id, ffi::lua_tonumber(state, 3))
            }
            (Some((id, host)), Some(b"Parent")) => match ffi::lua_type(state, 3) {
                ffi::LUA_TNIL => same_parent(host, id, None),
                _ => instance_at(state, 3, META).is_some_and(|p| same_parent(host, id, Some(p))),
            },
            (Some((id, host)), Some(key)) => {
                write(host, id, key, |p| incoming(state, p))
                    || match ffi::lua_type(state, 3) {
                        ffi::LUA_TNUMBER => {
                            same_plain(host, id, key, &PropertyValue::Number(ffi::lua_tonumber(state, 3)))
                        }
                        ffi::LUA_TBOOLEAN => {
                            same_plain(host, id, key, &PropertyValue::Bool(ffi::lua_toboolean(state, 3) != 0))
                        }
                        _ => false,
                    }
            }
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
