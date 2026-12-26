//! Alone in its file, because it counts the threads of the process.

use std::io::Write;
use std::net::{TcpListener, TcpStream, UdpSocket};
use std::time::{Duration, Instant};

use selene_moonlight::crypto::hex_encode;
use selene_moonlight::*;

mod common;

fn threads() -> usize {
    std::fs::read_dir("/proc/self/task").unwrap().count()
}

#[test]
fn dropping_the_server_ends_everything() {
    let before = threads();
    let ports = MoonlightPorts::from_http_port(20989);
    let server = MoonlightServer::start(MoonlightConfig {
        ports,
        state_dir: Some(common::unique_test_dir("shutdown")),
        enable_builtin_pin_admin: true,
        ..Default::default()
    })
    .unwrap();
    let all = [ports.http, ports.https, ports.rtsp, ports.pin_admin];
    // Connections that say nothing, and one that waits for a PIN nobody types.
    let quiet: Vec<_> = all.iter().map(|port| TcpStream::connect(("127.0.0.1", *port)).unwrap()).collect();
    let mut pairing = TcpStream::connect(("127.0.0.1", ports.http)).unwrap();
    let (cert, _) = common::generate_test_client_cert();
    let query = format!("salt={}&clientcert={}", hex_encode(&[1; 16]), hex_encode(&cert.to_pem().unwrap()));
    write!(pairing, "GET /pair?uniqueid=A&phrase=getservercert&{query} HTTP/1.1\r\n\r\n").unwrap();
    while server.pairing().pending_request().is_none() {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(threads() > before + 5);

    let begin = Instant::now();
    drop(server);
    assert!(begin.elapsed() < Duration::from_secs(1), "{:?}", begin.elapsed());
    assert_eq!(threads(), before);
    drop((quiet, pairing));
    for port in [ports.video, ports.control, ports.audio] {
        UdpSocket::bind(("127.0.0.1", port)).unwrap();
    }
    for port in all {
        TcpListener::bind(("127.0.0.1", port)).unwrap();
    }
}
