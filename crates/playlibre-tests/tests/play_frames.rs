//! Plays a place with the 3D view drawn off screen, walking the character
//! around, and prints a line for each second of play.
//!
//! `PF_PLACE=<place file> cargo test --release -p playlibre-tests --test play_frames -- --ignored --nocapture`
//!
//! `PF_SECONDS`, `PF_LEVEL`, `PF_SIZE=480x270`, `PF_SPEED` (studs a second),
//! `PF_SHOTS=<folder>` saves blinking frames, `PF_NO_OCCLUSION=1` draws without occlusion culling,
//! `PF_NO_SHADOWS=1`, `PF_NO_MSAA=1` and `PF_NO_BLOOM=1` turn those off.

use std::time::{Duration, Instant};

use bevy::camera::RenderTarget;
use bevy::camera::visibility::ViewVisibility;
use bevy::mesh::Mesh3d;
use bevy::prelude::*;
use bevy::render::render_resource::TextureFormat;
use bevy::render::view::screenshot::{Screenshot, ScreenshotCaptured};
use bevy::time::TimeUpdateStrategy;
use bevy::window::ExitCondition;
use playlibre_engine::view::{CameraRig, EnginePlugin, EngineState, GraphicsQuality, RenderPlugin, StepTime};
use playlibre_instance::{InstanceTree, Property, PropertyValue};

const DT: f32 = 1.0 / 60.0;

fn env<T: std::str::FromStr>(name: &str, default: T) -> T {
    std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(default)
}

#[derive(Resource)]
struct Size(UVec2);

#[derive(Resource)]
struct Target(Handle<Image>);

#[derive(Resource, Default)]
struct Shots {
    pictures: std::collections::BTreeMap<u32, Image>,
}

#[derive(Resource, Default)]
struct Frame(u32);

fn aim_off_screen(
    mut commands: Commands,
    mut images: ResMut<Assets<Image>>,
    cameras: Query<Entity, With<CameraRig>>,
    size: Res<Size>,
    mut done: Local<bool>,
) {
    for entity in &cameras {
        if !*done {
            let image = images.add(Image::new_target_texture(
                size.0.x,
                size.0.y,
                TextureFormat::Rgba8UnormSrgb,
                None,
            ));
            commands.entity(entity).insert(RenderTarget::Image(image.clone().into()));
            commands.insert_resource(Target(image));
            *done = true;
        }
    }
}

/// The share of the picture in its most common colour.
fn flat_share(image: &Image) -> f32 {
    let Some(data) = image.data.as_ref() else { return 0.0 };
    let mut counts = std::collections::HashMap::<[u8; 3], u32>::new();
    let mut n = 0u32;
    for px in data.as_chunks::<4>().0.iter().step_by(7) {
        *counts.entry([px[0] / 8, px[1] / 8, px[2] / 8]).or_default() += 1;
        n += 1;
    }
    counts.values().copied().max().unwrap_or(0) as f32 / n.max(1) as f32
}

/// The share of pixels that change in `b` and are back in `c` as they were in `a`.
fn blink_share(a: &Image, b: &Image, c: &Image) -> f32 {
    let (Some(a), Some(b), Some(c)) = (a.data.as_ref(), b.data.as_ref(), c.data.as_ref()) else { return 0.0 };
    let diff = |x: &[u8], y: &[u8]| (0..3).map(|i| x[i].abs_diff(y[i]) as u32).sum::<u32>();
    let mut n = 0u32;
    let mut blinked = 0u32;
    for ((pa, pb), pc) in a.as_chunks::<4>().0.iter().zip(b.as_chunks::<4>().0).zip(c.as_chunks::<4>().0) {
        n += 1;
        if diff(pa, pb) > 90 && diff(pa, pc) < 15 {
            blinked += 1;
        }
    }
    blinked as f32 / n.max(1) as f32
}

fn shoot(mut commands: Commands, target: Option<Res<Target>>, frame: Res<Frame>) {
    let Some(target) = target else { return };
    if frame.0 < 120 {
        return;
    }
    let at = frame.0;
    commands.spawn(Screenshot::image(target.0.clone())).observe(
        move |shot: On<ScreenshotCaptured>, mut shots: ResMut<Shots>| {
            shots.pictures.insert(at, shot.image.clone());
        },
    );
}

