//! Makes the code of scripts that run on players' computers hard to read
//! before a host sends it to them.
//!
//! A `LocalScript` (and any `ModuleScript` a player's computer can see) has
//! to reach that computer to run there, so its code can never be kept from
//! someone determined to take it. What this takes away is what makes taking
//! it worth it: comments and indentation go, and every local variable,
//! parameter and local function gets a short meaningless name. Globals,
//! fields, strings and numbers stay, since the script needs them to work,
//! and lines stay where they were, so errors still point at the right line.
//!
//! Nothing is guessed. The result is compiled next to the original, without
//! debug information (where local names and lines live), and only sent when
//! both give the very same bytecode, which means they run the same. If they
//! don't (Luau syntax the parser doesn't know, say), only comments and
//! indentation are taken out, checked the same way; failing that, the code
//! goes as it was.
//!
//! Why code and not bytecode: Luau doesn't check bytecode it loads, so a
//! computer that ran bytecode from whoever hosts a game could be taken over
//! by a host who sent bad bytecode. Every player's computer compiles what
//! it is sent itself instead.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};

use full_moon::ast::{self, Ast};
use full_moon::tokenizer::{TokenReference, TokenType};
use full_moon::visitors::Visitor;

/// How a script's code was changed before it was sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shielded {
    /// Comments, indentation and local names are gone.
    Renamed,
    /// Only comments and indentation are gone.
    Stripped,
    /// Sent as it was (the checks failed, or it doesn't compile).
    AsWritten,
}

/// Code already worked out, by its hash: the code, what it became, and how.
type Cache = Mutex<(HashMap<u64, (Arc<str>, Arc<str>, Shielded)>, usize)>;

/// How much code (in and out) the cache holds before starting again. By
/// size, not count: a big game can have thousands of modules, and working
/// them all out again for each player who joins froze its server.
const CACHE_BYTES: usize = 512 * 1024 * 1024;

fn cache() -> &'static Cache {
    static CACHE: OnceLock<Cache> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

/// Works out every one of `sources` ahead of time, on other threads, so
/// that the first player to join a big game doesn't wait while its server
/// does it (several seconds for a few megabytes of code, while the game
/// stood still for everyone). [`shield`] then finds them done.
pub fn warm(sources: Vec<Arc<str>>) {
    if sources.is_empty() {
        return;
    }
    let threads = std::thread::available_parallelism().map_or(2, |n| n.get()).clamp(1, 8);
    let sources = Arc::new(Mutex::new(sources));
    for _ in 0..threads {
        let sources = sources.clone();
        let _ = std::thread::Builder::new().name("shield warm-up".into()).spawn(move || {
            crate::cores::stay_back();
            loop {
                let Some(source) = sources.lock().unwrap_or_else(|e| e.into_inner()).pop() else { break };
                shield(&source);
            }
        });
    }
}

/// `source` as a player's computer gets it, and how it was changed.
/// The same code is only worked out once (hosts send it to every player).
pub fn shield(source: &str) -> (Arc<str>, Shielded) {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    source.hash(&mut hasher);
    let key = hasher.finish();
    if let Some((original, out, how)) = cache().lock().unwrap_or_else(|e| e.into_inner()).0.get(&key)
        && **original == *source
    {
        return (out.clone(), *how);
    }
    let (out, how) = kept(source).unwrap_or_else(|| work_out(source));
    let out: Arc<str> = out.into();
    let mut cache = cache().lock().unwrap_or_else(|e| e.into_inner());
    let (entries, bytes) = &mut *cache;
    let size = source.len() + out.len();
    if *bytes + size > CACHE_BYTES {
        entries.clear();
        *bytes = 0;
    }
    if entries.insert(key, (source.into(), out.clone(), how)).is_none() {
        *bytes += size;
    }
    (out, how)
}

#[cfg(target_arch = "wasm32")]
fn kept(_: &str) -> Option<(String, Shielded)> {
    None
}

