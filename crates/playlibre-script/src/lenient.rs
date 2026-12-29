//! The bridge to the lenient layer (`lenient.luau`): members that scripts
//! written for other engines use and that playlibre answers with sensible
//! stand-ins. The bindings ask it only after every real member, property
//! and child has said no.

use std::borrow::Cow;
use std::sync::OnceLock;

use mlua::chunk::ChunkMode;
use mlua::{AnyUserData, Function, Lua, MultiValue, Table, Value};
use playlibre_instance::{ClassKind, InstanceId, Property, PropertyValue, Vec3};

use crate::gui_layout::Ask;
use crate::names;
use playlibre_instance::csg::V3;
use playlibre_instance::solid;
use playlibre_instance::{EnumValue, InstanceTree, PartShape};

/// A part as one of the shapes a union is made from, placed relative to `base`.
fn solid_operand(
    tree: &InstanceTree,
    id: InstanceId,
    base: &playlibre_instance::csg::Frame,
    at: playlibre_instance::csg::Frame,
) -> solid::Operand {
    let size = tree.get_vec3(id, Property::Size).unwrap_or(Vec3::new(1.0, 1.0, 1.0));
    let mesh = tree.get_string(id, Property::MeshId).unwrap_or_default();
    let mesh = mesh.trim();
    let shape = if mesh.starts_with(solid::PREFIX) {
        solid::Shape::Made(mesh.to_owned())
    } else if mesh.eq_ignore_ascii_case("cornerwedge.obj") {
        solid::Shape::CornerWedge
    } else if !mesh.is_empty() {
        solid::Shape::Block
    } else {
        match tree.get_enum(id, Property::Shape) {
            Some(EnumValue::Shape(PartShape::Ball)) => solid::Shape::Ball,
            Some(EnumValue::Shape(PartShape::Cylinder)) => solid::Shape::Cylinder,
            Some(EnumValue::Shape(PartShape::Wedge)) => solid::Shape::Wedge,
            _ => solid::Shape::Block,
        }
    };
    let negative = tree.extra_text(id, names::STAND_IN) == Some("NegateOperation");
    solid::Operand {
        shape,
        negative,
        size: V3::new(f64::from(size.x), f64::from(size.y), f64::from(size.z)),
        frame: solid::relative(base, &at),
    }
}

pub(crate) const LAYER_KEY: &str = "playlibre.lenient";
const GROUPS_KEY: &str = "playlibre.lenient.groups";

/// Families a class can belong to, most specific first.
const FAMILIES: &[&str] = &[
    "BasePart",
    "GuiButton",
    "GuiObject",
    "LayerCollector",
    "ValueBase",
    "Light",
    "PostEffect",
    "Constraint",
    "JointInstance",
    "BodyMover",
];

fn load(lua: &Lua, cell: &OnceLock<Vec<u8>>, source: &str, name: &str) -> mlua::Result<Function> {
    let code = match cell.get() {
        Some(code) => code,
        None => {
            let code = crate::compiler().compile(source)?;
            cell.get_or_init(|| code)
        }
    };
    lua.load(code.as_slice()).set_mode(ChunkMode::Binary).set_name(name).into_function()
}

