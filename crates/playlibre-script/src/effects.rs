//! Value types for visual effects (NumberRange, NumberSequence,
//! ColorSequence and their keypoints) and `ParticleEmitter:Emit`.
//!
//! Particle properties are stored simply: a range is a pair of numbers,
//! and a sequence given to a colour or number property keeps its first
//! value there and the whole curve beside it.

use mlua::{Lua, MetaMethod, Table, UserData, UserDataFields, UserDataMethods, Value};
use playlibre_instance::{
    ClassKind, Color3, InstanceId, InstanceTree, Property, PropertyValue, Vec2, curves,
};

use crate::bindings::{LuaColor3, as_number, host};
use crate::names::{self, constructors, effects};

pub(crate) fn same<T: UserData + PartialEq + 'static>(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::UserData(a), Value::UserData(b)) => {
            matches!((a.borrow::<T>(), b.borrow::<T>()), (Ok(a), Ok(b)) if *a == *b)
        }
        _ => false,
    }
}

fn err(message: impl Into<String>) -> mlua::Error {
    mlua::Error::runtime(message.into())
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct LuaNumberRange(pub(crate) Vec2);

impl UserData for LuaNumberRange {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        fields.add_field_method_get(effects::MIN, |_, this| Ok(this.0.x));
        fields.add_field_method_get(effects::MAX, |_, this| Ok(this.0.y));
        fields.add_meta_field(MetaMethod::Type, effects::NUMBER_RANGE);
    }

    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_meta_function(MetaMethod::Eq, |_, (a, b): (Value, Value)| Ok(same::<LuaNumberRange>(&a, &b)));
        m.add_meta_method(MetaMethod::ToString, |_, this, ()| Ok(format!("{} {}", this.0.x, this.0.y)));
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct NumberKeypoint(f32, f32, f32);

impl UserData for NumberKeypoint {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        fields.add_field_method_get(effects::TIME, |_, this| Ok(this.0));
        fields.add_field_method_get(effects::VALUE, |_, this| Ok(this.1));
        fields.add_field_method_get("Envelope", |_, this| Ok(this.2));
        fields.add_meta_field(MetaMethod::Type, effects::NUMBER_KEYPOINT);
    }

    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_meta_function(MetaMethod::Eq, |_, (a, b): (Value, Value)| Ok(same::<NumberKeypoint>(&a, &b)));
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct ColorKeypoint(f32, Color3);

impl UserData for ColorKeypoint {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        fields.add_field_method_get(effects::TIME, |_, this| Ok(this.0));
        fields.add_field_method_get(effects::VALUE, |_, this| Ok(LuaColor3(this.1)));
        fields.add_meta_field(MetaMethod::Type, effects::COLOR_KEYPOINT);
    }

    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_meta_function(MetaMethod::Eq, |_, (a, b): (Value, Value)| Ok(same::<ColorKeypoint>(&a, &b)));
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct LuaNumberSequence(pub(crate) Vec<(f32, f32)>);

impl UserData for LuaNumberSequence {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        fields.add_field_method_get(effects::KEYPOINTS, |_, this| {
            Ok(this.0.iter().map(|&(t, v)| NumberKeypoint(t, v, 0.0)).collect::<Vec<_>>())
        });
        fields.add_meta_field(MetaMethod::Type, effects::NUMBER_SEQUENCE);
    }

    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_meta_function(MetaMethod::Eq, |_, (a, b): (Value, Value)| {
            Ok(same::<LuaNumberSequence>(&a, &b))
        });
        m.add_meta_method(MetaMethod::ToString, |_, this, ()| {
            Ok(this.0.iter().map(|(t, v)| format!("{t} {v} 0")).collect::<Vec<_>>().join(" "))
        });
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct LuaColorSequence(pub(crate) Vec<(f32, Color3)>);

impl UserData for LuaColorSequence {
    fn add_fields<F: UserDataFields<Self>>(fields: &mut F) {
        fields.add_field_method_get(effects::KEYPOINTS, |_, this| {
            Ok(this.0.iter().map(|&(t, c)| ColorKeypoint(t, c)).collect::<Vec<_>>())
        });
        fields.add_meta_field(MetaMethod::Type, effects::COLOR_SEQUENCE);
    }

    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        m.add_meta_function(MetaMethod::Eq, |_, (a, b): (Value, Value)| Ok(same::<LuaColorSequence>(&a, &b)));
        m.add_meta_method(MetaMethod::ToString, |_, this, ()| {
            let points: Vec<String> =
                this.0.iter().map(|(t, c)| format!("{t} {} {} {} 0", c.r, c.g, c.b)).collect();
            Ok(points.join(" "))
        });
    }
}

