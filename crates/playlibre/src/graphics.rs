//! How Bevy may use the graphics card.
//!
//! Some Android GPUs (Mali ones without Vulkan, for example) run OpenGL ES
//! with storage buffers in fragment and compute shaders but not in vertex
//! shaders. Bevy only checks whether storage buffers exist at all, so it
//! builds vertex layouts the driver refuses, and quits on the first frame.
//! On those devices Bevy is told there are no storage buffers, so it uses
//! the uniform buffer path it has for WebGL2 instead.
//!
//! Those devices also draw with OpenGL ES only. Android's Vulkan library
//! is there even without a Vulkan driver, and a Vulkan surface takes the
//! window for itself, so OpenGL ES could no longer draw to it.

use bevy::prelude::World;
use bevy::render::RenderPlugin;
use bevy::render::error_handler::{ErrorType, RenderError, RenderErrorHandler, RenderErrorPolicy};
use bevy::render::settings::{Backends, RenderCreation, WgpuLimits, WgpuSettings};
use std::sync::atomic::{AtomicU8, Ordering};

/// Bevy's renderer, set up for this device.
pub fn render_plugin() -> RenderPlugin {
    if cfg!(target_os = "android") {
        SAFE.store(read_level(), Ordering::Relaxed);
    }
    RenderPlugin {
        render_creation: creation(),
        synchronous_pipeline_compilation: safe_level() > 0,
        ..Default::default()
    }
}

fn creation() -> RenderCreation {
    if cfg!(target_os = "android") {
        let _ = std::fs::remove_file(crate::server::data_dir().join("opengl"));
    }
    let mut settings = settings(cfg!(target_os = "android") && (safe_level() >= MOST || !has_vulkan()));
    if cfg!(target_os = "android") && settings.backends.is_none() {
        settings.backends = Some(Backends::VULKAN);
    }
    RenderCreation::Automatic(Box::new(settings))
}

/// What to do when the graphics card stops answering or runs out of
/// memory: say why on the next start, and close. Making the renderer again
/// in place (Bevy's `Recover`) leaves the old card's meshes and textures
/// behind and can wait forever for a new device, so the window froze on
/// its last picture (often the loading screen) with no way out.
pub fn error_handler() -> RenderErrorHandler {
    STARTED.get_or_init(std::time::Instant::now);
    RenderErrorHandler(on_render_error)
}

static STARTED: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
static LOST: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn restart_after_loss() -> bool {
    LOST.load(std::sync::atomic::Ordering::Relaxed)
}

fn can_restart(kind: &ErrorType, restarted: bool, uptime: std::time::Duration) -> bool {
    !crate::MOBILE && matches!(kind, ErrorType::DeviceLost) && (!restarted || uptime.as_secs() >= 60)
}

fn on_render_error(error: &RenderError, main_world: &mut World, _: &mut World) -> RenderErrorPolicy {
    let uptime = STARTED.get().map(|t| t.elapsed()).unwrap_or_default();
    if can_restart(&error.ty, std::env::var_os("PLAYLIBRE_RESTARTED").is_some(), uptime) {
        LOST.store(true, std::sync::atomic::Ordering::Relaxed);
    } else {
        crate::report::save_crash(&crash_text(&error.ty, &error.description));
    }
    main_world.write_message(bevy::app::AppExit::error());
    RenderErrorPolicy::StopRendering
}

fn crash_text(kind: &ErrorType, description: &str) -> String {
    format!(
        "The graphics card stopped working ({kind:?}). {}\n\n\
         Updating the graphics driver often fixes this.",
        description.trim()
    )
}

/// The renderer's settings. `gles_only` draws with OpenGL ES alone and
/// keeps storage buffers out of Bevy's hands; every other limit stays as
/// the device has it.
///
/// Pipeline statistics stay off everywhere: the profiler (see
/// `profiler.rs`) only reads each pass's time, and counting every vertex
/// and pixel of every pass on top costs phone graphics chips, which draw
/// the screen in tiles, more than it costs a computer's.
fn settings(gles_only: bool) -> WgpuSettings {
    let mut settings = WgpuSettings {
        disabled_features: Some(bevy::render::settings::WgpuFeatures::PIPELINE_STATISTICS_QUERY),
        ..WgpuSettings::default()
    };
    if gles_only {
        settings.backends = Some(Backends::GL);
        settings.constrained_limits = Some(WgpuLimits {
            max_storage_buffers_per_shader_stage: 0,
            max_storage_textures_per_shader_stage: 0,
            ..WgpuLimits::unlimited()
        });
    }
    settings
}

pub fn note_crash(text: &str) {
    if cfg!(target_os = "android") && driver_crash(text) {
        let _ = std::fs::remove_dir_all(crate::server::data_dir().join("shaders"));
        save_level(read_level().saturating_add(1).min(MOST));
    }
}

const MOST: u8 = 3;

const DRIVERS: [&str; 9] = [
    "vulkan.",
    "libvulkan",
    "libllvm-qgl",
    "libllvm-glnext",
    "libgsl",
    "adreno",
    "libmali",
    "libGLES",
    "libEGL",
];

