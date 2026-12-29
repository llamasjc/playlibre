use std::cell::Cell;

use bevy::prelude::*;
use bevy::window::{CursorGrabMode, CursorOptions, PrimaryWindow};

use crate::play::{MenuTab, Web};

thread_local! {
    static WANTED: Cell<bool> = const { Cell::new(false) };
    static HELD: Cell<bool> = const { Cell::new(false) };
}

pub fn watch(cursors: Query<&CursorOptions, With<PrimaryWindow>>, mut web: NonSendMut<Web>) {
    let Some(window) = web_sys::window() else { return };
    let Some(document) = window.document() else { return };
    let want = cursors.single().is_ok_and(|c| c.grab_mode == CursorGrabMode::Locked);
    let held = document.pointer_lock_element().is_some();
    if WANTED.get() && want && HELD.get() && !held && document.has_focus().unwrap_or(false) {
        web.paused = true;
        web.tab = MenuTab::Players;
    }
    if WANTED.get() != want {
        let _ = js_sys::Reflect::set(&window, &"playlibreHold".into(), &want.into());
    }
    WANTED.set(want);
    HELD.set(held);
}