fn as_color(value: &Value) -> Option<Color3> {
    match value {
        Value::UserData(ud) => ud.borrow::<LuaColor3>().ok().map(|c| c.0),
        _ => None,
    }
}

/// Properties that scripts see as a `NumberRange`.
pub(crate) fn is_range(property: Property) -> bool {
    matches!(property, Property::Lifetime | Property::Speed)
}

/// How a stored value looks to scripts, when it isn't the usual way.
pub(crate) fn to_lua(lua: &Lua, property: Property, value: &PropertyValue) -> mlua::Result<Option<Value>> {
    match value {
        PropertyValue::Vec2(v) if is_range(property) => {
            Ok(Some(Value::UserData(lua.create_userdata(LuaNumberRange(*v))?)))
        }
        _ => Ok(None),
    }
}

/// A script value for `property` that only effects accept: a range, or a
/// sequence standing in for its first value.
pub(crate) fn from_lua(property: Property, value: &Value) -> Option<PropertyValue> {
    if is_range(property) {
        if let Some(n) = as_number(value) {
            return Some(PropertyValue::Vec2(Vec2::new(n, n)));
        }
        if let Value::UserData(ud) = value
            && let Ok(r) = ud.borrow::<LuaNumberRange>()
        {
            return Some(PropertyValue::Vec2(r.0));
        }
        return None;
    }
    let Value::UserData(ud) = value else { return None };
    match property.expected_kind() {
        "Color3" => {
            ud.borrow::<LuaColorSequence>().ok().and_then(|s| s.0.first().map(|k| PropertyValue::Color3(k.1)))
        }
        "number" => ud
            .borrow::<LuaNumberSequence>()
            .ok()
            .and_then(|s| s.0.first().map(|k| PropertyValue::Number(k.1 as f64))),
        _ => None,
    }
}

/// Reads a gradient's sequence member, if `key` is one.
pub(crate) fn gradient_index(
    lua: &Lua,
    id: InstanceId,
    class: ClassKind,
    key: &str,
) -> mlua::Result<Option<Value>> {
    let Some((first, last)) = curves::sequence_ends(class, key) else { return Ok(None) };
    let host = host(lua);
    let tree = host.tree.borrow();
    let value = if key == "Color" {
        let points = curves::colour_sequence(&tree, id, key).unwrap_or_else(|| {
            let c = |p| tree.get_color(id, p).unwrap_or(Color3::WHITE);
            vec![(0.0, c(first)), (1.0, c(last))]
        });
        Value::UserData(lua.create_userdata(LuaColorSequence(points))?)
    } else {
        let points = curves::number_sequence(&tree, id, key).unwrap_or_else(|| {
            let n = |p| tree.get_number(id, p).unwrap_or(0.0) as f32;
            vec![(0.0, n(first)), (1.0, n(last))]
        });
        Value::UserData(lua.create_userdata(LuaNumberSequence(points))?)
    };
    Ok(Some(value))
}

/// Whether member `key` sets several properties of a gradient at once.
pub(crate) fn is_gradient_end(class: ClassKind, key: &str) -> bool {
    curves::sequence_ends(class, key).is_some()
}

