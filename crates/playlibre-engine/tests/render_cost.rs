//! What drawing a big, decorated map costs: the 3D view drawn off screen
//! (on whatever graphics the machine has; a software one works) for a map
//! of 30,000 parts in many colours and materials, 1,500 decals and 600
//! parts with their own model and picture. Prints the frame time once the
//! view has settled, the memory the process uses, and how many materials,
//! meshes and pictures the view made.
//!
//! `cargo test --release -p playlibre-engine --test render_cost -- --ignored --nocapture`
//!
//! `RC_FPS=1000` counts frames as that short, `RC_LIGHTS=200` adds lamps, `RC_WALK=1` moves the camera, `RC_TURN=1` turns it, `RC_MOVE=200` adds parts that move.
//! `RC_SHOT=view.png` also saves what the view drew, `RC_FRAMES=240` draws
//! fewer frames, `RC_SIZE=1280x720` draws that many pixels, `RC_LEVEL=1` draws at that graphics level, and `RC_NO_DECALS=1` or `RC_NO_MODELS=1` leaves those out, and `RC_PHONE=1` draws
//! as a phone or tablet does (at level 5 unless `RC_LEVEL` says), `RC_EMPTY=1` draws only the floor, `RC_LAMPS=200` puts lamps in that many houses, `RC_PASSES=1` prints each render pass's time, and `RC_STAGES=1` prints the processor time of each drawing stage.

use std::io::Write;
use std::time::{Duration, Instant};

use bevy::camera::RenderTarget;
use bevy::prelude::*;
use bevy::render::render_resource::TextureFormat;
use bevy::time::TimeUpdateStrategy;
use bevy::window::ExitCondition;
use playlibre_engine::view::{CameraRig, EnginePlugin, EngineState, RenderPlugin};
use playlibre_instance::{ClassKind, InstanceId, InstanceTree, NormalId, Property, PropertyValue};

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

/// A ball of about 2,000 triangles as an .obj file.
fn ball_obj() -> String {
    let (rings, segments) = (24, 42);
    let mut text = String::new();
    for r in 0..=rings {
        let a = std::f32::consts::PI * r as f32 / rings as f32;
        for s in 0..=segments {
            let b = std::f32::consts::TAU * s as f32 / segments as f32;
            let (x, y, z) = (a.sin() * b.cos(), a.cos(), a.sin() * b.sin());
            text += &format!(
                "v {x} {y} {z}\nvn {x} {y} {z}\nvt {} {}\n",
                s as f32 / segments as f32,
                r as f32 / rings as f32
            );
        }
    }
    let at = |r: usize, s: usize| r * (segments + 1) + s + 1;
    for r in 0..rings {
        for s in 0..segments {
            let (a, b, c, d) = (at(r, s), at(r, s + 1), at(r + 1, s + 1), at(r + 1, s));
            text +=
                &format!("f {a}/{a}/{a} {b}/{b}/{b} {c}/{c}/{c}\nf {a}/{a}/{a} {c}/{c}/{c} {d}/{d}/{d}\n");
        }
    }
    text
}

