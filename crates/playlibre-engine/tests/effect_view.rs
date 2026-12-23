//! Scrolling textures, picture particles, curved beams and highlights on
//! screen: the 3D view drawn off screen (a software renderer works) with a
//! wall, a highlighted part behind it that shows through (AlwaysOnTop) and
//! one that doesn't (Occluded), a sliding texture, a bent beam and a
//! flipbook emitter, checking that they reach the screen.
//!
//! `cargo test -p playlibre-engine --test effect_view -- --ignored`
//!
//! `EV_SHOT=view.png` also saves what the view drew.

use std::io::Write;
use std::time::Duration;

use bevy::camera::RenderTarget;
use bevy::prelude::*;
use bevy::render::render_resource::TextureFormat;
use bevy::render::view::screenshot::{Screenshot, ScreenshotCaptured};
use bevy::time::TimeUpdateStrategy;
use bevy::window::ExitCondition;
use playlibre_engine::view::{CameraRig, EnginePlugin, EngineState, RenderPlugin};
use playlibre_instance::InstanceTree;

/// A PNG of `side` by `side` pixels, made from `pixel`.
fn png(side: u32, pixel: impl Fn(u32, u32) -> [u8; 4]) -> Vec<u8> {
    fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
        out.extend((data.len() as u32).to_be_bytes());
        let start = out.len();
        out.extend(kind);
        out.extend(data);
        let mut crc = !0u32;
        for b in &out[start..] {
            crc ^= u32::from(*b);
            for _ in 0..8 {
                crc = if crc & 1 == 1 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
            }
        }
        out.extend((!crc).to_be_bytes());
    }
    let mut raw = Vec::new();
    for y in 0..side {
        raw.push(0);
        for x in 0..side {
            raw.extend(pixel(x, y));
        }
    }
    let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
    z.write_all(&raw).unwrap();
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut header = Vec::new();
    header.extend(side.to_be_bytes());
    header.extend(side.to_be_bytes());
    header.extend([8, 6, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &header);
    chunk(&mut out, b"IDAT", &z.finish().unwrap());
    chunk(&mut out, b"IEND", &[]);
    out
}

fn world(dir: &std::path::Path) -> InstanceTree {
    let file = |name: &str, bytes: Vec<u8>| std::fs::write(dir.join(name), bytes).unwrap();
    file("stripes.png", png(32, |x, _| if (x / 8) % 2 == 0 { [255, 255, 0, 255] } else { [0, 0, 0, 0] }));
    // Four frames: white, blue, white, blue.
    file(
        "frames.png",
        png(32, |x, y| if (x / 16 + y / 16) % 2 == 0 { [255, 255, 255, 255] } else { [0, 80, 255, 255] }),
    );
    playlibre_engine::pictures::set_folders(vec![dir.to_path_buf()]);
    let rt = playlibre_script::ScriptRuntime::new_with_tree(InstanceTree::new()).unwrap();
    rt.run(
        "scene",
        r#"
        local function part(name, pos, size, color)
            local p = Instance.new("Part")
            p.Name = name
            p.Anchored = true
            p.Position = pos
            p.Size = size
            p.Color = color
            p.Parent = workspace
            return p
        end
        part("Floor", Vector3.new(0, -0.5, 0), Vector3.new(80, 1, 80), Color3.new(0.3, 0.3, 0.3))
        local wall = part("Wall", Vector3.new(0, 5, 0), Vector3.new(40, 10, 1), Color3.new(0.5, 0.5, 0.5))
        local t = Instance.new("Texture")
        t.Texture = "stripes.png"
        t.Face = Enum.NormalId.Front
        t.StudsPerTileU = 4
        t.StudsPerTileV = 4
        t.OffsetStudsU = 1
        t.Parent = wall

        local seen = part("Seen", Vector3.new(-5, 4, 8), Vector3.new(4, 4, 4), Color3.new(1, 1, 1))
        local h = Instance.new("Highlight")
        h.FillColor = Color3.new(1, 0, 0)
        h.FillTransparency = 0
        h.OutlineColor = Color3.new(1, 1, 1)
        h.Parent = seen
        local hidden = part("Hidden", Vector3.new(8, 4, 8), Vector3.new(4, 4, 4), Color3.new(1, 1, 1))
        local o = Instance.new("Highlight")
        o.FillColor = Color3.new(0, 1, 0)
        o.FillTransparency = 0
        o.DepthMode = Enum.HighlightDepthMode.Occluded
        o.Parent = hidden

        local a = Instance.new("Attachment", part("A", Vector3.new(-10, 1, -6), Vector3.new(1, 1, 1), Color3.new(0, 0, 0)))
        local b = Instance.new("Attachment", part("B", Vector3.new(10, 1, -6), Vector3.new(1, 1, 1), Color3.new(0, 0, 0)))
        a.Orientation = Vector3.new(0, 0, 90)
        b.Orientation = Vector3.new(0, 0, -90)
        local beam = Instance.new("Beam")
        beam.Attachment0 = a
        beam.Attachment1 = b
        beam.CurveSize0 = 8
        beam.CurveSize1 = 8
        beam.Width0 = 0.5
        beam.Width1 = 2
        beam.FaceCamera = true
        beam.Color = ColorSequence.new(Color3.new(1, 0.6, 1))
        beam.Texture = "stripes.png"
        beam.TextureMode = Enum.TextureMode.Wrap
        beam.TextureLength = 3
        beam.Parent = workspace

        local e = Instance.new("ParticleEmitter")
        e.Texture = "frames.png"
        e.FlipbookLayout = Enum.ParticleFlipbookLayout.Grid2x2
        e.FlipbookMode = Enum.ParticleFlipbookMode.Loop
        e.FlipbookFramerate = NumberRange.new(4)
        e.Rate = 30
        e.Lifetime = NumberRange.new(3)
        e.Speed = NumberRange.new(2)
        e.Size = NumberSequence.new(1.5)
        e.Parent = part("Emitter", Vector3.new(0, 2, -8), Vector3.new(1, 1, 1), Color3.new(0, 0, 0))
        "#,
    )
    .unwrap();
    rt.tree().borrow().clone()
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
        *transform = Transform::from_xyz(0.0, 8.0, -26.0).looking_at(Vec3::new(0.0, 4.0, 0.0), Vec3::Y);
        rig.yaw = std::f32::consts::PI;
        rig.pitch = -(4.0f32 / 26.0).atan();
        if !*done {
            let image = images.add(Image::new_target_texture(480, 270, TextureFormat::Rgba8UnormSrgb, None));
            commands.entity(entity).insert(RenderTarget::Image(image.clone().into()));
            commands.insert_resource(Target(image));
            *done = true;
        }
    }
}

