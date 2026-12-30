//! Services and instance members beyond the core tree: player input, saved
//! data, the clean-up service, raycasts, and remote and bindable events.

use std::collections::BTreeMap;

use mlua::{
    AnyUserData, Lua, MetaMethod, MultiValue, Table, UserData, UserDataFields, UserDataMethods, Value,
    Variadic,
};
use playlibre_instance::{
    ClassKind, EnumKind, EnumValue, InstanceId, KeyCode, Property, RaycastFilterType, UserInputType, Vec3,
    geometry,
    shape_cast::{self, Solid},
};

use crate::bindings::{
    Host, LuaInstance, LuaVector3, Signal, SignalKind, as_enum, as_instance, as_vector3, enum_item, fire,
    host, push_instance, require_class, take_errors,
};
use crate::names::{self, data_store, debris, methods, raycast, services, user_input};
use crate::{InputChange, ScriptError, UserInput};

/// Saved data: store name, then key, then value.
pub(crate) type DataStores = BTreeMap<String, BTreeMap<String, serde_json::Value>>;

fn runtime_err(message: impl Into<String>) -> mlua::Error {
    mlua::Error::runtime(message.into())
}

/// The service userdata for `name`, if it is one of the services in this module.
pub(crate) fn get_service(lua: &Lua, name: &str) -> mlua::Result<Option<Value>> {
    Ok(Some(Value::UserData(match name {
        services::USER_INPUT_SERVICE => lua.create_userdata(UserInputService)?,
        services::DATA_STORE_SERVICE => lua.create_userdata(DataStoreService)?,
        services::DEBRIS => lua.create_userdata(Debris)?,
        services::COLLECTION_SERVICE => lua.create_userdata(crate::items::CollectionService)?,
        _ => return Ok(None),
    })))
}

pub(crate) fn install(lua: &Lua) -> mlua::Result<()> {
    let lib = lua.create_table()?;
    lib.set(names::constructors::NEW, lua.create_function(|_, ()| Ok(RaycastParams::default()))?)?;
    lib.set_readonly(true);
    lua.globals().set(names::globals::RAYCAST_PARAMS, lib)?;
    let lib = lua.create_table()?;
    lib.set(names::constructors::NEW, lua.create_function(|_, ()| Ok(OverlapParams::default()))?)?;
    lib.set_readonly(true);
    lua.globals().set(names::globals::OVERLAP_PARAMS, lib)
}

// ---------------------------------------------------------------------------
// Input
// ---------------------------------------------------------------------------

struct UserInputService;

impl UserData for UserInputService {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        fields.add_meta_field(mlua::MetaMethod::Type, crate::names::INSTANCE_TYPE_NAME);
        use names::events::*;
        fields.add_field_method_get(INPUT_BEGAN, |_, _| Ok(Signal(SignalKind::InputBegan)));
        fields.add_field_method_get(INPUT_ENDED, |_, _| Ok(Signal(SignalKind::InputEnded)));
        fields.add_field_method_get(user_input::TOUCH_ENABLED, |lua, _| {
            Ok(host(lua).world.borrow().devices.touch)
        });
        fields.add_field_method_get(user_input::GAMEPAD_ENABLED, |lua, _| {
            Ok(host(lua).world.borrow().devices.gamepad)
        });
        fields.add_field_method_get(user_input::KEYBOARD_ENABLED, |lua, _| {
            Ok(host(lua).world.borrow().devices.keyboard)
        });
        fields.add_field_method_get(user_input::MOUSE_ENABLED, |lua, _| {
            Ok(host(lua).world.borrow().devices.mouse)
        });
    }

    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method(user_input::IS_KEY_DOWN, |lua, _, key: Value| {
            let Some(EnumValue::KeyCode(key)) = as_enum(EnumKind::KeyCode, &key) else {
                return Err(runtime_err("IsKeyDown expects a KeyCode"));
            };
            Ok(host(lua).inputs_down.borrow().contains(&UserInput::Key(key)))
        });
        methods.add_method(user_input::IS_MOUSE_BUTTON_PRESSED, |lua, _, button: Value| {
            let input = match as_enum(EnumKind::UserInputType, &button) {
                Some(EnumValue::UserInputType(UserInputType::MouseButton1)) => UserInput::MouseButton1,
                Some(EnumValue::UserInputType(UserInputType::MouseButton2)) => UserInput::MouseButton2,
                Some(EnumValue::UserInputType(UserInputType::MouseButton3)) => UserInput::MouseButton3,
                _ => return Ok(false),
            };
            Ok(host(lua).inputs_down.borrow().contains(&input))
        });
        // What is held down right now, as input objects.
        for (name, keys) in
            [(user_input::GET_KEYS_PRESSED, true), (user_input::GET_MOUSE_BUTTONS_PRESSED, false)]
        {
            methods.add_method(name, move |lua, _, ()| {
                let mut held: Vec<UserInput> = host(lua)
                    .inputs_down
                    .borrow()
                    .iter()
                    .copied()
                    .filter(|i| match i {
                        UserInput::Key(_) => keys,
                        UserInput::Pad(_) => false,
                        _ => !keys,
                    })
                    .collect();
                held.sort_by_key(|i| format!("{i:?}"));
                let list = lua.create_table()?;
                for input in held {
                    list.push(lua.create_userdata(InputObject(input, true))?)?;
                }
                Ok(list)
            });
        }
        methods.add_method(user_input::GET_MOUSE_DELTA, |lua, _, ()| {
            let (dx, dy) = host(lua).mouse_delta.get();
            Ok(crate::types::LuaVector2(playlibre_instance::Vec2::new(dx, dy)))
        });
        methods.add_method(user_input::IS_GAMEPAD_BUTTON_DOWN, |lua, _, (pad, key): (Value, Value)| {
            let Some(EnumValue::KeyCode(key)) = as_enum(EnumKind::KeyCode, &key) else {
                return Ok(false);
            };
            Ok(is_pad(lua, &pad) && host(lua).inputs_down.borrow().contains(&UserInput::Pad(key)))
        });
        methods.add_method(user_input::GET_GAMEPAD_CONNECTED, |lua, _, pad: Value| Ok(is_pad(lua, &pad)));
        methods.add_method(user_input::IS_NAVIGATION_GAMEPAD, |lua, _, pad: Value| Ok(is_pad(lua, &pad)));
        for name in [user_input::GET_CONNECTED_GAMEPADS, user_input::GET_NAVIGATION_GAMEPADS] {
            methods.add_method(name, |lua, _, ()| {
                let list = lua.create_table()?;
                if host(lua).world.borrow().devices.gamepad {
                    list.push(enum_item(lua, EnumValue::UserInputType(UserInputType::Gamepad1))?)?;
                }
                Ok(list)
            });
        }
        methods.add_method(user_input::GET_SUPPORTED_GAMEPAD_KEY_CODES, |lua, _, pad: Value| {
            let list = lua.create_table()?;
            if is_pad(lua, &pad) {
                for key in KeyCode::ALL.iter().filter(|k| k.is_gamepad()) {
                    list.push(enum_item(lua, EnumValue::KeyCode(*key))?)?;
                }
            }
            Ok(list)
        });
        methods.add_method(user_input::GAMEPAD_SUPPORTS, |lua, _, (pad, key): (Value, Value)| {
            let pad_key =
                matches!(as_enum(EnumKind::KeyCode, &key), Some(EnumValue::KeyCode(k)) if k.is_gamepad());
            Ok(pad_key && is_pad(lua, &pad))
        });
        methods.add_method(user_input::GET_GAMEPAD_STATE, |lua, _, pad: Value| {
            let list = lua.create_table()?;
            if !is_pad(lua, &pad) {
                return Ok(list);
            }
            for key in KeyCode::ALL.iter().copied().filter(|k| k.is_gamepad()) {
                if matches!(key, KeyCode::Thumbstick1 | KeyCode::Thumbstick2) {
                    let position = host(lua).world.borrow().pad_axes.get(&key).copied().unwrap_or_default();
                    let delta = playlibre_instance::Vec3::ZERO;
                    list.push(ChangedInput(InputChange::Pad { key, position, delta }))?;
                } else {
                    let down = host(lua).inputs_down.borrow().contains(&UserInput::Pad(key));
                    list.push(InputObject(UserInput::Pad(key), down))?;
                }
            }
            Ok(list)
        });
        methods.add_method(user_input::GET_LAST_INPUT_TYPE, |lua, _, ()| {
            let last = host(lua).world.borrow().devices.last;
            enum_item(lua, EnumValue::UserInputType(last))
        });
        methods.add_method(user_input::GET_MOUSE_LOCATION, |lua, _, ()| {
            let (x, y) = local_player(lua).map_or((0.0, 0.0), |_| host(lua).mouse_at.get());
            Ok(crate::types::LuaVector2(playlibre_instance::Vec2::new(x, y)))
        });
        crate::lenient::add_service_members(methods, services::USER_INPUT_SERVICE);
    }
}

