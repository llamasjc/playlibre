//! Web requests from scripts: `HttpService:GetAsync`, `PostAsync` and
//! `RequestAsync`.
//!
//! The usual safe setup for games:
//!
//! - **Off until the game's creator turns it on.** The switch is the
//!   Workspace's "Allow web requests" game setting (saved with the game, and
//!   read from `HttpService.HttpEnabled` in imported place files).
//! - **Server scripts only.** A player's computer never sends them, so a
//!   game can't use its players' connections, and keys in server code stay
//!   on the server.
//! - **At most [`MAX_REQUESTS_PER_MINUTE`] a minute per server**, with caps
//!   on the size of what is sent and what comes back, and a time limit.
//!
//! This crate only checks and queues requests: the app fetches them (see
//! [`crate::ScriptRuntime::take_web_requests`]) and refuses addresses on
//! private networks, so a game can't reach the machine that hosts it or
//! anything next to it.

use std::collections::{HashMap, VecDeque};
use std::time::Duration;

use mlua::{Lua, Table, Value};
use playlibre_instance::PropertyValue;
use web_time::Instant;

use crate::bindings::{Side, host, running_side};
use crate::net::NetRole;

/// The Workspace extra that holds the game's "Allow web requests" setting.
pub const HTTP_ENABLED: &str = "HttpEnabled";
/// Requests one server may send in any minute.
pub const MAX_REQUESTS_PER_MINUTE: usize = 500;
/// The most a request's body may hold.
pub const MAX_REQUEST_BODY: usize = 1024 * 1024;
/// The most a response's body may hold; bigger ones fail.
pub const MAX_RESPONSE_BODY: u64 = 4 * 1024 * 1024;
/// How long a whole request may take, redirects included.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// The longest a URL may be.
pub const MAX_URL: usize = 8 * 1024;
/// The most headers a request may set, and their total size.
pub const MAX_HEADERS: usize = 64;
pub const MAX_HEADER_BYTES: usize = 16 * 1024;
/// Requests waiting for the app at once; more fail at once.
const MAX_WAITING: usize = 256;

/// The methods `RequestAsync` takes.
pub const METHODS: &[&str] = &["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE", "OPTIONS"];

/// Headers the app sets itself, which scripts may not.
const RESERVED_HEADERS: &[&str] = &[
    "host",
    "content-length",
    "transfer-encoding",
    "connection",
    "keep-alive",
    "upgrade",
    "te",
    "trailer",
    "expect",
    "proxy-authorization",
    "proxy-connection",
];

/// One request a script made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebRequest {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

/// What came back from a request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebResponse {
    pub status: u16,
    pub status_text: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

/// A response, or why there was none (could not connect, timed out, an
/// address that isn't allowed...).
pub type WebAnswer = Result<WebResponse, String>;

/// Requests waiting for the app, and answers waiting for scripts.
#[derive(Debug, Default)]
pub(crate) struct WebQueue {
    /// The app fetches requests ([`crate::ScriptRuntime::link_web`]).
    linked: bool,
    next_ticket: u64,
    /// When each request of the last minute was sent.
    sent: VecDeque<Instant>,
    waiting: Vec<(u64, WebRequest)>,
    /// Tickets sent to the app and not yet answered.
    open: usize,
    answers: HashMap<u64, WebAnswer>,
}

impl WebQueue {
    pub(crate) fn link(&mut self) {
        self.linked = true;
    }

    pub(crate) fn take(&mut self) -> Vec<(u64, WebRequest)> {
        let taken = std::mem::take(&mut self.waiting);
        self.open += taken.len();
        taken
    }

    pub(crate) fn answer(&mut self, ticket: u64, answer: WebAnswer) {
        if ticket != 0 && ticket <= self.next_ticket {
            self.open = self.open.saturating_sub(1);
            self.answers.insert(ticket, answer);
        }
    }

    /// Counts a request against the minute's allowance, if there is room.
    fn spend(&mut self, now: Instant) -> bool {
        while self.sent.front().is_some_and(|t| now.duration_since(*t) >= Duration::from_secs(60)) {
            self.sent.pop_front();
        }
        if self.sent.len() >= MAX_REQUESTS_PER_MINUTE {
            return false;
        }
        self.sent.push_back(now);
        true
    }
}

fn runtime_err(message: impl Into<String>) -> mlua::Error {
    mlua::Error::runtime(message.into())
}

