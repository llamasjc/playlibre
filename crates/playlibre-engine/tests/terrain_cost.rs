//! What drawing a big terrain costs: rolling hills 2,048 studs across with a
//! lake, drawn off screen (a software graphics driver works) from a camera
//! looking out over them to the horizon. Prints the frame time once the view
//! has settled and how many meshes are in view.
//!
//! `cargo test --release -p playlibre-engine --test terrain_cost -- --ignored --nocapture`
//!
//! `TC_SHOT=view.png` also saves what the view drew, `TC_FRAMES=240` draws
//! fewer frames, `TC_PHONE=1` draws as a phone at level 3 does, and
//! `TC_LEVEL=8` draws at that graphics level. `TC_DIG=1` digs a hole in the
//! hills every frame (as a digging tool or a script carving terrain does)
//! and prints what those frames cost. `TC_LAKE=1` looks at a lake from close
//! by instead, `TC_LOW=1` stands in a valley, and `TC_FLAT=1` makes the ground
//! mostly flat. `TC_NO_OCCLUSION=1` also draws what is hidden. `TC_PASSES=1`
//! prints each render pass's time.

use std::time::{Duration, Instant};

use bevy::camera::RenderTarget;
use bevy::prelude::*;
use bevy::render::render_resource::TextureFormat;
use bevy::time::TimeUpdateStrategy;
use bevy::window::ExitCondition;
use playlibre_engine::view::{CameraRig, EnginePlugin, EngineState, GraphicsQuality, RenderPlugin};
use playlibre_instance::{InstanceTree, Material};

const DT: f32 = 1.0 / 60.0;

fn hills() -> InstanceTree {
    let mut tree = InstanceTree::new();
    let terrain = tree.terrain_or_make().unwrap();
    let flat = std::env::var_os("TC_FLAT").is_some();
    let mut cells = Vec::new();
    for x in -256..256 {
        for z in -256..256 {
            let (fx, fz) = (x as f32, z as f32);
            let h =
                (14.0 + 9.0 * (fx * 0.045).sin() + 7.0 * (fz * 0.06).cos() + 4.0 * ((fx + fz) * 0.11).sin())
                    as i32;
            let h = if flat { h.clamp(12, 14) } else { h };
            for y in 0..h {
                cells.push(((x, y, z), Some(if y + 2 >= h { Material::Grass } else { Material::Rock })));
            }
            for y in h..9 {
                cells.push(((x, y, z), Some(Material::Water)));
            }
        }
    }
    tree.edit_voxels(terrain, |v| v.set_cells(cells)).unwrap();
    tree
}

