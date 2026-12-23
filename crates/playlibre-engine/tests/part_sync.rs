//! Which parts are copied into the 3D view, and that they are kept up to
//! date there however they change.
#![cfg(feature = "view")]

use bevy::prelude::*;
use playlibre_engine::view::{EnginePlugin, EngineState, PartAppearance, PartGeometry, PartLink};
use playlibre_instance::{ClassKind, InstanceId, InstanceTree, PartShape, Property, PropertyValue};

fn app() -> App {
    let mut app = App::new();
    app.add_plugins(MinimalPlugins).add_plugins(EnginePlugin);
    app.insert_non_send(EngineState::new(InstanceTree::new()));
    app
}

fn tree<R>(app: &mut App, change: impl FnOnce(&mut InstanceTree) -> R) -> R {
    let engine = app.world_mut().non_send_mut::<EngineState>();
    let mut tree = engine.tree.borrow_mut();
    change(&mut tree)
}

fn add_part(tree: &mut InstanceTree, x: f32) -> InstanceId {
    let part = tree.create(ClassKind::Part, "Part").unwrap();
    move_to(tree, part, x);
    tree.set_parent(part, Some(tree.workspace())).unwrap();
    part
}

fn move_to(tree: &mut InstanceTree, part: InstanceId, x: f32) {
    let at = playlibre_instance::Vec3::new(x, 0.0, 0.0);
    tree.set(part, Property::Position, PropertyValue::Vec3(at)).unwrap();
}

/// Every part in the view, after a frame.
fn shown(app: &mut App) -> Vec<(InstanceId, Transform, PartAppearance, PartShape)> {
    app.update();
    let world = app.world_mut();
    let mut parts = world.query::<(&PartLink, &Transform, &PartAppearance, &PartGeometry)>();
    parts.iter(world).map(|(link, t, a, g)| (link.0, *t, *a, g.0)).collect()
}

#[test]
fn a_part_that_moves_and_then_changes_shows_both() {
    let mut app = app();
    let part = tree(&mut app, |t| add_part(t, 1.0));
    let before = shown(&mut app)[0];
    assert_eq!(before.1.translation.x, 1.0);

    tree(&mut app, |t| move_to(t, part, 5.0));
    let moved = shown(&mut app)[0];
    assert_eq!(moved.1.translation.x, 5.0);
    assert_eq!((moved.1.scale, moved.2), (before.1.scale, before.2));

    tree(&mut app, |t| {
        move_to(t, part, 6.0);
        t.set(part, Property::Transparency, PropertyValue::Number(0.5)).unwrap();
        let size = playlibre_instance::Vec3::new(3.0, 4.0, 5.0);
        t.set(part, Property::Size, PropertyValue::Vec3(size)).unwrap();
    });
    let changed = shown(&mut app)[0];
    assert_eq!(changed.1.translation.x, 6.0);
    assert_eq!(changed.1.scale, Vec3::new(3.0, 4.0, 5.0));
    assert_eq!(changed.2.transparency, 0.5);
}

#[test]
fn a_part_that_changes_and_leaves_in_one_frame_is_gone() {
    let mut app = app();
    let (gone, moved_out, stays) = tree(&mut app, |t| (add_part(t, 1.0), add_part(t, 2.0), add_part(t, 3.0)));
    assert_eq!(shown(&mut app).len(), 3);
    tree(&mut app, |t| {
        move_to(t, gone, 9.0);
        t.destroy(gone).unwrap();
        move_to(t, moved_out, 9.0);
        t.set_parent(moved_out, None).unwrap();
    });
    for _ in 0..5 {
        let left: Vec<_> = shown(&mut app).iter().map(|p| p.0).collect();
        assert_eq!(left, [stays]);
    }
    // Moved while it was away, then put back.
    tree(&mut app, |t| {
        move_to(t, moved_out, 12.0);
        t.set_parent(moved_out, Some(t.workspace())).unwrap();
    });
    let back = shown(&mut app);
    assert_eq!(back.len(), 2);
    assert_eq!(back.iter().find(|p| p.0 == moved_out).unwrap().1.translation.x, 12.0);
}

