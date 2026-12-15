//! A game's own sky on screen: skybox pictures, a sun picture and clouds,
//! drawn off screen (a software renderer works), saved as pictures.
//!
//! `SKY_SHOTS=/some/folder cargo test -p playlibre-engine --test sky_view -- --ignored`
//! (empty the folder first: a picture already there counts as taken).

use std::io::Write;
use std::time::Duration;

use bevy::camera::RenderTarget;
use bevy::prelude::*;
use bevy::render::render_resource::TextureFormat;
use bevy::time::TimeUpdateStrategy;
use bevy::window::ExitCondition;
use playlibre_engine::view::{CameraRig, EnginePlugin, EngineState, RenderPlugin};
use playlibre_instance::{ClassKind, Color3, InstanceTree, Property, PropertyValue};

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

fn smooth(from: f32, to: f32, x: f32) -> f32 {
    let t = ((x - from) / (to - from)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// A sunset sky looking along `dir`: deep purple overhead, orange at the
/// horizon, and a ring of dark hills.
fn sunset(dir: Vec3) -> [u8; 4] {
    let top = Vec3::new(0.12, 0.08, 0.32);
    let low = Vec3::new(0.98, 0.5, 0.25);
    let hill = Vec3::new(0.16, 0.1, 0.2);
    let angle = dir.z.atan2(dir.x);
    let ridge = 0.05 + 0.035 * ((angle * 5.0).sin() * 0.6 + (angle * 13.0 + 1.0).sin() * 0.4);
    let c = if dir.y < ridge {
        hill * (0.6 + 0.4 * smooth(-0.3, ridge, dir.y))
    } else {
        low.lerp(top, smooth(0.0, 0.7, dir.y))
    };
    [(c.x * 255.0) as u8, (c.y * 255.0) as u8, (c.z * 255.0) as u8, 255]
}

/// One side of a skybox made from `sky`, laid out as the engine folds them.
fn side(toward: Vec3, up: Vec3) -> Vec<u8> {
    let n = 256;
    let right = toward.cross(up);
    png(n, move |x, y| {
        let a = (x as f32 + 0.5) / n as f32 * 2.0 - 1.0;
        let b = 1.0 - (y as f32 + 0.5) / n as f32 * 2.0;
        sunset((toward + right * a + up * b).normalize())
    })
}

fn world(dir: &std::path::Path, clock: f64) -> InstanceTree {
    let file = |name: &str, bytes: Vec<u8>| std::fs::write(dir.join(name), bytes).unwrap();
    // The same layout as the engine's (see `sky_pictures::FACES`).
    for (f, toward, up) in [
        ("ft", Vec3::NEG_Z, Vec3::Y),
        ("lf", Vec3::X, Vec3::Y),
        ("bk", Vec3::Z, Vec3::Y),
        ("rt", Vec3::NEG_X, Vec3::Y),
        ("up", Vec3::Y, Vec3::X),
        ("dn", Vec3::NEG_Y, Vec3::NEG_X),
    ] {
        file(&format!("{f}.png"), side(toward, up));
    }
    // A ringed planet as the "sun", on black (added onto the sky).
    file(
        "planet.png",
        png(128, |x, y| {
            let (u, v) = (x as f32 / 64.0 - 1.0, y as f32 / 64.0 - 1.0);
            let r = (u * u + v * v).sqrt();
            let ring = ((u * 0.95 + v * 0.3).powi(2) / 0.9 + ((v - u * 0.3) * 4.0).powi(2)).sqrt();
            if r < 0.45 {
                let t = (v + 0.5).clamp(0.0, 1.0);
                [(230.0 - 80.0 * t) as u8, (190.0 - 90.0 * t) as u8, (130.0 - 55.0 * t) as u8, 255]
            } else if (0.75..0.95).contains(&ring) {
                [200, 190, 170, 255]
            } else {
                [0, 0, 0, 255]
            }
        }),
    );
    playlibre_engine::pictures::set_folders(vec![dir.to_path_buf()]);

    let mut tree = InstanceTree::new();
    let ws = tree.workspace();
    let v = |x, y, z| PropertyValue::Vec3(playlibre_instance::Vec3::new(x, y, z));
    let floor = tree.create(ClassKind::Part, "Baseplate").unwrap();
    tree.set_parent(floor, Some(ws)).unwrap();
    tree.set(floor, Property::Size, v(512.0, 1.0, 512.0)).unwrap();
    tree.set(floor, Property::Position, v(0.0, -0.5, 0.0)).unwrap();
    tree.set(floor, Property::Anchored, PropertyValue::Bool(true)).unwrap();
    tree.set(floor, Property::Color, PropertyValue::Color3(Color3::from_rgb8(91, 154, 76))).unwrap();
    for i in 0..5 {
        let tower = tree.create(ClassKind::Part, "Tower").unwrap();
        tree.set_parent(tower, Some(ws)).unwrap();
        let h = 10.0 + i as f32 * 6.0;
        tree.set(tower, Property::Size, v(6.0, h, 6.0)).unwrap();
        tree.set(tower, Property::Position, v(-30.0 + i as f32 * 15.0, h / 2.0, -50.0 - i as f32 * 4.0))
            .unwrap();
        tree.set(tower, Property::Anchored, PropertyValue::Bool(true)).unwrap();
    }
    let lighting = tree.service(ClassKind::Lighting).unwrap();
    tree.set(lighting, Property::ClockTime, PropertyValue::Number(clock)).unwrap();
    let sky = tree.create(ClassKind::Sky, "Sky").unwrap();
    tree.set_parent(sky, Some(lighting)).unwrap();
    let text = |s: &str| Some(PropertyValue::String(s.into()));
    let skip = |what: &str| std::env::var("SKY_SKIP").is_ok_and(|s| s.contains(what));
    for (name, f) in [
        ("SkyboxFt", "ft"),
        ("SkyboxLf", "lf"),
        ("SkyboxBk", "bk"),
        ("SkyboxRt", "rt"),
        ("SkyboxUp", "up"),
        ("SkyboxDn", "dn"),
    ] {
        if skip("box") {
            break;
        }
        tree.set_extra(sky, name, text(&format!("{f}.png"))).unwrap();
    }
    tree.set_extra(sky, "SunTextureId", text("planet.png")).unwrap();
    tree.set(sky, Property::SunAngularSize, PropertyValue::Number(18.0)).unwrap();
    if skip("clouds") {
        return tree;
    }
    let terrain = tree.terrain_or_make().unwrap();
    let clouds = tree.create(ClassKind::Clouds, "Clouds").unwrap();
    tree.set_parent(clouds, Some(terrain)).unwrap();
    tree.set(clouds, Property::Cover, PropertyValue::Number(0.4)).unwrap();
    tree
}

#[derive(Resource)]
struct Target(Handle<Image>);

#[derive(Resource)]
struct Aim(Vec3, Vec3);

fn aim_off_screen(
    mut commands: Commands,
    aim: Res<Aim>,
    mut images: ResMut<Assets<Image>>,
    mut cameras: Query<(Entity, &mut Transform, &mut GlobalTransform), With<CameraRig>>,
    mut done: Local<bool>,
) {
    for (entity, mut transform, mut global) in &mut cameras {
        *transform = Transform::from_translation(aim.0).looking_at(aim.1, Vec3::Y);
        *global = GlobalTransform::from(*transform);
        if !*done {
            let image = images.add(Image::new_target_texture(640, 360, TextureFormat::Rgba8UnormSrgb, None));
            commands.entity(entity).insert(RenderTarget::Image(image.clone().into()));
            commands.insert_resource(Target(image));
            *done = true;
        }
    }
}

#[test]
#[ignore = "draws with the machine's graphics; run by hand"]
fn a_games_own_sky_is_drawn() {
    let Some(out) = std::env::var_os("SKY_SHOTS").map(std::path::PathBuf::from) else { return };
    std::fs::create_dir_all(&out).unwrap();
    let dir = std::env::temp_dir().join(format!("playlibre-sky-view-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // Late afternoon looking at the sun's side, then straight up.
    let clock: f64 = std::env::var("SKY_CLOCK").ok().and_then(|c| c.parse().ok()).unwrap_or(16.5);
    let shots = [
        ("ahead", Vec3::new(0.0, 8.0, 40.0), Vec3::new(0.0, 30.0, -100.0)),
        ("west", Vec3::new(0.0, 8.0, 0.0), Vec3::new(-100.0, 25.0, 0.0)),
    ];
    for (name, eye, at) in shots {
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
        .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f64(1.0 / 60.0)))
        .insert_resource(Aim(eye, at))
        .insert_non_send(EngineState::new(world(&dir, clock)))
        // SKY_LEVEL picks a graphics level (1 draws no clouds).
        .insert_resource(playlibre_engine::view::GraphicsQuality::new(
            false,
            std::env::var("SKY_LEVEL").ok().and_then(|l| l.parse().ok()).unwrap_or(6),
        ))
        .add_plugins((EnginePlugin, RenderPlugin))
        // Last, after the engine's own camera has moved for the frame.
        .add_systems(Last, aim_off_screen);
        app.finish();
        app.cleanup();
        for _ in 0..std::env::var("SKY_FRAMES").ok().and_then(|f| f.parse().ok()).unwrap_or(240) {
            app.update();
            std::thread::sleep(Duration::from_millis(10));
        }
        let target = app.world().resource::<Target>().0.clone();
        app.world_mut()
            .spawn(bevy::render::view::screenshot::Screenshot::image(target))
            .observe(bevy::render::view::screenshot::save_to_disk(out.join(format!("{name}.png"))));
        let shot = out.join(format!("{name}.png"));
        for _ in 0..200 {
            app.update();
            std::thread::sleep(Duration::from_millis(10));
            if shot.exists() {
                break;
            }
        }
        assert!(shot.exists(), "no picture saved");
    }
    let _ = std::fs::remove_dir_all(&dir);
}
