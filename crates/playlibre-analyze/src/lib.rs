#![allow(unsafe_code)]

use std::ffi::{c_char, c_int, c_void};
use std::ptr::NonNull;

use mlua as _;

unsafe extern "C" {
    fn plx_new(defs: *const c_char, len: usize, error: *mut *mut c_char) -> *mut c_void;
    fn plx_free(p: *mut c_void);
    fn plx_free_string(s: *mut c_char);
    fn plx_set(
        p: *mut c_void,
        name: *const c_char,
        name_len: usize,
        src: *const c_char,
        src_len: usize,
        module: c_int,
    );
    fn plx_tree(p: *mut c_void, text: *const c_char, len: usize);
    fn plx_remove(p: *mut c_void, name: *const c_char, name_len: usize);
    fn plx_check(p: *mut c_void, name: *const c_char, name_len: usize, out_len: *mut usize) -> *const c_char;
    fn plx_complete(
        p: *mut c_void,
        name: *const c_char,
        name_len: usize,
        line: u32,
        column: u32,
        out_len: *mut usize,
    ) -> *const c_char;
}

pub const SEP: char = '\x1f';

const TYPES: &str = include_str!("../../../vendor/luau-lsp-types/globalTypes.None.d.luau");

#[derive(Clone, Debug, PartialEq)]
pub struct Diagnostic {
    pub start: (u32, u32),
    pub end: (u32, u32),
    pub message: String,
    pub warning: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Property,
    Variable,
    Keyword,
    String,
    Type,
    Module,
    Function,
    Path,
    Comment,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Completion {
    pub label: String,
    pub kind: Kind,
    pub detail: String,
    pub deprecated: bool,
    pub fits: bool,
    pub call: bool,
    pub args: bool,
    pub colon: bool,
    pub insert: Option<String>,
}

impl Completion {
    pub fn text(&self) -> &str {
        self.insert.as_deref().unwrap_or(&self.label)
    }
}

pub struct Analyzer {
    raw: NonNull<c_void>,
}

impl Drop for Analyzer {
    fn drop(&mut self) {
        unsafe { plx_free(self.raw.as_ptr()) }
    }
}

impl Analyzer {
    pub fn new() -> Result<Self, String> {
        Self::with_types(&definitions())
    }

    pub fn with_types(defs: &str) -> Result<Self, String> {
        let mut error: *mut c_char = std::ptr::null_mut();
        let raw = unsafe { plx_new(defs.as_ptr().cast(), defs.len(), &mut error) };
        let raw = NonNull::new(raw).ok_or_else(|| "Luau analysis failed to start".to_owned())?;
        let analyzer = Analyzer { raw };
        if !error.is_null() {
            let text = unsafe { std::ffi::CStr::from_ptr(error) }.to_string_lossy().into_owned();
            unsafe { plx_free_string(error) };
            return Err(text);
        }
        Ok(analyzer)
    }

    pub fn set(&mut self, name: &str, source: &str, module: bool) {
        unsafe {
            plx_set(
                self.raw.as_ptr(),
                name.as_ptr().cast(),
                name.len(),
                source.as_ptr().cast(),
                source.len(),
                module as c_int,
            )
        }
    }

    pub fn tree(&mut self, text: &str) {
        unsafe { plx_tree(self.raw.as_ptr(), text.as_ptr().cast(), text.len()) }
    }

    pub fn remove(&mut self, name: &str) {
        unsafe { plx_remove(self.raw.as_ptr(), name.as_ptr().cast(), name.len()) }
    }

    pub fn check(&mut self, name: &str) -> Vec<Diagnostic> {
        let mut len = 0;
        let out = unsafe { plx_check(self.raw.as_ptr(), name.as_ptr().cast(), name.len(), &mut len) };
        let text = read(out, len);
        let mut list: Vec<Diagnostic> = text
            .lines()
            .filter_map(|line| {
                let mut f = line.splitn(6, '\t');
                let warning = f.next()? == "W";
                let mut n = || f.next()?.parse::<u32>().ok();
                let start = (n()?, n()?);
                let end = (n()?, n()?);
                Some(Diagnostic { start, end, message: f.next()?.to_owned(), warning })
            })
            .collect();
        list.sort_by_key(|d| (d.start, d.warning));
        list
    }

