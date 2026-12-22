//! What drawing a crowd costs: characters in shirts and pants, and tails
//! bent by bones, half of them moving.
//!
//! `cargo test --release -p playlibre-engine --test clothes_cost -- --ignored --nocapture`
//!
//! `CC_COUNT=80` sets how many of each, `CC_MOVING=1` moves them all, `CC_SHOT=a.png` saves a picture.

use std::time::{Duration, Instant};

use bevy::asset::RenderAssetUsages;
use bevy::camera::RenderTarget;
use bevy::prelude::*;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};
use bevy::time::TimeUpdateStrategy;
use bevy::window::ExitCondition;
use playlibre_engine::character::{Character, Look, Pose};
use playlibre_engine::view::{CameraRig, EnginePlugin, EngineState, RenderPlugin};
use playlibre_instance::{
    CFrame, ClassKind, InstanceId, InstanceTree, Property, PropertyValue, Rotation, skin,
};

fn env<T: std::str::FromStr>(name: &str, default: T) -> T {
    std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(default)
}

fn v(x: f32, y: f32, z: f32) -> PropertyValue {
    PropertyValue::Vec3(playlibre_instance::Vec3::new(x, y, z))
}

fn tail_mesh() -> Vec<u8> {
    use rbx_mesh::mesh::*;
    let (rings, sides) = (8u32, 8u32);
    let mut vertices = Vec::new();
    let mut envelopes = Vec::new();
    for r in 0..=rings {
        let y = 4.0 * r as f32 / rings as f32;
        let tip = ((y - 1.5) / 1.0).clamp(0.0, 1.0);
        for s in 0..sides {
            let a = std::f32::consts::TAU * s as f32 / sides as f32;
            let (x, z) = (a.cos() * 0.5, a.sin() * 0.5);
            vertices.push(Vertex2 {
                pos: [x, y, z],
                norm: [a.cos(), 0.0, a.sin()],
                tex: [s as f32 / sides as f32, y / 4.0],
                tangent: [0; 4],
                color: [255; 4],
            });
            let w = (tip * 255.0).round() as u8;
            envelopes.push(Envelope4 { bones: [0, 1, 0, 0], weights: [255 - w, w, 0, 0] });
        }
    }
    let mut faces = Vec::new();
    for r in 0..rings {
        for s in 0..sides {
            let at = |r: u32, s: u32| VertexId2(r * sides + s % sides);
            let (a, b, c, d) = (at(r, s), at(r, s + 1), at(r + 1, s), at(r + 1, s + 1));
            faces.push(Face2([at(r, s), at(r + 1, s), at(r, s + 1)]));
            faces.push(Face2([b, c, d]));
            let _ = a;
        }
    }
    let cframe = |y: f32| CFrame4 {
        r00: 1.0,
        r01: 0.0,
        r02: 0.0,
        r10: 0.0,
        r11: 1.0,
        r12: 0.0,
        r20: 0.0,
        r21: 0.0,
        r22: 1.0,
        x: 0.0,
        y,
        z: 0.0,
    };
    let names = b"Root\0Tip\0".to_vec();
    let bones = vec![
        Bone4 {
            bone_name_pos: 0,
            parent: BoneId4::new(None),
            lod_parent: BoneId4::new(None),
            cull_distance: 0.0,
            cframe: cframe(0.0),
        },
        Bone4 {
            bone_name_pos: 5,
            parent: BoneId4::new(Some(0)),
            lod_parent: BoneId4::new(None),
            cull_distance: 0.0,
            cframe: cframe(2.0),
        },
    ];
    let mut list: [BoneId4; 26] = std::array::from_fn(|_| BoneId4::new(None));
    list[0] = BoneId4::new(Some(0));
    list[1] = BoneId4::new(Some(1));
    let subsets = vec![Subset4 {
        faces_offset: 0,
        faces_len: faces.len() as u32,
        vertices_offset: 0,
        vertices_len: vertices.len() as u32,
        bone_count: 2,
        bones: list,
    }];
    let mesh = Mesh4 {
        revision: Revision4::Version400,
        lod_type: LodType4::None,
        lod_hq_count: 0,
        _padding: 0,
        vertices,
        envelopes,
        faces,
        lods: vec![],
        bones,
        bone_names: names,
        subsets,
    };
    let mut out = std::io::Cursor::new(Vec::new());
    binrw::BinWrite::write(&mesh, &mut out).unwrap();
    out.into_inner()
}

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

#[derive(Default)]
struct Crowd {
    people: Vec<Character>,
    tips: Vec<InstanceId>,
}

