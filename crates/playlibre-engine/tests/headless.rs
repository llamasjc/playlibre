//! Runs the Bevy side without a window and checks parts are mirrored.

use std::time::Duration;

use bevy::prelude::*;
use bevy::time::TimeUpdateStrategy;
use playlibre_engine::PlaySession;
use playlibre_engine::view::{EnginePlugin, EngineState, PartLink, PartName};
use playlibre_instance::{ClassKind, InstanceTree, Property, PropertyValue};

const DEMO: &str = include_str!("../../playlibre-proto/scripts/move_part.luau");

fn app_with(source: &str) -> App {
    let mut tree = InstanceTree::new();
    let script = tree.create(ClassKind::Script, "test").unwrap();
    tree.set_parent(script, Some(tree.workspace())).unwrap();
    tree.set(script, Property::Source, PropertyValue::String(source.into())).unwrap();
    let mut engine = EngineState::new(tree);
    engine.session = Some(PlaySession::start(engine.tree.clone(), false).unwrap());

    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f64(1.0 / 60.0)))
        .insert_non_send(engine)
        .add_plugins(EnginePlugin);
    app
}

fn position_of(app: &mut App, name: &str) -> Option<Vec3> {
    let mut query = app.world_mut().query_filtered::<(&PartName, &Transform), With<PartLink>>();
    query.iter(app.world()).find(|(n, _)| n.0 == name).map(|(_, t)| t.translation)
}

#[test]
fn demo_script_moves_the_part() {
    let mut app = app_with(DEMO);
    app.update();
    app.update();
    let start = position_of(&mut app, "Mover").expect("Mover is mirrored into the ECS");
    for _ in 0..60 {
        app.update();
    }
    let end = position_of(&mut app, "Mover").unwrap();
    assert!(start.distance(end) > 1.0, "part should move: {start} -> {end}");

    let mut query = app.world_mut().query::<(&PartName, &Transform)>();
    let (_, base) = query.iter(app.world()).find(|(n, _)| n.0 == "Baseplate").unwrap();
    assert_eq!(base.scale, Vec3::new(32.0, 1.0, 32.0));
    assert_eq!(base.translation, Vec3::new(0.0, -0.5, 0.0));
}

#[test]
fn destroyed_parts_are_despawned() {
    let mut app = app_with(
        r#"
        local p = Instance.new("Part", workspace)
        p.Name = "Doomed"
        p.Anchored = true
        task.wait(0.1)
        p:Destroy()
        "#,
    );
    app.update();
    app.update();
    assert!(position_of(&mut app, "Doomed").is_some());
    for _ in 0..12 {
        app.update();
    }
    assert!(position_of(&mut app, "Doomed").is_none());
}

#[test]
fn particle_emitters_send_out_particles_and_bursts() {
    let mut app = app_with(
        r#"
        local p = Instance.new("Part", workspace)
        p.Anchored = true
        p.Position = Vector3.new(0, 5, 0)
        local e = Instance.new("ParticleEmitter", p)
        e.Name = "Steady"
        e.Rate = 60
        e.Lifetime = NumberRange.new(10)
        local q = Instance.new("Part", workspace)
        q.Anchored = true
        local burst = Instance.new("ParticleEmitter", q)
        burst.Enabled = false
        task.wait(0.5)
        burst:Emit(25)
        "#,
    );
    app.add_plugins(bevy::asset::AssetPlugin::default());
    app.init_asset::<Mesh>().init_asset::<StandardMaterial>();
    app.add_plugins(playlibre_engine::effects::EffectsPlugin);
    for _ in 0..20 {
        app.update();
    }
    let steady = playlibre_engine::effects::particle_count(app.world());
    assert!((15..=25).contains(&steady), "about 60 a second for a third of a second: {steady}");
    for _ in 0..30 {
        app.update();
    }
    let after = playlibre_engine::effects::particle_count(app.world());
    assert!(after >= steady + 25 + 20, "the burst of 25 came out too: {steady} -> {after}");
}

