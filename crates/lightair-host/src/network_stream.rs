//! A network stream as a source (Add › Network stream): SRT, RTMP pulled, RTSP, UDP or an HLS
//! playlist, played by the media source's reader (`media_source`, which connects again by itself
//! when the stream comes back). The source is a media source (`ffmpeg_source`) with
//! `is_local_file: false` and the stream's address as its `input`; SRT's latency and passphrase
//! are in the address, as other programs write them.
//!
//! This module is what the UI needs around that: telling a protocol from an address ([`detect`]),
//! the address's SRT options ([`latency_ms`], [`with_latency`], [`passphrase`]), an address to
//! show without credentials ([`shown`]), and how a stream is doing ([`status`]).

use lightair_model::Source;
use serde_json::{Value, json};

/// What an address plays over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protocol {
    Srt,
    Rtmp,
    Rtsp,
    Udp,
    Hls,
}

impl Protocol {
    pub fn name(self) -> &'static str {
        match self {
            Protocol::Srt => "SRT",
            Protocol::Rtmp => "RTMP",
            Protocol::Rtsp => "RTSP",
            Protocol::Udp => "UDP",
            Protocol::Hls => "HLS",
        }
    }
}

/// The protocol of a typed address: by scheme (`srt://`, `rtmp://` and `rtmps://`, `rtsp://` and
/// `rtsps://`, `udp://` and `rtp://`), and `http(s)://` ending in `.m3u8` (or `.m3u`) as HLS.
/// `None` for anything else, and for a scheme with nothing after it.
pub fn detect(text: &str) -> Option<Protocol> {
    let lower = text.trim().to_ascii_lowercase();
    let (scheme, rest) = lower.split_once("://")?;
    if rest.is_empty() {
        return None;
    }
    match scheme {
        "srt" => Some(Protocol::Srt),
        "rtmp" | "rtmps" => Some(Protocol::Rtmp),
        "rtsp" | "rtsps" => Some(Protocol::Rtsp),
        "udp" | "rtp" => Some(Protocol::Udp),
        "http" | "https" => {
            let path = rest.split(['?', '#']).next().unwrap_or("");
            (path.ends_with(".m3u8") || path.ends_with(".m3u")).then_some(Protocol::Hls)
        }
        _ => None,
    }
}

/// SRT's latency choices: (label, milliseconds).
pub const LATENCIES: [(&str, u32); 3] = [("Low", 80), ("Balanced", 200), ("Safe", 500)];
/// SRT's latency when the address doesn't say.
pub const DEFAULT_LATENCY_MS: u32 = 200;

fn split(address: &str) -> (&str, &str) {
    address.split_once('?').unwrap_or((address, ""))
}

fn param(address: &str, name: &str) -> Option<String> {
    split(address).1.split('&').find_map(|kv| {
        let (k, v) = kv.split_once('=')?;
        (k == name).then(|| v.to_string())
    })
}

/// An SRT address's latency in milliseconds (`latency=` is in microseconds, as other programs'
/// SRT addresses give it; a value under 1000 is milliseconds).
pub fn latency_ms(address: &str) -> u32 {
    match param(address, "latency").and_then(|v| v.parse::<u64>().ok()) {
        Some(v) if v < 1000 => v as u32,
        Some(v) => (v / 1000) as u32,
        None => DEFAULT_LATENCY_MS,
    }
}

/// An SRT address's passphrase (empty when it has none).
pub fn passphrase(address: &str) -> String {
    param(address, "passphrase").unwrap_or_default()
}

/// `address` with SRT's `latency` and `passphrase` set (the other options stay).
pub fn with_options(address: &str, latency_ms: u32, passphrase: &str) -> String {
    let (base, query) = split(address);
    let mut parts: Vec<String> = query
        .split('&')
        .filter(|kv| !kv.is_empty() && !kv.starts_with("latency=") && !kv.starts_with("passphrase="))
        .map(str::to_string)
        .collect();
    parts.push(format!("latency={}", latency_ms as u64 * 1000));
    if !passphrase.is_empty() {
        parts.push(format!("passphrase={passphrase}"));
    }
    format!("{base}?{}", parts.join("&"))
}

/// An SRT address without its `latency` and `passphrase` (what the sheet's own rows hold).
pub fn plain(address: &str) -> String {
    let (base, query) = split(address);
    let rest: Vec<&str> = query
        .split('&')
        .filter(|kv| !kv.is_empty() && !kv.starts_with("latency=") && !kv.starts_with("passphrase="))
        .collect();
    if rest.is_empty() { base.to_string() } else { format!("{base}?{}", rest.join("&")) }
}

