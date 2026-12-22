//! Tells the browser extension (`extension/`) how late the sound is, so it can show the video
//! equally late.
//!
//! Browsers delay the picture by what the output device reports, but here they play into a
//! virtual cable, which knows nothing about what comes after it: Smowaudio's own buffers and,
//! with BlueCaster, Bluetooth headphones that hold back 100-300 ms of sound. This adds those up and
//! answers `GET http://127.0.0.1:47811/av-delay`. Only while turned on in Settings, only on this
//! PC, and not to web pages.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::os::windows::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use parking_lot::Mutex;
use serde_json::{json, Value};

use crate::{append_log, AppHandle};

/// Also in extension/background.js.
const PORT: u16 = 47811;
/// From an app playing a sound to it coming out of the cable: VB-Audio's cables deliver in
/// chunks of up to ~31 ms, measured at 30-45 ms (see README, Latency).
const CABLE_MS: f64 = 35.0;
/// What Smowaudio keeps queued in the output device.
const OUTPUT_MS: f64 = 20.0;
/// BlueCaster's own capture, encoder and packets, on a good connection.
const BLUECASTER_MS: f64 = 20.0;

static ON: AtomicBool = AtomicBool::new(false);
static SERVING: AtomicBool = AtomicBool::new(false);

/// The extension's files, for the browser's "Load unpacked": the installer puts them next to the exe.
pub fn extension_dir() -> PathBuf {
    if cfg!(debug_assertions) {
        return concat!(env!("CARGO_MANIFEST_DIR"), r"\extension").replace('/', r"\").into();
    }
    std::env::current_exe().unwrap_or_default().with_file_name("browser-extension")
}

/// Starts or stops answering the extension.
pub fn set_enabled(app: &AppHandle, on: bool) {
    if ON.swap(on, Ordering::SeqCst) == on {
        return;
    }
    if !on {
        // Wakes the server from waiting, so it notices.
        let _ = TcpStream::connect((Ipv4Addr::LOCALHOST, PORT));
        return;
    }
    // Still winding down from just before: it carries on instead.
    if SERVING.swap(true, Ordering::SeqCst) {
        return;
    }
    let app = *app;
    std::thread::spawn(move || {
        serve(&app);
        SERVING.store(false, Ordering::SeqCst);
    });
}

fn serve(app: &AppHandle) {
    let listener = match TcpListener::bind((Ipv4Addr::LOCALHOST, PORT)) {
        Ok(l) => l,
        Err(e) => {
            append_log(&format!("video sync: port {PORT} is taken: {e}"));
            ON.store(false, Ordering::SeqCst);
            return;
        }
    };
    append_log("video sync: ready for the browser extension");
    for stream in listener.incoming() {
        if !ON.load(Ordering::SeqCst) {
            return;
        }
        if let Ok(stream) = stream {
            let _ = answer(app, stream);
        }
    }
}

fn answer(app: &AppHandle, mut stream: TcpStream) -> std::io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_millis(500)))?;
    stream.set_write_timeout(Some(Duration::from_millis(500)))?;
    let mut request = Vec::new();
    for line in BufReader::new((&stream).take(8192)).lines() {
        let line = line?;
        if line.is_empty() {
            break;
        }
        request.push(line);
    }
    let (status, body) = match allowed(&request) {
        true => ("200 OK", delay(app).to_string()),
        false => ("403 Forbidden", "{}".to_string()),
    };
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

/// Only the extension's request: not a web page's (those carry the page's Origin), nor one that
/// reached this PC under another name (DNS rebinding).
fn allowed(request: &[String]) -> bool {
    let header = |name: &str| {
        request.iter().skip(1).filter_map(|l| l.split_once(':')).find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.trim())
    };
    request.first().is_some_and(|l| l.starts_with("GET /av-delay "))
        && header("Host") == Some(&format!("127.0.0.1:{PORT}"))
        && header("Origin").is_none_or(|o| o.starts_with("chrome-extension://") || o.starts_with("moz-extension://"))
}

