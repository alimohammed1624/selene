//! What the server refuses, and that nothing a stranger sends stops it.

use std::io::{Read, Write};
use std::net::{TcpStream, UdpSocket};
use std::time::{Duration, Instant};

use selene_moonlight::crypto::{aes_gcm_decrypt, aes_gcm_encrypt, hex_encode};
use selene_moonlight::*;

mod common;
use common::*;

const KEY: [u8; 16] = [0xA5; 16];

fn server(port: u16, encryption: EncryptionPolicy) -> MoonlightServer {
    MoonlightServer::start(MoonlightConfig {
        ports: MoonlightPorts::from_http_port(port),
        state_dir: Some(unique_test_dir(&port.to_string())),
        auto_pin: Some("4242".into()),
        encryption,
        ..Default::default()
    })
    .unwrap()
}

fn launch(more: &str) -> String {
    format!("/launch?appid=1&mode=1280x720x60&rikey={}&rikeyid=5{more}", hex_encode(&KEY))
}

fn nonce(number: u32, mark: &[u8; 2]) -> [u8; 12] {
    let mut nonce = [0; 12];
    nonce[..4].copy_from_slice(&number.to_le_bytes());
    nonce[10..].copy_from_slice(mark);
    nonce
}

/// Sends one encrypted setup request. None when the server hangs up instead of answering.
fn sealed(port: u16, number: u32, request: &str) -> Option<String> {
    let (tag, data) = aes_gcm_encrypt(&KEY, &nonce(number, b"CR"), request.as_bytes()).unwrap();
    let mut message = (data.len() as u32 | 1 << 31).to_be_bytes().to_vec();
    message.extend_from_slice(&number.to_be_bytes());
    message.extend_from_slice(&tag);
    message.extend_from_slice(&data);
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    stream.write_all(&message).unwrap();
    let mut reply = Vec::new();
    let _ = stream.read_to_end(&mut reply);
    let number = u32::from_be_bytes(reply.get(4..8)?.try_into().unwrap());
    let plain = aes_gcm_decrypt(&KEY, &nonce(number, b"HR"), reply[8..24].try_into().unwrap(), &reply[24..]).unwrap();
    Some(String::from_utf8(plain).unwrap())
}

fn announce(flags: u32) -> String {
    let body = format!("a=x-ss-general.encryptionEnabled:{flags}\r\n");
    format!("ANNOUNCE streamid=control/13/0 RTSP/1.0\r\nCSeq: 3\r\nContent-length: {}\r\n\r\n{body}", body.len())
}

fn started(server: &MoonlightServer) -> Option<MoonlightActiveSession> {
    server.poll_events().into_iter().find_map(|event| match event {
        MoonlightEvent::SessionStarted(session) => Some(session),
        _ => None,
    })
}

