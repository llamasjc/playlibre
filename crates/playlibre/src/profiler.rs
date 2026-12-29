//! Where each frame's drawing time goes: the render thread's own work, and
//! each render pass on the processor and on the graphics card.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use bevy::diagnostic::DiagnosticsStore;
use bevy::ecs::schedule::SingleThreadedExecutor;
use bevy::prelude::*;
use bevy::render::diagnostic::RenderDiagnosticsPlugin;
use bevy::render::{Render, RenderApp, RenderSystems};

static RENDER_NANOS: AtomicU64 = AtomicU64::new(0);
static RENDER_FRAMES: AtomicU64 = AtomicU64::new(0);
static PASSES: Mutex<Vec<Pass>> = Mutex::new(Vec::new());
static DRAWN: AtomicU64 = AtomicU64::new(0);
static MAIN_NANOS: AtomicU64 = AtomicU64::new(0);
static WAIT_NANOS: AtomicU64 = AtomicU64::new(0);
/// What each frame kept the main thread, the render thread and the graphics
/// card busy for lately, in nanoseconds.
static BUSY: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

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
    app.add_plugins(RenderDiagnosticsPlugin).add_systems(Last, (timing, read_passes, count_drawn).chain());
    for mut mark in [Schedule::new(FrameStart), Schedule::new(FrameEnd)] {
        // One tiny system each: waking another thread for it would cost more.
        mark.set_executor(SingleThreadedExecutor::new());
        app.add_schedule(mark);
    }
    app.init_resource::<MainBegan>();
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
        let took = at.elapsed().as_nanos() as u64;
        let waited = (bevy::render::renderer::take_screen_wait() * 1e9) as u64;
        RENDER_NANOS.fetch_add(took, Ordering::Relaxed);
        WAIT_NANOS.fetch_add(waited, Ordering::Relaxed);
        note_busy(&BUSY[1], took.saturating_sub(waited));
        RENDER_FRAMES.fetch_add(1, Ordering::Relaxed);
    }
}

fn main_began(mut at: ResMut<MainBegan>) {
    at.0 = Some(Instant::now());
}

fn main_ended(mut at: ResMut<MainBegan>) {
    if let Some(at) = at.0.take() {
        let took = at.elapsed().as_nanos() as u64;
        MAIN_NANOS.fetch_add(took, Ordering::Relaxed);
        note_busy(&BUSY[0], took);
    }
}

/// Each is written by one thread only.
fn note_busy(to: &AtomicU64, took: u64) {
    let was = to.load(Ordering::Relaxed);
    to.store(was - was / 32 + took / 32, Ordering::Relaxed);
}

/// How long the busiest of the main thread, the render thread and the
/// graphics card works on a frame lately, in seconds.
pub fn busiest() -> f32 {
    BUSY.iter().map(|b| b.load(Ordering::Relaxed)).max().unwrap_or(0) as f32 / 1e9
}

/// Where a frame's time went, in milliseconds a frame, since the last call.
/// The main thread (game step, UI, copying parts to the 3D view) and the
/// render thread run side by side, so the slower of the two sets the frame
/// rate. `screen_wait` is the render thread's time waiting for the screen
/// (with VSync on, for its next refresh): waiting, not work.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Split {
    /// How many frames the render thread drew.
    pub frames: u64,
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
        frames: render_frames,
        main: per(MAIN_NANOS.swap(0, Ordering::Relaxed), render_frames),
        render: (render_all - wait).max(0.0),
        screen_wait: wait.min(render_all),
    }
}

/// The render passes, slowest first, in milliseconds.
pub fn passes() -> Vec<Pass> {
    PASSES.lock().map(|p| p.clone()).unwrap_or_default()
}

/// All the graphics card's timed work in a frame, in milliseconds. A pass
/// timed inside another (`fxaa/fxaa`) is already in the outer one.
pub fn gpu_total(passes: &[Pass]) -> f64 {
    let inside = |name: &str| {
        name.rsplit_once('/')
            .is_some_and(|(outer, _)| passes.iter().any(|p| p.name == outer && p.gpu.is_some()))
    };
    passes.iter().filter(|p| !inside(&p.name)).filter_map(|p| p.gpu).sum()
}

/// How far back a pass's times count.
const RECENT: Duration = Duration::from_secs(5);
/// A pass not drawn for this long is off now, and left out.
const GONE: Duration = Duration::from_secs(2);

/// The average of a pass's times over the last seconds before `newest`, the
/// last time any pass was drawn; `None` for an effect since turned off.
fn recent_average(times: impl Iterator<Item = (Instant, f64)>, newest: Instant) -> Option<f64> {
    let (mut sum, mut count, mut last) = (0.0, 0u32, None);
    for (at, ms) in times {
        if ms.is_finite() && newest.saturating_duration_since(at) <= RECENT {
            sum += ms;
            count += 1;
            last = last.max(Some(at));
        }
    }
    (newest.saturating_duration_since(last?) <= GONE).then(|| sum / f64::from(count))
}

fn timing(editor: Option<NonSend<crate::Editor>>) {
    let on = !crate::MOBILE || editor.is_some_and(|e| e.stats.shown) || crate::bench::plan().is_some();
    if bevy::render::diagnostic::TIMING.swap(on, Ordering::Relaxed) && !on {
        if let Ok(mut p) = PASSES.lock() {
            p.clear();
        }
        BUSY[2].store(0, Ordering::Relaxed);
    }
}

fn read_passes(store: Option<Res<DiagnosticsStore>>, mut frames: Local<u32>) {
    if !bevy::render::diagnostic::TIMING.load(Ordering::Relaxed) {
        return;
    }
    *frames += 1;
    if !(*frames).is_multiple_of(30) {
        return;
    }
    let Some(store) = store else { return };
    let timed = store.iter().filter(|d| d.path().as_str().starts_with("render/"));
    let Some(newest) = timed.filter_map(|d| d.measurement().map(|m| m.time)).max() else { return };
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
        let Some(ms) = recent_average(d.measurements().map(|m| (m.time, m.value)), newest) else { continue };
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
    BUSY[2].store((gpu_total(&passes) * 1e6) as u64, Ordering::Relaxed);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_effect_turned_off_leaves_the_report() {
        let start = Instant::now();
        let at = |s: u64| start + Duration::from_secs(s);
        let ssao = [(at(0), 13.0), (at(1), 14.0)];
        assert_eq!(recent_average(ssao.into_iter(), at(1)), Some(13.5));
        assert_eq!(recent_average(ssao.into_iter(), at(4)), None);
        let bloom = [(at(0), 9.0), (at(7), 1.0), (at(8), 2.0), (at(9), f64::NAN)];
        assert_eq!(recent_average(bloom.into_iter(), at(9)), Some(1.5), "old times don't count");
    }

    #[test]
    fn a_pass_inside_another_counts_once() {
        let pass = |name: &str, gpu| Pass { name: name.into(), cpu: 0.0, gpu };
        let passes = [
            pass("fxaa", Some(0.2)),
            pass("fxaa/fxaa", Some(0.2)),
            pass("post/alone", Some(0.5)),
            pass("clustering", None),
        ];
        assert!((gpu_total(&passes) - 0.7).abs() < 1e-9);
    }
}
