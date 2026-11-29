/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/.
 */
//! Private fork, `--touch-remote[=PORT]`: a phone or tablet on the same
//! network becomes the game's touchscreen. touchHLE serves a small web page
//! (`touch_remote.html`); the page sends its touches back over a WebSocket,
//! as fractions of the game picture, and they reach the game as real
//! multi-touch, like an iPad's. Faint dots on the PC show where the fingers
//! are, since the phone shows no picture.
//!
//! The phone's tilt comes too, over HTTPS only (phone browsers only give a
//! page motion data on a secure connection): the same port answers both, told
//! apart by the first byte. The certificate is self-signed, made once and kept
//! in `touchHLE_remote_cert.txt`, so the phone's warning is accepted once for
//! every game. Its gravity becomes the iPad's accelerometer
//! ([crate::window::Window::get_acceleration]).
//!
//! A hand-made WebSocket on `std::net` (rustls for the HTTPS). The server runs
//! on its own threads and hands touches to the window through a channel, which
//! [crate::window::Window::poll_for_events] drains.

use std::collections::HashMap;
use std::io::{ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const CERT_FILE: &str = "touchHLE_remote_cert.txt";
/// How long a tilt reading counts, after which the game's other tilt (the
/// pad's, or none) comes back.
const TILT_FRESH: Duration = Duration::from_millis(500);

pub const DEFAULT_PORT: u16 = 8765;

const PAGE: &str = include_str!("touch_remote.html");

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Phase {
    Down,
    Move,
    Up,
}

/// One touch event from the phone: the fingers that changed, each as
/// (id, x, y) with x and y in 0..1 across the picture as the player sees it.
pub struct RemoteTouches {
    pub phase: Phase,
    pub touches: Vec<(u32, f32, f32)>,
}

/// The picture's size as the player sees it (width << 32 | height), so the
/// page can shape its touch area to match. Set by the window.
static VIEW_SIZE: AtomicU64 = AtomicU64::new(0);
/// Whether the finger dots are drawn.
static ENABLED: AtomicBool = AtomicBool::new(false);
/// Where the phone's fingers are now (0..1 of the picture), for the dots.
static DOTS: Mutex<Vec<(f32, f32)>> = Mutex::new(Vec::new());
static NEXT_CONNECTION: AtomicU32 = AtomicU32::new(1);
/// The phone's gravity in the picture's frame as the player sees it (iOS
/// convention: x right, y up, z out of the screen, in g), and when it came.
static TILT: Mutex<Option<([f32; 3], Instant)>> = Mutex::new(None);

/// The phone's latest gravity reading, if fresh (see [TILT]).
pub fn tilt() -> Option<[f32; 3]> {
    let tilt = *TILT.lock().unwrap();
    tilt.filter(|(_, at)| at.elapsed() < TILT_FRESH).map(|(g, _)| g)
}

pub fn set_view_size(w: u32, h: u32) {
    VIEW_SIZE.store(((w as u64) << 32) | h as u64, Ordering::Relaxed);
}

pub fn set_dots(dots: Vec<(f32, f32)>) {
    *DOTS.lock().unwrap() = dots;
}

/// The finger dots to draw, if the remote is on.
pub fn dots() -> Vec<(f32, f32)> {
    if !ENABLED.load(Ordering::Relaxed) {
        return Vec::new();
    }
    DOTS.lock().unwrap().clone()
}

/// Start the server. Returns the channel the touches arrive on, or None if
/// the port couldn't be opened (the game runs on without it).
pub fn start(port: u16) -> Option<Receiver<RemoteTouches>> {
    let listener = match TcpListener::bind(("0.0.0.0", port)) {
        Ok(l) => l,
        Err(e) => {
            log!("Touch remote: couldn't listen on port {}: {}", port, e);
            return None;
        }
    };
    ENABLED.store(true, Ordering::Relaxed);
    match local_ip() {
        Some(ip) => {
            log!("Touch remote: on the phone, open http://{}:{}/", ip, port);
        }
        None => {
            log!("Touch remote: listening on port {} (open http://<this PC's IP>:{}/)", port, port);
        }
    }
    let tls = tls_config();
    let (tx, rx) = channel();
    std::thread::Builder::new()
        .name("touch-remote".into())
        .spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { continue };
                let tx = tx.clone();
                let tls = tls.clone();
                let _ = std::thread::Builder::new()
                    .name("touch-remote-conn".into())
                    .spawn(move || accept(stream, tls, tx));
            }
        })
        .ok()?;
    Some(rx)
}

/// A connection, plain or TLS.
trait Conn: Read + Write {
    fn tcp(&self) -> &TcpStream;
}
impl Conn for TcpStream {
    fn tcp(&self) -> &TcpStream {
        self
    }
}
impl Conn for rustls::StreamOwned<rustls::ServerConnection, TcpStream> {
    fn tcp(&self) -> &TcpStream {
        &self.sock
    }
}