    pub fn complete(&mut self, name: &str, line: u32, column: u32) -> Vec<Completion> {
        let mut len = 0;
        let out = unsafe {
            plx_complete(self.raw.as_ptr(), name.as_ptr().cast(), name.len(), line, column, &mut len)
        };
        let text = read(out, len);
        let mut list: Vec<Completion> = text
            .lines()
            .filter_map(|line| {
                let mut f = line.split('\t');
                let kind = match f.next()?.parse::<u8>().ok()? {
                    0 => Kind::Property,
                    1 => Kind::Variable,
                    2 => Kind::Keyword,
                    3 => Kind::String,
                    4 => Kind::Type,
                    5 => Kind::Module,
                    6 => Kind::Function,
                    7 => Kind::Path,
                    _ => Kind::Comment,
                };
                let label = f.next()?.to_owned();
                let detail = f.next()?.to_owned();
                let flags = f.next()?;
                let insert = f.next().filter(|s| !s.is_empty()).map(str::to_owned);
                Some(Completion {
                    label,
                    kind,
                    detail,
                    deprecated: flags.contains('d'),
                    fits: flags.contains('t'),
                    call: flags.contains('a') || flags.contains('i'),
                    args: flags.contains('i'),
                    colon: flags.contains('c'),
                    insert,
                })
            })
            .collect();
        list.sort_by(|a, b| {
            (a.deprecated, !a.fits, a.label.to_lowercase()).cmp(&(
                b.deprecated,
                !b.fits,
                b.label.to_lowercase(),
            ))
        });
        list
    }
}

fn read(out: *const c_char, len: usize) -> String {
    if out.is_null() || len == 0 {
        return String::new();
    }
    let bytes = unsafe { std::slice::from_raw_parts(out.cast::<u8>(), len) };
    String::from_utf8_lossy(bytes).into_owned()
}

pub fn definitions() -> String {
    let meta = TYPES
        .lines()
        .next()
        .and_then(|l| l.strip_prefix("--#METADATA#"))
        .and_then(|j| serde_json::from_str::<serde_json::Value>(j).ok());
    let names = |key: &str| -> Vec<String> {
        meta.as_ref()
            .and_then(|m| m.get(key)?.as_array().cloned())
            .unwrap_or_default()
            .into_iter()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .filter(|n| declared(n))
            .collect()
    };
    let mut out = TYPES.to_owned();
    let new = "\tnew: ((className: string, parent: Instance?) -> Instance),";
    let mut made = String::from("\tnew: ");
    for class in names("CREATABLE_INSTANCES") {
        made.push_str(&format!("((className: \"{class}\", parent: Instance?) -> {class}) & "));
    }
    made.push_str("((className: string, parent: Instance?) -> Instance),");
    out = out.replacen(new, &made, 1);
    let get = "\tfunction GetService(self, className: string): Instance\n";
    let mut services = String::new();
    for service in names("SERVICES") {
        services.push_str(&format!("\tfunction GetService(self, className: \"{service}\"): {service}\n"));
    }
    services.push_str(get);
    out.replacen(get, &services, 1)
}

fn declared(name: &str) -> bool {
    TYPES.contains(&format!("declare extern type {name} "))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(src: &str) -> Vec<Diagnostic> {
        let mut a = Analyzer::new().unwrap();
        a.set("game\x1fWorkspace\x1fScript", src, false);
        a.check("game\x1fWorkspace\x1fScript")
    }

    #[test]
    fn types_load() {
        Analyzer::new().unwrap();
    }

    #[test]
    fn finds_errors() {
        let found =
            check("--!strict\nlocal x: number = \"hi\"\nlocal p = Instance.new(\"Part\")\np.Anchored = 5\n");
        assert!(found.iter().any(|d| d.start.0 == 1 && !d.warning), "{found:?}");
        assert!(found.iter().any(|d| d.start.0 == 3 && !d.warning), "{found:?}");
    }

    #[test]
    fn clean_script() {
        let found = check(
            "local Players = game:GetService(\"Players\")\n\
             Players.PlayerAdded:Connect(function(player)\n\
             \tprint(player.Name)\n\
             end)\n\
             local part = Instance.new(\"Part\")\n\
             part.Position = Vector3.new(0, 5, 0)\n\
             part.Parent = workspace\n\
             task.wait(1)\n",
        );
        assert!(found.is_empty(), "{found:?}");
    }

    #[test]
    fn completes_members() {
        let mut a = Analyzer::new().unwrap();
        let src = "local p = Instance.new(\"Part\")\np.Anch";
        a.set("s", src, false);
        let list = a.complete("s", 1, 6);
        assert!(list.iter().any(|c| c.label == "Anchored"), "{list:?}");
        let src = "local Players = game:GetService(\"Players\")\nPlayers:";
        a.set("s", src, false);
        let list = a.complete("s", 1, 8);
        assert!(list.iter().any(|c| c.label == "GetPlayers"), "{list:?}");
    }

    #[test]
    fn knows_the_tree() {
        let mut a = Analyzer::new().unwrap();
        a.tree("game\x1fWorkspace\tWorkspace\ngame\x1fWorkspace\x1fBaseplate\tPart\ngame\x1fWorkspace\x1fScript\tScript\n");
        let name = "game\x1fWorkspace\x1fScript";
        a.set(
            name,
            "print(workspace.Baseplate, script.Parent.Baseplate)\nprint(workspace.Basplate)\n",
            false,
        );
        let found = a.check(name);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].start.0, 1);
        a.set(name, "print(workspace.Ba)", false);
        let list = a.complete(name, 0, 18);
        assert!(list.iter().any(|c| c.label == "Baseplate"), "{list:?}");
        a.set(name, "print(workspace.Baseplate.Anc)", false);
        let list = a.complete(name, 0, 29);
        assert!(list.iter().any(|c| c.label == "Anchored"), "{list:?}");
        a.set(name, "workspace.Baseplate:Des", false);
        let list = a.complete(name, 0, 23);
        assert!(list.iter().any(|c| c.label == "Destroy" && c.call), "{list:?}");
    }

    #[test]
    fn follows_requires() {
        let mut a = Analyzer::new().unwrap();
        a.set(
            "game\x1fReplicatedStorage\x1fUtil",
            "return { add = function(a: number, b: number) return a + b end }",
            true,
        );
        a.set(
            "game\x1fReplicatedStorage\x1fMain",
            "local Util = require(script.Parent.Util)\nlocal s: string = Util.add(1, 2)\n",
            false,
        );
        let found = a.check("game\x1fReplicatedStorage\x1fMain");
        assert!(found.iter().any(|d| d.start.0 == 1), "{found:?}");
    }
}