/// Sets a gradient's sequence member from a sequence or a single value; false if
/// `key` isn't one.
pub(crate) fn gradient_new_index(
    lua: &Lua,
    id: InstanceId,
    class: ClassKind,
    key: &str,
    value: &Value,
) -> mlua::Result<bool> {
    let Some((first, last)) = curves::sequence_ends(class, key) else { return Ok(false) };
    let (a, b, text) = if key == "Color" {
        let points = match value {
            Value::UserData(ud) if ud.is::<LuaColorSequence>() => ud.borrow::<LuaColorSequence>()?.0.clone(),
            other => as_color(other).map(|c| vec![(0.0, c), (1.0, c)]).unwrap_or_default(),
        };
        let (Some(a), Some(b)) = (points.first(), points.last()) else {
            return Err(err(format!("{key} expects a ColorSequence")));
        };
        let varied = points.iter().any(|p| p.1 != a.1);
        let text = (varied && points.len() > 2).then(|| curves::colours_text(&points));
        (PropertyValue::Color3(a.1), PropertyValue::Color3(b.1), text)
    } else {
        let points = match value {
            Value::UserData(ud) if ud.is::<LuaNumberSequence>() => {
                ud.borrow::<LuaNumberSequence>()?.0.clone()
            }
            other => as_number(other).map(|n| vec![(0.0, n), (1.0, n)]).unwrap_or_default(),
        };
        let (Some(a), Some(b)) = (points.first(), points.last()) else {
            return Err(err(format!("{key} expects a NumberSequence")));
        };
        let varied = points.iter().any(|p| p.1 != a.1);
        let text = (varied && points.len() > 2).then(|| curves::numbers_text(&points));
        (PropertyValue::Number(f64::from(a.1)), PropertyValue::Number(f64::from(b.1)), text)
    };
    let text = text.map(PropertyValue::String);
    let only_middle = {
        let host = host(lua);
        let mut tree = host.tree.borrow_mut();
        let same =
            |tree: &InstanceTree, p: Property, v: &PropertyValue| tree.get(id, p).is_ok_and(|x| x == *v);
        let ends_kept = same(&tree, first, &a) && same(&tree, last, &b);
        tree.set(id, first, a).map_err(|e| err(e.to_string()))?;
        tree.set(id, last, b).map_err(|e| err(e.to_string()))?;
        let changed = tree.get_extra(id, key).ok().flatten() != text;
        if changed {
            tree.set_extra(id, key, text).map_err(|e| err(e.to_string()))?;
        }
        ends_kept && changed
    };
    if only_middle {
        crate::lenient::fire_changed(lua, id, key)?;
    }
    Ok(true)
}

/// An effect's curve member, and the property that holds its first value.
fn curve_of(class: ClassKind, key: &str) -> Option<(bool, Option<Property>)> {
    match (class, key) {
        (ClassKind::ParticleEmitter | ClassKind::Beam | ClassKind::Trail, "Color") => {
            Some((true, Some(Property::Color)))
        }
        (ClassKind::ParticleEmitter | ClassKind::Beam | ClassKind::Trail, "Transparency") => {
            Some((false, Some(Property::Transparency)))
        }
        (ClassKind::ParticleEmitter, "Size") => Some((false, Some(Property::EffectSize))),
        (ClassKind::Trail, "WidthScale") | (ClassKind::ParticleEmitter, "Squash") => Some((false, None)),
        _ => None,
    }
}