/// Whether `pad` names the plugged-in controller.
fn is_pad(lua: &Lua, pad: &Value) -> bool {
    as_enum(EnumKind::UserInputType, pad) == Some(EnumValue::UserInputType(UserInputType::Gamepad1))
        && host(lua).world.borrow().devices.gamepad
}

/// Keeps an error the lenient layer raised, for the input service.
pub(crate) fn report(lua: &Lua, result: mlua::Result<()>) {
    if let Err(err) = result {
        host(lua)
            .errors
            .borrow_mut()
            .push(ScriptError { script: services::USER_INPUT_SERVICE.to_owned(), message: err.to_string() });
    }
}

/// What an input event passes to scripts.
/// A key or button, and whether it just went down.
pub(crate) struct InputObject(pub UserInput, pub bool);

impl UserData for InputObject {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        fields.add_field_method_get(user_input::KEY_CODE, |lua, this| {
            let key = match this.0 {
                UserInput::Key(k) | UserInput::Pad(k) => k,
                _ => KeyCode::Unknown,
            };
            enum_item(lua, EnumValue::KeyCode(key))
        });
        fields.add_field_method_get(names::compat::USER_INPUT_STATE, |lua, this| {
            crate::compat::input_state(lua, this.1)
        });
        fields.add_field_method_get(user_input::USER_INPUT_TYPE, |lua, this| {
            let kind = match this.0 {
                UserInput::Key(_) => UserInputType::Keyboard,
                UserInput::MouseButton1 => UserInputType::MouseButton1,
                UserInput::MouseButton2 => UserInputType::MouseButton2,
                UserInput::MouseButton3 => UserInputType::MouseButton3,
                UserInput::Pad(_) => UserInputType::Gamepad1,
            };
            enum_item(lua, EnumValue::UserInputType(kind))
        });
        fields.add_field_method_get(user_input::POSITION, |lua, this| {
            let at = match this.0 {
                UserInput::Key(_) => None,
                UserInput::Pad(k) => {
                    let at = host(lua).world.borrow().pad_axes.get(&k).copied();
                    return Ok(LuaVector3(at.unwrap_or(playlibre_instance::Vec3::new(
                        0.0,
                        0.0,
                        this.1 as u8 as f32,
                    ))));
                }
                _ => host(lua).mouse.get(),
            };
            Ok(LuaVector3(at.map_or(playlibre_instance::Vec3::ZERO, |m| m.gui_point(0.0))))
        });
        fields.add_field_method_get(user_input::DELTA, |_, _| Ok(LuaVector3(playlibre_instance::Vec3::ZERO)));
        fields.add_meta_field(MetaMethod::Type, "Instance");
    }
}

/// What `InputChanged` passes to scripts when the mouse moves or its wheel
/// turns. Its position's Z is the wheel's direction (1 forward, -1 back), as
/// documented, and its delta how far the mouse moved.
pub(crate) struct ChangedInput(pub InputChange);

impl ChangedInput {
    pub(crate) fn kind(&self) -> UserInputType {
        match self.0 {
            InputChange::Movement { .. } => UserInputType::MouseMovement,
            InputChange::Wheel(_) => UserInputType::MouseWheel,
            InputChange::Pad { .. } => UserInputType::Gamepad1,
        }
    }
}

impl UserData for ChangedInput {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        fields.add_field_method_get(user_input::KEY_CODE, |lua, this| {
            let key = match this.0 {
                InputChange::Pad { key, .. } => key,
                _ => KeyCode::Unknown,
            };
            enum_item(lua, EnumValue::KeyCode(key))
        });
        fields.add_field_method_get(names::compat::USER_INPUT_STATE, |lua, _| {
            enum_item(lua, EnumValue::UserInputState(playlibre_instance::UserInputState::Change))
        });
        fields.add_field_method_get(user_input::USER_INPUT_TYPE, |lua, this| {
            enum_item(lua, EnumValue::UserInputType(this.kind()))
        });
        fields.add_field_method_get(user_input::POSITION, |lua, this| {
            if let InputChange::Pad { position, .. } = this.0 {
                return Ok(LuaVector3(position));
            }
            let z = match this.0 {
                InputChange::Wheel(notches) => notches.signum(),
                _ => 0.0,
            };
            Ok(LuaVector3(
                host(lua).mouse.get().map_or(playlibre_instance::Vec3::new(0.0, 0.0, z), |m| m.gui_point(z)),
            ))
        });
        fields.add_field_method_get(user_input::DELTA, |_, this| {
            let (dx, dy) = match this.0 {
                InputChange::Movement { dx, dy } => (dx, dy),
                InputChange::Pad { delta, .. } => return Ok(LuaVector3(delta)),
                InputChange::Wheel(_) => (0.0, 0.0),
            };
            Ok(LuaVector3(playlibre_instance::Vec3::new(dx, dy, 0.0)))
        });
        fields.add_meta_field(MetaMethod::Type, "Instance");
    }
}

/// The mouse moved or its wheel turned: the input service's
/// `InputChanged`, actions bound to `MouseMovement` or `MouseWheel` (with
/// the state `Change`), and the mouse's `Move`, `WheelForward` and
/// `WheelBackward`.
pub(crate) fn input_changed(lua: &Lua, change: InputChange, processed: bool) -> Vec<ScriptError> {
    match change {
        InputChange::Movement { dx, dy } => host(lua).mouse_delta.set((dx, dy)),
        InputChange::Pad { key, position, .. } => {
            host(lua).world.borrow_mut().pad_axes.insert(key, position);
        }
        InputChange::Wheel(_) => {}
    }
    let report = |script: &str, result: mlua::Result<()>| {
        if let Err(err) = result {
            host(lua)
                .errors
                .borrow_mut()
                .push(ScriptError { script: script.to_owned(), message: err.to_string() });
        }
    };
    let object = lua.create_userdata(ChangedInput(change)).map(Value::UserData);
    if !processed {
        report("InputAction", object.clone().and_then(|o| crate::lenient::input_action_changed(lua, &o)));
    }
    report(
        services::USER_INPUT_SERVICE,
        object.clone().and_then(|o| {
            crate::lenient::fire_service_event(
                lua,
                services::USER_INPUT_SERVICE,
                names::events::INPUT_CHANGED,
                (o, processed),
            )
        }),
    );
    if !processed {
        let (wanted, device) = match change {
            InputChange::Movement { .. } => (EnumValue::UserInputType(UserInputType::MouseMovement), None),
            InputChange::Wheel(_) => (EnumValue::UserInputType(UserInputType::MouseWheel), None),
            InputChange::Pad { key, .. } => {
                (EnumValue::KeyCode(key), Some(EnumValue::UserInputType(UserInputType::Gamepad1)))
            }
        };
        report(
            names::compat::CONTEXT_ACTION_SERVICE,
            object.and_then(|o| crate::compat::action_changed(lua, wanted, device, &o)),
        );
    }
    let mouse_event = match change {
        InputChange::Movement { .. } => Some("Move"),
        InputChange::Wheel(n) if n > 0.0 && !processed => Some("WheelForward"),
        InputChange::Wheel(n) if n < 0.0 && !processed => Some("WheelBackward"),
        InputChange::Wheel(_) | InputChange::Pad { .. } => None,
    };
    if let Some(key) = mouse_event {
        report(
            names::mouse::TYPE_NAME,
            crate::lenient::fire_service_event(lua, names::mouse::TYPE_NAME, key, ()),
        );
    }
    take_errors(lua)
}

/// A key or button went down (`began`) or came up. `processed` is true when
/// the editor's or game's own UI used it, such as a click on a GUI button.
pub(crate) fn input(lua: &Lua, input: UserInput, began: bool, processed: bool) -> Vec<ScriptError> {
    {
        let host = host(lua);
        let mut down = host.inputs_down.borrow_mut();
        if began {
            down.insert(input);
        } else {
            down.remove(&input);
        }
    }
    let signal = if began { SignalKind::InputBegan } else { SignalKind::InputEnded };
    fire(lua, signal, || {
        let object = Value::UserData(lua.create_userdata(InputObject(input, began))?);
        Ok([object, Value::Boolean(processed)].into_iter().collect())
    });
    if !processed {
        let object = lua.create_userdata(InputObject(input, began)).map(Value::UserData);
        if let Err(err) = object.and_then(|o| crate::compat::action_input(lua, input, began, &o)) {
            host(lua).errors.borrow_mut().push(ScriptError {
                script: names::compat::CONTEXT_ACTION_SERVICE.to_owned(),
                message: err.to_string(),
            });
        }
    }
    let object = lua.create_userdata(InputObject(input, began)).map(Value::UserData);
    if let Err(err) = object.and_then(|o| crate::lenient::input_action_input(lua, &o, began, processed)) {
        host(lua)
            .errors
            .borrow_mut()
            .push(ScriptError { script: "InputAction".to_owned(), message: err.to_string() });
    }
    if input == UserInput::MouseButton1 && !processed {
        crate::items::mouse_button(lua, began);
    }
    if input == UserInput::Pad(KeyCode::ButtonR2) && !processed {
        crate::items::pad_trigger(lua, began);
    }
    // The mouse has no event for the middle button, as documented.
    if input == UserInput::MouseButton2 && !processed {
        let key = if began { "Button2Down" } else { "Button2Up" };
        if let Err(err) = crate::lenient::fire_service_event(lua, names::mouse::TYPE_NAME, key, ()) {
            host(lua)
                .errors
                .borrow_mut()
                .push(ScriptError { script: names::mouse::TYPE_NAME.to_owned(), message: err.to_string() });
        }
    }
    if let UserInput::Key(key) = input
        && !processed
    {
        crate::items::mouse_key(lua, key, began);
    }
    take_errors(lua)
}