fn world(count: usize) -> (InstanceTree, Crowd) {
    let mut tree = InstanceTree::new();
    let ws = tree.workspace();
    let floor = tree.create(ClassKind::Part, "Floor").unwrap();
    tree.set_parent(floor, Some(ws)).unwrap();
    tree.set(floor, Property::Size, v(400.0, 1.0, 400.0)).unwrap();
    tree.set(floor, Property::Position, v(0.0, -0.5, 0.0)).unwrap();
    tree.set(floor, Property::Anchored, PropertyValue::Bool(true)).unwrap();
    let mut crowd = Crowd::default();
    for i in 0..count {
        let (x, z) = ((i % 10) as f32 * 6.0 - 27.0, (i / 10) as f32 * 6.0);
        let c = Character::spawn_wearing(&mut tree, "Guy", None, Look::for_player(1));
        tree.set(c.root, Property::Position, v(x, 3.0, z)).unwrap();
        tree.set(c.root, Property::Anchored, PropertyValue::Bool(true)).unwrap();
        c.pose(&mut tree, Pose::default());
        for (class, key, file) in [
            (ClassKind::Shirt, "ShirtTemplate", "shirt.png"),
            (ClassKind::Pants, "PantsTemplate", "pants.png"),
        ] {
            let id = tree.create(class, "Clothes").unwrap();
            tree.set_parent(id, Some(c.model)).unwrap();
            tree.set_extra(id, key, Some(PropertyValue::String(file.into()))).unwrap();
        }
        crowd.people.push(c);
        let tail = tree.create(ClassKind::Part, "Tail").unwrap();
        tree.set(tail, Property::Size, v(1.0, 4.0, 1.0)).unwrap();
        tree.set(tail, Property::Position, v(x + 3.0, 2.0, z)).unwrap();
        tree.set(tail, Property::Anchored, PropertyValue::Bool(true)).unwrap();
        tree.set(tail, Property::MeshId, PropertyValue::String("tail.mesh".into())).unwrap();
        tree.set_parent(tail, Some(ws)).unwrap();
        let at = |y| CFrame::new(playlibre_instance::Vec3::new(0.0, y, 0.0), Rotation::IDENTITY);
        let root = skin::add_bone(&mut tree, tail, "Root", at(-2.0)).unwrap();
        crowd.tips.push(skin::add_bone(&mut tree, root, "Tip", at(2.0)).unwrap());
    }
    (tree, crowd)
}

#[derive(Resource)]
struct Target(Handle<Image>);

#[derive(Resource, Default)]
struct Times {
    began: Option<Instant>,
    main: Vec<Duration>,
}

fn aim_off_screen(
    mut commands: Commands,
    mut images: ResMut<Assets<Image>>,
    mut cameras: Query<(Entity, &mut Transform, &mut CameraRig)>,
    mut done: Local<bool>,
) {
    for (entity, mut transform, mut rig) in &mut cameras {
        *transform = Transform::from_xyz(0.0, 9.0, -14.0).looking_at(Vec3::new(0.0, 2.0, 10.0), Vec3::Y);
        let (yaw, pitch, _) = transform.rotation.to_euler(EulerRot::YXZ);
        (rig.yaw, rig.pitch) = (yaw, pitch);
        if !*done {
            let image = images.add(Image::new_target_texture(800, 450, TextureFormat::Rgba8UnormSrgb, None));
            commands.entity(entity).insert(RenderTarget::Image(image.clone().into()));
            commands.insert_resource(Target(image));
            *done = true;
        }
    }
}

#[test]
#[ignore = "draws with the machine's graphics; run by hand"]
fn crowds_draw_cheaply() {
    let dir = std::env::temp_dir().join(format!("playlibre-crowd-cost-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("tail.mesh"), tail_mesh()).unwrap();
    template(&dir.join("shirt.png"), false);
    template(&dir.join("pants.png"), true);
    playlibre_engine::pictures::set_folders(vec![dir.clone()]);
    let (tree, crowd) = world(env("CC_COUNT", 80));
    let share = if env("CC_MOVING", 0) == 1 { 1 } else { 2 };
    let step = move |engine: NonSend<EngineState>, mut frame: Local<f32>| {
        *frame += 0.1;
        let mut tree = engine.tree.borrow_mut();
        for c in crowd.people.iter().step_by(share) {
            c.pose(&mut tree, Pose { swing: frame.sin() * 0.6, ..Pose::default() });
        }
        for tip in crowd.tips.iter().step_by(share) {
            let turn = Rotation::about_z(frame.sin());
            skin::set_bone_transform(&mut tree, *tip, CFrame::new(playlibre_instance::Vec3::ZERO, turn));
        }
    };
    let mut app = App::new();
    app.add_plugins(
        DefaultPlugins
            .build()
            .disable::<bevy::winit::WinitPlugin>()
            .disable::<bevy::audio::AudioPlugin>()
            .set(WindowPlugin { primary_window: None, exit_condition: ExitCondition::DontExit, ..default() }),
    )
    .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f64(1.0 / 60.0)))
    .insert_resource(playlibre_engine::view::GraphicsQuality::new(false, env("CC_LEVEL", 6)))
    .init_resource::<Times>()
    .insert_non_send(EngineState::new(tree))
    .add_plugins((EnginePlugin, RenderPlugin))
    .add_systems(First, step)
    .add_systems(PreUpdate, |mut t: ResMut<Times>| t.began = Some(Instant::now()))
    .add_systems(PreUpdate, aim_off_screen)
    .add_systems(PostUpdate, aim_off_screen.before(bevy::transform::TransformSystems::Propagate))
    .add_systems(Last, |mut t: ResMut<Times>| {
        let took = t.began.map(|b| b.elapsed()).unwrap_or_default();
        t.main.push(took);
    });
    app.finish();
    app.cleanup();
    let (warm, count) = (env("CC_WARM", 60), env("CC_FRAMES", 100));
    for _ in 0..warm {
        app.update();
        std::thread::sleep(Duration::from_millis(5));
    }
    app.world_mut().resource_mut::<Times>().main.clear();
    let began = Instant::now();
    for _ in 0..count {
        app.update();
    }
    let frame = began.elapsed().as_secs_f64() * 1e3 / count as f64;
    let mut main = std::mem::take(&mut app.world_mut().resource_mut::<Times>().main);
    main.sort();
    let world = app.world_mut();
    let clear = world.query::<&ViewVisibility>().iter(world).filter(|v| v.get()).count();
    println!(
        "crowd cost: frame {frame:.2} ms, main {:.3} ms, {clear} things in view, {} entities",
        main[main.len() / 2].as_secs_f64() * 1e3,
        world.entities().len()
    );
    if let Some(path) = std::env::var_os("CC_SHOT") {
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
