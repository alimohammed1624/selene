//! A small scripted Moonlight client for the tests.
#![allow(dead_code)]

use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use openssl::asn1::Asn1Time;
use openssl::bn::{BigNum, MsbOption};
use openssl::hash::MessageDigest;
use openssl::pkey::PKey;
use openssl::rsa::Rsa;
use openssl::ssl::{SslConnector, SslMethod, SslVerifyMode};
use openssl::x509::{X509, X509NameBuilder};
use selene_moonlight::crypto::{
    aes_ecb_decrypt, aes_ecb_encrypt, hex_decode, hex_encode, rsa_sign_sha256, sha256, x509_signature_bytes,
};

pub fn unique_test_dir(tag: &str) -> std::path::PathBuf {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("selene-ml-test-{tag}-{nanos}"))
}

pub fn generate_test_client_cert() -> (X509, PKey<openssl::pkey::Private>) {
    let rsa = Rsa::generate(2048).unwrap();
    let pkey = PKey::from_rsa(rsa).unwrap();
    let mut name = X509NameBuilder::new().unwrap();
    name.append_entry_by_text("CN", "Moonlight Test Client").unwrap();
    let name = name.build();
    let mut b = X509::builder().unwrap();
    b.set_version(2).unwrap();
    let mut serial = BigNum::new().unwrap();
    serial.rand(64, MsbOption::MAYBE_ZERO, false).unwrap();
    let s = serial.to_asn1_integer().unwrap();
    b.set_serial_number(&s).unwrap();
    b.set_subject_name(&name).unwrap();
    b.set_issuer_name(&name).unwrap();
    b.set_pubkey(&pkey).unwrap();
    let nb = Asn1Time::days_from_now(0).unwrap();
    let na = Asn1Time::days_from_now(365).unwrap();
    b.set_not_before(&nb).unwrap();
    b.set_not_after(&na).unwrap();
    b.sign(&pkey, MessageDigest::sha256()).unwrap();
    (b.build(), pkey)
}

pub fn http_get(port: u16, path_and_query: &str) -> String {
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let req = format!("GET {path_and_query} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
    s.write_all(req.as_bytes()).unwrap();
    let mut resp = String::new();
    s.read_to_string(&mut resp).unwrap();
    resp.split_once("\r\n\r\n").map(|(_, body)| body.to_owned()).unwrap_or(resp)
}

pub fn https_get(
    port: u16,
    path_and_query: &str,
    client_cert: &X509,
    client_key: &PKey<openssl::pkey::Private>,
) -> String {
    let mut builder = SslConnector::builder(SslMethod::tls()).unwrap();
    builder.set_verify(SslVerifyMode::NONE);
    builder.set_certificate(client_cert).unwrap();
    builder.set_private_key(client_key).unwrap();
    let connector = builder.build();
    let tcp = TcpStream::connect(("127.0.0.1", port)).unwrap();
    tcp.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut tls = connector.connect("127.0.0.1", tcp).unwrap();
    let req = format!("GET {path_and_query} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
    tls.write_all(req.as_bytes()).unwrap();
    let mut resp = String::new();
    tls.read_to_string(&mut resp).unwrap();
    resp.split_once("\r\n\r\n").map(|(_, body)| body.to_owned()).unwrap_or(resp)
}

pub fn xml_tag<'a>(xml: &'a str, tag: &str) -> &'a str {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = xml.find(&open).unwrap() + open.len();
    let end = xml[start..].find(&close).unwrap() + start;
    &xml[start..end]
}

pub fn rtsp_exchange(port: u16, raw_req: &str) -> String {
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    s.write_all(raw_req.as_bytes()).unwrap();
    let mut resp = String::new();
    // A refusal may arrive as a reset.
    let _ = s.read_to_string(&mut resp);
    resp
}

/// Pairs with a server whose PIN is 4242.
pub fn pair(http: u16) -> (X509, PKey<openssl::pkey::Private>) {
    let (cert, key) = generate_test_client_cert();
    let salt = [0x11u8; 16];
    let aes: [u8; 16] = sha256(&[&salt[..], b"4242"].concat())[..16].try_into().unwrap();
    let step = |query: String| http_get(http, &format!("/pair?uniqueid=TEST&{query}"));
    let pem = hex_encode(&cert.to_pem().unwrap());
    step(format!("phrase=getservercert&salt={}&clientcert={pem}", hex_encode(&salt)));
    let reply = step(format!("clientchallenge={}", hex_encode(&aes_ecb_encrypt(&aes, &[0x22; 16]).unwrap())));
    let reply = aes_ecb_decrypt(&aes, &hex_decode(xml_tag(&reply, "challengeresponse")).unwrap()).unwrap();
    let secret = [0x33u8; 16];
    let hash = sha256(&[&reply[32..48], &x509_signature_bytes(&cert), &secret].concat());
    step(format!("serverchallengeresp={}", hex_encode(&aes_ecb_encrypt(&aes, &hash).unwrap())));
    let proof = [&secret[..], &rsa_sign_sha256(&key, &secret).unwrap()].concat();
    let reply = step(format!("clientpairingsecret={}", hex_encode(&proof)));
    assert_eq!(xml_tag(&reply, "paired"), "1");
    (cert, key)
}
