//! Classic clothes drawn on bodies: a shirt, pants and T-shirt picture,
//! each cut from its template onto the torso, arms and legs.

use std::time::Duration;

use bevy::asset::RenderAssetUsages;
use bevy::camera::RenderTarget;
use bevy::prelude::*;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};
use bevy::time::TimeUpdateStrategy;
use bevy::window::ExitCondition;
use playlibre_engine::character::{Character, Look, Pose};
use playlibre_engine::view::{CameraRig, EnginePlugin, EngineState, RenderPlugin};

use playlibre_instance::{ClassKind, InstanceTree, Property, PropertyValue};

/// A test template: every piece of the usual layout filled with its own
/// colour (and a white stripe down the front pieces), the rest see-through.
fn template(path: &std::path::Path, pants: bool) {
    let (w, h) = (585u32, 559u32);
    let mut pixels = vec![0u8; (w * h * 4) as usize];
    let mut fill = |x: u32, y: u32, bw: u32, bh: u32, c: [u8; 3], stripe: bool| {
        for yy in y..y + bh {
            for xx in x..x + bw {
                let i = ((yy * w + xx) * 4) as usize;
                let white = stripe && (xx - x) * 8 / bw == 3;
                let c = if white { [255, 255, 255] } else { c };
                pixels[i..i + 4].copy_from_slice(&[c[0], c[1], c[2], 255]);
            }
        }
    };
    let (front, side, back, top) = if pants {
        ([40, 70, 160], [30, 50, 120], [20, 40, 100], [60, 60, 60])
    } else {
        ([200, 40, 40], [230, 130, 30], [40, 150, 60], [230, 200, 60])
    };
    if pants {
        // Only a belt on the torso.
        fill(231, 170, 128, 32, [70, 45, 25], false);
    } else {
        fill(231, 74, 128, 128, front, true);
        fill(427, 74, 128, 128, back, false);
        fill(165, 74, 64, 128, side, false);
        fill(361, 74, 64, 128, side, false);
        fill(231, 8, 128, 64, top, false);
        fill(231, 204, 128, 64, top, false);
    }
    for (f, l, b, r) in [(217, 19, 85, 151), (308, 374, 440, 506)] {
        fill(f, 355, 64, 128, front, true);
        fill(l, 355, 64, 128, side, false);
        fill(b, 355, 64, 128, back, false);
        fill(r, 355, 64, 128, side, false);
        fill(f, 289, 64, 64, top, false);
        fill(f, 485, 64, 64, top, false);
    }
    let image = Image::new(
        Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        TextureDimension::D2,
        pixels,
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::all(),
    );
    image.try_into_dynamic().unwrap().save(path).unwrap();
}

fn graphic(path: &std::path::Path) {
    let (w, h) = (64u32, 64u32);
    let mut pixels = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let (dx, dy) = (x as f32 - 31.5, y as f32 - 31.5);
            if (dx * dx + dy * dy).sqrt() < 20.0 {
                let i = ((y * w + x) * 4) as usize;
                pixels[i..i + 4].copy_from_slice(&[250, 220, 40, 255]);
            }
        }
    }
    let image = Image::new(
        Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        TextureDimension::D2,
        pixels,
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::all(),
    );
    image.try_into_dynamic().unwrap().save(path).unwrap();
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

fn place(tree: &mut InstanceTree, c: &Character, x: f32, swing: f32) {
    let v = |x, y, z| PropertyValue::Vec3(playlibre_instance::Vec3::new(x, y, z));
    tree.set(c.root, Property::Position, v(x, 3.0, 0.0)).unwrap();
    tree.set(c.root, Property::Anchored, PropertyValue::Bool(true)).unwrap();
    c.pose(tree, Pose { swing, ..Pose::default() });
}

#[derive(Resource)]
struct Target(Handle<Image>);

#[derive(Resource)]
struct Eye(Vec3);

fn aim_off_screen(
    mut commands: Commands,
    mut images: ResMut<Assets<Image>>,
    eye: Res<Eye>,
    mut cameras: Query<(Entity, &mut Transform, &mut CameraRig)>,
    mut done: Local<bool>,
) {
    for (entity, mut transform, mut rig) in &mut cameras {
        *transform = Transform::from_translation(eye.0).looking_at(Vec3::new(0.0, 2.8, 0.0), Vec3::Y);
        let (yaw, pitch, _) = transform.rotation.to_euler(EulerRot::YXZ);
        rig.yaw = yaw;
        rig.pitch = pitch;
        if !*done {
            let image = images.add(Image::new_target_texture(800, 450, TextureFormat::Rgba8UnormSrgb, None));
            commands.entity(entity).insert(RenderTarget::Image(image.clone().into()));
            commands.insert_resource(Target(image));
            *done = true;
        }
    }
}

