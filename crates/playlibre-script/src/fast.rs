//! Instance property reads and writes answered by C functions on the
//! instance metatable, without mlua's per-call work. Anything they can't
//! answer goes on to the usual `__index` and `__newindex`.
#![allow(unsafe_code)]

use std::cell::{Cell, RefCell};
use std::ffi::{c_int, c_void};

use mlua::{Lua, ffi};
use std::rc::Rc;

use playlibre_instance::{
    CFrame, ClassKind, Color3, EnumValue, InstanceId, InstanceTree, PartShape, Property, PropertyValue,
    Rotation, StandIn, UDim, UDim2, Vec2, Vec3,
};

use crate::bindings::{Host, LuaInstance, host};
use crate::bindings::{LuaColor3, LuaEnumItem};
use crate::gui_layout::Ask;
use crate::known::{self, atom_at};
use crate::names;
use crate::types::{LuaCFrame, LuaUDim, LuaUDim2, LuaVector2};

type Kind = (ClassKind, StandIn);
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
    /// The plain properties of `reads` again, by class and the number of
    /// their name (see [`known`]).
    known: RefCell<Vec<Box<[Option<Property>]>>>,
    /// The answers of `kinds` again, by class and the number of the name.
    known_kinds: RefCell<Vec<Box<[Option<bool>]>>>,
    /// The same for the classes others stand in for, by their number.
    stand_in_kinds: RefCell<Vec<Box<[Option<bool>]>>>,
    methods: RefCell<foldhash::HashSet<usize>>,
    /// Whether anything was ever put in an object that only stands in for
    /// an instance.
    pub(crate) stand_in_parents: Cell<bool>,
    /// Members only the class database knows, by class and name, with what
    /// they start as: `None` for those the usual way has to answer.
    plain: RefCell<foldhash::HashMap<Box<[u8]>, Vec<PlainMember>>>,
    lists: RefCell<Lists>,
    /// The one handed out last, and how far a script got through it.
    walk: RefCell<Option<Walk>>,
}

type PlainMember = (Box<str>, Option<PropertyValue>);

/// From how many objects on what `GetDescendants` gave is remembered, and
/// how many objects those lists have in them at most.
const LONG_LIST: usize = 48;
const MOST_LISTED: usize = 1 << 18;

#[derive(Default)]
struct Lists {
    by_root: foldhash::HashMap<InstanceId, LongList>,
    /// How many objects they have in them.
    listed: usize,
    /// Counts up as lists are asked for.
    clock: u64,
    /// What `clock` was when old ones were last dropped.
    swept: u64,
    /// The tree's structure when outdated ones were last dropped.
    structure: u64,
}

impl Lists {
    fn tick(&mut self) -> u64 {
        self.clock += 1;
        self.clock
    }

    fn remove(&mut self, root: InstanceId) -> Option<c_int> {
        let list = self.by_root.remove(&root)?;
        self.listed -= list.ids.len();
        list.table.map(|(table, _)| table)
    }

    /// Drops the lists `keep` says no to, and gives their tables.
    fn retain(&mut self, keep: impl Fn(InstanceId, &LongList) -> bool) -> Vec<c_int> {
        let (mut tables, mut listed) = (Vec::new(), 0);
        self.by_root.retain(|root, list| {
            let kept = keep(*root, list);
            if kept {
                listed += list.ids.len();
            } else {
                tables.extend(list.table.take().map(|(table, _)| table));
            }
            kept
        });
        self.listed = listed;
        tables
    }

    /// Makes room for `more` objects by dropping lists nobody asked for in
    /// a while. A script that goes through more than fit, over and over,
    /// keeps the ones that did.
    fn make_room(&mut self, more: usize) -> (bool, Vec<c_int>) {
        let mut tables = Vec::new();
        if self.listed + more > MOST_LISTED && self.clock - self.swept > 2 * self.by_root.len() as u64 {
            let since = self.swept;
            tables = self.retain(|_, list| list.used > since);
            self.swept = self.clock;
        }
        (self.listed + more <= MOST_LISTED, tables)
    }
}

