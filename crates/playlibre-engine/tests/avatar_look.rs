//! `AVATAR_SHOT=look cargo test --release -p playlibre-engine --test avatar_look -- --ignored --nocapture`

use std::time::Duration;

use bevy::asset::RenderAssetUsages;
use bevy::camera::RenderTarget;
use bevy::prelude::*;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};
use bevy::time::TimeUpdateStrategy;
use bevy::window::ExitCondition;
use playlibre_engine::character::{Character, Hat, Look, Pose};
use playlibre_engine::view::{CameraRig, EnginePlugin, EngineState, RenderPlugin};
use playlibre_instance::{ClassKind, Color3, InstanceTree, Property, PropertyValue};

fn save(path: &std::path::Path, w: u32, h: u32, pixels: Vec<u8>) {
    let image = Image::new(
        Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        TextureDimension::D2,
        pixels,
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::all(),
    );
    image.try_into_dynamic().unwrap().save(path).unwrap();
}

fn template(path: &std::path::Path, pants: bool) {
    let (w, h) = (585u32, 559u32);
    let mut px = vec![0u8; (w * h * 4) as usize];
    let mut fill = |x0: u32, y0: u32, bw: u32, bh: u32, shade: &dyn Fn(u32, u32) -> [u8; 3]| {
        for y in y0..y0 + bh {
            for x in x0..x0 + bw {
                let i = ((y * w + x) * 4) as usize;
                let c = shade(x - x0, y - y0);
                px[i..i + 4].copy_from_slice(&[c[0], c[1], c[2], 255]);
            }
        }
    };
    let cloth = if pants { [45, 60, 110] } else { [190, 50, 45] };
    let plain = move |x: u32, y: u32| {
        let n = ((x * 7 + y * 13) % 5) as u8;
        [cloth[0] + n, cloth[1] + n, cloth[2] + n]
    };
    let seam = move |x: u32, y: u32| {
        if x < 3 || x + 3 >= 64 { [cloth[0] / 2, cloth[1] / 2, cloth[2] / 2] } else { plain(x, y) }
    };
    if pants {
        fill(231, 170, 128, 32, &|_, y| if (12..20).contains(&y) { [60, 40, 25] } else { [50, 30, 20] });
    } else {
        fill(231, 74, 128, 128, &|x, y| {
            if x.abs_diff(64) <= 1 && y > 20 {
                [240, 240, 240]
            } else if y < 14 && x.abs_diff(64) < 30 - y {
                [235, 235, 235]
            } else {
                plain(x, y)
            }
        });
        fill(427, 74, 128, 128, &plain);
        fill(165, 74, 64, 128, &plain);
        fill(361, 74, 64, 128, &plain);
        fill(231, 8, 128, 64, &plain);
        fill(231, 204, 128, 64, &plain);
    }
    for (f, l, b, r) in [(217, 19, 85, 151), (308, 374, 440, 506)] {
        let cuff = move |x: u32, y: u32| {
            if y >= 112 { [cloth[0] / 2 + 40, cloth[1] / 2 + 40, cloth[2] / 2 + 40] } else { seam(x, y) }
        };
        for x in [f, l, b, r] {
            fill(x, 355, 64, 128, &cuff);
        }
        fill(f, 289, 64, 64, &plain);
        fill(f, 485, 64, 64, &plain);
    }
    save(path, w, h, px);
}

fn graphic(path: &std::path::Path) {
    let (w, h) = (128u32, 128u32);
    let mut px = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let (dx, dy) = (x as f32 - 63.5, y as f32 - 63.5);
            let r = (dx * dx + dy * dy).sqrt();
            let i = ((y * w + x) * 4) as usize;
            if r < 30.0 {
                px[i..i + 4].copy_from_slice(&[250, 210, 40, 255]);
            } else if r < 34.0 {
                px[i..i + 4].copy_from_slice(&[120, 60, 20, 255]);
            }
        }
    }
    save(path, w, h, px);
}

fn dress(tree: &mut InstanceTree, c: &Character) {
    for (class, key, file) in
        [(ClassKind::Shirt, "ShirtTemplate", "shirt.png"), (ClassKind::Pants, "PantsTemplate", "pants.png")]
    {
        let id = tree.create(class, "Clothes").unwrap();
        tree.set_parent(id, Some(c.model)).unwrap();
        tree.set_extra(id, key, Some(PropertyValue::String(file.into()))).unwrap();
    }
    let tshirt = tree.create(ClassKind::Other, "Shirt Graphic").unwrap();
    tree.set(tshirt, Property::OtherClass, PropertyValue::String("ShirtGraphic".into())).unwrap();
    tree.set_parent(tshirt, Some(c.model)).unwrap();
    tree.set_extra(tshirt, "Graphic", Some(PropertyValue::String("sun.png".into()))).unwrap();
}