pub(crate) fn curve_index(
    lua: &Lua,
    id: InstanceId,
    class: ClassKind,
    key: &str,
) -> mlua::Result<Option<Value>> {
    let Some((colour, property)) = curve_of(class, key) else { return Ok(None) };
    let host = host(lua);
    let tree = host.tree.borrow();
    let kept = tree.get_extra(id, &playlibre_instance::sequence_key(key)).ok().flatten();
    let kept = kept.or_else(|| tree.get_extra(id, key).ok().flatten());
    let value = if colour {
        let points = kept.as_ref().and_then(playlibre_instance::color_sequence).unwrap_or_else(|| {
            let c = property.and_then(|p| tree.get_color(id, p)).unwrap_or(Color3::WHITE);
            vec![(0.0, c), (1.0, c)]
        });
        Value::UserData(lua.create_userdata(LuaColorSequence(points))?)
    } else {
        let points = kept.as_ref().and_then(playlibre_instance::number_sequence).unwrap_or_else(|| {
            let fallback = if property.is_some() || key == "Squash" { 0.0 } else { 1.0 };
            let n = property.and_then(|p| tree.get_number(id, p)).map_or(fallback, |n| n as f32);
            vec![(0.0, n), (1.0, n)]
        });
        Value::UserData(lua.create_userdata(LuaNumberSequence(points))?)
    };
    Ok(Some(value))
}

pub(crate) fn curve_new_index(
    lua: &Lua,
    id: InstanceId,
    class: ClassKind,
    key: &str,
    value: &Value,
) -> mlua::Result<bool> {
    let Some((colour, property)) = curve_of(class, key) else { return Ok(false) };
    let (first, curve) = if colour {
        let points = match value {
            Value::UserData(ud) if ud.is::<LuaColorSequence>() => ud.borrow::<LuaColorSequence>()?.0.clone(),
            other => as_color(other).map(|c| vec![(0.0, c)]).unwrap_or_default(),
        };
        let first = points.first().ok_or_else(|| err(format!("{key} expects a ColorSequence")))?.1;
        let curve = (points.len() > 1).then(|| playlibre_instance::color_sequence_text(&points));
        (PropertyValue::Color3(first), curve)
    } else {
        let points = match value {
            Value::UserData(ud) if ud.is::<LuaNumberSequence>() => {
                ud.borrow::<LuaNumberSequence>()?.0.clone()
            }
            other => as_number(other).map(|n| vec![(0.0, n)]).unwrap_or_default(),
        };
        let first = points.first().ok_or_else(|| err(format!("{key} expects a NumberSequence")))?.1;
        let curve = (points.len() > 1).then(|| playlibre_instance::number_sequence_text(&points));
        (PropertyValue::Number(first as f64), curve)
    };
    let host = host(lua);
    let mut tree = host.tree.borrow_mut();
    let kept = playlibre_instance::sequence_key(key);
    match property {
        Some(p) => {
            tree.set_extra(id, &kept, curve).map_err(|e| err(e.to_string()))?;
            tree.set(id, p, first).map_err(|e| err(e.to_string()))?;
        }
        None => {
            let whole = curve.or_else(|| match first {
                PropertyValue::Number(n) => {
                    Some(playlibre_instance::number_sequence_text(&[(0.0, n as f32), (1.0, n as f32)]))
                }
                _ => None,
            });
            tree.set_extra(id, &kept, whole).map_err(|e| err(e.to_string()))?;
        }
    }
    Ok(true)
}

/// Reads `new(a)`, `new(a, b)` or `new({keypoints})` for a sequence.
fn sequence<T: Copy>(
    args: (Value, Option<Value>),
    single: impl Fn(&Value) -> Option<T>,
    keypoint: impl Fn(&Value) -> Option<(f32, T)>,
    what: &str,
) -> mlua::Result<Vec<(f32, T)>> {
    match args {
        (Value::Table(t), None) => {
            let mut points = Vec::new();
            for v in t.sequence_values::<Value>() {
                points.push(keypoint(&v?).ok_or_else(|| err(format!("{what}.new expects keypoints")))?);
            }
            if points.len() < 2 {
                return Err(err(format!("{what}.new needs at least two keypoints")));
            }
            Ok(points)
        }
        (a, b) => {
            let a = single(&a).ok_or_else(|| err(format!("{what}.new expects values or keypoints")))?;
            let b = match &b {
                Some(b) => single(b).ok_or_else(|| err(format!("{what}.new expects values or keypoints")))?,
                None => a,
            };
            Ok(vec![(0.0, a), (1.0, b)])
        }
    }
}