// ---------------------------------------------------------------------------
// Saved data
// ---------------------------------------------------------------------------

struct DataStoreService;

impl UserData for DataStoreService {
    fn add_fields<F: mlua::UserDataFields<Self>>(fields: &mut F) {
        fields.add_meta_field(mlua::MetaMethod::Type, crate::names::INSTANCE_TYPE_NAME);
    }

    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method(
            data_store::GET_DATA_STORE,
            |_, _, (name, scope, _options): (String, Option<String>, Value)| {
                check_name("data store name", &name)?;
                let scope = scope.unwrap_or_else(|| data_store::GLOBAL_SCOPE.to_owned());
                check_name("scope", &scope)?;
                Ok(DataStore(store_key(&name, &scope)))
            },
        );
        crate::lenient::add_service_members(methods, services::DATA_STORE_SERVICE);
    }
}

/// Where a store's keys are saved. The global scope keeps the plain name, so
/// data saved before scopes were told apart still loads.
pub(crate) fn store_key(name: &str, scope: &str) -> String {
    if scope == data_store::GLOBAL_SCOPE { name.to_owned() } else { format!("{name}\u{1f}{scope}") }
}

struct DataStore(String);

fn check_name(what: &str, name: &str) -> mlua::Result<()> {
    if name.is_empty() || name.len() > data_store::MAX_NAME_LEN {
        return Err(runtime_err(format!("a {what} must be 1 to {} characters", data_store::MAX_NAME_LEN)));
    }
    Ok(())
}

/// One saved version of a key.
#[derive(Debug, Clone)]
pub(crate) struct KeyVersion {
    id: String,
    /// When it was written, in milliseconds since 1970.
    time: f64,
    /// `None` for the version that removed the key.
    value: Option<serde_json::Value>,
}

/// What is kept about a key besides its value.
#[derive(Debug, Clone, Default)]
pub(crate) struct KeyInfo {
    created: f64,
    user_ids: Vec<f64>,
    metadata: serde_json::Map<String, serde_json::Value>,
    /// Oldest first, at most [`data_store::KEPT_VERSIONS`].
    versions: Vec<KeyVersion>,
}

/// Key information by store and key. It lasts for the session: values are
/// saved, but their history isn't.
pub(crate) type KeyInfos = std::collections::HashMap<(String, String), KeyInfo>;

fn now_ms() -> f64 {
    web_time::SystemTime::now()
        .duration_since(web_time::UNIX_EPOCH)
        .map(|d| d.as_millis() as f64)
        .unwrap_or(0.0)
}

/// A new version name, always later than the last one handed out.
fn next_version() -> String {
    static LAST: std::sync::Mutex<u128> = std::sync::Mutex::new(0);
    let micros =
        web_time::SystemTime::now().duration_since(web_time::UNIX_EPOCH).map(|d| d.as_micros()).unwrap_or(0);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    let n = micros.max(*last + 1);
    *last = n;
    format!("{n:016X}.0000000001.0001")
}

/// `DataStoreKeyInfo`: a key's version, times, user ids and metadata.
#[derive(Clone)]
struct LuaKeyInfo {
    version: String,
    created: f64,
    updated: f64,
    user_ids: Vec<f64>,
    metadata: serde_json::Map<String, serde_json::Value>,
}

impl LuaKeyInfo {
    fn of(info: &KeyInfo, version: &KeyVersion) -> LuaKeyInfo {
        LuaKeyInfo {
            version: version.id.clone(),
            created: info.created,
            updated: version.time,
            user_ids: info.user_ids.clone(),
            metadata: info.metadata.clone(),
        }
    }
}

impl UserData for LuaKeyInfo {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        fields.add_field_method_get("Version", |_, this| Ok(this.version.clone()));
        fields.add_field_method_get("CreatedTime", |_, this| Ok(this.created));
        fields.add_field_method_get("UpdatedTime", |_, this| Ok(this.updated));
        fields.add_field_method_get("ClassName", |_, _| Ok(data_store::KEY_INFO));
        fields.add_meta_field(MetaMethod::Type, "Instance");
    }

    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("GetUserIds", |_, this, ()| Ok(this.user_ids.clone()));
        methods.add_method("GetMetadata", |lua, this, ()| {
            from_json(lua, &serde_json::Value::Object(this.metadata.clone()))
        });
        methods.add_method("IsA", |_, _, class: String| {
            Ok(class == data_store::KEY_INFO || class == "Instance")
        });
        methods.add_meta_method(MetaMethod::ToString, |_, _, ()| Ok(data_store::KEY_INFO));
    }
}

/// The user ids a script passed: a list of numbers, or nothing.
fn user_ids(value: &Value) -> mlua::Result<Option<Vec<f64>>> {
    match value {
        Value::Nil => Ok(None),
        Value::Table(t) => t
            .sequence_values::<f64>()
            .collect::<mlua::Result<Vec<_>>>()
            .map(Some)
            .map_err(|_| runtime_err("user ids must be a list of numbers")),
        _ => Err(runtime_err("user ids must be a list of numbers")),
    }
}

/// The metadata a `DataStoreSetOptions` (or a plain table) carries.
fn metadata(value: &Value) -> mlua::Result<Option<serde_json::Map<String, serde_json::Value>>> {
    let table = match value {
        Value::Nil => return Ok(None),
        Value::Table(t) => Value::Table(t.clone()),
        Value::UserData(ud) => mlua::ObjectLike::call_method::<Value>(ud, "GetMetadata", ())?,
        _ => return Ok(None),
    };
    match to_json(&table, 0)? {
        serde_json::Value::Object(map) => Ok(Some(map)),
        // An empty table looks like an empty list.
        serde_json::Value::Array(a) if a.is_empty() => Ok(Some(Default::default())),
        serde_json::Value::Null => Ok(None),
        _ => Err(runtime_err("metadata must be a table with string keys")),
    }
}

impl DataStore {
    fn get(&self, lua: &Lua, key: &str) -> Option<serde_json::Value> {
        host(lua).data.borrow().get(&self.0).and_then(|s| s.get(key)).cloned()
    }

    /// The key information for `key`'s current value, if it has one.
    fn info(&self, lua: &Lua, key: &str) -> Option<LuaKeyInfo> {
        self.get(lua, key)?;
        let host = host(lua);
        let mut infos = host.data_info.borrow_mut();
        let info = infos.entry((self.0.clone(), key.to_owned())).or_default();
        if info.versions.is_empty() {
            // Loaded from an earlier session, so its history is unknown.
            let time = now_ms();
            info.created = time;
            info.versions.push(KeyVersion { id: next_version(), time, value: self.get(lua, key) });
        }
        info.versions.last().map(|v| LuaKeyInfo::of(info, v))
    }

    /// Writes (or with `None`, removes) a key, keeping its history. Gives the
    /// old value and the new version's key information.
    fn set(
        &self,
        lua: &Lua,
        key: &str,
        value: Option<serde_json::Value>,
        ids: Option<Vec<f64>>,
        meta: Option<serde_json::Map<String, serde_json::Value>>,
    ) -> mlua::Result<(Option<serde_json::Value>, LuaKeyInfo)> {
        if let Some(v) = &value {
            let size = serde_json::to_string(v).map(|s| s.len()).unwrap_or(0);
            if size > data_store::MAX_VALUE_LEN {
                return Err(runtime_err(format!(
                    "a saved value can be at most {} bytes once encoded (this is {size})",
                    data_store::MAX_VALUE_LEN
                )));
            }
        }
        let host = host(lua);
        host.data_changed.set(true);
        let old = {
            let mut data = host.data.borrow_mut();
            let store = data.entry(self.0.clone()).or_default();
            let old = match value.clone() {
                Some(v) => store.insert(key.to_owned(), v),
                None => store.remove(key),
            };
            if store.is_empty() {
                data.remove(&self.0);
            }
            old
        };
        let mut infos = host.data_info.borrow_mut();
        let info = infos.entry((self.0.clone(), key.to_owned())).or_default();
        let time = now_ms();
        if old.is_none() || info.versions.is_empty() {
            info.created = time;
        }
        if let Some(ids) = ids {
            info.user_ids = ids;
        }
        if let Some(meta) = meta {
            info.metadata = meta;
        }
        info.versions.push(KeyVersion { id: next_version(), time, value });
        if info.versions.len() > data_store::KEPT_VERSIONS {
            info.versions.remove(0);
        }
        let shown = LuaKeyInfo::of(info, info.versions.last().expect("just pushed"));
        Ok((old, shown))
    }

