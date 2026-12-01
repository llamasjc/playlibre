//! Frame time of a big place being played with the 3D view drawn off screen.
//!
//! `cargo test --release -p playlibre-tests --test view_cost -- --ignored --nocapture`
//!
//! `VC_PLACE=<folder or place file>` plays that place instead of the built-in
//! factory, `VC_FRAMES`, `VC_LEVEL` and `VC_SIZE=1920x1080` set how many frames, the
//! graphics level and the picture size, `VC_SHOT=view.png` saves the last frame.
//! `VC_WALL=-30` stands a big wall across the view at that Z (most of the
//! factory behind it), to see what hidden things cost.

use std::time::{Duration, Instant};

use bevy::camera::RenderTarget;
use bevy::camera::visibility::ViewVisibility;
use bevy::mesh::Mesh3d;
use bevy::pbr::MeshMaterial3d;
use bevy::prelude::*;
use bevy::render::render_resource::TextureFormat;
use bevy::time::TimeUpdateStrategy;
use bevy::window::ExitCondition;
use playlibre_engine::view::{CameraRig, EnginePlugin, EngineState, GraphicsQuality, RenderPlugin, StepTime};
use playlibre_instance::{ClassKind, InstanceId, InstanceTree, Property, PropertyValue};

const DT: f32 = 1.0 / 60.0;

fn env<T: std::str::FromStr>(name: &str, default: T) -> T {
    std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(default)
}

/// About 14,000 parts: 400 machines of 30 parts in 40 colours and 6
/// materials, 3 of each turning, and 1,600 items riding belts. The
/// turning parts and the items move every frame.
fn factory() -> (InstanceTree, Riders) {
    let mut tree = playlibre_tests::baseplate();
    let ws = tree.workspace();
    let v = |x, y, z| PropertyValue::Vec3(playlibre_instance::Vec3::new(x, y, z));
    let materials = [
        playlibre_instance::Material::Plastic,
        playlibre_instance::Material::Metal,
        playlibre_instance::Material::Wood,
        playlibre_instance::Material::SmoothPlastic,
        playlibre_instance::Material::DiamondPlate,
        playlibre_instance::Material::Concrete,
    ];
    let mut n = 0usize;
    let mut spinners = Vec::new();
    let mut part = |tree: &mut InstanceTree,
                    parent,
                    pos,
                    size,
                    shape: Option<playlibre_instance::PartShape>| {
        let id = tree.create(ClassKind::Part, "Part").unwrap();
        tree.set(id, Property::Position, pos).unwrap();
        tree.set(id, Property::Size, size).unwrap();
        tree.set(id, Property::Anchored, PropertyValue::Bool(true)).unwrap();
        let c = (n * 7 % 40) as f32 / 40.0;
        tree.set(
            id,
            Property::Color,
            PropertyValue::Color3(playlibre_instance::Color3::new(c, 0.6, 1.0 - c)),
        )
        .unwrap();
        tree.set(
            id,
            Property::Material,
            PropertyValue::Enum(playlibre_instance::EnumValue::Material(materials[n % materials.len()])),
        )
        .unwrap();
        if let Some(shape) = shape {
            tree.set(id, Property::Shape, PropertyValue::Enum(playlibre_instance::EnumValue::Shape(shape)))
                .unwrap();
        }
        tree.set_parent(id, Some(parent)).unwrap();
        n += 1;
        id
    };
    for m in 0..400 {
        let model = tree.create(ClassKind::Model, format!("Machine{m}")).unwrap();
        tree.set_parent(model, Some(ws)).unwrap();
        let (x, z) = ((m % 20) as f32 * 20.0 - 200.0, (m / 20) as f32 * 20.0 - 200.0);
        for p in 0..30 {
            let shape = match p % 5 {
                3 => Some(playlibre_instance::PartShape::Cylinder),
                4 => Some(playlibre_instance::PartShape::Ball),
                _ => None,
            };
            let (px, py, pz) = ((p % 3) as f32 * 2.0, 1.0 + (p / 9) as f32 * 2.0, ((p / 3) % 3) as f32 * 2.0);
            let id = part(&mut tree, model, v(x + px, py, z + pz), v(1.8, 1.8, 1.8), shape);
            if p >= 27 {
                spinners.push(id);
            }
        }
    }
    let belts = tree.create(ClassKind::Folder, "Items").unwrap();
    tree.set_parent(belts, Some(ws)).unwrap();
    let items = (0..1600)
        .map(|i| {
            let (x, z) = ((i % 40) as f32 * 10.0 - 200.0, (i / 40) as f32 * 10.0 - 200.0 + 8.0);
            part(&mut tree, belts, v(x, 0.5, z), v(1.0, 1.0, 1.0), None)
        })
        .collect();
    (tree, Riders { items, spinners })
}

#[derive(Resource, Default)]
struct Riders {
    items: Vec<InstanceId>,
    spinners: Vec<InstanceId>,
}

/// Slides the belt items along, as a factory's scripts do.
fn ride(engine: NonSend<EngineState>, riders: Res<Riders>, time: Res<Time>) {
    let mut tree = engine.tree.borrow_mut();
    let t = time.elapsed_secs();
    for (i, id) in riders.items.iter().enumerate() {
        let Some(mut p) = tree.get_vec3(*id, Property::Position) else { continue };
        p.x = (i % 40) as f32 * 10.0 - 200.0 + ((t * 4.0 + i as f32) % 10.0);
        let _ = tree.set(*id, Property::Position, PropertyValue::Vec3(p));
    }
    for id in &riders.spinners {
        let o = playlibre_instance::Vec3::new(0.0, (t * 90.0) % 360.0, 0.0);
        let _ = tree.set(*id, Property::Orientation, PropertyValue::Vec3(o));
    }
}