/// Loads the layer: adds the enumerations playlibre lacks to `enum_lib`
/// (which must still be writable) and the extra globals.
pub(crate) fn install(lua: &Lua, enum_lib: &Table) -> mlua::Result<()> {
    // The layer is most of the runtime's Luau and most of it runs rarely:
    // turning all of it into machine code took about two thirds of the time
    // a game took to start. It runs interpreted; game scripts still get the JIT.
    #[cfg(not(any(target_arch = "arm", target_arch = "wasm32")))]
    lua.enable_jit(false);
    static LAYER: OnceLock<Vec<u8>> = OnceLock::new();
    static MORE: OnceLock<Vec<u8>> = OnceLock::new();
    static OUTFITS: OnceLock<Vec<u8>> = OnceLock::new();
    static GUI_DRAG: OnceLock<Vec<u8>> = OnceLock::new();
    let layer = load(lua, &LAYER, include_str!("lenient.luau"), "=playlibre.lenient");
    let more = load(lua, &MORE, include_str!("api.luau"), "=playlibre.api");
    let outfits = load(lua, &OUTFITS, include_str!("outfits.luau"), "=playlibre.outfits");
    let gui_drag = load(lua, &GUI_DRAG, include_str!("gui_drag.luau"), "=playlibre.gui_drag");
    #[cfg(not(any(target_arch = "arm", target_arch = "wasm32")))]
    lua.enable_jit(!cfg!(target_os = "ios"));
    let layer: Table = layer?.call((enum_lib.clone(), lua.globals()))?;
    more?.call::<()>((layer.clone(), lua.globals()))?;
    outfits?.call::<()>((layer.clone(), lua.globals()))?;
    gui_drag?.call::<()>(layer.clone())?;
    layer.set(
        "enum_item",
        lua.create_function(|lua, (name, value, enum_type, enum_name): (String, i64, Value, String)| {
            lua.create_userdata(LooseItem { name, value, enum_type, enum_name })
        })?,
    )?;
    layer.get::<Function>("add_enums")?.call::<()>((enum_lib.clone(), crate::reflection::enums(lua)?))?;
    layer.set(
        "typed",
        lua.create_function(|lua, (name, index, new_index): (String, Function, Function)| {
            match TYPED.iter().position(|n| *n == name) {
                Some(0) => lua.create_userdata(Typed::<0>(index, new_index)),
                Some(1) => lua.create_userdata(Typed::<1>(index, new_index)),
                Some(2) => lua.create_userdata(Typed::<2>(index, new_index)),
                Some(3) => lua.create_userdata(Typed::<3>(index, new_index)),
                _ => Err(mlua::Error::runtime(format!("no value type {name}"))),
            }
        })?,
    )?;
    layer.set(
        "error_text",
        lua.create_function(|lua, err: Value| {
            Ok(match err {
                Value::Error(err) => Value::String(lua.create_string(lua_error_text(&err))?),
                other => other,
            })
        })?,
    )?;
    layer.get::<Function>("globals")?.call::<()>(())?;
    crate::animation::install_layer(lua, &layer)?;
    // What the engine says a humanoid's character is doing (climbing,
    // swimming), or nil.
    layer.set(
        "moving",
        lua.create_function(|lua, h: Value| {
            let Some(id) = crate::bindings::as_instance(&h) else { return Ok(None) };
            let host = crate::bindings::host(lua);
            let tree = host.tree.borrow();
            Ok(match tree.get_extra(id, crate::names::character::MOVING) {
                Ok(Some(playlibre_instance::PropertyValue::String(s))) => Some(s),
                _ => None,
            })
        })?,
    )?;
    // Everything a humanoid's state is worked out from, in one call (it is
    // asked every frame for every humanoid a script listens to): whether it
    // is in the game, its health, whether it sits, what the engine says it
    // is doing (as `moving` does), and its root part's velocity (nil with
    // no root part).
    layer.set(
        "humanoid_now",
        lua.create_function(|lua, h: Value| {
            type Now = (bool, f64, bool, Option<String>, Option<f32>, Option<f32>, Option<f32>);
            let none: Now = (false, 0.0, false, None, None, None, None);
            let Some(id) = crate::bindings::as_instance(&h) else { return Ok(none) };
            let (parent, health, sit, moving, root) = {
                let host = crate::bindings::host(lua);
                let tree = host.tree.borrow();
                let Ok(parent) = tree.parent(id) else { return Ok(none) };
                let health = tree.get_number(id, playlibre_instance::Property::Health).unwrap_or(0.0);
                let sit = tree.get_bool(id, playlibre_instance::Property::Sit) == Some(true);
                let moving = tree.extra_text(id, crate::names::character::MOVING).map(str::to_owned);
                let root = parent
                    .and_then(|p| tree.find_first_child(p, crate::names::character::ROOT_PART).ok().flatten())
                    .map(|r| (r, tree.class(r).is_ok_and(|c| c.is_physical())));
                (parent, health, sit, moving, root)
            };
            let v = match root {
                Some((r, true)) => Some(crate::world::velocity_of(lua, r)),
                Some((_, false)) => Some(Vec3::ZERO),
                None => None,
            };
            Ok((parent.is_some(), health, sit, moving, v.map(|v| v.x), v.map(|v| v.y), v.map(|v| v.z)))
        })?,
    )?;
    layer.set(
        "key_of",
        lua.create_function(|lua, obj: Value| {
            Ok(crate::bindings::as_instance(&obj).map(|id| instance_key(lua, id)))
        })?,
    )?;
    layer.set(
        "restart_sound",
        lua.create_function(|lua, obj: Value| {
            if let Some(id) = crate::bindings::as_instance(&obj) {
                crate::bindings::host(lua).world.borrow_mut().sound_restarts.push(id);
            }
            Ok(())
        })?,
    )?;
    layer.set(
        "keep",
        lua.create_function(|lua, (obj, key, value): (Value, String, Value)| {
            let Some(id) = crate::bindings::as_instance(&obj) else { return Ok(()) };
            let value = match &value {
                Value::Nil => None,
                Value::Boolean(b) => Some(PropertyValue::Bool(*b)),
                Value::Integer(n) => Some(PropertyValue::Number(*n as f64)),
                Value::Number(n) => Some(PropertyValue::Number(*n)),
                Value::String(s) => Some(PropertyValue::String(s.to_str()?.to_owned())),
                Value::Vector(v) => Some(PropertyValue::Vec3(Vec3::new(v.x(), v.y(), v.z()))),
                other => Some(PropertyValue::Ref(crate::bindings::as_instance(other))),
            };
            let _ = crate::bindings::host(lua).tree.borrow_mut().set_extra(id, &key, value);
            Ok(())
        })?,
    )?;
    // The player's own controls (see `player_module`).
    layer.set(
        "set_controls",
        lua.create_function(|lua, on: bool| {
            crate::bindings::host(lua).world.borrow_mut().controls_off = !on;
            Ok(())
        })?,
    )?;
    layer.set(
        "core_gui_set",
        lua.create_function(|lua, ()| {
            crate::bindings::host(lua).world.borrow_mut().core_gui_changes += 1;
            Ok(())
        })?,
    )?;
    layer.set(
        "move_input",
        lua.create_function(|lua, ()| {
            Ok(crate::bindings::vector_value(crate::bindings::host(lua).world.borrow().move_input))
        })?,
    )?;
    // Sizes and places of GUI objects in pixels (see gui_layout.rs).
    for (name, ask) in [("abs_size", Ask::WorkedSize), ("drawn_size", Ask::Size), ("drawn_place", Ask::Place)]
    {
        layer.set(
            name,
            lua.create_function(move |lua, obj: Value| {
                let host = crate::bindings::host(lua);
                let tree = host.tree.borrow();
                let answer = crate::bindings::as_instance(&obj)
                    .and_then(|id| crate::gui_layout::absolute(host, &tree, id, ask));
                Ok(crate::types::LuaVector2(answer.unwrap_or_default()))
            })?,
        )?;
    }
    layer.set(
        "ui_scale",
        lua.create_function(|lua, obj: Value| {
            let host = crate::bindings::host(lua);
            let id = crate::bindings::as_instance(&obj);
            Ok(id.map_or(1.0, |id| crate::gui_layout::scale(host, &host.tree.borrow(), id)))
        })?,
    )?;
    layer.set(
        "gui_at",
        lua.create_function(|lua, (container, x, y): (Value, f32, f32)| {
            let Some(container) = crate::bindings::as_instance(&container) else {
                return lua.create_table();
            };
            let list = lua.create_table()?;
            for id in crate::world::gui_at(lua, container, x, y) {
                list.raw_push(Value::UserData(crate::bindings::push_instance(lua, id)?))?;
            }
            Ok(list)
        })?,
    )?;
    // How many instances there are, how many of them are parts in the
    // world, and how many of those are moving (for `Stats`).
    layer.set(
        "counts",
        lua.create_function(|lua, ()| {
            let (all, parts): (usize, Vec<InstanceId>) = {
                let tree = crate::bindings::host(lua).tree.borrow();
                let inside = tree.descendants(tree.workspace()).unwrap_or_default();
                let part = |id: &InstanceId| tree.class(*id).is_ok_and(|c| c.is_physical());
                (tree.len(), inside.into_iter().filter(part).collect())
            };
            let moving = parts.iter().filter(|&&p| crate::world::velocity_of(lua, p).length() > 0.01).count();
            Ok((all, parts.len(), moving))
        })?,
    )?;
    // A touch gesture on the GUI objects under a point: fires their event
    // `key` (TouchTap, TouchLongPress) with the rest of the arguments.
    layer.set(
        "gui_touch",
        lua.create_function(|lua, (x, y, key, args): (f32, f32, String, MultiValue)| {
            // (Touches are measured from the screen's corner, GUI objects
            // from below the top bar.)
            let under: Vec<InstanceId> = crate::world::gui_under(lua, x, y - crate::GUI_INSET);
            for id in under {
                fire_event(lua, id, &key, args.clone())?;
            }
            Ok(())
        })?,
    )?;
    layer.set(
        "gui_touch_input",
        lua.create_function(|lua, (x, y, obj, ended): (f32, f32, Value, Option<Table>)| {
            let list = lua.create_table()?;
            if let Some(ended) = ended {
                for item in ended.sequence_values::<Value>() {
                    if let Some(id) = crate::bindings::as_instance(&item?) {
                        fire_event(lua, id, "InputEnded", std::iter::once(obj.clone()).collect())?;
                    }
                }
                return Ok(list);
            }
            for id in crate::world::gui_stack(lua, x, y - crate::GUI_INSET) {
                let sinks = {
                    let host = crate::bindings::host(lua);
                    let tree = host.tree.borrow();
                    tree.class(id).is_ok_and(|c| c.is_button() || c == ClassKind::TextBox)
                        || tree.extra_bool(id, "Active") == Some(true)
                };
                list.raw_push(Value::UserData(crate::bindings::push_instance(lua, id)?))?;
                fire_event(lua, id, "InputBegan", std::iter::once(obj.clone()).collect())?;
                if sinks {
                    break;
                }
            }
            Ok(list)
        })?,
    )?;
    // A part's CustomPhysicalProperties, kept in the part (so the physics
    // uses it, and it saves and replicates).
    layer.set(
        "get_physical",
        lua.create_function(|lua, part: Value| crate::compat::custom_physical(lua, &part))?,
    )?;
    layer.set(
        "set_physical",
        lua.create_function(|lua, (part, value): (Value, Value)| {
            crate::compat::set_custom_physical(lua, &part, &value)
        })?,
    )?;
    layer.set(
        "substitute_geometry",
        lua.create_function(|lua, (to, from): (Value, Value)| {
            let (Some(to), Some(from)) =
                (crate::bindings::as_instance(&to), crate::bindings::as_instance(&from))
            else {
                return Ok(());
            };
            let host = crate::bindings::host(lua);
            let mut tree = host.tree.borrow_mut();
            let mesh = tree.get_string(from, Property::MeshId).unwrap_or_default();
            let size = tree.get_vec3(from, Property::Size);
            let _ = tree.set(to, Property::MeshId, PropertyValue::String(mesh));
            if let Some(size) = size {
                let _ = tree.set(to, Property::Size, PropertyValue::Vec3(size));
            }
            Ok(())
        })?,
    )?;
    // Player:GetJoinData(): the place a player came from, and its teleport data.
    layer.set(
        "join_data",
        lua.create_function(|lua, user: Option<f64>| {
            let joined = user.and_then(|u| {
                crate::bindings::host(lua).world.borrow().teleports.joins.get(&(u as i64)).cloned()
            });
            let t = lua.create_table()?;
            if let Some(j) = joined {
                t.set("SourcePlaceId", j.source_place_id)?;
                if let Some(d) = &j.data {
                    t.set("TeleportData", crate::services::from_json(lua, d)?)?;
                }
                t.set("Members", lua.create_table()?)?;
            }
            Ok(t)
        })?,
    )?;
    layer.set("ask_hub", crate::compat::ask_hub(lua)?)?;
    layer.set(
        "key_of",
        lua.create_function(|lua, obj: Value| {
            Ok(crate::bindings::as_instance(&obj).map(|id| instance_key(lua, id)))
        })?,
    )?;
    layer.set(
        "set_page_at",
        lua.create_function(|lua, (layout, at): (Value, f64)| {
            let Some(id) = crate::bindings::as_instance(&layout) else { return Ok(()) };
            let _ = crate::bindings::host(lua).tree.borrow_mut().set_extra(
                id,
                "PageAt",
                Some(PropertyValue::Number(at)),
            );
            Ok(())
        })?,
    )?;
    layer.set(
        "triangles_id",
        lua.create_function(|_, corners: Vec<f32>| Ok(playlibre_instance::solid::triangles_id(&corners)))?,
    )?;
    layer.set(
        "shaded_id",
        lua.create_function(|_, corners: Vec<f32>| Ok(playlibre_instance::solid::shaded_id(&corners)))?,
    )?;
    layer.set(
        "play_local_sound",
        lua.create_function(|lua, sound: Value| crate::sound::play_local(lua, sound))?,
    )?;
    layer.set(
        "sound_loaded",
        lua.create_function(|lua, obj: Value| {
            let Some(id) = crate::bindings::as_instance(&obj) else { return Ok(false) };
            let host = crate::bindings::host(lua);
            let tree = host.tree.borrow();
            let name = tree.get_str(id, playlibre_instance::Property::SoundId).unwrap_or_default();
            let here = || matches!(tree.get_extra(id, names::sound::LOADED), Ok(Some(PropertyValue::String(s))) if s == name);
            Ok(!name.is_empty() && (!crate::SOUNDS_LOAD.load(std::sync::atomic::Ordering::Relaxed) || here()))
        })?,
    )?;
    layer.set(
        "set_sound_group",
        lua.create_function(|lua, (sound, group): (Value, Value)| {
            let Some(id) = crate::bindings::as_instance(&sound) else { return Ok(()) };
            let group = crate::bindings::as_instance(&group);
            let value = group.map(|g| PropertyValue::Ref(Some(g)));
            let _ = crate::bindings::host(lua).tree.borrow_mut().set_extra(id, "SoundGroup", value);
            Ok(())
        })?,
    )?;
    layer.set(
        "insert_model",
        lua.create_function(|lua, text: String| {
            let host = crate::bindings::host(lua);
            let id = {
                let mut tree = host.tree.borrow_mut();
                if tree.held() >= playlibre_instance::MOST_INSTANCES {
                    return Err(mlua::Error::runtime("this game has too many instances"));
                }
                let model = tree
                    .create(ClassKind::Model, "Model")
                    .map_err(|e| mlua::Error::runtime(e.to_string()))?;
                if let Err(e) = playlibre_instance::place::insert_model(&mut tree, &text, model) {
                    let _ = tree.destroy(model);
                    return Err(mlua::Error::runtime(e.to_string()));
                }
                model
            };
            crate::bindings::push_instance(lua, id)
        })?,
    )?;
    // The phone's vibration motor, for HapticService.
    layer.set(
        "can_vibrate",
        lua.create_function(|lua, ()| Ok(crate::bindings::host(lua).world.borrow().devices.vibration))?,
    )?;
    layer.set(
        "set_vibration",
        lua.create_function(|lua, strength: f32| {
            crate::bindings::host(lua).world.borrow_mut().vibration = Some(strength.clamp(0.0, 1.0));
            Ok(())
        })?,
    )?;
    layer.set(
        "can_rumble",
        lua.create_function(|lua, ()| Ok(crate::bindings::host(lua).world.borrow().devices.rumble))?,
    )?;
    layer.set(
        "set_rumble",
        lua.create_function(|lua, (large, small): (f32, f32)| {
            crate::bindings::host(lua).world.borrow_mut().rumble =
                Some([large.clamp(0.0, 1.0), small.clamp(0.0, 1.0)]);
            Ok(())
        })?,
    )?;
    // Touches' InputBegan and InputEnded, which are the input service's own.
    layer.set(
        "fire_input",
        lua.create_function(|lua, (kind, obj, processed): (String, Value, bool)| {
            let signal = if kind == "began" {
                crate::bindings::SignalKind::InputBegan
            } else {
                crate::bindings::SignalKind::InputEnded
            };
            crate::bindings::fire(lua, signal, || {
                Ok([obj.clone(), Value::Boolean(processed)].into_iter().collect())
            });
            Ok(())
        })?,
    )?;
    layer.set(
        "camera_lens",
        lua.create_function(|lua, (obj, aspect): (Value, f32)| {
            let lens = crate::bindings::as_instance(&obj).map_or_else(Default::default, |id| {
                playlibre_instance::lens::Lens::of(&crate::bindings::host(lua).tree.borrow(), id)
            });
            let (w, h) = lens.half_extents(aspect);
            Ok((lens.orthographic, w, h))
        })?,
    )?;
    // A Motor6D's Transform, for the engine to pose its parts with.
    layer.set(
        "set_joint_transform",
        lua.create_function(|lua, (obj, x, y, z, rx, ry, rz): (Value, f32, f32, f32, f32, f32, f32)| {
            if let Some(id) = crate::bindings::as_instance(&obj) {
                let host = crate::bindings::host(lua);
                let mut tree = host.tree.borrow_mut();
                if let Some(here) = crate::bindings::turns_here(host, &tree, id) {
                    tree.note_transform(id, here);
                }
                let _ =
                    tree.set_extra(id, "TransformPosition", Some(PropertyValue::Vec3(Vec3::new(x, y, z))));
                let _ = tree.set_extra(
                    id,
                    "TransformOrientation",
                    Some(PropertyValue::Vec3(Vec3::new(rx, ry, rz))),
                );
            }
            Ok(())
        })?,
    )?;
    layer.set(
        "mesh_kept",
        lua.create_function(|lua, obj: Value| {
            let Some(id) = crate::bindings::as_instance(&obj) else { return Ok((None, Value::Nil)) };
            let tree = crate::bindings::host(lua).tree.borrow();
            let kind = tree.extra_text(id, names::MESH_TYPE).map(str::to_owned);
            let scale = match tree.get_extra(id, names::MESH_SCALE) {
                Ok(Some(PropertyValue::Vec3(v))) => crate::bindings::vector_value(v),
                _ => Value::Nil,
            };
            Ok((kind, scale))
        })?,
    )?;
    // A SpecialMesh's type and scale, for the engine to draw its part by.
    layer.set(
        "set_mesh_look",
        lua.create_function(
            |lua, (obj, kind, scale, offset, mesh, texture): (Value, String, Value, Value, String, String)| {
                if let Some(id) = crate::bindings::as_instance(&obj) {
                    let host = crate::bindings::host(lua);
                    let mut tree = host.tree.borrow_mut();
                    let vec = |v: &Value| crate::bindings::as_vector3(v).unwrap_or_default();
                    let text = |t: String| Some(PropertyValue::String(t));
                    let _ = tree.set_extra(id, names::MESH_TYPE, text(kind));
                    let _ = tree.set_extra(id, names::MESH_SCALE, Some(PropertyValue::Vec3(vec(&scale))));
                    let _ = tree.set_extra(id, "Offset", Some(PropertyValue::Vec3(vec(&offset))));
                    let _ = tree.set_extra(id, "MeshId", text(mesh));
                    let _ = tree.set_extra(id, "TextureId", text(texture));
                }
                Ok(())
            },
        )?,
    )?;
    layer.set(
        "make_solid",
        lua.create_function(|lua, (op, first, others): (String, Value, Vec<Value>)| {
            let Some(first) = crate::bindings::as_instance(&first) else { return Ok(MultiValue::new()) };
            let others: Vec<InstanceId> = others.iter().filter_map(crate::bindings::as_instance).collect();
            let op = match op.as_str() {
                "Subtract" => solid::Op::Subtract,
                "Intersect" => solid::Op::Intersect,
                _ => solid::Op::Union,
            };
            let host = crate::bindings::host(lua);
            let made = {
                let tree = host.tree.borrow();
                let at = |id| {
                    solid::frame_of(
                        tree.get_vec3(id, Property::Position).unwrap_or_default(),
                        tree.get_vec3(id, Property::Orientation).unwrap_or_default(),
                    )
                };
                let base = at(first);
                let operands: Vec<solid::Operand> = std::iter::once(first)
                    .chain(others.iter().copied().filter(|o| *o != first))
                    .filter(|id| tree.class(*id).is_ok_and(|c| c.is_physical()))
                    .map(|id| solid_operand(&tree, id, &base, at(id)))
                    .collect();
                solid::make(op, operands).map(|m| (m, base))
            };
            let Some((made, base)) = made else { return Ok(MultiValue::new()) };
            let p = base.point(made.centre);
            Ok(MultiValue::from_iter([
                Value::String(lua.create_string(&made.mesh_id)?),
                Value::Number(p.x),
                Value::Number(p.y),
                Value::Number(p.z),
                Value::Number(made.size.x),
                Value::Number(made.size.y),
                Value::Number(made.size.z),
            ]))
        })?,
    )?;
    layer.set(
        "set_solid",
        lua.create_function(|lua, (obj, mesh_id, negative): (Value, String, bool)| {
            if let Some(id) = crate::bindings::as_instance(&obj) {
                let host = crate::bindings::host(lua);
                let mut tree = host.tree.borrow_mut();
                let _ = tree.set(id, Property::MeshId, PropertyValue::String(mesh_id));
                let _ =
                    tree.set(id, Property::Shape, PropertyValue::Enum(EnumValue::Shape(PartShape::Block)));
                let class = if negative { "NegateOperation" } else { "UnionOperation" };
                let _ = tree.set_extra(id, names::STAND_IN, Some(PropertyValue::String(class.to_owned())));
            }
            Ok(())
        })?,
    )?;
    // A Physical DragDetector's pull on the part being dragged (see `DragGoal`).
    layer.set(
        "set_drag_goal",
        lua.create_function(
            |lua,
             (det, part, grip, target, turns, turn, resp, force, torque): (
                Value,
                Value,
                Value,
                Value,
                bool,
                Value,
                f32,
                f32,
                f32,
            )| {
                let (Some(det), Some(part)) =
                    (crate::bindings::as_instance(&det), crate::bindings::as_instance(&part))
                else {
                    return Ok(());
                };
                let vec = |v: &Value| crate::bindings::as_vector3(v).unwrap_or_default();
                let goal = crate::world::DragGoal {
                    part,
                    grip: vec(&grip),
                    target: vec(&target),
                    turn: turns.then(|| vec(&turn)),
                    responsiveness: if resp.is_finite() { resp.clamp(0.0, 1000.0) } else { 10.0 },
                    max_force: if force.is_nan() { 0.0 } else { force.abs() },
                    max_torque: if torque.is_nan() { 0.0 } else { torque.abs() },
                };
                crate::bindings::host(lua).world.borrow_mut().drag_goals.insert(det, goal);
                Ok(())
            },
        )?,
    )?;
    layer.set(
        "clear_drag_goal",
        lua.create_function(|lua, det: Value| {
            if let Some(det) = crate::bindings::as_instance(&det) {
                crate::bindings::host(lua).world.borrow_mut().drag_goals.remove(&det);
            }
            Ok(())
        })?,
    )?;
    layer.set(
        "set_3d_rendering",
        lua.create_function(|_, on: bool| {
            crate::RENDERING_3D.store(on, std::sync::atomic::Ordering::Relaxed);
            Ok(())
        })?,
    )?;
    layer.set(
        "move_along",
        lua.create_function(|lua, (humanoid, way): (Value, Value)| {
            if let (Some(id), Some(way)) =
                (crate::bindings::as_instance(&humanoid), crate::bindings::as_vector3(&way))
            {
                crate::world::move_along(lua, id, way);
            }
            Ok(())
        })?,
    )?;
    // The part a humanoid walks after (see `MoveTo`).
    layer.set(
        "walk_to_part",
        lua.create_function(|lua, obj: Value| {
            let Some(id) = crate::bindings::as_instance(&obj) else { return Ok(Value::Nil) };
            let part = match crate::bindings::host(lua)
                .tree
                .borrow()
                .get_extra(id, names::character::WALK_TO_PART)
            {
                Ok(Some(PropertyValue::Ref(Some(part)))) => part,
                _ => return Ok(Value::Nil),
            };
            Ok(Value::UserData(crate::bindings::push_instance(lua, part)?))
        })?,
    )?;
    // The material service's variants and per-material overrides (see
    // `playlibre_instance::surface`, which the renderer uses too).
    layer.set(
        "material_variant",
        lua.create_function(|lua, (_service, material, name): (Value, String, String)| {
            let Some(material) = playlibre_instance::surface::material_from_api_name(&material) else {
                return Ok(Value::Nil);
            };
            let found = {
                let host = crate::bindings::host(lua);
                let tree = host.tree.borrow();
                playlibre_instance::surface::Variants::gather(&tree).find(material, &name)
            };
            match found {
                Some(id) => Ok(Value::UserData(crate::bindings::push_instance(lua, id)?)),
                None => Ok(Value::Nil),
            }
        })?,
    )?;
    layer.set(
        "material_override",
        lua.create_function(|lua, (service, material): (Value, String)| {
            let Some(id) = crate::bindings::as_instance(&service) else { return Ok(String::new()) };
            let key = format!("{material}{}", playlibre_instance::surface::OVERRIDE_SUFFIX);
            Ok(match crate::bindings::host(lua).tree.borrow().get_extra(id, &key) {
                Ok(Some(PropertyValue::String(s))) => s,
                _ => String::new(),
            })
        })?,
    )?;
    layer.set(
        "set_material_override",
        lua.create_function(|lua, (service, material, name): (Value, String, String)| {
            let Some(id) = crate::bindings::as_instance(&service) else { return Ok(()) };
            if playlibre_instance::surface::material_from_api_name(&material).is_none() {
                return Err(mlua::Error::runtime(format!("{material} is not a valid Material")));
            }
            let key = format!("{material}{}", playlibre_instance::surface::OVERRIDE_SUFFIX);
            let value = (!name.is_empty()).then_some(PropertyValue::String(name));
            let _ = crate::bindings::host(lua).tree.borrow_mut().set_extra(id, &key, value);
            Ok(())
        })?,
    )?;
    // Player:HasAppearanceLoaded(): false only while the engine says the
    // character still waits for its look.
    layer.set(
        "appearance_loaded",
        lua.create_function(|lua, player: Value| {
            let Some(id) = crate::bindings::as_instance(&player) else { return Ok(true) };
            let waits =
                crate::bindings::host(lua).tree.borrow().get_extra(id, names::character::APPEARANCE_LOADED);
            Ok(!matches!(waits, Ok(Some(PropertyValue::Bool(false)))))
        })?,
    )?;
    layer.set(
        "bind_render_step",
        lua.create_function(|lua, (name, priority, f): (mlua::LuaString, f64, Function)| {
            crate::bindings::bind_render_step(lua, &name.as_bytes(), priority, f);
            Ok(())
        })?,
    )?;
    layer.set(
        "unbind_render_step",
        lua.create_function(|lua, name: mlua::LuaString| {
            crate::bindings::unbind_render_step(lua, &name.as_bytes());
            Ok(())
        })?,
    )?;
    // Whether a script drew on a picture: if not, the engine leaves this VM
    // alone there.
    layer.set(
        "picture_drawn",
        lua.create_function(|lua, ()| {
            crate::bindings::host(lua).drawn.set(true);
            Ok(())
        })?,
    )?;
    // A name for a new drawn picture, unique across every script runtime.
    layer.set("editable_key", lua.create_function(|_, ()| Ok(crate::drawn::new_key()))?)?;
    layer.set(
        "load_picture",
        lua.create_function(|lua, name: String| {
            let Some(([w, h], rgba)) = crate::drawn::load_picture(&name) else {
                return Ok((None, None, None));
            };
            Ok((Some(w), Some(h), Some(lua.create_buffer(rgba)?)))
        })?,
    )?;
    layer.set("load_mesh", lua.create_function(|_, name: String| Ok(crate::drawn::load_mesh(&name)))?)?;
    // A script's drawn picture changed: hand its pixels to the renderer.
    layer.set(
        "editable_store",
        lua.create_function(|lua, (key, w, h, pixels): (String, usize, usize, Option<mlua::Buffer>)| {
            let drawn = &crate::bindings::host(lua).drawn_keys;
            match pixels {
                Some(pixels) => drawn.store(key, [w, h], pixels.to_vec()),
                None => drawn.forget(&key),
            }
            Ok(())
        })?,
    )?;
    crate::bus::add_to_layer(lua, &layer)?;
    crate::web::add_to_layer(lua, &layer)?;
    crate::styles::add_to_layer(lua, &layer)?;
    let _ = crate::bindings::host(lua).every_step.set(EveryStep {
        flush_editables: layer.get("flush_editables")?,
        gui_selected: layer.get("gui_selected")?,
        mouse_behavior: layer.get("mouse_behavior")?,
        core_gui_enabled: layer.get("core_gui_enabled")?,
        fire_changed: layer.get("fire_changed")?,
    });
    lua.set_named_registry_value(LAYER_KEY, layer)?;
    lua.set_named_registry_value(GROUPS_KEY, lua.create_table()?)
}