    fn value_and_info(&self, lua: &Lua, key: &str) -> mlua::Result<(Value, Option<LuaKeyInfo>)> {
        match self.get(lua, key) {
            Some(v) => Ok((from_json(lua, &v)?, self.info(lua, key))),
            None => Ok((Value::Nil, None)),
        }
    }

    /// A saved version, picked from the key's history.
    fn version(
        &self,
        lua: &Lua,
        key: &str,
        pick: impl Fn(&[KeyVersion]) -> Option<usize>,
    ) -> mlua::Result<(Value, Option<LuaKeyInfo>)> {
        self.info(lua, key);
        let host = host(lua);
        let infos = host.data_info.borrow();
        let Some(info) = infos.get(&(self.0.clone(), key.to_owned())) else {
            return Ok((Value::Nil, None));
        };
        let Some(v) = pick(&info.versions).map(|i| &info.versions[i]) else {
            return Ok((Value::Nil, None));
        };
        match &v.value {
            Some(value) => Ok((from_json(lua, value)?, Some(LuaKeyInfo::of(info, v)))),
            None => Ok((Value::Nil, None)),
        }
    }
}

impl UserData for DataStore {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        fields.add_meta_field(MetaMethod::Type, "Instance");
    }

    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        crate::lenient::add_object_members(methods, data_store::TYPE_NAME, |d: &DataStore| {
            format!("store:{}", d.0)
        });
        methods.add_method(data_store::GET_ASYNC, |lua, this, (key, _options): (String, Value)| {
            check_name("key", &key)?;
            this.value_and_info(lua, &key)
        });
        methods.add_method(
            data_store::SET_ASYNC,
            |lua, this, (key, value, ids, options): (String, Value, Value, Value)| {
                check_name("key", &key)?;
                let json = to_json(&value, 0)?;
                let (_, info) = this.set(
                    lua,
                    &key,
                    (!json.is_null()).then_some(json),
                    user_ids(&ids)?,
                    metadata(&options)?,
                )?;
                Ok(info.version)
            },
        );
        methods.add_method(
            data_store::UPDATE_ASYNC,
            |lua, this, (key, transform): (String, mlua::Function)| {
                check_name("key", &key)?;
                let (old, info) = this.value_and_info(lua, &key)?;
                let (new, ids, meta): (Value, Value, Value) = transform.call((old, info))?;
                // Returning nil leaves the value as it was.
                if new.is_nil() {
                    return this.value_and_info(lua, &key);
                }
                let json = to_json(&new, 0)?;
                let (_, info) = this.set(lua, &key, Some(json.clone()), user_ids(&ids)?, metadata(&meta)?)?;
                Ok((from_json(lua, &json)?, Some(info)))
            },
        );
        methods.add_method(
            data_store::INCREMENT_ASYNC,
            |lua, this, (key, delta, ids, _options): (String, Option<f64>, Value, Value)| {
                check_name("key", &key)?;
                let current = match this.get(lua, &key) {
                    None => 0.0,
                    Some(serde_json::Value::Number(n)) => n.as_f64().unwrap_or(0.0),
                    Some(_) => return Err(runtime_err(format!("{key} does not hold a number"))),
                };
                let new = (current + delta.unwrap_or(1.0)).round();
                this.set(lua, &key, Some(json_number(new)?), user_ids(&ids)?, None)?;
                Ok(new)
            },
        );
        methods.add_method(data_store::REMOVE_ASYNC, |lua, this, key: String| {
            check_name("key", &key)?;
            if this.get(lua, &key).is_none() {
                return Ok((Value::Nil, None));
            }
            this.info(lua, &key);
            let (old, info) = this.set(lua, &key, None, None, None)?;
            Ok((old.map(|v| from_json(lua, &v)).transpose()?.unwrap_or(Value::Nil), Some(info)))
        });
        methods.add_method(
            data_store::LIST_KEYS_ASYNC,
            |lua, this, (prefix, page_size): (Option<String>, Option<usize>)| {
                let prefix = prefix.unwrap_or_default();
                let keys: Vec<String> = host(lua)
                    .data
                    .borrow()
                    .get(&this.0)
                    .map(|s| s.keys().filter(|k| k.starts_with(&prefix)).cloned().collect())
                    .unwrap_or_default();
                let rows = lua.create_table()?;
                for key in keys {
                    let row = lua.create_table()?;
                    row.set("KeyName", key)?;
                    rows.push(row)?;
                }
                crate::lenient::list_pages(lua, rows, page_size.unwrap_or(50))
            },
        );
        methods.add_method(
            data_store::LIST_VERSIONS_ASYNC,
            |lua,
             this,
             (key, direction, min, max, page_size): (
                String,
                Value,
                Option<f64>,
                Option<f64>,
                Option<usize>,
            )| {
                check_name("key", &key)?;
                this.info(lua, &key);
                let descending =
                    !direction.is_nil() && direction.to_string().is_ok_and(|s| s.contains("Descending"));
                let rows = lua.create_table()?;
                let mut versions = host(lua)
                    .data_info
                    .borrow()
                    .get(&(this.0.clone(), key))
                    .map(|i| i.versions.clone())
                    .unwrap_or_default();
                if descending {
                    versions.reverse();
                }
                for v in versions {
                    if min.is_some_and(|m| v.time < m) || max.is_some_and(|m| m > 0.0 && v.time > m) {
                        continue;
                    }
                    let row = lua.create_table()?;
                    row.set("Version", v.id)?;
                    row.set("CreatedTime", v.time)?;
                    row.set("IsDeleted", v.value.is_none())?;
                    rows.push(row)?;
                }
                crate::lenient::list_pages(lua, rows, page_size.unwrap_or(50))
            },
        );
        methods.add_method(data_store::GET_VERSION_ASYNC, |lua, this, (key, version): (String, String)| {
            check_name("key", &key)?;
            this.version(lua, &key, |list| list.iter().position(|v| v.id == version))
        });
        methods.add_method(data_store::GET_VERSION_AT_TIME_ASYNC, |lua, this, (key, time): (String, f64)| {
            check_name("key", &key)?;
            this.version(lua, &key, |list| list.iter().rposition(|v| v.time <= time))
        });
    }
}

fn json_number(n: f64) -> mlua::Result<serde_json::Value> {
    // Whole numbers are saved without a fraction, so files stay readable.
    if n.fract() == 0.0 && n.abs() < 9.0e15 {
        return Ok(serde_json::Value::from(n as i64));
    }
    serde_json::Number::from_f64(n)
        .map(serde_json::Value::Number)
        .ok_or_else(|| runtime_err("saved numbers must be finite"))
}

/// Converts a script value to saved data. Only nil, booleans, numbers,
/// strings and tables of those can be saved.
pub(crate) fn to_json(value: &Value, depth: usize) -> mlua::Result<serde_json::Value> {
    if depth > 32 {
        return Err(runtime_err("saved tables can't be nested that deeply (or contain themselves)"));
    }
    Ok(match value {
        Value::Nil => serde_json::Value::Null,
        Value::Boolean(b) => serde_json::Value::Bool(*b),
        Value::Integer(n) => json_number(*n as f64)?,
        Value::Number(n) => json_number(*n)?,
        Value::String(s) => serde_json::Value::String(s.to_str()?.to_owned()),
        Value::Table(t) => table_to_json(t, depth)?,
        other => {
            return Err(runtime_err(format!(
                "104: Cannot store {} in data store. Data stores can only accept valid UTF-8 characters.",
                other.type_name()
            )));
        }
    })
}

fn table_to_json(table: &Table, depth: usize) -> mlua::Result<serde_json::Value> {
    let len = table.raw_len();
    let pairs: Vec<(Value, Value)> = table.pairs::<Value, Value>().collect::<mlua::Result<_>>()?;
    if pairs.len() == len {
        // An array: keys 1..len.
        let items: mlua::Result<Vec<_>> =
            (1..=len).map(|i| to_json(&table.raw_get::<Value>(i)?, depth + 1)).collect();
        return Ok(serde_json::Value::Array(items?));
    }
    let mut map = serde_json::Map::new();
    for (k, v) in pairs {
        let k = match k {
            Value::String(k) => k.to_str()?.to_owned(),
            Value::Integer(n) => n.to_string(),
            Value::Number(n) => n.to_string(),
            _ => return Err(runtime_err("104: Cannot store Dictionary in data store: invalid key type")),
        };
        map.insert(k, to_json(&v, depth + 1)?);
    }
    Ok(serde_json::Value::Object(map))
}

pub(crate) fn from_json(lua: &Lua, value: &serde_json::Value) -> mlua::Result<Value> {
    Ok(match value {
        serde_json::Value::Null => Value::Nil,
        serde_json::Value::Bool(b) => Value::Boolean(*b),
        serde_json::Value::Number(n) => Value::Number(n.as_f64().unwrap_or(0.0)),
        serde_json::Value::String(s) => Value::String(lua.create_string(s)?),
        serde_json::Value::Array(items) => {
            let t = lua.create_table()?;
            for (i, item) in items.iter().enumerate() {
                t.raw_set(i + 1, from_json(lua, item)?)?;
            }
            Value::Table(t)
        }
        serde_json::Value::Object(map) => {
            let t = lua.create_table()?;
            for (k, v) in map {
                t.raw_set(k.as_str(), from_json(lua, v)?)?;
            }
            Value::Table(t)
        }
    })
}