static SAFE: AtomicU8 = AtomicU8::new(0);

/// How far graphics are stepped down after driver crashes on Android:
/// 1 builds pipelines one at a time on the render thread, draw data on the
/// CPU and low graphics, 2 also drops saved shaders, 3 draws with OpenGL ES.
/// A new version steps back up one.
pub fn safe_level() -> u8 {
    SAFE.load(Ordering::Relaxed)
}

fn driver_crash(text: &str) -> bool {
    text.starts_with("The graphics card stopped working")
        || text.lines().next().is_some_and(|l| l.ends_with(" in thread pipelines"))
        || text.lines().any(|line| {
            line.starts_with("pipeline ")
                || frame(line).is_some_and(|place| DRIVERS.iter().any(|d| place.contains(d)))
        })
}

fn frame(line: &str) -> Option<&str> {
    let (tag, place) = line.split_once(' ')?;
    let digits = tag.strip_prefix('#').or_else(|| tag.strip_prefix('u'))?;
    (!digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())).then_some(place)
}

fn level_file() -> std::path::PathBuf {
    crate::server::data_dir().join("safe-graphics")
}

fn read_level() -> u8 {
    let text = std::fs::read_to_string(level_file()).unwrap_or_default();
    let (level, moved) = level_for(&text, crate::update::VERSION);
    if moved {
        save_level(level);
    }
    level
}

fn level_for(text: &str, version: &str) -> (u8, bool) {
    let mut words = text.split_whitespace();
    let (Some(saved), Some(level)) = (words.next(), words.next().and_then(|l| l.parse::<u8>().ok())) else {
        return (0, false);
    };
    let level = level.min(MOST);
    if saved == version { (level, false) } else { (level.saturating_sub(1), true) }
}

fn save_level(level: u8) {
    if level == 0 {
        let _ = std::fs::remove_file(level_file());
        return;
    }
    let _ = std::fs::create_dir_all(crate::server::data_dir());
    let _ = std::fs::write(level_file(), format!("{} {level}\n", crate::update::VERSION));
}

/// Whether the device has a Vulkan graphics card. Android's Vulkan library
/// is there even without a driver, so this asks it for a real card.
fn has_vulkan() -> bool {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends: wgpu::Backends::VULKAN,
        flags: wgpu::InstanceFlags::empty(),
        ..wgpu::InstanceDescriptor::new_without_display_handle()
    });
    bevy::tasks::block_on(instance.enumerate_adapters(wgpu::Backends::VULKAN))
        .iter()
        .any(|adapter| adapter.get_info().device_type != wgpu::DeviceType::Cpu)
}

