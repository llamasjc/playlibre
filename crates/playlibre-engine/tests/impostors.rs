use std::time::Duration;

use bevy::camera::RenderTarget;
use bevy::prelude::*;
use bevy::render::render_resource::TextureFormat;
use bevy::time::TimeUpdateStrategy;
use bevy::window::ExitCondition;
use playlibre_engine::view::{CameraRig, EnginePlugin, EngineState, RenderPlugin, impostor_counts};
use playlibre_instance::{ClassKind, Color3, InstanceTree, Property, PropertyValue};

fn town() -> InstanceTree {
    let mut tree = InstanceTree::new();
    let ws = tree.workspace();
    let v = |x, y, z| PropertyValue::Vec3(playlibre_instance::Vec3::new(x, y, z));
    let floor = tree.create(ClassKind::Part, "Floor").unwrap();
    tree.set_parent(floor, Some(ws)).unwrap();
    tree.set(floor, Property::Size, v(2000.0, 1.0, 2000.0)).unwrap();
    tree.set(floor, Property::Position, v(0.0, -0.5, 0.0)).unwrap();
    tree.set(floor, Property::Anchored, PropertyValue::Bool(true)).unwrap();
    tree.set(floor, Property::Color, PropertyValue::Color3(Color3::from_rgb8(90, 140, 80))).unwrap();
    let house = tree.create(ClassKind::Model, "House").unwrap();
    tree.set_parent(house, Some(ws)).unwrap();
    for i in 0..12 {
        let part = tree.create(ClassKind::Part, "Brick").unwrap();
        tree.set_parent(part, Some(house)).unwrap();
        let (x, y) = ((i % 4) as f32 * 3.0 - 4.5, (i / 4) as f32 * 3.0 + 1.5);
        tree.set(part, Property::Size, v(3.0, 3.0, 6.0)).unwrap();
        tree.set(part, Property::Position, v(x, y, 0.0)).unwrap();
        tree.set(part, Property::Anchored, PropertyValue::Bool(true)).unwrap();
        let shade = if i % 2 == 0 { Color3::from_rgb8(200, 60, 50) } else { Color3::from_rgb8(230, 210, 90) };
        tree.set(part, Property::Color, PropertyValue::Color3(shade)).unwrap();
    }
    tree
}

#[derive(Resource)]
struct Eye(Vec3);

#[derive(Resource)]
struct Target(Handle<Image>);

fn aim(
    mut commands: Commands,
    eye: Res<Eye>,
    mut images: ResMut<Assets<Image>>,
    mut cameras: Query<(Entity, &mut Transform), With<CameraRig>>,
    mut done: Local<bool>,
) {
    for (entity, mut transform) in &mut cameras {
        *transform = Transform::from_translation(eye.0).looking_at(Vec3::new(0.0, 5.0, 0.0), Vec3::Y);
        if !*done {
            let image = images.add(Image::new_target_texture(800, 450, TextureFormat::Rgba8UnormSrgb, None));
            commands.entity(entity).insert(RenderTarget::Image(image.clone().into()));
            commands.insert_resource(Target(image));
            *done = true;
        }
    }
}

fn run(app: &mut App, frames: usize) {
    for _ in 0..frames {
        app.update();
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn shot(app: &mut App, name: &str) {
    let Some(dir) = std::env::var_os("IMPOSTOR_SHOTS") else {
        return;
    };
    let target = app.world().resource::<Target>().0.clone();
    app.world_mut()
        .spawn(bevy::render::view::screenshot::Screenshot::image(target))
        .observe(bevy::render::view::screenshot::save_to_disk(std::path::PathBuf::from(dir).join(name)));
    run(app, 10);
}

#[test]
#[ignore = "draws with the machine's graphics; run by hand"]
fn far_models_turn_into_pictures() {
    let mut app = App::new();
    app.add_plugins(
        DefaultPlugins
            .build()
            .disable::<bevy::winit::WinitPlugin>()
            .disable::<bevy::audio::AudioPlugin>()
            .set(WindowPlugin { primary_window: None, exit_condition: ExitCondition::DontExit, ..default() }),
    )
    .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f64(1.0 / 60.0)))
    .insert_resource(Eye(Vec3::new(0.0, 20.0, 400.0)))
    .insert_non_send(EngineState::new(town()))
    .add_plugins((EnginePlugin, RenderPlugin))
    .add_systems(Update, aim);
    app.finish();
    app.cleanup();

    run(&mut app, 300);
    assert_eq!(impostor_counts(), (1, 1));
    shot(&mut app, "far.png");

    app.world_mut().resource_mut::<Eye>().0 = Vec3::new(0.0, 20.0, 40.0);
    run(&mut app, 5);
    assert_eq!(impostor_counts(), (1, 0));
    shot(&mut app, "near.png");

    {
        let engine = app.world_mut().non_send_mut::<EngineState>();
        let mut tree = engine.tree.borrow_mut();
        let ws = tree.workspace();
        let house = tree.find_first_child_of_class(ws, ClassKind::Model).unwrap().unwrap();
        let brick = tree.children(house).unwrap()[0];
        tree.set(brick, Property::Color, PropertyValue::Color3(Color3::from_rgb8(20, 20, 200))).unwrap();
    }
    run(&mut app, 5);
    assert_eq!(impostor_counts().0, 0);
}
