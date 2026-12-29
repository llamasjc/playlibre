//! Rough copies far away and packed places on phones, drawn off screen
//! (a software renderer works): the same scene with places packed looks
//! as it does without, highlight included.
//!
//! `cargo test -p playlibre-engine --test phone_meshes -- --ignored`
//!
//! `PM_SHOT=view` also saves what each drew, as `view-full.png` and
//! `view-packed.png`.

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bevy::camera::RenderTarget;
use bevy::prelude::*;
use bevy::render::render_resource::TextureFormat;
use bevy::render::view::screenshot::{Screenshot, ScreenshotCaptured};
use bevy::time::TimeUpdateStrategy;
use bevy::window::ExitCondition;
use playlibre_engine::view::{
    CameraRig, EnginePlugin, EngineState, GraphicsQuality, RenderPlugin, SMALL_PLACES,
};
use playlibre_instance::{ClassKind, EnumValue, InstanceTree, Material, PartShape, Property, PropertyValue};

const SIZE: UVec2 = UVec2::new(480, 270);

fn ball_obj(rings: usize) -> String {
    let segments = rings * 2;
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

fn world(dir: &std::path::Path) -> InstanceTree {
    std::fs::write(dir.join("ball.obj"), ball_obj(32)).unwrap();
    playlibre_engine::pictures::set_folders(vec![dir.to_path_buf()]);
    let mut tree = InstanceTree::new();
    let ws = tree.workspace();
    let terrain = tree.terrain_or_make().unwrap();
    let mut cells = Vec::new();
    for x in -64..64 {
        for z in -64..64 {
            let h = (1.5 + (x as f32 * 0.1).sin() + (z as f32 * 0.13).cos()) as i32;
            for y in 0..h.max(1) {
                cells.push(((x, y, z), Some(Material::Grass)));
            }
        }
    }
    tree.edit_voxels(terrain, |v| v.set_cells(cells)).unwrap();
    let shape = |s| PropertyValue::Enum(EnumValue::Shape(s));
    let v = |x, y, z| PropertyValue::Vec3(playlibre_instance::Vec3::new(x, y, z));
    let part = |tree: &mut InstanceTree, name: &str, at: PropertyValue, size: PropertyValue| {
        let id = tree.create(ClassKind::Part, name).unwrap();
        tree.set_parent(id, Some(ws)).unwrap();
        tree.set(id, Property::Position, at).unwrap();
        tree.set(id, Property::Size, size).unwrap();
        tree.set(id, Property::Anchored, PropertyValue::Bool(true)).unwrap();
        id
    };
    for i in 0..6 {
        let z = i as f32 * 25.0;
        let ball = part(&mut tree, "Ball", v(-6.0, 12.0, z), v(4.0, 4.0, 4.0));
        tree.set(ball, Property::Shape, shape(PartShape::Ball)).unwrap();
        let pipe = part(&mut tree, "Pipe", v(0.0, 12.0, z), v(6.0, 3.0, 3.0));
        tree.set(pipe, Property::Shape, shape(PartShape::Cylinder)).unwrap();
        part(&mut tree, "Brick", v(6.0, 12.0, z), v(3.0, 3.0, 3.0));
        let model = part(&mut tree, "Model", v(12.0, 12.0, z), v(5.0, 5.0, 5.0));
        tree.set(model, Property::MeshId, PropertyValue::String("ball.obj".into())).unwrap();
        if i == 1 {
            let h = tree.create(ClassKind::Highlight, "Highlight").unwrap();
            tree.set_parent(h, Some(model)).unwrap();
        }
    }
    tree
}

#[derive(Resource)]
struct Target(Handle<Image>);

fn aim(
    mut commands: Commands,
    mut images: ResMut<Assets<Image>>,
    mut cameras: Query<(Entity, &mut Transform), With<CameraRig>>,
    mut done: Local<bool>,
) {
    for (entity, mut transform) in &mut cameras {
        *transform = Transform::from_xyz(3.0, 20.0, -20.0).looking_at(Vec3::new(3.0, 10.0, 40.0), Vec3::Y);
        if !*done {
            let image =
                images.add(Image::new_target_texture(SIZE.x, SIZE.y, TextureFormat::Rgba8UnormSrgb, None));
            commands.entity(entity).insert(RenderTarget::Image(image.clone().into()));
            commands.insert_resource(Target(image));
            *done = true;
        }
    }
}

fn draw(packed: bool, name: &str) -> Vec<u8> {
    SMALL_PLACES.store(packed, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("playlibre-phone-meshes-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut app = App::new();
    app.add_plugins(
        DefaultPlugins
            .build()
            .disable::<bevy::winit::WinitPlugin>()
            .disable::<bevy::audio::AudioPlugin>()
            .set(WindowPlugin { primary_window: None, exit_condition: ExitCondition::DontExit, ..default() }),
    )
    .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f64(1.0 / 60.0)))
    .insert_non_send(EngineState::new(world(&dir)))
    .insert_resource(GraphicsQuality::new(false, 6))
    .add_plugins((EnginePlugin, RenderPlugin))
    .add_systems(PostUpdate, aim.before(bevy::transform::TransformSystems::Propagate));
    app.finish();
    app.cleanup();
    for _ in 0..150 {
        app.update();
        std::thread::sleep(Duration::from_millis(2));
    }
    let shot: Arc<Mutex<Option<Vec<u8>>>> = Arc::default();
    let target = app.world().resource::<Target>().0.clone();
    let kept = shot.clone();
    let mut taking = app.world_mut().spawn(Screenshot::image(target.clone()));
    taking.observe(move |s: On<ScreenshotCaptured>| *kept.lock().unwrap() = s.image.data.clone());
    if let Some(path) = std::env::var_os("PM_SHOT") {
        let path = format!("{}-{name}.png", path.to_string_lossy());
        taking.observe(bevy::render::view::screenshot::save_to_disk(std::path::PathBuf::from(path)));
    }
    for _ in 0..10 {
        app.update();
    }
    let _ = std::fs::remove_dir_all(&dir);
    let shot = shot.lock().unwrap().take();
    shot.expect("drawn")
}

#[test]
#[ignore = "draws with the machine's graphics; run by hand"]
fn packed_places_draw_as_full_ones() {
    let full = draw(false, "full");
    let packed = draw(true, "packed");
    SMALL_PLACES.store(false, Ordering::Relaxed);
    let pixels = full.len() / 4;
    let off = full
        .chunks(4)
        .zip(packed.chunks(4))
        .filter(|(a, b)| a.iter().zip(b.iter()).any(|(x, y)| x.abs_diff(*y) > 24))
        .count();
    let lit = full.chunks(4).filter(|p| p[0] != p[1] || p[1] != p[2]).count();
    println!("{off} of {pixels} pixels differ, {lit} coloured");
    assert!(lit > pixels / 4, "the scene is drawn");
    assert!(off * 200 < pixels, "{off} of {pixels} pixels differ");
}
