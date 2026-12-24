//! Stands in for sccache, and runs it for everything but PlayLibre's own crates.
//!
//! Without sccache, Cargo starts on a crate as soon as the ones it uses have
//! their types ready. sccache hands a crate over only once it is completely
//! done, so the big crates of the game compiled one after the other. They
//! change with nearly every commit, which leaves little to cache.
//!
//! It has to be called sccache: that is how the `cc` crate knows it can
//! compile C and C++ through it too.

use std::path::Path;
use std::process::{Command, exit};
use std::{env, io::Write};

fn main() {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let rustc = args.first().is_some_and(|a| Path::new(a).file_stem().is_some_and(|s| s == "rustc"));
    let own = env::var("CARGO_PKG_NAME").is_ok_and(|name| name.starts_with("playlibre"));
    let mut command = if rustc && own {
        let mut command = Command::new(&args[0]);
        command.args(&args[1..]);
        command
    } else {
        let sccache = env::var_os("SCCACHE_PATH").expect("SCCACHE_PATH is not set");
        let mut command = Command::new(sccache);
        command.args(&args);
        command
    };
    match command.status() {
        Ok(status) => exit(status.code().unwrap_or(1)),
        Err(err) => {
            let _ = writeln!(std::io::stderr(), "can't run {command:?}: {err}");
            exit(1)
        }
    }
}
