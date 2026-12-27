use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use bevy::prelude::*;
use bevy::render::render_resource::{CachedPipelineState, PipelineCache};
use bevy::render::renderer::{RenderAdapterInfo, RenderDevice};
use bevy::render::{Render, RenderApp, RenderSystems};

const SYNC_FRAMES: u32 = 5;
const SAVE_AFTER: Duration = Duration::from_secs(3);

pub struct ShaderCachePlugin;

impl Plugin for ShaderCachePlugin {
    fn build(&self, _: &mut App) {}

    fn finish(&self, app: &mut App) {
        let Some(render) = app.get_sub_app_mut(RenderApp) else { return };
        render.add_systems(Render, follow_look.in_set(RenderSystems::Prepare));
        if crate::smoke::seconds().is_some() {
            return;
        }
        let world = render.world_mut();
        let Some(device) = world.get_resource::<RenderDevice>().cloned() else { return };
        if !device.features().contains(wgpu::Features::PIPELINE_CACHE) {
            return;
        }
        let Some(key) =
            world.get_resource::<RenderAdapterInfo>().and_then(|info| wgpu::util::pipeline_cache_key(info))
        else {
            return;
        };
        let file = crate::server::data_dir().join("shaders").join(key);
        let cache = open(&device, std::fs::read(&file).ok().as_deref());
        world.resource_mut::<PipelineCache>().set_wgpu_cache(Some(cache.clone()));
        world.insert_resource(DiskCache { cache, file, built: 0, since: None });
        render.add_systems(Render, save.in_set(RenderSystems::Cleanup));
    }
}

#[allow(unsafe_code)]
fn open(device: &RenderDevice, data: Option<&[u8]>) -> wgpu::PipelineCache {
    unsafe {
        device.wgpu_device().create_pipeline_cache(&wgpu::PipelineCacheDescriptor {
            label: Some("shaders"),
            data,
            fallback: true,
        })
    }
}

#[derive(Resource)]
struct DiskCache {
    cache: wgpu::PipelineCache,
    file: PathBuf,
    built: usize,
    since: Option<Instant>,
}

fn follow_look(
    mut pipelines: ResMut<PipelineCache>,
    adapter: Option<Res<RenderAdapterInfo>>,
    mut seen: Local<u32>,
    mut sync: Local<u32>,
) {
    let changes = playlibre_engine::view::LOOK_CHANGES.load(Ordering::Relaxed);
    if changes != *seen {
        *seen = changes;
        *sync = SYNC_FRAMES;
    }
    let one_thread = adapter.is_some_and(|info| info.backend == wgpu::Backend::Gl || info.vendor == 0x5143);
    pipelines.bypass_change_detection().set_synchronous(one_thread || *sync > 0);
    *sync = sync.saturating_sub(1);
}

fn save(pipelines: Res<PipelineCache>, mut disk: ResMut<DiskCache>) {
    let built = pipelines.pipelines().filter(|p| matches!(p.state, CachedPipelineState::Ok(_))).count();
    if built != disk.built {
        disk.built = built;
        disk.since = Some(Instant::now());
        return;
    }
    if disk.since.is_none_or(|at| at.elapsed() < SAVE_AFTER) {
        return;
    }
    disk.since = None;
    // The driver packs up every shader it has for this, which can take longer
    // than a frame.
    let (cache, file) = (disk.cache.clone(), disk.file.clone());
    let pack = move || {
        if let Some(data) = cache.get_data() {
            write(&file, &data);
        }
    };
    if cfg!(target_os = "android") {
        pack();
    } else {
        let _ = std::thread::Builder::new().name("shader cache".into()).spawn(pack);
    }
}

fn write(file: &Path, data: &[u8]) {
    let (Some(dir), part) = (file.parent(), file.with_extension("part")) else { return };
    if std::fs::create_dir_all(dir).is_ok() && std::fs::write(&part, data).is_ok() {
        let _ = std::fs::rename(&part, file);
    }
}
