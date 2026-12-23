//! What a crowd of characters costs a frame: copies of the player's
//! character, crowns and all, walking back and forth with animations, in a
//! map of a few thousand parts, drawn off screen with the names over
//! their heads worked out as the app does.
//!
//! `cargo test --release -p playlibre-engine --features bevy/multi_threaded --test crowd_cost -- --ignored --nocapture`
//!
//! `CROWD=100` sets how many, `CROWD_FRAMES=600` how many frames,
//! `CROWD_RATE=500` how many frames a second, `CROWD_CLOTHES=1` dresses
//! them in a shirt and pants, and `CROWD_DRAW=0` steps the game alone.

use std::time::{Duration, Instant};

use bevy::camera::RenderTarget;
use bevy::prelude::*;
use bevy::render::render_resource::TextureFormat;
use bevy::time::TimeUpdateStrategy;
use bevy::window::ExitCondition;
use playlibre_engine::character::{Hat, Look};
use playlibre_engine::view::{CameraRig, EnginePlugin, EngineState, GraphicsQuality, RenderPlugin};
use playlibre_engine::{CharacterInput, PlaySession};
use playlibre_instance::{ClassKind, InstanceTree, Property, PropertyValue};

const CROWD: &str = r#"
    local Players = game:GetService("Players")
    local provider = game:GetService("KeyframeSequenceProvider")
    local function sequence(n, speed)
        local s = Instance.new("KeyframeSequence")
        s.Loop = true
        for i = 0, n do
            local frame = Instance.new("Keyframe")
            frame.Time = i / n
            local root = Instance.new("Pose")
            root.Name = "HumanoidRootPart"
            root.Parent = frame
            local torso = Instance.new("Pose")
            torso.Name = "Torso"
            torso.Parent = root
            for _, name in { "Left Arm", "Right Arm", "Left Leg", "Right Leg", "Head" } do
                local p = Instance.new("Pose")
                p.Name = name
                p.CFrame = CFrame.Angles(math.sin(i * speed) * 0.6, 0, 0)
                p.Parent = torso
            end
            frame.Parent = s
        end
        local a = Instance.new("Animation")
        a.AnimationId = provider:RegisterKeyframeSequence(s)
        return a
    end
    local walk = sequence(30, 0.4)
    local character = Players.LocalPlayer.Character or Players.LocalPlayer.CharacterAdded:Wait()
    character:WaitForChild("Humanoid")
    character.Archivable = true
    if CLOTHES then
        local shirt = Instance.new("Shirt")
        shirt.ShirtTemplate = "crowd-shirt.png"
        shirt.Parent = character
        local pants = Instance.new("Pants")
        pants.PantsTemplate = "crowd-pants.png"
        pants.Parent = character
    end
    local count = COUNT
    for i = 1, count do
        local model = character:Clone()
        model.Name = "Walker" .. i
        model.Parent = workspace
        local x, z = (i % 10) * 6 - 30, math.floor(i / 10) * 6 + 10
        model:PivotTo(CFrame.new(x, 3, z))
        local hum = model:WaitForChild("Humanoid")
        local animator = hum:FindFirstChildOfClass("Animator") or Instance.new("Animator", hum)
        animator:LoadAnimation(walk):Play()
        local there = Vector3.new(x + 12, 0, z)
        local back = Vector3.new(x - 12, 0, z)
        local going = true
        hum.MoveToFinished:Connect(function()
            going = not going
            hum:MoveTo(going and there or back)
        end)
        hum:MoveTo(there)
    end
    print("ready")
"#;

fn clothes() -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("playlibre-crowd-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for (name, colour) in [("crowd-shirt.png", [190u8, 50, 45]), ("crowd-pants.png", [45, 60, 110])] {
        let (w, h) = (585u32, 559u32);
        let mut px = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                let stripe = (x / 8 + y / 8) % 2 == 0;
                let c = colour.map(|c| if stripe { c } else { c / 2 + 20 });
                px.extend([c[0], c[1], c[2], 255]);
            }
        }
        let image = Image::new(
            bevy::render::render_resource::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            bevy::render::render_resource::TextureDimension::D2,
            px,
            TextureFormat::Rgba8UnormSrgb,
            bevy::asset::RenderAssetUsages::all(),
        );
        image.try_into_dynamic().unwrap().save(dir.join(name)).unwrap();
    }
    dir
}

