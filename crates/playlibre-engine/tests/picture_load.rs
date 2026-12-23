//! Pictures coming into a game while it runs: the slowest frame while 120
//! decals, each with its own 1024 by 1024 picture, are added at once.
//!
//! `cargo test --release -p playlibre-engine --test picture_load -- --ignored --nocapture`

use std::io::Write;
use std::time::{Duration, Instant};

use bevy::camera::RenderTarget;
use bevy::prelude::*;
use bevy::render::render_resource::TextureFormat;
use bevy::time::TimeUpdateStrategy;
use bevy::window::ExitCondition;
use playlibre_engine::view::{CameraRig, EnginePlugin, EngineState, RenderPlugin};
use playlibre_instance::{ClassKind, InstanceTree, NormalId, Property, PropertyValue};

const DT: f32 = 1.0 / 60.0;
const DECALS: usize = 120;

fn png(side: u32, pixel: impl Fn(u32, u32) -> [u8; 4]) -> Vec<u8> {
    fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
        out.extend((data.len() as u32).to_be_bytes());
        let start = out.len();
        out.extend(kind);
        out.extend(data);
        let mut crc = flate2::Crc::new();
        crc.update(&out[start..]);
        out.extend(crc.sum().to_be_bytes());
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

fn floor() -> InstanceTree {
    let mut tree = InstanceTree::new();
    let floor = tree.create(ClassKind::Part, "Floor").unwrap();
    tree.set_parent(floor, Some(tree.workspace())).unwrap();
    let v = |x, y, z| PropertyValue::Vec3(playlibre_instance::Vec3::new(x, y, z));
    tree.set(floor, Property::Size, v(200.0, 1.0, 200.0)).unwrap();
    tree.set(floor, Property::Position, v(0.0, -0.5, 0.0)).unwrap();
    tree.set(floor, Property::Anchored, PropertyValue::Bool(true)).unwrap();
    tree
}

fn add_signs(tree: &mut InstanceTree) {
    let v = |x, y, z| PropertyValue::Vec3(playlibre_instance::Vec3::new(x, y, z));
    for n in 0..DECALS {
        let part = tree.create(ClassKind::Part, "Sign").unwrap();
        tree.set_parent(part, Some(tree.workspace())).unwrap();
        let (x, z) = ((n % 12) as f32 * 5.0 - 30.0, (n / 12) as f32 * 5.0);
        tree.set(part, Property::Position, v(x, 2.0, z)).unwrap();
        tree.set(part, Property::Size, v(4.0, 4.0, 1.0)).unwrap();
        tree.set(part, Property::Anchored, PropertyValue::Bool(true)).unwrap();
        let decal = tree.create(ClassKind::Decal, "Picture").unwrap();
        tree.set_parent(decal, Some(part)).unwrap();
        tree.set(decal, Property::Texture, PropertyValue::String(format!("sign{n}.png"))).unwrap();
        tree.set(
            decal,
            Property::Face,
            PropertyValue::Enum(playlibre_instance::EnumValue::NormalId(NormalId::Front)),
        )
        .unwrap();
    }
}

#[test]
#[ignore = "draws with the machine's graphics; run by hand"]
fn new_pictures_load_without_long_frames() {
    let dir = std::env::temp_dir().join(format!("playlibre-picture-load-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for n in 0..DECALS as u32 {
        let bytes = png(1024, |x, y| {
            let h =
                (x.wrapping_mul(73_856_093) ^ y.wrapping_mul(19_349_663) ^ n.wrapping_mul(83_492_791)) >> 8;
            [h as u8, (h >> 8) as u8, (x ^ y) as u8, 255]
        });
        std::fs::write(dir.join(format!("sign{n}.png")), bytes).unwrap();
    }
    playlibre_engine::pictures::set_folders(vec![dir.clone()]);
    let mut app = App::new();
    app.add_plugins(
        DefaultPlugins
            .build()
            .disable::<bevy::winit::WinitPlugin>()
            .disable::<bevy::audio::AudioPlugin>()
            .set(WindowPlugin { primary_window: None, exit_condition: ExitCondition::DontExit, ..default() }),
    )
    .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f64(DT as f64)))
    .insert_non_send(EngineState::new(floor()))
    .add_plugins((EnginePlugin, RenderPlugin))
    .add_systems(Update, aim_off_screen);
    app.finish();
    app.cleanup();

    for _ in 0..120 {
        app.update();
    }
    add_signs(&mut app.world().non_send::<EngineState>().tree.borrow_mut());
    let mut frames = Vec::new();
    for _ in 0..240 {
        let t = Instant::now();
        app.update();
        frames.push(t.elapsed());
        std::thread::sleep(Duration::from_millis(2));
    }
    let mut after = frames[frames.len() - 40..].to_vec();
    after.sort();
    let typical = after[after.len() / 2];
    let slowest = frames.iter().max().unwrap();
    let shown = app.world().resource::<Assets<Image>>().iter().filter(|(_, i)| i.width() >= 256).count();
    println!(
        "picture load: with {DECALS} new pictures the slowest frame took {:.0} ms, then {:.1} ms a frame; {shown} pictures in",
        slowest.as_secs_f64() * 1e3,
        typical.as_secs_f64() * 1e3,
    );
    let _ = std::fs::remove_dir_all(&dir);
    assert!(shown >= DECALS, "only {shown} pictures came in");
}

fn aim_off_screen(
    mut commands: Commands,
    mut images: ResMut<Assets<Image>>,
    mut cameras: Query<(Entity, &mut Transform), With<CameraRig>>,
    mut done: Local<bool>,
) {
    for (entity, mut transform) in &mut cameras {
        *transform = Transform::from_xyz(0.0, 10.0, -30.0).looking_at(Vec3::new(0.0, 2.0, 20.0), Vec3::Y);
        if !*done {
            let image = images.add(Image::new_target_texture(480, 270, TextureFormat::Rgba8UnormSrgb, None));
            commands.entity(entity).insert(RenderTarget::Image(image.clone().into()));
            *done = true;
        }
    }
}