#[cfg(not(target_arch = "wasm32"))]
fn kept(source: &str) -> Option<(String, Shielded)> {
    if source.trim().is_empty() {
        return None;
    }
    let made = crate::kept::find("shield", source, || {
        let (out, how) = work_out(source);
        let mark = match how {
            Shielded::Renamed => 1,
            Shielded::Stripped => 2,
            Shielded::AsWritten => 3,
        };
        Some([&[mark], out.as_bytes()].concat())
    })?;
    let (mark, out) = made.split_first()?;
    let how = match mark {
        1 => Shielded::Renamed,
        2 => Shielded::Stripped,
        3 => Shielded::AsWritten,
        _ => return None,
    };
    Some((String::from_utf8(out.to_vec()).ok()?, how))
}

fn work_out(source: &str) -> (String, Shielded) {
    if source.trim().is_empty() {
        return (String::new(), Shielded::Renamed);
    }
    let Some(original) = bytecode(source) else {
        return (source.to_owned(), Shielded::AsWritten);
    };
    let Ok(tree) = full_moon::parse_fallible(source, full_moon::LuaVersion::luau()).into_result() else {
        return (source.to_owned(), Shielded::AsWritten);
    };
    if let Some(renames) = local_names(&tree)
        && let Some(renamed) = write(source, &renames)
        && bytecode(&renamed).as_ref() == Some(&original)
    {
        return (renamed, Shielded::Renamed);
    }
    if let Some(stripped) = write(source, &HashMap::new())
        && bytecode(&stripped).as_ref() == Some(&original)
    {
        return (stripped, Shielded::Stripped);
    }
    (source.to_owned(), Shielded::AsWritten)
}

/// `source` made as hard to read as this can while it runs the same, for
/// the copy of a game that hosts get (see [`harden_place`]): on top of what
/// [`shield`] does, every quoted string is written as byte escapes and
/// `a.b` becomes `a["\98"]` (but in function names and the start of
/// global chains such as `game.Workspace`, which Luau looks up in one
/// step). Each step is checked as [`shield`]'s are (the same bytecode),
/// dropping the last ones until the check passes. Lines stay where they
/// were: Luau keeps the line each function starts on even in bytecode
/// without debug information, so joining lines can't be checked. Hosts' servers run their own copy, so unlike
/// players they could be sent bytecode, but bytecode from a game's creator
/// could take over a host's computer just as a host's could a player's.
/// Returns the code and whether anything beyond [`shield`] stuck.
pub fn harden(source: &str) -> (String, bool) {
    if source.trim().is_empty() {
        return (String::new(), true);
    }
    let Some(original) = bytecode(source) else {
        return (source.to_owned(), false);
    };
    let tree = full_moon::parse_fallible(source, full_moon::LuaVersion::luau()).into_result().ok();
    let renames = tree.as_ref().and_then(local_names);
    // `a.b` and `a["b"]` read the same field but Luau numbers their
    // constants differently, so code with fields written as `a["b"]` is
    // checked against the original written the same way (nothing else
    // changed), not against the original itself.
    let tries = [
        Hard { strings: true, fields: true },
        Hard { strings: true, fields: false },
        Hard { strings: false, fields: false },
    ];
    for renames in [renames.clone(), None].into_iter().flatten().chain(std::iter::once(HashMap::new())) {
        // The same locals, keeping their names (which locals there are
        // decides which chains keep their dots).
        let same_names: HashMap<usize, String> = renames
            .keys()
            .filter_map(|&at| {
                let name = source.get(at..)?;
                let len = name.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).unwrap_or(name.len());
                Some((at, name[..len].to_owned()))
            })
            .collect();
        let fields_only = write_with(source, &same_names, Hard { strings: false, fields: true })
            .and_then(|code| bytecode(&code));
        for hard in tries {
            let want = if hard.fields { fields_only.as_ref() } else { Some(&original) };
            if let Some(want) = want
                && let Some(out) = write_with(source, &renames, hard)
                && bytecode(&out).as_ref() == Some(want)
            {
                return (out, true);
            }
        }
    }
    (shield(source).0.to_string(), false)
}

