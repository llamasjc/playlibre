use std::cell::RefCell;
use std::rc::Rc;

use playlibre_engine::{CharacterInput, PlaySession};
use playlibre_instance::{ClassKind, InstanceTree, Property, PropertyValue, Vec3};

const DT: f32 = 1.0 / 60.0;

#[test]
fn a_joined_computer_gets_union_shapes_from_the_host() {
    let dir = std::env::temp_dir().join(format!("host-shapes-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let shape = "v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n";
    std::fs::write(dir.join("union-test.obj"), shape).unwrap();
    let mut tree = InstanceTree::new();
    let ws = tree.workspace();
    let floor = tree.create(ClassKind::Part, "Floor").unwrap();
    tree.set_parent(floor, Some(ws)).unwrap();
    tree.set(floor, Property::Size, PropertyValue::Vec3(Vec3::new(200.0, 1.0, 200.0))).unwrap();
    tree.set(floor, Property::Position, PropertyValue::Vec3(Vec3::new(0.0, -0.5, 0.0))).unwrap();
    tree.set(floor, Property::Anchored, PropertyValue::Bool(true)).unwrap();
    let spawn = tree.create(ClassKind::SpawnLocation, "Spawn").unwrap();
    tree.set_parent(spawn, Some(ws)).unwrap();
    tree.set(spawn, Property::Position, PropertyValue::Vec3(Vec3::new(0.0, 0.5, 0.0))).unwrap();
    let tree = Rc::new(RefCell::new(tree));
    let mut host = PlaySession::host(tree, 0, None, true).unwrap();
    let port = host.host_address().unwrap().port();
    let mut guest =
        PlaySession::join(Rc::new(RefCell::new(InstanceTree::new())), &format!("127.0.0.1:{port}"), "Bea")
            .unwrap();
    for _ in 0..600 {
        host.step(DT, CharacterInput::default());
        guest.step(DT, CharacterInput::default());
        if guest.character().is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert!(guest.character().is_some());
    playlibre_engine::pictures::set_folders(Vec::new());
    assert!(playlibre_engine::pictures::bytes_for("union-test.obj").is_none());
    assert!(playlibre_engine::pictures::bytes_for("../secret.obj").is_none());
    playlibre_engine::pictures::set_folders(vec![dir.clone()]);
    for _ in 0..120 {
        host.step(DT, CharacterInput::default());
        guest.step(DT, CharacterInput::default());
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    playlibre_engine::pictures::set_folders(Vec::new());
    assert_eq!(playlibre_engine::pictures::bytes_for("union-test.obj").as_deref(), Some(shape.as_bytes()));
    guest.stop();
    assert!(playlibre_engine::pictures::bytes_for("union-test.obj").is_none());
    let _ = std::fs::remove_dir_all(dir);
}
