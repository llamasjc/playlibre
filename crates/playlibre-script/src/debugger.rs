use std::collections::{BTreeSet, HashMap, HashSet};
use std::rc::Rc;

use full_moon::ast;
use full_moon::node::Node;
use full_moon::tokenizer::{TokenReference, TokenType};
use full_moon::visitors::Visitor;
use mlua::{Function, Lua, MultiValue, Table, Thread, Value};
use playlibre_instance::InstanceId;

use crate::ScriptError;
use crate::bindings::{as_instance, host};

const MAX_NAMES: usize = 60;
const ENTRY: &str = "__lrxdbg";

static MARK: u8 = 0;

pub(crate) fn mark() -> Value {
    Value::LightUserData(mlua::LightUserData(std::ptr::addr_of!(MARK) as *mut std::ffi::c_void))
}

pub(crate) fn is_mark(value: Option<&Value>) -> bool {
    matches!(value, Some(Value::LightUserData(p)) if std::ptr::eq(p.0 as *const u8, std::ptr::addr_of!(MARK)))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Continue,
    Into,
    Over,
    Out,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Frame {
    pub name: String,
    pub source: String,
    pub line: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Pause {
    pub script: InstanceId,
    pub line: u32,
    pub stack: Vec<Frame>,
    pub variables: Vec<(String, String)>,
}

struct Paused {
    info: Pause,
    depth: usize,
    thread: usize,
    names: Vec<String>,
    values: Vec<Value>,
    env: Option<Table>,
    held: Option<(Thread, Rc<str>, Option<InstanceId>)>,
}

pub(crate) struct Debugger {
    breakpoints: HashMap<InstanceId, BTreeSet<u32>>,
    tables: HashMap<InstanceId, (Table, Function)>,
    every: Table,
    always: Table,
    make: Function,
    step: Option<(usize, usize)>,
    paused: Option<Paused>,
    pub(crate) resuming: usize,
    sources: HashMap<String, Option<Rc<str>>>,
}

impl Debugger {
    fn new(lua: &Lua) -> mlua::Result<Self> {
        let check =
            lua.create_function(|lua, (script, line, names, get): (Value, u32, String, Function)| {
                check(lua, script, line, names, get)
            })?;
        let make: Function = lua
            .load(
                "local check, mark = ...\n\
                 local yieldable, yield = coroutine.isyieldable, coroutine.yield\n\
                 return function(script)\n\
                 return function(line, names, get)\n\
                 if yieldable() and check(script, line, names, get) then yield(mark) end\n\
                 end\n\
                 end",
            )
            .set_name(format!("={ENTRY}"))
            .call((check, mark()))?;
        let always = lua.create_table()?;
        always.raw_set("__index", lua.create_function(|_, _: MultiValue| Ok(true))?)?;
        Ok(Self {
            breakpoints: HashMap::new(),
            tables: HashMap::new(),
            every: lua.create_table()?,
            always,
            make,
            step: None,
            paused: None,
            resuming: 0,
            sources: HashMap::new(),
        })
    }

    fn set_step(&mut self, step: Option<(usize, usize)>) {
        self.step = step;
        let _ = self.every.set_metatable(step.map(|_| self.always.clone()));
    }

    fn fill(&self, id: InstanceId, table: &Table) -> mlua::Result<()> {
        let old: Vec<Value> = table.pairs::<Value, Value>().filter_map(Result::ok).map(|(k, _)| k).collect();
        for key in old {
            table.raw_set(key, Value::Nil)?;
        }
        for line in self.breakpoints.get(&id).into_iter().flatten() {
            table.raw_set(*line, true)?;
        }
        Ok(())
    }
}

pub(crate) fn enabled(lua: &Lua) -> bool {
    host(lua).debug.borrow().is_some()
}

pub(crate) fn set_breakpoints(
    lua: &Lua,
    breakpoints: HashMap<InstanceId, BTreeSet<u32>>,
) -> mlua::Result<()> {
    let host = host(lua);
    if host.debug.borrow().is_none() {
        let debugger = Debugger::new(lua)?;
        *host.debug.borrow_mut() = Some(debugger);
    }
    let mut debug = host.debug.borrow_mut();
    let Some(debug) = debug.as_mut() else { return Ok(()) };
    debug.breakpoints = breakpoints;
    for (id, (table, _)) in &debug.tables {
        debug.fill(*id, table)?;
    }
    Ok(())
}

pub(crate) fn install_entry(lua: &Lua, env: &Table) -> mlua::Result<()> {
    if !enabled(lua) {
        return Ok(());
    }
    env.raw_set(
        ENTRY,
        lua.create_function(|lua, script: Value| {
            let id = as_instance(&script).ok_or_else(|| mlua::Error::runtime("no script"))?;
            let host = host(lua);
            let mut debug = host.debug.borrow_mut();
            let Some(debug) = debug.as_mut() else { return Err(mlua::Error::runtime("not debugging")) };
            if let Some((table, hook)) = debug.tables.get(&id) {
                return Ok((table.clone(), hook.clone()));
            }
            let table = lua.create_table()?;
            table.set_metatable(Some({
                let meta = lua.create_table()?;
                meta.raw_set("__index", debug.every.clone())?;
                meta
            }))?;
            debug.fill(id, &table)?;
            let hook: Function = debug.make.call(script)?;
            debug.tables.insert(id, (table.clone(), hook.clone()));
            Ok((table, hook))
        })?,
    )
}

pub(crate) fn source_for(lua: &Lua, source: &str) -> Option<Rc<str>> {
    let host = host(lua);
    let mut debug = host.debug.borrow_mut();
    let debug = debug.as_mut()?;
    if let Some(done) = debug.sources.get(source) {
        return done.clone();
    }
    let done: Option<Rc<str>> = instrument(source).map(Rc::from);
    if debug.sources.len() > 2048 {
        debug.sources.clear();
    }
    debug.sources.insert(source.to_owned(), done.clone());
    done
}

fn depth(lua: &Lua) -> usize {
    let mut level = 0;
    while lua.inspect_stack(level, |_| ()).is_some() {
        level += 1;
    }
    level
}

fn check(lua: &Lua, script: Value, line: u32, names: String, get: Function) -> mlua::Result<bool> {
    let thread = lua.current_thread().to_pointer() as usize;
    let Some(id) = as_instance(&script) else { return Ok(false) };
    let depth = depth(lua);
    {
        let host = host(lua);
        let debug = host.debug.borrow();
        let Some(debug) = debug.as_ref() else { return Ok(false) };
        if debug.paused.is_some() || thread != debug.resuming || crate::parallel::active() {
            return Ok(false);
        }
        let hit = debug.breakpoints.get(&id).is_some_and(|lines| lines.contains(&line));
        let stepped = debug.step.is_some_and(|(t, most)| t == thread && depth <= most);
        if !hit && !stepped {
            return Ok(false);
        }
    }
    let mut stack = Vec::new();
    let mut level = 2;
    while let Some(frame) = lua.inspect_stack(level, |d| {
        let source = d.source();
        (
            source.short_src.map(|s| s.into_owned()).unwrap_or_default(),
            source.what,
            d.names().name.map(|s| s.into_owned()).unwrap_or_default(),
            d.current_line().unwrap_or(0) as u32,
        )
    }) {
        level += 1;
        let (source, what, name, at) = frame;
        if what == "C" || source == ENTRY {
            continue;
        }
        stack.push(Frame { name, source, line: at });
    }
    let values: Vec<Value> = get.call::<MultiValue>(())?.into_iter().collect();
    let names: Vec<String> = names.split(',').filter(|n| !n.is_empty()).map(str::to_owned).collect();
    let mut variables: Vec<(String, String)> = names
        .iter()
        .enumerate()
        .map(|(i, n)| (n.clone(), show(lua, values.get(i).unwrap_or(&Value::Nil))))
        .collect();
    variables.reverse();
    let paused = Paused {
        info: Pause { script: id, line, stack, variables },
        depth,
        thread,
        names,
        values,
        env: get.environment(),
        held: None,
    };
    let host = host(lua);
    let mut debug = host.debug.borrow_mut();
    let Some(debug) = debug.as_mut() else { return Ok(false) };
    debug.set_step(None);
    debug.paused = Some(paused);
    Ok(true)
}

pub(crate) fn hold(lua: &Lua, thread: Thread, script: &Rc<str>, owner: Option<InstanceId>) -> bool {
    let host = host(lua);
    let mut debug = host.debug.borrow_mut();
    let Some(paused) = debug.as_mut().and_then(|d| d.paused.as_mut()) else { return false };
    if paused.thread != thread.to_pointer() as usize || paused.held.is_some() {
        return false;
    }
    paused.held = Some((thread, script.clone(), owner));
    true
}

pub(crate) fn left(lua: &Lua, thread: &Thread) {
    let host = host(lua);
    let mut debug = host.debug.borrow_mut();
    let Some(debug) = debug.as_mut() else { return };
    let at = thread.to_pointer() as usize;
    if debug.step.is_some_and(|(t, _)| t == at) && debug.paused.as_ref().is_none_or(|p| p.thread != at) {
        debug.set_step(None);
    }
}

pub(crate) fn paused(lua: &Lua) -> Option<Pause> {
    let debug = host(lua).debug.borrow();
    let paused = debug.as_ref()?.paused.as_ref()?;
    paused.held.is_some().then(|| paused.info.clone())
}

pub(crate) fn resume(lua: &Lua, how: Step) -> Vec<ScriptError> {
    let (paused, held) = {
        let host = host(lua);
        let mut debug = host.debug.borrow_mut();
        let Some(debug) = debug.as_mut() else { return Vec::new() };
        let Some(mut paused) = debug.paused.take() else { return Vec::new() };
        let Some(held) = paused.held.take() else {
            debug.paused = Some(paused);
            return Vec::new();
        };
        debug.set_step(match how {
            Step::Continue => None,
            Step::Into => Some((paused.thread, usize::MAX)),
            Step::Over => Some((paused.thread, paused.depth)),
            Step::Out => Some((paused.thread, paused.depth.saturating_sub(1))),
        });
        (paused, held)
    };
    drop(paused);
    let (thread, script, owner) = held;
    crate::bindings::resume_held(lua, thread, &script, owner);
    crate::bindings::take_errors(lua)
}

pub(crate) fn evaluate(lua: &Lua, expression: &str) -> String {
    let (names, values, env) = {
        let debug = host(lua).debug.borrow();
        let Some(paused) = debug.as_ref().and_then(|d| d.paused.as_ref()) else { return String::new() };
        (paused.names.clone(), paused.values.clone(), paused.env.clone())
    };
    let run = || -> mlua::Result<String> {
        let scope = lua.create_table()?;
        for (name, value) in names.iter().zip(values) {
            scope.raw_set(name.as_str(), value)?;
        }
        if let Some(env) = env {
            let meta = lua.create_table()?;
            meta.raw_set("__index", env)?;
            scope.set_metatable(Some(meta))?;
        }
        let func = lua
            .load(format!("return {expression}"))
            .set_name("=Watch")
            .set_environment(scope)
            .into_function()?;
        let values = func.call::<MultiValue>(())?;
        Ok(values.iter().map(|v| show(lua, v)).collect::<Vec<_>>().join(", "))
    };
    match run() {
        Ok(text) if text.is_empty() => "nil".to_owned(),
        Ok(text) => text,
        Err(err) => err.to_string().lines().next().unwrap_or_default().to_owned(),
    }
}

fn show(lua: &Lua, value: &Value) -> String {
    let text = match value {
        Value::Nil => "nil".to_owned(),
        Value::String(s) => format!("{:?}", s.to_string_lossy()),
        Value::Integer(n) => n.to_string(),
        _ => lua
            .globals()
            .get::<Function>("tostring")
            .and_then(|f| f.call::<String>(value.clone()))
            .unwrap_or_else(|_| value.type_name().to_owned()),
    };
    match text.char_indices().nth(200) {
        Some((at, _)) => format!("{}…", &text[..at]),
        None => text,
    }
}

pub(crate) fn instrument(source: &str) -> Option<String> {
    let tree = full_moon::parse_fallible(source, full_moon::LuaVersion::luau()).into_result().ok()?;
    let mut hooks = Hooks { lines: vec![HashSet::new()], ..Hooks::default() };
    hooks.visit_ast(&tree);
    let first = hooks.inserts.first()?.0;
    let mut out = String::with_capacity(source.len() * 2);
    let mut last = 0;
    for (i, (at, text)) in hooks.inserts.iter().enumerate() {
        out.push_str(source.get(last..*at)?);
        if i == 0 && *at == first {
            out.push_str(&format!("local __lrxB, __lrxD = {ENTRY}(script) "));
        }
        out.push_str(text);
        last = *at;
    }
    out.push_str(source.get(last..)?);
    Some(out)
}

#[derive(Default)]
struct Hooks {
    stack: Vec<Vec<String>>,
    pending: HashMap<*const ast::Block, Vec<String>>,
    held: HashSet<*const ast::Block>,
    lines: Vec<HashSet<usize>>,
    method: bool,
    inserts: Vec<(usize, String)>,
}

impl Hooks {
    fn hook(&mut self, node: &impl Node) {
        let Some(at) = node.start_position() else { return };
        let line = at.line();
        if !self.lines.last_mut().is_some_and(|seen| seen.insert(line)) {
            return;
        }
        let mut seen = HashSet::new();
        let mut names: Vec<&str> = Vec::new();
        for name in self.stack.iter().rev().flat_map(|scope| scope.iter().rev()) {
            if names.len() == MAX_NAMES {
                break;
            }
            if seen.insert(name.as_str()) {
                names.push(name);
            }
        }
        let list = names.join(",");
        self.inserts.push((
            at.bytes(),
            format!(
                "if __lrxB[{line}] then __lrxD({line}, \"{list}\", function() return {} end) end ",
                names.join(", ")
            ),
        ));
    }

    fn declare(&mut self, token: &TokenReference) {
        if let TokenType::Identifier { identifier } = token.token_type()
            && let Some(scope) = self.stack.last_mut()
        {
            scope.push(identifier.to_string());
        }
    }

    fn later<'a>(&mut self, block: &ast::Block, names: impl Iterator<Item = &'a TokenReference>) {
        let list = names
            .filter_map(|t| match t.token_type() {
                TokenType::Identifier { identifier } => Some(identifier.to_string()),
                _ => None,
            })
            .collect();
        self.pending.insert(block as *const _, list);
    }
}

impl Visitor for Hooks {
    fn visit_block(&mut self, block: &ast::Block) {
        let names = self.pending.remove(&(block as *const _)).unwrap_or_default();
        self.stack.push(names);
    }

    fn visit_block_end(&mut self, block: &ast::Block) {
        if !self.held.contains(&(block as *const _)) {
            self.stack.pop();
        }
    }

    fn visit_repeat(&mut self, repeat: &ast::Repeat) {
        self.held.insert(repeat.block() as *const _);
    }

    fn visit_repeat_end(&mut self, repeat: &ast::Repeat) {
        if self.held.remove(&(repeat.block() as *const _)) {
            self.stack.pop();
        }
    }

    fn visit_stmt(&mut self, stmt: &ast::Stmt) {
        self.hook(stmt);
    }

    fn visit_last_stmt(&mut self, stmt: &ast::LastStmt) {
        self.hook(stmt);
    }

    fn visit_local_assignment_end(&mut self, local: &ast::LocalAssignment) {
        for name in local.names() {
            self.declare(name);
        }
    }

    fn visit_local_function(&mut self, function: &ast::LocalFunction) {
        self.declare(function.name());
    }

    fn visit_const_assignment_end(&mut self, constant: &ast::luau::ConstAssignment) {
        for name in constant.names() {
            self.declare(name);
        }
    }

    fn visit_const_function(&mut self, function: &ast::luau::ConstFunction) {
        self.declare(function.name());
    }

    fn visit_function_declaration(&mut self, declaration: &ast::FunctionDeclaration) {
        self.method = declaration.name().method_name().is_some();
    }

    fn visit_function_body(&mut self, body: &ast::FunctionBody) {
        let mut names = Vec::new();
        if std::mem::take(&mut self.method) {
            names.push("self".to_owned());
        }
        for parameter in body.parameters() {
            if let ast::Parameter::Name(name) = parameter
                && let TokenType::Identifier { identifier } = name.token_type()
            {
                names.push(identifier.to_string());
            }
        }
        self.stack.push(names);
        self.lines.push(HashSet::new());
    }

    fn visit_function_body_end(&mut self, _: &ast::FunctionBody) {
        self.stack.pop();
        self.lines.pop();
    }

    fn visit_numeric_for(&mut self, numeric: &ast::NumericFor) {
        self.later(numeric.block(), std::iter::once(numeric.index_variable()));
    }

    fn visit_generic_for(&mut self, generic: &ast::GenericFor) {
        self.later(generic.block(), generic.names().iter());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_stay_and_it_compiles() {
        let source = "--!strict\nlocal a = 1\nlocal function f(x, y)\n\tlocal z = x + y\n\treturn z\nend\nfor i = 1, 3 do\n\tprint(f(i, a))\nend\nlocal t = {}\nfunction t:go(n) return self, n end\nrepeat local done = true until done\n";
        let out = instrument(source).unwrap();
        assert_eq!(out.lines().count(), source.lines().count(), "{out}");
        assert!(out.starts_with("--!strict\n"), "{out}");
        assert!(out.contains("\"z,y,x,f,a\""), "{out}");
        assert!(out.contains("\"n,self,t,f,a\""), "{out}");
        assert!(out.contains("\"i,f,a\""), "{out}");
        mlua::chunk::Compiler::new().compile(&out).unwrap();
    }
}