fn map(dir: &std::path::Path) -> InstanceTree {
    let pictures: Vec<String> = (0..3u32)
        .map(|n| {
            let path = dir.join(format!("decal{n}.png"));
            std::fs::write(&path, png(512, |x, y| [(x * (n + 1)) as u8, y as u8, (x ^ y) as u8, 255]))
                .unwrap();
            format!("decal{n}.png")
        })
        .collect();
    let model = dir.join("ball.obj");
    std::fs::write(&model, ball_obj()).unwrap();
    let skin = dir.join("skin.png");
    std::fs::write(&skin, png(1024, |x, y| [x as u8, (x + y) as u8, y as u8, 255])).unwrap();

    // The game's files are found in its folder.
    playlibre_engine::pictures::set_folders(vec![dir.to_path_buf()]);
    let mut tree = InstanceTree::new();
    let ws = tree.workspace();
    let v = |x, y, z| PropertyValue::Vec3(playlibre_instance::Vec3::new(x, y, z));
    let floor = tree.create(ClassKind::Part, "Floor").unwrap();
    tree.set_parent(floor, Some(ws)).unwrap();
    tree.set(floor, Property::Size, v(1200.0, 1.0, 1200.0)).unwrap();
    tree.set(floor, Property::Position, v(0.0, -0.5, 0.0)).unwrap();
    let materials = [
        playlibre_instance::Material::Plastic,
        playlibre_instance::Material::Wood,
        playlibre_instance::Material::Brick,
        playlibre_instance::Material::SmoothPlastic,
        playlibre_instance::Material::Metal,
    ];
    let mut n = 0usize;
    let lamps: usize = std::env::var("RC_LAMPS").ok().and_then(|v| v.parse().ok()).unwrap_or(0);
    let houses = if std::env::var_os("RC_EMPTY").is_some() { 0 } else { 1500 };
    for m in 0..houses {
        let group = tree.create(ClassKind::Model, format!("House{m}")).unwrap();
        tree.set_parent(group, Some(ws)).unwrap();
        let (x, z) = ((m % 40) as f32 * 28.0 - 560.0, (m / 40) as f32 * 28.0 - 560.0);
        for p in 0..20 {
            let part = tree.create(ClassKind::Part, format!("Wall{p}")).unwrap();
            tree.set_parent(part, Some(group)).unwrap();
            tree.set(part, Property::Position, v(x + (p % 5) as f32 * 3.0, 1.0 + (p / 5) as f32 * 2.0, z))
                .unwrap();
            tree.set(part, Property::Size, v(3.0, 2.0, 1.0)).unwrap();
            tree.set(part, Property::Anchored, PropertyValue::Bool(true)).unwrap();
            let c = (n * 37 % 24) as f32 / 24.0;
            tree.set(
                part,
                Property::Color,
                PropertyValue::Color3(playlibre_instance::Color3::new(c, 1.0 - c, 0.5)),
            )
            .unwrap();
            tree.set(
                part,
                Property::Material,
                PropertyValue::Enum(playlibre_instance::EnumValue::Material(materials[n % materials.len()])),
            )
            .unwrap();
            if p == 0 && std::env::var_os("RC_NO_DECALS").is_none() {
                let decal = tree.create(ClassKind::Decal, "Sign").unwrap();
                tree.set_parent(decal, Some(part)).unwrap();
                tree.set(decal, Property::Texture, PropertyValue::String(pictures[m % 3].clone())).unwrap();
                tree.set(
                    decal,
                    Property::Face,
                    PropertyValue::Enum(playlibre_instance::EnumValue::NormalId(NormalId::Front)),
                )
                .unwrap();
            }
            if p == 0 && m < lamps {
                let lamp = tree.create(ClassKind::PointLight, "Lamp").unwrap();
                tree.set_parent(lamp, Some(part)).unwrap();
                tree.set(lamp, Property::Enabled, PropertyValue::Bool(true)).unwrap();
                tree.set(lamp, Property::Range, PropertyValue::Number(16.0)).unwrap();
                tree.set(lamp, Property::Brightness, PropertyValue::Number(40.0)).unwrap();
            }
            n += 1;
        }
        if m % 5 < 2 && std::env::var_os("RC_NO_MODELS").is_none() {
            let ball = tree.create(ClassKind::Part, "Statue").unwrap();
            tree.set_parent(ball, Some(group)).unwrap();
            tree.set(ball, Property::Position, v(x + 6.0, 3.0, z + 6.0)).unwrap();
            tree.set(ball, Property::Size, v(4.0, 4.0, 4.0)).unwrap();
            tree.set(ball, Property::Anchored, PropertyValue::Bool(true)).unwrap();
            tree.set(ball, Property::MeshId, PropertyValue::String("ball.obj".into())).unwrap();
            tree.set(ball, Property::MeshTexture, PropertyValue::String("skin.png".into())).unwrap();
        }
    }
    let lamps: usize = std::env::var("RC_LIGHTS").ok().and_then(|v| v.parse().ok()).unwrap_or(0);
    if lamps > 0 {
        let lighting = tree.service(ClassKind::Lighting).unwrap();
        tree.set(lighting, Property::ClockTime, PropertyValue::Number(0.0)).unwrap();
    }
    for l in 0..lamps {
        let part = tree.create(ClassKind::Part, "Lamp").unwrap();
        tree.set_parent(part, Some(ws)).unwrap();
        let (x, z) = ((l % 25) as f32 * 20.0 - 250.0, (l / 25) as f32 * 20.0 - 250.0);
        tree.set(part, Property::Position, v(x, 9.0, z)).unwrap();
        tree.set(part, Property::Anchored, PropertyValue::Bool(true)).unwrap();
        let kind = if l % 2 == 0 { ClassKind::PointLight } else { ClassKind::SpotLight };
        let light = tree.create(kind, "Light").unwrap();
        tree.set_parent(light, Some(part)).unwrap();
        tree.set(light, Property::Range, PropertyValue::Number(24.0)).unwrap();
    }
    let movers: usize = std::env::var("RC_MOVE").ok().and_then(|v| v.parse().ok()).unwrap_or(0);
    for m in 0..movers {
        let part = tree.create(ClassKind::Part, "Mover").unwrap();
        tree.set_parent(part, Some(ws)).unwrap();
        tree.set(
            part,
            Property::Position,
            v((m % 20) as f32 * 9.0 - 60.0, 5.0, (m / 20) as f32 * 9.0 - 40.0),
        )
        .unwrap();
        tree.set(part, Property::Anchored, PropertyValue::Bool(true)).unwrap();
    }
    tree
}