/// The total, and what it's made of (for the extension's popup).
fn delay(app: &AppHandle) -> Value {
    let state = app.state();
    let Some(buffer_ms) = state.engine.lock().as_ref().map(|e| e.browser_buffer_ms()) else {
        return json!({ "error": "Smowaudio's sound is stopped" });
    };
    let output = state.playing_output_name.lock().clone();
    let mut parts = vec![("Smowaudio", CABLE_MS + buffer_ms + OUTPUT_MS)];
    if let Some(headphones_ms) = bluecaster_delay(output.as_deref()) {
        parts.push(("BlueCaster", BLUECASTER_MS));
        parts.push(("Headphones", headphones_ms));
    }
    json!({
        "delay_ms": parts.iter().map(|(_, ms)| ms).sum::<f64>().round(),
        "output": output,
        "parts": parts.iter().map(|(name, ms)| json!({ "name": name, "ms": ms.round() })).collect::<Vec<_>>(),
    })
}

/// What BlueCaster last said, over its pipe (its docs: Integration (IPC)).
#[derive(Default, Debug, PartialEq)]
struct BlueCaster {
    /// The device it takes the sound from, while streaming.
    source: Option<String>,
    /// The delay the headphones report.
    delay_ms: Option<f64>,
}

impl BlueCaster {
    fn take_in(&mut self, message: &Value) {
        if message["type"] == "snapshot" {
            self.stream(&message["state"]["stream"]);
        } else if message["type"] == "event" {
            let value = &message["event"]["value"];
            match message["event"]["kind"].as_str() {
                Some("stream") => self.stream(value),
                Some("link") => self.delay_ms = value["sink_delay_ms"].as_f64(),
                _ => {}
            }
        }
    }

    fn stream(&mut self, stream: &Value) {
        let streaming = stream["state"] == "streaming";
        self.source = stream["info"]["source"]["name"].as_str().filter(|_| streaming).map(str::to_string);
        if !streaming {
            self.delay_ms = None;
        }
    }
}

static BLUECASTER: Mutex<BlueCaster> = Mutex::new(BlueCaster { source: None, delay_ms: None });
/// When the extension last asked; the pipe is only kept open while it does.
static ASKED: Mutex<Option<Instant>> = Mutex::new(None);
static LISTENING: AtomicBool = AtomicBool::new(false);

/// The headphones' delay, when BlueCaster is taking its sound from the device Smowaudio plays to.
/// The first answer after a pause can miss it: connecting takes a moment.
fn bluecaster_delay(output: Option<&str>) -> Option<f64> {
    *ASKED.lock() = Some(Instant::now());
    if !LISTENING.swap(true, Ordering::SeqCst) {
        std::thread::spawn(|| {
            // Not running is the usual case, not an error.
            let _ = listen();
            *BLUECASTER.lock() = BlueCaster::default();
            LISTENING.store(false, Ordering::SeqCst);
        });
    }
    let bluecaster = BLUECASTER.lock();
    if output.is_none() || bluecaster.source.as_deref() != output {
        return None;
    }
    // Headphones that don't report theirs: a usual one.
    Some(bluecaster.delay_ms.unwrap_or(200.0).clamp(0.0, 1000.0))
}

