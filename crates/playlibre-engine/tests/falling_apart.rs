use std::cell::RefCell;
use std::rc::Rc;

use playlibre_engine::session::start_on;
use playlibre_engine::{CharacterInput, PlaySession};
use playlibre_instance::{ClassKind, InstanceId, InstanceTree, Property, PropertyValue, Vec3};

const DT: f32 = 1.0 / 60.0;
const PIECES: [&str; 6] = ["Head", "Torso", "Left Arm", "Right Arm", "Left Leg", "Right Leg"];

fn floored() -> InstanceTree {
    let mut tree = InstanceTree::new();
    let floor = tree.create(ClassKind::Part, "Floor").unwrap();
    tree.set_parent(floor, Some(tree.workspace())).unwrap();
    tree.set(floor, Property::Position, PropertyValue::Vec3(Vec3::new(0.0, -0.5, 0.0))).unwrap();
    tree.set(floor, Property::Size, PropertyValue::Vec3(Vec3::new(200.0, 1.0, 200.0))).unwrap();
    tree.set(floor, Property::Anchored, PropertyValue::Bool(true)).unwrap();
    tree
}

fn places(session: &PlaySession, model: InstanceId) -> Option<Vec<Vec3>> {
    let t = session.runtime().tree().borrow();
    PIECES
        .iter()
        .map(|n| t.find_first_child(model, n).ok().flatten().and_then(|p| t.get_vec3(p, Property::Position)))
        .collect()
}

fn named(session: &PlaySession, name: &str) -> Option<InstanceId> {
    let t = session.runtime().tree().borrow();
    t.find_first_child(t.workspace(), name).ok().flatten()
}

fn assert_apart(who: &str, before: &[Vec3], after: &[Vec3]) {
    let head_y = after[0].y;
    assert!(head_y < 2.5, "{who}: the head is still up at {head_y} ({after:?})");
    let torso_head = (after[0] - after[1]).length();
    let rest = (before[0] - before[1]).length();
    let legs = (after[4] - after[5]).length();
    let rest_legs = (before[4] - before[5]).length();
    assert!(
        (torso_head - rest).abs() > 0.3 || (legs - rest_legs).abs() > 0.3,
        "{who}: still in one piece ({before:?} -> {after:?})"
    );
}

fn walking(x: f32, z: f32) -> CharacterInput {
    CharacterInput { move_dir: Vec3::new(x, 0.0, z), ..Default::default() }
}

#[test]
fn reset_while_walking_breaks_the_body_apart_whichever_way() {
    for (x, z) in [(0.0, -1.0), (0.0, 1.0), (1.0, 0.0), (-1.0, 0.0), (0.7, 0.7), (-0.7, -0.7)] {
        for keep_walking in [false, true] {
            let mut session = start_on(floored(), true).unwrap();
            for _ in 0..40 {
                session.step(DT, walking(x, z));
            }
            let c = session.character().unwrap();
            let before = places(&session, c.model).unwrap();
            session.reset_character();
            let after = if keep_walking { walking(x, z) } else { CharacterInput::default() };
            for _ in 0..120 {
                session.step(DT, after);
            }
            assert_apart(&format!("walking {x},{z}"), &before, &places(&session, c.model).unwrap());
        }
    }
}

#[test]
fn reset_breaks_the_body_apart_alone() {
    let mut session = start_on(floored(), true).unwrap();
    for _ in 0..30 {
        session.step(DT, CharacterInput::default());
    }
    let c = session.character().unwrap();
    let before = places(&session, c.model).unwrap();
    session.reset_character();
    for _ in 0..120 {
        session.step(DT, CharacterInput::default());
    }
    let after = places(&session, c.model).unwrap();
    assert_apart("alone", &before, &after);
}

fn joined() -> (PlaySession, PlaySession) {
    let tree = Rc::new(RefCell::new(floored()));
    let host = PlaySession::host(tree, 0, None, true).unwrap();
    let port = host.host_address().unwrap().port();
    let guest =
        PlaySession::join(Rc::new(RefCell::new(InstanceTree::new())), &format!("127.0.0.1:{port}"), "Bea")
            .unwrap();
    (host, guest)
}