/// Moves the parts added by `RC_MOVE` up and down.
fn sway(engine: NonSend<EngineState>, time: Res<Time>, mut parts: Local<Option<Vec<InstanceId>>>) {
    let mut tree = engine.tree.borrow_mut();
    let parts = parts.get_or_insert_with(|| {
        let ws = tree.workspace();
        tree.children(ws).unwrap().iter().copied().filter(|p| tree.name(*p).unwrap() == "Mover").collect()
    });
    for part in parts {
        let Ok(PropertyValue::Vec3(mut at)) = tree.get(*part, Property::Position) else { continue };
        at.y = 5.0 + (time.elapsed_secs() * 2.0 + at.x).sin() * 3.0;
        tree.set(*part, Property::Position, PropertyValue::Vec3(at)).unwrap();
    }
}

/// The memory the process holds now, in MiB (the software renderer's
/// "graphics memory" is in it too).
fn resident_mib() -> f64 {
    let statm = std::fs::read_to_string("/proc/self/statm").unwrap_or_default();
    let pages: f64 = statm.split_whitespace().nth(1).and_then(|p| p.parse().ok()).unwrap_or(0.0);
    pages * 4096.0 / (1024.0 * 1024.0)
}

#[test]
#[ignore = "draws with the machine's graphics; run by hand"]
fn a_decorated_map_draws_cheaply() {
    let dir = std::env::temp_dir().join(format!("playlibre-render-cost-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let start = resident_mib();
    let tree = map(&dir);
    let before = resident_mib();
    let mut app = App::new();
    app.add_plugins(
        DefaultPlugins
            .build()
            .disable::<bevy::winit::WinitPlugin>()
            .disable::<bevy::audio::AudioPlugin>()
            .set(WindowPlugin { primary_window: None, exit_condition: ExitCondition::DontExit, ..default() }),
    )
    .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f64(
        1.0 / std::env::var("RC_FPS").ok().and_then(|v| v.parse().ok()).unwrap_or(60.0),
    )))
    .insert_non_send(EngineState::new(tree))
    // A fixed level, so slow frames here don't turn things off part way.
    .insert_resource(if std::env::var_os("RC_PHONE").is_some() {
        playlibre_engine::view::GraphicsQuality::new(
            false,
            std::env::var("RC_LEVEL").ok().and_then(|v| v.parse().ok()).unwrap_or(5),
        )
        .phone()
    } else {
        playlibre_engine::view::GraphicsQuality::new(
            false,
            std::env::var("RC_LEVEL").ok().and_then(|v| v.parse().ok()).unwrap_or(6),
        )
    })
    .add_plugins((EnginePlugin, RenderPlugin))
    .add_systems(Update, (aim_off_screen, sway));
    if std::env::var_os("RC_PASSES").is_some() {
        app.add_plugins(bevy::render::diagnostic::RenderDiagnosticsPlugin);
    }
    if std::env::var_os("RC_STAGES").is_some() {
        stages::add(&mut app);
    }
    app.finish();
    app.cleanup();

    let mut frames = Vec::new();
    let count: usize = std::env::var("RC_FRAMES").ok().and_then(|v| v.parse().ok()).unwrap_or(420);
    for i in 0..count {
        if i + 120 == count {
            stages::reset();
        }
        let t = Instant::now();
        app.update();
        frames.push(t.elapsed());
    }
    let settled = &frames[frames.len() - 120..];
    let mean = settled.iter().sum::<Duration>() / settled.len() as u32;
    let mut sorted = settled.to_vec();
    sorted.sort();
    let world = app.world();
    let materials = world.resource::<Assets<StandardMaterial>>().len();
    let meshes = world.resource::<Assets<Mesh>>().len();
    let images = world.resource::<Assets<Image>>();
    let picture_bytes: usize = images.iter().filter_map(|(_, i)| i.data.as_ref().map(Vec::len)).sum();
    let (parts, merged, clusters) = playlibre_engine::view::cluster_counts();
    let first: Duration = frames[..120].iter().sum();
    let sync = playlibre_engine::view::take_sync_seconds();
    println!(
        "render cost: settled frame {:.2} ms (95th {:.2} ms), first 120 frames {:.0} ms; \
         copying parts in {:.0} ms in all; \
         memory {:.0} MiB (map {:.0}, view +{:.0}); {materials} materials, {meshes} meshes, {} pictures \
         ({:.1} MiB of picture data kept in RAM); {parts} parts, {merged} merged into {clusters} clusters",
        mean.as_secs_f64() * 1e3,
        sorted[sorted.len() * 95 / 100].as_secs_f64() * 1e3,
        first.as_secs_f64() * 1e3,
        sync * 1e3,
        resident_mib(),
        before - start,
        resident_mib() - before,
        images.len(),
        picture_bytes as f64 / (1024.0 * 1024.0),
    );
    if std::env::var_os("RC_PASSES").is_some() {
        let store = app.world().resource::<bevy::diagnostic::DiagnosticsStore>();
        let mut passes: Vec<(String, f64)> = store
            .iter()
            .filter(|d| d.path().as_str().starts_with("render/"))
            .filter_map(|d| Some((d.path().as_str().to_owned(), d.average()?)))
            .collect();
        passes.sort_by(|a, b| b.1.total_cmp(&a.1));
        for (name, ms) in passes {
            println!("{ms:8.3} ms  {name}");
        }
    }
    if std::env::var_os("RC_STAGES").is_some() {
        stages::print();
    }
    // RC_SHOT=file.png saves what the view drew, to compare by eye.
    if let Some(path) = std::env::var_os("RC_SHOT") {
        let target = app.world().resource::<Target>().0.clone();
        app.world_mut()
            .spawn(bevy::render::view::screenshot::Screenshot::image(target))
            .observe(bevy::render::view::screenshot::save_to_disk(std::path::PathBuf::from(path)));
        for _ in 0..10 {
            app.update();
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// The picture the view draws into.
#[derive(Resource)]
struct Target(Handle<Image>);

/// Points the view's camera at a picture instead of a window, over the
/// middle of the map.
fn aim_off_screen(
    mut commands: Commands,
    mut images: ResMut<Assets<Image>>,
    mut cameras: Query<(Entity, &mut Transform), With<CameraRig>>,
    mut done: Local<bool>,
    time: Res<Time>,
) {
    let walk = if std::env::var_os("RC_WALK").is_some() { time.elapsed_secs() * 16.0 } else { 0.0 };
    for (entity, mut transform) in &mut cameras {
        *transform = Transform::from_xyz(-60.0 + walk, 40.0, -60.0)
            .looking_at(Vec3::new(120.0 + walk, 0.0, 120.0), Vec3::Y);
        if std::env::var_os("RC_TURN").is_some() {
            transform.rotate_y((time.elapsed_secs() * 1.5).sin() * 0.8);
        }
        if !*done {
            let (w, h) = std::env::var("RC_SIZE")
                .ok()
                .and_then(|v| v.split_once('x').and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?))))
                .unwrap_or((480, 270));
            let image = images.add(Image::new_target_texture(w, h, TextureFormat::Rgba8UnormSrgb, None));
            commands.entity(entity).insert(RenderTarget::Image(image.clone().into()));
            commands.insert_resource(Target(image));
            *done = true;
        }
    }
}