fn world(count: usize) -> InstanceTree {
    let mut tree = InstanceTree::new();
    let ws = tree.workspace();
    let v = |x, y, z| PropertyValue::Vec3(playlibre_instance::Vec3::new(x, y, z));
    let floor = tree.create(ClassKind::Part, "Floor").unwrap();
    tree.set_parent(floor, Some(ws)).unwrap();
    tree.set(floor, Property::Position, v(0.0, -0.5, 0.0)).unwrap();
    tree.set(floor, Property::Size, v(600.0, 1.0, 600.0)).unwrap();
    tree.set(floor, Property::Anchored, PropertyValue::Bool(true)).unwrap();
    let map = tree.create(ClassKind::Folder, "Map").unwrap();
    tree.set_parent(map, Some(ws)).unwrap();
    for i in 0..3000 {
        let p = tree.create(ClassKind::Part, "Wall").unwrap();
        tree.set_parent(p, Some(map)).unwrap();
        let (x, z) = ((i % 60) as f32 * 8.0 - 240.0, (i / 60) as f32 * 8.0 + 90.0);
        tree.set(p, Property::Position, v(x, 2.0, z)).unwrap();
        tree.set(p, Property::Size, v(3.0, 4.0, 1.0)).unwrap();
        tree.set(p, Property::Anchored, PropertyValue::Bool(true)).unwrap();
    }
    let starter = tree.starter_scripts(ClassKind::StarterPlayerScripts).unwrap();
    let id = tree.create(ClassKind::LocalScript, "Crowd").unwrap();
    tree.set_parent(id, Some(starter)).unwrap();
    let dressed = env("CROWD_CLOTHES", 0u8) == 1;
    if dressed {
        playlibre_engine::pictures::set_folders(vec![clothes()]);
    }
    let source = CROWD.replace("COUNT", &count.to_string()).replace("CLOTHES", &dressed.to_string());
    tree.set(id, Property::Source, PropertyValue::String(source)).unwrap();
    tree
}

fn env<T: std::str::FromStr>(name: &str, default: T) -> T {
    std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(default)
}

