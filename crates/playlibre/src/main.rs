// On Windows the app opens as a window with no console behind it.
// `playlibre server`, `playlibre shapes` and `playlibre help` borrow the terminal they were
// typed in instead (see `attach_terminal`).
#![cfg_attr(all(not(debug_assertions), feature = "app"), windows_subsystem = "windows")]

fn main() {
    playlibre::run();
}