/// Every script in a saved place (the `Source` of each script) made hard to
/// read with [`harden`], on every core. Returns the place and how many
/// scripts were hardened out of how many.
pub fn harden_place(tree: &mut playlibre_instance::InstanceTree) -> (usize, usize) {
    use playlibre_instance::{Property, PropertyValue};
    let root = tree.root();
    let scripts: Vec<(playlibre_instance::InstanceId, String)> = tree
        .descendants(root)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|id| match tree.get(id, Property::Source) {
            Ok(PropertyValue::String(code)) if !code.trim().is_empty() => Some((id, code.to_string())),
            _ => None,
        })
        .collect();
    let total = scripts.len();
    let work = Mutex::new(scripts);
    let done = Mutex::new(Vec::with_capacity(total));
    let threads = std::thread::available_parallelism().map_or(2, |n| n.get()).clamp(1, 16);
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                loop {
                    let Some((id, code)) = work.lock().unwrap_or_else(|e| e.into_inner()).pop() else {
                        break;
                    };
                    let (out, hardened) = harden(&code);
                    done.lock().unwrap_or_else(|e| e.into_inner()).push((id, out, hardened));
                }
            });
        }
    });
    let mut hardened = 0;
    for (id, out, ok) in done.into_inner().unwrap_or_else(|e| e.into_inner()) {
        hardened += usize::from(ok);
        let _ = tree.set(id, Property::Source, PropertyValue::String(out));
    }
    (hardened, total)
}

/// How far [`write_with`] goes beyond [`write`].
#[derive(Debug, Clone, Copy, Default)]
struct Hard {
    /// Quoted strings as decimal byte escapes.
    strings: bool,
    /// `a.b` as `a["b"]` (written as escapes), outside function names.
    fields: bool,
}

/// The code's bytecode with no debug information: only what it does,
/// nothing about how it was written.
fn bytecode(source: &str) -> Option<Vec<u8>> {
    mlua::chunk::Compiler::new().set_debug_level(0).compile(source).ok()
}

/// The code again from its tokens: comments dropped (except `--!` lines,
/// which change how Luau compiles it), the space between tokens cut to one
/// space or the line breaks it had, and the tokens at `renames` (by where
/// they start) given their new names.
fn write(source: &str, renames: &HashMap<usize, String>) -> Option<String> {
    write_with(source, renames, Hard::default())
}

fn write_with(source: &str, renames: &HashMap<usize, String>, hard: Hard) -> Option<String> {
    use full_moon::tokenizer::{Lexer, LexerResult, Symbol};
    let LexerResult::Ok(tokens) = Lexer::new(source, full_moon::LuaVersion::luau()).collect() else {
        return None;
    };
    let mut out = String::with_capacity(source.len() / 2);
    let mut last_end = 0usize;
    // Inside `function a.b.c` (up to its `(`), where `a["b"]` can't go.
    let mut naming = false;
    let significant: Vec<&full_moon::tokenizer::Token> = tokens
        .iter()
        .filter(|t| match t.token_type() {
            TokenType::Whitespace { .. } | TokenType::MultiLineComment { .. } | TokenType::Eof => false,
            TokenType::SingleLineComment { comment } => comment.starts_with('!'),
            TokenType::Shebang { .. } => false,
            _ => true,
        })
        .collect();
    let mut i = 0;
    while i < significant.len() {
        let token = significant[i];
        let (start, end) = (token.start_position().bytes(), token.end_position().bytes());
        let between = source.get(last_end..start)?;
        gap(&mut out, between);
        match token.token_type() {
            TokenType::Symbol { symbol: Symbol::Function } => naming = true,
            TokenType::Symbol { symbol: Symbol::LeftParen | Symbol::LessThan } => naming = false,
            _ => {}
        }
        let field = match (token.token_type(), significant.get(i + 1).map(|t| t.token_type())) {
            (TokenType::Symbol { symbol: Symbol::Dot }, Some(TokenType::Identifier { identifier })) => {
                Some(identifier.to_string())
            }
            _ => None,
        };
        if hard.fields
            && !naming
            && !import_path(&significant, i, renames)
            && let Some(name) = field
        {
            out.push('[');
            escaped(&mut out, &name);
            out.push(']');
            last_end = significant[i + 1].end_position().bytes();
            i += 2;
            continue;
        }
        let text = source.get(start..end)?;
        match (token.token_type(), renames.get(&start)) {
            (_, Some(name)) => out.push_str(name),
            (TokenType::StringLiteral { quote_type, .. }, None)
                if hard.strings
                    && matches!(
                        quote_type,
                        full_moon::tokenizer::StringLiteralQuoteType::Double
                            | full_moon::tokenizer::StringLiteralQuoteType::Single
                    )
                    && text.len() >= 2
                    && !text[1..text.len() - 1].contains(['\\', '\n']) =>
            {
                escaped(&mut out, &text[1..text.len() - 1]);
            }
            _ => out.push_str(text),
        }
        last_end = end;
        i += 1;
    }
    gap(&mut out, source.get(last_end..)?);
    Some(out)
}