fn both(host: &mut PlaySession, guest: &mut PlaySession, frames: usize) {
    for _ in 0..frames {
        host.step(DT, CharacterInput::default());
        guest.step(DT, CharacterInput::default());
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

fn ready(host: &mut PlaySession, guest: &mut PlaySession, names: &[&str]) {
    for _ in 0..900 {
        both(host, guest, 1);
        if host.character().is_some()
            && guest.character().is_some()
            && names.iter().all(|n| {
                [&*host, &*guest].iter().all(|s| named(s, n).is_some_and(|m| places(s, m).is_some()))
            })
        {
            both(host, guest, 60);
            return;
        }
    }
    panic!("never ready");
}

fn name_of(session: &PlaySession) -> String {
    let t = session.runtime().tree().borrow();
    t.name(session.character().unwrap().model).unwrap().to_owned()
}

#[test]
fn a_joined_player_who_resets_breaks_apart_for_everyone() {
    let (mut host, mut guest) = joined();
    for _ in 0..900 {
        both(&mut host, &mut guest, 1);
        if host.character().is_some() && guest.character().is_some() {
            break;
        }
    }
    let (hn, gn) = (name_of(&host), name_of(&guest));
    ready(&mut host, &mut guest, &[&hn, &gn]);
    let on_guest = named(&guest, &gn).unwrap();
    let on_host = named(&host, &gn).unwrap();
    for _ in 0..40 {
        host.step(DT, CharacterInput::default());
        guest.step(DT, walking(1.0, 0.0));
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    let before = places(&guest, on_guest).unwrap();
    guest.reset_character();
    both(&mut host, &mut guest, 150);
    assert_apart("guest sees", &before, &places(&guest, on_guest).unwrap());
    assert_apart("host sees", &before, &places(&host, on_host).unwrap());
}

#[test]
fn a_host_who_resets_breaks_apart_for_a_joined_player() {
    let (mut host, mut guest) = joined();
    for _ in 0..900 {
        both(&mut host, &mut guest, 1);
        if host.character().is_some() && guest.character().is_some() {
            break;
        }
    }
    let (hn, gn) = (name_of(&host), name_of(&guest));
    ready(&mut host, &mut guest, &[&hn, &gn]);
    let on_guest = named(&guest, &hn).unwrap();
    let on_host = named(&host, &hn).unwrap();
    let before = places(&host, on_host).unwrap();
    host.reset_character();
    both(&mut host, &mut guest, 150);
    assert_apart("host sees", &before, &places(&host, on_host).unwrap());
    assert_apart("guest sees", &before, &places(&guest, on_guest).unwrap());
}

#[test]
fn a_player_on_a_server_who_resets_breaks_apart() {
    let tree = Rc::new(RefCell::new(floored()));
    let mut host = PlaySession::host(tree, 0, None, false).unwrap();
    let port = host.host_address().unwrap().port();
    let mut guest =
        PlaySession::join(Rc::new(RefCell::new(InstanceTree::new())), &format!("127.0.0.1:{port}"), "Bea")
            .unwrap();
    for _ in 0..900 {
        both(&mut host, &mut guest, 1);
        if guest.character().is_some() {
            break;
        }
    }
    let gn = name_of(&guest);
    for _ in 0..900 {
        both(&mut host, &mut guest, 1);
        if named(&host, &gn).is_some_and(|m| places(&host, m).is_some()) {
            break;
        }
    }
    both(&mut host, &mut guest, 60);
    let on_guest = named(&guest, &gn).unwrap();
    let on_host = named(&host, &gn).unwrap();
    let before = places(&guest, on_guest).unwrap();
    guest.reset_character();
    both(&mut host, &mut guest, 150);
    assert_apart("host sees", &before, &places(&host, on_host).unwrap());
    assert_apart("guest sees", &before, &places(&guest, on_guest).unwrap());
}

#[test]
fn a_player_on_a_streamed_server_who_resets_breaks_apart() {
    let mut t = floored();
    let ws = t.workspace();
    t.set(ws, Property::StreamingEnabled, PropertyValue::Bool(true)).unwrap();
    let tree = Rc::new(RefCell::new(t));
    let mut host = PlaySession::host(tree, 0, None, false).unwrap();
    let port = host.host_address().unwrap().port();
    let mut guest =
        PlaySession::join(Rc::new(RefCell::new(InstanceTree::new())), &format!("127.0.0.1:{port}"), "Bea")
            .unwrap();
    for _ in 0..900 {
        both(&mut host, &mut guest, 1);
        if guest.character().is_some() {
            break;
        }
    }
    let gn = name_of(&guest);
    for _ in 0..900 {
        both(&mut host, &mut guest, 1);
        if named(&host, &gn).is_some_and(|m| places(&host, m).is_some()) {
            break;
        }
    }
    both(&mut host, &mut guest, 60);
    let on_guest = named(&guest, &gn).unwrap();
    let on_host = named(&host, &gn).unwrap();
    let before = places(&guest, on_guest).unwrap();
    guest.reset_character();
    both(&mut host, &mut guest, 150);
    assert_apart("host sees", &before, &places(&host, on_host).unwrap());
    assert_apart("guest sees", &before, &places(&guest, on_guest).unwrap());
}