/// Once the globals are frozen: `shared` (and `_G`) stay writable, since
/// scripts use them to share values.
pub(crate) fn after_sandbox(lua: &Lua) -> mlua::Result<()> {
    if let Value::Table(shared) = lua.globals().get::<Value>("shared")? {
        shared.set_readonly(false);
    }
    Ok(())
}

pub(crate) fn layer(lua: &Lua) -> mlua::Result<Table> {
    lua.named_registry_value(LAYER_KEY)
}

/// The layer's functions the engine calls every step, kept so that they
/// aren't looked up by name each time.
pub(crate) struct EveryStep {
    flush_editables: Function,
    gui_selected: Function,
    mouse_behavior: Function,
    core_gui_enabled: Function,
    fire_changed: Function,
}

fn every_step(lua: &Lua) -> mlua::Result<&EveryStep> {
    let kept = crate::bindings::host(lua).every_step.get();
    kept.ok_or_else(|| mlua::Error::runtime("the script layer isn't installed"))
}

pub(crate) fn call(lua: &Lua, name: &str, args: impl mlua::IntoLuaMulti) -> mlua::Result<()> {
    layer(lua)?.get::<Function>(name)?.call(args)
}

/// What requiring one of the engine's own modules (`PlayerModule` and its
/// `ControlModule` and `CameraModule`) gives back.
pub(crate) fn player_module(lua: &Lua, kind: String) -> mlua::Result<Function> {
    let made: Function = layer(lua)?.get("player_module")?;
    lua.create_function(move |_, ()| made.call::<Value>(kind.as_str()))
}