#[derive(Resource, Default, Clone)]
struct Shot(std::sync::Arc<std::sync::Mutex<Option<Image>>>);

fn view(tree: InstanceTree) -> App {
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
    app
}

fn picture(app: &mut App) -> Image {
    let shot = Shot::default();
    let target = app.world().resource::<Target>().0.clone();
    let keep = shot.clone();
    app.world_mut().spawn(Screenshot::image(target)).observe(move |captured: On<ScreenshotCaptured>| {
        *keep.0.lock().unwrap() = Some(captured.image.clone());
    });
    for _ in 0..20 {
        app.update();
        std::thread::sleep(Duration::from_millis(5));
    }
    let image = shot.0.lock().unwrap().take();
    image.expect("a picture of the view")
}

#[test]
#[ignore = "draws with the machine's graphics; run by hand"]
fn effects_reach_the_screen() {
    let dir = std::env::temp_dir().join(format!("playlibre-effect-view-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let tree = world(&dir);
    let mut app = view(tree);
    // A software renderer takes a while to have everything on screen.
    for _ in 0..300 {
        app.update();
        std::thread::sleep(Duration::from_millis(5));
    }
    let image = picture(&mut app);
    if let Some(path) = std::env::var_os("EV_SHOT") {
        image.clone().try_into_dynamic().unwrap().to_rgba8().save(path).unwrap();
    }
    let pixels = image.try_into_dynamic().unwrap().to_rgba8();
    let count = |want: fn(&[u8; 4]) -> bool| pixels.pixels().filter(|p| want(&p.0)).count();
    let red = count(|p| p[0] > 180 && p[1] < 60 && p[2] < 60);
    let green = count(|p| p[1] > 180 && p[0] < 60 && p[2] < 60);
    assert!(red > 400, "the highlight behind the wall shows through it: {red} red pixels");
    assert_eq!(green, 0, "the occluded one stays hidden");
    let beam = count(|p| p[0] > 180 && (90..180).contains(&p[1]) && p[2] < 60);
    let blue = count(|p| p[2] > 80 && p[0] < 40 && p[1] < 60);
    assert!(beam > 200, "the beam's stripes: {beam} orange pixels");
    assert!(blue > 100, "the emitter's blue frames: {blue} blue pixels");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[ignore = "draws with the machine's graphics; run by hand"]
fn highlights_follow_their_parts() {
    use playlibre_instance::{EnumValue, PartShape, Property, PropertyValue, Vec3 as At};
    let dir = std::env::temp_dir().join(format!("playlibre-highlight-view-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut app = view(world(&dir));
    for _ in 0..300 {
        app.update();
        std::thread::sleep(Duration::from_millis(5));
    }
    let tree = app.world().non_send::<EngineState>().tree.clone();
    let seen = {
        let tree = tree.borrow();
        tree.find_first_child(tree.workspace(), "Seen").unwrap().unwrap()
    };
    let mut red = |property: Option<(Property, PropertyValue)>| {
        if let Some((property, value)) = property {
            tree.borrow_mut().set(seen, property, value).unwrap();
        }
        for _ in 0..10 {
            app.update();
        }
        let pixels = picture(&mut app).try_into_dynamic().unwrap().to_rgba8();
        pixels.pixels().filter(|p| p.0[0] > 180 && p.0[1] < 60 && p.0[2] < 60).count()
    };
    let at = |x, y, z| Some((Property::Position, PropertyValue::Vec3(At::new(x, y, z))));
    let shape = |shape| Some((Property::Shape, PropertyValue::Enum(EnumValue::Shape(shape))));
    let block = red(None);
    assert!(block > 400, "{block}");
    assert_eq!(red(at(-5.0, 500.0, 8.0)), 0);
    assert_eq!(red(at(-5.0, 4.0, 8.0)), block);
    let ball = red(shape(PartShape::Ball));
    assert!(ball > 200 && ball < block, "{ball} of {block}");
    assert_eq!(red(shape(PartShape::Block)), block);
    let on = tree.borrow().find_first_child(seen, "Highlight").unwrap().unwrap();
    tree.borrow_mut().set(on, Property::Enabled, PropertyValue::Bool(false)).unwrap();
    assert_eq!(red(None), 0);
    tree.borrow_mut().set(on, Property::Enabled, PropertyValue::Bool(true)).unwrap();
    assert_eq!(red(None), block);
    let _ = std::fs::remove_dir_all(&dir);
}
