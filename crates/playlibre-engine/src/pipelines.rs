use std::sync::atomic::{AtomicUsize, Ordering};

use bevy::prelude::*;
use bevy::render::render_resource::{CachedPipelineState, PipelineCache, set_start_budget};
use bevy::render::renderer::RenderQueue;
use bevy::render::{Render, RenderApp, RenderSystems};

const BUILDING: usize = usize::MAX;
const LOADING_BUDGET: f32 = 40.0;
const PLAYING_BUDGET: f32 = 4.0;

static BUILT: AtomicUsize = AtomicUsize::new(0);
static UNDRAWN: AtomicUsize = AtomicUsize::new(0);

pub(crate) fn add(app: &mut App) {
    if cfg!(target_arch = "wasm32") {
        app.add_systems(Last, budget);
    }
    if let Some(render) = app.get_sub_app_mut(RenderApp) {
        render.add_systems(Render, count.in_set(RenderSystems::Cleanup));
    }
}

fn budget() {
    let loading = crate::view::LOADING_SCREEN.load(Ordering::Relaxed) || crate::rehearse::looking_around();
    set_start_budget(Some(if loading { LOADING_BUDGET } else { PLAYING_BUDGET }));
}

fn count(pipelines: Res<PipelineCache>, queue: Res<RenderQueue>, mut seen: Local<usize>) {
    let built = pipelines.pipelines().filter(|p| matches!(p.state, CachedPipelineState::Ok(_))).count();
    let waiting = pipelines.waiting_pipelines().next().is_some();
    if built != *seen {
        *seen = built;
        UNDRAWN.fetch_add(1, Ordering::Relaxed);
        queue.on_submitted_work_done(|| {
            UNDRAWN.fetch_sub(1, Ordering::Relaxed);
        });
    }
    let waiting = waiting || UNDRAWN.load(Ordering::Relaxed) > 0;
    BUILT.store(if waiting { BUILDING } else { built }, Ordering::Relaxed);
}

pub fn building() -> bool {
    BUILT.load(Ordering::Relaxed) == BUILDING || crate::rehearse::looking_around()
}

pub fn built() -> Option<usize> {
    Some(BUILT.load(Ordering::Relaxed)).filter(|&n| n != BUILDING)
}