/// All saved data as JSON.
pub(crate) fn save_data(lua: &Lua) -> String {
    let host = host(lua);
    host.data_changed.set(false);
    serde_json::to_string_pretty(&*host.data.borrow()).unwrap_or_else(|_| "{}".into())
}

/// Puts one key's value in from elsewhere (or removes it), forgetting the
/// key's history in this session.
pub(crate) fn set_saved_value(lua: &Lua, store: &str, key: &str, value: Option<serde_json::Value>) {
    let host = host(lua);
    {
        let mut data = host.data.borrow_mut();
        match value {
            Some(v) => {
                data.entry(store.to_owned()).or_default().insert(key.to_owned(), v);
            }
            None => {
                if let Some(s) = data.get_mut(store) {
                    s.remove(key);
                    if s.is_empty() {
                        data.remove(store);
                    }
                }
            }
        }
    }
    host.data_info.borrow_mut().remove(&(store.to_owned(), key.to_owned()));
}

/// Replaces all saved data with `json` (as written by [`save_data`]).
pub(crate) fn load_data(lua: &Lua, json: &str) -> Result<(), String> {
    // Saved data from before the rename to PlayLibre is read as today's.
    let json = playlibre_instance::old_names::convert(json);
    let data: DataStores = serde_json::from_str(&json).map_err(|e| e.to_string())?;
    *host(lua).data.borrow_mut() = data;
    Ok(())
}

// ---------------------------------------------------------------------------
// Debris
// ---------------------------------------------------------------------------

struct Debris;

impl UserData for Debris {
    fn add_fields<F: mlua::UserDataFields<Self>>(fields: &mut F) {
        fields.add_meta_field(mlua::MetaMethod::Type, crate::names::INSTANCE_TYPE_NAME);
    }

    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        crate::lenient::add_service_members(methods, "Debris");
        for name in [debris::ADD_ITEM, debris::OLD_ADD_ITEM] {
            methods.add_method(name, |lua, _, (item, lifetime): (Value, Option<f64>)| {
                let id = as_instance(&item).ok_or_else(|| runtime_err("AddItem expects an Instance"))?;
                let host = host(lua);
                let at = host.clock.get() + lifetime.unwrap_or(10.0).max(0.0);
                host.debris.borrow_mut().push((id, at));
                Ok(())
            });
        }
    }
}

/// Destroys every debris item whose time is up.
pub(crate) fn step_debris(lua: &Lua, now: f64) {
    let host = host(lua);
    let due: Vec<InstanceId> = {
        let mut list = host.debris.borrow_mut();
        let (due, later): (Vec<_>, Vec<_>) =
            std::mem::take(&mut *list).into_iter().partition(|(_, at)| *at <= now);
        *list = later;
        due.into_iter().map(|(id, _)| id).collect()
    };
    for id in due {
        let live = {
            let tree = host.tree.borrow();
            tree.exists(id) && !tree.is_destroyed(id).unwrap_or(true)
        };
        if live {
            crate::sound::play_on_remove(lua, id);
            let _ = host.tree.borrow_mut().destroy(id);
        }
    }
}

// ---------------------------------------------------------------------------
// Raycasts
// ---------------------------------------------------------------------------

#[derive(Clone, Default)]
struct RaycastParams {
    filter: FilterList,
    filter_type: RaycastFilterType,
    more: QueryOptions,
}

/// The rest of a query's settings. Water is never hit (terrain water
/// isn't solid), so `IgnoreWater` changes nothing.
#[derive(Clone, Default)]
struct QueryOptions {
    ignore_water: bool,
    respect_can_collide: bool,
    brute_force: bool,
    collision_group: Option<String>,
    exclude: Option<Vec<InstanceId>>,
    include: Option<Vec<InstanceId>>,
    margin: f32,
    size_gradient: f32,
    tolerance: f32,
}

impl QueryOptions {
    fn lets_through(&self, tree: &playlibre_instance::InstanceTree, part: InstanceId) -> bool {
        let within = |list: &[InstanceId]| {
            list.iter().any(|f| *f == part || tree.is_descendant_of(part, *f).unwrap_or(false))
        };
        !self.exclude.as_deref().is_some_and(within) && self.include.as_deref().is_none_or(within)
    }
}

fn optional_list(lua: &Lua, list: &Option<Vec<InstanceId>>) -> mlua::Result<Value> {
    match list {
        None => Ok(Value::Nil),
        Some(ids) => Ok(Value::Table(lua.create_sequence_from(
            ids.iter().map(|id| push_instance(lua, *id)).collect::<mlua::Result<Vec<_>>>()?,
        )?)),
    }
}

fn set_optional_list(value: Value, name: &str) -> mlua::Result<Option<Vec<InstanceId>>> {
    match value {
        Value::Nil => Ok(None),
        Value::Table(t) => instance_list(t).map(Some),
        _ => Err(runtime_err(format!("{name} must be a list of Instances or nil"))),
    }
}

fn checked(value: f64, least: f64, most: f64, name: &str) -> mlua::Result<f32> {
    if !value.is_finite() || value < least {
        return Err(runtime_err(format!("{name} must be finite and at least {least}")));
    }
    Ok(value.min(most) as f32)
}

/// Adds the settings in [`QueryOptions`] to a query type's fields.
macro_rules! query_options {
    ($fields:expr) => {
        $fields.add_field_method_get("IgnoreWater", |_, this| Ok(this.more.ignore_water));
        $fields.add_field_method_set("IgnoreWater", |_, this, v: bool| {
            this.more.ignore_water = v;
            Ok(())
        });
        $fields.add_field_method_get("RespectCanCollide", |_, this| Ok(this.more.respect_can_collide));
        $fields.add_field_method_set("RespectCanCollide", |_, this, v: bool| {
            this.more.respect_can_collide = v;
            Ok(())
        });
        $fields.add_field_method_get("BruteForceAllSlow", |_, this| Ok(this.more.brute_force));
        $fields.add_field_method_set("BruteForceAllSlow", |_, this, v: bool| {
            this.more.brute_force = v;
            Ok(())
        });
        $fields.add_field_method_get("CollisionGroup", |_, this| {
            Ok(this.more.collision_group.clone().unwrap_or_else(|| "Default".to_owned()))
        });
        $fields.add_field_method_set("CollisionGroup", |_, this, v: String| {
            this.more.collision_group = Some(v);
            Ok(())
        });
        $fields.add_field_method_get("ExcludeInstances", |lua, this| optional_list(lua, &this.more.exclude));
        $fields.add_field_method_set("ExcludeInstances", |_, this, v: Value| {
            this.more.exclude = set_optional_list(v, "ExcludeInstances")?;
            Ok(())
        });
        $fields.add_field_method_get("IncludeInstances", |lua, this| optional_list(lua, &this.more.include));
        $fields.add_field_method_set("IncludeInstances", |_, this, v: Value| {
            this.more.include = set_optional_list(v, "IncludeInstances")?;
            Ok(())
        });
    };
}

/// Adds `AddToFilter` to a query type.
macro_rules! add_to_filter {
    ($methods:expr) => {
        $methods.add_method_mut("AddToFilter", |_, this, value: Value| {
            match &value {
                Value::Table(list) => this.filter.extend(instance_list(list.clone())?),
                other => this.filter.extend([
                    as_instance(other).ok_or_else(|| runtime_err("AddToFilter expects Instances"))?
                ]),
            }
            Ok(())
        });
    };
}

impl UserData for RaycastParams {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        fields.add_field_method_get(raycast::FILTER_DESCENDANTS_INSTANCES, |lua, this| {
            this.filter.ids.iter().map(|id| push_instance(lua, *id)).collect::<mlua::Result<Vec<_>>>()
        });
        fields.add_field_method_set(raycast::FILTER_DESCENDANTS_INSTANCES, |_, this, list: Table| {
            this.filter = FilterList::new(instance_list(list)?);
            Ok(())
        });
        fields.add_field_method_get(raycast::FILTER_TYPE, |lua, this| {
            enum_item(lua, EnumValue::RaycastFilterType(this.filter_type))
        });
        fields.add_field_method_set(raycast::FILTER_TYPE, |_, this, value: Value| {
            match as_enum(EnumKind::RaycastFilterType, &value) {
                Some(EnumValue::RaycastFilterType(t)) => {
                    this.filter_type = t;
                    Ok(())
                }
                _ => Err(runtime_err("FilterType expects a RaycastFilterType")),
            }
        });
        query_options!(fields);
        fields.add_field_method_get("Margin", |_, this| Ok(this.more.margin));
        fields.add_field_method_set("Margin", |_, this, v: f64| {
            this.more.margin = checked(v, 0.0, f64::MAX, "Margin")?;
            Ok(())
        });
        fields.add_field_method_get("SizeGradient", |_, this| Ok(this.more.size_gradient));
        fields.add_field_method_set("SizeGradient", |_, this, v: f64| {
            this.more.size_gradient = checked(v, -1.0, f64::MAX, "SizeGradient")?;
            Ok(())
        });
        fields.add_meta_field(MetaMethod::Type, raycast::PARAMS_TYPE_NAME);
    }

    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        add_to_filter!(methods);
    }
}

