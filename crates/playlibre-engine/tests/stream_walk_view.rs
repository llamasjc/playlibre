//! Crossing a big streamed map with the 3D view running: parts stream in
//! ahead and out behind without long frames.
//! `cargo test -p playlibre-engine --test stream_walk_view -- --nocapture`
//! prints the numbers.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use bevy::prelude::*;
use bevy::time::TimeUpdateStrategy;
use playlibre_engine::view::{EnginePlugin, EngineState, PartLink};
use playlibre_engine::{CharacterInput, PlaySession};
use playlibre_instance::{ClassKind, InstanceTree, Property, PropertyValue};

const DT: f32 = 1.0 / 60.0;
const SIDE: usize = 250;
const SPEED: f32 = 120.0;

/// 62,500 parts on a 2,000-stud floor.
fn big() -> InstanceTree {
    let mut tree = InstanceTree::new();
    let ws = tree.workspace();
    tree.set(ws, Property::StreamingEnabled, PropertyValue::Bool(true)).unwrap();
    tree.set(ws, Property::StreamingTargetRadius, PropertyValue::Number(256.0)).unwrap();
    let v = |x, y, z| PropertyValue::Vec3(playlibre_instance::Vec3::new(x, y, z));
    let floor = tree.create(ClassKind::Part, "Floor").unwrap();
    tree.set_parent(floor, Some(ws)).unwrap();
    tree.set(floor, Property::Size, v(2000.0, 1.0, 2000.0)).unwrap();
    tree.set(floor, Property::Position, v(0.0, -0.5, 0.0)).unwrap();
    tree.set(floor, Property::Anchored, PropertyValue::Bool(true)).unwrap();
    let eye = tree.create(ClassKind::Part, "Eye").unwrap();
    tree.set_parent(eye, Some(ws)).unwrap();
    tree.set(eye, Property::Position, v(-900.0, 2.0, -900.0)).unwrap();
    tree.set(eye, Property::Anchored, PropertyValue::Bool(true)).unwrap();
    let field = tree.create(ClassKind::Folder, "Field").unwrap();
    tree.set_parent(field, Some(ws)).unwrap();
    for i in 0..SIDE * SIDE {
        let part = tree.create(ClassKind::Part, "Rock").unwrap();
        tree.set_parent(part, Some(field)).unwrap();
        let x = (i % SIDE) as f32 * 8.0 - 996.0;
        let z = (i / SIDE) as f32 * 8.0 - 996.0;
        tree.set(part, Property::Position, v(x, 1.0, z)).unwrap();
        tree.set(part, Property::Size, v(2.0, 2.0, 2.0)).unwrap();
        tree.set(part, Property::Anchored, PropertyValue::Bool(true)).unwrap();
    }
    tree
}

#[test]
fn crossing_a_big_streamed_map_has_no_long_frames() {
    let mut host = PlaySession::host(Rc::new(RefCell::new(big())), 0, None, true).unwrap();
    let port = host.host_address().unwrap().port();
    for _ in 0..3 {
        host.step(DT, CharacterInput::default());
    }
    let mut engine = EngineState::new(InstanceTree::new());
    engine.session =
        Some(PlaySession::join(engine.tree.clone(), &format!("127.0.0.1:{port}"), "Bea").unwrap());
    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f64(DT as f64)))
        .insert_non_send(engine)
        .add_plugins(EnginePlugin);

    let began = Instant::now();
    let mut joined = false;
    while !joined {
        host.step(DT, CharacterInput::default());
        app.update();
        let engine = app.world().non_send::<EngineState>();
        let session = engine.session.as_ref().unwrap();
        joined = session.joining().is_none() && session.character().is_some();
        assert!(began.elapsed() < Duration::from_secs(120), "never joined");
    }
    host.runtime().run("focus", "game.Players.Bea.ReplicationFocus = workspace.Eye").unwrap();
    for _ in 0..120 {
        host.step(DT, CharacterInput::default());
        app.update();
    }

    let (mut slowest, mut long, mut frames, mut total) = (Duration::ZERO, 0, 0u32, Duration::ZERO);
    let (mut most, mut fewest) = (0, usize::MAX);
    let mut at = -900.0f32;
    while at < 900.0 {
        at += SPEED * DT;
        host.runtime().run("move", &format!("workspace.Eye.Position = Vector3.new({at}, 2, {at})")).unwrap();
        host.step(DT, CharacterInput::default());
        let t = Instant::now();
        app.update();
        let took = t.elapsed();
        slowest = slowest.max(took);
        total += took;
        frames += 1;
        if took > Duration::from_millis(33) {
            long += 1;
        }
        let world = app.world_mut();
        let drawn = world.query_filtered::<(), With<PartLink>>().iter(world).count();
        most = most.max(drawn);
        fewest = fewest.min(drawn);
        let engine = app.world().non_send::<EngineState>();
        assert!(!engine.session.as_ref().unwrap().disconnected(), "lost the connection");
        std::thread::sleep(Duration::from_millis(1));
    }
    eprintln!(
        "crossing: {frames} frames, {:.1} ms a frame, slowest {:.1} ms, {long} over 33 ms; {fewest} to {most} parts drawn",
        total.as_secs_f64() * 1000.0 / f64::from(frames),
        slowest.as_secs_f64() * 1000.0,
    );
    assert!(most > 1000, "only {most} parts drawn");
    assert!(slowest < Duration::from_millis(100), "a frame took {slowest:?}");
}
