//! `lightair mcp`: the remote API's MCP server on stdin/stdout, for agents that start their tools
//! as programs (`claude mcp add lightair -- …/lightair mcp`). Each message goes to the running
//! app's `/mcp` with the password from the Keychain; a tool call while Lightair is closed opens
//! it first.
//!
//! `lightair call <method> [params]`: one remote API call (docs/remote-api.md) to the running app,
//! with the Keychain's password, its result printed as JSON (for scripts: `lightair call
//! scene.switch '{"scene": "Main"}'`). Exits 1 with the error on stderr.

use std::io::{self, BufRead, Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Runs the bridge if that's what was asked for (the exit code).
pub fn main_if_asked() -> Option<i32> {
    match std::env::args().nth(1).as_deref() {
        Some("mcp") => Some(run()),
        Some("call") => Some(call_once()),
        _ => None,
    }
}

/// `lightair call <method> [params]`.
fn call_once() -> i32 {
    let args: Vec<String> = std::env::args().skip(2).collect();
    let Some(method) = args.first() else {
        eprintln!("usage: lightair call <method> [params as JSON]");
        return 2;
    };
    let params: serde_json::Value = match args.get(1).map(|p| serde_json::from_str(p)) {
        None => serde_json::json!({}),
        Some(Ok(p)) => p,
        Some(Err(e)) => {
            eprintln!("the params aren't JSON: {e}");
            return 2;
        }
    };
    let prefs = crate::prefs::load_from(&crate::prefs::path());
    let port: u16 =
        std::env::var("LIGHTAIR_REMOTE_PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(prefs.remote.port);
    let password = (prefs.remote.require_password || prefs.remote.lan).then(crate::secrets::remote_password).flatten();
    match rpc(port, password.as_deref(), method, params) {
        Ok(result) => {
            println!("{}", serde_json::to_string_pretty(&result).unwrap_or_default());
            0
        }
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}

/// One JSON-RPC call over `/rpc` (a WebSocket): its result, or the error's message.
fn rpc(
    port: u16,
    password: Option<&str>,
    method: &str,
    params: serde_json::Value,
) -> Result<serde_json::Value, String> {
    use tungstenite::client::IntoClientRequest;
    let mut req = format!("ws://127.0.0.1:{port}/rpc").into_client_request().map_err(|e| e.to_string())?;
    if let Some(p) = password
        && let Ok(v) = format!("Bearer {p}").parse()
    {
        req.headers_mut().insert("Authorization", v);
    }
    let stream = TcpStream::connect(("127.0.0.1", port)).map_err(|e| format!("Lightair isn't running ({e})"))?;
    stream.set_read_timeout(Some(Duration::from_secs(60))).map_err(|e| e.to_string())?;
    let (mut ws, _) = tungstenite::client(req, stream).map_err(|e| e.to_string())?;
    let msg = serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
    ws.send(tungstenite::Message::text(msg.to_string())).map_err(|e| e.to_string())?;
    loop {
        let m = ws.read().map_err(|e| e.to_string())?;
        let Ok(text) = m.to_text() else { continue };
        let Ok(v) = serde_json::from_str::<serde_json::Value>(text) else { continue };
        // (events may come first)
        if v.get("id") != Some(&serde_json::json!(1)) {
            continue;
        }
        let _ = ws.close(None);
        if let Some(e) = v.get("error") {
            return Err(e.get("message").and_then(|m| m.as_str()).unwrap_or("failed").to_string());
        }
        return Ok(v.get("result").cloned().unwrap_or(serde_json::Value::Null));
    }
}

/// What the bridge keeps between messages.
struct Bridge {
    port: u16,
    password: Option<String>,
    /// The remote API is on in Settings (a tool call may open Lightair).
    enabled: bool,
    out: Mutex<io::Stdout>,
    /// The app's session for this agent (`Mcp-Session-Id`).
    session: Mutex<Option<String>>,
    /// The agent's own `initialize`, sent again when Lightair started after it (or again).
    initialize: Mutex<Option<String>>,
    /// The agent's subscriptions, made again in a new session.
    subscriptions: Mutex<Vec<String>>,
    /// The notifications stream runs.
    listening: AtomicBool,
}

fn run() -> i32 {
    let prefs = crate::prefs::load_from(&crate::prefs::path());
    let port: u16 =
        std::env::var("LIGHTAIR_REMOTE_PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(prefs.remote.port);
    let password = (prefs.remote.require_password || prefs.remote.lan).then(crate::secrets::remote_password).flatten();
    let bridge = Arc::new(Bridge {
        port,
        password,
        enabled: prefs.remote.enabled,
        out: Mutex::new(io::stdout()),
        session: Mutex::new(None),
        initialize: Mutex::new(None),
        subscriptions: Mutex::new(vec![]),
        listening: AtomicBool::new(false),
    });
    let stdin = io::stdin();
    let mut running: Vec<std::thread::JoinHandle<()>> = vec![];
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let msg: serde_json::Value = serde_json::from_str(&line).unwrap_or_default();
        let method = msg.get("method").and_then(|m| m.as_str()).unwrap_or("").to_owned();
        // a tool call may wait for the person (or open Lightair): its own thread, so the agent's
        // answer to a question about it can come in meanwhile
        if matches!(method.as_str(), "tools/call" | "resources/read" | "prompts/get") {
            let b = bridge.clone();
            running.retain(|t| !t.is_finished());
            running.push(std::thread::spawn(move || b.forward(&line, &method)));
        } else {
            bridge.forward(&line, &method);
        }
    }
    // the agent closed its side: what it already asked is still answered
    for t in running {
        let _ = t.join();
    }
    0
}

impl Bridge {
    fn write(&self, message: &str) {
        let mut out = self.out.lock().unwrap_or_else(|e| e.into_inner());
        let _ = writeln!(out, "{message}").and_then(|_| out.flush());
    }

    /// One message from the agent: the app's answer (or answers) to stdout.
    fn forward(self: &Arc<Self>, line: &str, method: &str) {
        if method == "initialize" {
            *self.initialize.lock().unwrap_or_else(|e| e.into_inner()) = Some(line.to_owned());
            *self.session.lock().unwrap_or_else(|e| e.into_inner()) = None;
        }
        if method == "resources/subscribe" {
            self.subscriptions.lock().unwrap_or_else(|e| e.into_inner()).push(line.to_owned());
        }
        match self.send(line, method) {
            Ok(()) => {}
            Err(e) if refused(&e) => {
                if method == "tools/call" && self.enabled && open_app(self.port) {
                    if let Err(e) = self.send(line, method) {
                        if let Some(a) = error_for(line, &e.to_string()) {
                            self.write(&a);
                        }
                    }
                } else if let Some(a) = lightair_remote::mcp::answer_without_app(line.as_bytes()) {
                    self.write(&a);
                }
            }
            Err(e) => {
                if let Some(a) = error_for(line, &e.to_string()) {
                    self.write(&a);
                }
            }
        }
    }

    /// POSTs a message in this agent's session (making one first if Lightair has none for it),
    /// writing what comes back.
    fn send(self: &Arc<Self>, line: &str, method: &str) -> io::Result<()> {
        if method != "initialize" {
            self.ensure_session()?;
        }
        let session = self.session.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let answer = post(self.port, line.as_bytes(), self.password.as_deref(), session.as_deref(), &|m| self.write(m));
        let answer = match answer {
            // Lightair started again since: a new session, then once more
            Err(e) if e.kind() == io::ErrorKind::NotConnected && method != "initialize" => {
                *self.session.lock().unwrap_or_else(|e| e.into_inner()) = None;
                self.ensure_session()?;
                let session = self.session.lock().unwrap_or_else(|e| e.into_inner()).clone();
                post(self.port, line.as_bytes(), self.password.as_deref(), session.as_deref(), &|m| self.write(m))?
            }
            a => a?,
        };
        if method == "initialize" {
            if let Some(id) = answer.session {
                *self.session.lock().unwrap_or_else(|e| e.into_inner()) = Some(id);
                self.listen();
            }
        }
        Ok(())
    }

    /// A session for the agent's `initialize` (sent again), and its subscriptions made again.
    fn ensure_session(self: &Arc<Self>) -> io::Result<()> {
        if self.session.lock().unwrap_or_else(|e| e.into_inner()).is_some() {
            return Ok(());
        }
        let Some(init) = self.initialize.lock().unwrap_or_else(|e| e.into_inner()).clone() else { return Ok(()) };
        let answer = post(self.port, init.as_bytes(), self.password.as_deref(), None, &|_| {})?;
        let Some(id) = answer.session else { return Ok(()) };
        *self.session.lock().unwrap_or_else(|e| e.into_inner()) = Some(id.clone());
        let initialized = br#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#;
        let _ = post(self.port, initialized, self.password.as_deref(), Some(&id), &|_| {});
        let subscriptions = self.subscriptions.lock().unwrap_or_else(|e| e.into_inner()).clone();
        for s in subscriptions {
            let _ = post(self.port, s.as_bytes(), self.password.as_deref(), Some(&id), &|_| {});
        }
        self.listen();
        Ok(())
    }

    /// Keeps the session's notifications stream open (`GET /mcp`), its messages to stdout,
    /// reconnecting while Lightair restarts.
    fn listen(self: &Arc<Self>) {
        if self.listening.swap(true, Ordering::AcqRel) {
            return;
        }
        let b = self.clone();
        std::thread::spawn(move || {
            loop {
                let session = b.session.lock().unwrap_or_else(|e| e.into_inner()).clone();
                match session {
                    Some(id) => match stream_notifications(b.port, b.password.as_deref(), &id, &|m| b.write(m)) {
                        // the session is gone (Lightair started again): a new one on the next message
                        Err(e) if e.kind() == io::ErrorKind::NotConnected => {
                            let mut s = b.session.lock().unwrap_or_else(|e| e.into_inner());
                            if s.as_deref() == Some(id.as_str()) {
                                *s = None;
                            }
                            drop(s);
                            // made again at once, so subscriptions keep coming
                            let _ = b.ensure_session_quietly();
                        }
                        _ => std::thread::sleep(Duration::from_secs(2)),
                    },
                    None => {
                        let _ = b.ensure_session_quietly();
                        std::thread::sleep(Duration::from_secs(2));
                    }
                }
            }
        });
    }

    /// As `ensure_session`, from the stream's thread (which mustn't start another).
    fn ensure_session_quietly(self: &Arc<Self>) -> io::Result<()> {
        if self.subscriptions.lock().unwrap_or_else(|e| e.into_inner()).is_empty() {
            return Ok(());
        }
        self.ensure_session()
    }
}

fn refused(e: &io::Error) -> bool {
    matches!(e.kind(), io::ErrorKind::ConnectionRefused | io::ErrorKind::ConnectionReset | io::ErrorKind::NotFound)
}

/// A JSON-RPC error for the request on `line` (nothing for a notification).
fn error_for(line: &str, message: &str) -> Option<String> {
    let id = serde_json::from_str::<serde_json::Value>(line).ok()?.get("id")?.clone();
    Some(serde_json::json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32000, "message": format!("Lightair: {message}")}}).to_string())
}

