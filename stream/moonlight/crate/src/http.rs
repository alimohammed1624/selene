use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use openssl::ssl::{SslAcceptor, SslMethod, SslVerifyMode};
use openssl::x509::X509;
use tracing::{debug, info};

use crate::MoonlightAppEntry;
use crate::crypto::hex_decode;
use crate::identity::ServerIdentity;
use crate::net::{TcpLimits, TcpService, is_same_pc};
use crate::pairing::PairingManager;
use crate::rtsp::{self, PendingLaunchParams, Setup};
use crate::session::SessionKey;
use crate::types::{EncryptionPolicy, Protection, VideoCodec};

pub struct HttpSharedState {
    pub hostname: String,
    pub http_port: u16,
    pub https_port: u16,
    pub rtsp_port: u16,
    pub default_width: u32,
    pub default_height: u32,
    pub default_fps: u32,
    pub identity: Arc<ServerIdentity>,
    pub pairing: Arc<PairingManager>,
    pub apps: RwLock<Vec<MoonlightAppEntry>>,
    pub current_game_id: AtomicU32,
    pub codecs: Vec<VideoCodec>,
    pub encryption: EncryptionPolicy,
    pub setup: Setup,
    pub on_launch_app: Arc<dyn Fn(String) + Send + Sync>,
    pub on_cancel_session: Arc<dyn Fn() + Send + Sync>,
}

pub struct MoonlightHttpServers {
    services: Vec<TcpService>,
}

impl MoonlightHttpServers {
    pub fn start(
        bind_ip: IpAddr,
        http_port: u16,
        https_port: u16,
        pin_admin_port: Option<u16>,
        shared: Arc<HttpSharedState>,
    ) -> Result<Self> {
        // A pairing request stays open until the user has typed the PIN, up to two minutes.
        let limits = |seconds| TcpLimits { clients: 64, clients_per_ip: 16, lifetime: Duration::from_secs(seconds) };

        // 1. Plain HTTP (47989): /serverinfo and the first four steps of /pair.
        let state = shared.clone();
        let http = TcpService::start(
            "moonlight-http",
            SocketAddr::new(bind_ip, http_port),
            limits(130),
            move |stream, peer| handle_plain_http(stream, peer, &state),
        )?;

        // 2. HTTPS (47984): everything else, for paired clients.
        let mut acceptor = SslAcceptor::mozilla_intermediate_v5(SslMethod::tls())?;
        acceptor.set_private_key(&shared.identity.pkey)?;
        acceptor.set_certificate(&shared.identity.cert)?;
        // Client certificates are self-signed. TLS proves that the client has the key, and the
        // handlers compare the certificate with the paired ones.
        acceptor.set_verify_callback(SslVerifyMode::PEER, |_preverify_ok, _ctx| true);
        let acceptor = acceptor.build();
        let state = shared.clone();
        let https = TcpService::start(
            "moonlight-https",
            SocketAddr::new(bind_ip, https_port),
            limits(20),
            move |stream, peer| handle_https(stream, peer, &acceptor, &state),
        )?;
        let mut services = vec![http, https];

        // 3. Optional page for typing the PIN, only for this computer.
        if let Some(port) = pin_admin_port {
            let addr = SocketAddr::new(IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), port);
            services.push(TcpService::start("moonlight-pin", addr, limits(10), move |stream, _| {
                handle_pin_admin(stream, &shared);
            })?);
            info!(url = format!("http://{addr}/"), "PIN page ready");
        }
        Ok(Self { services })
    }

    pub fn shutdown(&self) {
        self.services.iter().for_each(TcpService::stop);
    }
}