#[derive(Resource)]
struct Target(Handle<Image>);

#[derive(Resource)]
struct Eye(Vec3, Vec3);

fn aim(
    mut commands: Commands,
    mut images: ResMut<Assets<Image>>,
    eye: Res<Eye>,
    mut cameras: Query<(Entity, &mut Transform, &mut CameraRig)>,
    mut done: Local<bool>,
) {
    for (entity, mut transform, mut rig) in &mut cameras {
        *transform = Transform::from_translation(eye.0).looking_at(eye.1, Vec3::Y);
        let (yaw, pitch, _) = transform.rotation.to_euler(EulerRot::YXZ);
        rig.yaw = yaw;
        rig.pitch = pitch;
        if !*done {
            let image = images.add(Image::new_target_texture(1280, 720, TextureFormat::Rgba8UnormSrgb, None));
            commands.entity(entity).insert(RenderTarget::Image(image.clone().into()));
            commands.insert_resource(Target(image));
            *done = true;
        }
    }
}

#[test]
#[ignore = "draws with the machine's graphics; run by hand"]
fn avatars_look_right() {
    let dir = std::env::temp_dir().join(format!("playlibre-avatar-look-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    template(&dir.join("shirt.png"), false);
    template(&dir.join("pants.png"), true);
    graphic(&dir.join("sun.png"));
    playlibre_engine::pictures::set_folders(vec![dir.clone()]);
    let shots = [
        ("", Vec3::new(2.5, 4.2, -9.5), Vec3::new(0.0, 2.6, 0.0)),
        ("-near", Vec3::new(1.2, 4.6, -4.2), Vec3::new(1.5, 4.0, 0.0)),
        ("-back", Vec3::new(-3.0, 5.5, 9.0), Vec3::new(0.0, 2.6, 0.0)),
    ];
    for (suffix, eye, at) in shots {
        let mut tree = InstanceTree::new();
        let ws = tree.workspace();
        let floor = tree.create(ClassKind::Part, "Floor").unwrap();
        tree.set_parent(floor, Some(ws)).unwrap();
        let v = |x, y, z| PropertyValue::Vec3(playlibre_instance::Vec3::new(x, y, z));
        tree.set(floor, Property::Size, v(80.0, 1.0, 80.0)).unwrap();
        tree.set(floor, Property::Position, v(0.0, -0.5, 0.0)).unwrap();
        tree.set(floor, Property::Anchored, PropertyValue::Bool(true)).unwrap();
        let gold = Color3::from_rgb8(240, 200, 60);
        let looks = [
            Look { hat: Hat::TallHat, ..Look::for_player(1) },
            Look { hat: Hat::Crown, hat_color: gold, ..Look::for_player(0) },
            Look::for_player(3),
            Look { hat: Hat::Antenna, hat_color: Color3::from_rgb8(90, 220, 255), ..Look::for_player(5) },
            Look { hat: Hat::Cap, hat_color: Color3::from_rgb8(70, 150, 230), ..Look::for_player(2) },
        ];
        for (i, look) in looks.into_iter().enumerate() {
            let x = (i as f32 - 2.0) * 3.4;
            let c = Character::spawn_wearing(&mut tree, &format!("Player{i}"), None, look);
            tree.set(c.root, Property::Position, v(x, 3.0, (i as f32 - 2.0).abs() * 0.8)).unwrap();
            tree.set(c.root, Property::Anchored, PropertyValue::Bool(true)).unwrap();
            c.pose(&mut tree, Pose { swing: if i % 2 == 0 { 0.35 } else { -0.25 }, ..Pose::default() });
            if i == 2 {
                dress(&mut tree, &c);
            }
        }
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
        .insert_resource(Eye(eye, at))
        .insert_non_send(EngineState::new(tree))
        .add_plugins((EnginePlugin, RenderPlugin))
        .add_systems(Update, aim);
        app.finish();
        app.cleanup();
        for _ in 0..240 {
            app.update();
            std::thread::sleep(Duration::from_millis(5));
        }
        let Some(path) = std::env::var_os("AVATAR_SHOT") else { continue };
        let path = std::path::PathBuf::from(format!("{}{suffix}.png", path.to_string_lossy()));
        let target = app.world().resource::<Target>().0.clone();
        app.world_mut()
            .spawn(bevy::render::view::screenshot::Screenshot::image(target))
            .observe(bevy::render::view::screenshot::save_to_disk(path));
        for _ in 0..10 {
            app.update();
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}