#[derive(Resource)]
struct Target(Handle<Image>);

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

#[derive(Resource)]
struct Size(UVec2);

#[test]
#[ignore = "draws with the machine's graphics; run by hand"]
fn a_big_place_plays_smoothly() {
    let (tree, riders) = match std::env::var_os("VC_PLACE") {
        Some(path) => {
            let path = std::path::PathBuf::from(path);
            let tree = if path.is_dir() {
                playlibre_tests::load_folder(&path).unwrap()
            } else {
                playlibre_rbx::open(&path).unwrap().0
            };
            (tree, Riders::default())
        }
        None => factory(),
    };
    let mut tree = tree;
    if std::env::var_os("VC_WALL").is_some() {
        let ws = tree.workspace();
        let wall = tree.create(ClassKind::Part, "Wall").unwrap();
        tree.set(wall, Property::Size, PropertyValue::Vec3(playlibre_instance::Vec3::new(600.0, 80.0, 2.0)))
            .unwrap();
        tree.set(
            wall,
            Property::Position,
            PropertyValue::Vec3(playlibre_instance::Vec3::new(
                0.0,
                40.0,
                std::env::var("VC_WALL").unwrap().parse().unwrap(),
            )),
        )
        .unwrap();
        tree.set(wall, Property::Anchored, PropertyValue::Bool(true)).unwrap();
        tree.set_parent(wall, Some(ws)).unwrap();
    }
    let size = std::env::var("VC_SIZE")
        .ok()
        .and_then(|s| s.split_once('x').and_then(|(w, h)| Some(UVec2::new(w.parse().ok()?, h.parse().ok()?))))
        .unwrap_or(UVec2::new(960, 540));
    let mut engine = EngineState::new(InstanceTree::new());
    *engine.tree.borrow_mut() = tree;
    let mut session =
        playlibre_engine::PlaySession::start(engine.tree.clone(), true).expect("the game starts");
    session.load_characters_now();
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
    .insert_resource(GraphicsQuality::new(false, env("VC_LEVEL", 6)))
    .insert_resource(riders)
    .insert_resource(Size(size))
    .add_plugins((EnginePlugin, RenderPlugin))
    .add_systems(Update, ride.before(playlibre_engine::view::EngineSet::Sync))
    .add_systems(Update, aim_off_screen);
    app.finish();
    app.cleanup();

    let count: usize = env("VC_FRAMES", 600);
    let settle = count / 3;
    let (mut frames, mut steps) = (Vec::new(), Vec::new());
    playlibre_engine::view::take_sync_seconds();
    let mut sync = 0.0;
    for i in 0..count {
        let t = Instant::now();
        app.update();
        frames.push(t.elapsed());
        steps.push(app.world().resource::<StepTime>().0);
        let engine = app.world_mut().non_send_mut::<EngineState>().into_inner();
        if let Some(session) = engine.session.as_mut() {
            let log = session.take_log();
            engine.log.extend(log);
        }
        if std::env::var_os("VC_LOG").is_some() && i % 300 == 299 {
            let recent = &frames[i - 299..];
            let (parts, merged, clusters) = playlibre_engine::view::cluster_counts();
            eprintln!(
                "frame {}: {:.1} ms, {parts} parts, {merged} merged, {clusters} clusters",
                i + 1,
                recent.iter().sum::<Duration>().as_secs_f64() * 1e3 / 300.0
            );
        }
        if i == count - settle - 1 {
            playlibre_engine::view::take_sync_seconds();
        }
        if i == count - 1 {
            sync = playlibre_engine::view::take_sync_seconds();
        }
    }
    for line in &app.world().non_send::<EngineState>().log {
        if line.level == playlibre_engine::LogLevel::Error || std::env::var_os("VC_LOG").is_some() {
            eprintln!("{}", line.text);
        }
    }
    let settled = &frames[count - settle..];
    let mean = settled.iter().sum::<Duration>().as_secs_f64() * 1e3 / settle as f64;
    let step = steps[count - settle..].iter().map(|s| f64::from(*s)).sum::<f64>() * 1e3 / settle as f64;
    let mut sorted = settled.to_vec();
    sorted.sort();

    let world = app.world_mut();
    let mut drawn = Vec::new();
    let mut query = world.query::<(&ViewVisibility, &Mesh3d, &MeshMaterial3d<StandardMaterial>)>();
    for (seen, mesh, material) in query.iter(world) {
        if seen.get() {
            drawn.push((mesh.0.id(), material.0.id()));
        }
    }
    let batches = drawn.iter().copied().collect::<std::collections::HashSet<_>>().len();
    let materials = drawn.iter().map(|d| d.1).collect::<std::collections::HashSet<_>>().len();
    let (parts, merged, clusters) = playlibre_engine::view::cluster_counts();
    println!(
        "view cost: {:.2} ms a frame (95th {:.2}), game step {step:.2}, view sync {:.2}, the rest {:.2}; \
         {} drawn, {batches} mesh and material pairs, {materials} materials; \
         {parts} parts, {merged} merged into {clusters} clusters",
        mean,
        sorted[sorted.len() * 95 / 100].as_secs_f64() * 1e3,
        sync * 1e3 / settle as f64,
        mean - step - sync * 1e3 / settle as f64,
        drawn.len(),
    );
    if let Some(path) = std::env::var_os("VC_SHOT") {
        let target = app.world().resource::<Target>().0.clone();
        app.world_mut()
            .spawn(bevy::render::view::screenshot::Screenshot::image(target))
            .observe(bevy::render::view::screenshot::save_to_disk(std::path::PathBuf::from(path)));
        for _ in 0..10 {
            app.update();
        }
    }
}
