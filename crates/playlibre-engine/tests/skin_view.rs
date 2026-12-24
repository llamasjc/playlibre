use std::time::Duration;

use bevy::camera::RenderTarget;
use bevy::mesh::skinning::SkinnedMesh;
use bevy::prelude::*;
use bevy::render::render_resource::TextureFormat;
use bevy::time::TimeUpdateStrategy;
use bevy::window::ExitCondition;
use playlibre_engine::character::{Character, Look, Pose};
use playlibre_engine::view::{CameraRig, EnginePlugin, EngineState, PartLink, RenderPlugin};
use playlibre_instance::skin;
use playlibre_instance::{
    CFrame, ClassKind, Color3, InstanceId, InstanceTree, Property, PropertyValue, Rotation,
};

mod common;

use common::tail_mesh;

#[test]
fn a_mesh_file_brings_its_bones_and_weights() {
    let model = playlibre_engine::skins::parse_skinned(&tail_mesh()).unwrap();
    let names: Vec<&str> = model.bones.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(names, ["Root", "Tip"]);
    assert!((model.size.y - 4.0).abs() < 1e-4);
    assert!((model.bones[1].1.pos.y - 0.0).abs() < 1e-4, "round the middle");
    let top = model.positions.iter().position(|p| p.y > 1.9).unwrap();
    assert_eq!(model.joints[top][1], 1);
    assert!(model.weights[top][1] > 0.99);
    assert!(model.weights.iter().all(|w| (w.iter().sum::<f32>() - 1.0).abs() < 1e-3));
    assert!(model.indices.iter().all(|i| (*i as usize) < model.positions.len()));
}

fn place(tree: &mut InstanceTree, c: &Character, x: f32, swing: f32) {
    let v = |x, y, z| PropertyValue::Vec3(playlibre_instance::Vec3::new(x, y, z));
    tree.set(c.root, Property::Position, v(x, 3.0, 0.0)).unwrap();
    tree.set(c.root, Property::Anchored, PropertyValue::Bool(true)).unwrap();
    c.pose(tree, Pose { swing, ..Pose::default() });
}

struct Scene {
    tree: InstanceTree,
    brick: Character,
    tail: InstanceId,
    tip: InstanceId,
}

fn scene(dir: &std::path::Path) -> Scene {
    std::fs::write(dir.join("tail.mesh"), tail_mesh()).unwrap();
    playlibre_engine::pictures::set_folders(vec![dir.to_path_buf()]);
    let mut tree = InstanceTree::new();
    let ws = tree.workspace();
    let v = |x, y, z| PropertyValue::Vec3(playlibre_instance::Vec3::new(x, y, z));
    let floor = tree.create(ClassKind::Part, "Floor").unwrap();
    tree.set_parent(floor, Some(ws)).unwrap();
    tree.set(floor, Property::Size, v(60.0, 1.0, 60.0)).unwrap();
    tree.set(floor, Property::Position, v(0.0, -0.5, 0.0)).unwrap();
    tree.set(floor, Property::Anchored, PropertyValue::Bool(true)).unwrap();

    let brick = Character::spawn_wearing(&mut tree, "Brick", None, Look::for_player(1));
    place(&mut tree, &brick, 3.5, 0.6);

    let tail = tree.create(ClassKind::Part, "Tail").unwrap();
    tree.set_parent(tail, Some(ws)).unwrap();
    tree.set(tail, Property::Size, v(1.0, 4.0, 1.0)).unwrap();
    tree.set(tail, Property::Position, v(9.0, 2.0, 0.0)).unwrap();
    tree.set(tail, Property::Anchored, PropertyValue::Bool(true)).unwrap();
    tree.set(tail, Property::Color, PropertyValue::Color3(Color3::from_rgb8(90, 200, 90))).unwrap();
    tree.set(tail, Property::MeshId, PropertyValue::String("tail.mesh".into())).unwrap();
    let root = skin::add_bone(
        &mut tree,
        tail,
        "Root",
        CFrame::new(playlibre_instance::Vec3::new(0.0, -2.0, 0.0), Rotation::IDENTITY),
    )
    .unwrap();
    let tip = skin::add_bone(
        &mut tree,
        root,
        "Tip",
        CFrame::new(playlibre_instance::Vec3::new(0.0, 2.0, 0.0), Rotation::IDENTITY),
    )
    .unwrap();
    skin::set_bone_transform(
        &mut tree,
        tip,
        CFrame::new(playlibre_instance::Vec3::ZERO, Rotation::about_z(1.0)),
    );
    Scene { tree, brick, tail, tip }
}

