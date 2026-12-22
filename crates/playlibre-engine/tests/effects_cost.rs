//! What particles, lights, trails, beams and sounds cost: a map of 200
//! working emitters, 100 switched off, fires, smoke and sparkles, 300 point
//! lights, trails and beams, drawn off screen, and 2,000 sounds of which a
//! few play, among 10,000 other things.
//!
//! `cargo test --release -p playlibre-engine --test effects_cost -- --ignored --nocapture`
//!
//! `EC_FRAMES=240` draws fewer frames, `EC_LEVEL=6` draws at that graphics level,
//! `EC_SIZE=16` draws that many pixels across, and `EC_ONLY=particles`
//! (or `cards`, `trails`, `beams`, `highlights`, `none`) draws 200 of just those.

use std::time::{Duration, Instant};

use bevy::camera::RenderTarget;
use bevy::prelude::*;
use bevy::render::render_resource::TextureFormat;
use bevy::time::TimeUpdateStrategy;
use bevy::window::ExitCondition;
use playlibre_engine::view::{CameraRig, EnginePlugin, EngineState, RenderPlugin};
use playlibre_instance::{ClassKind, InstanceId, InstanceTree, Property, PropertyValue};

const DT: f32 = 1.0 / 60.0;

fn env<T: std::str::FromStr>(name: &str, default: T) -> T {
    std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(default)
}

fn v(x: f32, y: f32, z: f32) -> PropertyValue {
    PropertyValue::Vec3(playlibre_instance::Vec3::new(x, y, z))
}

fn range(lo: f32, hi: f32) -> PropertyValue {
    PropertyValue::Vec2(playlibre_instance::Vec2 { x: lo, y: hi })
}

fn add(tree: &mut InstanceTree, class: ClassKind, parent: InstanceId) -> InstanceId {
    let id = tree.create(class, "x").unwrap();
    tree.set_parent(id, Some(parent)).unwrap();
    id
}

fn part(tree: &mut InstanceTree, x: f32, z: f32) -> InstanceId {
    let ws = tree.workspace();
    let p = add(tree, ClassKind::Part, ws);
    tree.set(p, Property::Position, v(x, 1.0, z)).unwrap();
    tree.set(p, Property::Size, v(2.0, 2.0, 2.0)).unwrap();
    tree.set(p, Property::Anchored, PropertyValue::Bool(true)).unwrap();
    p
}

/// 200 of one kind of effect, close by.
fn only(kind: &str) -> InstanceTree {
    let mut tree = InstanceTree::new();
    let ws = tree.workspace();
    let floor = add(&mut tree, ClassKind::Part, ws);
    tree.set(floor, Property::Size, v(400.0, 1.0, 400.0)).unwrap();
    tree.set(floor, Property::Position, v(100.0, -0.5, 100.0)).unwrap();
    tree.set(floor, Property::Anchored, PropertyValue::Bool(true)).unwrap();
    for i in 0..200 {
        let p = part(&mut tree, (i % 20) as f32 * 10.0, (i / 20) as f32 * 10.0);
        match kind {
            "particles" | "cards" => {
                let e = add(&mut tree, ClassKind::ParticleEmitter, p);
                tree.set(e, Property::Enabled, PropertyValue::Bool(true)).unwrap();
                tree.set(e, Property::Rate, PropertyValue::Number(20.0)).unwrap();
                tree.set(e, Property::Lifetime, range(2.0, 3.0)).unwrap();
                tree.set(e, Property::Speed, range(3.0, 5.0)).unwrap();
                tree.set(e, Property::Transparency, PropertyValue::Number(0.3)).unwrap();
                if kind == "cards" {
                    let picture = PropertyValue::String("playlibre://coin".into());
                    tree.set_extra(e, "Texture", Some(picture)).unwrap();
                }
            }
            "trails" | "beams" => {
                let a = add(&mut tree, ClassKind::Attachment, p);
                let b = add(&mut tree, ClassKind::Attachment, p);
                tree.set(b, Property::Position, v(0.0, 4.0, 0.0)).unwrap();
                let link =
                    add(&mut tree, if kind == "trails" { ClassKind::Trail } else { ClassKind::Beam }, p);
                tree.set(link, Property::Attachment0, PropertyValue::Ref(Some(a))).unwrap();
                tree.set(link, Property::Attachment1, PropertyValue::Ref(Some(b))).unwrap();
            }
            "highlights" if i < 30 => {
                add(&mut tree, ClassKind::Highlight, p);
            }
            _ => {}
        }
    }
    tree
}

