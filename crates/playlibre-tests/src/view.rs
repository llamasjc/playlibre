//! Playing a place with the 3D view drawn off screen.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use bevy::camera::RenderTarget;
use bevy::prelude::*;
use bevy::render::camera::ExtractedCamera;
use bevy::render::render_resource::TextureFormat;
use bevy::render::view::ExtractedView;
use bevy::time::TimeUpdateStrategy;
use bevy::window::ExitCondition;
use playlibre_engine::view::{CameraRig, EnginePlugin, EngineState, GraphicsQuality, RenderPlugin};
use playlibre_instance::{ClassKind, InstanceId, InstanceTree, Property, PropertyValue};

use crate::DT;

pub static DRAWN: Mutex<Vec<(Instant, Transform)>> = Mutex::new(Vec::new());

pub fn note_drawn(views: Query<(&ExtractedView, &ExtractedCamera)>) {
    for (view, camera) in &views {
        if camera.order == 0 {
            let mut drawn = DRAWN.lock().unwrap();
            drawn.push((Instant::now(), view.world_from_view.compute_transform()));
        }
    }
}

/// About 14,000 parts: 400 machines of 30 parts in 40 colours and 6
/// materials, 3 of each turning, and 1,600 items riding belts. The
/// turning parts and the items move every frame.
pub fn factory() -> (InstanceTree, Riders) {
    let mut tree = crate::baseplate();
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
    let pieces: usize = std::env::var("VC_PIECES").ok().and_then(|v| v.parse().ok()).unwrap_or(1).max(1);
    let mut items = Vec::new();
    for i in 0..1600 {
        let (x, z) = ((i % 40) as f32 * 10.0 - 200.0, (i / 40) as f32 * 10.0 - 200.0 + 8.0);
        if pieces == 1 {
            items.push(part(&mut tree, belts, v(x, 0.5, z), v(1.0, 1.0, 1.0), None));
            continue;
        }
        for k in 0..pieces {
            let y = 0.3 + (k / 4) as f32 * 0.3;
            let dz = (k % 4) as f32 * 0.3;
            items.push(part(&mut tree, belts, v(x, y, z + dz), v(0.25, 0.25, 0.25), None));
        }
    }
    (tree, Riders { items, spinners, pieces })
}

#[derive(Resource, Default)]
pub struct Riders {
    pub items: Vec<InstanceId>,
    pub spinners: Vec<InstanceId>,
    pub pieces: usize,
}