/// Lets go of the lists that something came to or went from, which would
/// keep what was destroyed from being freed.
pub(crate) fn drop_outdated_lists(lua: &Lua) {
    let host = host(lua);
    let tables = {
        let tree = host.tree.borrow();
        let mut lists = host.fast.lists.borrow_mut();
        let structure = tree.game_structure();
        if lists.structure == structure {
            return;
        }
        lists.structure = structure;
        host.fast.walk.take();
        lists.retain(|root, list| tree.watched_descendants(root) == Some(list.stamp))
    };
    if tables.is_empty() {
        return;
    }
    // SAFETY: only gives up references `push_long` made.
    let _ = unsafe {
        lua.exec_raw::<()>((), |state| {
            for table in tables {
                ffi::lua_unref(state, table);
            }
        })
    };
}

/// Everything under something, as of the tree's number for it (`stamp`):
/// scripts that look through a whole map, or each of its houses, a few times
/// a second got the same long lists, put together one object at a time, each
/// time.
struct LongList {
    stamp: u64,
    /// The clock of the [`Lists`] when it was last asked for.
    used: u64,
    ids: Rc<[InstanceId]>,
    /// The table to copy, made once the same list is asked for again, and
    /// where Luau keeps the things in it (only a hint: they may be gone).
    table: Option<(c_int, Rc<[*const c_void]>)>,
}

/// A script going through a [`LongList`], asking each thing in it whether it
/// is of some class.
struct Walk {
    ids: Rc<[InstanceId]>,
    places: Rc<[*const c_void]>,
    /// Where the thing asked about next should be.
    next: usize,
}