/// The class's name, the families it belongs to, and then "Instance".
/// `other` is the class an [`ClassKind::Other`] instance stands for.
fn groups(lua: &Lua, class: ClassKind, other: Option<&str>) -> mlua::Result<Table> {
    let cache: Table = lua.named_registry_value(GROUPS_KEY)?;
    let name = other.unwrap_or(names::class_name(class));
    if let Value::Table(t) = cache.get::<Value>(name)? {
        return Ok(t);
    }
    if let Some(other) = other
        && class == ClassKind::Other
    {
        // The class and everything it comes from, by the class database.
        let mut list = crate::reflection::lineage(other);
        if list.is_empty() {
            list.push("Instance");
        }
        let t = lua.create_sequence_from(list)?;
        cache.set(name, t.clone())?;
        return Ok(t);
    }
    // A stand-in has its own class's members first.
    let mut list: Vec<&str> = other.into_iter().collect();
    let mut current = Some(class);
    while let Some(c) = current {
        list.push(names::class_name(c));
        current = c.superclass();
    }
    for family in FAMILIES {
        let belongs = names::is_a_family(class, family)
            .unwrap_or_else(|| names::class_from_name(family).is_some_and(|f| class.is_a(f)));
        if belongs && !list.contains(family) {
            list.push(family);
        }
    }
    list.push("Instance");
    let t = lua.create_sequence_from(list)?;
    cache.set(name, t.clone())?;
    Ok(t)
}