/// What to look for in an overlap query: like raycast parameters, plus
/// the most parts to return (0 for no limit).
#[derive(Clone, Default)]
struct OverlapParams {
    filter: FilterList,
    filter_type: RaycastFilterType,
    max_parts: usize,
    more: QueryOptions,
}

impl UserData for OverlapParams {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        fields.add_field_method_get(raycast::FILTER_DESCENDANTS_INSTANCES, |lua, this| {
            this.filter.ids.iter().map(|id| push_instance(lua, *id)).collect::<mlua::Result<Vec<_>>>()
        });
        fields.add_field_method_set(raycast::FILTER_DESCENDANTS_INSTANCES, |_, this, list: Table| {
            this.filter = FilterList::new(instance_list(list)?);
            Ok(())
        });
        fields.add_field_method_get(raycast::FILTER_TYPE, |lua, this| {
            enum_item(lua, EnumValue::RaycastFilterType(this.filter_type))
        });
        fields.add_field_method_set(raycast::FILTER_TYPE, |_, this, value: Value| {
            match as_enum(EnumKind::RaycastFilterType, &value) {
                Some(EnumValue::RaycastFilterType(t)) => {
                    this.filter_type = t;
                    Ok(())
                }
                _ => Err(runtime_err("FilterType expects a RaycastFilterType")),
            }
        });
        fields.add_field_method_get(names::overlap::MAX_PARTS, |_, this| Ok(this.max_parts));
        fields.add_field_method_set(names::overlap::MAX_PARTS, |_, this, n: f64| {
            this.max_parts = n.max(0.0) as usize;
            Ok(())
        });
        query_options!(fields);
        fields.add_field_method_get("Tolerance", |_, this| Ok(this.more.tolerance));
        fields.add_field_method_set("Tolerance", |_, this, v: f64| {
            this.more.tolerance = checked(v.max(0.0), 0.0, 0.05, "Tolerance")?;
            Ok(())
        });
        fields.add_meta_field(MetaMethod::Type, names::overlap::PARAMS_TYPE_NAME);
    }

    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        add_to_filter!(methods);
    }
}

fn instance_list(list: Table) -> mlua::Result<Vec<InstanceId>> {
    list.sequence_values::<Value>()
        .map(|v| v.map(|v| as_instance(&v)))
        .collect::<mlua::Result<Vec<_>>>()?
        .into_iter()
        .collect::<Option<Vec<_>>>()
        .ok_or_else(|| runtime_err("FilterDescendantsInstances must be a list of Instances"))
}

/// Runs `with` with overlap parameters (raycast ones work too), which may be left out.
fn with_overlap_params<T>(
    params: Option<Value>,
    member: &str,
    with: impl FnOnce(&OverlapParams) -> mlua::Result<T>,
) -> mlua::Result<T> {
    match &params {
        None | Some(Value::Nil) => with(&OverlapParams::default()),
        Some(Value::UserData(ud)) => {
            if let Ok(p) = ud.borrow::<OverlapParams>() {
                return with(&p);
            }
            if let Ok(p) = ud.borrow::<RaycastParams>() {
                return with(&OverlapParams {
                    filter: p.filter.clone(),
                    filter_type: p.filter_type,
                    max_parts: 0,
                    more: p.more.clone(),
                });
            }
            Err(runtime_err(format!("{member} expects OverlapParams")))
        }
        Some(_) => Err(runtime_err(format!("{member} expects OverlapParams"))),
    }
}

/// A query's filter list, with a set of it for long lists.
#[derive(Clone, Default)]
struct FilterList {
    ids: Vec<InstanceId>,
    set: std::cell::OnceCell<foldhash::HashSet<InstanceId>>,
}

impl FilterList {
    fn new(ids: Vec<InstanceId>) -> Self {
        Self { ids, set: Default::default() }
    }

    fn extend(&mut self, more: impl IntoIterator<Item = InstanceId>) {
        self.ids.extend(more);
        self.set = Default::default();
    }

    fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }

    /// Whether `part` or anything it is in is in the list.
    fn holds(&self, tree: &playlibre_instance::InstanceTree, part: InstanceId) -> bool {
        let set = (self.ids.len() > 8).then(|| self.set.get_or_init(|| self.ids.iter().copied().collect()));
        let mut current = Some(part);
        while let Some(id) = current {
            if set.map_or_else(|| self.ids.contains(&id), |set| set.contains(&id)) {
                return true;
            }
            current = tree.parent(id).ok().flatten();
        }
        false
    }
}

/// The parts overlapping `region` that `params` lets through, leaving out `skip`.
fn query(
    lua: &Lua,
    scope: Option<InstanceId>,
    region: geometry::Region,
    params: &OverlapParams,
    skip: Option<InstanceId>,
) -> mlua::Result<Vec<AnyUserData>> {
    let found = {
        let host = host(lua);
        let tree = host.tree.borrow();
        let listed = |part: InstanceId| !params.filter.is_empty() && params.filter.holds(&tree, part);
        let limit = if params.max_parts == 0 { usize::MAX } else { params.max_parts };
        let keep = |part: InstanceId| {
            Some(part) != skip
                && tree.get_bool(part, Property::CanQuery) != Some(false)
                && match params.filter_type {
                    RaycastFilterType::Exclude => !listed(part),
                    RaycastFilterType::Include => listed(part),
                }
                && params.more.lets_through(&tree, part)
        };
        match scope {
            None => geometry::parts_in_indexed(
                &tree,
                &crate::bindings::part_index(host, &tree),
                region,
                limit,
                keep,
            ),
            Some(scope) => tree
                .descendants_of_class(scope, ClassKind::Part)
                .into_iter()
                .filter(|p| {
                    keep(*p) && geometry::Region::of_part(&tree, *p).is_some_and(|r| r.overlaps(region))
                })
                .take(limit)
                .collect(),
        }
    };
    found.into_iter().map(|id| push_instance(lua, id)).collect()
}

/// How far apart two parts can be and still count as touching.
const TOUCH_MARGIN: f32 = 0.05;

struct RaycastResult {
    hit: geometry::RayHit,
    material: Option<EnumValue>,
}

impl UserData for RaycastResult {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        fields.add_field_method_get(raycast::INSTANCE, |lua, this| push_instance(lua, this.hit.part));
        fields.add_field_method_get(raycast::POSITION, |_, this| Ok(LuaVector3(this.hit.position)));
        fields.add_field_method_get(raycast::NORMAL, |_, this| Ok(LuaVector3(this.hit.normal)));
        fields.add_field_method_get(raycast::DISTANCE, |_, this| Ok(this.hit.distance));
        fields.add_field_method_get(raycast::MATERIAL, |lua, this| {
            this.material.map(|m| enum_item(lua, m)).transpose()
        });
        fields.add_meta_field(MetaMethod::Type, raycast::RESULT_TYPE_NAME);
    }
}

fn query_scope(lua: &Lua, id: InstanceId, member: &str) -> mlua::Result<Option<InstanceId>> {
    let class = crate::bindings::class_of(lua, id)?;
    if class.is_a(ClassKind::Workspace) {
        return Ok(None);
    }
    if class == ClassKind::Model
        && crate::lenient::stand_in_class(&host(lua).tree.borrow(), id).as_deref() == Some("WorldModel")
    {
        return Ok(Some(id));
    }
    Err(crate::bindings::not_a_member(lua, id, member))
}

/// Runs `with` with raycast parameters, which may be left out.
fn with_params<T>(
    params: Option<&Value>,
    member: &str,
    with: impl FnOnce(&RaycastParams) -> mlua::Result<T>,
) -> mlua::Result<T> {
    let wrong = || runtime_err(format!("{member} expects RaycastParams"));
    match params {
        None | Some(Value::Nil) => with(&RaycastParams::default()),
        Some(Value::UserData(ud)) => with(&*ud.borrow::<RaycastParams>().map_err(|_| wrong())?),
        Some(_) => Err(wrong()),
    }
}

impl RaycastParams {
    /// Whether `part` can be hit, as far as can be told without looking
    /// through the filter.
    fn quick(&self, tree: &playlibre_instance::InstanceTree, part: InstanceId) -> bool {
        tree.get_bool(part, Property::CanQuery) != Some(false)
            && (!self.more.respect_can_collide || tree.get_bool(part, Property::CanCollide) != Some(false))
    }