#[test]
fn a_mesh_object_put_in_a_part_changes_how_it_is_drawn() {
    let mut app = app();
    let part = tree(&mut app, |t| add_part(t, 1.0));
    assert_eq!(shown(&mut app)[0].3, PartShape::Block);
    let mesh = tree(&mut app, |t| {
        let mesh = t.create(ClassKind::SpecialMesh, "Mesh").unwrap();
        let kind = PropertyValue::String("Sphere".into());
        t.set_extra(mesh, playlibre_script::names::MESH_TYPE, Some(kind)).unwrap();
        mesh
    });
    assert_eq!(shown(&mut app)[0].3, PartShape::Block, "it isn't in the part yet");
    tree(&mut app, |t| t.set_parent(mesh, Some(part)).unwrap());
    assert_eq!(shown(&mut app)[0].3, PartShape::Ball);
    // The part only moves: it is still drawn by its mesh, offset and all.
    tree(&mut app, |t| {
        let offset = PropertyValue::Vec3(playlibre_instance::Vec3::new(0.0, 2.0, 0.0));
        t.set_extra(mesh, "Offset", Some(offset)).unwrap();
    });
    assert_eq!(shown(&mut app)[0].1.translation, Vec3::new(1.0, 2.0, 0.0));
    tree(&mut app, |t| move_to(t, part, 7.0));
    assert_eq!(shown(&mut app)[0].1.translation, Vec3::new(7.0, 2.0, 0.0));
}

/// Whatever happens to the parts and in whatever order, the view shows them
/// as they are in the tree.
#[test]
fn many_parts_changing_every_way_are_shown_as_they_are() {
    let mut app = app();
    let mut seed = 11u64;
    let mut next = move |n: u64| {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (seed >> 33) % n
    };
    let model = tree(&mut app, |t| {
        let model = t.create(ClassKind::Model, "Model").unwrap();
        t.set_parent(model, Some(t.workspace())).unwrap();
        model
    });
    let mut parts: Vec<InstanceId> = Vec::new();
    for round in 0..250 {
        tree(&mut app, |t| {
            for _ in 0..next(12) {
                if parts.len() < 20 || next(8) == 0 {
                    parts.push(add_part(t, next(50) as f32));
                    continue;
                }
                let pick = next(parts.len() as u64) as usize;
                let part = parts[pick];
                let some = playlibre_instance::Vec3::new(1.0 + next(9) as f32, 2.0, 1.0 + next(9) as f32);
                match next(10) {
                    0 => t.set(part, Property::Size, PropertyValue::Vec3(some)).unwrap(),
                    1 => {
                        let to = [None, Some(model), Some(t.workspace())][next(3) as usize];
                        t.set_parent(part, to).unwrap();
                    }
                    2 => {
                        t.destroy(part).unwrap();
                        parts.swap_remove(pick);
                    }
                    3 => t.set(part, Property::Transparency, PropertyValue::Number(0.5)).unwrap(),
                    _ => t.set_pose(part, some, playlibre_instance::Vec3::ZERO).unwrap(),
                }
            }
        });
        let mut seen: Vec<_> =
            shown(&mut app).iter().map(|(id, at, ..)| (*id, at.translation, at.scale)).collect();
        seen.sort_by_key(|part| part.0);
        let mut there = tree(&mut app, |t| {
            let vec = |id, what| t.get_vec3(id, what).map(|v| Vec3::new(v.x, v.y, v.z)).unwrap();
            let placed = parts.iter().filter(|id| t.parent(**id).unwrap().is_some());
            placed.map(|id| (*id, vec(*id, Property::Position), vec(*id, Property::Size))).collect::<Vec<_>>()
        });
        there.sort_by_key(|part| part.0);
        assert_eq!(seen, there, "round {round}");
    }
}

/// Another game opened in the same place: its logs may well be longer than
/// what was read of the last one's.
#[test]
fn another_world_in_its_place_is_shown_at_once() {
    let mut app = app();
    tree(&mut app, |t| (0..3).map(|i| add_part(t, i as f32)).count());
    assert_eq!(shown(&mut app).len(), 3);
    for (parts, from) in [(40, 100.0), (90, 500.0), (91, 900.0)] {
        tree(&mut app, |t| {
            *t = InstanceTree::new();
            for i in 0..parts {
                add_part(t, from + i as f32);
            }
        });
        let mut at: Vec<f32> = shown(&mut app).iter().map(|p| p.1.translation.x).collect();
        at.sort_by(f32::total_cmp);
        let wanted: Vec<f32> = (0..parts).map(|i| from + i as f32).collect();
        assert_eq!(at, wanted, "{parts} parts");
    }
}