/// Whether the `.` at `dot` is one of the first two in a chain that starts
/// at a global (`game.Workspace.Part`): Luau looks such chains up in one
/// step, which `a["b"]` would undo, so they keep their dots.
fn import_path(
    tokens: &[&full_moon::tokenizer::Token],
    dot: usize,
    renames: &HashMap<usize, String>,
) -> bool {
    use full_moon::tokenizer::Symbol;
    let is_dot =
        |t: &full_moon::tokenizer::Token| matches!(t.token_type(), TokenType::Symbol { symbol: Symbol::Dot });
    let is_name = |t: &full_moon::tokenizer::Token| matches!(t.token_type(), TokenType::Identifier { .. });
    let mut dots = 0;
    let mut at = dot;
    loop {
        let Some(name) = at.checked_sub(1).map(|n| tokens[n]) else { return false };
        if !is_name(name) {
            return false;
        }
        match at.checked_sub(2).map(|n| tokens[n]) {
            Some(before) if is_dot(before) => {
                dots += 1;
                at -= 2;
            }
            Some(before) if matches!(before.token_type(), TokenType::Symbol { symbol: Symbol::Colon }) => {
                return false;
            }
            _ => return dots < 2 && !renames.contains_key(&name.start_position().bytes()),
        }
    }
}

/// `text` as a quoted string of decimal byte escapes.
fn escaped(out: &mut String, text: &str) {
    use std::fmt::Write;
    out.push('"');
    for byte in text.bytes() {
        let _ = write!(out, "\\{byte}");
    }
    out.push('"');
}

/// What goes between two tokens: the line breaks there were, else one
/// space if there was anything at all.
fn gap(out: &mut String, between: &str) {
    let lines = between.matches('\n').count();
    if lines > 0 {
        out.extend(std::iter::repeat_n('\n', lines));
    } else if !between.is_empty() {
        out.push(' ');
    }
}

/// Where each local's name appears (declared and used), with its new
/// name; `None` if the code uses something this doesn't follow.
fn local_names(tree: &Ast) -> Option<HashMap<usize, String>> {
    let mut names = Names::default();
    names.visit_ast(tree);
    let taken = names.0;
    let mut scopes = Scopes { taken, ..Scopes::default() };
    scopes.visit_ast(tree);
    (!scopes.unsure).then_some(scopes.renames)
}

#[derive(Default)]
struct Names(HashSet<String>);

impl Visitor for Names {
    fn visit_identifier(&mut self, token: &full_moon::tokenizer::Token) {
        if let TokenType::Identifier { identifier } = token.token_type()
            && !self.0.contains(identifier.as_str())
        {
            self.0.insert(identifier.to_string());
        }
    }
}

/// Words a local can't be called, even where Luau only sometimes means them.
const KEYWORDS: &[&str] = &[
    "and", "break", "do", "else", "elseif", "end", "false", "for", "function", "if", "in", "local", "nil",
    "not", "or", "repeat", "return", "then", "true", "until", "while", "continue", "type", "export",
    "typeof", "const", "self",
];

#[derive(Default)]
struct Scopes {
    /// Innermost last: each name declared there and its new name.
    stack: Vec<HashMap<String, String>>,
    /// Names to declare when a block starts (a loop's variables), by the block.
    pending: HashMap<*const ast::Block, Vec<(usize, String)>>,
    /// Blocks whose names stay until their statement ends (`repeat ... until`).
    held: HashSet<*const ast::Block>,
    renames: HashMap<usize, String>,
    /// Every name in the code, which a new name mustn't be.
    taken: HashSet<String>,
    next: usize,
    unsure: bool,
}