/// Drops what scripts kept on destroyed instances.
pub(crate) fn forget(lua: &Lua, ids: &[InstanceId]) {
    let keys: Vec<String> = {
        let host = crate::bindings::host(lua);
        let mut kept = host.lenient_keys.borrow_mut();
        if kept.is_empty() {
            return;
        }
        let mut heard = host.fast.heard.borrow_mut();
        if !heard.is_empty() {
            ids.iter().for_each(|id| _ = heard.remove(id));
        }
        ids.iter().filter(|id| kept.remove(id)).map(|id| id.to_bits().to_string()).collect()
    };
    if keys.is_empty() {
        return;
    }
    let Ok(layer) = layer(lua) else { return };
    let Ok(forget) = layer.get::<Function>("forget") else { return };
    let _ = forget.call::<()>(keys);
}

fn instance_key(lua: &Lua, id: InstanceId) -> String {
    crate::bindings::host(lua).lenient_keys.borrow_mut().insert(id);
    id.to_bits().to_string()
}

/// A message for `actor` reached this VM: runs the handlers bound here.
pub(crate) fn actor_receive(
    lua: &Lua,
    actor: InstanceId,
    topic: &str,
    args: &serde_json::Value,
) -> mlua::Result<()> {
    let layer = layer(lua)?;
    let key = lua.create_string(actor.to_bits().to_string())?;
    let topic = lua.create_string(topic)?;
    if !layer.get::<Function>("actor_hears")?.call::<bool>((&key, &topic))? {
        return Ok(());
    }
    let receive: Function = layer.get("actor_receive")?;
    let mut all = crate::net::decode_args(lua, args)?;
    all.push_front(Value::String(topic));
    all.push_front(Value::String(key));
    receive.call::<()>(all)
}

/// `f`, made to desynchronize before each call (`ConnectParallel`).
pub(crate) fn in_parallel(lua: &Lua, f: Function) -> mlua::Result<Function> {
    layer(lua)?.get::<Function>("in_parallel")?.call(f)
}

fn lookup(lua: &Lua, key_id: String, obj: Value, key: &str, groups: Table) -> mlua::Result<Option<Value>> {
    let index: Function = layer(lua)?.get("index")?;
    let (found, value): (bool, Value) = index.call((key_id, obj, key, groups))?;
    Ok(found.then_some(value))
}

fn has_setter(lua: &Lua, class: &str, groups: &Table, key: &str) -> mlua::Result<bool> {
    let host = crate::bindings::host(lua);
    if let Some(&known) = host.setters.borrow().get(class).and_then(|keys| keys.get(key)) {
        return Ok(known);
    }
    let found: bool = layer(lua)?.get::<Function>("has_setter")?.call((groups.clone(), key))?;
    host.setters.borrow_mut().entry(class.to_owned()).or_default().insert(key.to_owned(), found);
    Ok(found)
}

fn store(
    lua: &Lua,
    key_id: String,
    obj: Value,
    key: &str,
    value: Value,
    groups: Table,
    known: bool,
) -> mlua::Result<bool> {
    let new_index: Function = layer(lua)?.get("new_index")?;
    new_index.call((key_id, obj, key, value, groups, known))
}

/// The API-style class name scripts see for an instance.
pub(crate) fn api_class(lua: &Lua, id: InstanceId, class: ClassKind) -> Cow<'static, str> {
    let host = crate::bindings::host(lua);
    let tree = host.tree.borrow();
    if class == ClassKind::Other
        && let Ok(PropertyValue::String(name)) = tree.get(id, Property::OtherClass)
    {
        return Cow::Owned(name);
    }
    match tree.extras(id).ok().and_then(|e| e.get(names::STAND_IN)) {
        Some(PropertyValue::String(name)) => Cow::Owned(name.clone()),
        _ => Cow::Borrowed(names::class_name(class)),
    }
}

/// The class a stand-in (such as a ViewportFrame made as a Frame) was
/// made as, kept under [`STAND_IN`].
pub(crate) fn stand_in_class(tree: &playlibre_instance::InstanceTree, id: InstanceId) -> Option<String> {
    tree.extra_text(id, names::STAND_IN).map(str::to_owned)
}

/// The lenient value of `key` on an instance, if the layer has one: a
/// value kept from a file, one a script set, the layer's own stand-in, or
/// the class's usual starting value.
pub(crate) fn index(
    lua: &Lua,
    id: InstanceId,
    class: ClassKind,
    obj: AnyUserData,
    key: &str,
) -> mlua::Result<Option<Value>> {
    let api_name = api_class(lua, id, class);
    if class == ClassKind::Camera && key == "Focus" {
        let follow = crate::bindings::host(lua).tree.borrow().get_extra(id, names::CAMERA_FOCUS);
        if let Ok(Some(PropertyValue::Vec3(p))) = follow {
            let cf = playlibre_instance::CFrame::new(p, playlibre_instance::Rotation::IDENTITY);
            return Ok(Some(Value::UserData(lua.create_userdata(crate::types::LuaCFrame(cf))?)));
        }
    }
    let kept = crate::bindings::host(lua).tree.borrow().get_extra(id, key).ok().flatten();
    let other = (api_name != names::class_name(class)).then_some(&*api_name);
    if let Some(kept) = kept {
        if matches!(kept, PropertyValue::Number(_) | PropertyValue::Bool(_) | PropertyValue::Vec3(_)) {
            note_plain(lua, &api_name, key, &groups(lua, class, other)?)?;
        }
        return crate::reflection::extra_to_lua(lua, &api_name, key, kept).map(Some);
    }
    let groups = groups(lua, class, other)?;
    if let Some(found) = lookup(lua, instance_key(lua, id), Value::UserData(obj), key, groups.clone())? {
        if matches!(found, Value::Number(_) | Value::Integer(_) | Value::Boolean(_) | Value::Vector(_)) {
            note_plain(lua, &api_name, key, &groups)?;
        }
        return crate::reflection::or_default(lua, &api_name, key, found).map(Some);
    }
    note_plain(lua, &api_name, key, &groups)?;
    crate::reflection::default_value(lua, &api_name, key)
}

/// Remembers what member `key` of `class` starts as, when it is a plain
/// number, boolean or vector the class database knows and the layer does nothing
/// more with: then it reads as what is kept on the instance or else that,
/// without asking the layer.
fn note_plain(lua: &Lua, class: &str, key: &str, groups: &Table) -> mlua::Result<()> {
    let fast = &crate::bindings::host(lua).fast;
    if fast.knows_plain(class, key) {
        return Ok(());
    }
    let plain = |value| match value {
        Value::Boolean(b) => Some(PropertyValue::Bool(b)),
        Value::Number(n) => Some(PropertyValue::Number(n)),
        Value::Integer(n) => Some(PropertyValue::Number(n as f64)),
        Value::Vector(v) => Some(PropertyValue::Vec3(Vec3::new(v.x(), v.y(), v.z()))),
        _ => None,
    };
    let mut start = crate::reflection::default_value(lua, class, key)?.and_then(plain);
    if start.is_some() {
        let (more, value): (bool, Value) =
            layer(lua)?.get::<Function>("plain_start")?.call((groups.clone(), key))?;
        if more {
            start = None;
        } else if !value.is_nil() {
            start = plain(value);
        }
    }
    fast.note_plain(class, key, start);
    Ok(())
}