fn save(image: &Image, name: String) {
    if let Some(dir) = std::env::var_os("PF_SHOTS")
        && let Ok(picture) = image.clone().try_into_dynamic()
    {
        let _ = picture.to_rgb8().save(std::path::Path::new(&dir).join(name));
    }
}

/// Blank and blinking frames among the pictures taken so far.
fn look_over(shots: &mut Shots, saved: &mut u32) -> (usize, usize) {
    let (mut blank, mut blinks) = (0, 0);
    while shots.pictures.len() >= 3 {
        let keys: Vec<u32> = shots.pictures.keys().take(3).copied().collect();
        let [a, b, c] = [keys[0], keys[1], keys[2]].map(|k| &shots.pictures[&k]);
        if flat_share(b) > 0.9 {
            blank += 1;
        }
        if keys[2] == keys[0] + 2 && blink_share(a, b, c) > 0.02 {
            blinks += 1;
            if *saved < 30 {
                *saved += 1;
                for (k, image) in keys.iter().zip([a, b, c]) {
                    save(image, format!("blink-{}-{k}.png", keys[1]));
                }
            }
        }
        if keys[1].is_multiple_of(600) {
            save(b, format!("frame-{}.png", keys[1]));
        }
        shots.pictures.remove(&keys[0]);
    }
    (blank, blinks)
}

fn no_occlusion(
    mut commands: Commands,
    cameras: Query<Entity, (With<CameraRig>, With<bevy::render::occlusion_culling::OcclusionCulling>)>,
) {
    if std::env::var_os("PF_NO_OCCLUSION").is_some() {
        for entity in &cameras {
            commands.entity(entity).remove::<(
                bevy::core_pipeline::prepass::DepthPrepass,
                bevy::render::occlusion_culling::OcclusionCulling,
            )>();
        }
    }
}

fn knobs(
    mut commands: Commands,
    mut lights: Query<&mut DirectionalLight>,
    mut cameras: Query<(Entity, &mut Msaa), With<CameraRig>>,
) {
    if std::env::var_os("PF_NO_SHADOWS").is_some() {
        for mut l in &mut lights {
            l.shadow_maps_enabled = false;
        }
    }
    for (e, mut m) in &mut cameras {
        if std::env::var_os("PF_NO_MSAA").is_some() {
            *m = Msaa::Off;
        }
        if std::env::var_os("PF_NO_BLOOM").is_some() {
            commands.entity(e).remove::<bevy::post_process::bloom::Bloom>();
        }
    }
}

fn quality_attr(tree: &InstanceTree, player: Option<playlibre_instance::InstanceId>) -> String {
    let Some(player) = player else { return "-".into() };
    match tree.get_attribute(player, "QualityLevel") {
        Ok(Some(PropertyValue::String(s))) => s,
        _ => "-".into(),
    }
}

