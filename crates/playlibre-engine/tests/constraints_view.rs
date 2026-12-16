//! A picture of constraints and dragging at work: a torsion spring holding
//! an arm out, a cylinder's servo lifting a wheel, a line force pulling a
//! ball up to a magnet, and a crate dragged along by a DragDetector. The
//! world runs for a few seconds without drawing, then the view draws it
//! off screen (a software renderer works).
//!
//! `CV_SHOT=view.png cargo test -p playlibre-engine --test constraints_view -- --ignored`

use std::time::Duration;

use bevy::camera::RenderTarget;
use bevy::prelude::*;
use bevy::render::render_resource::TextureFormat;
use bevy::time::TimeUpdateStrategy;
use bevy::window::ExitCondition;
use playlibre_engine::CharacterInput;
use playlibre_engine::session::start_on;
use playlibre_engine::view::{CameraRig, EnginePlugin, EngineState, RenderPlugin};
use playlibre_instance::{ClassKind, InstanceTree, Property, PropertyValue};

const SCENE: &str = r#"
    local function block(name, size, at, colour, anchored)
        local p = Instance.new("Part")
        p.Name = name
        p.Size = size
        p.Position = at
        p.Color = colour
        p.Anchored = anchored
        p.Parent = workspace
        return p
    end
    local grey = Color3.fromRGB(120, 120, 128)
    -- A torsion spring holding an arm out from a post.
    local post = block("Post", Vector3.new(2, 8, 2), Vector3.new(-18, 4, 0), grey, true)
    local arm = block("Arm", Vector3.new(6, 0.6, 0.6), Vector3.new(-14, 7, 0), Color3.fromRGB(220, 50, 50), false)
    local a0 = Instance.new("Attachment", post); a0.Position = Vector3.new(1, 3, 0)
    local a1 = Instance.new("Attachment", arm); a1.Position = Vector3.new(-3, 0, 0)
    local spring = Instance.new("TorsionSpringConstraint")
    spring.Attachment0, spring.Attachment1 = a0, a1
    spring.Stiffness, spring.Damping = 60000, 1500
    spring.Parent = post
    -- A cylinder whose servo lifts a wheel 8 studs up its pole.
    local base = block("Base", Vector3.new(4, 1, 4), Vector3.new(-4, 0.5, 0), grey, true)
    local wheel = block("Wheel", Vector3.new(1, 4, 4), Vector3.new(-4, 3, 0), Color3.fromRGB(40, 170, 70), false)
    wheel.Shape = Enum.PartType.Cylinder
    local c0 = Instance.new("Attachment", base); c0.Position = Vector3.new(0, 0.5, 0); c0.Orientation = Vector3.new(0, 0, 90)
    local c1 = Instance.new("Attachment", wheel); c1.Orientation = Vector3.new(0, 0, 90)
    local cyl = Instance.new("CylindricalConstraint")
    cyl.Attachment0, cyl.Attachment1 = c0, c1
    cyl.ActuatorType = Enum.ActuatorType.Servo
    cyl.TargetPosition, cyl.Speed, cyl.ServoMaxForce = 8, 10, 1e6
    cyl.Parent = base
    -- A line force pulling a ball up to a magnet.
    local magnet = block("Magnet", Vector3.new(3, 1, 3), Vector3.new(8, 12, 0), grey, true)
    local ball = block("Ball", Vector3.new(2, 2, 2), Vector3.new(8, 1, 0), Color3.fromRGB(240, 200, 40), false)
    ball.Shape = Enum.PartType.Ball
    local m0 = Instance.new("Attachment", ball)
    local m1 = Instance.new("Attachment", magnet)
    local pull = Instance.new("LineForce")
    pull.Attachment0, pull.Attachment1 = m0, m1
    pull.Magnitude, pull.ApplyAtCenterOfMass = 2500, true
    pull.Parent = ball
    -- A crate with a DragDetector, and a pad where it starts.
    block("Pad", Vector3.new(4, 0.1, 4), Vector3.new(20, 0.05, 0), Color3.fromRGB(90, 90, 96), true)
    local crate = block("Crate", Vector3.new(3, 3, 3), Vector3.new(20, 1.6, 0), Color3.fromRGB(230, 130, 40), false)
    Instance.new("DragDetector", crate)