fn accept(stream: TcpStream, tls: Option<Arc<rustls::ServerConfig>>, tx: Sender<RemoteTouches>) {
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut first = [0u8; 1];
    // 0x16 starts a TLS handshake; "G" a plain GET.
    if matches!(stream.peek(&mut first), Ok(1)) && first[0] == 0x16 {
        let Some(config) = tls else { return };
        let Ok(conn) = rustls::ServerConnection::new(config) else { return };
        handle_connection(rustls::StreamOwned::new(conn, stream), tx, true);
    } else {
        handle_connection(stream, tx, false);
    }
}

/// The HTTPS settings, with the saved certificate (made now if there is none
/// for this PC's address).
fn tls_config() -> Option<Arc<rustls::ServerConfig>> {
    let ip = local_ip().map(|ip| ip.to_string()).unwrap_or_else(|| "127.0.0.1".into());
    let path = crate::paths::user_data_base_path().join(CERT_FILE);
    let saved = std::fs::read_to_string(&path).ok().and_then(|text| {
        let mut lines = text.lines();
        (lines.next()? == ip).then_some(())?;
        Some((from_hex(lines.next()?)?, from_hex(lines.next()?)?))
    });
    let (cert, key) = match saved {
        Some(pair) => pair,
        None => {
            let made = rcgen::generate_simple_self_signed(vec![ip.clone(), "localhost".into()]).ok()?;
            let pair = (made.cert.der().to_vec(), made.key_pair.serialize_der());
            let text = format!("{}\n{}\n{}\n", ip, to_hex(&pair.0), to_hex(&pair.1));
            if let Err(e) = std::fs::write(&path, text) {
                log!("Touch remote: couldn't save {:?}: {}", path, e);
            }
            pair
        }
    };
    let key = rustls::pki_types::PrivateKeyDer::Pkcs8(key.into());
    let cert = rustls::pki_types::CertificateDer::from(cert);
    let config = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .ok()?
    .with_no_client_auth()
    .with_single_cert(vec![cert], key);
    match config {
        Ok(c) => Some(Arc::new(c)),
        Err(e) => {
            log!("Touch remote: no HTTPS (so no tilt): {}", e);
            None
        }
    }
}

fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{:02x}", b)).collect()
}

fn from_hex(text: &str) -> Option<Vec<u8>> {
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(text.get(i..i + 2)?, 16).ok())
        .collect()
}

/// This PC's address on the local network: the one the OS would send from to
/// reach outside. A UDP "connect" sends nothing; it only picks the route.
fn local_ip() -> Option<std::net::IpAddr> {
    let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("8.8.8.8:80").ok()?;
    Some(socket.local_addr().ok()?.ip())
}

fn handle_connection<S: Conn>(mut stream: S, tx: Sender<RemoteTouches>, secure: bool) {
    // Read the request head.
    let mut head = Vec::new();
    let mut buf = [0u8; 2048];
    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
        match stream.read(&mut buf) {
            Ok(0) | Err(_) => return,
            Ok(n) => head.extend_from_slice(&buf[..n]),
        }
        if head.len() > 16384 {
            return;
        }
    }
    let split = head.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
    let leftover = head[split..].to_vec();
    let text = String::from_utf8_lossy(&head[..split]).into_owned();
    let mut lines = text.lines();
    let request = lines.next().unwrap_or("");
    let path = request.split(' ').nth(1).unwrap_or("/");
    let headers: HashMap<String, String> = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string()))
        .collect();

    if let Some(key) = headers.get("sec-websocket-key") {
        let accept = base64(&sha1(format!("{}258EAFA5-E914-47DA-95CA-C5AB0DC85B11", key).as_bytes()));
        let reply = format!(
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\n\r\n",
            accept
        );
        if stream.write_all(reply.as_bytes()).is_ok() && stream.flush().is_ok() {
            websocket(stream, leftover, tx, secure);
        }
        return;
    }

    let (status, kind, body) = if path == "/" || path.starts_with("/?") {
        ("200 OK", "text/html; charset=utf-8", PAGE.as_bytes())
    } else {
        ("404 Not Found", "text/plain", &b"not found"[..])
    };
    let reply = format!(
        "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        status,
        kind,
        body.len()
    );
    let _ = stream.write_all(reply.as_bytes());
    let _ = stream.write_all(body);
    let _ = stream.flush();
}

fn send_text(stream: &mut impl Write, text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut frame = vec![0x81u8];
    if bytes.len() < 126 {
        frame.push(bytes.len() as u8);
    } else {
        frame.push(126);
        frame.extend_from_slice(&(bytes.len() as u16).to_be_bytes());
    }
    frame.extend_from_slice(bytes);
    stream.write_all(&frame).is_ok() && stream.flush().is_ok()
}