#[test]
#[ignore = "draws with the machine's graphics; run by hand"]
fn playing_a_place_stays_smooth() {
    let path = std::env::var_os("PF_PLACE").expect("PF_PLACE names a place file");
    let tree = playlibre_rbx::open(std::path::Path::new(&path)).unwrap().0;
    let size = std::env::var("PF_SIZE")
        .ok()
        .and_then(|s| s.split_once('x').and_then(|(w, h)| Some(UVec2::new(w.parse().ok()?, h.parse().ok()?))))
        .unwrap_or(UVec2::new(480, 270));
    let seconds: u32 = env("PF_SECONDS", 120);
    let speed: f32 = env("PF_SPEED", 16.0);

    let mut engine = EngineState::new(InstanceTree::new());
    *engine.tree.borrow_mut() = tree;
    let session = playlibre_engine::PlaySession::start(engine.tree.clone(), true).expect("the game starts");
    engine.session = Some(session);

    let mut app = App::new();
    app.add_plugins(
        DefaultPlugins
            .build()
            .disable::<bevy::winit::WinitPlugin>()
            .disable::<bevy::audio::AudioPlugin>()
            .set(WindowPlugin { primary_window: None, exit_condition: ExitCondition::DontExit, ..default() }),
    )
    .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f64(DT as f64)))
    .insert_non_send(engine)
    .insert_resource(GraphicsQuality::new(false, env("PF_LEVEL", 10)))
    .insert_resource(Size(size))
    .init_resource::<Shots>()
    .init_resource::<Frame>()
    .add_plugins((EnginePlugin, RenderPlugin))
    .add_systems(Update, (aim_off_screen, shoot))
    .add_systems(PostUpdate, (no_occlusion, knobs));
    app.finish();
    app.cleanup();

    let mut start: Option<Vec3> = None;
    let mut walked = 0.0f32;
    let mut slow_seconds = 0;
    let mut first_ms = None;
    let mut last_ms = 0.0;
    let mut saved = 0;
    let mut all_blinks = 0;
    let (mut sum_ms, mut n_ms) = (0.0, 0.0);
    for second in 0..seconds {
        let (mut wall, mut worst, mut step) = (Duration::ZERO, Duration::ZERO, 0.0f64);
        playlibre_engine::view::take_sync_seconds();
        for _ in 0..60 {
            app.world_mut().resource_mut::<Frame>().0 += 1;
            {
                let engine = app.world_mut().non_send_mut::<EngineState>().into_inner();
                if let Some(session) = engine.session.as_mut() {
                    let log = session.take_log();
                    engine.log.extend(log);
                    if second >= 5
                        && (second / 5).is_multiple_of(2)
                        && let Some(c) = session.character()
                    {
                        let mut tree = engine.tree.borrow_mut();
                        if let Some(p) = tree.get_vec3(c.root, Property::Position) {
                            let at = *start.get_or_insert(Vec3::new(p.x, p.y, p.z));
                            walked += speed * DT;
                            let r = 120.0;
                            let a = walked / r;
                            let to = at + Vec3::new(a.cos() * r - r, 0.0, a.sin() * r);
                            let _ = tree.set(
                                c.root,
                                Property::Position,
                                PropertyValue::Vec3(playlibre_instance::Vec3::new(to.x, p.y, to.z)),
                            );
                        }
                    }
                }
            }
            let t = Instant::now();
            app.update();
            let took = t.elapsed();
            wall += took;
            worst = worst.max(took);
            step += f64::from(app.world().resource::<StepTime>().0);
        }
        let sync = playlibre_engine::view::take_sync_seconds();
        let world = app.world_mut();
        let entities = world.entities().len();
        let drawn = world.query::<(&ViewVisibility, &Mesh3d)>().iter(world).filter(|(v, _)| v.get()).count();
        let meshes = world.resource::<Assets<Mesh>>().len();
        let materials = world.resource::<Assets<StandardMaterial>>().len();
        let images = world.resource::<Assets<Image>>().len();
        let (parts, merged, clusters) = playlibre_engine::view::cluster_counts();
        let (formed, broken) = playlibre_engine::view::cluster_churn();
        let (blank, blinks) = look_over(&mut world.resource_mut::<Shots>(), &mut saved);
        let engine = world.non_send::<EngineState>();
        let tree = engine.tree.borrow();
        let player = engine.session.as_ref().and_then(|s| s.local_player());
        let ms = wall.as_secs_f64() * 1e3 / 60.0;
        if second >= 10 {
            first_ms.get_or_insert(ms);
            last_ms = ms;
        }
        if second >= 12 {
            sum_ms += ms;
            n_ms += 1.0;
        }
        if ms > 50.0 {
            slow_seconds += 1;
        }
        println!(
            "{second:>4}s {ms:>6.1} ms (worst {:>6.1}) step {:>5.1} sync {:>5.1} | {entities} entities, {drawn} drawn, \
             {meshes} meshes, {materials} materials, {images} images | {parts} parts, {merged} merged, \
             {clusters} clusters, +{formed} -{broken} | quality {} | blank {blank} blinks {blinks}",
            worst.as_secs_f64() * 1e3,
            step * 1e3 / 60.0,
            sync * 1e3 / 60.0,
            quality_attr(&tree, player),
        );
        if second >= 15 {
            all_blinks += blinks;
        }
    }
    for line in &app.world().non_send::<EngineState>().log {
        if line.level == playlibre_engine::LogLevel::Error {
            eprintln!("{}", line.text);
        }
    }
    println!(
        "first {:.1} ms, last {last_ms:.1} ms, mean {:.1} ms, {slow_seconds} slow seconds, {all_blinks} blinks",
        first_ms.unwrap_or_default(),
        sum_ms / f64::max(n_ms, 1.0)
    );
}
