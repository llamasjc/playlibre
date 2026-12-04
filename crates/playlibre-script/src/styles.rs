use std::cell::Cell;

use mlua::{Lua, Table, Value};
use playlibre_instance::{Change, ClassKind, InstanceId, InstanceTree, Property, PropertyValue};

use crate::ScriptError;
use crate::bindings::{as_instance, host};

const EVERY: f64 = 0.25;

#[derive(Default)]
pub(crate) struct Styles {
    on: Cell<bool>,
    scanned: Cell<bool>,
    dirty: Cell<bool>,
    last: Cell<f64>,
}

fn is_style(tree: &InstanceTree, id: InstanceId) -> bool {
    tree.class(id) == Ok(ClassKind::Other)
        && matches!(tree.get(id, Property::OtherClass), Ok(PropertyValue::String(c)) if c.starts_with("Style"))
}

fn touch(lua: &Lua) {
    let s = &host(lua).styles;
    s.on.set(true);
    s.dirty.set(true);
}

pub(crate) fn note(lua: &Lua, changes: &[Change]) {
    let host = host(lua);
    if host.lanes.is_lane() {
        return;
    }
    let s = &host.styles;
    if !s.on.get() {
        let tree = host.tree.borrow();
        if !changes.iter().any(|c| matches!(c, Change::Reparented { id, .. } if is_style(&tree, *id))) {
            return;
        }
        s.on.set(true);
    }
    if changes.iter().any(|c| {
        matches!(
            c,
            Change::Reparented { .. }
                | Change::Destroyed(_)
                | Change::AttributeChanged { .. }
                | Change::TagAdded { .. }
                | Change::TagRemoved { .. }
                | Change::PropertyChanged { property: Property::Name, .. }
        )
    }) {
        s.dirty.set(true);
    }
}

pub(crate) fn step(lua: &Lua, now: f64) {
    let host = host(lua);
    if host.lanes.is_lane() {
        return;
    }
    let s = &host.styles;
    if !s.scanned.replace(true) {
        let tree = host.tree.borrow();
        if tree.descendants(tree.root()).is_ok_and(|all| all.iter().any(|id| is_style(&tree, *id))) {
            s.on.set(true);
            s.dirty.set(true);
        }
    }
    if !s.on.get() || (!s.dirty.get() && now - s.last.get() < EVERY) {
        return;
    }
    s.dirty.set(false);
    s.last.set(now);
    if let Err(err) = crate::lenient::call(lua, "style_step", ()) {
        host.errors.borrow_mut().push(ScriptError { script: "Styles".to_owned(), message: err.to_string() });
    }
}

pub(crate) fn gui_state(lua: &Lua, id: InstanceId, state: &str) {
    if !host(lua).styles.on.get() {
        return;
    }
    if let Ok(object) = crate::bindings::push_instance(lua, id) {
        let _ = crate::lenient::call(lua, "set_gui_state", (object, state));
    }
    host(lua).styles.dirty.set(true);
}

pub(crate) fn add_to_layer(lua: &Lua, layer: &Table) -> mlua::Result<()> {
    layer.set(
        "style_touch",
        lua.create_function(|lua, ()| {
            touch(lua);
            Ok(())
        })?,
    )?;
    layer.set(
        "style_links",
        lua.create_function(|lua, ()| {
            let links: Vec<InstanceId> = {
                let tree = host(lua).tree.borrow();
                tree.descendants(tree.root())
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|id| {
                        tree.class(*id) == Ok(ClassKind::Other)
                            && matches!(tree.get(*id, Property::OtherClass), Ok(PropertyValue::String(c)) if c == "StyleLink")
                    })
                    .collect()
            };
            let out = lua.create_table()?;
            for id in links {
                out.raw_push(crate::bindings::push_instance(lua, id)?)?;
            }
            Ok(out)
        })?,
    )?;
    layer.set(
        "style_values",
        lua.create_function(|lua, (obj, prefix): (Value, String)| {
            let out = lua.create_table()?;
            let Some(id) = as_instance(&obj) else { return Ok(out) };
            let kept: Vec<(String, PropertyValue)> = {
                let tree = host(lua).tree.borrow();
                let Ok(extras) = tree.extras(id) else { return Ok(out) };
                extras
                    .range(prefix.clone()..)
                    .take_while(|(k, _)| k.starts_with(&prefix))
                    .map(|(k, v)| (k[prefix.len()..].to_owned(), v.clone()))
                    .collect()
            };
            for (name, value) in kept {
                out.raw_set(name, crate::items::attribute_to_lua(lua, value)?)?;
            }
            Ok(out)
        })?,
    )?;
    layer.set(
        "style_set",
        lua.create_function(|lua, (obj, prefix, name, value): (Value, String, String, Value)| {
            let Some(id) = as_instance(&obj) else { return Ok(()) };
            let key = format!("{prefix}{name}");
            let value = match crate::items::attribute_from_lua(&value)? {
                None if !value.is_nil() => Some(crate::items::rich_attribute(lua, id, &key, value)?),
                other => other,
            };
            let _ = host(lua).tree.borrow_mut().set_extra(id, &key, value);
            touch(lua);
            Ok(())
        })?,
    )
}