fn handle_plain_http(mut stream: TcpStream, peer: SocketAddr, shared: &HttpSharedState) {
    let local_ip = stream.local_addr().map(|a| a.ip().to_string()).unwrap_or_else(|_| "127.0.0.1".into());

    let Some(req) = read_http_request(&mut stream) else {
        return;
    };
    debug!(%peer, path = %req.path, "Moonlight HTTP request");

    let (status, content_type, body) = match req.path.as_str() {
        "/serverinfo" => ("200 OK", "application/xml", build_serverinfo_xml(shared, &local_ip, None).into_bytes()),
        "/pair" => ("200 OK", "application/xml", shared.pairing.handle_http_pair(&req.query).into_bytes()),
        _ => ("404 Not Found", "text/plain", b"Not Found".to_vec()),
    };
    let _ = write_http_response(&mut stream, status, content_type, &body);
}

fn handle_https(stream: TcpStream, peer: SocketAddr, acceptor: &SslAcceptor, shared: &HttpSharedState) {
    let Ok(local) = stream.local_addr() else { return };
    let local_ip = local.ip().to_string();

    let mut tls = match acceptor.accept(stream) {
        Ok(s) => s,
        Err(e) => {
            debug!(%peer, error = %e, "Moonlight HTTPS TLS handshake failed");
            return;
        }
    };

    let peer_cert: Option<X509> = tls.ssl().peer_certificate();
    let is_paired = peer_cert.as_ref().map(|c| shared.identity.is_cert_paired(c)).unwrap_or(false);

    let Some(req) = read_http_request(&mut tls) else {
        return;
    };
    debug!(%peer, path = %req.path, is_paired, "Moonlight HTTPS request");

    let (status, content_type, body) = match req.path.as_str() {
        "/serverinfo" => {
            ("200 OK", "application/xml", build_serverinfo_xml(shared, &local_ip, peer_cert.as_ref()).into_bytes())
        }
        "/pair" => {
            ("200 OK", "application/xml", shared.pairing.handle_https_pair_challenge(peer_cert.as_ref()).into_bytes())
        }
        "/unpair" if is_paired => {
            // A client may remove itself, nobody else.
            if let Some(cert) = &peer_cert {
                let _ = shared.identity.remove_paired_cert(cert);
            }
            (
                "200 OK",
                "application/xml",
                b"<?xml version=\"1.0\" encoding=\"utf-8\"?><root status_code=\"200\"></root>".to_vec(),
            )
        }
        "/applist" => {
            if !is_paired {
                ("401 Unauthorized", "application/xml", unauthorized_xml())
            } else {
                ("200 OK", "application/xml", build_applist_xml(shared).into_bytes())
            }
        }
        "/appasset" if is_paired => {
            let app_num = req.query.get("appid").and_then(|s| s.parse::<u32>().ok());
            let png = app_num.and_then(|id| {
                let apps = shared.apps.read().unwrap();
                apps.iter().find(|a| a.numeric_id == id).and_then(|a| a.box_art_png.clone())
            });
            if let Some(bytes) = png {
                ("200 OK", "image/png", bytes)
            } else {
                // Return 404 when no custom box art is available so Moonlight renders its
                // native fallback tile WITH the app title visible (instead of stretching a 1x1 pixel).
                ("404 Not Found", "text/plain", b"No box art".to_vec())
            }
        }
        "/launch" | "/resume" => {
            if !is_paired {
                ("401 Unauthorized", "application/xml", unauthorized_xml())
            } else {
                let xml = handle_launch_or_resume(shared, local, peer, &req.query, req.path == "/resume")
                    .unwrap_or_else(|error| {
                        info!(%peer, %error, "launch refused");
                        format!(
                            "<?xml version=\"1.0\" encoding=\"utf-8\"?><root status_code=\"403\" status_message=\"{}\"></root>",
                            xml_escape(&error.to_string())
                        )
                    });
                ("200 OK", "application/xml", xml.into_bytes())
            }
        }
        "/cancel" => {
            if !is_paired {
                ("401 Unauthorized", "application/xml", unauthorized_xml())
            } else {
                shared.current_game_id.store(0, Ordering::Relaxed);
                *rtsp::lock(&shared.setup) = None;
                (shared.on_cancel_session)();
                (
                    "200 OK",
                    "application/xml",
                    b"<?xml version=\"1.0\" encoding=\"utf-8\"?><root status_code=\"200\"><cancel>1</cancel></root>"
                        .to_vec(),
                )
            }
        }
        _ => ("404 Not Found", "text/plain", b"Not Found".to_vec()),
    };

    let _ = write_http_response(&mut tls, status, content_type, &body);
    let _ = tls.shutdown();
}

