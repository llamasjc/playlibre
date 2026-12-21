//! Where each frame's drawing time goes: the render thread's own work, and
//! each render pass on the processor and on the graphics card.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use bevy::diagnostic::DiagnosticsStore;
use bevy::prelude::*;
use bevy::render::diagnostic::RenderDiagnosticsPlugin;
use bevy::render::{Render, RenderApp, RenderSystems};

static RENDER_NANOS: AtomicU64 = AtomicU64::new(0);
static RENDER_FRAMES: AtomicU64 = AtomicU64::new(0);
static PASSES: Mutex<Vec<Pass>> = Mutex::new(Vec::new());
static DRAWN: AtomicU64 = AtomicU64::new(0);
static MAIN_NANOS: AtomicU64 = AtomicU64::new(0);
static MAIN_FRAMES: AtomicU64 = AtomicU64::new(0);
static WAIT_NANOS: AtomicU64 = AtomicU64::new(0);

/// Runs before everything else in a frame on the main thread.
#[derive(bevy::ecs::schedule::ScheduleLabel, Clone, Debug, PartialEq, Eq, Hash)]
struct FrameStart;

/// Runs after everything else in a frame on the main thread.
#[derive(bevy::ecs::schedule::ScheduleLabel, Clone, Debug, PartialEq, Eq, Hash)]
struct FrameEnd;

#[derive(Resource, Default)]
struct MainBegan(Option<Instant>);

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Pass {
    pub name: String,
    pub cpu: f64,
    pub gpu: Option<f64>,
}

#[derive(Resource, Default)]
struct Began(Option<Instant>);

pub fn add(app: &mut App) {
    app.add_plugins(RenderDiagnosticsPlugin).add_systems(Last, (read_passes, count_drawn));
    app.init_schedule(FrameStart).init_schedule(FrameEnd).init_resource::<MainBegan>();
    {
        let mut order = app.world_mut().resource_mut::<bevy::app::MainScheduleOrder>();
        order.insert_before(First, FrameStart);
        order.insert_after(Last, FrameEnd);
    }
    app.add_systems(FrameStart, main_began).add_systems(FrameEnd, main_ended);
    if let Some(render) = app.get_sub_app_mut(RenderApp) {
        render.init_resource::<Began>().add_systems(
            Render,
            (
                began.after(RenderSystems::ExtractCommands).before(RenderSystems::PrepareAssets),
                ended.in_set(RenderSystems::PostCleanup),
            ),
        );
    }
}

fn began(mut at: ResMut<Began>) {
    at.0 = Some(Instant::now());
}

fn ended(mut at: ResMut<Began>) {
    if let Some(at) = at.0.take() {
        RENDER_NANOS.fetch_add(at.elapsed().as_nanos() as u64, Ordering::Relaxed);
        WAIT_NANOS.fetch_add(
            (bevy::render::renderer::take_screen_wait() * 1e9) as u64,
            Ordering::Relaxed,
        );
        RENDER_FRAMES.fetch_add(1, Ordering::Relaxed);
    }
}

fn main_began(mut at: ResMut<MainBegan>) {
    at.0 = Some(Instant::now());
}

fn main_ended(mut at: ResMut<MainBegan>) {
    if let Some(at) = at.0.take() {
        MAIN_NANOS.fetch_add(at.elapsed().as_nanos() as u64, Ordering::Relaxed);
        MAIN_FRAMES.fetch_add(1, Ordering::Relaxed);
    }
}

/// Where a frame's time went, in milliseconds a frame, since the last call.
/// The main thread (game step, UI, copying parts to the 3D view) and the
/// render thread run side by side, so the slower of the two sets the frame
/// rate. `screen_wait` is the render thread's time waiting for the screen
/// (with VSync on, for its next refresh): waiting, not work.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Split {
    pub main: f64,
    pub render: f64,
    pub screen_wait: f64,
}

pub fn take_split() -> Split {
    let per = |nanos: u64, frames: u64| if frames == 0 { 0.0 } else { nanos as f64 / 1e6 / frames as f64 };
    let render_frames = RENDER_FRAMES.swap(0, Ordering::Relaxed);
    let render_all = per(RENDER_NANOS.swap(0, Ordering::Relaxed), render_frames);
    let wait = per(WAIT_NANOS.swap(0, Ordering::Relaxed), render_frames);
    Split {
        main: per(MAIN_NANOS.swap(0, Ordering::Relaxed), MAIN_FRAMES.swap(0, Ordering::Relaxed)),
        render: (render_all - wait).max(0.0),
        screen_wait: wait.min(render_all),
    }
}

/// The render passes, slowest first, in milliseconds.
pub fn passes() -> Vec<Pass> {
    PASSES.lock().map(|p| p.clone()).unwrap_or_default()
}

fn read_passes(store: Option<Res<DiagnosticsStore>>, mut frames: Local<u32>) {
    *frames += 1;
    if !(*frames).is_multiple_of(30) {
        return;
    }
    let Some(store) = store else { return };
    let mut passes: Vec<Pass> = Vec::new();
    for d in store.iter() {
        let path = d.path().as_str();
        let Some(rest) = path.strip_prefix("render/") else { continue };
        let (name, gpu) = if let Some(n) = rest.strip_suffix("/elapsed_cpu") {
            (n, false)
        } else if let Some(n) = rest.strip_suffix("/elapsed_gpu") {
            (n, true)
        } else {
            continue;
        };
        let Some(ms) = d.average() else { continue };
        let at = match passes.iter().position(|p| p.name == name) {
            Some(i) => i,
            None => {
                passes.push(Pass { name: name.to_owned(), ..default() });
                passes.len() - 1
            }
        };
        if gpu {
            passes[at].gpu = Some(ms);
        } else {
            passes[at].cpu = ms;
        }
    }
    passes.sort_by(|a, b| b.gpu.unwrap_or(b.cpu).total_cmp(&a.gpu.unwrap_or(a.cpu)));
    if let Ok(mut p) = PASSES.lock() {
        *p = passes;
    }
}

pub fn drawn() -> u64 {
    DRAWN.load(Ordering::Relaxed)
}

fn count_drawn(meshes: Query<&ViewVisibility, With<Mesh3d>>, mut frames: Local<u32>) {
    *frames += 1;
    if !(*frames).is_multiple_of(30) {
        return;
    }
    let n = meshes.iter().filter(|v| v.get()).count();
    DRAWN.store(n as u64, Ordering::Relaxed);
}
