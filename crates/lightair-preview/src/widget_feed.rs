//! macOS: what the compositor's native widgets show, from the same places their pages read it:
//! the app's chat hub (chat, events and this session's totals), the widget server's storage (a
//! counter's value, a subathon timer's state) and the widget server's alert queue (the alert an
//! alert box shows now).
//!
//! The alert queue lives in the widget server, which hands each alert to the alert box's page
//! over its event feed when the page is ready. The compositor listens on that feed too (one more
//! connection for the same widget, read only), so it draws each alert when the page shows it;
//! the page still plays its sound and speech, which go into the mixer as the page's sound.
//!
//! Besides the hub, a widget shows what the widget server gives it alone
//! (`Widgets::extras`): its placeholder's samples while it's set up, and the tests its Inspector
//! sent it.

use std::collections::HashMap;
use std::io::ErrorKind;
use std::net::{SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use lightair_engine::{shown, widgets};
use lightair_live::{ChatEvent, Hub, Images};
use lightair_render::generate::Raster;
use lightair_widgets::session::Session;
use lightair_widgets::{Extras, Instance, Widgets};
use parking_lot::{Mutex, RwLock};
use serde_json::{Map, Value};

/// Chat and events kept for the widgets (a chat box shows at most its last 30 or so).
const KEPT: usize = 300;
/// The chat is read again at most this often while it changes.
const CHAT_PERIOD: Duration = Duration::from_millis(100);
/// An alert box's feed is closed when nothing has asked for its alert for this long.
const UNWANTED: Duration = Duration::from_secs(5);

static LIVE: RwLock<Option<Arc<Live>>> = RwLock::new(None);

/// Gives the compositor's widgets the workspace's chat hub, widget server and emote pictures
/// (called when a workspace opens; the newest replaces the last).
pub fn feed_widgets(hub: &Hub, server: Option<&Widgets>, images: Option<Images>) {
    let emotes = Arc::new(Emotes { images, decoded: Mutex::new(HashMap::new()), serial: Arc::new(AtomicU64::new(0)) });
    if let Some(images) = &emotes.images {
        let serial = emotes.serial.clone();
        images.on_ready(move || {
            serial.fetch_add(1, Ordering::Relaxed);
        });
    }
    let seen = hub.history().last().map_or(0, |e| e.id);
    let live = Arc::new(Live {
        hub: hub.clone(),
        server: server.cloned(),
        dirty: AtomicBool::new(true),
        chat: Mutex::new(Chat {
            seen,
            events: Arc::new(Vec::new()),
            serial: 0,
            read_at: None,
            session: Session::default(),
            sessions: HashMap::new(),
        }),
        storage: Mutex::new(HashMap::new()),
        alerts: Mutex::new(HashMap::new()),
        emotes,
    });
    let weak: Weak<Live> = Arc::downgrade(&live);
    hub.on_change(move || {
        if let Some(live) = weak.upgrade() {
            live.dirty.store(true, Ordering::Release);
        }
    });
    *LIVE.write() = Some(live);
}

/// What the widgets are fed from, once the app has given it.
pub(crate) fn live() -> Option<Arc<Live>> {
    LIVE.read().clone()
}

/// A widget's storage as last read: the server's storage serial then, a number that changes with
/// it, and what it holds.
type Stored = (u64, u64, Map<String, Value>);

pub(crate) struct Live {
    hub: Hub,
    server: Option<Widgets>,
    /// The hub has something new since the chat was last read.
    dirty: AtomicBool,
    chat: Mutex<Chat>,
    /// Each widget's storage as last read.
    storage: Mutex<HashMap<String, Stored>>,
    /// The alert boxes' feeds, by widget id.
    alerts: Mutex<HashMap<String, Arc<Watch>>>,
    /// The chat box's emote pictures.
    emotes: Arc<Emotes>,
}

/// Emote pictures decoded so far, by address and height (`None`: couldn't be read).
type Decoded = HashMap<(String, u32), Option<Arc<Raster>>>;

/// Emote pictures for the chat box: each decoded once at each height, from the emote cache's
/// files (fetched there the first time) or a `data:` address.
struct Emotes {
    images: Option<Images>,
    decoded: Mutex<Decoded>,
    /// Changes when a picture arrives in the cache.
    serial: Arc<AtomicU64>,
}

/// Pictures kept decoded (the oldest are dropped all at once past this).
const MAX_EMOTES: usize = 2000;

impl Emotes {
    /// `url`'s picture `height` pixels high, premultiplied; `None` while it's still coming (or
    /// can't be read).
    fn picture(&self, url: &str, height: u32) -> Option<Raster> {
        let key = (url.to_string(), height);
        if let Some(known) = self.decoded.lock().get(&key) {
            return known.as_deref().cloned();
        }
        let bytes = match url.strip_prefix("data:") {
            Some(data) => {
                use base64::Engine;
                let (kind, body) = data.split_once(',')?;
                kind.ends_with(";base64").then(|| base64::engine::general_purpose::STANDARD.decode(body).ok()).flatten()
            }
            // (not there yet: asked for, and drawn once it arrives)
            None => std::fs::read(self.images.as_ref()?.get(url)?).ok(),
        };
        let picture = bytes.and_then(|b| shown::emote(&b, height)).map(Arc::new);
        let mut decoded = self.decoded.lock();
        if decoded.len() >= MAX_EMOTES {
            decoded.clear();
        }
        decoded.insert(key, picture.clone());
        picture.as_deref().cloned()
    }
}

struct Chat {
    /// The last event counted in the session's totals.
    seen: u64,
    /// The newest events (oldest first), as the hub has them now (deletions marked).
    events: Arc<Vec<ChatEvent>>,
    /// Changes whenever `events` or the totals do.
    serial: u64,
    read_at: Option<Instant>,
    /// This session's totals, as the widget server counts them (every platform, then each).
    session: Session,
    sessions: HashMap<String, Session>,
}

impl Live {
    /// Reads what's new in the chat (at most every [`CHAT_PERIOD`]).
    pub(crate) fn refresh(&self) {
        if !self.dirty.load(Ordering::Acquire) {
            return;
        }
        let mut chat = self.chat.lock();
        if chat.read_at.is_some_and(|t| t.elapsed() < CHAT_PERIOD) {
            return;
        }
        self.dirty.store(false, Ordering::Release);
        chat.read_at = Some(Instant::now());
        // from the oldest kept, so deletions since are seen
        let from = chat.events.first().map_or(0, |e| e.id.saturating_sub(1));
        let read = self.hub.since(from);
        let seen = chat.seen;
        for e in read.iter().filter(|e| e.id > seen) {
            chat.session.add(e);
            chat.sessions.entry(e.platform.clone()).or_default().add(e);
            chat.seen = e.id;
        }
        let skip = read.len().saturating_sub(KEPT);
        chat.events = Arc::new(read[skip..].to_vec());
        chat.serial += 1;
    }

    /// The chat kept, and a number that changes with it.
    fn chat(&self) -> (Arc<Vec<ChatEvent>>, u64) {
        let chat = self.chat.lock();
        (chat.events.clone(), chat.serial)
    }

    /// The session's totals as the widget `i` gets them: every platform's, or those of the
    /// platforms it listens to.
    fn session_for(&self, i: &Instance) -> Session {
        let chat = self.chat.lock();
        if i.platforms.is_empty() {
            return chat.session.clone();
        }
        Session::merged(i.platforms.iter().filter_map(|p| chat.sessions.get(p)))
    }

    /// What the widget `id` stored, and a number that changes with it (`None` without a widget
    /// server).
    fn storage(&self, id: &str) -> Option<(u64, Map<String, Value>)> {
        let server = self.server.as_ref()?;
        let serial = server.storage_serial();
        let mut all = self.storage.lock();
        if let Some((read, version, stored)) = all.get(id)
            && *read == serial
        {
            return Some((*version, stored.clone()));
        }
        let stored = server.storage(id);
        let version = match all.get(id) {
            Some((_, v, old)) if *old == stored => *v,
            Some((_, v, _)) => v + 1,
            None => 1,
        };
        all.insert(id.to_string(), (serial, version, stored.clone()));
        Some((version, stored))
    }

    /// The alert the alert box `i` shows now, and when it came; starts listening to its feed.
    fn alert(&self, i: &Instance) -> Option<(ChatEvent, Instant)> {
        let server = self.server.as_ref()?;
        let watch = {
            let mut alerts = self.alerts.lock();
            alerts.retain(|_, w| !w.ended.load(Ordering::Acquire));
            alerts
                .entry(i.id.clone())
                .or_insert_with(|| Watch::start(server.port(), i.id.clone(), i.key.clone()))
                .clone()
        };
        *watch.asked.lock() = Instant::now();
        watch.current.lock().clone()
    }

    /// What widget `i` shows besides the hub's events: its placeholder, its own tests.
    fn extras(&self, i: &Instance) -> Extras {
        self.server.as_ref().map(|s| s.extras(&i.id)).unwrap_or_default()
    }

    /// A number that changes with any widget's extras.
    fn extras_serial(&self) -> u64 {
        self.server.as_ref().map_or(0, Widgets::extras_serial)
    }

    /// Whether widgets that keep their state in the widget server (counter, subathon timer,
    /// alert box) can be drawn here.
    fn has_server(&self) -> bool {
        self.server.is_some()
    }
}

// ---------------------------------------------------------------- an alert box's feed

/// One alert box's event feed, read on a thread of its own while the compositor draws it.
struct Watch {
    /// When the compositor last asked for its alert.
    asked: Mutex<Instant>,
    /// The alert on now (the event the page was handed) and when it came.
    current: Mutex<Option<(ChatEvent, Instant)>>,
    /// The thread has stopped (nothing asked for a while).
    ended: AtomicBool,
}

impl Watch {
    fn start(port: u16, id: String, key: String) -> Arc<Watch> {
        let watch = Arc::new(Watch {
            asked: Mutex::new(Instant::now()),
            current: Mutex::new(None),
            ended: AtomicBool::new(false),
        });
        let started = std::thread::Builder::new()
            .name("lightair-compose-alerts".into())
            .spawn({
                let watch = watch.clone();
                move || {
                    watch.run(port, &id, &key);
                    watch.ended.store(true, Ordering::Release);
                }
            })
            .is_ok();
        if !started {
            watch.ended.store(true, Ordering::Release);
        }
        watch
    }

    fn wanted(&self) -> bool {
        self.asked.lock().elapsed() < UNWANTED
    }

    /// Connects to the widget's feed (again after a failure) until it isn't wanted any more.
    fn run(&self, port: u16, id: &str, key: &str) {
        let mut wait = Duration::from_millis(500);
        while self.wanted() {
            match self.listen(port, id, key) {
                Ok(()) => wait = Duration::from_millis(500),
                Err(e) => {
                    tracing::debug!(%e, "compositor: an alert box's feed");
                    wait = (wait * 2).min(Duration::from_secs(5));
                }
            }
            *self.current.lock() = None;
            let until = Instant::now() + wait;
            while self.wanted() && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    }

    /// Reads one connection's messages: an `alert` is the one shown from now, a `skip` ends it.
    fn listen(&self, port: u16, id: &str, key: &str) -> Result<(), String> {
        let address = SocketAddr::from(([127, 0, 0, 1], port));
        let stream = TcpStream::connect_timeout(&address, Duration::from_secs(2)).map_err(|e| e.to_string())?;
        stream.set_read_timeout(Some(Duration::from_secs(2))).map_err(|e| e.to_string())?;
        let url = format!("ws://127.0.0.1:{port}/w/{id}/ws?key={key}");
        let (mut ws, _) = tungstenite::client(url.as_str(), stream).map_err(|e| e.to_string())?;
        ws.get_ref().set_read_timeout(Some(Duration::from_millis(200))).map_err(|e| e.to_string())?;
        while self.wanted() {
            match ws.read() {
                Ok(tungstenite::Message::Text(text)) => {
                    let Ok(m) = serde_json::from_str::<Value>(text.as_str()) else { continue };
                    match m["type"].as_str() {
                        Some("alert") => {
                            if let Ok(e) = serde_json::from_value::<ChatEvent>(m["event"].clone()) {
                                *self.current.lock() = Some((e, Instant::now()));
                            }
                        }
                        Some("skip") => *self.current.lock() = None,
                        _ => {}
                    }
                }
                Ok(tungstenite::Message::Close(_)) => return Ok(()),
                Ok(_) => {}
                Err(tungstenite::Error::Io(e)) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                    // pongs and the like go out
                    let _ = ws.flush();
                }
                Err(tungstenite::Error::ConnectionClosed | tungstenite::Error::AlreadyClosed) => return Ok(()),
                Err(e) => return Err(e.to_string()),
            }
        }
        let _ = ws.close(None);
        let _ = ws.flush();
        Ok(())
    }
}

// ---------------------------------------------------------------- what a widget is drawn from

/// Whether the compositor can draw the widget `i` itself: one of the built-in kinds the native
/// widgets draw, not made its own (its page's code changed), with what it reads at hand.
pub(crate) fn drawn_here(i: &Instance) -> bool {
    if i.custom.is_some() || !widgets::NATIVE.contains(&i.kind.as_str()) {
        return false;
    }
    let Some(live) = live() else { return false };
    match i.kind.as_str() {
        "counter" | "subathon" | "alert-box" => live.has_server(),
        _ => true,
    }
}

/// A widget's picture now, as the native widgets draw it, with what its page would show.
pub(crate) struct Prepared {
    shown: shown::Shown,
    /// A chat box's emote pictures.
    emotes: Option<Arc<Emotes>>,
}

/// What decides the picture of widget `i` at `size` now, cheaply (without resolving it): the
/// picture is made again only when this changes.
pub(crate) fn probe(live: &Live, i: &Instance, size: (u32, u32)) -> String {
    let now_ms = now_ms();
    let (_, serial) = live.chat();
    let chat = match i.kind.as_str() {
        "counter" | "subathon" | "alert-box" => 0,
        _ => serial,
    };
    // a chat box whose messages go after a while, and a subathon's clock: each second
    let tick = match i.kind.as_str() {
        "subathon" => now_ms / 1000,
        "chat-box" if num(&widgets::values(i), "hideAfter") > 0.0 => now_ms / 1000,
        _ => 0,
    };
    let stored = match i.kind.as_str() {
        "counter" | "subathon" => live.storage(&i.id).map_or(0, |(v, _)| v),
        _ => 0,
    };
    let alert = match i.kind.as_str() {
        "alert-box" => given(live, i, |g| shown::alert_shown(&widgets::values(i), g)).map_or(0, |a| a.id),
        _ => 0,
    };
    // its placeholder and its own tests
    let extras = match i.kind.as_str() {
        "chat-box" | "event-list" | "alert-box" | "label" => live.extras_serial(),
        _ => 0,
    };
    // a chat box's emote pictures arriving
    let emotes = if i.kind == "chat-box" { live.emotes.serial.load(Ordering::Relaxed) } else { 0 };
    format!("{}|{}|{}x{}|{chat}|{tick}|{stored}|{alert}|{extras}|{emotes}", i.kind, i.fields, size.0, size.1)
}

/// What widget `i` is given now.
fn given<T>(live: &Live, i: &Instance, f: impl FnOnce(&shown::Given) -> T) -> T {
    let kind = i.kind.as_str();
    let session = if matches!(kind, "goal" | "label") { live.session_for(i) } else { Session::default() };
    let stored = if matches!(kind, "counter" | "subathon") { live.storage(&i.id).map(|(_, s)| s) } else { None };
    let alert = if kind == "alert-box" { live.alert(i) } else { None };
    let Extras { placeholder, tested } = live.extras(i);
    f(&shown::Given {
        chat: &live.chat().0,
        session: &session,
        stored: &stored.unwrap_or_default(),
        alert: alert.as_ref().map(|(e, at)| (e, at.elapsed().as_secs_f64())),
        placeholder: placeholder.as_deref(),
        tested: &tested,
        now_ms: now_ms(),
    })
}

/// What widget `i` is drawn from now ([`shown::prepare`]).
pub(crate) fn prepare(live: &Live, i: &Instance, size: (u32, u32)) -> Prepared {
    let shown = given(live, i, |g| shown::prepare(i, size, g));
    Prepared { shown, emotes: (i.kind == "chat-box").then(|| live.emotes.clone()) }
}

impl Prepared {
    /// The picture: premultiplied RGBA and its size.
    pub(crate) fn draw(&self) -> (Vec<u8>, (u32, u32)) {
        let picture = |url: &str, height: u32| self.emotes.as_ref().and_then(|e| e.picture(url, height));
        self.shown.draw(self.emotes.is_some().then_some(&picture as widgets::EmotePicture))
    }
}

fn num(v: &Map<String, Value>, k: &str) -> f64 {
    num_or(v, k, 0.0)
}

fn num_or(v: &Map<String, Value>, k: &str, default: f64) -> f64 {
    v.get(k).and_then(|x| x.as_f64().or_else(|| x.as_str().and_then(|s| s.trim().parse().ok()))).unwrap_or(default)
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}