/// Sets `key` on an instance through the layer; false when neither it nor
/// the class database knows `key`.
pub(crate) fn new_index(
    lua: &Lua,
    id: InstanceId,
    class: ClassKind,
    obj: AnyUserData,
    key: &str,
    value: Value,
) -> mlua::Result<bool> {
    let api_name = api_class(lua, id, class);
    let host = crate::bindings::host(lua);
    if host.fast.plain_settable(&api_name, key)
        && let Some(plain) = crate::reflection::extra_from_lua(&api_name, key, &value)
    {
        let _ = host.tree.borrow_mut().set_extra(id, key, plain);
        fire_changed(lua, id, key)?;
        return Ok(true);
    }
    let other = (api_name != names::class_name(class)).then_some(&*api_name);
    let groups = groups(lua, class, other)?;
    let kept = host.tree.borrow().get_extra(id, key).ok().flatten().is_some();
    let in_database = crate::reflection::has_property(&api_name, key);
    if kept || in_database {
        if has_setter(lua, &api_name, &groups, key)? {
            // The layer has its own handling: it owns the value.
            if kept {
                let _ = host.tree.borrow_mut().set_extra(id, key, None);
            }
            return store(lua, instance_key(lua, id), Value::UserData(obj), key, value, groups, in_database);
        }
        // Plain values are kept on the instance, so saving keeps them.
        let plain = crate::reflection::extra_from_lua(&api_name, key, &value)
            .or_else(|| crate::items::rich_from_lua(lua, &value).map(Some));
        if let Some(plain) = plain {
            let _ = host.tree.borrow_mut().set_extra(id, key, plain);
            if in_database {
                note_plain(lua, &api_name, key, &groups)?;
                if !crate::reflection::has_range(&api_name, key) {
                    host.fast.note_plain_set(&api_name, key);
                }
            }
            fire_changed(lua, id, key)?;
            return Ok(true);
        }
        let _ = host.tree.borrow_mut().set_extra(id, key, None);
        // From here on some instance's value is with the layer.
        host.fast.note_plain(&api_name, key, None);
    }
    store(lua, instance_key(lua, id), Value::UserData(obj), key, value, groups, in_database)
}

/// Puts accessories that scripts drop into the character `model` on it
/// (see `watch` in outfits.luau).
pub(crate) fn watch_character(lua: &Lua, model: InstanceId) -> mlua::Result<()> {
    let watch: Function = layer(lua)?.get("watch_character")?;
    watch.call::<()>(crate::bindings::push_instance(lua, model)?)
}

/// The lenient value of `key` on a service object (one that isn't an
/// instance), or a "not a valid member" error.
pub(crate) fn service_index(lua: &Lua, service: &str, obj: AnyUserData, key: &str) -> mlua::Result<Value> {
    let groups = lua.create_sequence_from([service])?;
    let key_id = format!("service:{service}");
    match lookup(lua, key_id.clone(), Value::UserData(obj), key, groups)? {
        Some(value) => crate::reflection::or_default(lua, service, key, value),
        None if let Some(value) = common(lua, &key_id, service, key)? => Ok(value),
        None if crate::reflection::has_property(service, key) => {
            Ok(crate::reflection::default_value(lua, service, key)?.unwrap_or(Value::Nil))
        }
        None => Err(mlua::Error::runtime(format!("{key} is not a valid member of {service}"))),
    }
}

/// Members every instance has (GetPropertyChangedSignal, attributes,
/// IsA, FindFirstChild...), for service objects that aren't instances.
fn common(lua: &Lua, key_id: &str, service: &str, key: &str) -> mlua::Result<Option<Value>> {
    let (found, value): (bool, Value) =
        layer(lua)?.get::<Function>("common")?.call((key_id, service, key))?;
    Ok(found.then_some(value))
}

/// Sets `key` on a service object through the layer.
pub(crate) fn service_new_index(
    lua: &Lua,
    service: &str,
    obj: AnyUserData,
    key: &str,
    value: Value,
) -> mlua::Result<()> {
    let groups = lua.create_sequence_from([service])?;
    let known = crate::reflection::has_property(service, key);
    if store(lua, format!("service:{service}"), Value::UserData(obj), key, value, groups, known)? {
        Ok(())
    } else {
        Err(mlua::Error::runtime(format!("{key} is not a valid member of {service}")))
    }
}

/// Gives a service object's type the lenient layer's members for `service`.
pub(crate) fn add_service_members<T: mlua::UserData, M: mlua::UserDataMethods<T>>(
    methods: &mut M,
    service: &'static str,
) {
    methods.add_meta_function(mlua::MetaMethod::Index, move |lua, (obj, key): (AnyUserData, String)| {
        service_index(lua, service, obj, &key)
    });
    methods.add_meta_function(
        mlua::MetaMethod::NewIndex,
        move |lua, (obj, key, value): (AnyUserData, String, Value)| {
            service_new_index(lua, service, obj, &key, value)
        },
    );
}

/// Gives a plain object's type (a tween, an animation track) the lenient
/// layer's members for `class` and what every instance has, kept per object.
pub(crate) fn add_object_members<T: mlua::UserData + 'static, M: mlua::UserDataMethods<T>>(
    methods: &mut M,
    class: &'static str,
    key: fn(&T) -> String,
) {
    methods.add_meta_function(mlua::MetaMethod::Index, move |lua, (obj, k): (AnyUserData, String)| {
        let key_id = key(&*obj.borrow::<T>()?);
        let groups = lua.create_sequence_from([class])?;
        if let Some(v) = lookup(lua, key_id.clone(), Value::UserData(obj), &k, groups)? {
            return crate::reflection::or_default(lua, class, &k, v);
        }
        match common(lua, &key_id, class, &k)? {
            Some(v) => Ok(v),
            None if crate::reflection::has_property(class, &k) => {
                Ok(crate::reflection::default_value(lua, class, &k)?.unwrap_or(Value::Nil))
            }
            None => Err(mlua::Error::runtime(format!("{k} is not a valid member of {class}"))),
        }
    });
    methods.add_meta_function(
        mlua::MetaMethod::NewIndex,
        move |lua, (obj, k, value): (AnyUserData, String, Value)| {
            let key_id = key(&*obj.borrow::<T>()?);
            let groups = lua.create_sequence_from([class])?;
            let known = crate::reflection::has_property(class, &k);
            if store(lua, key_id, Value::UserData(obj), &k, value, groups, known)? {
                Ok(())
            } else {
                Err(mlua::Error::runtime(format!("{k} is not a valid member of {class}")))
            }
        },
    );
}

/// A service playlibre only stands in for, if `name` is one.
pub(crate) fn service(lua: &Lua, name: &str) -> mlua::Result<Option<Value>> {
    let make: Function = layer(lua)?.get("service")?;
    let made: Value = make.call(name)?;
    Ok(if made.is_nil() { None } else { Some(made) })
}

/// The event that fires when member `key` of an instance changes, for
/// members that aren't saved properties.
pub(crate) fn changed_signal(lua: &Lua, id: InstanceId, key: &str) -> mlua::Result<Value> {
    if key == "LocalTransparencyModifier" {
        crate::bindings::host(lua).fast.fade_heard.set(true);
    }
    {
        let mut heard = crate::bindings::host(lua).fast.heard.borrow_mut();
        let keys = heard.entry(id).or_default();
        if !keys.iter().any(|k| **k == *key) {
            keys.push(key.into());
        }
    }
    if WORKED_SIZES.contains(&key) {
        let now = worked_size(lua, id, key);
        let mut heard = crate::bindings::host(lua).sizes_heard.borrow_mut();
        if !heard.iter().any(|(i, k, _)| *i == id && *k == key) {
            heard.push((id, key.to_owned(), now));
        }
    }
    layer(lua)?.get::<Function>("changed_signal")?.call((instance_key(lua, id), key))
}

/// An object, the size of it that is listened to and what that last was.
pub(crate) type Heard = (InstanceId, String, Option<[f32; 2]>);

/// Sizes worked out from what's in a GUI object rather than kept.
const WORKED_SIZES: [&str; 7] = [
    "AbsoluteContentSize",
    "AbsoluteCanvasSize",
    "AbsoluteWindowSize",
    "AbsoluteCellSize",
    "AbsoluteCellCount",
    "TextBounds",
    "TextFits",
];

fn worked_size(lua: &Lua, id: InstanceId, key: &str) -> Option<[f32; 2]> {
    let object = crate::bindings::push_instance(lua, id).ok()?;
    let value = mlua::ObjectLike::get::<Value>(&object, key).ok()?;
    match value {
        Value::Boolean(b) => Some([f32::from(b), 0.0]),
        v => crate::types::as_vector2(&v).map(|v| [v.x, v.y]),
    }
}

/// Fires the change events of worked out sizes scripts listen to. `moved`
/// is whether anything was drawn elsewhere or in another size than before.
pub(crate) fn sizes_changed(lua: &Lua, moved: bool) {
    let host = crate::bindings::host(lua);
    if host.sizes_heard.borrow().is_empty() {
        return;
    }
    host.sizes_heard.borrow_mut().retain(|(id, _, _)| host.tree.borrow().class(*id).is_ok());
    let heard = host.sizes_heard.borrow().clone();
    for (id, key, before) in heard {
        if !moved && !key.starts_with("Text") {
            continue;
        }
        let now = worked_size(lua, id, &key);
        if now == before {
            continue;
        }
        if let Some(h) = host.sizes_heard.borrow_mut().iter_mut().find(|h| h.0 == id && h.1 == key) {
            h.2 = now;
        }
        let _ = fire_changed(lua, id, &key);
    }
}

/// Fires [`changed_signal`] for `key`, if a script asked for it.
pub(crate) fn input_action_input(
    lua: &Lua,
    object: &Value,
    began: bool,
    processed: bool,
) -> mlua::Result<()> {
    layer(lua)?.get::<Function>("input_action_input")?.call((object, began, processed))
}