/// Fails unless `id` is a particle emitter.
fn emitter(lua: &Lua, id: InstanceId) -> mlua::Result<()> {
    crate::bindings::require_class(lua, id, ClassKind::ParticleEmitter, effects::EMIT)
}

pub(crate) fn add_instance_methods<M: UserDataMethods<crate::bindings::LuaInstance>>(m: &mut M) {
    m.add_method(effects::EMIT, |lua, this, count: Option<f64>| {
        let class = crate::bindings::class_of(lua, this.0)?;
        if crate::lenient::api_class(lua, this.0, class) == "ParticleEmitter2D" {
            return Ok(());
        }
        emitter(lua, this.0)?;
        let count = count.unwrap_or(16.0).clamp(0.0, 1000.0) as u32;
        host(lua).world.borrow_mut().emits.push((this.0, count));
        Ok(())
    });
}

pub(crate) fn install(lua: &Lua) -> mlua::Result<()> {
    let g = lua.globals();
    let lib = |f: &dyn Fn(&Table) -> mlua::Result<()>| -> mlua::Result<Table> {
        let t = lua.create_table()?;
        f(&t)?;
        t.set_readonly(true);
        Ok(t)
    };
    g.set(
        effects::NUMBER_RANGE,
        lib(&|t| {
            t.set(
                constructors::NEW,
                lua.create_function(|_, (min, max): (f32, Option<f32>)| {
                    let max = max.unwrap_or(min);
                    if max < min {
                        return Err(err("NumberRange.new: max is less than min"));
                    }
                    Ok(LuaNumberRange(Vec2::new(min, max)))
                })?,
            )
        })?,
    )?;
    g.set(
        effects::NUMBER_KEYPOINT,
        lib(&|t| {
            t.set(
                constructors::NEW,
                lua.create_function(|_, (time, v, envelope): (f32, f32, Option<f32>)| {
                    Ok(NumberKeypoint(time, v, envelope.unwrap_or(0.0).max(0.0)))
                })?,
            )
        })?,
    )?;
    g.set(
        effects::COLOR_KEYPOINT,
        lib(&|t| {
            t.set(
                constructors::NEW,
                lua.create_function(|_, (time, c): (f32, Value)| {
                    let c = as_color(&c).ok_or_else(|| err("ColorSequenceKeypoint.new expects a Color3"))?;
                    Ok(ColorKeypoint(time, c))
                })?,
            )
        })?,
    )?;
    g.set(
        effects::NUMBER_SEQUENCE,
        lib(&|t| {
            t.set(
                constructors::NEW,
                lua.create_function(|_, args: (Value, Option<Value>)| {
                    let points = sequence(
                        args,
                        as_number,
                        |v| match v {
                            Value::UserData(ud) => ud.borrow::<NumberKeypoint>().ok().map(|k| (k.0, k.1)),
                            _ => None,
                        },
                        effects::NUMBER_SEQUENCE,
                    )?;
                    Ok(LuaNumberSequence(points))
                })?,
            )
        })?,
    )?;
    g.set(
        effects::COLOR_SEQUENCE,
        lib(&|t| {
            t.set(
                constructors::NEW,
                lua.create_function(|_, args: (Value, Option<Value>)| {
                    let points = sequence(
                        args,
                        as_color,
                        |v| match v {
                            Value::UserData(ud) => ud.borrow::<ColorKeypoint>().ok().map(|k| (k.0, k.1)),
                            _ => None,
                        },
                        effects::COLOR_SEQUENCE,
                    )?;
                    Ok(LuaColorSequence(points))
                })?,
            )
        })?,
    )?;
    let _ = names::globals::GAME;
    Ok(())
}