#[derive(Resource)]
struct Target(Handle<Image>);

fn aim_off_screen(
    mut commands: Commands,
    mut images: ResMut<Assets<Image>>,
    mut cameras: Query<(Entity, &mut Transform), With<CameraRig>>,
    mut done: Local<bool>,
) {
    for (entity, mut transform) in &mut cameras {
        *transform = Transform::from_xyz(2.5, 4.5, -12.0).looking_at(Vec3::new(2.5, 2.3, 0.0), Vec3::Y);
        if !*done {
            let image = images.add(Image::new_target_texture(800, 450, TextureFormat::Rgba8UnormSrgb, None));
            commands.entity(entity).insert(RenderTarget::Image(image.clone().into()));
            commands.insert_resource(Target(image));
            *done = true;
        }
    }
}

fn shown(app: &mut App, id: InstanceId) -> bool {
    let world = app.world_mut();
    let mut q = world.query::<(&PartLink, &Visibility)>();
    q.iter(world).find(|(l, _)| l.0 == id).is_some_and(|(_, v)| *v != Visibility::Hidden)
}

#[test]
#[ignore = "draws with the machine's graphics; run by hand"]
fn bones_draw_skinned() {
    let dir = std::env::temp_dir().join(format!("playlibre-skin-view-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let Scene { tree, brick, tail, tip } = scene(&dir);
    let mut app = App::new();
    app.add_plugins(
        DefaultPlugins
            .build()
            .disable::<bevy::winit::WinitPlugin>()
            .disable::<bevy::audio::AudioPlugin>()
            .set(WindowPlugin { primary_window: None, exit_condition: ExitCondition::DontExit, ..default() }),
    )
    .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f64(1.0 / 60.0)))
    .insert_non_send(EngineState::new(tree))
    .add_plugins((EnginePlugin, RenderPlugin))
    .add_systems(Update, aim_off_screen);
    app.finish();
    app.cleanup();
    let settle = |app: &mut App| {
        for _ in 0..60 {
            app.update();
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    settle(&mut app);

    let skinned = {
        let world = app.world_mut();
        world.query::<&SkinnedMesh>().iter(world).count()
    };
    assert_eq!(skinned, 1);
    for limb in brick.limbs.parts().into_iter().chain([brick.head]) {
        assert!(shown(&mut app, limb), "brick bodies are as they were");
    }
    assert!(!shown(&mut app, tail));

    let bent = {
        let world = app.world_mut();
        let skins: Vec<SkinnedMesh> = world.query::<&SkinnedMesh>().iter(world).cloned().collect();
        let mut q = world.query::<&GlobalTransform>();
        skins
            .iter()
            .filter(|s| s.joints.len() == 2)
            .filter_map(|s| q.get(world, s.joints[1]).ok())
            .map(|g| g.compute_transform())
            .next()
            .unwrap()
    };
    assert!((bent.translation - Vec3::new(9.0, 2.0, 0.0)).length() < 0.01, "{:?}", bent.translation);
    assert!(bent.rotation.angle_between(Quat::IDENTITY) > 0.9);

    if let Some(path) = std::env::var_os("SK_SHOT") {
        for _ in 0..600 {
            app.update();
            std::thread::sleep(Duration::from_millis(10));
        }
        let target = app.world().resource::<Target>().0.clone();
        app.world_mut()
            .spawn(bevy::render::view::screenshot::Screenshot::image(target))
            .observe(bevy::render::view::screenshot::save_to_disk(std::path::PathBuf::from(path)));
        for _ in 0..10 {
            app.update();
        }
    }

    {
        let engine = app.world_mut().non_send_mut::<EngineState>();
        let mut tree = engine.tree.borrow_mut();
        skin::set_bone_transform(&mut tree, tip, CFrame::IDENTITY);
    }
    settle(&mut app);
    let _ = std::fs::remove_dir_all(&dir);
}