#[test]
#[ignore = "draws with the machine's graphics; run by hand"]
fn a_crowd_of_characters_is_cheap() {
    let count = env("CROWD", 100usize);
    let frames = env("CROWD_FRAMES", 600usize);
    let draw = env("CROWD_DRAW", 1u8) == 1;
    let dt = 1.0 / env("CROWD_RATE", 60.0f32);
    let state = EngineState::new(world(count));
    let mut session = PlaySession::start(state.tree.clone(), true).unwrap();
    session.set_local_look(Look { hat: Hat::Crown, ..Look::for_player(0) });
    session.load_characters_now();
    for _ in 0..20 {
        session.step(1.0 / 60.0, CharacterInput::default());
    }
    let log: Vec<String> = session.take_log().into_iter().map(|l| l.text).collect();
    assert!(log.iter().any(|l| l == "ready"), "{log:?}");

    let mut labels_time = Duration::ZERO;
    let mut labels_count = 0;
    let mut times = Vec::with_capacity(frames);
    let mut sight = playlibre_engine::labels::Sight::default();
    let mut frame = 0;
    let mut label = |session: &PlaySession| {
        let t = Instant::now();
        let tree = session.shown_tree();
        let tree = tree.borrow();
        let eye = playlibre_instance::Vec3::new(0.0, 12.0, -20.0);
        let own = session.character().map(|c| c.model);
        let now = f64::from(frame) * f64::from(dt);
        frame += 1;
        let sight = Some((&mut sight, now));
        labels_count =
            playlibre_engine::labels::labels_with(&tree, eye, session.local_player(), own, sight).len();
        labels_time += t.elapsed();
    };
    if draw {
        let mut app = App::new();
        app.add_plugins(
            DefaultPlugins
                .build()
                .disable::<bevy::winit::WinitPlugin>()
                .disable::<bevy::audio::AudioPlugin>()
                .set(WindowPlugin {
                    primary_window: None,
                    exit_condition: ExitCondition::DontExit,
                    ..default()
                }),
        )
        .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f64(dt as f64)))
        .insert_non_send(EngineState { session: Some(session), ..state })
        .insert_resource(GraphicsQuality::new(false, env("CROWD_LEVEL", 6)))
        .add_plugins((EnginePlugin, RenderPlugin))
        .add_systems(Update, aim_off_screen);
        app.finish();
        app.cleanup();
        for _ in 0..120 {
            app.update();
        }
        {
            let mut engine = app.world_mut().non_send_mut::<EngineState>();
            let session = engine.session.as_mut().unwrap();
            session.take_frame_times();
            session.physics_mut().take_timing();
        }
        playlibre_engine::view::take_sync_seconds();
        for _ in 0..frames {
            let t = Instant::now();
            app.update();
            label(app.world().non_send::<EngineState>().session.as_ref().unwrap());
            times.push(t.elapsed());
        }
        let sync = playlibre_engine::view::take_sync_seconds();
        let world = app.world_mut();
        let meshes =
            world.query::<(&Mesh3d, &InheritedVisibility)>().iter(world).filter(|(_, v)| v.get()).count();
        println!("{meshes} meshes shown");
        let mut engine = app.world_mut().non_send_mut::<EngineState>();
        report(count, &times, labels_time, labels_count, Some(sync), engine.session.as_mut().unwrap());
    } else {
        bevy::tasks::ComputeTaskPool::get_or_init(bevy::tasks::TaskPool::default);
        session.take_frame_times();
        session.physics_mut().take_timing();
        for _ in 0..frames {
            let t = Instant::now();
            session.step(dt, CharacterInput::default());
            label(&session);
            times.push(t.elapsed());
        }
        report(count, &times, labels_time, labels_count, None, &mut session);
    }
}

fn report(
    count: usize,
    times: &[Duration],
    labels: Duration,
    shown: usize,
    sync: Option<f64>,
    session: &mut PlaySession,
) {
    let n = times.len() as f64;
    let mean = times.iter().sum::<Duration>().as_secs_f64() * 1e3 / n;
    let mut sorted = times.to_vec();
    sorted.sort();
    let t = session.take_frame_times();
    let p = session.physics_mut().take_timing();
    let per = |s: f64| s * 1e3 / n;
    println!(
        "crowd of {count}: frame {mean:.3} ms (95th {:.3} ms, {:.0} fps); events {:.3}, scripts {:.3}, physics {:.3}, \
         other {:.3}, labels {:.3} ({shown} shown){}; {} bodies, {} moving",
        sorted[sorted.len() * 95 / 100].as_secs_f64() * 1e3,
        1e3 / mean,
        per(t.change_events),
        per(t.scripts),
        per(t.physics),
        per(t.other),
        labels.as_secs_f64() * 1e3 / n,
        sync.map(|s| format!(", copying parts {:.3}", per(s))).unwrap_or_default(),
        p.bodies / u64::from(p.steps.max(1)),
        p.movers / u64::from(p.steps.max(1)),
    );
}

fn aim_off_screen(
    mut commands: Commands,
    mut images: ResMut<Assets<Image>>,
    mut cameras: Query<Entity, With<CameraRig>>,
    mut done: Local<bool>,
) {
    if *done {
        return;
    }
    for entity in &mut cameras {
        let image = images.add(Image::new_target_texture(320, 180, TextureFormat::Rgba8UnormSrgb, None));
        commands.entity(entity).insert(RenderTarget::Image(image.into()));
        *done = true;
    }
}
