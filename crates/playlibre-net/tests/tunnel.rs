//! Bytes go both ways through a host tunnel and a join tunnel on this
//! computer, with no relay or lookup servers.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream, UdpSocket};
use std::time::{Duration, Instant};

use playlibre_net::{HostTunnel, Identity, JoinTunnel, Network};

#[test]
fn a_joiner_reaches_the_host_game() {
    // Stands in for the hosted game: echoes one line back in capitals.
    let game = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = game.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = game.accept().unwrap();
        let mut buf = [0u8; 64];
        let n = stream.read(&mut buf).unwrap();
        stream.write_all(&buf[..n].to_ascii_uppercase()).unwrap();
    });

    let host = HostTunnel::start(&Identity::generate(), Network::LocalOnly, port).unwrap();
    let start = Instant::now();
    let code = loop {
        if let Some(code) = host.code() {
            break code;
        }
        assert!(host.error().is_none(), "{:?}", host.error());
        assert!(start.elapsed() < Duration::from_secs(10), "no join code");
        std::thread::sleep(Duration::from_millis(20));
    };

    let join = JoinTunnel::start(&Identity::generate(), Network::LocalOnly, &code).unwrap();
    let mut player = TcpStream::connect(join.local_addr()).unwrap();
    player.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    player.write_all(b"hello host\n").unwrap();
    let mut reply = [0u8; 64];
    let n = player.read(&mut reply).unwrap();
    assert_eq!(&reply[..n], b"HELLO HOST\n", "{:?}", join.error());
    assert!(join.connected());
    server.join().unwrap();
}

#[test]
fn the_host_learns_who_really_joined() {
    let game = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = game.local_addr().unwrap().port();
    let host = HostTunnel::start(&Identity::generate(), Network::LocalOnly, port).unwrap();
    let who = host.guest_lookup();
    let start = Instant::now();
    let code = loop {
        if let Some(code) = host.code() {
            break code;
        }
        assert!(start.elapsed() < Duration::from_secs(10), "no join code");
        std::thread::sleep(Duration::from_millis(20));
    };
    let ana = Identity::generate();
    let join = JoinTunnel::start(&ana, Network::LocalOnly, &code).unwrap();
    let mut player = TcpStream::connect(join.local_addr()).unwrap();
    player.write_all(b"hi\n").unwrap();
    let (mut stream, from) = game.accept().unwrap();
    let mut buf = [0u8; 8];
    let _ = stream.read(&mut buf).unwrap();
    assert_eq!(who(from), Some(ana.player_id()), "the tunnel vouches for the joiner's key");
    // Anything that didn't come through the tunnel is nobody in particular.
    let direct = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let (_, from_direct) = game.accept().unwrap();
    assert_eq!(who(from_direct), None);
    drop(direct);
}

#[test]
fn the_games_datagrams_go_through_too() {
    // Stands in for the hosted game: a connection, and datagrams on the
    // same port, each echoed back in capitals.
    let game = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = game.local_addr().unwrap().port();
    let game_udp = UdpSocket::bind(("127.0.0.1", port)).unwrap();
    let echo = std::thread::spawn(move || {
        let (_stream, _) = game.accept().unwrap();
        game_udp.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let mut buf = [0u8; 4096];
        for _ in 0..2 {
            let (n, from) = game_udp.recv_from(&mut buf).unwrap();
            game_udp.send_to(&buf[..n].to_ascii_uppercase(), from).unwrap();
        }
    });

    let host = HostTunnel::start(&Identity::generate(), Network::LocalOnly, port).unwrap();
    let start = Instant::now();
    let code = loop {
        if let Some(code) = host.code() {
            break code;
        }
        assert!(start.elapsed() < Duration::from_secs(10), "no join code");
        std::thread::sleep(Duration::from_millis(20));
    };
    let join = JoinTunnel::start(&Identity::generate(), Network::LocalOnly, &code).unwrap();
    let _player = TcpStream::connect(join.local_addr()).unwrap();
    let udp = UdpSocket::bind("127.0.0.1:0").unwrap();
    udp.connect(join.local_addr()).unwrap();
    udp.set_read_timeout(Some(Duration::from_millis(200))).unwrap();
    let mut buf = [0u8; 4096];
    // A short one, and one longer than the smallest QUIC paths carry.
    for message in [b"a short datagram".to_vec(), vec![b'z'; 1400]] {
        let start = Instant::now();
        let back = loop {
            // Datagrams may be lost; the game would send again, so do we.
            udp.send(&message).unwrap();
            if let Ok(n) = udp.recv(&mut buf) {
                break buf[..n].to_vec();
            }
            assert!(start.elapsed() < Duration::from_secs(10), "no echo: {:?}", join.error());
        };
        assert_eq!(back, message.to_ascii_uppercase());
    }
    echo.join().unwrap();
}

/// On weak Wi-Fi the game's connection drops and it connects again. The
/// tunnel used to serve one connection only, so with a join code a dropped
/// game could never come back.
#[test]
fn a_game_whose_connection_dropped_comes_back_through_the_same_tunnel() {
    let game = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = game.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        for _ in 0..2 {
            let (mut stream, _) = game.accept().unwrap();
            let mut buf = [0u8; 64];
            let n = stream.read(&mut buf).unwrap();
            stream.write_all(&buf[..n].to_ascii_uppercase()).unwrap();
        }
    });
    let host = HostTunnel::start(&Identity::generate(), Network::LocalOnly, port).unwrap();
    let start = Instant::now();
    let code = loop {
        if let Some(code) = host.code() {
            break code;
        }
        assert!(start.elapsed() < Duration::from_secs(10), "no join code");
        std::thread::sleep(Duration::from_millis(20));
    };
    let join = JoinTunnel::start(&Identity::generate(), Network::LocalOnly, &code).unwrap();
    for line in [&b"first time\n"[..], b"back again\n"] {
        let mut player = TcpStream::connect(join.local_addr()).unwrap();
        player.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        player.write_all(line).unwrap();
        let mut reply = [0u8; 64];
        let n = player.read(&mut reply).unwrap();
        assert_eq!(&reply[..n], line.to_ascii_uppercase().as_slice(), "{:?}", join.error());
        // The game gives up on this connection.
        drop(player);
    }
    server.join().unwrap();
}