fn handle_pin_admin(mut stream: TcpStream, shared: &HttpSharedState) {
    let Some(req) = read_http_request(&mut stream) else {
        return;
    };

    if req.path == "/pin" {
        let pin = req
            .query
            .get("pin")
            .cloned()
            .or_else(|| {
                let body_str = String::from_utf8_lossy(&req.body);
                body_str
                    .split('&')
                    .find_map(|kv| kv.strip_prefix("pin="))
                    .map(|s| s.trim().to_owned())
                    .or_else(|| Some(body_str.trim().to_owned()))
            })
            .unwrap_or_default();

        match shared.pairing.submit_pin(&pin) {
            Ok(()) => {
                let _ = write_http_response(&mut stream, "200 OK", "text/plain", b"PIN accepted\n");
            }
            Err(e) => {
                let _ = write_http_response(
                    &mut stream,
                    "400 Bad Request",
                    "text/plain",
                    format!("Error: {e}\n").as_bytes(),
                );
            }
        }
        return;
    }

    let pending_html = match shared.pairing.pending_request() {
        Some(p) => format!(
            "<p><strong>Pending pairing request:</strong> {} ({})</p>",
            xml_escape(&p.client_name),
            xml_escape(&p.unique_id)
        ),
        None => "<p>No active pairing request yet. Click this host in Moonlight first, then enter the 4-digit PIN below.</p>".into(),
    };
    let html = format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>Moonlight pairing</title></head>\
         <body style=\"font-family:sans-serif;max-width:480px;margin:40px auto;padding:0 16px\">\
         <h2>Moonlight pairing</h2>\
         {pending_html}\
         <form method=\"POST\" action=\"/pin\">\
         <input name=\"pin\" maxlength=\"4\" pattern=\"[0-9]{{4}}\" placeholder=\"1234\" autofocus required style=\"font-size:24px;width:120px;text-align:center\">\
         <button type=\"submit\" style=\"font-size:18px;margin-left:8px;padding:6px 16px\">Pair</button>\
         </form>\
         <p style=\"color:#666;margin-top:20px\">Paired clients: {}</p>\
         </body></html>",
        shared.identity.paired_count()
    );
    let _ = write_http_response(&mut stream, "200 OK", "text/html; charset=utf-8", html.as_bytes());
}

