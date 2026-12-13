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
        RENDER_FRAMES.fetch_add(1, Ordering::Relaxed);
    }
}

/// The render thread's average milliseconds a frame since the last call.
pub fn take_render_ms() -> f64 {
    let nanos = RENDER_NANOS.swap(0, Ordering::Relaxed);
    let frames = RENDER_FRAMES.swap(0, Ordering::Relaxed);
    if frames == 0 { 0.0 } else { nanos as f64 / 1e6 / frames as f64 }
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