/// Slides the belt items along, as a factory's scripts do.
fn ride(engine: NonSend<EngineState>, riders: Res<Riders>, time: Res<Time>) {
    let mut tree = engine.tree.borrow_mut();
    let t = time.elapsed_secs();
    for (k, id) in riders.items.iter().enumerate() {
        let i = k / riders.pieces.max(1);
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
pub struct Target(pub Handle<Image>);

fn aim_off_screen(
    mut commands: Commands,
    mut images: ResMut<Assets<Image>>,
    cameras: Query<Entity, With<CameraRig>>,
    size: Res<Size>,
    mut done: Local<bool>,
) {
    for entity in &cameras {
        if !*done {
            let mut image =
                Image::new_target_texture(size.0.x, size.0.y, TextureFormat::Rgba8UnormSrgb, None);
            // (So that tests can read it back.)
            image.texture_descriptor.usage |= bevy::render::render_resource::TextureUsages::COPY_SRC;
            let image = images.add(image);
            commands.entity(entity).insert(RenderTarget::Image(image.clone().into()));
            commands.insert_resource(Target(image));
            *done = true;
        }
    }
}

/// Draws `size` pictures from here on.
pub fn resize(app: &mut App, size: UVec2) {
    let world = app.world_mut();
    let image = Image::new_target_texture(size.x, size.y, TextureFormat::Rgba8UnormSrgb, None);
    let image = world.resource_mut::<Assets<Image>>().add(image);
    let mut cameras = world.query_filtered::<&mut RenderTarget, With<CameraRig>>();
    for mut target in cameras.iter_mut(world) {
        *target = RenderTarget::Image(image.clone().into());
    }
    world.insert_resource(Target(image));
}

#[derive(Resource)]
struct Size(UVec2);

/// An app playing `tree` at graphics `level`, drawing `size` pictures off
/// screen, with `riders` moved every frame.
pub fn app(tree: InstanceTree, riders: Riders, size: UVec2, level: u8) -> App {
    make(tree, riders, size, level, std::env::var_os("PP_SERIAL").is_some(), None)
}

/// The same, with what is in view looked for on other threads as in the real
/// app, and with what `add` adds before the renderer gets its own thread. None
/// on a computer without a core to spare.
pub fn app_beside(tree: InstanceTree, size: UVec2, level: u8, add: &dyn Fn(&mut App)) -> Option<App> {
    let app = make(tree, Riders::default(), size, level, false, Some(add));
    app.get_schedule(playlibre_engine::seen::Beside).is_some().then_some(app)
}

/// As [`app`], with `more` added before it starts.
pub fn app_with(tree: InstanceTree, riders: Riders, size: UVec2, level: u8, more: impl Fn(&mut App)) -> App {
    make(tree, riders, size, level, std::env::var_os("PP_SERIAL").is_some(), Some(&more))
}

/// The same, but a frame is drawn when its update returns.
pub fn app_in_order(tree: InstanceTree, riders: Riders, size: UVec2, level: u8) -> App {
    make(tree, riders, size, level, true, None)
}

fn make(
    tree: InstanceTree,
    riders: Riders,
    size: UVec2,
    level: u8,
    in_order: bool,
    beside: Option<&dyn Fn(&mut App)>,
) -> App {
    let mut engine = EngineState::new(InstanceTree::new());
    *engine.tree.borrow_mut() = tree;
    let mut session =
        playlibre_engine::PlaySession::start(engine.tree.clone(), true).expect("the game starts");
    session.load_characters_now();
    engine.session = Some(session);

    let mut plugins = DefaultPlugins.build();
    if in_order {
        // Draw on the main thread, so a frame's time includes its drawing.
        plugins = plugins.disable::<bevy::render::pipelined_rendering::PipelinedRenderingPlugin>();
    }
    let mut app = App::new();
    if beside.is_some() {
        playlibre_engine::seen::add_beside(&mut app);
    }
    app.add_plugins(
        plugins
            .disable::<bevy::winit::WinitPlugin>()
            .disable::<bevy::audio::AudioPlugin>()
            .disable::<bevy::log::LogPlugin>()
            .set(WindowPlugin { primary_window: None, exit_condition: ExitCondition::DontExit, ..default() }),
    )
    .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f64(DT as f64)))
    .insert_non_send(engine)
    .insert_resource(if std::env::var_os("PP_PHONE").is_some() {
        GraphicsQuality::new(false, level).phone()
    } else {
        GraphicsQuality::new(false, level)
    })
    .insert_resource(riders)
    .insert_resource(Size(size))
    .add_plugins((EnginePlugin, RenderPlugin))
    .add_systems(Update, ride.before(playlibre_engine::view::EngineSet::Sync))
    .add_systems(Update, aim_off_screen);
    if std::env::var_os("VC_PASSES").is_some() {
        app.add_plugins(bevy::render::diagnostic::RenderDiagnosticsPlugin);
    }
    if let Some(add) = beside {
        add(&mut app);
    }
    app.finish();
    app.cleanup();
    app
}

/// An app playing `tree` and keeping its parts' entities, drawing nothing.
pub fn headless(tree: InstanceTree) -> App {
    let mut engine = EngineState::new(InstanceTree::new());
    *engine.tree.borrow_mut() = tree;
    let mut session =
        playlibre_engine::PlaySession::start(engine.tree.clone(), true).expect("the game starts");
    session.load_characters_now();
    engine.session = Some(session);
    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f64(DT as f64)))
        .insert_non_send(engine)
        .add_plugins(EnginePlugin);
    app.finish();
    app.cleanup();
    app
}