#[test]
fn a_client_that_cant_encrypt_is_refused_at_every_step() {
    let server = server(22989, EncryptionPolicy::RequireAlways);
    let ports = server.ports();
    let (cert, key) = pair(ports.http);

    let reply = https_get(ports.https, &launch(""), &cert, &key);
    assert!(reply.contains("status_code=\"403\"") && !reply.contains("sessionUrl0"), "{reply}");

    let reply = https_get(ports.https, &launch("&corever=1"), &cert, &key);
    assert!(xml_tag(&reply, "sessionUrl0").starts_with("rtspenc://"));
    // Falling back to the plain setup is not possible.
    assert_eq!(rtsp_exchange(ports.rtsp, "OPTIONS / RTSP/1.0\r\nCSeq: 1\r\n\r\n"), "");

    let options = "OPTIONS / RTSP/1.0\r\nCSeq: 1\r\n\r\n";
    for flags in [0, 1, 3, 5, 6] {
        https_get(ports.https, &launch("&corever=1"), &cert, &key);
        assert!(sealed(ports.rtsp, 0, options).unwrap().starts_with("RTSP/1.0 200"));
        let describe = sealed(ports.rtsp, 1, "DESCRIBE / RTSP/1.0\r\nCSeq: 2\r\n\r\n").unwrap();
        assert!(describe.contains("encryptionSupported:7") && describe.contains("encryptionRequested:7"));
        assert_eq!(sealed(ports.rtsp, 2, &announce(flags)), None, "flags {flags}");
        assert_eq!(sealed(ports.rtsp, 3, "PLAY / RTSP/1.0\r\nCSeq: 4\r\n\r\n"), None);
        assert!(started(&server).is_none() && server.active_session().is_none());
    }

    https_get(ports.https, &launch("&corever=1"), &cert, &key);
    sealed(ports.rtsp, 0, options).unwrap();
    sealed(ports.rtsp, 1, &announce(7)).unwrap();
    // Before PLAY nothing has started; after it, the same launch can't be used again.
    assert!(started(&server).is_none());
    assert!(sealed(ports.rtsp, 2, "PLAY / RTSP/1.0\r\nCSeq: 4\r\n\r\n").is_some());
    let session = started(&server).unwrap();
    assert!(session.video_encrypted && session.audio_encrypted);
    assert_eq!(sealed(ports.rtsp, 3, "PLAY / RTSP/1.0\r\nCSeq: 5\r\n\r\n"), None);

    // This client never opens its control stream, so the session must not stay for ever.
    let begin = Instant::now();
    while server.active_session().is_some() {
        assert!(begin.elapsed() < Duration::from_secs(12));
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(
        server
            .poll_events()
            .iter()
            .any(|event| matches!(event, MoonlightEvent::SessionEnded { reason: DisconnectReason::TimedOut, .. }))
    );
}

#[test]
fn strangers_cant_launch_or_unpair() {
    let server = server(23989, EncryptionPolicy::default());
    let ports = server.ports();
    let (cert, key) = pair(ports.http);
    let (other_cert, other_key) = generate_test_client_cert();
    for path in [launch("&corever=1"), "/applist".into(), "/cancel".into(), "/unpair?uniqueid=TEST".into()] {
        let reply = https_get(ports.https, &path, &other_cert, &other_key);
        assert!(!reply.contains("status_code=\"200\""), "{path}: {reply}");
    }
    http_get(ports.http, "/unpair?uniqueid=TEST");
    assert_eq!(server.paired_clients().len(), 1);
    // Nobody can stream with a missing or broken key.
    for query in ["", "&rikey=", "&rikey=00", "&rikey=zz", "&rikey=00112233445566778899aabbccddeeff"] {
        let reply = https_get(ports.https, &format!("/launch?appid=1&mode=1280x720x60{query}"), &cert, &key);
        assert!(!reply.contains("sessionUrl0"), "{query}");
    }
    assert_eq!(rtsp_exchange(ports.rtsp, "OPTIONS / RTSP/1.0\r\nCSeq: 1\r\n\r\n"), "");
    https_get(ports.https, "/unpair?uniqueid=anything", &cert, &key);
    assert_eq!(server.paired_clients().len(), 0);
}

#[test]
fn garbage_doesnt_stop_the_server() {
    let server = server(24989, EncryptionPolicy::RequireAlways);
    let ports = server.ports();
    let (cert, key) = pair(ports.http);
    https_get(ports.https, &launch("&corever=1"), &cert, &key);
    let mut random = 7u64;
    let mut noise = |length: usize| -> Vec<u8> {
        let mut next = || {
            random = random.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            (random >> 40) as u8
        };
        (0..length).map(|_| next()).collect()
    };
    let mut attacks: Vec<Vec<u8>> = [0, 1, 7, 24, 100, 5000].iter().map(|length| noise(*length)).collect();
    attacks.push([&[0xFF; 24][..], &noise(3000)].concat()); // a sealed message of 2 GB
    attacks.push(b"GET /pair?uniqueid=%ZZ&salt=%&clientcert=0 HTTP/1.1\r\n\r\n".to_vec());
    for length in ["99999999999", "-1", "18446744073709551615", "x"] {
        attacks.push(format!("POST / HTTP/1.1\r\nContent-Length: {length}\r\n\r\n").into_bytes());
    }
    for query in [
        "phrase=getservercert&salt=0&clientcert=0",
        "clientchallenge=00",
        "serverchallengeresp=",
        "clientpairingsecret=00",
    ] {
        attacks.push(format!("GET /pair?{query} HTTP/1.1\r\n\r\n").into_bytes());
    }
    for port in [ports.http, ports.https, ports.rtsp] {
        for attack in &attacks {
            let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
            let _ = stream.write_all(attack);
        }
    }
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    for port in [ports.video, ports.audio, ports.control] {
        for length in 0..600 {
            socket.send_to(&noise(length), ("127.0.0.1", port)).unwrap();
        }
    }
    std::thread::sleep(Duration::from_millis(300));
    assert!(http_get(ports.http, "/serverinfo").contains("<hostname>"));
    // And a proper client still gets its stream.
    https_get(ports.https, &launch("&corever=1"), &cert, &key);
    assert!(sealed(ports.rtsp, 0, "OPTIONS / RTSP/1.0\r\nCSeq: 1\r\n\r\n").is_some());
}

#[test]
fn garbage_on_the_control_port_doesnt_hurt_a_session() {
    let server = server(26989, EncryptionPolicy::RequireAlways);
    let ports = server.ports();
    let (cert, key) = pair(ports.http);
    let play = || {
        https_get(ports.https, &launch("&corever=1"), &cert, &key);
        sealed(ports.rtsp, 0, "OPTIONS / RTSP/1.0\r\nCSeq: 1\r\n\r\n").unwrap();
        sealed(ports.rtsp, 1, &announce(7)).unwrap();
        sealed(ports.rtsp, 2, "PLAY / RTSP/1.0\r\nCSeq: 4\r\n\r\n").unwrap();
    };
    play();
    let session = started(&server).unwrap();
    let mut random = 3u64;
    let mut next = || {
        random = random.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        (random >> 40) as u8
    };
    // Datagrams of a few "connections" that look like ENet: a peer number, then commands with
    // random contents. Now and then a whole random one.
    let sockets: Vec<_> = (0..6).map(|_| UdpSocket::bind("127.0.0.1:0").unwrap()).collect();
    for n in 0..60_000usize {
        let mut data: Vec<u8> = (0..usize::from(next())).map(|_| next()).collect();
        if n % 8 != 0 && data.len() > 8 {
            // To peer 0-3 or to nobody yet, with or without a time.
            (data[0], data[1]) = if n % 3 == 0 { (0x8F, 0xFF) } else { (next() & 0x80, next() & 3) };
            let command = if data[0] & 0x80 != 0 { 4 } else { 2 };
            data[command] = data[command] & 0xC0 | (next() % 14);
            data[command + 1] %= 4;
        }
        sockets[n % 6].send_to(&data, ("127.0.0.1", ports.control)).unwrap();
        if n % 500 == 0 {
            std::thread::sleep(Duration::from_millis(8));
        }
    }
    // Nothing of this proves to know the key, so nobody connected and no input arrived.
    assert!(server.input_receiver().try_recv().is_err());
    assert_eq!(server.active_session().map(|active| active.session_id), Some(session.session_id));
    play();
    assert!(server.active_session().is_some_and(|active| active.session_id != session.session_id));
}
