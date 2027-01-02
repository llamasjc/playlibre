//! `FAR_SHOT=/tmp/far cargo test --release -p playlibre-engine --test far_hats -- --ignored --nocapture`

use std::time::Duration;

use bevy::camera::RenderTarget;
use bevy::camera::visibility::VisibilityRange;
use bevy::prelude::*;
use bevy::render::render_resource::TextureFormat;
use bevy::time::TimeUpdateStrategy;
use bevy::window::ExitCondition;
use playlibre_engine::PlaySession;
use playlibre_engine::character::{Character, Hat, Look, Pose};
use playlibre_engine::view::{CameraRig, EnginePlugin, EngineState, GraphicsQuality, RenderPlugin};
use playlibre_instance::{ClassKind, InstanceTree, Property, PropertyValue};

const DISTANCES: [f32; 6] = [30.0, 50.0, 70.0, 90.0, 110.0, 130.0];

#[derive(Resource)]
struct Target(Handle<Image>);

fn aim(
    mut commands: Commands,
    mut images: ResMut<Assets<Image>>,
    mut cameras: Query<(Entity, &mut Transform), With<CameraRig>>,
    mut done: Local<bool>,
) {
    for (entity, mut transform) in &mut cameras {
        *transform = Transform::from_xyz(0.0, 14.0, 0.0).looking_at(Vec3::new(0.0, 2.0, 80.0), Vec3::Y);
        if !*done {
            let image = images.add(Image::new_target_texture(1280, 720, TextureFormat::Rgba8UnormSrgb, None));
            commands.entity(entity).insert(RenderTarget::Image(image.clone().into()));
            commands.insert_resource(Target(image));
            *done = true;
        }
    }
}

fn world() -> InstanceTree {
    let mut tree = InstanceTree::new();
    let ws = tree.workspace();
    let v = |x, y, z| PropertyValue::Vec3(playlibre_instance::Vec3::new(x, y, z));
    let floor = tree.create(ClassKind::Part, "Floor").unwrap();
    tree.set_parent(floor, Some(ws)).unwrap();
    tree.set(floor, Property::Size, v(400.0, 1.0, 400.0)).unwrap();
    tree.set(floor, Property::Position, v(0.0, -0.5, 0.0)).unwrap();
    tree.set(floor, Property::Anchored, PropertyValue::Bool(true)).unwrap();
    let hats = [Hat::TallHat, Hat::Crown, Hat::Cap, Hat::Antenna];
    for (i, d) in DISTANCES.iter().enumerate() {
        for side in [-1.0f32, 1.0] {
            let look = Look { hat: hats[i % hats.len()], ..Look::for_player(i) };
            let c = Character::spawn_wearing(&mut tree, &format!("Far{i}{side}"), None, look);
            tree.set(c.root, Property::Position, v(side * (4.0 + i as f32 * 4.0), 3.0, *d)).unwrap();
            c.pose(&mut tree, Pose::default());
        }
    }
    let starter = tree.starter_scripts(ClassKind::StarterPlayerScripts).unwrap();
    let id = tree.create(ClassKind::LocalScript, "Turn").unwrap();
    tree.set_parent(id, Some(starter)).unwrap();
    tree.set(id, Property::Source, PropertyValue::String(TURN.into())).unwrap();
    tree
}

const TURN: &str = r#"
    game:GetService("RunService").Heartbeat:Connect(function(dt)
        for _, m in workspace:GetChildren() do
            if m:IsA("Model") and m.Name:sub(1, 3) == "Far" then
                m:PivotTo(m:GetPivot() * CFrame.Angles(0, dt, 0))
            end
        end
    end)
"#;

fn run(quality: GraphicsQuality, shot: Option<String>) -> usize {
    let state = EngineState::new(world());
    let session = PlaySession::start(state.tree.clone(), true).unwrap();
    let mut app = App::new();
    app.add_plugins(
        DefaultPlugins
            .build()
            .disable::<bevy::winit::WinitPlugin>()
            .disable::<bevy::audio::AudioPlugin>()
            .set(WindowPlugin { primary_window: None, exit_condition: ExitCondition::DontExit, ..default() }),
    )
    .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f64(1.0 / 60.0)))
    .insert_non_send(EngineState { session: Some(session), ..state })
    .insert_resource(quality)
    .add_plugins((EnginePlugin, RenderPlugin))
    .add_systems(PostUpdate, aim.before(bevy::transform::TransformSystems::Propagate));
    app.finish();
    app.cleanup();
    for _ in 0..240 {
        app.update();
        std::thread::sleep(Duration::from_millis(5));
    }
    if let Some(path) = shot {
        let target = app.world().resource::<Target>().0.clone();
        app.world_mut()
            .spawn(bevy::render::view::screenshot::Screenshot::image(target))
            .observe(bevy::render::view::screenshot::save_to_disk(path));
        for _ in 0..10 {
            app.update();
        }
    }
    let world = app.world_mut();
    world.query::<&VisibilityRange>().iter(world).count()
}

#[test]
#[ignore = "draws with the machine's graphics; run by hand"]
fn far_hats_fade_in_the_browser() {
    let shot = |name: &str| std::env::var("FAR_SHOT").ok().map(|p| format!("{p}-{name}.png"));
    let full = run(GraphicsQuality::new(false, 6), shot("computer"));
    let lean = run(GraphicsQuality::new(false, 6).browser(), shot("browser"));
    println!("ranged parts: computer {full}, browser {lean}");
    assert_eq!(full, 0);
    assert!(lean >= DISTANCES.len() * 2 * 3, "{lean}");
}
