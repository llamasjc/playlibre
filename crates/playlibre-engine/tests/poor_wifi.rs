//! Joined games on weak Wi-Fi: key exchanges that take many seconds, and
//! connections that drop and come back. The player must keep seeing the
//! world they had (never an empty sky) and get back in by themselves.
//!
//! The network is pretended by [`playlibre_engine::weather::Proxy`] on this machine.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use playlibre_engine::weather::{Proxy, Weather};
use playlibre_engine::{CharacterInput, PlaySession};
use playlibre_instance::{ClassKind, InstanceId, InstanceTree, Property, PropertyValue, Vec3};

const DT: f32 = 1.0 / 60.0;

fn add(tree: &mut InstanceTree, class: ClassKind, parent: InstanceId, name: &str) -> InstanceId {
    let id = tree.create(class, name).unwrap();
    tree.set_parent(id, Some(parent)).unwrap();
    id
}

/// A floor, a spawn and a few hundred blocks to look at.
fn game() -> InstanceTree {
    let mut tree = InstanceTree::new();
    let ws = tree.workspace();
    let floor = add(&mut tree, ClassKind::Part, ws, "Floor");
    tree.set(floor, Property::Position, PropertyValue::Vec3(Vec3::new(0.0, -0.5, 0.0))).unwrap();
    tree.set(floor, Property::Size, PropertyValue::Vec3(Vec3::new(400.0, 1.0, 400.0))).unwrap();
    tree.set(floor, Property::Anchored, PropertyValue::Bool(true)).unwrap();
    let spawn = add(&mut tree, ClassKind::SpawnLocation, ws, "Spawn");
    tree.set(spawn, Property::Size, PropertyValue::Vec3(Vec3::new(6.0, 1.0, 6.0))).unwrap();
    tree.set(spawn, Property::Position, PropertyValue::Vec3(Vec3::new(0.0, 0.5, 0.0))).unwrap();
    tree.set(spawn, Property::Anchored, PropertyValue::Bool(true)).unwrap();
    let town = add(&mut tree, ClassKind::Folder, ws, "Town");
    for i in 0..400 {
        let block = add(&mut tree, ClassKind::Part, town, &format!("Block{i}"));
        let at = Vec3::new((i % 20) as f32 * 8.0 - 80.0, 2.0, (i / 20) as f32 * 8.0 - 80.0);
        tree.set(block, Property::Position, PropertyValue::Vec3(at)).unwrap();
        tree.set(block, Property::Anchored, PropertyValue::Bool(true)).unwrap();
    }
    tree
}

fn host_game() -> PlaySession {
    PlaySession::host(Rc::new(RefCell::new(game())), 0, None, true).unwrap()
}

fn host_addr(host: &PlaySession) -> std::net::SocketAddr {
    let port = host.host_address().unwrap().port();
    format!("127.0.0.1:{port}").parse().unwrap()
}

fn join(address: &str, name: &str) -> PlaySession {
    PlaySession::join(Rc::new(RefCell::new(InstanceTree::new())), address, name).unwrap()
}

/// The blocks a session's world has: what the player sees of the town.
fn blocks(session: &PlaySession) -> usize {
    let t = session.runtime().tree().borrow();
    let Some(town) = t.find_first_child(t.workspace(), "Town").ok().flatten() else { return 0 };
    t.children(town).map_or(0, |c| c.len())
}

fn step_all(sessions: &mut [&mut PlaySession]) {
    for s in sessions.iter_mut() {
        s.step(DT, CharacterInput::default());
    }
    std::thread::sleep(Duration::from_millis(2));
}

fn wait(
    sessions: &mut [&mut PlaySession],
    seconds: f32,
    what: &str,
    done: impl Fn(&[&mut PlaySession]) -> bool,
) {
    let until = Instant::now() + Duration::from_secs_f32(seconds);
    while Instant::now() < until {
        step_all(sessions);
        if done(sessions) {
            return;
        }
    }
    panic!("gave up waiting for {what}");
}

