use std::collections::HashSet;

use bevy::prelude::*;

use crate::pictures::{HUB_ASSET, fetch_ahead, generation};
use crate::view::{EngineSet, EngineState};

const SLOTS_A_FRAME: usize = 2048;
const REST: f32 = 5.0;

#[derive(Default)]
struct Ahead {
    place: usize,
    rest: f32,
    seen: HashSet<String>,
    generation: u64,
}

pub(crate) fn build(app: &mut App) {
    app.add_systems(Update, look_ahead.after(EngineSet::Sync));
}

fn look_ahead(engine: NonSend<EngineState>, mut ahead: Local<Ahead>, time: Res<Time>) {
    let ahead = &mut *ahead;
    let now = generation();
    if engine.session.is_none() || ahead.generation != now {
        *ahead = Ahead { generation: now, ..Ahead::default() };
        if engine.session.is_none() {
            return;
        }
    }
    if ahead.rest > 0.0 {
        ahead.rest -= time.delta_secs();
        return;
    }
    let tree = engine.tree.borrow();
    let end = ahead.place + SLOTS_A_FRAME;
    let seen = &mut ahead.seen;
    tree.visit_strings_in(ahead.place..end, |s| {
        let s = s.trim();
        if s.starts_with(HUB_ASSET) && !seen.contains(s) {
            seen.insert(s.to_owned());
            fetch_ahead(s);
        }
    });
    if end >= tree.len_slots() {
        ahead.place = 0;
        ahead.rest = REST;
    } else {
        ahead.place = end;
    }
}