/// Renders two characters, the right one dressed, to OUTFIT_SHOT (and
/// OUTFIT_SHOT with "-back" for the view from behind).
#[test]
#[ignore = "draws with the machine's graphics; run by hand"]
fn classic_clothes_draw_on_the_body() {
    let dir = std::env::temp_dir().join(format!("playlibre-outfit-view-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    template(&dir.join("shirt.png"), false);
    template(&dir.join("pants.png"), true);
    graphic(&dir.join("sun.png"));
    playlibre_engine::pictures::set_folders(vec![dir.clone()]);
    let dressed = std::env::var_os("OUTFIT_BEFORE").is_none();
    for (eye, suffix) in [(Vec3::new(0.0, 4.0, -13.0), ""), (Vec3::new(5.0, 6.5, 11.0), "-back")] {
        let mut tree = InstanceTree::new();
        let ws = tree.workspace();
        let floor = tree.create(ClassKind::Part, "Floor").unwrap();
        tree.set_parent(floor, Some(ws)).unwrap();
        let v = |x, y, z| PropertyValue::Vec3(playlibre_instance::Vec3::new(x, y, z));
        tree.set(floor, Property::Size, v(60.0, 1.0, 60.0)).unwrap();
        tree.set(floor, Property::Position, v(0.0, -0.5, 0.0)).unwrap();
        tree.set(floor, Property::Anchored, PropertyValue::Bool(true)).unwrap();
        let plain = Character::spawn_wearing(&mut tree, "Noob", None, Look::for_player(1));
        place(&mut tree, &plain, -3.0, 0.5);
        let worn = Character::spawn_wearing(&mut tree, "Builder", None, Look::for_player(1));
        tree.set(worn.humanoid, Property::Health, PropertyValue::Number(35.0)).unwrap();
        place(&mut tree, &worn, 3.0, 0.5);
        if dressed {
            dress(&mut tree, &worn);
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
        .insert_resource(Eye(eye))
        .insert_non_send(EngineState::new(tree))
        .add_plugins((EnginePlugin, RenderPlugin))
        .add_systems(Update, aim_off_screen);
        app.finish();
        app.cleanup();
        for _ in 0..300 {
            app.update();
            std::thread::sleep(Duration::from_millis(10));
        }
        if dressed {
            let widths: Vec<u32> =
                app.world().resource::<Assets<Image>>().iter().map(|(_, i)| i.width()).collect();
            assert!(widths.contains(&585) && !widths.contains(&292), "clothes are drawn at half size");
        }
        if let Some(path) = std::env::var_os("OUTFIT_SHOT") {
            let base = path.to_string_lossy().to_string();
            let path = std::path::PathBuf::from(format!("{base}{suffix}.png"));
            let target = app.world().resource::<Target>().0.clone();
            app.world_mut()
                .spawn(bevy::render::view::screenshot::Screenshot::image(target))
                .observe(bevy::render::view::screenshot::save_to_disk(path));
            for _ in 0..10 {
                app.update();
            }
            // Where the name and health labels go on this picture, for
            // laying the app's labels over it.
            let world = app.world_mut();
            let e = {
                let mut cams = world.query::<(&Camera, &GlobalTransform)>();
                cams.iter(world).next().unwrap().1.translation()
            };
            let labels = {
                let engine = world.non_send::<EngineState>();
                let tree = engine.tree.borrow();
                playlibre_engine::labels::labels(
                    &tree,
                    playlibre_instance::Vec3::new(e.x, e.y, e.z),
                    None,
                    None,
                )
            };
            let mut cams = world.query::<(&Camera, &GlobalTransform)>();
            let (cam, gt) = cams.iter(world).next().unwrap();
            let mut lines = String::new();
            for l in labels {
                if let Ok(p) = cam.world_to_viewport(gt, Vec3::new(l.at.x, l.at.y, l.at.z)) {
                    lines += &format!(
                        "{} {} {} {}\n",
                        p.x,
                        p.y,
                        l.health.unwrap_or(-1.0),
                        l.name.unwrap_or_default()
                    );
                }
            }
            std::fs::write(format!("{}{suffix}.labels", base), lines).unwrap();
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}