fn log_of(session: &mut PlaySession) -> Vec<String> {
    session.take_log().into_iter().map(|l| l.text).collect()
}

/// A weak connection can hold up the key exchange for well over ten
/// seconds. That used to count as "a different version of PlayLibre": the
/// join gave up, the loading screen went, the world stayed empty (all sky),
/// and the game never tried again.
#[test]
fn a_slow_key_exchange_is_a_weak_network_not_another_version() {
    let mut host = host_game();
    let proxy = Proxy::start(host_addr(&host), Weather::AWFUL, 11);
    proxy.hold(Duration::from_secs(14));
    let mut guest = join(&proxy.address(), "Patient");
    wait(&mut [&mut host, &mut guest], 60.0, "the slow join to finish", |s| {
        s[1].arrived() || s[1].disconnected()
    });
    let log = log_of(&mut guest);
    assert!(!guest.wrong_version(), "a slow network was taken for another version: {log:#?}");
    assert!(guest.arrived(), "the join didn't finish: {log:#?}");
    assert_eq!(blocks(&guest), 400);
}

/// Even when the key exchange runs out of time altogether, it is the
/// network's fault: the game can try again.
#[test]
fn a_key_exchange_that_never_finishes_can_be_tried_again() {
    let mut host = host_game();
    let proxy = Proxy::start(host_addr(&host), Weather::CLEAR, 12);
    proxy.vanish();
    let mut guest = join(&proxy.address(), "Stuck");
    wait(&mut [&mut host, &mut guest], 45.0, "the key exchange to give up", |s| s[1].disconnected());
    assert!(!guest.wrong_version());
    assert!(guest.can_reconnect());
}

/// The connection drops in the middle of a game and comes back on a still
/// weak network. The player keeps seeing the town the whole time, and the
/// game comes back by itself.
#[test]
fn a_dropped_player_keeps_the_world_on_screen_while_coming_back() {
    let mut host = host_game();
    let proxy = Proxy::start(host_addr(&host), Weather::STORMY, 13);
    let mut guest = join(&proxy.address(), "Bounce");
    guest.set_silence_limit(Duration::from_secs(3));
    wait(&mut [&mut host, &mut guest], 30.0, "Bounce to join", |s| s[1].arrived());
    assert_eq!(blocks(&guest), 400);

    proxy.vanish();
    wait(&mut [&mut host, &mut guest], 15.0, "the drop to be noticed", |s| s[1].disconnected());
    assert!(guest.can_reconnect());
    assert_eq!(blocks(&guest), 400, "the world went when the connection dropped");

    // A first try while the network is still down drops as well, and
    // leaves the world alone.
    let mut first = guest.rejoin().unwrap();
    first.set_silence_limit(Duration::from_secs(3));
    wait(&mut [&mut host, &mut guest, &mut first], 45.0, "the first try to drop", |s| s[2].disconnected());
    assert!(first.can_reconnect(), "{:#?}", log_of(&mut first));
    assert_eq!(blocks(&guest), 400);

    proxy.heal();
    proxy.set_weather(Weather::AWFUL);
    let mut again = guest.rejoin().unwrap();
    let began = Instant::now();
    let mut steps = 0;
    while !again.arrived() {
        assert!(began.elapsed() < Duration::from_secs(60), "never came back: {:#?}", log_of(&mut again));
        assert!(!again.disconnected(), "the second try dropped: {:#?}", log_of(&mut again));
        step_all(&mut [&mut host, &mut guest, &mut again]);
        assert_eq!(blocks(&guest), 400, "the world on screen emptied while coming back");
        steps += 1;
    }
    assert!(steps > 1);
    assert_eq!(blocks(&again), 400, "the new world arrived whole");
    // The host has the player once: the old connection was let go.
    wait(&mut [&mut host, &mut again], 30.0, "the host to let the old connection go", |s| {
        s[0].joined_count() == 1
    });
}