#[test]
fn far_emitters_start_when_they_or_the_camera_come_near() {
    let mut app = app_with(
        r#"
        local function far(name, x)
            local p = Instance.new("Part", workspace)
            p.Name = name
            p.Anchored = true
            p.Position = Vector3.new(x, 5, 0)
            return p
        end
        local pooled = far("Pooled", 5000)
        Instance.new("ParticleEmitter", Instance.new("Attachment", pooled)).Rate = 600
        Instance.new("ParticleEmitter", far("Still", -5000)).Rate = 600
        task.wait(0.5)
        pooled.Position = Vector3.new(0, 5, 0)
        task.wait(0.5)
        pooled:Destroy()
        "#,
    );
    app.add_plugins(bevy::asset::AssetPlugin::default());
    app.init_asset::<Mesh>().init_asset::<StandardMaterial>();
    app.add_plugins(playlibre_engine::effects::EffectsPlugin);
    let rig = playlibre_engine::view::CameraRig::default();
    let camera = app.world_mut().spawn((rig, GlobalTransform::default())).id();
    let count = |app: &App| playlibre_engine::effects::particle_count(app.world());
    for _ in 0..25 {
        app.update();
    }
    assert_eq!(count(&app), 0);
    let mut frames = 25;
    while count(&app) == 0 && frames < 60 {
        app.update();
        frames += 1;
    }
    assert!(frames <= 33, "the moved one started after {frames} frames");
    for _ in 0..60 {
        app.update();
    }
    assert_eq!(count(&app), 0);
    *app.world_mut().get_mut::<GlobalTransform>(camera).unwrap() =
        GlobalTransform::from_xyz(-5000.0, 5.0, 0.0);
    app.update();
    app.update();
    assert!(count(&app) > 0);
}

#[test]
fn resting_emitters_start_when_switched_on_or_put_elsewhere() {
    let mut app = app_with(
        r#"
        local function part(x)
            local p = Instance.new("Part", workspace)
            p.Anchored = true
            p.Position = Vector3.new(x, 5, 0)
            return p
        end
        local near = part(0)
        local off = Instance.new("ParticleEmitter", near)
        off.Rate = 600
        off.Enabled = false
        off.Lifetime = NumberRange.new(0.1)
        local spot = Instance.new("Attachment", part(5000))
        local moved = Instance.new("ParticleEmitter", spot)
        moved.Rate = 600
        moved.Lifetime = NumberRange.new(0.1)
        task.wait(0.5)
        off.Enabled = true
        task.wait(0.25)
        off.Enabled = false
        task.wait(0.5)
        spot.Parent = near
        "#,
    );
    app.add_plugins(bevy::asset::AssetPlugin::default());
    app.init_asset::<Mesh>().init_asset::<StandardMaterial>();
    app.add_plugins(playlibre_engine::effects::EffectsPlugin);
    let rig = playlibre_engine::view::CameraRig::default();
    app.world_mut().spawn((rig, GlobalTransform::default()));
    let mut counts = Vec::new();
    for _ in 0..100 {
        app.update();
        counts.push(playlibre_engine::effects::particle_count(app.world()) > 0);
    }
    assert!(!counts[..28].contains(&true), "{counts:?}");
    assert!(counts[34..44].iter().all(|on| *on), "{counts:?}");
    assert!(!counts[60..72].contains(&true), "{counts:?}");
    assert!(counts[82..].iter().all(|on| *on), "{counts:?}");
}

#[test]
fn a_part_moved_into_view_shows_at_once() {
    let mut app = app_with(
        r#"
        for i = 1, 600 do
            local f = Instance.new("Part")
            f.Anchored = true
            f.Position = Vector3.new(i * 4, 0, 50)
            f.Parent = workspace
        end
        local p = Instance.new("Part")
        p.Name = "Pooled"
        p.Anchored = true
        p.Size = Vector3.new(0.2, 0.2, 0.2)
        p.CFrame = CFrame.new(0, -5000, 0)
        p.Parent = workspace
        task.wait(1)
        workspace:BulkMoveTo({ p }, { CFrame.new(0, 2, -10) })
        "#,
    );
    app.world_mut().spawn((Camera3d::default(), Transform::from_xyz(0.0, 2.0, 0.0)));
    for _ in 0..30 {
        app.update();
    }
    assert!(position_of(&mut app, "Pooled").is_none());
    let mut frames = 0;
    while position_of(&mut app, "Pooled").is_none() && frames < 120 {
        app.update();
        frames += 1;
    }
    assert!(frames <= 35, "took {frames} frames");
}