/// Moves the parts trails hang on, so they have something to draw.
fn sway(engine: NonSend<EngineState>, time: Res<Time>) {
    let mut tree = engine.tree.borrow_mut();
    for id in tree.descendants_of_class(tree.workspace(), ClassKind::Trail) {
        let Some(p) = tree.parent(id).ok().flatten() else { continue };
        let Some(at) = tree.get_vec3(p, Property::Position) else { continue };
        let y = 3.0 + (time.elapsed_secs() * 3.0).sin() * 2.0;
        tree.set(p, Property::Position, v(at.x, y, at.z)).unwrap();
    }
}

/// CPU time this thread has used, in milliseconds (0 where it can't tell).
fn thread_ms() -> f64 {
    let stat = std::fs::read_to_string("/proc/thread-self/schedstat").unwrap_or_default();
    stat.split_whitespace().next().and_then(|n| n.parse::<f64>().ok()).unwrap_or(0.0) / 1e6
}

fn map() -> InstanceTree {
    let mut tree = InstanceTree::new();
    let ws = tree.workspace();
    let floor = add(&mut tree, ClassKind::Part, ws);
    tree.set(floor, Property::Size, v(2000.0, 1.0, 2000.0)).unwrap();
    tree.set(floor, Property::Position, v(600.0, -0.5, 600.0)).unwrap();
    for i in 0..300 {
        let (x, z) = ((i % 20) as f32 * 60.0, (i / 20) as f32 * 60.0);
        let p = part(&mut tree, x, z);
        let e = add(&mut tree, ClassKind::ParticleEmitter, p);
        tree.set(e, Property::Enabled, PropertyValue::Bool(i < 200)).unwrap();
        tree.set(e, Property::Rate, PropertyValue::Number(20.0)).unwrap();
        tree.set(e, Property::Lifetime, range(2.0, 3.0)).unwrap();
        tree.set(e, Property::Speed, range(3.0, 5.0)).unwrap();
        tree.set(e, Property::Transparency, PropertyValue::Number(0.3)).unwrap();
        let light = add(&mut tree, ClassKind::PointLight, p);
        tree.set(light, Property::Enabled, PropertyValue::Bool(true)).unwrap();
        tree.set(light, Property::Range, PropertyValue::Number(16.0)).unwrap();
    }
    for i in 0..90 {
        let p = part(&mut tree, 30.0 + (i % 10) as f32 * 120.0, 30.0 + (i / 10) as f32 * 120.0);
        let class = [ClassKind::Fire, ClassKind::Smoke, ClassKind::Sparkles][i % 3];
        add(&mut tree, class, p);
    }
    for i in 0..60 {
        let p = part(&mut tree, 15.0 + i as f32 * 20.0, 400.0);
        let a = add(&mut tree, ClassKind::Attachment, p);
        let b = add(&mut tree, ClassKind::Attachment, p);
        tree.set(b, Property::Position, v(0.0, 4.0, 0.0)).unwrap();
        let class = if i % 2 == 0 { ClassKind::Trail } else { ClassKind::Beam };
        let link = add(&mut tree, class, p);
        tree.set(link, Property::Attachment0, PropertyValue::Ref(Some(a))).unwrap();
        tree.set(link, Property::Attachment1, PropertyValue::Ref(Some(b))).unwrap();
    }
    tree
}

fn resident_mib() -> f64 {
    let statm = std::fs::read_to_string("/proc/self/statm").unwrap_or_default();
    let pages: f64 = statm.split_whitespace().nth(1).and_then(|p| p.parse().ok()).unwrap_or(0.0);
    pages * 4096.0 / (1024.0 * 1024.0)
}