/// Whether the game's creator allowed web requests.
pub(crate) fn enabled(lua: &Lua) -> bool {
    let host = host(lua);
    let tree = host.tree.borrow();
    matches!(tree.get_extra(tree.workspace(), HTTP_ENABLED), Ok(Some(PropertyValue::Bool(true))))
}

/// Whether the running code may send a request: server code only.
fn on_server(lua: &Lua) -> bool {
    crate::net::role(lua) != NetRole::Client && running_side(lua) != Some(Side::Client)
}

fn is_token(name: &str) -> bool {
    !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
}

/// The scheme and host of `url`, if it is an http or https address with
/// a host. The app checks where the host leads before connecting.
pub fn url_host(url: &str) -> Option<(&str, &str)> {
    let (scheme, rest) = url.split_once("://")?;
    let scheme = match scheme.to_ascii_lowercase().as_str() {
        "http" => "http",
        "https" => "https",
        _ => return None,
    };
    let authority = rest.split(['/', '?', '#']).next()?;
    // `user:password@` is refused: it hides where a request really goes.
    if authority.contains('@') {
        return None;
    }
    let host = match authority.strip_prefix('[') {
        Some(v6) => v6.split(']').next()?,
        None => authority.rsplit_once(':').map_or(authority, |(h, _)| h),
    };
    (!host.is_empty()).then_some((scheme, host))
}

/// Why `request` can't be sent, if it can't. Done before it is queued, so
/// a script gets the error where it made the call.
pub fn check_request(request: &WebRequest) -> Result<(), String> {
    if !METHODS.contains(&request.method.as_str()) {
        return Err(format!("{} is not a method web requests can use", request.method));
    }
    if request.url.len() > MAX_URL {
        return Err(format!("a URL can be at most {MAX_URL} characters"));
    }
    if request.url.bytes().any(|b| b <= b' ' || b == 0x7f) {
        return Err("a URL can't hold spaces or control characters (use UrlEncode)".into());
    }
    if url_host(&request.url).is_none() {
        return Err("only http:// and https:// addresses with a host name can be requested".into());
    }
    if matches!(request.method.as_str(), "GET" | "HEAD") && !request.body.is_empty() {
        return Err(format!("a {} request can't have a body", request.method));
    }
    if request.body.len() > MAX_REQUEST_BODY {
        return Err(format!("a request body can be at most {MAX_REQUEST_BODY} bytes"));
    }
    if request.headers.len() > MAX_HEADERS {
        return Err(format!("a request can set at most {MAX_HEADERS} headers"));
    }
    let mut total = 0;
    for (name, value) in &request.headers {
        total += name.len() + value.len();
        if !is_token(name) {
            return Err(format!("{name:?} is not a valid header name"));
        }
        let lower = name.to_ascii_lowercase();
        if RESERVED_HEADERS.contains(&lower.as_str()) || lower.starts_with("playlibre-") {
            return Err(format!("the {name} header can't be set by scripts"));
        }
        if value.bytes().any(|b| (b < b' ' && b != b'\t') || b == 0x7f) {
            return Err(format!("the {name} header's value can't hold control characters or line breaks"));
        }
    }
    if total > MAX_HEADER_BYTES {
        return Err(format!("a request's headers can take at most {MAX_HEADER_BYTES} bytes"));
    }
    Ok(())
}

fn try_send(
    lua: &Lua,
    (method, url, headers, body): (String, String, Option<Table>, Option<mlua::LuaString>),
) -> mlua::Result<f64> {
    if !on_server(lua) {
        return Err(runtime_err(
            "web requests can only be sent from the server (a Script, not a LocalScript)",
        ));
    }
    if !enabled(lua) {
        return Err(runtime_err(
            "Http requests are not enabled. Turn on \"Allow web requests\" in the Workspace's game settings",
        ));
    }
    let mut list = Vec::new();
    if let Some(headers) = headers {
        for pair in headers.pairs::<Value, Value>() {
            let (k, v) = pair?;
            let (Value::String(k), Value::String(v)) = (&k, &v) else {
                return Err(runtime_err("headers must be a table of text names to text values"));
            };
            list.push((k.to_str()?.to_string(), v.to_str()?.to_string()));
        }
    }
    let request = WebRequest {
        method: method.to_ascii_uppercase(),
        url,
        headers: list,
        body: body.map(|b| b.as_bytes().to_vec()).unwrap_or_default(),
    };
    check_request(&request).map_err(runtime_err)?;
    let host = host(lua);
    let mut world = host.world.borrow_mut();
    let web = &mut world.web;
    if !web.linked {
        return Err(runtime_err("web requests can't be sent from here"));
    }
    if web.waiting.len() + web.open >= MAX_WAITING {
        return Err(runtime_err("too many web requests are waiting for an answer"));
    }
    if !web.spend(Instant::now()) {
        return Err(runtime_err(format!(
            "Number of requests exceeded limit: at most {MAX_REQUESTS_PER_MINUTE} a minute"
        )));
    }
    web.next_ticket += 1;
    let ticket = web.next_ticket;
    web.waiting.push((ticket, request));
    Ok(ticket as f64)
}