    /// Whether the filter lets `part` through.
    fn keeps(&self, tree: &playlibre_instance::InstanceTree, part: InstanceId) -> bool {
        let listed = !self.filter.is_empty() && self.filter.holds(tree, part);
        let wanted = match self.filter_type {
            RaycastFilterType::Exclude => !listed,
            RaycastFilterType::Include => listed,
        };
        wanted && self.more.lets_through(tree, part)
    }
}

/// A hit with what it hit is made of; `voxels` are the terrain's cells when
/// it hit terrain that isn't in this tree.
fn with_material(
    tree: &playlibre_instance::InstanceTree,
    hit: geometry::RayHit,
    voxels: Option<&playlibre_instance::voxels::Voxels>,
) -> RaycastResult {
    let voxels = match voxels {
        Some(v) => Ok(v),
        None => tree.voxels(hit.part),
    };
    let material = match voxels {
        // Terrain: the material of the cell the ray went into.
        Ok(v) if !v.is_empty() => {
            let (x, y, z) = playlibre_instance::voxels::cell_at(hit.position - hit.normal * 0.5);
            v.get(x, y, z).map(playlibre_instance::EnumValue::Material)
        }
        _ => tree.get_enum(hit.part, Property::Material),
    };
    RaycastResult { hit, material }
}

/// `Blockcast`, `Spherecast` and `Shapecast`.
fn workspace_shape_cast(
    lua: &Lua,
    scope: Option<InstanceId>,
    shape: Solid,
    direction: Value,
    params: &RaycastParams,
    member: &str,
) -> mlua::Result<Value> {
    let direction =
        as_vector3(&direction).ok_or_else(|| runtime_err(format!("{member} expects a Vector3 direction")))?;
    let server = crate::bindings::server_voxels(lua);
    let hit = {
        let host = host(lua);
        let tree = host.tree.borrow();
        let keep = |part: InstanceId| params.quick(&tree, part) && params.keeps(&tree, part);
        match scope {
            None => {
                let terrain = tree.terrain().filter(|t| keep(*t)).and_then(|t| match &server {
                    Some(v) => Some((t, &**v)),
                    None => Some((t, tree.voxels(t).ok()?)),
                });
                let index = crate::bindings::part_index(host, &tree);
                shape_cast::shape_cast(&tree, &index, terrain, &shape, direction, keep)
            }
            Some(scope) => {
                let parts = tree.descendants_of_class(scope, ClassKind::Part);
                shape_cast::cast_against(&tree, parts, &shape, direction, keep)
            }
        }
        .map(|hit| with_material(&tree, hit, server.as_deref().filter(|_| Some(hit.part) == tree.terrain())))
    };
    hit.map_or(Ok(Value::Nil), |hit| Ok(Value::UserData(lua.create_userdata(hit)?)))
}

fn workspace_raycast(
    lua: &Lua,
    scope: Option<InstanceId>,
    origin: Value,
    direction: Value,
    params: Option<Value>,
) -> mlua::Result<Value> {
    let origin = as_vector3(&origin).ok_or_else(|| runtime_err("Raycast expects a Vector3 origin"))?;
    let direction =
        as_vector3(&direction).ok_or_else(|| runtime_err("Raycast expects a Vector3 direction"))?;
    with_params(params.as_ref(), "Raycast", |params| cast_ray(lua, scope, origin, direction, params))
}

fn cast_ray(
    lua: &Lua,
    scope: Option<InstanceId>,
    origin: Vec3,
    direction: Vec3,
    params: &RaycastParams,
) -> mlua::Result<Value> {
    let server = crate::bindings::server_voxels(lua);
    let hit = {
        let host = host(lua);
        let tree = host.tree.borrow();
        let terrain = server.as_ref().and(tree.terrain());
        let quick = |part: InstanceId| params.quick(&tree, part);
        let keep = |part: InstanceId| params.keeps(&tree, part);
        let hit = match scope {
            None => {
                let mut hit = geometry::raycast_filtered(
                    &tree,
                    &crate::bindings::part_index(host, &tree),
                    origin,
                    direction,
                    |p| Some(p) != terrain && quick(p),
                    keep,
                );
                if let (Some(t), Some(v)) = (terrain.filter(|t| quick(*t) && keep(*t)), &server) {
                    let reach = direction.length();
                    let dir = direction / reach;
                    if let Some((d, normal, _)) = v.raycast(origin, dir, hit.map_or(reach, |h| h.distance)) {
                        hit = Some(geometry::RayHit {
                            part: t,
                            position: origin + dir * d,
                            normal,
                            distance: d,
                        });
                    }
                }
                hit
            }
            Some(scope) => {
                let reach = direction.length();
                let dir = if reach > 0.0 { direction / reach } else { direction };
                tree.descendants_of_class(scope, ClassKind::Part)
                    .into_iter()
                    .filter(|p| reach > 0.0 && quick(*p))
                    .filter_map(|p| {
                        let (t, normal) = geometry::ray_part(&tree, p, origin, dir)?;
                        (t >= 0.0 && t <= reach && keep(p)).then_some(geometry::RayHit {
                            part: p,
                            position: origin + dir * t,
                            normal,
                            distance: t,
                        })
                    })
                    .min_by(|a, b| a.distance.total_cmp(&b.distance))
            }
        };
        hit.map(|hit| with_material(&tree, hit, server.as_deref().filter(|_| Some(hit.part) == terrain)))
    };
    match hit {
        Some(result) => Ok(Value::UserData(lua.create_userdata(result)?)),
        None => Ok(Value::Nil),
    }
}

// ---------------------------------------------------------------------------
// Remote and bindable events
// ---------------------------------------------------------------------------

/// The player on this computer: the one the engine named, else (in a game
/// on one computer) the first one in the players service.
pub(crate) fn local_player(lua: &Lua) -> Option<InstanceId> {
    let host = host(lua);
    told_player(host).unwrap_or_else(|| first_player(&host.tree.borrow()))
}

/// [`local_player`] for a caller that has the tree.
pub(crate) fn local_player_in(host: &Host, tree: &playlibre_instance::InstanceTree) -> Option<InstanceId> {
    told_player(host).unwrap_or_else(|| first_player(tree))
}

/// The local player a session set, or that there is none on a server.
fn told_player(host: &Host) -> Option<Option<InstanceId>> {
    if let Some(readings) = crate::parallel::readings() {
        return Some(readings.local_player);
    }
    let net = host.net.borrow();
    (net.local_player.is_some() || net.role == crate::net::NetRole::Server).then_some(net.local_player)
}

fn first_player(tree: &playlibre_instance::InstanceTree) -> Option<InstanceId> {
    let players = tree.service(ClassKind::Players)?;
    tree.children(players).ok()?.iter().copied().find(|c| tree.class(*c) == Ok(ClassKind::Player))
}

/// [`fire_args`] for an event a script fired: its handlers in the other
/// VMs (Actors', see [`crate::lanes`]) get it too, at the next serial point.
pub(crate) fn fire_args_everywhere(
    lua: &Lua,
    signal: SignalKind,
    first: Option<InstanceId>,
    args: MultiValue,
) {
    crate::lanes::post_signal(lua, signal, first, &args);
    fire_args(lua, signal, first, args);
}

/// Hands over the server's messages to this computer's player from the last step.
/// Like messages from a server, those sent in one step arrive over the
/// next ones when their handlers are long.
pub(crate) fn deliver_to_client(lua: &Lua) {
    let queued = std::mem::take(&mut *host(lua).to_client.borrow_mut());
    let share = if host(lua).steady.get() {
        std::time::Duration::MAX
    } else if crate::RENDERING_3D.load(std::sync::atomic::Ordering::Relaxed) {
        crate::bindings::RESUME_BUDGET
    } else {
        crate::bindings::LOADING_BUDGET
    };
    let began = web_time::Instant::now();
    let mut queued = queued.into_iter();
    for (remote, args) in queued.by_ref() {
        fire_args_everywhere(lua, SignalKind::ClientEvent(remote), None, args);
        if began.elapsed() >= share {
            break;
        }
    }
    let mut to_client = host(lua).to_client.borrow_mut();
    let sent_since = std::mem::take(&mut *to_client);
    to_client.extend(queued);
    to_client.extend(sent_since);
}

pub(crate) fn fire_args(lua: &Lua, signal: SignalKind, first: Option<InstanceId>, args: MultiValue) {
    fire(lua, signal, || {
        let mut all = MultiValue::new();
        if let Some(first) = first {
            all.push_back(Value::UserData(push_instance(lua, first)?));
        }
        all.extend(args.iter().cloned());
        Ok(all)
    });
}