#[test]
#[ignore = "draws with the machine's graphics; run by hand"]
fn effects_draw_cheaply() {
    let kind: String = env("EC_ONLY", String::new());
    let tree = if kind.is_empty() { map() } else { only(&kind) };
    let mut app = App::new();
    app.add_plugins(
        DefaultPlugins
            .build()
            .disable::<bevy::winit::WinitPlugin>()
            .disable::<bevy::audio::AudioPlugin>()
            .set(WindowPlugin { primary_window: None, exit_condition: ExitCondition::DontExit, ..default() }),
    )
    .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f64(DT as f64)))
    .insert_non_send(EngineState::new(tree))
    .insert_resource(playlibre_engine::view::GraphicsQuality::new(false, env("EC_LEVEL", 8)))
    .add_plugins((EnginePlugin, RenderPlugin))
    .add_systems(Update, (aim_off_screen, sway));
    app.finish();
    app.cleanup();

    let count: usize = env("EC_FRAMES", 420);
    let mut frames = Vec::new();
    let mut cpu = 0.0;
    for i in 0..count {
        if i + 120 == count {
            cpu = thread_ms();
        }
        let t = Instant::now();
        app.update();
        frames.push(t.elapsed());
    }
    let cpu = (thread_ms() - cpu) / 120.0;
    let settled = &frames[frames.len() - 120..];
    let mean = settled.iter().sum::<Duration>() / settled.len() as u32;
    let mut sorted = settled.to_vec();
    sorted.sort();
    let world = app.world_mut();
    let particles = playlibre_engine::effects::particle_count(world);
    let lights = world.query::<&PointLight>().iter(world).count();
    let materials = world.resource::<Assets<StandardMaterial>>().len();
    let meshes = world.resource::<Assets<Mesh>>().len();
    let entities = world.entities().len();
    println!(
        "effects cost {kind}: settled frame {:.2} ms (95th {:.2} ms), {cpu:.2} ms on the main thread; {particles} particles, {lights} point lights, \
         {materials} materials, {meshes} meshes, {entities} entities, memory {:.0} MiB",
        mean.as_secs_f64() * 1e3,
        sorted[sorted.len() * 95 / 100].as_secs_f64() * 1e3,
        resident_mib(),
    );
}

#[test]
#[ignore = "timing; run by hand"]
fn many_quiet_sounds_cost_little() {
    let mut tree = InstanceTree::new();
    let ws = tree.workspace();
    for i in 0..2000 {
        let p = part(&mut tree, (i % 50) as f32 * 10.0, (i / 50) as f32 * 10.0);
        let s = add(&mut tree, ClassKind::Sound, p);
        tree.set(s, Property::SoundId, PropertyValue::String("rbxasset://sounds/swoosh.wav".into())).unwrap();
        tree.set(s, Property::Playing, PropertyValue::Bool(i % 100 == 0)).unwrap();
    }
    for _ in 0..5000 {
        add(&mut tree, ClassKind::Frame, ws);
        add(&mut tree, ClassKind::Other, ws);
    }
    let t = Instant::now();
    let mut heard = 0;
    for _ in 0..200 {
        heard = playlibre_engine::sounds::audible_sounds(&tree, Some(Vec3::ZERO)).len();
    }
    let all = t.elapsed().as_secs_f64() * 1e3 / 200.0;
    let t = Instant::now();
    let mut playing = 0;
    for _ in 0..200 {
        playing = playlibre_engine::sounds::sounds_heard(&tree, Some(Vec3::ZERO), |_| false).len();
    }
    let played = t.elapsed().as_secs_f64() * 1e3 / 200.0;
    println!("sounds cost: {all:.3} ms a frame for all {heard}, {played:.3} ms for the {playing} playing");
}

fn aim_off_screen(
    mut commands: Commands,
    mut images: ResMut<Assets<Image>>,
    mut cameras: Query<(Entity, &mut Transform), With<CameraRig>>,
    mut done: Local<bool>,
) {
    for (entity, mut transform) in &mut cameras {
        *transform =
            Transform::from_xyz(-40.0, 30.0, -40.0).looking_at(Vec3::new(200.0, 0.0, 200.0), Vec3::Y);
        if !*done {
            let image = images.add(Image::new_target_texture(
                env("EC_SIZE", 480),
                env("EC_SIZE", 480) * 9 / 16,
                TextureFormat::Rgba8UnormSrgb,
                None,
            ));
            commands.entity(entity).insert(RenderTarget::Image(image.clone().into()));
            *done = true;
        }
    }
}