impl Walk {
    /// What the next things need is asked for while the script is busy with
    /// this one, so it doesn't wait for the memory of each in turn: first
    /// what tells their class, then, of those `wanted`, what is usually read
    /// next: the thing itself, its first child and that one's properties.
    #[inline]
    fn step(&mut self, tree: &InstanceTree, id: InstanceId, wanted: impl Fn(Kind) -> bool) {
        if self.ids.get(self.next) != Some(&id) {
            return;
        }
        let at = self.next;
        self.next += 1;
        let ahead = |by: usize| self.ids.get(at + by).copied();
        if let Some(next) = ahead(16) {
            fetch_ahead(self.places[at + 16]);
            fetch_ahead(tree.place_of_class(next).cast());
        }
        let ahead = |by: usize| ahead(by).filter(|&id| tree.kind(id).is_some_and(&wanted));
        if let Some(next) = ahead(12) {
            fetch_all(tree.place_of(next));
        }
        if let Some(next) = ahead(9)
            && let Ok(children) = tree.children(next)
        {
            fetch_ahead(children.as_ptr().cast());
        }
        if let Some(next) = ahead(6)
            && let Some(&child) = tree.children(next).ok().and_then(<[_]>::first)
        {
            fetch_ahead(tree.place_of_class(child).cast());
            fetch_all(tree.place_of(child));
        }
        if let Some(next) = ahead(3)
            && let Some(&child) = tree.children(next).ok().and_then(<[_]>::first)
        {
            fetch_ahead(tree.place_of_values(child).cast());
        }
    }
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
        if class != ClassKind::Other
            && !WORKED_OUT.contains(&key.as_bytes())
            && let Some(atom) = known::atom_of(key.as_bytes())
        {
            Self::note_known(&self.known, class as usize, atom, property);
        }
    }

    fn note_known<T: Copy>(list: &RefCell<Vec<Box<[Option<T>]>>>, i: usize, atom: usize, value: T) {
        let mut list = list.borrow_mut();
        if list.len() <= i {
            list.resize_with(i + 1, Default::default);
        }
        if list[i].is_empty() {
            list[i] = vec![None; known::count()].into();
        }
        list[i][atom] = Some(value);
    }

    fn known<T: Copy>(list: &RefCell<Vec<Box<[Option<T>]>>>, i: usize, atom: usize) -> Option<T> {
        *list.borrow().get(i)?.get(atom)?
    }

    /// What [`kind_is_a`](Self::kind_is_a) said before.
    #[inline]
    fn answer(&self, (class, stands_in): Kind, atom: usize) -> Option<bool> {
        match stands_in {
            StandIn::NONE => Self::known(&self.known_kinds, class as usize, atom),
            _ => Self::known(&self.stand_in_kinds, stands_in.number(), atom),
        }
    }

    /// Whether something of `kind` is a `name`, a class or family name whose
    /// number is `atom` if it has one.
    #[inline]
    fn kind_is_a(&self, (class, stands_in): Kind, atom: Option<usize>, name: &[u8]) -> Option<bool> {
        let (answers, i) = match stands_in {
            StandIn::NONE => (&self.known_kinds, class as usize),
            _ => (&self.stand_in_kinds, stands_in.number()),
        };
        if let Some(atom) = atom
            && let Some(answer) = Self::known(answers, i, atom)
        {
            return Some(answer);
        }
        let answer = match stands_in.name() {
            None => self.is_a(class, name)?,
            // (As itself, which only a file says: worked out the long way.)
            Some(own) if own == names::class_name(class) => return None,
            Some(own) => {
                name == b"Instance" || crate::reflection::class_is_a(own, std::str::from_utf8(name).ok()?)
            }
        };
        if let Some(atom) = atom {
            Self::note_known(answers, i, atom, answer);
        }
        Some(answer)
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
    let probe = lua.create_numbered_userdata(LuaInstance(InstanceId::from_bits(0)), 0)?;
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
            lua_setquickindex(state, 4, 2, host, quick_index);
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

/// The instance a userdata stands for: they are all made with its number.
#[inline(always)]
unsafe fn instance_in(data: *const c_void) -> InstanceId {
    InstanceId::from_bits(unsafe { mlua::userdata::userdata_number::<LuaInstance>(data) })
}

unsafe fn instance_at(state: *mut ffi::lua_State, at: c_int, meta: c_int) -> Option<InstanceId> {
    unsafe {
        if !std::ptr::eq(ffi::lua_getmetatablepointer(state, at), ffi::lua_touserdata(state, meta)) {
            return None;
        }
        Some(instance_in(ffi::lua_touserdata(state, at)))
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

/// Where an attachment is, unless it is a bone.
fn world_position(tree: &InstanceTree, id: InstanceId, class: ClassKind) -> Option<Vec3> {
    if class != ClassKind::Attachment || playlibre_instance::skin::is_bone(tree, id) {
        return None;
    }
    let offset = tree.get_vec3(id, Property::Position).unwrap_or_default();
    let part = tree.parent(id).ok()?.filter(|p| tree.class(*p).is_ok_and(ClassKind::is_physical));
    match part {
        Some(part) => Some(cframe_of(tree, part)?.point_to_world(offset)),
        None => Some(offset),
    }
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
            Some(Read::Vector(crate::world::velocity_in(host, tree, id)))
        }
        b"AssemblyAngularVelocity" if class.is_physical() => {
            Some(Read::Vector(crate::world::spin_in(host, tree, id)))
        }
        b"WorldPosition"
            if class == ClassKind::Attachment && !playlibre_instance::skin::is_bone(tree, id) =>
        {
            world_position(tree, id, class).map(Read::Vector)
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
        return tree.kind(id).map(|kind| Read::Static(kind_name(kind)));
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

/// Names [`read`] answers before it looks for a property.
const WORKED_OUT: [&[u8]; 9] = [
    b"Name",
    b"Parent",
    b"ClassName",
    b"CurrentCamera",
    b"ViewportSize",
    b"CFrame",
    b"AbsoluteSize",
    b"AbsolutePosition",
    b"LocalTransparencyModifier",
];

/// The class's name, as scripts see it.
fn kind_name((class, stands_in): Kind) -> &'static str {
    stands_in.name().unwrap_or_else(|| names::class_name(class))
}

/// [`read`] for the properties read most, found by the number of their name.
#[inline]
fn read_known(host: &Host, id: InstanceId, atom: usize) -> Option<Read> {
    let tree = host.tree.try_borrow().ok()?;
    let kind = tree.kind(id)?;
    let class = kind.0;
    match atom {
        known::NAME => return Some(Read::Text(Text::from_slice(tree.name(id).ok()?.as_bytes()))),
        known::PARENT => return tree.parent(id).ok()?.map(Read::Instance),
        known::CLASS_NAME => return Some(Read::Static(kind_name(kind))),
        known::CFRAME if class.is_physical() && crate::bindings::has_cframe(class) => {
            return cframe_of(&tree, id).map(Read::CFrame);
        }
        _ => {}
    }
    let property = Members::known(&host.fast.known, class as usize, atom)?;
    Some(match tree.value(id, property)? {
        PropertyValue::Bool(b) => Read::Bool(*b),
        PropertyValue::Number(n) => Read::Number(*n),
        PropertyValue::Vec3(v) => Read::Vector(*v),
        PropertyValue::String(s) => Read::Text(Text::from_slice(s.as_bytes())),
        PropertyValue::Ref(Some(r)) => Read::Instance(*r),
        PropertyValue::Ref(None) => Read::Nil,
        PropertyValue::Color3(c) => Read::Color3(*c),
        PropertyValue::Vec2(v) => Read::Vector2(*v),
        PropertyValue::UDim2(u) => Read::UDim2(*u),
        PropertyValue::UDim(u) => Read::UDim(*u),
        PropertyValue::Enum(e) => Read::Enum(*e),
    })
}

/// What Luau asks for before it calls [`index`] (see `lua_setquickindex` in
/// vendor/luau0-src).
#[repr(C)]
struct Quick {
    number: f64,
    text: *const u8,
    len: usize,
    vector: [f32; 3],
}

const QUICK_NONE: c_int = 0;
const QUICK_NIL: c_int = 1;
const QUICK_BOOL: c_int = 2;
const QUICK_NUMBER: c_int = 3;
const QUICK_VECTOR: c_int = 4;
const QUICK_TEXT: c_int = 5;
const QUICK_INSTANCE: c_int = 6;

type QuickIndex = unsafe extern "C-unwind" fn(*const c_void, *const c_void, c_int, *mut Quick) -> c_int;

unsafe extern "C-unwind" {
    fn lua_setquickindex(
        state: *mut ffi::lua_State,
        metatable: c_int,
        cache: c_int,
        data: *const c_void,
        index: QuickIndex,
    );
}

/// The properties of [`read_known`] that need no userdata made for them.
/// Text stays in the tree: Luau copies it before anything can change it.
unsafe extern "C-unwind" fn quick_index(
    host: *const c_void,
    data: *const c_void,
    atom: c_int,
    out: *mut Quick,
) -> c_int {
    let (host, id, out) = unsafe { (&*host.cast::<Host>(), instance_in(data), &mut *out) };
    let atom = atom as usize;
    let Ok(tree) = host.tree.try_borrow() else { return QUICK_NONE };
    let Some(kind) = tree.kind(id) else { return QUICK_NONE };
    let mut text = |text: &str| {
        (out.text, out.len) = (text.as_ptr(), text.len());
        QUICK_TEXT
    };
    match atom {
        known::NAME => return tree.name(id).map_or(QUICK_NONE, text),
        known::PARENT => {
            let Ok(Some(parent)) = tree.parent(id) else { return QUICK_NONE };
            out.number = parent.to_bits() as f64;
            return QUICK_INSTANCE;
        }
        known::CLASS_NAME => return text(kind_name(kind)),
        known::CFRAME => return QUICK_NONE,
        known::WORLD_POSITION => {
            let Some(at) = world_position(&tree, id, kind.0) else { return QUICK_NONE };
            out.vector = [at.x, at.y, at.z];
            return QUICK_VECTOR;
        }
        _ => {}
    }
    let value = Members::known(&host.fast.known, kind.0 as usize, atom).and_then(|p| tree.value(id, p));
    match value {
        Some(PropertyValue::Bool(b)) => {
            out.number = f64::from(*b);
            QUICK_BOOL
        }
        Some(PropertyValue::Number(n)) => {
            out.number = *n;
            QUICK_NUMBER
        }
        Some(PropertyValue::Vec3(v)) => {
            out.vector = [v.x, v.y, v.z];
            QUICK_VECTOR
        }
        Some(PropertyValue::String(s)) => text(s),
        Some(PropertyValue::Ref(Some(r))) => {
            out.number = r.to_bits() as f64;
            QUICK_INSTANCE
        }
        Some(PropertyValue::Ref(None)) => QUICK_NIL,
        _ => QUICK_NONE,
    }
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
                let found = ffi::lua_rawgeti(state, -1, crate::bindings::enum_key(item) as ffi::lua_Integer);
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
        if let Some(atom) = atom_at(state, 2)
            && let Some((id, host)) = instance(state)
            && let Some(value) = read_known(host, id, atom)
            && push_with(state, value, TYPES)
        {
            return 1;
        }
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
            let tree = host.tree.try_borrow().ok()?;
            let kind = tree.kind(id)?;
            let atom = atom_at(state, 2);
            if let Some(atom) = atom
                && let Some(walk) = &mut *host.fast.walk.borrow_mut()
            {
                walk.step(&tree, id, |kind| host.fast.answer(kind, atom) == Some(true));
            }
            host.fast.kind_is_a(kind, atom, name)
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
    test: impl Fn(&Host, Kind, Option<usize>, &[u8]) -> Option<bool>,
) -> Option<Option<InstanceId>> {
    unsafe {
        let (id, host) = method_self(state)?;
        let name = text_at(state, 2)?;
        let atom = atom_at(state, 2);
        let tree = host.tree.try_borrow().ok()?;
        for &child in tree.children(id).ok()? {
            if test(host, tree.kind(child)?, atom, name)? {
                return Some(Some(child));
            }
        }
        Some(None)
    }
}

unsafe extern "C-unwind" fn find_first_child_of_class(state: *mut ffi::lua_State) -> c_int {
    unsafe {
        let found = first_child(state, |_, kind, _, name| Some(kind_name(kind).as_bytes() == name));
        push_found(state, found)
    }
}

unsafe extern "C-unwind" fn find_first_child_which_is_a(state: *mut ffi::lua_State) -> c_int {
    unsafe {
        if ffi::lua_toboolean(state, 3) != 0 {
            return original(state);
        }
        let found = first_child(state, |host, kind, atom, name| host.fast.kind_is_a(kind, atom, name));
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
                if kind_name(tree.kind(id)?).as_bytes() == name {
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
                mlua::userdata::push_numbered_userdata(state, LuaInstance(*id), id.to_bits(), meta);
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

/// Asks for the memory at `at` ahead of its use, so that going through a long
/// list of objects doesn't wait for each of them in turn.
#[inline(always)]
fn fetch_ahead(at: *const c_void) {
    #[cfg(target_arch = "x86_64")]
    // SAFETY: a hint to the processor: it reads nothing, whatever the address.
    unsafe {
        std::arch::x86_64::_mm_prefetch::<{ std::arch::x86_64::_MM_HINT_T0 }>(at.cast());
    }
    #[cfg(target_arch = "aarch64")]
    // SAFETY: the same.
    unsafe {
        std::arch::asm!("prfm pldl1keep, [{}]", in(reg) at, options(nostack, preserves_flags, readonly));
    }
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    let _ = at;
}

#[inline(always)]
fn fetch_all(place: std::ops::Range<*const u8>) {
    for line in (0..place.end as usize - place.start as usize).step_by(64) {
        fetch_ahead(place.start.wrapping_add(line).cast());
    }
}

/// Leaves a copy of the remembered list of everything under `root` on the
/// stack, if nothing under it came, went or moved to another parent since.
unsafe fn push_remembered(state: *mut ffi::lua_State, host: &Host, root: InstanceId, stamp: u64) -> bool {
    unsafe {
        let table = {
            let mut lists = host.fast.lists.borrow_mut();
            let used = lists.tick();
            let Some(list) = lists.by_root.get_mut(&root).filter(|l| l.stamp == stamp) else { return false };
            list.used = used;
            let Some((table, places)) = &list.table else { return false };
            let walk = Walk { ids: list.ids.clone(), places: places.clone(), next: 0 };
            *host.fast.walk.borrow_mut() = Some(walk);
            *table
        };
        ffi::luaL_checkstack(state, 2, std::ptr::null());
        ffi::lua_rawgeti(state, ffi::LUA_REGISTRYINDEX, table.into());
        ffi::lua_clonetable(state, -1);
        true
    }
}

/// Puts together the list of everything under `root` and remembers it, when
/// it is a long one: the second time it is the same, as a table to copy.
/// `Err` has the list if it isn't on the stack.
unsafe fn push_long(
    state: *mut ffi::lua_State,
    host: &Host,
    root: InstanceId,
    stamp: u64,
    ids: Vec<InstanceId>,
) -> Result<(), Vec<InstanceId>> {
    unsafe {
        let mut lists = host.fast.lists.borrow_mut();
        if let Some(list) = lists.by_root.get_mut(&root)
            && *list.ids == *ids
        {
            list.stamp = stamp;
            let known = list.table.is_some();
            drop(lists);
            if !known {
                push_list(state, &ids);
                let places = (1..=ids.len() as ffi::lua_Integer).map(|i| {
                    ffi::lua_rawgeti(state, -1, i);
                    let place = ffi::lua_touserdata(state, -1).cast_const();
                    ffi::lua_pop(state, 1);
                    place
                });
                let places = places.collect();
                let table = ffi::lua_ref(state, -1);
                ffi::lua_pop(state, 1);
                if let Some(list) = host.fast.lists.borrow_mut().by_root.get_mut(&root) {
                    list.table = Some((table, places));
                }
            }
            return if push_remembered(state, host, root, stamp) { Ok(()) } else { Err(ids) };
        }
        let old = lists.remove(root);
        let (fits, dropped) = lists.make_room(ids.len());
        if fits {
            let used = lists.tick();
            lists.listed += ids.len();
            lists.by_root.insert(root, LongList { stamp, used, ids: ids.as_slice().into(), table: None });
        }
        drop(lists);
        for table in old.into_iter().chain(dropped) {
            ffi::lua_unref(state, table);
        }
        Err(ids)
    }
}

unsafe extern "C-unwind" fn get_descendants(state: *mut ffi::lua_State) -> c_int {
    unsafe {
        let Some((id, host)) = method_self(state) else { return original(state) };
        let stamp = host.tree.try_borrow().ok().and_then(|tree| tree.watched_descendants(id));
        if stamp.is_some_and(|stamp| push_remembered(state, host, id, stamp)) {
            return 1;
        }
        let ids = (|| {
            let tree = host.tree.try_borrow().ok()?;
            // The workspace's list is kept by the tree between changes, and
            // one that long is filled faster from Luau.
            if id == tree.workspace() {
                return None;
            }
            let ids = tree.descendants(id).ok()?;
            let stamp = (ids.len() >= LONG_LIST).then(|| tree.watch_descendants(id));
            Some((ids, stamp))
        })();
        let Some((ids, stamp)) = ids else { return original(state) };
        let left = match stamp {
            Some(stamp) => push_long(state, host, id, stamp, ids),
            None => Err(ids),
        };
        if let Err(ids) = left {
            push_list(state, &ids);
        }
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