/// Follows BlueCaster until it closes, or the extension hasn't asked for a while.
fn listen() -> Result<()> {
    const GENERIC_READ: u32 = 0x8000_0000;
    const FILE_WRITE_DATA: u32 = 0x2;
    let name = std::fs::read_dir(r"\\.\pipe\")?
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .find(|n| n.starts_with("bluecaster-S-1-5-21-"))
        .context("BlueCaster isn't running")?;
    let mut pipe =
        std::fs::OpenOptions::new().access_mode(GENERIC_READ | FILE_WRITE_DATA).open(format!(r"\\.\pipe\{name}"))?;
    send(&mut pipe, &json!({ "type": "hello", "protocol": 1, "client": concat!("smowaudio/", env!("CARGO_PKG_VERSION")) }))?;
    if receive(&mut pipe)?["type"] != "welcome" {
        bail!("BlueCaster speaks another version");
    }
    // Link statistics, which carry the headphones' delay, come about four times a second.
    send(&mut pipe, &json!({ "type": "request", "id": 1, "method": "diag.subscribe", "params": { "logs": null, "link": true } }))?;
    while ASKED.lock().is_some_and(|t| t.elapsed() < Duration::from_secs(15)) {
        let message = receive(&mut pipe)?;
        BLUECASTER.lock().take_in(&message);
    }
    Ok(())
}

/// One message each way: its length (u32, little-endian), then JSON.
fn send(pipe: &mut impl Write, message: &Value) -> Result<()> {
    let body = message.to_string();
    let mut frame = (body.len() as u32).to_le_bytes().to_vec();
    frame.extend_from_slice(body.as_bytes());
    Ok(pipe.write_all(&frame)?)
}

fn receive(pipe: &mut impl Read) -> Result<Value> {
    let mut length = [0; 4];
    pipe.read_exact(&mut length)?;
    let length = u32::from_le_bytes(length) as usize;
    if length > 4 << 20 {
        bail!("BlueCaster's message is too long");
    }
    let mut body = vec![0; length];
    pipe.read_exact(&mut body)?;
    Ok(serde_json::from_slice(&body)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_extension_gets_an_answer() {
        let ask = |lines: &[&str]| allowed(&lines.iter().map(|l| l.to_string()).collect::<Vec<_>>());
        let host = "Host: 127.0.0.1:47811";
        assert!(ask(&["GET /av-delay HTTP/1.1", host]));
        assert!(ask(&["GET /av-delay HTTP/1.1", "host: 127.0.0.1:47811", "Origin: chrome-extension://abc"]));
        assert!(!ask(&["GET /av-delay HTTP/1.1", host, "Origin: https://www.youtube.com"]));
        assert!(!ask(&["GET /av-delay HTTP/1.1", "Host: evil.example:47811"]));
        assert!(!ask(&["GET /av-delay HTTP/1.1"]));
        assert!(!ask(&["POST /av-delay HTTP/1.1", host]));
        assert!(!ask(&["GET / HTTP/1.1", host]));
        assert!(!ask(&[]));
    }

    #[test]
    fn follows_bluecasters_stream() {
        let stream = |state: &str| json!({ "state": state, "info": { "source": { "name": "Hi-Fi Cable Input" } } });
        let event = |kind: &str, value: Value| json!({ "type": "event", "rev": 2, "event": { "kind": kind, "value": value } });
        let mut b = BlueCaster::default();
        b.take_in(&json!({ "type": "snapshot", "rev": 1, "state": { "stream": stream("streaming") } }));
        b.take_in(&event("link", json!({ "sink_delay_ms": 190.0 })));
        assert_eq!(b, BlueCaster { source: Some("Hi-Fi Cable Input".into()), delay_ms: Some(190.0) });
        b.take_in(&event("devices", json!([])));
        b.take_in(&event("link", json!({ "sink_delay_ms": null })));
        assert_eq!(b.delay_ms, None);
        b.take_in(&event("stream", stream("idle")));
        assert_eq!(b, BlueCaster::default());
    }

    #[test]
    fn messages_survive_the_pipe() {
        let message = json!({ "type": "hello", "name": "słuchawki" });
        let mut pipe = Vec::new();
        send(&mut pipe, &message).unwrap();
        assert_eq!(receive(&mut pipe.as_slice()).unwrap(), message);
        assert!(receive(&mut [0xff, 0xff, 0xff, 0xff].as_slice()).is_err());
    }
}