impl Scopes {
    fn fresh(&mut self) -> String {
        const FIRST: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ";
        const REST: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789_";
        loop {
            let mut n = self.next;
            self.next += 1;
            let mut name = String::new();
            name.push(FIRST[n % FIRST.len()] as char);
            n /= FIRST.len();
            while n > 0 {
                n -= 1;
                name.push(REST[n % REST.len()] as char);
                n /= REST.len();
            }
            if !self.taken.contains(&name) && !KEYWORDS.contains(&name.as_str()) {
                return name;
            }
        }
    }

    fn declare(&mut self, token: &TokenReference) {
        let TokenType::Identifier { identifier } = token.token_type() else { return };
        let name = self.fresh();
        self.renames.insert(token.token().start_position().bytes(), name.clone());
        match self.stack.last_mut() {
            Some(scope) => {
                scope.insert(identifier.to_string(), name);
            }
            None => self.unsure = true,
        }
    }

    fn refer(&mut self, token: &TokenReference) {
        let TokenType::Identifier { identifier } = token.token_type() else { return };
        if let Some(name) = self.stack.iter().rev().find_map(|s| s.get(identifier.as_str())) {
            self.renames.insert(token.token().start_position().bytes(), name.clone());
        }
    }
}

impl Visitor for Scopes {
    fn visit_block(&mut self, block: &ast::Block) {
        self.stack.push(HashMap::new());
        for (at, old) in self.pending.remove(&(block as *const _)).unwrap_or_default() {
            let new = self.renames[&at].clone();
            if let Some(scope) = self.stack.last_mut() {
                scope.insert(old, new);
            }
        }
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

    fn visit_local_assignment_end(&mut self, local: &ast::LocalAssignment) {
        // Declared after the values, which see the names from outside.
        for name in local.names() {
            self.declare(name);
        }
    }

    fn visit_local_function(&mut self, function: &ast::LocalFunction) {
        // Seen inside its own body, so it can call itself.
        self.declare(function.name());
    }

    fn visit_function_body(&mut self, body: &ast::FunctionBody) {
        self.stack.push(HashMap::new());
        for parameter in body.parameters() {
            if let ast::Parameter::Name(name) = parameter {
                self.declare(name);
            }
        }
    }

    fn visit_function_body_end(&mut self, _: &ast::FunctionBody) {
        self.stack.pop();
    }

    fn visit_numeric_for(&mut self, numeric: &ast::NumericFor) {
        self.later(numeric.block(), std::iter::once(numeric.index_variable()));
    }

    fn visit_generic_for(&mut self, generic: &ast::GenericFor) {
        self.later(generic.block(), generic.names().iter());
    }

    fn visit_function_declaration(&mut self, declaration: &ast::FunctionDeclaration) {
        if let Some(first) = declaration.name().names().iter().next() {
            self.refer(first);
        }
    }

    fn visit_var(&mut self, var: &ast::Var) {
        if let ast::Var::Name(name) = var {
            self.refer(name);
        }
    }

    fn visit_prefix(&mut self, prefix: &ast::Prefix) {
        if let ast::Prefix::Name(name) = prefix {
            self.refer(name);
        }
    }

    fn visit_const_assignment_end(&mut self, constant: &ast::luau::ConstAssignment) {
        for name in constant.names() {
            self.declare(name);
        }
    }

    fn visit_const_function(&mut self, function: &ast::luau::ConstFunction) {
        self.declare(function.name());
    }

    // A newer way to make a name, not followed here: the code keeps its names.
    fn visit_if_condition_binding(&mut self, _: &ast::luau::IfConditionBinding) {
        self.unsure = true;
    }
}

impl Scopes {
    /// A loop's variables, declared when its body starts: the loop's own
    /// values (`for i = 1, n`) still see the names from outside.
    fn later<'a>(&mut self, block: &ast::Block, names: impl Iterator<Item = &'a TokenReference>) {
        let mut list = Vec::new();
        for token in names {
            if let TokenType::Identifier { identifier } = token.token_type() {
                let new = self.fresh();
                let at = token.token().start_position().bytes();
                self.renames.insert(at, new);
                list.push((at, identifier.to_string()));
            }
        }
        self.pending.insert(block as *const _, list);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(source: &str) -> String {
        let (out, how) = shield(source);
        assert_eq!(how, Shielded::Renamed, "{source}\n---\n{out}");
        out.to_string()
    }

    #[test]
    fn comments_and_local_names_go_but_lines_and_globals_stay() {
        let out = check(
            "-- The coin counter\nlocal coinsCollected = 0 -- how many\nlocal function addCoins(amount)\n\tcoinsCollected += amount\n\tprint(\"coins\", coinsCollected)\nend\n\naddCoins(5)\n",
        );
        assert!(!out.contains("coin counter") && !out.contains("how many"), "{out}");
        assert!(
            !out.contains("coinsCollected") && !out.contains("addCoins") && !out.contains("amount"),
            "{out}"
        );
        assert!(out.contains("print(\"coins\""), "{out}");
        assert_eq!(out.lines().count(), 8, "{out}");
    }

    #[test]
    fn scopes_shadowing_loops_and_repeat_are_followed() {
        check(
            r#"
local print = print
local x = 1
do local x = x + 1; print(x) end
for i = x, 10 do local i = i * 2; print(i) end
for k, v in pairs({ a = 1, b = 2 }) do print(k, v, x) end
local n = 0
repeat local done = n > 3; n += 1 until done
local t = { x = x, ["y"] = 2 }
function t.go(self, a, ...) return self.x + a, ... end
function t:run(b) return self.x + b end
local function fact(n) if n <= 1 then return 1 end return n * fact(n - 1) end
local s = `value {x} and {fact(3)}`
local y: number = if x > 0 then x else -x
type Point = { x: number }
local p: Point = { x = y }
while p.x > 100 do p.x -= 1 end
local f = function(x) return function() return x end end
return f, s, t, p
"#,
        );
    }

    fn check_hard(source: &str) -> String {
        let (out, hardened) = harden(source);
        assert!(hardened, "not hardened: {out}");
        out
    }

    #[test]
    fn host_copies_hide_strings_fields_and_lines() {
        let source = "--!strict\nlocal Players = game:GetService(\"Players\")\nlocal secretPrize = 'golden sword'\nlocal function award(player)\n  player.leaderstats.Coins.Value += 100 -- prize\n  print(secretPrize)\nend\nPlayers.PlayerAdded:Connect(award)\n";
        let out = check_hard(source);
        assert!(out.starts_with("--!strict\n"), "{out}");
        for hidden in ["Players\"", "golden", "leaderstats", "Coins", "secretPrize", "award", "prize"] {
            assert!(!out.contains(hidden), "{hidden} still shows: {out}");
        }
    }

    #[test]
    fn host_copies_keep_function_names_and_still_run() {
        let source = "local t = {}\nfunction t.add(a, b) return a + b end\nfunction t.inner.deep() end\nlocal s = \"tab\\there\"\nreturn t.add(2, 3), s, t.add\n";
        let (out, hardened) = harden(source);
        assert!(hardened && out.contains(".add(") && out.contains(".inner.deep("), "{out}");
        let runs =
            "local t = { inner = {} }\nfunction t.add(a, b) return a + b end\nreturn t.add(2, 3) .. 'x'\n";
        let lua = mlua::Lua::new();
        let before: String = lua.load(runs).eval().unwrap();
        let after: String = lua.load(check_hard(runs)).eval().unwrap();
        assert_eq!(before, after);
    }

    #[test]
    fn hot_comments_stay() {
        let out = check("--!native\n--!optimize 2\nlocal a = 1\nreturn a\n");
        assert!(out.starts_with("--!native\n--!optimize 2\n"), "{out}");
    }

    #[test]
    fn code_that_does_not_compile_goes_as_it_was() {
        assert_eq!(shield("local = 1").1, Shielded::AsWritten);
        assert_eq!(&*shield("local = 1").0, "local = 1");
    }

    #[test]
    fn the_shielded_code_runs_the_same() {
        let source = "local total = 0\nfor index = 1, 10 do\n  local square = index * index -- squares\n  total += square\nend\nlocal function twice(value) return value * 2 end\nreturn twice(total)\n";
        let lua = mlua::Lua::new();
        let before: i64 = lua.load(source).eval().unwrap();
        let after: i64 = lua.load(&*check(source)).eval().unwrap();
        assert_eq!(before, after);
    }
}
