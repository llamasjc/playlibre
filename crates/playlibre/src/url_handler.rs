//! `playlibre://` links, so Play on the website opens the app straight into
//! a game:
//!
//! - `playlibre://join/<code>` joins the server with that join code;
//! - `playlibre://play/<game>` plays a game by its id (`starter:<name>` or a
//!   published game's id): it joins the best server, or starts one.
//!
//! The parts after the action are percent-encoded. The app registers itself
//! for these links each time it starts (see [`register`]), so a copy that
//! has been opened once handles them.

use std::time::Instant;

/// What a link asks the app to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Launch {
    Join(String),
    Play(String),
    Edit(String),
    /// A private server: the game and the server's code.
    Private {
        game: String,
        code: String,
    },
}

/// A link waiting for the home screen, with when it came.
#[derive(Debug, Clone)]
pub struct PendingLaunch {
    pub launch: Launch,
    pub since: Instant,
}

impl PendingLaunch {
    pub fn new(launch: Launch) -> Self {
        Self { launch, since: Instant::now() }
    }
}

const SCHEME: &str = "playlibre:";

fn after_scheme(arg: &str) -> Option<&str> {
    arg.get(..SCHEME.len()).filter(|s| s.eq_ignore_ascii_case(SCHEME)).map(|_| &arg[SCHEME.len()..])
}

/// Whether a command-line argument is a `playlibre:` link.
pub fn is_link(arg: &str) -> bool {
    after_scheme(arg).is_some()
}

/// Reads a `playlibre://` link, if it is one the app understands.
pub fn parse(link: &str) -> Option<Launch> {
    let rest = after_scheme(link)?.trim_start_matches('/');
    // Some systems add a slash at the end; the parts themselves never hold one.
    let rest = rest.split(['?', '#']).next().unwrap_or("").trim_end_matches('/');
    let (action, value) = rest.split_once('/')?;
    let value = percent_decode(value)?;
    let value = value.trim();
    if value.is_empty() || value.len() > 4096 || value.chars().any(char::is_control) {
        return None;
    }
    match action.to_ascii_lowercase().as_str() {
        "join" => Some(Launch::Join(value.to_owned())),
        "play" => Some(Launch::Play(value.to_owned())),
        "edit" => Some(Launch::Edit(value.to_owned())),
        "private" => {
            let (game, code) = value.rsplit_once(':')?;
            Some(Launch::Private { game: game.to_owned(), code: code.to_owned() })
        }
        _ => None,
    }
}

/// Undoes `%XX` escapes; `None` if the result isn't text.
fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = text.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// Tells the computer that `playlibre://` links open this copy of the app.
/// Quiet and best effort: it runs in the background and a failure only
/// means links don't open the app. On macOS the app bundle's Info.plist
/// registers the links instead.
pub fn register() {
    std::thread::spawn(|| {
        if let Err(why) = register_now() {
            eprintln!("note: could not set up playlibre:// links: {why}");
        }
    });
}

#[cfg(target_os = "linux")]
fn register_now() -> Result<(), String> {
    use std::path::PathBuf;
    // The AppImage itself when it runs from one, which stays put.
    let exe = crate::command::app_path().map_err(|e| e.to_string())?;
    let dir = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share")))
        .ok_or("no home folder")?
        .join("applications");
    // Desktop files quote the program like this (the Desktop Entry spec).
    let quoted: String = exe
        .to_string_lossy()
        .chars()
        .flat_map(|c| match c {
            '"' | '`' | '$' | '\\' => vec!['\\', c],
            c => vec![c],
        })
        .collect();
    let entry = format!(
        "[Desktop Entry]\nType=Application\nName=PlayLibre\nComment=Opens games from playlibre.net\n\
         Exec=\"{quoted}\" %u\nTerminal=false\nNoDisplay=true\nMimeType=x-scheme-handler/playlibre;\n"
    );
    let file = dir.join("playlibre-links.desktop");
    if std::fs::read_to_string(&file).is_ok_and(|old| old == entry) {
        return Ok(());
    }
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    std::fs::write(&file, entry).map_err(|e| e.to_string())?;
    let quiet = |program: &str, args: &[&str]| {
        std::process::Command::new(program)
            .args(args)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
    };
    let _ = quiet("update-desktop-database", &[&dir.to_string_lossy()]);
    quiet("xdg-mime", &["default", "playlibre-links.desktop", "x-scheme-handler/playlibre"])
        .map_err(|e| format!("xdg-mime: {e}"))?;
    Ok(())
}