fn websocket<S: Conn>(mut stream: S, mut data: Vec<u8>, tx: Sender<RemoteTouches>, secure: bool) {
    let connection = NEXT_CONNECTION.fetch_add(1, Ordering::Relaxed);
    log!(
        "Touch remote: phone {} connected from {:?}{}",
        connection,
        stream.tcp().peer_addr().ok(),
        if secure { " (HTTPS, tilt allowed)" } else { "" }
    );
    // A short timeout so the picture's shape can be resent when it changes.
    let _ = stream.tcp().set_read_timeout(Some(Duration::from_millis(100)));
    let mut sent_view = 0u64;
    // The fingers down, with their last positions, to lift on disconnect.
    let mut down: HashMap<u32, (f32, f32)> = HashMap::new();
    let mut buf = [0u8; 4096];
    'outer: loop {
        let view = VIEW_SIZE.load(Ordering::Relaxed);
        if view != sent_view && view != 0 {
            sent_view = view;
            if !send_text(&mut stream, &format!("v {} {}", view >> 32, view & 0xffff_ffff)) {
                break;
            }
        }
        // Parse every whole frame in the buffer.
        loop {
            let Some((opcode, payload, used)) = parse_frame(&data) else { break };
            data.drain(..used);
            match opcode {
                0x1 => {
                    let text = String::from_utf8_lossy(&payload);
                    if let Some(rest) = text.strip_prefix("t ") {
                        let g: Vec<f32> = rest.split(' ').filter_map(|v| v.parse().ok()).collect();
                        if let [x, y, z] = g[..] {
                            let mut tilt = TILT.lock().unwrap();
                            if tilt.is_none() {
                                log!("Touch remote: tilt arriving, first ({}, {}, {})", x, y, z);
                            }
                            *tilt = Some(([x, y, z], Instant::now()));
                        }
                    } else if let Some(rest) = text.strip_prefix("p ") {
                        // Latency ping: echo it.
                        if !send_text(&mut stream, &format!("P {}", rest)) {
                            break 'outer;
                        }
                    } else if let Some(event) = parse_touches(&text, connection) {
                        for &(id, x, y) in &event.touches {
                            if event.phase == Phase::Up {
                                down.remove(&id);
                            } else {
                                down.insert(id, (x, y));
                            }
                        }
                        if tx.send(event).is_err() {
                            break 'outer;
                        }
                    }
                }
                0x8 => break 'outer,
                0x9 => {
                    let mut frame = vec![0x8a, payload.len().min(125) as u8];
                    frame.extend_from_slice(&payload[..payload.len().min(125)]);
                    let _ = stream.write_all(&frame);
                    let _ = stream.flush();
                }
                _ => (),
            }
        }
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => data.extend_from_slice(&buf[..n]),
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => (),
            Err(_) => break,
        }
    }
    if !down.is_empty() {
        let touches = down.into_iter().map(|(id, (x, y))| (id, x, y)).collect();
        let _ = tx.send(RemoteTouches { phase: Phase::Up, touches });
    }
    log!("Touch remote: phone {} disconnected", connection);
}

/// One whole client frame from the start of `data`: (opcode, unmasked
/// payload, bytes used), or None if more bytes are needed.
fn parse_frame(data: &[u8]) -> Option<(u8, Vec<u8>, usize)> {
    if data.len() < 2 {
        return None;
    }
    let opcode = data[0] & 0x0f;
    let masked = data[1] & 0x80 != 0;
    let mut len = (data[1] & 0x7f) as usize;
    let mut at = 2;
    if len == 126 {
        if data.len() < 4 {
            return None;
        }
        len = u16::from_be_bytes([data[2], data[3]]) as usize;
        at = 4;
    } else if len == 127 {
        if data.len() < 10 {
            return None;
        }
        len = u64::from_be_bytes(data[2..10].try_into().unwrap()) as usize;
        at = 10;
    }
    let mask = if masked {
        if data.len() < at + 4 {
            return None;
        }
        let m = [data[at], data[at + 1], data[at + 2], data[at + 3]];
        at += 4;
        Some(m)
    } else {
        None
    };
    if data.len() < at + len {
        return None;
    }
    let mut payload = data[at..at + len].to_vec();
    if let Some(m) = mask {
        for (i, b) in payload.iter_mut().enumerate() {
            *b ^= m[i % 4];
        }
    }
    Some((opcode, payload, at + len))
}

/// "d id,x,y id,x,y" (down), "m ..." (move) or "u ..." (up).
fn parse_touches(text: &str, connection: u32) -> Option<RemoteTouches> {
    let mut parts = text.split(' ');
    let phase = match parts.next()? {
        "d" => Phase::Down,
        "m" => Phase::Move,
        "u" => Phase::Up,
        _ => return None,
    };
    let touches: Vec<_> = parts
        .filter_map(|t| {
            let mut f = t.split(',');
            let id: u32 = f.next()?.parse().ok()?;
            let x: f32 = f.next()?.parse().ok()?;
            let y: f32 = f.next()?.parse().ok()?;
            Some(((connection << 16) | (id & 0xffff), x.clamp(0.0, 1.0), y.clamp(0.0, 1.0)))
        })
        .collect();
    if touches.is_empty() {
        return None;
    }
    Some(RemoteTouches { phase, touches })
}

fn sha1(data: &[u8]) -> Vec<u8> {
    use sha1::Digest;
    sha1::Sha1::digest(data).to_vec()
}

fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in data.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if chunk.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}