/// Fits the picture budget to the graphics card's own memory, so a card
/// with 2 GB or less keeps room for everything else it draws.
pub fn fit_pictures(
    adapter: Option<bevy::prelude::Res<bevy::render::renderer::RenderAdapter>>,
    mut stream: bevy::prelude::ResMut<playlibre_engine::picture_stream::PictureStream>,
    mut done: bevy::prelude::Local<bool>,
    mut warnings: bevy::prelude::Local<u32>,
) {
    let now = bevy::winit::MEMORY_WARNINGS.load(std::sync::atomic::Ordering::Relaxed);
    if now != *warnings {
        *warnings = now;
        stream.budget = (stream.budget / 2).max(LEAST);
        playlibre_engine::MEMORY_LOW.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
    let Some(adapter) = adapter.filter(|_| !*done) else { return };
    *done = true;
    if crate::MOBILE {
        if let Some((total, _)) = crate::debugging::memory() {
            stream.budget = phone_budget(total);
        }
        return;
    }
    if adapter.get_info().device_type == wgpu::DeviceType::IntegratedGpu {
        return;
    }
    if let Some(memory) = card_memory(&adapter) {
        stream.budget = stream.budget.min(picture_budget(memory));
    }
}

fn picture_budget(memory: u64) -> u64 {
    (memory / 4).max(64 << 20)
}

const LEAST: u64 = 32 << 20;

fn phone_budget(gb: f64) -> u64 {
    match gb {
        ..3.2 => 64 << 20,
        ..5.0 => 96 << 20,
        ..7.0 => 128 << 20,
        _ => 192 << 20,
    }
}

#[cfg(not(any(target_arch = "wasm32", target_vendor = "apple")))]
#[allow(unsafe_code)]
fn card_memory(adapter: &wgpu::Adapter) -> Option<u64> {
    let hal = unsafe { adapter.as_hal::<wgpu::hal::api::Vulkan>() }?;
    let instance = hal.shared_instance().raw_instance();
    let properties = unsafe { instance.get_physical_device_memory_properties(hal.raw_physical_device()) };
    properties.memory_heaps_as_slice().iter().filter(|h| h.flags.as_raw() & 1 != 0).map(|h| h.size).max()
}

#[cfg(any(target_arch = "wasm32", target_vendor = "apple"))]
fn card_memory(_: &wgpu::Adapter) -> Option<u64> {
    None
}

/// Keeps Bevy's idea of the window's size to the size Android drew it.
/// Android can hand over the window after Bevy has sized it from the
/// settings, and without this the menus are laid out for a window of the
/// wrong size, off to one side.
#[cfg(target_os = "android")]
pub fn match_android_window(
    mut windows: bevy::prelude::Query<
        &mut bevy::window::Window,
        bevy::prelude::With<bevy::window::PrimaryWindow>,
    >,
) {
    let Some(native) = bevy::android::ANDROID_APP.get().and_then(|app| app.native_window()) else { return };
    let (width, height) = (native.width().max(0) as u32, native.height().max(0) as u32);
    let Ok(mut window) = windows.single_mut() else { return };
    if width > 0 && height > 0 && (window.physical_width() != width || window.physical_height() != height) {
        window.resolution.set_physical_resolution(width, height);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Without Vulkan, Bevy draws with OpenGL ES alone and sees no storage
    /// buffers, and nothing else about the device changes.
    #[test]
    fn pictures_get_a_quarter_of_a_small_card() {
        let gb = 1u64 << 30;
        assert_eq!(picture_budget(2 * gb), 512 << 20);
        assert_eq!(picture_budget(gb), 256 << 20);
        assert_eq!(picture_budget(0), 64 << 20);
    }

    #[test]
    fn phones_with_less_memory_keep_fewer_pictures() {
        assert_eq!(phone_budget(1.8), 64 << 20);
        assert_eq!(phone_budget(3.6), 96 << 20);
        assert_eq!(phone_budget(5.5), 128 << 20);
        assert_eq!(phone_budget(11.2), 192 << 20);
    }

    #[test]
    fn a_lost_card_restarts_once() {
        let minute = std::time::Duration::from_secs(60);
        let restarts = !crate::MOBILE;
        assert_eq!(can_restart(&ErrorType::DeviceLost, false, std::time::Duration::ZERO), restarts);
        assert_eq!(can_restart(&ErrorType::DeviceLost, true, minute), restarts);
        assert!(!can_restart(&ErrorType::DeviceLost, true, minute / 2));
        assert!(!can_restart(&ErrorType::OutOfMemory, false, minute));
    }

    #[test]
    fn a_lost_card_says_why() {
        let text = crash_text(&ErrorType::DeviceLost, " lost \n");
        assert!(text.starts_with("The graphics card stopped working (DeviceLost). lost"));
    }

    #[test]
    fn driver_crashes_are_told_apart() {
        assert!(driver_crash("PlayLibre stopped (SIGSEGV) in thread pipelines\n"));
        assert!(driver_crash("PlayLibre stopped (SIGSEGV)\n\nversion 1\n#00 libllvm-qgl.so+0x1f2c4\n"));
        assert!(driver_crash("PlayLibre stopped (SIGSEGV)\n\n#00 0x1\nu03 vulkan.adreno.so+0x88\n"));
        assert!(driver_crash("PlayLibre stopped (SIGBUS)\npipeline mesh_preprocess\n"));
        assert!(driver_crash(&crash_text(&ErrorType::DeviceLost, "lost")));
        assert!(!driver_crash("PlayLibre stopped (SIGSEGV)\n\n#00 libplaylibre.so+0x10\nu00 libc.so+0x4\n"));
        assert!(!driver_crash("index out of bounds at crates/playlibre/src/ui.rs:10"));
        assert!(!driver_crash("a pipeline of parts at u3 vulkan."));
    }

    #[test]
    fn new_versions_step_back_up() {
        assert_eq!(level_for("", "1.0"), (0, false));
        assert_eq!(level_for("1.0 2\n", "1.0"), (2, false));
        assert_eq!(level_for("0.9 2\n", "1.0"), (1, true));
        assert_eq!(level_for("1.0 9", "1.0"), (MOST, false));
        assert_eq!(level_for("1.0 x", "1.0"), (0, false));
    }

    #[test]
    fn passes_are_timed_but_not_counted() {
        for gles_only in [false, true] {
            let off = settings(gles_only).disabled_features.unwrap();
            assert!(off.contains(bevy::render::settings::WgpuFeatures::PIPELINE_STATISTICS_QUERY));
            assert!(!off.contains(bevy::render::settings::WgpuFeatures::TIMESTAMP_QUERY));
        }
    }

    #[test]
    fn only_storage_buffers_are_held_back() {
        let device = WgpuLimits::downlevel_defaults();
        assert!(device.max_storage_buffers_per_shader_stage > 0);
        let held = settings(true).constrained_limits.unwrap();
        let used = device.clone().or_worse_values_from(&held);
        assert_eq!(used.max_storage_buffers_per_shader_stage, 0);
        assert_eq!(used.max_storage_textures_per_shader_stage, 0);
        assert_eq!(
            WgpuLimits {
                max_storage_buffers_per_shader_stage: 0,
                max_storage_textures_per_shader_stage: 0,
                ..device
            },
            used
        );
        assert_eq!(settings(true).backends, Some(Backends::GL));
        assert!(settings(false).constrained_limits.is_none());
        assert_ne!(settings(false).backends, Some(Backends::GL));
    }
}