/// Members that only some instance classes have, added to the instance userdata.
pub(crate) fn add_instance_methods<M: UserDataMethods<LuaInstance>>(m: &mut M) {
    m.add_method(
        methods::RAYCAST,
        |lua, this, (origin, direction, params): (Value, Value, Option<Value>)| {
            let scope = query_scope(lua, this.0, methods::RAYCAST)?;
            workspace_raycast(lua, scope, origin, direction, params)
        },
    );
    m.add_method(
        methods::BLOCKCAST,
        |lua, this, (cframe, size, direction, params): (Value, Value, Value, Option<Value>)| {
            let member = methods::BLOCKCAST;
            let scope = query_scope(lua, this.0, member)?;
            let cframe = crate::types::as_cframe(&cframe)
                .ok_or_else(|| runtime_err(format!("{member} expects a CFrame")))?;
            let size =
                as_vector3(&size).ok_or_else(|| runtime_err(format!("{member} expects a Vector3 size")))?;
            let shape = Solid::block(cframe.pos, cframe.rot, size);
            with_params(params.as_ref(), member, |p| {
                workspace_shape_cast(lua, scope, shape, direction, p, member)
            })
        },
    );
    m.add_method(
        methods::SPHERECAST,
        |lua, this, (center, radius, direction, params): (Value, f32, Value, Option<Value>)| {
            let member = methods::SPHERECAST;
            let scope = query_scope(lua, this.0, member)?;
            let center = as_vector3(&center)
                .ok_or_else(|| runtime_err(format!("{member} expects a Vector3 position")))?;
            with_params(params.as_ref(), member, |p| {
                workspace_shape_cast(lua, scope, Solid::ball(center, radius), direction, p, member)
            })
        },
    );
    m.add_method(
        methods::SHAPECAST,
        |lua, this, (part, direction, params): (Value, Value, Option<Value>)| {
            let member = methods::SHAPECAST;
            let scope = query_scope(lua, this.0, member)?;
            let shape = as_instance(&part)
                .and_then(|part| Solid::of_part(&host(lua).tree.borrow(), part))
                .ok_or_else(|| runtime_err(format!("{member} expects a part")))?;
            with_params(params.as_ref(), member, |p| {
                workspace_shape_cast(lua, scope, shape, direction, p, member)
            })
        },
    );
    m.add_method(
        methods::GET_PART_BOUNDS_IN_BOX,
        |lua, this, (cframe, size, params): (Value, Value, Option<Value>)| {
            let member = methods::GET_PART_BOUNDS_IN_BOX;
            let scope = query_scope(lua, this.0, member)?;
            let cframe = crate::types::as_cframe(&cframe)
                .ok_or_else(|| runtime_err(format!("{member} expects a CFrame")))?;
            let size =
                as_vector3(&size).ok_or_else(|| runtime_err(format!("{member} expects a Vector3 size")))?;
            let region = geometry::Region::Box { center: cframe.pos, rot: cframe.rot, half: size / 2.0 };
            with_overlap_params(params, member, |params| query(lua, scope, region, params, None))
        },
    );
    m.add_method(
        methods::GET_PART_BOUNDS_IN_RADIUS,
        |lua, this, (center, radius, params): (Value, f32, Option<Value>)| {
            let member = methods::GET_PART_BOUNDS_IN_RADIUS;
            let scope = query_scope(lua, this.0, member)?;
            let center = as_vector3(&center)
                .ok_or_else(|| runtime_err(format!("{member} expects a Vector3 position")))?;
            let region = geometry::Region::Ball { center, radius: radius.max(0.0) };
            with_overlap_params(params, member, |params| query(lua, scope, region, params, None))
        },
    );
    m.add_method(methods::GET_PARTS_IN_PART, |lua, this, (part, params): (Value, Option<Value>)| {
        let member = methods::GET_PARTS_IN_PART;
        let scope = query_scope(lua, this.0, member)?;
        let part = as_instance(&part).ok_or_else(|| runtime_err(format!("{member} expects a part")))?;
        let region = geometry::Region::of_part(&host(lua).tree.borrow(), part)
            .ok_or_else(|| runtime_err(format!("{member} expects a part")))?;
        with_overlap_params(params, member, |params| query(lua, scope, region, params, Some(part)))
    });
    m.add_method(methods::GET_TOUCHING_PARTS, |lua, this, ()| {
        require_class(lua, this.0, ClassKind::Part, methods::GET_TOUCHING_PARTS)?;
        let region = geometry::Region::of_part(&host(lua).tree.borrow(), this.0)
            .ok_or_else(|| runtime_err("GetTouchingParts needs a part with a size"))?;
        query(lua, None, region.grown(TOUCH_MARGIN), &OverlapParams::default(), Some(this.0))
    });
    m.add_method(methods::FIRE_SERVER, |lua, this, args: MultiValue| {
        require_class(lua, this.0, ClassKind::RemoteEvent, methods::FIRE_SERVER)?;
        if crate::net::dropped_for_size(lua, this.0, &args)? {
            return Ok(());
        }
        if crate::net::role(lua) == crate::net::NetRole::Client {
            let args = crate::net::encode_args(lua, &args)?;
            crate::net::send(lua, crate::net::NetMessage::ServerEvent { remote: this.0, args });
            return Ok(());
        }
        let player = local_player(lua).ok_or_else(|| runtime_err("FireServer needs a player in the game"))?;
        let args = crate::net::copy_args(lua, args)?;
        fire_args_everywhere(lua, SignalKind::ServerEvent(this.0), Some(player), args);
        Ok(())
    });
    m.add_method(methods::FIRE_CLIENT, |lua, this, (player, args): (Value, Variadic<Value>)| {
        require_class(lua, this.0, ClassKind::RemoteEvent, methods::FIRE_CLIENT)?;
        let player = as_instance(&player)
            .filter(|p| host(lua).tree.borrow().class(*p) == Ok(ClassKind::Player))
            .ok_or_else(|| runtime_err("FireClient expects a Player first"))?;
        use crate::net::{NetMessage, NetRole, role};
        if role(lua) == NetRole::Client {
            return Err(runtime_err("FireClient can only be used by the server"));
        }
        let args: MultiValue = args.into_iter().collect();
        if crate::net::dropped_for_size(lua, this.0, &args)? {
            return Ok(());
        }
        // Local scripts here belong to the local player; other players are elsewhere.
        if Some(player) == local_player(lua) {
            let args = crate::net::copy_args(lua, args)?;
            host(lua).to_client.borrow_mut().push((this.0, args));
        } else if role(lua) == NetRole::Server {
            let args = crate::net::encode_args(lua, &args)?;
            crate::net::send(lua, NetMessage::ClientEvent { remote: this.0, player: Some(player), args });
        }
        Ok(())
    });
    m.add_method(methods::FIRE_ALL_CLIENTS, |lua, this, args: MultiValue| {
        require_class(lua, this.0, ClassKind::RemoteEvent, methods::FIRE_ALL_CLIENTS)?;
        if crate::net::dropped_for_size(lua, this.0, &args)? {
            return Ok(());
        }
        use crate::net::{NetMessage, NetRole, role};
        match role(lua) {
            NetRole::Client => return Err(runtime_err("FireAllClients can only be used by the server")),
            NetRole::Server => {
                let json = crate::net::encode_args(lua, &args)?;
                crate::net::send(lua, NetMessage::ClientEvent { remote: this.0, player: None, args: json });
                if local_player(lua).is_some() {
                    let args = crate::net::copy_args(lua, args)?;
                    host(lua).to_client.borrow_mut().push((this.0, args));
                }
            }
            NetRole::Solo => {
                let args = crate::net::copy_args(lua, args)?;
                host(lua).to_client.borrow_mut().push((this.0, args));
            }
        }
        Ok(())
    });
    m.add_function(methods::FIRE, |lua, (obj, args): (AnyUserData, MultiValue)| {
        let id = obj.borrow::<crate::bindings::LuaInstance>()?.0;
        let class = crate::bindings::class_of(lua, id)?;
        if class != ClassKind::BindableEvent {
            let Some(Value::Function(f)) = crate::lenient::index(lua, id, class, obj.clone(), methods::FIRE)?
            else {
                return Err(crate::bindings::not_a_member(lua, id, methods::FIRE));
            };
            let mut all = args;
            all.push_front(Value::UserData(obj));
            return f.call::<()>(all);
        }
        let args = crate::net::copy_args(lua, args)?;
        fire_args_everywhere(lua, SignalKind::BindableEvent(id), None, args);
        Ok(())
    });
}

/// Fires a proximity prompt's `Triggered` (or, when `ended`, `TriggerEnded`) with the player.
pub(crate) fn prompt(lua: &Lua, prompt: InstanceId, player: InstanceId, ended: bool) -> Vec<ScriptError> {
    let signal =
        if ended { SignalKind::PromptTriggerEnded(prompt) } else { SignalKind::PromptTriggered(prompt) };
    fire_args(lua, signal, Some(player), MultiValue::new());
    // ProximityPromptService hears every prompt: PromptTriggered(prompt, player).
    let name = if ended { "PromptTriggerEnded" } else { "PromptTriggered" };
    let fired = (|| -> mlua::Result<()> {
        let args =
            (crate::bindings::push_instance(lua, prompt)?, crate::bindings::push_instance(lua, player)?);
        crate::lenient::fire_service_signal(lua, "ProximityPromptService", name, args)
    })();
    if let Err(err) = fired {
        crate::bindings::host(lua)
            .errors
            .borrow_mut()
            .push(ScriptError { script: "ProximityPromptService".to_owned(), message: err.to_string() });
    }
    take_errors(lua)
}