"#;

fn world() -> InstanceTree {
    let mut tree = InstanceTree::new();
    let ws = tree.workspace();
    let floor = tree.create(ClassKind::Part, "Floor").unwrap();
    tree.set(floor, Property::Position, PropertyValue::Vec3(playlibre_instance::Vec3::new(0.0, -0.5, 0.0)))
        .unwrap();
    tree.set(floor, Property::Size, PropertyValue::Vec3(playlibre_instance::Vec3::new(120.0, 1.0, 80.0)))
        .unwrap();
    tree.set(floor, Property::Anchored, PropertyValue::Bool(true)).unwrap();
    tree.set(
        floor,
        Property::Color,
        PropertyValue::Color3(playlibre_instance::Color3::new(0.42, 0.55, 0.35)),
    )
    .unwrap();
    tree.set_parent(floor, Some(ws)).unwrap();
    let script = tree.create(ClassKind::Script, "Scene").unwrap();
    tree.set(script, Property::Source, PropertyValue::String(SCENE.into())).unwrap();
    tree.set_parent(script, Some(ws)).unwrap();
    let mut session = start_on(tree, false).unwrap();
    let step = |session: &mut playlibre_engine::PlaySession, n: usize| {
        for _ in 0..n {
            session.step(1.0 / 60.0, CharacterInput::default());
        }
    };
    step(&mut session, 30);
    // DRAG-START (left out of the picture of the engine before dragging existed)
    {
        let crate_part = {
            let t = session.runtime().tree().borrow();
            t.find_first_child(t.workspace(), "Crate").unwrap().unwrap()
        };
        let down = |x: f32| {
            (playlibre_instance::Vec3::new(x, 100.0, 0.0), playlibre_instance::Vec3::new(0.0, -1.0, 0.0))
        };
        let (o, d) = down(20.0);
        assert!(session.drag_start(crate_part, o, d, false));
        for i in 1..=60 {
            let (o, d) = down(20.0 + 9.0 * i as f32 / 60.0);
            session.drag_move(o, d, false);
            step(&mut session, 1);
        }
        step(&mut session, 40);
        session.drag_end();
    }
    // DRAG-END
    step(&mut session, 120);
    let mut tree = session.runtime().tree().borrow().clone();
    let ws = tree.workspace();
    if let Ok(Some(script)) = tree.find_first_child(ws, "Scene") {
        let _ = tree.destroy(script);
    }
    tree
}

#[derive(Resource)]
struct Target(Handle<Image>);

fn aim_off_screen(
    mut commands: Commands,
    mut images: ResMut<Assets<Image>>,
    mut cameras: Query<(Entity, &mut Transform, &mut CameraRig)>,
    mut done: Local<bool>,
) {
    for (entity, mut transform, mut rig) in &mut cameras {
        // From in front of the row, looking along -Z and a little down.
        rig.yaw = 0.0;
        rig.pitch = -0.22;
        transform.translation = Vec3::new(3.0, 11.0, 30.0);
        transform.rotation = rig.rotation();
        if !*done {
            let image = images.add(Image::new_target_texture(960, 480, TextureFormat::Rgba8UnormSrgb, None));
            commands.entity(entity).insert(RenderTarget::Image(image.clone().into()));
            commands.insert_resource(Target(image));
            *done = true;
        }
    }
}

#[test]
#[ignore = "draws with the machine's graphics; run by hand"]
fn constraints_and_dragging_on_screen() {
    let tree = world();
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
    for _ in 0..60 {
        app.update();
        std::thread::sleep(Duration::from_millis(5));
    }
    let path = std::env::var_os("CV_SHOT").unwrap_or_else(|| "constraints-view.png".into());
    let target = app.world().resource::<Target>().0.clone();
    app.world_mut()
        .spawn(bevy::render::view::screenshot::Screenshot::image(target))
        .observe(bevy::render::view::screenshot::save_to_disk(std::path::PathBuf::from(path)));
    for _ in 0..10 {
        app.update();
    }
}