pub(crate) fn input_action_changed(lua: &Lua, object: &Value) -> mlua::Result<()> {
    layer(lua)?.get::<Function>("input_action_changed")?.call(object)
}

pub(crate) fn fire_changed(lua: &Lua, id: InstanceId, key: &str) -> mlua::Result<()> {
    if !may_hear(crate::bindings::host(lua), id, key) {
        return Ok(());
    }
    every_step(lua)?.fire_changed.call((instance_key(lua, id), key))
}

/// Whether anything in the layer may care that `key` of `id` changed: a
/// script asked for its event, or it is of a class the layer makes
/// itself (such as input actions).
fn may_hear(host: &crate::bindings::Host, id: InstanceId, key: &str) -> bool {
    host.tree.borrow().plain_class(id).is_none_or(|class| class == ClassKind::Other)
        || host.fast.is_heard(id, key.as_bytes())
}

/// Hands the pictures scripts drew since the last call to the renderer.
/// Passes a finger's touch to the layer (see `L.touch_event`).
pub(crate) fn touch_event(
    lua: &Lua,
    id: u64,
    phase: &str,
    x: f32,
    y: f32,
    processed: bool,
    time: f64,
) -> mlua::Result<()> {
    // Lua numbers are doubles: keep the finger's number small enough to be exact.
    let id = (id % (1 << 40)) as f64;
    layer(lua)?.get::<Function>("touch_event")?.call((id, phase, x, y, processed, time))
}

/// One step of a player's drag (see `L.drag_event`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn drag_event(
    lua: &Lua,
    detector: InstanceId,
    player: Option<InstanceId>,
    phase: crate::DragPhase,
    part: InstanceId,
    at: [Vec3; 3],
    key: bool,
    moves: bool,
) -> mlua::Result<()> {
    let detector = crate::bindings::push_instance(lua, detector)?;
    let player = match player {
        Some(p) => Value::UserData(crate::bindings::push_instance(lua, p)?),
        None => Value::Nil,
    };
    let part = crate::bindings::push_instance(lua, part)?;
    let [hit, origin, dir] = at.map(crate::bindings::vector_value);
    layer(lua)?.get::<Function>("drag_event")?.call((
        detector,
        player,
        phase.name(),
        part,
        hit,
        origin,
        dir,
        key,
        moves,
    ))
}

/// One step of the player dragging a GUI object (see `L.gui_drag`), with
/// the pointer at (x, y) on the screen.
pub(crate) fn gui_drag(
    lua: &Lua,
    object: InstanceId,
    phase: crate::DragPhase,
    (x, y): (f32, f32),
    moves: bool,
) -> mlua::Result<()> {
    let object = crate::bindings::push_instance(lua, object)?;
    layer(lua)?.get::<Function>("gui_drag")?.call((object, phase.name(), x, y - crate::GUI_INSET, moves))
}

/// `player` left: they let go of anything they were dragging.
pub(crate) fn drag_player_left(lua: &Lua, player: InstanceId) -> mlua::Result<()> {
    let player = crate::bindings::push_instance(lua, player)?;
    layer(lua)?.get::<Function>("drag_player_left")?.call(player)
}

/// `player` typed `text` in the chat box (see `L.player_chatted`).
pub(crate) fn player_chatted(lua: &Lua, player: InstanceId, text: &str) -> mlua::Result<()> {
    let player = crate::bindings::push_instance(lua, player)?;
    layer(lua)?.get::<Function>("player_chatted")?.call((player, text))
}

pub(crate) fn touch_tick(lua: &Lua, time: f64) -> mlua::Result<()> {
    layer(lua)?.get::<Function>("touch_tick")?.call(time)
}

/// The GUI object selected for moving round with a controller (the GUI
/// service's SelectedObject), if any.
pub(crate) fn gui_selected(lua: &Lua) -> Option<InstanceId> {
    let v: Value = every_step(lua).and_then(|l| l.gui_selected.call(())).ok()?;
    crate::bindings::as_instance(&v)
}

/// Moves the GUI selection: `"Up"`, `"Down"`, `"Left"` or `"Right"` to the
/// next object that way, `"Toggle"` to start or stop, `"Clear"` to stop.
pub(crate) fn gui_navigate(lua: &Lua, how: &str) -> mlua::Result<()> {
    layer(lua)?.get::<Function>("gui_navigate")?.call(how)
}

pub(crate) fn touch_controls_shown(lua: &Lua) -> bool {
    let scripted = crate::services::local_player(lua).is_some_and(|player| {
        let tree = crate::bindings::host(lua).tree.borrow();
        kept_choice(&tree, player, "DevTouchMovementMode", "DevTouchMovementMode", "Scriptable")
    });
    layer(lua).and_then(|l| l.get::<Function>("touch_controls_shown")?.call(scripted)).unwrap_or(true)
}

/// Whether the setting `key` kept on an instance is `item` of the
/// enumeration `kind`.
fn kept_choice(
    tree: &playlibre_instance::InstanceTree,
    id: InstanceId,
    key: &str,
    kind: &str,
    item: &str,
) -> bool {
    match tree.extras(id).ok().and_then(|extras| extras.get(key)) {
        Some(PropertyValue::Number(n)) => crate::reflection::enum_number(kind, item) == Some(*n as u32),
        Some(PropertyValue::String(text)) => text == item,
        _ => false,
    }
}

/// The local player's camera: whether it is held in first person
/// (`CameraMode.LockFirstPerson`), and how close and far it may zoom.
pub(crate) fn camera_settings(lua: &Lua) -> (bool, f32, f32) {
    let player = crate::services::local_player(lua);
    let tree = crate::bindings::host(lua).tree.borrow();
    let mut settings = (false, 0.5_f32, 400.0_f32);
    for id in [tree.service(ClassKind::StarterPlayer), player].into_iter().flatten() {
        let distance = |key: &str| match tree.extras(id).ok()?.get(key)? {
            PropertyValue::Number(n) => Some(*n as f32),
            _ => None,
        };
        settings.0 |= kept_choice(&tree, id, "CameraMode", "CameraMode", "LockFirstPerson");
        settings.1 = settings.1.max(distance("CameraMinZoomDistance").unwrap_or(0.5));
        settings.2 = settings.2.min(distance("CameraMaxZoomDistance").unwrap_or(400.0));
    }
    settings
}

/// Whether scripts left the on-screen part `kind`, such as "Chat", on.
pub(crate) fn core_gui_enabled(lua: &Lua, kind: &str) -> bool {
    let host = crate::bindings::host(lua);
    {
        let world = host.world.borrow();
        let at = world.core_gui_changes;
        if let Some(&(_, seen, on)) = world.core_gui_seen.iter().find(|(k, _, _)| k == kind)
            && seen == at
        {
            return on;
        }
    }
    let on = every_step(lua).and_then(|l| l.core_gui_enabled.call(kind)).unwrap_or(true);
    let mut world = host.world.borrow_mut();
    let at = world.core_gui_changes;
    match world.core_gui_seen.iter_mut().find(|(k, _, _)| k == kind) {
        Some(seen) => (seen.1, seen.2) = (at, on),
        None => world.core_gui_seen.push((kind.to_owned(), at, on)),
    }
    on
}

/// Whether a script may hold something of the layer's on `id`: an event of
/// its, or a value only the layer keeps.
pub(crate) fn has_kept(lua: &Lua, id: InstanceId) -> bool {
    crate::bindings::host(lua).lenient_keys.borrow().contains(&id)
}

/// What the mouse looks through, with all in it: its `TargetFilter`.
pub(crate) fn mouse_filter(lua: &Lua) -> Option<InstanceId> {
    let filter = layer(lua).and_then(|l| l.get::<Function>("mouse_filter")?.call::<Value>(())).ok()?;
    crate::bindings::as_instance(&filter)
}

/// The picture the mouse pointer is drawn as (empty for the usual one).
pub(crate) fn mouse_icon(lua: &Lua, detectors: bool) -> Option<String> {
    layer(lua).and_then(|l| l.get::<Function>("mouse_icon")?.call(detectors)).ok()
}

pub(crate) fn mouse_behavior(lua: &Lua) -> (String, bool) {
    every_step(lua).and_then(|l| l.mouse_behavior.call(())).unwrap_or_else(|_| ("Default".into(), true))
}

pub(crate) fn flush_drawn(lua: &Lua) -> mlua::Result<()> {
    if !crate::bindings::host(lua).drawn.replace(false) {
        return Ok(());
    }
    every_step(lua)?.flush_editables.call(())
}

/// Fires an object's mouse event `key` (such as `MouseButton1Down`) with
/// the mouse position, if a script asked for it.
/// Fires `signal` of the layer's service `name` with `args`.
pub(crate) fn fire_service_signal(
    lua: &Lua,
    name: &str,
    signal: &str,
    args: impl mlua::IntoLuaMulti,
) -> mlua::Result<()> {
    let args = args.into_lua_multi(lua)?;
    let mut all = MultiValue::new();
    all.push_back(Value::String(lua.create_string(name)?));
    all.push_back(Value::String(lua.create_string(signal)?));
    all.extend(args);
    layer(lua)?.get::<Function>("fire_service_signal")?.call::<()>(all)
}

