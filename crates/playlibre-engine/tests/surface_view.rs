//! Surface appearances and material variants on screen: the 3D view drawn
//! off screen (a software renderer works) for a floor using a material
//! variant and a model with a surface appearance, checking each gets its
//! pictures on a material of its own, and that taking them away gives the
//! usual look back.
//!
//! `cargo test -p playlibre-engine --test surface_view -- --ignored`
//!
//! `SV_SHOT=view.png` also saves what the view drew.

use std::io::Write;
use std::time::Duration;

use bevy::camera::RenderTarget;
use bevy::prelude::*;
use bevy::render::render_resource::TextureFormat;
use bevy::time::TimeUpdateStrategy;
use bevy::window::ExitCondition;
use playlibre_engine::view::{CameraRig, EnginePlugin, EngineState, PartLink, PartSurface, RenderPlugin};
use playlibre_instance::{ClassKind, InstanceId, InstanceTree, Property, PropertyValue};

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

/// A ball as an .obj file, with picture positions.
fn ball_obj() -> String {
    let (rings, segments) = (16, 24);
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

fn kept(tree: &mut InstanceTree, class: &str, name: &str, parent: InstanceId) -> InstanceId {
    let id = tree.create(ClassKind::Other, name).unwrap();
    tree.set(id, Property::OtherClass, PropertyValue::String(class.into())).unwrap();
    tree.set_parent(id, Some(parent)).unwrap();
    id
}

fn world(dir: &std::path::Path) -> (InstanceTree, InstanceId, InstanceId) {
    let file = |name: &str, bytes: Vec<u8>| std::fs::write(dir.join(name), bytes).unwrap();
    // Checks for the floor, half see-through stripes for the ball.
    file(
        "checks.png",
        png(64, |x, y| if (x / 32 + y / 32) % 2 == 0 { [240, 240, 240, 255] } else { [40, 40, 40, 255] }),
    );
    file("bumps.png", png(64, |x, _| [128 + ((x % 16) as u8) * 6, 128, 255, 255]));
    file("rough.png", png(16, |_, _| [40, 40, 40, 255]));
    file("stripes.png", png(64, |x, _| if (x / 8) % 2 == 0 { [255, 255, 0, 255] } else { [0, 0, 0, 0] }));
    file("ball.obj", ball_obj().into_bytes());
    playlibre_engine::pictures::set_folders(vec![dir.to_path_buf()]);

    let mut tree = InstanceTree::new();
    let ws = tree.workspace();
    let v = |x, y, z| PropertyValue::Vec3(playlibre_instance::Vec3::new(x, y, z));
    let text = |s: &str| Some(PropertyValue::String(s.into()));
    let floor = tree.create(ClassKind::Part, "Floor").unwrap();
    tree.set_parent(floor, Some(ws)).unwrap();
    tree.set(floor, Property::Size, v(60.0, 1.0, 60.0)).unwrap();
    tree.set(floor, Property::Position, v(0.0, -0.5, 0.0)).unwrap();
    tree.set(floor, Property::Anchored, PropertyValue::Bool(true)).unwrap();
    tree.set_extra(floor, "MaterialVariant", text("Checks")).unwrap();

    let service = tree.service(ClassKind::MaterialService).unwrap();
    let variant = kept(&mut tree, "MaterialVariant", "Checks", service);
    tree.set_extra(variant, "ColorMap", text("checks.png")).unwrap();
    tree.set_extra(variant, "NormalMap", text("bumps.png")).unwrap();
    tree.set_extra(variant, "RoughnessMap", text("rough.png")).unwrap();
    tree.set_extra(variant, "StudsPerTile", Some(PropertyValue::Number(8.0))).unwrap();

    let ball = tree.create(ClassKind::Part, "Ball").unwrap();
    tree.set_parent(ball, Some(ws)).unwrap();
    tree.set(ball, Property::Size, v(8.0, 8.0, 8.0)).unwrap();
    tree.set(ball, Property::Position, v(0.0, 5.0, 0.0)).unwrap();
    tree.set(ball, Property::Anchored, PropertyValue::Bool(true)).unwrap();
    tree.set(ball, Property::Color, PropertyValue::Color3(playlibre_instance::Color3::new(0.1, 0.2, 0.9)))
        .unwrap();
    tree.set(ball, Property::MeshId, PropertyValue::String("ball.obj".into())).unwrap();
    let look = kept(&mut tree, "SurfaceAppearance", "SurfaceAppearance", ball);
    tree.set_extra(look, "ColorMap", text("stripes.png")).unwrap();
    tree.set_extra(look, "NormalMap", text("bumps.png")).unwrap();
    (tree, floor, ball)
}

#[derive(Resource)]
struct Target(Handle<Image>);

fn aim_off_screen(
    mut commands: Commands,
    mut images: ResMut<Assets<Image>>,
    mut cameras: Query<(Entity, &mut Transform), With<CameraRig>>,
    mut done: Local<bool>,
) {
    for (entity, mut transform) in &mut cameras {
        *transform = Transform::from_xyz(-14.0, 14.0, -14.0).looking_at(Vec3::new(0.0, 2.0, 0.0), Vec3::Y);
        if !*done {
            let image = images.add(Image::new_target_texture(480, 270, TextureFormat::Rgba8UnormSrgb, None));
            commands.entity(entity).insert(RenderTarget::Image(image.clone().into()));
            commands.insert_resource(Target(image));
            *done = true;
        }
    }
}

/// The material and mesh the part `id` is drawn with.
fn drawn(app: &mut App, id: InstanceId) -> (StandardMaterial, Mesh3d, bool) {
    let world = app.world_mut();
    let mut q = world.query::<(&PartLink, &PartSurface, &MeshMaterial3d<StandardMaterial>, &Mesh3d)>();
    let (_, surface, material, mesh) = q.iter(world).find(|(l, ..)| l.0 == id).expect("drawn");
    let (handle, mesh, surfaced) = (material.0.clone(), mesh.clone(), surface.0.is_some());
    let material = world.resource::<Assets<StandardMaterial>>().get(&handle).unwrap().clone();
    (material, mesh, surfaced)
}

#[test]
#[ignore = "draws with the machine's graphics; run by hand"]
fn variants_and_surface_appearances_draw_their_pictures() {
    let dir = std::env::temp_dir().join(format!("playlibre-surface-view-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (tree, floor, ball) = world(&dir);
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
    let settle = |app: &mut App| {
        for _ in 0..60 {
            app.update();
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    settle(&mut app);

    let (material, mesh, surfaced) = drawn(&mut app, floor);
    assert!(surfaced);
    assert!(material.base_color_texture.is_some(), "the variant's colour picture");
    assert!(material.normal_map_texture.is_some(), "the variant's bumps");
    assert!(material.metallic_roughness_texture.is_some(), "the variant's roughness");
    let tiled = mesh.0;

    let (material, _, surfaced) = drawn(&mut app, ball);
    assert!(surfaced);
    // Overlay with see-through stripes: baked over the ball's colour, so
    // the material itself is plain white.
    assert!(material.base_color_texture.is_some());
    assert_eq!(material.base_color.to_srgba().red, 1.0);
    assert!(material.normal_map_texture.is_some());

    if let Some(path) = std::env::var_os("SV_SHOT") {
        let target = app.world().resource::<Target>().0.clone();
        app.world_mut()
            .spawn(bevy::render::view::screenshot::Screenshot::image(target))
            .observe(bevy::render::view::screenshot::save_to_disk(std::path::PathBuf::from(path)));
        for _ in 0..10 {
            app.update();
        }
    }

    // Naming no variant: the floor's plain material and block again.
    {
        let engine = app.world_mut().non_send_mut::<EngineState>();
        engine.tree.borrow_mut().set_extra(floor, "MaterialVariant", None).unwrap();
    }
    settle(&mut app);
    let (material, mesh, surfaced) = drawn(&mut app, floor);
    assert!(!surfaced);
    assert!(material.normal_map_texture.is_none());
    assert_ne!(mesh.0, tiled, "the plain block again");
    let _ = std::fs::remove_dir_all(&dir);
}