/// Opens the app this binary belongs to and waits for its remote API.
fn open_app(port: u16) -> bool {
    let Ok(exe) = std::env::current_exe() else { return false };
    if cfg!(windows) {
        // the app itself, on its own (not this bridge's child: it outlives the agent's session)
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const DETACHED_PROCESS: u32 = 0x0000_0008;
            const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
            let started = std::process::Command::new(&exe)
                .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn();
            if started.is_err() {
                return false;
            }
        }
    } else {
        // …/Lightair.app/Contents/MacOS/lightair
        let Some(bundle) = exe.ancestors().nth(3).filter(|b| b.extension().is_some_and(|e| e == "app")) else {
            return false;
        };
        if std::process::Command::new("open").arg("-g").arg(bundle).status().is_err() {
            return false;
        }
    }
    let until = Instant::now() + Duration::from_secs(40);
    while Instant::now() < until {
        if TcpStream::connect(("127.0.0.1", port)).is_ok() {
            // the window answers once it's up
            std::thread::sleep(Duration::from_millis(500));
            return true;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    false
}

/// What a POST brought back besides the messages already written.
struct Posted {
    /// The session `initialize` started.
    session: Option<String>,
}

/// POSTs one message, writing each message that comes back (one JSON answer, or a stream of
/// events: questions for the person, then the answer). A `NotConnected` error: the session is
/// unknown (Lightair started again).
fn post(port: u16, body: &[u8], password: Option<&str>, session: Option<&str>, write: &dyn Fn(&str)) -> io::Result<Posted> {
    let mut s = TcpStream::connect(("127.0.0.1", port))?;
    // the person may be asked in Lightair's window first (90 s at most)
    s.set_read_timeout(Some(Duration::from_secs(150)))?;
    let auth = password.map(|p| format!("Authorization: Bearer {p}\r\n")).unwrap_or_default();
    let session_header = session.map(|id| format!("Mcp-Session-Id: {id}\r\n")).unwrap_or_default();
    write!(
        s,
        "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nAccept: application/json, text/event-stream\r\n{auth}{session_header}Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )?;
    s.write_all(body)?;
    let mut reader = io::BufReader::new(s);
    let (status, headers) = read_head(&mut reader)?;
    let header = |name: &str| headers.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.clone());
    match status {
        200 => {}
        202 => return Ok(Posted { session: None }),
        401 => return Err(io::Error::other("the remote API password didn't match (Settings › Remote API)")),
        404 if session.is_some() => return Err(io::ErrorKind::NotConnected.into()),
        s => return Err(io::Error::other(format!("HTTP {s}"))),
    }
    let posted = Posted { session: header("mcp-session-id") };
    if header("content-type").is_some_and(|t| t.starts_with("text/event-stream")) {
        read_events(&mut reader, write)?;
    } else {
        let mut body = String::new();
        reader.read_to_string(&mut body)?;
        if !body.trim().is_empty() {
            write(body.trim());
        }
    }
    Ok(posted)
}

/// `GET /mcp`: the session's notifications, each to `write`, until the stream ends.
fn stream_notifications(port: u16, password: Option<&str>, session: &str, write: &dyn Fn(&str)) -> io::Result<()> {
    let mut s = TcpStream::connect(("127.0.0.1", port))?;
    // the server says it's there every 15 s
    s.set_read_timeout(Some(Duration::from_secs(60)))?;
    let auth = password.map(|p| format!("Authorization: Bearer {p}\r\n")).unwrap_or_default();
    write!(
        s,
        "GET /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAccept: text/event-stream\r\n{auth}Mcp-Session-Id: {session}\r\nConnection: close\r\n\r\n"
    )?;
    let mut reader = io::BufReader::new(s);
    let (status, _) = read_head(&mut reader)?;
    match status {
        200 => read_events(&mut reader, write),
        404 | 400 => Err(io::ErrorKind::NotConnected.into()),
        s => Err(io::Error::other(format!("HTTP {s}"))),
    }
}

/// An HTTP answer's status and headers.
fn read_head(reader: &mut impl BufRead) -> io::Result<(u16, Vec<(String, String)>)> {
    let mut line = String::new();
    reader.read_line(&mut line)?;
    let status: u16 = line.get(9..12).and_then(|s| s.parse().ok()).ok_or_else(|| io::Error::other("bad answer"))?;
    let mut headers = vec![];
    loop {
        line.clear();
        if reader.read_line(&mut line)? == 0 || line.trim().is_empty() {
            break;
        }
        if let Some((n, v)) = line.split_once(':') {
            headers.push((n.trim().to_owned(), v.trim().to_owned()));
        }
    }
    Ok((status, headers))
}

/// Server-sent events: each event's data (a JSON message) to `write`, until the stream ends.
fn read_events(reader: &mut impl BufRead, write: &dyn Fn(&str)) -> io::Result<()> {
    let mut data = String::new();
    let mut line = String::new();
    loop {
        line.clear();
        if reader.read_line(&mut line)? == 0 {
            return Ok(());
        }
        let l = line.trim_end_matches(['\r', '\n']);
        if l.is_empty() {
            if !data.is_empty() {
                write(&data);
                data.clear();
            }
        } else if let Some(d) = l.strip_prefix("data:") {
            if !data.is_empty() {
                data.push('\n');
            }
            data.push_str(d.trim_start());
        }
    }
}