/// Fires event `key` of a service made in Rust (such as the input
/// service), whose events the layer keeps, if a script asked for it.
pub(crate) fn fire_service_event(
    lua: &Lua,
    service: &str,
    key: &str,
    args: impl mlua::IntoLuaMulti,
) -> mlua::Result<()> {
    let mut all = MultiValue::new();
    all.push_back(Value::String(lua.create_string(format!("service:{service}"))?));
    all.push_back(Value::String(lua.create_string(key)?));
    all.extend(args.into_lua_multi(lua)?);
    layer(lua)?.get::<Function>("fire_event")?.call::<()>(all)
}

pub(crate) fn fire_mouse(lua: &Lua, id: InstanceId, key: &str) -> mlua::Result<()> {
    layer(lua)?.get::<Function>("fire_mouse")?.call((instance_key(lua, id), key))
}

pub(crate) fn prompt_shown(lua: &Lua, prompt: InstanceId, shown: bool) -> Vec<crate::ScriptError> {
    let fired = (|| -> mlua::Result<()> {
        let obj = crate::bindings::push_instance(lua, prompt)?;
        layer(lua)?.get::<Function>("prompt_shown")?.call::<()>((obj, shown))
    })();
    if let Err(err) = fired {
        crate::bindings::host(lua)
            .errors
            .borrow_mut()
            .push(crate::ScriptError { script: "ProximityPrompt".to_owned(), message: err.to_string() });
    }
    crate::bindings::take_errors(lua)
}

pub(crate) fn video_event(lua: &Lua, frame: InstanceId, event: &str, video: &str) -> Vec<crate::ScriptError> {
    let fired = lua
        .create_string(video)
        .and_then(|v| fire_event(lua, frame, event, MultiValue::from_iter([Value::String(v)])));
    if let Err(err) = fired {
        crate::bindings::host(lua)
            .errors
            .borrow_mut()
            .push(crate::ScriptError { script: "VideoFrame".to_owned(), message: err.to_string() });
    }
    crate::bindings::take_errors(lua)
}

/// The engine heard an audio player reach its end.
pub(crate) fn audio_ended(lua: &Lua, id: InstanceId) -> mlua::Result<()> {
    let obj = crate::bindings::push_instance(lua, id)?;
    layer(lua)?.get::<Function>("audio_ended")?.call::<()>(obj)
}

pub(crate) fn fire_event(lua: &Lua, id: InstanceId, key: &str, args: MultiValue) -> mlua::Result<()> {
    let mut all = MultiValue::new();
    all.push_back(Value::String(lua.create_string(instance_key(lua, id))?));
    all.push_back(Value::String(lua.create_string(key)?));
    all.extend(args);
    layer(lua)?.get::<Function>("fire_event")?.call::<()>(all)
}

/// Gives a service made as a plain table (see compat.rs) the rest of its
/// members: the layer's extras for it, what every instance has, and the
/// class database's properties. Anything else is "not a valid member".
pub(crate) fn dress_service(lua: &Lua, t: &Table, name: &'static str) -> mlua::Result<()> {
    let meta = lua.create_table()?;
    meta.set("__typeof", "Instance")?;
    meta.set(
        "__index",
        layer(lua)?.get::<Function>("service_reader")?.call::<Function>((
            name,
            lua.create_function(move |lua, (_t, key): (Value, String)| {
                let (found, value): (bool, Value) =
                    layer(lua)?.get::<Function>("service_extra")?.call((name, key.as_str()))?;
                if found {
                    return crate::reflection::or_default(lua, name, &key, value);
                }
                if crate::reflection::has_property(name, &key) {
                    return Ok(crate::reflection::default_value(lua, name, &key)?.unwrap_or(Value::Nil));
                }
                Err(mlua::Error::runtime(format!("{key} is not a valid member of {name}")))
            })?,
        ))?,
    )?;
    meta.set(
        "__newindex",
        lua.create_function(move |lua, (t, key, value): (Table, String, Value)| {
            let known: bool = layer(lua)?.get::<Function>("service_extra_set")?.call((
                name,
                key.as_str(),
                value.clone(),
            ))?;
            if !known {
                t.raw_set(key, value)?;
            }
            Ok(())
        })?,
    )?;
    meta.set("__tostring", lua.create_function(move |_, _: Value| Ok(name))?)?;
    t.set_metatable(Some(meta))?;
    Ok(())
}

/// A new event made in Lua, which fires when a script fires it.
pub(crate) fn new_signal(lua: &Lua) -> mlua::Result<Value> {
    layer(lua)?.get::<Function>("signal")?.call(())
}

/// Pages of `rows` (a list), `size` to a page, like the documented `Pages` objects.
pub(crate) fn list_pages(lua: &Lua, rows: Table, size: usize) -> mlua::Result<Value> {
    layer(lua)?.get::<Function>("list_pages")?.call((rows, size.max(1)))
}

pub(crate) struct LooseItem {
    pub(crate) name: String,
    value: i64,
    enum_type: Value,
    pub(crate) enum_name: String,
}

impl mlua::UserData for LooseItem {
    fn add_fields<F: mlua::UserDataFields<Self>>(fields: &mut F) {
        use names::enum_item::*;
        fields.add_field_method_get(NAME, |_, this| Ok(this.name.clone()));
        fields.add_field_method_get(VALUE, |_, this| Ok(this.value));
        fields.add_field_method_get(ENUM_TYPE, |_, this| Ok(this.enum_type.clone()));
        fields.add_meta_field(mlua::MetaMethod::Type, TYPE_NAME);
    }

    fn add_methods<M: mlua::UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method(names::enum_item::IS_A, |_, this, name: String| Ok(this.enum_name == name));
        methods.add_meta_method(mlua::MetaMethod::ToString, |_, this, ()| {
            Ok(format!("Enum.{}.{}", this.enum_name, this.name))
        });
    }
}

fn lua_error_text(err: &mlua::Error) -> String {
    match err {
        mlua::Error::RuntimeError(msg) => msg.clone(),
        mlua::Error::CallbackError { cause, .. } => lua_error_text(cause),
        mlua::Error::BadArgument { to, pos, cause, .. } => match to {
            Some(to) => format!("invalid argument #{pos} to '{to}' ({})", lua_error_text(cause)),
            None => format!("invalid argument #{pos} ({})", lua_error_text(cause)),
        },
        other => other.to_string(),
    }
}

const TYPED: [&str; 4] = ["InstanceHandle", "SecurityCapabilities", "User", "CatalogSearchParams"];

/// A value type made in the layer, so `typeof` gives its name.
struct Typed<const N: usize>(Function, Function);

impl<const N: usize> mlua::UserData for Typed<N> {
    fn add_fields<F: mlua::UserDataFields<Self>>(fields: &mut F) {
        fields.add_meta_field(mlua::MetaMethod::Type, TYPED[N]);
    }

    fn add_methods<M: mlua::UserDataMethods<Self>>(methods: &mut M) {
        methods
            .add_meta_method(mlua::MetaMethod::Index, |_, this, (key,): (Value,)| this.0.call::<Value>(key));
        methods.add_meta_method(mlua::MetaMethod::NewIndex, |_, this, (key, value): (Value, Value)| {
            this.1.call::<()>((key, value))
        });
        methods.add_meta_method(mlua::MetaMethod::ToString, |_, _, ()| Ok(TYPED[N]));
    }
}

/// Puts the text of each input action label (drawn as a text label) on it.
pub(crate) fn refresh_action_labels(lua: &Lua) -> Vec<crate::ScriptError> {
    let labels: Vec<InstanceId> = {
        let host = crate::bindings::host(lua);
        let tree = host.tree.borrow();
        tree.stand_ins(ClassKind::TextLabel, "InputActionLabel")
    };
    if labels.is_empty() {
        return Vec::new();
    }
    let fired = (|| -> mlua::Result<()> {
        let list = lua.create_table()?;
        for id in &labels {
            list.push(crate::bindings::push_instance(lua, *id)?)?;
        }
        let images: Vec<String> = layer(lua)?.get::<Function>("refresh_action_labels")?.call(list)?;
        let host = crate::bindings::host(lua);
        let mut tree = host.tree.borrow_mut();
        for (id, image) in labels.into_iter().zip(images) {
            let image = (!image.is_empty()).then_some(PropertyValue::String(image));
            if tree.get_extra(id, names::ACTION_LABEL_IMAGE).ok().flatten() != image {
                let _ = tree.set_extra(id, names::ACTION_LABEL_IMAGE, image);
            }
        }
        Ok(())
    })();
    if let Err(err) = fired {
        crate::bindings::host(lua)
            .errors
            .borrow_mut()
            .push(crate::ScriptError { script: "InputActionLabel".to_owned(), message: err.to_string() });
    }
    crate::bindings::take_errors(lua)
}