/// `web_send`: the request's ticket, or nil and why it can't be sent (so
/// the layer raises a plain message).
fn send(
    lua: &Lua,
    args: (String, String, Option<Table>, Option<mlua::LuaString>),
) -> mlua::Result<(Option<f64>, Option<String>)> {
    Ok(match try_send(lua, args) {
        Ok(ticket) => (Some(ticket), None),
        Err(mlua::Error::RuntimeError(why)) => (None, Some(why)),
        Err(e) => return Err(e),
    })
}

fn poll(lua: &Lua, ticket: f64) -> mlua::Result<Value> {
    let answer = host(lua).world.borrow_mut().web.answers.remove(&(ticket as u64));
    let Some(answer) = answer else { return Ok(Value::Nil) };
    let t = lua.create_table()?;
    match answer {
        Ok(r) => {
            t.set("status", r.status)?;
            t.set("message", r.status_text)?;
            let headers = lua.create_table()?;
            for (k, v) in r.headers {
                // Repeated headers are joined, as the docs describe.
                let joined = match headers.raw_get::<Option<String>>(k.as_str())? {
                    Some(before) => format!("{before}, {v}"),
                    None => v,
                };
                headers.raw_set(k, joined)?;
            }
            t.set("headers", headers)?;
            t.set("body", lua.create_string(&r.body)?)?;
        }
        Err(why) => t.set("why", why)?,
    }
    Ok(Value::Table(t))
}

/// Adds `web_send`, `web_poll` and `web_enabled` to the lenient layer, for
/// `HttpService`'s request methods written in Luau.
pub(crate) fn add_to_layer(lua: &Lua, layer: &Table) -> mlua::Result<()> {
    layer.set("web_send", lua.create_function(send)?)?;
    layer.set("web_poll", lua.create_function(poll)?)?;
    layer.set("web_enabled", lua.create_function(|lua, ()| Ok(enabled(lua)))?)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn get(url: &str) -> WebRequest {
        WebRequest { method: "GET".into(), url: url.into(), headers: Vec::new(), body: Vec::new() }
    }

    #[test]
    fn hosts() {
        assert_eq!(url_host("https://example.com/a?b"), Some(("https", "example.com")));
        assert_eq!(url_host("HTTP://example.com:8080"), Some(("http", "example.com")));
        assert_eq!(url_host("http://[::1]:80/"), Some(("http", "::1")));
        assert_eq!(url_host("ftp://example.com"), None);
        assert_eq!(url_host("http://user@example.com"), None);
        assert_eq!(url_host("http:///path"), None);
        assert_eq!(url_host("example.com"), None);
    }

    #[test]
    fn checks() {
        assert!(check_request(&get("https://example.com")).is_ok());
        assert!(check_request(&get("https://exa mple.com")).is_err());
        assert!(check_request(&get("file:///etc/passwd")).is_err());
        let mut r = get("https://example.com");
        r.body = b"x".to_vec();
        assert!(check_request(&r).is_err());
        r.method = "POST".into();
        assert!(check_request(&r).is_ok());
        r.headers.push(("Host".into(), "other".into()));
        assert!(check_request(&r).is_err());
        r.headers = vec![("X-Ok".into(), "a\r\nInjected: 1".into())];
        assert!(check_request(&r).is_err());
        r.method = "CONNECT".into();
        r.headers.clear();
        assert!(check_request(&r).is_err());
    }

    #[test]
    fn minute_allowance() {
        let mut q = WebQueue::default();
        let start = Instant::now();
        for _ in 0..MAX_REQUESTS_PER_MINUTE {
            assert!(q.spend(start));
        }
        assert!(!q.spend(start + Duration::from_secs(59)));
        assert!(q.spend(start + Duration::from_secs(60)));
    }
}