fn handle_launch_or_resume(
    shared: &HttpSharedState,
    local: SocketAddr,
    peer: SocketAddr,
    query: &HashMap<String, String>,
    is_resume: bool,
) -> Result<String> {
    let protection = shared.encryption.for_client(is_same_pc(peer.ip(), local.ip()));
    // Clients that can encrypt the connection setup say so with this number.
    let sealed_setup = query.get("corever").and_then(|text| text.parse::<u32>().ok()).unwrap_or(0) >= 1;
    ensure!(
        sealed_setup || protection != Protection::Required,
        "This computer only accepts encrypted streams. Please update Moonlight."
    );

    let app_num: u32 = query.get("appid").and_then(|s| s.parse().ok()).unwrap_or_else(|| {
        let cur = shared.current_game_id.load(Ordering::Relaxed);
        if cur != 0 { cur } else { 1 }
    });

    let app_id = {
        let apps = shared.apps.read().unwrap();
        apps.iter()
            .find(|a| a.numeric_id == app_num)
            .or_else(|| apps.first())
            .map(|a| a.id.clone())
            .unwrap_or_else(|| "default".into())
    };

    let (mut width, mut height, mut fps) = (shared.default_width, shared.default_height, shared.default_fps);
    if let Some(mode) = query.get("mode") {
        let mut numbers = mode.split('x').map(str::parse::<u32>);
        if let (Some(Ok(w)), Some(Ok(h)), Some(Ok(f)), None) =
            (numbers.next(), numbers.next(), numbers.next(), numbers.next())
        {
            ensure!(
                (320..=8192).contains(&w) && (240..=8192).contains(&h) && (1..=1000).contains(&f),
                "unusable picture size or rate"
            );
            (width, height, fps) = (w, h, f);
        }
    }

    // Never go on with a missing key: the streams would be open to everyone.
    let key = query.get("rikey").and_then(|text| hex_decode(text).ok());
    let key: [u8; 16] = key.and_then(|key| key.try_into().ok()).context("launch without a usable key")?;
    let key_id =
        query.get("rikeyid").and_then(|text| text.parse::<i64>().ok()).context("launch without a key number")?;

    #[cfg(feature = "lab")]
    crate::lab::dump(&format!("key {key_id}"), &key);
    rtsp::expect(
        &shared.setup,
        PendingLaunchParams {
            app_id: app_id.clone(),
            client_name: "Moonlight".into(),
            ip: peer.ip(),
            protection,
            sealed_setup,
            key: Arc::new(SessionKey::new(key, key_id as u32)),
            width,
            height,
            fps,
            since: Instant::now(),
        },
    )?;
    shared.current_game_id.store(app_num, Ordering::Relaxed);

    if !is_resume {
        (shared.on_launch_app)(app_id.clone());
    }

    let scheme = if sealed_setup { "rtspenc" } else { "rtsp" };
    let rtsp_url = format!("{scheme}://{}", SocketAddr::new(local.ip().to_canonical(), shared.rtsp_port));
    let tag = if is_resume { "resume" } else { "gamesession" };
    info!(
        app_num,
        app_id = %app_id,
        res = format!("{width}x{height}@{fps}"),
        rtsp_url = %rtsp_url,
        is_resume,
        "Moonlight session launch/resume accepted"
    );

    Ok(format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\
         <root status_code=\"200\">\
         <{tag}>1</{tag}>\
         <sessionUrl0>{rtsp_url}</sessionUrl0>\
         </root>"
    ))
}

fn build_serverinfo_xml(shared: &HttpSharedState, local_ip: &str, peer_cert: Option<&X509>) -> String {
    let paired = peer_cert.is_some_and(|cert| shared.identity.is_cert_paired(cert));
    let current_game = shared.current_game_id.load(Ordering::Relaxed);
    let state = if current_game != 0 { "SELENE_SERVER_BUSY" } else { "SELENE_SERVER_FREE" };
    let codecs = shared.codecs.iter().fold(0, |bits, codec| {
        bits | match codec {
            VideoCodec::H264 => 0x1,
            VideoCodec::Hevc => 0x100,
        }
    });
    let mut modes = vec![(shared.default_width, shared.default_height, shared.default_fps)];
    for size in [(1280, 720), (1920, 1080), (2560, 1440), (3840, 2160)] {
        for rate in [60, 120] {
            let mode = (size.0, size.1, rate);
            if !modes.contains(&mode) {
                modes.push(mode);
            }
        }
    }

    // Who this is, how to reach it, what it does now, and what it can show.
    let mut fields = vec![
        ("uniqueid", xml_escape(&shared.identity.unique_id)),
        ("hostname", xml_escape(&shared.hostname)),
        ("LocalIP", local_ip.to_owned()),
        ("HttpsPort", shared.https_port.to_string()),
        ("ExternalPort", shared.http_port.to_string()),
        ("PairStatus", u8::from(paired).to_string()),
        ("state", state.to_owned()),
        ("currentgame", current_game.to_string()),
        ("appversion", "7.1.431.-1".to_owned()),
        ("GfeVersion", "3.23.0.74".to_owned()),
        ("ServerCodecModeSupport", codecs.to_string()),
    ];
    if shared.codecs.contains(&VideoCodec::Hevc) {
        fields.push(("MaxLumaPixelsHEVC", (8192u32 * 8192).to_string()));
    }
    let modes = modes.iter().map(|(width, height, rate)| {
        format!("<DisplayMode><Width>{width}</Width><Height>{height}</Height><RefreshRate>{rate}</RefreshRate></DisplayMode>")
    });
    fields.push(("SupportedDisplayMode", modes.collect()));

    let body: String = fields.iter().map(|(name, value)| format!("<{name}>{value}</{name}>")).collect();
    format!("<?xml version=\"1.0\" encoding=\"utf-8\"?><root status_code=\"200\">{body}</root>")
}