#[cfg(windows)]
fn register_now() -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    const NO_WINDOW: u32 = 0x0800_0000;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let open = format!("\"{}\" \"%1\"", exe.display());
    let reg = |args: &[&str]| {
        std::process::Command::new("reg")
            .args(args)
            .creation_flags(NO_WINDOW)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
    };
    // Copies from before the rename registered a second, older kind of link.
    let _ = reg(&["delete", r"HKCU\Software\Classes\libroxel", "/f"]);
    let key = r"HKCU\Software\Classes\playlibre";
    let command = format!(r"{key}\shell\open\command");
    for args in [
        vec!["add", key, "/ve", "/d", "URL:PlayLibre", "/f"],
        vec!["add", key, "/v", "URL Protocol", "/d", "", "/f"],
        vec!["add", &command, "/ve", "/d", &open, "/f"],
    ] {
        let status = reg(&args).map_err(|e| e.to_string())?;
        if !status.success() {
            return Err(format!("reg {} failed", args[1]));
        }
    }
    Ok(())
}

#[cfg(not(any(target_os = "linux", windows)))]
fn register_now() -> Result<(), String> {
    Ok(())
}

static ARRIVED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
pub static RAISE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn port_file() -> std::path::PathBuf {
    crate::server::data_dir().join("links.port")
}

pub fn hand_over(link: &str) -> bool {
    use std::io::{BufRead, Write};
    let Some(port) = std::fs::read_to_string(port_file()).ok().and_then(|p| p.trim().parse::<u16>().ok())
    else {
        return false;
    };
    let at = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    let Ok(mut stream) = std::net::TcpStream::connect_timeout(&at, std::time::Duration::from_millis(500))
    else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(2)));
    if writeln!(stream, "playlibre-link {link}").is_err() {
        return false;
    }
    let mut answer = String::new();
    std::io::BufReader::new(stream).read_line(&mut answer).is_ok() && answer.trim() == "ok"
}

pub fn listen() {
    let Ok(listener) = std::net::TcpListener::bind(("127.0.0.1", 0)) else { return };
    let Ok(at) = listener.local_addr() else { return };
    if std::fs::create_dir_all(crate::server::data_dir())
        .and_then(|()| std::fs::write(port_file(), at.port().to_string()))
        .is_err()
    {
        return;
    }
    std::thread::spawn(move || {
        use std::io::{BufRead, Write};
        for mut stream in listener.incoming().flatten() {
            let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(2)));
            let mut line = String::new();
            let Ok(reader) = stream.try_clone() else { continue };
            if std::io::BufReader::new(std::io::Read::take(reader, 8192)).read_line(&mut line).is_err() {
                continue;
            }
            let Some(link) = line.trim().strip_prefix("playlibre-link ").filter(|l| is_link(l)) else {
                continue;
            };
            ARRIVED.lock().unwrap().push(link.to_owned());
            RAISE.store(true, std::sync::atomic::Ordering::Relaxed);
            let _ = writeln!(stream, "ok");
        }
    });
}

pub fn take_arrived() -> Vec<String> {
    std::mem::take(&mut *ARRIVED.lock().unwrap())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_running_copy_takes_links() {
        listen();
        assert!(hand_over("playlibre://edit/x7k2q%3A12"));
        assert_eq!(take_arrived(), ["playlibre://edit/x7k2q%3A12"]);
    }

    #[test]
    fn reads_links_from_the_website() {
        assert_eq!(parse("playlibre://join/abc123"), Some(Launch::Join("abc123".into())));
        assert_eq!(parse("playlibre://join/abc123/"), Some(Launch::Join("abc123".into())));
        assert_eq!(
            parse("PLAYLIBRE://Play/starter%3AKart%20race"),
            Some(Launch::Play("starter:Kart race".into()))
        );
        assert_eq!(
            parse("playlibre://private/x7k2q%3Aabc"),
            Some(Launch::Private { game: "x7k2q".into(), code: "abc".into() })
        );
        assert_eq!(parse("playlibre://edit/x7k2q"), Some(Launch::Edit("x7k2q".into())));
        assert_eq!(parse("playlibre://edit/x7k2q%3A12"), Some(Launch::Edit("x7k2q:12".into())));
        assert_eq!(parse("playlibre:join/a%2Fb"), Some(Launch::Join("a/b".into())));
        assert_eq!(parse("playlibre://join/caf%C3%A9"), Some(Launch::Join("café".into())));
    }

    #[test]
    fn turns_away_anything_else() {
        assert_eq!(parse("https://playlibre.net/join/abc"), None);
        assert_eq!(parse("libroxel://join/abc123"), None);
        assert_eq!(parse("playlibre://delete/everything"), None);
        assert_eq!(parse("playlibre://join/"), None);
        assert_eq!(parse("playlibre://join"), None);
        assert_eq!(parse("playlibre://join/%zz"), None);
        assert_eq!(parse("playlibre://join/%FF"), None);
        assert_eq!(parse("playlibre://join/a%0Ab"), None);
        assert!(!is_link("game.lrx"));
        assert!(!is_link("li"));
    }
}