#[test]
#[ignore = "draws with the machine's graphics; run by hand"]
fn big_terrain_draws_cheaply() {
    let quality = if std::env::var_os("TC_PHONE").is_some() {
        GraphicsQuality::new(false, 3).phone()
    } else {
        GraphicsQuality::new(false, std::env::var("TC_LEVEL").ok().and_then(|v| v.parse().ok()).unwrap_or(6))
    };
    let mut app = App::new();
    app.add_plugins(
        DefaultPlugins
            .build()
            .disable::<bevy::winit::WinitPlugin>()
            .disable::<bevy::audio::AudioPlugin>()
            .set(WindowPlugin { primary_window: None, exit_condition: ExitCondition::DontExit, ..default() }),
    )
    .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f64(DT as f64)))
    .insert_non_send(EngineState::new(hills()))
    .insert_resource(quality)
    .add_plugins((EnginePlugin, RenderPlugin))
    .add_systems(Update, (aim_off_screen, dig));
    if std::env::var_os("TC_NO_OCCLUSION").is_some() {
        app.world_mut().resource_mut::<playlibre_engine::occlusion::Occlusion>().on = false;
    }
    if std::env::var_os("TC_PASSES").is_some() {
        app.add_plugins(bevy::render::diagnostic::RenderDiagnosticsPlugin);
    }
    app.finish();
    app.cleanup();
    let count: usize = std::env::var("TC_FRAMES").ok().and_then(|v| v.parse().ok()).unwrap_or(360);
    let mut frames = Vec::new();
    let mut busy = 0;
    for i in 0..count {
        let t = Instant::now();
        if i + 120 == count {
            busy = cpu_ns();
        }
        app.update();
        frames.push(t.elapsed());
    }
    let busy = (cpu_ns() - busy) as f64 / 120.0 / 1e6;
    let settled = &frames[frames.len() - 120..];
    let mean = settled.iter().sum::<Duration>() / settled.len() as u32;
    if std::env::var_os("TC_DIG").is_some() {
        let mut dug: Vec<Duration> = frames[DIG_FROM as usize..].to_vec();
        dug.sort();
        let dug_mean = dug.iter().sum::<Duration>() / dug.len() as u32;
        println!(
            "digging: mean frame {:.2} ms, median {:.2} ms, worst {:.2} ms over {} frames",
            dug_mean.as_secs_f64() * 1e3,
            dug[dug.len() / 2].as_secs_f64() * 1e3,
            dug[dug.len() - 1].as_secs_f64() * 1e3,
            dug.len()
        );
    }
    let world = app.world_mut();
    let mut views = world.query_filtered::<&bevy::camera::visibility::VisibleEntities, With<CameraRig>>();
    let entities: usize = views.iter(world).map(|v| v.get(std::any::TypeId::of::<Mesh3d>()).len()).sum();
    println!(
        "terrain cost: settled frame {:.2} ms ({busy:.2} ms of it on the main thread), {entities} things in view, {} hidden",
        mean.as_secs_f64() * 1e3,
        playlibre_engine::occlusion::hidden()
    );
    if std::env::var_os("TC_PASSES").is_some() {
        let store = app.world().resource::<bevy::diagnostic::DiagnosticsStore>();
        let mut passes: Vec<(String, f64)> = store
            .iter()
            .filter(|d| d.path().as_str().starts_with("render/"))
            .map(|d| {
                let late = d.history_len() / 2;
                let count = (d.history_len() - late).max(1) as f64;
                (d.path().as_str().to_owned(), d.values().skip(late).sum::<f64>() / count)
            })
            .collect();
        passes.sort_by(|a, b| b.1.total_cmp(&a.1));
        for (name, ms) in passes {
            println!("{ms:8.3} ms  {name}");
        }
    }
    if let Some(path) = std::env::var_os("TC_SHOT") {
        let target = app.world().resource::<Target>().0.clone();
        app.world_mut()
            .spawn(bevy::render::view::screenshot::Screenshot::image(target))
            .observe(bevy::render::view::screenshot::save_to_disk(std::path::PathBuf::from(path)));
        for _ in 0..10 {
            app.update();
        }
    }
}

/// Nanoseconds this thread has run for (0 where Linux doesn't say).
fn cpu_ns() -> u64 {
    std::fs::read_to_string("/proc/thread-self/schedstat")
        .ok()
        .and_then(|s| s.split_whitespace().next()?.parse().ok())
        .unwrap_or(0)
}

#[derive(Resource)]
struct Target(Handle<Image>);

/// The frame digging starts at, once the view has settled.
const DIG_FROM: u32 = 240;

/// With `TC_DIG`, a hole a frame in a line across the hills in view.
fn dig(engine: NonSend<EngineState>, mut frame: Local<u32>) {
    *frame += 1;
    if std::env::var_os("TC_DIG").is_none() || *frame < DIG_FROM {
        return;
    }
    let i = (*frame - DIG_FROM) as f32;
    let at = playlibre_instance::Vec3::new(-600.0 + i * 3.0, 60.0, -500.0 + (i * 0.1).sin() * 40.0);
    let mut tree = engine.tree.borrow_mut();
    let terrain = tree.terrain().unwrap();
    tree.edit_voxels(terrain, |v| v.fill_ball(at, 8.0, None)).unwrap();
}

fn aim_off_screen(
    mut commands: Commands,
    mut images: ResMut<Assets<Image>>,
    mut cameras: Query<(Entity, &mut Transform), With<CameraRig>>,
    mut done: Local<bool>,
) {
    for (entity, mut transform) in &mut cameras {
        *transform = if std::env::var_os("TC_LAKE").is_some() {
            Transform::from_xyz(-60.0, 90.0, 300.0).looking_at(Vec3::new(-150.0, 30.0, 200.0), Vec3::Y)
        } else if std::env::var_os("TC_LOW").is_some() {
            Transform::from_xyz(-84.0, 54.0, -312.0).looking_at(Vec3::new(300.0, 54.0, 72.0), Vec3::Y)
        } else {
            Transform::from_xyz(-900.0, 140.0, -900.0).looking_at(Vec3::new(300.0, 20.0, 300.0), Vec3::Y)
        };
        if !*done {
            let image = images.add(Image::new_target_texture(640, 360, TextureFormat::Rgba8UnormSrgb, None));
            commands.entity(entity).insert(RenderTarget::Image(image.clone().into()));
            commands.insert_resource(Target(image));
            *done = true;
        }
    }
}