fn build_applist_xml(shared: &HttpSharedState) -> String {
    let mut xml = String::from("<?xml version=\"1.0\" encoding=\"utf-8\"?><root status_code=\"200\">");
    let apps = shared.apps.read().unwrap();
    for app in apps.iter() {
        xml.push_str(&format!(
            "<App><IsHdrSupported>0</IsHdrSupported><AppTitle>{}</AppTitle><ID>{}</ID></App>",
            xml_escape(&app.title),
            app.numeric_id
        ));
    }
    xml.push_str("</root>");
    xml
}

fn unauthorized_xml() -> Vec<u8> {
    b"<?xml version=\"1.0\" encoding=\"utf-8\"?><root status_code=\"401\" status_message=\"Unauthorized\"></root>"
        .to_vec()
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

struct ParsedHttpRequest {
    path: String,
    query: HashMap<String, String>,
    body: Vec<u8>,
}

/// Neither the header nor the body of a request may be longer.
const MAX_REQUEST: usize = 64 << 10;

fn read_http_request<R: Read>(reader: &mut R) -> Option<ParsedHttpRequest> {
    let mut buf = Vec::with_capacity(2048);
    let mut tmp = [0u8; 2048];
    let header_end = loop {
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos;
        }
        match reader.read(&mut tmp) {
            Ok(0) => return None,
            Ok(n) => buf.extend_from_slice(&tmp[..n]),
            Err(_) => return None,
        }
        if buf.len() > MAX_REQUEST {
            return None;
        }
    };

    let header_str = String::from_utf8_lossy(&buf[..header_end]).into_owned();
    let mut lines = header_str.split("\r\n");
    let first = lines.next()?;
    let target = first.split_whitespace().nth(1)?;
    let (path, query_str) = match target.split_once('?') {
        Some((p, q)) => (p.to_owned(), q),
        None => (target.to_owned(), ""),
    };

    let mut query = HashMap::new();
    for pair in query_str.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            query.insert(k.to_owned(), url_decode(v));
        }
    }

    let mut content_len = 0usize;
    for line in lines {
        if let Some((k, v)) = line.split_once(':')
            && k.trim().eq_ignore_ascii_case("content-length")
        {
            content_len = v.trim().parse().ok().filter(|length| *length <= MAX_REQUEST)?;
        }
    }

    let body_start = header_end + 4;
    let total_needed = body_start + content_len;
    while buf.len() < total_needed {
        match reader.read(&mut tmp) {
            Ok(0) => break,
            Ok(n) => buf.extend_from_slice(&tmp[..n]),
            Err(_) => break,
        }
    }
    let body = buf[body_start..total_needed.min(buf.len())].to_vec();

    Some(ParsedHttpRequest { path, query, body })
}

fn write_http_response<W: Write>(writer: &mut W, status: &str, content_type: &str, body: &[u8]) -> std::io::Result<()> {
    let header = format!(
        "HTTP/1.1 {status}\r\n\
         Content-Type: {content_type}\r\n\
         Content-Length: {}\r\n\
         Connection: close\r\n\r\n",
        body.len()
    );
    writer.write_all(header.as_bytes())?;
    writer.write_all(body)?;
    writer.flush()
}

fn url_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex_str) = std::str::from_utf8(&bytes[i + 1..i + 3])
                && let Ok(val) = u8::from_str_radix(hex_str, 16)
            {
                out.push(val);
                i += 3;
                continue;
            }
        } else if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}