/// `address` with a new latency (its passphrase and other options stay).
pub fn with_latency(address: &str, latency_ms: u32) -> String {
    with_options(address, latency_ms, &passphrase(address))
}

/// The address as shown: without its query (a passphrase) and without a user and password.
pub fn shown(address: &str) -> String {
    let base = split(address.trim()).0;
    let Some((scheme, rest)) = base.split_once("://") else { return base.to_string() };
    let (authority, path) = rest.split_once('/').map_or((rest, ""), |(a, p)| (a, p));
    let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    if path.is_empty() && !rest.contains('/') {
        format!("{scheme}://{host}")
    } else {
        format!("{scheme}://{host}/{path}")
    }
}

/// The host (and port) of an address, to name the layer: `192.168.1.20:9000`.
pub fn host_of(address: &str) -> String {
    let shown = shown(address);
    shown
        .split_once("://")
        .map(|(_, r)| r)
        .and_then(|r| r.split(['/', '?']).next())
        .filter(|h| !h.is_empty())
        .unwrap_or("Network stream")
        .to_string()
}

/// A new network stream's source settings for `address` (SRT's latency and passphrase put in it).
pub fn settings(address: &str, latency_ms: u32, passphrase: &str) -> Value {
    let address = address.trim();
    let input = if detect(address) == Some(Protocol::Srt) {
        with_options(address, latency_ms, passphrase)
    } else {
        address.to_string()
    };
    json!({
        "is_local_file": false,
        "input": input,
        "restart_on_activate": false,
        "close_when_inactive": false,
        "clear_on_media_end": false,
        "hw_decode": true,
        "network_stream": true,
    })
}

/// Whether `source` is a network stream added from the picker (not another computer's link, which
/// listens on a port of its own, nor a file).
pub fn is_network(source: &Source) -> bool {
    source.kind == "ffmpeg_source"
        && source.settings["is_local_file"].as_bool() == Some(false)
        && source.settings.get("link_port").is_none_or(Value::is_null)
        && detect(source.settings["input"].as_str().unwrap_or_default()).is_some()
}

/// The stream's address (with its options).
pub fn address(source: &Source) -> &str {
    source.settings["input"].as_str().unwrap_or_default()
}

/// How a stream is doing.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Status {
    /// No picture yet.
    Connecting,
    /// Pictures arriving: their size and how many a second.
    Playing { size: (u32, u32), fps: f32 },
    /// Pictures stopped; the last one stays.
    Lost { size: (u32, u32) },
}

impl Eq for Status {}

#[cfg(any(target_os = "macos", windows))]
mod watch {
    use std::collections::HashMap;
    use std::sync::LazyLock;
    use std::time::{Duration, Instant};

    use lightair_model::Id;
    use parking_lot::Mutex;

    use super::Status;

    /// What was seen at the last look: the picture count, when, and when it last changed.
    struct Seen {
        serial: u64,
        at: Instant,
        moved: Instant,
        fps: f32,
    }

    static SEEN: LazyLock<Mutex<HashMap<Id, Seen>>> = LazyLock::new(Default::default);

    /// Pictures stopped for this long: the stream is lost.
    const LOST_AFTER: Duration = Duration::from_millis(2500);

    /// Looks at `source`'s pictures (the more often asked, the finer the rate; once a second is
    /// what the Inspector asks).
    pub fn status(source: Id) -> Status {
        let now = Instant::now();
        let Some((buffer, serial)) = crate::frames::latest(source) else {
            SEEN.lock().remove(&source);
            return Status::Connecting;
        };
        let size = crate::media_source::b_size(&buffer);
        let mut seen = SEEN.lock();
        let s = seen.entry(source).or_insert(Seen { serial, at: now, moved: now, fps: 0.0 });
        let dt = now.duration_since(s.at).as_secs_f32();
        if serial != s.serial {
            if dt > 0.2 {
                s.fps = (serial - s.serial) as f32 / dt;
                s.at = now;
            }
            s.serial = serial;
            s.moved = now;
        } else if dt > 0.2 {
            s.fps = 0.0;
            s.at = now;
        }
        if now.duration_since(s.moved) > LOST_AFTER {
            Status::Lost { size }
        } else {
            Status::Playing { size, fps: s.fps }
        }
    }
}

/// How `source`'s stream is doing now (cheap; ask about once a second).
#[cfg(any(target_os = "macos", windows))]
pub fn status(source: lightair_model::Id) -> Status {
    watch::status(source)
}
