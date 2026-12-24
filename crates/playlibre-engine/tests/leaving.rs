//! Players who close the game leave the host's game at once, and ones that
//! go silent (even halfway through a message) are let go soon after. The
//! relay here passes bytes along like the internet tunnel does, which
//! doesn't pass a hang-up on to the host straight away.

use std::cell::RefCell;
use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use playlibre_engine::PlaySession;
use playlibre_engine::character::CharacterInput;
use playlibre_instance::InstanceTree;

const DT: f32 = 1.0 / 60.0;

/// Passes one connection between a joining computer and the host. A
/// hang-up from the joining side is never passed on; after
/// [`go_quiet_mid_message`](Self::go_quiet_mid_message) nothing more
/// reaches the host but the start of a message.
struct Relay {
    address: SocketAddr,
    quiet: Arc<AtomicBool>,
}

impl Relay {
    fn start(host: SocketAddr) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let quiet = Arc::new(AtomicBool::new(false));
        let quiet_up = quiet.clone();
        std::thread::spawn(move || {
            let (mut guest, _) = listener.accept().unwrap();
            let mut to_host = TcpStream::connect(host).unwrap();
            let (mut guest_back, mut from_host) = (guest.try_clone().unwrap(), to_host.try_clone().unwrap());
            std::thread::spawn(move || {
                let mut buf = [0u8; 16 * 1024];
                while let Ok(n) = from_host.read(&mut buf) {
                    if n == 0 || guest_back.write_all(&buf[..n]).is_err() {
                        break;
                    }
                }
                let _ = guest_back.shutdown(Shutdown::Both);
            });
            let mut buf = [0u8; 16 * 1024];
            loop {
                match guest.read(&mut buf) {
                    Ok(n) if n > 0 => {
                        if quiet_up.load(Ordering::Relaxed) {
                            // The length of a frame, and a little of it.
                            let _ = to_host.write_all(&[0x7f, 0x7f, 1, 2, 3]);
                            break;
                        }
                        if to_host.write_all(&buf[..n]).is_err() {
                            break;
                        }
                    }
                    _ => break,
                }
            }
            // Keep the host's side open, as a tunnel waiting on a lost
            // connection does.
            std::thread::sleep(Duration::from_secs(60));
            drop(to_host);
        });
        Self { address, quiet }
    }

    fn go_quiet_mid_message(&self) {
        self.quiet.store(true, Ordering::Relaxed);
    }
}

fn host() -> PlaySession {
    PlaySession::host(Rc::new(RefCell::new(InstanceTree::new())), 0, None, true).unwrap()
}

fn join(address: SocketAddr, name: &str) -> PlaySession {
    PlaySession::join(Rc::new(RefCell::new(InstanceTree::new())), &address.to_string(), name).unwrap()
}

fn step_until(
    host: &mut PlaySession,
    guest: Option<&mut PlaySession>,
    seconds: f32,
    done: impl Fn(&PlaySession) -> bool,
) -> bool {
    let until = Instant::now() + Duration::from_secs_f32(seconds);
    let mut guest = guest;
    while Instant::now() < until {
        host.step(DT, CharacterInput::default());
        if let Some(g) = guest.as_deref_mut() {
            g.step(DT, CharacterInput::default());
        }
        if done(host) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    false
}

#[test]
fn a_player_who_closes_the_game_leaves_at_once() {
    let mut host = host();
    host.set_silence_limit(Duration::from_secs(60));
    let relay = Relay::start(host.host_address().unwrap());
    let mut guest = join(relay.address, "Closer");
    assert!(
        step_until(&mut host, Some(&mut guest), 20.0, |h| h.joined_players().len() == 1),
        "the player joined"
    );
    let _ = relay;
    // Closing the app stops the game and drops it.
    guest.stop();
    drop(guest);
    let started = Instant::now();
    assert!(
        step_until(&mut host, None, 5.0, |h| h.joined_players().is_empty()),
        "the player is still in the game"
    );
    assert!(started.elapsed() < Duration::from_secs(2), "leaving took {:?}", started.elapsed());
    let log: Vec<String> = host.take_log().into_iter().map(|l| l.text).collect();
    assert!(log.iter().any(|l| l.contains("Closer left")), "{log:?}");
}

#[test]
fn a_player_gone_quiet_halfway_through_a_message_is_let_go() {
    let mut host = host();
    host.set_silence_limit(Duration::from_secs(2));
    let relay = Relay::start(host.host_address().unwrap());
    let mut guest = join(relay.address, "Halfway");
    guest.set_silence_limit(Duration::from_secs(60));
    assert!(
        step_until(&mut host, Some(&mut guest), 20.0, |h| h.joined_players().len() == 1),
        "the player joined"
    );
    relay.go_quiet_mid_message();
    // The guest keeps running (its keep-alives trigger the half message),
    // but nothing whole reaches the host again.
    assert!(
        step_until(&mut host, Some(&mut guest), 10.0, |h| h.joined_players().is_empty()),
        "a half message kept a silent player in the game"
    );
}