mod stages {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    use bevy::prelude::*;
    use bevy::render::{Render, RenderApp, RenderSystems as S};

    const NAMES: [&str; 12] = [
        "main",
        "extract",
        "extract commands",
        "prepare meshes",
        "views",
        "specialize",
        "prepare views",
        "queue",
        "sort",
        "prepare",
        "render",
        "cleanup",
    ];

    struct Times {
        last: Option<Instant>,
        frames: usize,
        sums: [Duration; 12],
    }

    static TIMES: Mutex<Times> = Mutex::new(Times { last: None, frames: 0, sums: [Duration::ZERO; 12] });

    fn mark(i: usize) {
        let now = Instant::now();
        let mut t = TIMES.lock().unwrap();
        if let Some(last) = t.last
            && i > 0
        {
            t.sums[i + 1] += now - last;
        }
        t.last = Some(now);
    }

    static MAIN: Mutex<Option<Instant>> = Mutex::new(None);

    pub fn add(app: &mut App) {
        app.add_systems(First, || *MAIN.lock().unwrap() = Some(Instant::now()));
        app.add_systems(Last, || {
            if let Some(t) = MAIN.lock().unwrap().take() {
                TIMES.lock().unwrap().sums[0] += t.elapsed();
            }
        });
        let render = app.sub_app_mut(RenderApp);
        let mut extract = render.take_extract().unwrap();
        render.set_extract(move |main, sub| {
            let t = Instant::now();
            extract(main, sub);
            let mut times = TIMES.lock().unwrap();
            times.sums[1] += t.elapsed();
            times.frames += 1;
        });
        let sets = [
            S::ExtractCommands,
            S::PrepareMeshes,
            S::CreateViews,
            S::Specialize,
            S::PrepareViews,
            S::Queue,
            S::PhaseSort,
            S::Prepare,
            S::Render,
            S::Cleanup,
        ];
        render.add_systems(Render, (|| mark(0)).before(S::ExtractCommands));
        for (i, set) in sets.iter().enumerate() {
            let next = sets.get(i + 1).cloned().unwrap_or(S::PostCleanup);
            render.add_systems(Render, (move || mark(i + 1)).after(set.clone()).before(next));
        }
    }

    pub fn reset() {
        let mut t = TIMES.lock().unwrap();
        t.frames = 0;
        t.sums = [Duration::ZERO; 12];
    }

    pub fn print() {
        let mut t = TIMES.lock().unwrap();
        let n = t.frames.max(1) as u32;
        for (name, sum) in NAMES.iter().zip(t.sums) {
            println!("{:8.3} ms  {name}", (sum / n).as_secs_f64() * 1e3);
        }
        t.frames = 0;
    }
}
