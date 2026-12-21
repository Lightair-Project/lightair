//! Remote guests in the Studio (docs/plans/remote-guests.md, guests-relay-and-local-recording.md):
//! what the host sees and does. The server, the media and the return sound are
//! `lightair_host::guests` (and `lightair-guests` under it); here:
//!
//! - **Inviting** (`sheet`): a guest is a person with their own link that works every episode
//!   (kept in the Keychain), chosen from the people invited before or new; a preset; the link,
//!   Hide my address, the network check.
//! - **The lobby** (`lobby`): who is asking to join, when and from where; Admit or Decline.
//! - **Each guest's row and Inspector** (`row`, `inspector`): their state, connection, picture and
//!   their own recording's upload. Their sound is on their mixer strip (`crate::mixer`'s guest
//!   rows).
//! - **Guests' recordings** (`uploads`): the overview from the toolbar, what's still coming
//!   after the show, the warning on stopping with uploads coming.
//! - **Settings › Guests** and Connect Cloudflare (`cloudflare`, and `settings/guests.rs`).
//!
//! While any guest asks for it, the program is drawn small a few times a second and sent to
//! them as a JPEG (the picture in their page's corner).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Once;
use std::time::{Duration, Instant};

use gpui_kit::*;
use lightair_host::guests as host;
use lightair_host::guests::Phase;
use lightair_host::guests::api::{CallStats, Echo, PageReport, Route, Status, UploadView};
use lightair_model::{Command, Id, Source};
use serde_json::{Value, json};

use super::StudioWindow;
use crate::ui::tok;

pub(super) mod cloudflare;
mod inspector;
mod lobby;
mod row;
mod sheet;
pub(crate) mod store;
mod uploads;

pub(super) use row::icon_colour;
pub(super) use sheet::GuestSheet;

pub(crate) const KIND: &str = host::KIND;

/// The program's width as guests see it.
const PICTURE_WIDTH: usize = 480;

/// The guests' side's own state in the window.
#[derive(Default)]
pub(super) struct GuestsUi {
    /// The overview of guests' recordings is open, and where its toolbar button is.
    pub overview: bool,
    pub chip: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// The footer's readout of guests' recordings (where it is), and the overview opened from it.
    pub footer: Rc<Cell<Option<Bounds<Pixels>>>>,
    pub overview_from_footer: bool,
    /// Stopping the recording with uploads coming: warned (for this recording), and the warning
    /// open.
    pub warned: Option<String>,
    pub warning: bool,
    /// Connect Cloudflare, while open.
    pub connect: Option<cloudflare::Connect>,
    /// Settings › Guests: each Test's result ("relay", "storage"), while one runs `None`.
    pub tests: HashMap<&'static str, Option<Result<String, String>>>,
    /// The recording guests record for now: its id, raw, its folder.
    pub recording: Option<(String, bool, std::path::PathBuf)>,
}

/// Whether a relay is set now, and storage for guests' recordings (as last applied).
static RELAY_SET: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static STORAGE_SET: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether the host has a relay set (for Hide my address).
pub(super) fn relay_set() -> bool {
    RELAY_SET.load(std::sync::atomic::Ordering::Relaxed)
}

/// Whether guests' recordings go to the host's storage now.
pub(super) fn storage_set() -> bool {
    STORAGE_SET.load(std::sync::atomic::Ordering::Relaxed)
}

/// Sets the relay and the storage on the service (and remembers which are set).
pub(super) fn set_relay_storage(relay: Option<Option<host::api::Relay>>, storage: Option<Option<host::api::Storage>>) {
    if let Some(r) = relay {
        RELAY_SET.store(r.is_some(), std::sync::atomic::Ordering::Relaxed);
        host::service().set_relay(r);
    }
    if let Some(s) = storage {
        STORAGE_SET.store(s.is_some(), std::sync::atomic::Ordering::Relaxed);
        host::service().set_storage(s);
    }
    DIGEST.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

/// What the guests' side looks like, summed up: it changes when anything shown does.
static DIGEST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The guests' service, with this app's secret store (the Keychain) and Settings › Guests
/// applied the first time.
pub(crate) fn service() -> &'static host::api::Guests {
    static INIT: Once = Once::new();
    INIT.call_once(|| {
        host::api::set_secret_store(
            Box::new(crate::secrets::guest_secret),
            Box::new(|name, value| {
                if let Err(e) = crate::secrets::set_guest_secret(name, value) {
                    tracing::warn!(%e, "guests: couldn't keep a secret in the Keychain");
                }
            }),
        );
        store::load();
        apply_settings();
    });
    host::service()
}

/// Settings › Guests applied to the service: where links point now; the relay's and the
/// storage's keys read from the Keychain on a thread of their own.
pub(super) fn apply_settings() {
    let s = store::settings();
    let base = match crate::secrets::hook_var("LIGHTAIR_CHECK_SIGNALLING") {
        Some(stand_in) => Some(stand_in),
        None => match s.signalling() {
            store::Signalling::LightairApp => Some(host::api::LIGHTAIR_APP.to_string()),
            store::Signalling::SameNetwork => None,
        },
    };
    if let Err(e) = host::service().set_signalling(base.as_deref()) {
        tracing::warn!(%e, "guests: signalling not set");
    }
    let (relay, storage) = (s.relay, s.dest() == store::Dest::R2);
    std::thread::spawn(move || {
        let relay = relay.then(cloudflare::kept_relay).flatten();
        let storage = storage.then(cloudflare::kept_storage).flatten();
        set_relay_storage(Some(relay), Some(storage));
    });
}

// ------------------------------------------------------------------ what a guest's state is

/// What the app knows of a guest now: from the service, or (test copies) made up for a check.
#[derive(Debug, Clone, Default)]
pub(crate) struct Facts {
    pub status: Option<Status>,
    pub report: Option<PageReport>,
    pub stats: Option<CallStats>,
    pub upload: Option<UploadView>,
    pub echo: Option<Echo>,
}

thread_local! {
    /// Test copies: guests' states made up for a check (`guest-fake`), by key.
    static FAKE: RefCell<HashMap<String, Facts>> = RefCell::new(HashMap::new());
    /// Test copies: the network check's verdict made up for a check (`guest-net`).
    static FAKE_NET: RefCell<Option<host::api::NetworkCheck>> = const { RefCell::new(None) };
    /// When each guest started joining (a call that doesn't come up in 20 s can't connect).
    static JOINING: RefCell<HashMap<String, Instant>> = RefCell::new(HashMap::new());
    /// People's own links, as read from the Keychain (`None`: none kept), by person.
    static LINKS: RefCell<HashMap<String, Option<String>>> = RefCell::new(HashMap::new());
    /// Each guest's upload setting as last told to their page, and whether they were live then.
    static UPLOAD_MODES: RefCell<HashMap<String, (String, bool)>> = RefCell::new(HashMap::new());
    static RUNNING: Cell<bool> = const { Cell::new(false) };
    /// The show records now (guests record along on their side).
    pub(super) static SHOW_RECORDING: Cell<bool> = const { Cell::new(false) };
    static PUMP: RefCell<Option<Pump>> = const { RefCell::new(None) };
}

impl Facts {
    pub fn of(key: &str) -> Facts {
        if let Some(f) = FAKE.with_borrow(|f| f.get(key).cloned()) {
            return f;
        }
        let g = host::service();
        Facts {
            status: g.status(key),
            report: g.report(key),
            stats: g.stats(key),
            upload: g.upload(key),
            echo: g.echo(key),
        }
    }

    pub fn phase(&self) -> Option<Phase> {
        self.status.as_ref().map(|s| s.phase)
    }

    pub fn route(&self) -> Route {
        self.stats.map(|s| s.route).or(self.status.as_ref().map(|s| s.route)).unwrap_or_default()
    }
}

/// The network check (or, in a check, the one made up).
pub(super) fn network() -> host::api::NetworkCheck {
    FAKE_NET.with_borrow(|n| n.clone()).unwrap_or_else(|| host::service().network())
}

/// Where a guest is, as the host sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum State {
    /// No link (stopped, or never made).
    NoLink,
    Waiting,
    Asking,
    Joining,
    Live,
    /// Live, but their call is losing pictures or sound.
    Struggling,
    /// Their network blocks direct calls (the lobby test failed, or the call never came up).
    CantConnect,
    Reconnecting,
    /// Left the show (their page may stay to send the rest of their recording).
    Left,
    Ended,
}

pub(super) struct Look {
    pub state: State,
    /// The name they gave, else the source's.
    pub who: String,
    pub facts: Facts,
}

impl Look {
    pub fn of(source: &Source) -> Look {
        let key = source.id.to_string();
        let facts = Facts::of(&key);
        let who = facts
            .status
            .as_ref()
            .and_then(|s| s.name.clone())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| source.name.clone());
        let blocked = facts.report.as_ref().is_some_and(|r| r.probe.as_ref().is_some_and(|p| !p.0));
        let stuck = JOINING.with_borrow(|j| j.get(&key).is_some_and(|t| t.elapsed() > Duration::from_secs(20)));
        let state = match facts.phase() {
            None => State::NoLink,
            Some(Phase::Waiting) => State::Waiting,
            Some(Phase::Knocking) if blocked => State::CantConnect,
            Some(Phase::Knocking) => State::Asking,
            Some(Phase::Joining) if blocked || stuck => State::CantConnect,
            Some(Phase::Joining) => State::Joining,
            Some(Phase::Live) if facts.report.as_ref().is_some_and(|r| r.left_show) => State::Left,
            Some(Phase::Live) if struggling(&facts) => State::Struggling,
            Some(Phase::Live) => State::Live,
            Some(Phase::Reconnecting) => State::Reconnecting,
            Some(Phase::Left) => State::Left,
            Some(Phase::Ended) => State::Ended,
        };
        Look { state, who, facts }
    }

    /// Its colour: the row's dot, the state's words.
    pub fn colour(&self) -> Hsla {
        match self.state {
            State::Live => tok::ok(),
            State::Asking | State::Struggling | State::Reconnecting => tok::warn(),
            State::CantConnect => tok::error(),
            _ => tok::text_tertiary(),
        }
    }

    /// The picture as it arrives ("1080p 30fps"), once it does.
    pub fn picture(&self) -> Option<String> {
        let s = self.facts.stats.filter(|s| s.height > 0)?;
        Some(if s.fps > 0.0 { format!("{}p {:.0}fps", s.height, s.fps) } else { format!("{}p", s.height) })
    }

    pub fn route(&self) -> Route {
        self.facts.route()
    }

    /// Their recording's upload, as far as it's got (0–1).
    pub fn uploaded(&self) -> Option<f32> {
        let u = self.facts.upload.as_ref()?;
        if u.complete {
            return Some(1.0);
        }
        (u.total > 0).then(|| (u.here as f64 / u.total as f64).clamp(0.0, 1.0) as f32)
    }

    /// The show records, they're on the call, and their side isn't recording (an unsupported
    /// browser, a private window, no room, a failure): why, as their page said, if it did.
    pub fn not_recording(&self) -> Option<String> {
        if !SHOW_RECORDING.with(Cell::get) || !matches!(self.state, State::Live | State::Struggling) {
            return None;
        }
        let rec = &self.facts.report.as_ref()?.recording;
        if rec["state"].as_str() == Some("recording") {
            return None;
        }
        Some(rec["error"].as_str().map(str::to_string).unwrap_or_default())
    }

    /// The line under their name in Layers.
    pub fn line(&self) -> String {
        if self.not_recording().is_some() {
            return "Not recording on their side".into();
        }
        match self.state {
            State::NoLink => "No link".into(),
            State::Waiting => "Waiting to join".into(),
            State::Asking => "Asking to join…".into(),
            State::Joining => "Joining…".into(),
            State::CantConnect => "Can't connect".into(),
            State::Reconnecting => "Reconnecting…".into(),
            // (the upload's % is in the row's marks)
            State::Left => "Left".into(),
            State::Ended => "Link revoked".into(),
            // (the numbers are in the Inspector: the row says what to look at)
            State::Struggling => "Struggling".into(),
            State::Live => {
                let mut parts =
                    if self.state == State::Struggling { vec!["Struggling".to_string()] } else { Vec::new() };
                if let Some(h) = self.facts.stats.map(|s| s.height).filter(|h| *h > 0) {
                    parts.push(if h >= 2160 { "4K".into() } else { format!("{h}p") });
                }
                if self.route() == Route::Relayed {
                    parts.push("relayed".into());
                } else if self.state != State::Struggling
                    && let Some(ms) = self.facts.stats.map(|s| s.rtt_ms).filter(|m| *m > 0).or(self
                        .facts
                        .status
                        .as_ref()
                        .and_then(|s| s.rtt_ms))
                {
                    parts.push(format!("{ms} ms"));
                }
                if parts.is_empty() { "On the call".into() } else { parts.join(" · ") }
            }
        }
    }
}

/// A live call losing pictures or sound: loss, a long round trip, a starved picture.
fn struggling(f: &Facts) -> bool {
    let call = f.stats.is_some_and(|s| s.loss > 0.03 || s.rtt_ms > 200 || (s.fps > 0.0 && s.fps < 12.0));
    let page = f.report.as_ref().is_some_and(|r| r.limited_by.as_deref() == Some("bandwidth"));
    call || page
}

/// A person's initials, for their round badge.
pub(super) fn initials(name: &str) -> String {
    let mut words = name.split_whitespace().filter(|w| w.chars().next().is_some_and(char::is_alphanumeric));
    let first = words.next().and_then(|w| w.chars().next());
    let last = words.next_back().and_then(|w| w.chars().next());
    match (first, last) {
        (Some(a), Some(b)) => format!("{a}{b}").to_uppercase(),
        (Some(a), None) => a.to_uppercase().to_string(),
        _ => "?".into(),
    }
}

/// A person's round badge: their initials on a colour of their own.
pub(super) fn avatar(name: &str, size: f32) -> Div {
    const COLOURS: [u32; 6] = [0x7C4DBA, 0x2F8A63, 0xC0622F, 0x3A6FB0, 0xB04A6F, 0x7A7A2E];
    let n = name.bytes().fold(0u32, |a, b| a.wrapping_mul(31).wrapping_add(b as u32)) as usize;
    div()
        .flex_none()
        .size(px(size))
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        .bg(rgb(COLOURS[n % COLOURS.len()]))
        .text_size(px((size * 0.4).round()))
        .font_weight(FontWeight::BOLD)
        .text_color(gpui_kit::white())
        .child(initials(name))
}

/// A preset's name and what it's for, in a line.
pub(super) fn preset_words(p: host::api::Preset) -> (&'static str, &'static str) {
    use host::api::Preset;
    match p {
        Preset::Podcast => ("Podcast", "1080p and a clear voice"),
        Preset::Interview => ("Interview", "Picture first: a sharper 1080p"),
        Preset::Music => ("Music", "Stereo sound first; echo cancellation off"),
        Preset::Screen => ("Screen share", "Their screen, sharp for text"),
        Preset::Voice => ("Voice only", "Sound, no picture"),
        Preset::Max => ("Max quality", "The best their camera and network allow"),
    }
}

pub(super) fn preset_of(source: &Source) -> host::api::Preset {
    host::api::Preset::from_label(source.settings["preset"].as_str().unwrap_or("podcast"))
}

/// Who a Guest source is: the person whose link it has (their id; the source's own at first).
pub(super) fn person_of(source: &Source) -> String {
    source.settings["person"].as_str().map(str::to_string).unwrap_or_else(|| source.id.to_string())
}

/// A person's own link's secret, as the Keychain keeps it (read once, then from memory). Read
/// from the guests' watcher and actions only, never while drawing.
pub(super) fn kept_link(person: &str) -> Option<String> {
    if let Some(k) = LINKS.with_borrow(|l| l.get(person).cloned()) {
        return k;
    }
    let k = crate::secrets::guest_secret(&store::link_secret(person));
    LINKS.with_borrow_mut(|l| l.insert(person.to_string(), k.clone()));
    k
}

fn keep_link(person: &str, secret: Option<&str>) {
    let _ = crate::secrets::set_guest_secret(&store::link_secret(person), secret.unwrap_or(""));
    LINKS.with_borrow_mut(|l| l.insert(person.to_string(), secret.map(str::to_string)));
}

/// Whether a person's own link is in memory (drawing asks this, never the Keychain).
pub(super) fn has_kept_link(person: &str) -> bool {
    LINKS.with_borrow(|l| l.get(person).is_some_and(Option::is_some))
}

pub(super) fn with(settings: &Value, key: &str, value: Value) -> Value {
    let mut s = settings.clone();
    if !s.is_object() {
        s = json!({});
    }
    s[key] = value;
    s
}

/// The host's name for the joining page ("Maya is waiting for you").
fn host_name() -> String {
    #[cfg(target_os = "macos")]
    if let Ok(out) = std::process::Command::new("/usr/bin/id").arg("-F").output()
        && out.status.success()
    {
        let name = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if let Some(first) = name.split_whitespace().next() {
            return first.to_string();
        }
    }
    std::env::var("USERNAME").or_else(|_| std::env::var("USER")).unwrap_or_default()
}

/// The program drawn for guests while they ask for it.
struct Pump {
    #[cfg(any(target_os = "macos", windows))]
    preview: lightair_preview::Preview,
    seen: u64,
    used: Instant,
    encoding: bool,
}

/// A digest of everything shown about guests (states, stats rounded, uploads, echo, too loud).
fn look_digest(workspace: &lightair_model::Workspace) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for s in workspace.sources.values().filter(|s| s.kind == KIND) {
        let look = Look::of(s);
        s.id.to_string().hash(&mut h);
        look.line().hash(&mut h);
        (look.state as u8).hash(&mut h);
        let f = &look.facts;
        if let Some(st) = f.stats {
            ((st.kbps_in / 100), (st.loss * 1000.0) as u32, st.height, st.fps as u32, st.rtt_ms / 2).hash(&mut h);
        }
        if let Some(r) = &f.report {
            (r.too_loud, r.left_show, r.cpu.clone(), r.battery.map(|b| (b.0 * 100.0) as u32), r.mic, r.camera)
                .hash(&mut h);
            r.devices.to_string().hash(&mut h);
            r.recording.to_string().hash(&mut h);
            r.country.hash(&mut h);
            // "Just now", "2 min ago" on a lobby card
            if look.state == State::Asking {
                (chrono::Utc::now().timestamp_millis().max(0) as u64)
                    .saturating_sub(r.knocked_at)
                    .div_euclid(60_000)
                    .hash(&mut h);
            }
        }
        if let Some(u) = &f.upload {
            (
                u.state.clone(),
                u.here / 1_000_000,
                u.total / 1_000_000,
                u.kbps / 100,
                u.eta_s.map(|e| e / 30),
                u.waiting_turn,
                u.complete,
            )
                .hash(&mut h);
        }
        if let Some(e) = f.echo {
            (e.on, e.seq).hash(&mut h);
        }
    }
    host::generation().hash(&mut h);
    h.finish()
}

impl StudioWindow {
    /// Add › Guest: the invite sheet, choosing who (nothing is added until someone is chosen).
    pub(super) fn add_guest(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.add_menu = false;
        self.open_guest_sheet(None, window, cx);
    }

    /// Adds a Guest layer for `person` (with its sound's track), its link made (their own link
    /// again if one is kept). The source's id when it was added.
    fn add_guest_source(&mut self, person: Option<store::Person>, name: &str, cx: &mut Context<Self>) -> Option<Id> {
        let preset = person.as_ref().map_or("podcast".to_string(), |p| p.preset.clone());
        let mut settings = host::default_settings();
        settings["preset"] = json!(preset);
        settings["reusable"] = json!(true);
        settings["hide_address"] = json!(store::settings().hide_address && relay_set());
        if let Some(p) = &person {
            settings["person"] = json!(p.id);
        }
        let source = self.add_placed_object(name, KIND, settings.clone(), (1280.0, 720.0), (0.5, 0.5), true, cx)?;
        let id = person.as_ref().map_or(source.to_string(), |p| p.id.clone());
        if person.is_none() {
            // their own id from now on
            let s = with(&settings, "person", json!(id));
            self.exec(Command::SetSourceSettings { source, settings: s }, cx);
        }
        store::keep(store::Person {
            id: id.clone(),
            name: name.to_string(),
            preset,
            last_ms: person.and_then(|p| p.last_ms),
        });
        Some(source)
    }

    /// `source`'s link: their own again (as last time) if one is kept, else a new one, kept as
    /// theirs. Ok(true) when it's the same link as last time.
    pub(super) fn make_guest_link(&mut self, source: Id, cx: &mut Context<Self>) -> Result<bool, String> {
        let workspace = self.studio.read(cx).workspace().clone();
        let Some(s) = workspace.sources.get(&source) else { return Err("That guest isn't here any more.".into()) };
        let guests = service();
        guests.set_show(&workspace.name, &host_name());
        let key = source.to_string();
        let person = person_of(s);
        let settings = host::invite_settings(&s.name, &s.settings);
        let reused = match kept_link(&person) {
            Some(secret) => guests.reinvite(&key, settings.clone(), &secret).is_ok(),
            None => false,
        };
        if !reused {
            guests.invite(&key, host::api::InviteSettings { reusable: true, ..settings })?;
            keep_link(&person, guests.secret(&key).as_deref());
        }
        self.run_guests(cx);
        cx.notify();
        Ok(reused)
    }

    /// Stops `source`'s link and forgets it: next time they get a new one.
    pub(super) fn revoke_guest_link(&mut self, source: Id, cx: &mut Context<Self>) {
        let workspace = self.studio.read(cx).workspace().clone();
        service().revoke(&source.to_string());
        if let Some(s) = workspace.sources.get(&source) {
            keep_link(&person_of(s), None);
        }
        cx.notify();
    }

    pub(super) fn copy_guest_link(&mut self, source: Id, cx: &mut Context<Self>) -> bool {
        match service().link(&source.to_string()) {
            Some(link) => {
                cx.write_to_clipboard(ClipboardItem::new_string(link));
                true
            }
            None => false,
        }
    }

    /// Keeps the guests' side up to date while any Guest source exists: redraws when anything
    /// shown about a guest changes (and the mixer, whose strips show their sound), follows the
    /// sources' names and settings, brings back links people keep, ends links whose source is
    /// gone, records guests along with the recording, and draws the program for guests who ask
    /// for it. Ends itself once no Guest source is left.
    pub(super) fn run_guests(&mut self, cx: &mut Context<Self>) {
        if RUNNING.with(|r| r.replace(true)) {
            return;
        }
        service();
        cx.spawn(async move |this, cx| {
            let mut generation = u64::MAX;
            let mut ticks = 0u64;
            loop {
                cx.background_executor().timer(Duration::from_millis(100)).await;
                ticks += 1;
                let go_on = this
                    .update(cx, |this, cx| {
                        let now = host::generation();
                        let mut changed = now != generation;
                        generation = now;
                        if ticks.is_multiple_of(10) {
                            if !this.sync_guests(cx) {
                                return false;
                            }
                            let workspace = this.studio.read(cx).workspace().clone();
                            let d = look_digest(&workspace);
                            if DIGEST.swap(d, std::sync::atomic::Ordering::Relaxed) != d {
                                changed = true;
                            }
                        }
                        if changed {
                            cx.notify();
                            this.mixer.update(cx, |_, cx| cx.notify());
                        }
                        this.pump_picture(cx);
                        true
                    })
                    .unwrap_or(false);
                if !go_on {
                    RUNNING.with(|r| r.set(false));
                    PUMP.with(|p| p.borrow_mut().take());
                    return;
                }
            }
        })
        .detach();
    }

    /// Starts the watcher if the workspace has guests and it isn't running (drawing asks; it
    /// starts after the frame).
    pub(super) fn guests_wake(&self, cx: &mut Context<Self>) {
        if RUNNING.with(Cell::get) {
            return;
        }
        let any = self.studio.read(cx).workspace().sources.values().any(|s| s.kind == KIND);
        if any {
            let me = cx.entity().downgrade();
            cx.defer(move |cx| {
                let _ = me.update(cx, |this, cx| this.run_guests(cx));
            });
        }
    }

    /// Links follow their sources (names, presets); a person's own link comes back after a
    /// restart; a link whose source is gone ends; guests record along with the recording.
    /// False when no Guest source is left.
    fn sync_guests(&mut self, cx: &mut Context<Self>) -> bool {
        let workspace = self.studio.read(cx).workspace().clone();
        let guests = service();
        let mut any = false;
        for s in workspace.sources.values().filter(|s| s.kind == KIND) {
            any = true;
            let key = s.id.to_string();
            let person = person_of(s);
            if guests.invited(&key) {
                guests.update(&key, host::invite_settings(&s.name, &s.settings));
            } else if guests.status(&key).is_none()
                && let Some(secret) = kept_link(&person)
            {
                // their own link, as it was before Lightair restarted
                guests.set_show(&workspace.name, &host_name());
                let _ = guests.reinvite(&key, host::invite_settings(&s.name, &s.settings), &secret);
            }
            // joining for how long; on a show today
            let phase = guests.status(&key).map(|st| st.phase);
            // their upload's setting, told again whenever they come in
            let mode = s.settings["upload"].as_str().unwrap_or("auto").to_string();
            let live = phase == Some(Phase::Live);
            let told = UPLOAD_MODES.with_borrow_mut(|m| {
                let was = m.insert(key.clone(), (mode.clone(), live));
                was.as_ref() == Some(&(mode.clone(), live))
            });
            if !told && live && mode != "auto" {
                guests.set_upload_mode(&key, host::api::UploadMode::from_label(&mode));
            }
            JOINING.with_borrow_mut(|j| match phase {
                Some(Phase::Joining) => {
                    j.entry(key.clone()).or_insert_with(Instant::now);
                }
                _ => {
                    j.remove(&key);
                }
            });
            if phase == Some(Phase::Live)
                && let Some(mut p) = store::person(&person)
            {
                let today = chrono::Local::now().date_naive();
                let last = p
                    .last_ms
                    .and_then(chrono::DateTime::from_timestamp_millis)
                    .map(|t| t.with_timezone(&chrono::Local).date_naive());
                if last != Some(today) || p.name != s.name {
                    p.last_ms = Some(chrono::Utc::now().timestamp_millis());
                    p.name = s.name.clone();
                    store::keep(p);
                }
            }
        }
        // links of guests whose source was removed (the source's id is the key)
        for key in guests.keys() {
            if host::id_of(&key).is_none_or(|id| !workspace.sources.contains_key(&id)) {
                guests.forget(&key);
            }
        }
        guests.set_show(&workspace.name, &host_name());
        self.sync_guest_recording(cx);
        any || self.guest_sheet.is_some() || self.guests_ui.connect.is_some()
    }

    /// The program for guests: drawn small a few times a second while any asks for it.
    fn pump_picture(&mut self, cx: &mut Context<Self>) {
        let guests = host::service();
        if !guests.wants_picture() {
            PUMP.with(|p| {
                let mut p = p.borrow_mut();
                if p.as_ref().is_some_and(|p| p.used.elapsed() > Duration::from_secs(10)) {
                    *p = None;
                }
            });
            return;
        }
        #[cfg(any(target_os = "macos", windows))]
        {
            let picture = PUMP.with(|p| {
                let mut p = p.borrow_mut();
                let pump = p.get_or_insert_with(|| {
                    let preview = lightair_preview::Preview::attach();
                    preview.compose_program();
                    preview.set_rate(Some(10));
                    Pump { preview, seen: 0, used: Instant::now(), encoding: false }
                });
                pump.used = Instant::now();
                let frames = pump.preview.frames();
                if pump.encoding || frames == pump.seen {
                    return None;
                }
                pump.seen = frames;
                let frame = pump.preview.latest_frame()?;
                let rgba = lightair_preview::frame_rgba(&frame, PICTURE_WIDTH)?;
                pump.encoding = true;
                Some(rgba)
            });
            if let Some((w, h, rgba)) = picture {
                cx.spawn(async move |_, cx| {
                    let jpeg = cx.background_executor().spawn(async move { jpeg(w, h, rgba) }).await;
                    if let Some(j) = jpeg {
                        host::service().set_picture(j);
                    }
                    PUMP.with(|p| {
                        if let Some(p) = p.borrow_mut().as_mut() {
                            p.encoding = false;
                        }
                    });
                })
                .detach();
            }
        }
        let _ = cx;
    }

    /// Everything the guests' side draws over the window: who's asking to join, the overview of
    /// guests' recordings, the warning on stopping, Connect Cloudflare.
    pub(super) fn guest_overlays(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        self.guests_wake(cx);
        let mut out = Vec::new();
        out.extend(self.guest_recordings_overview(cx));
        out.extend(self.guest_stop_warning_overlay(cx));
        out
    }

    /// Selects the object showing `source` in the scene shown (the footer's Show for a guest).
    pub(in crate::shell) fn select_source_object(&mut self, source: Id, cx: &mut Context<Self>) {
        let studio = self.studio.read(cx);
        let object = studio
            .selected_scene
            .and_then(|s| studio.workspace().scene(s))
            .and_then(|sc| sc.objects.iter().find(|o| o.source == Some(source)).map(|o| o.id));
        if object.is_some() {
            self.select_object(object, cx);
        }
    }

    /// Esc: closes what the guests' side has open over the window (true if it closed something).
    pub(super) fn guests_escape(&mut self, cx: &mut Context<Self>) -> bool {
        let ui = &mut self.guests_ui;
        let closed = if ui.connect.is_some() {
            ui.connect = None;
            true
        } else if ui.warning {
            ui.warning = false;
            true
        } else if ui.overview {
            ui.overview = false;
            true
        } else {
            false
        };
        if closed {
            cx.notify();
        }
        closed
    }

    /// The check driver's guest commands (test copies only).
    pub(super) fn guest_check(&mut self, cmd: &str, rest: &str, window: &mut Window, cx: &mut Context<Self>) {
        let workspace = self.studio.read(cx).workspace().clone();
        let named = |name: &str| {
            workspace.sources.values().find(|s| s.kind == KIND && (name.is_empty() || s.name == name)).cloned()
        };
        match cmd {
            "guest-add" => self.add_guest(window, cx),
            // a new guest, by name, chosen in the open sheet
            "guest-new" => self.sheet_new_guest(rest.trim(), cx),
            // the sheet open for a guest (by name)
            "guest-sheet" => {
                if let Some(s) = named(rest.trim()) {
                    self.open_guest_sheet(Some(s.id), window, cx);
                }
            }
            // a guest's state made up for a check: `guest-fake <name>|<json>` (no json: real again)
            "guest-fake" => {
                let (name, j) = rest.split_once('|').unwrap_or((rest, ""));
                if let Some(s) = named(name.trim()) {
                    let key = s.id.to_string();
                    match serde_json::from_str::<Value>(j.trim()) {
                        Ok(v) => FAKE.with_borrow_mut(|f| f.insert(key, fake_facts(&v))),
                        Err(_) => FAKE.with_borrow_mut(|f| f.remove(&key)),
                    };
                    self.mixer.update(cx, |_, cx| cx.notify());
                }
            }
            // the network check made up: lenient, strict, blocked (anything else: real again)
            "guest-net" => FAKE_NET.with_borrow_mut(|n| {
                use host::api::{Nat, NetworkCheck};
                let nat = match rest.trim() {
                    "lenient" => Some(Nat::Lenient),
                    "strict" => Some(Nat::Strict),
                    "blocked" => Some(Nat::Blocked),
                    _ => None,
                };
                *n = nat.map(|nat| NetworkCheck { nat, ..NetworkCheck::default() });
            }),
            "guest-close" => {
                self.settings_open = false;
                self.guest_sheet = None;
                self.guests_ui.connect = None;
                self.guests_ui.overview = false;
                self.guests_ui.warning = false;
            }
            // the Library, the newest raw recording's parts (and guests' files) open
            "guest-library" => {
                self.show_place(super::Place::Library, cx);
                self.library.update(cx, |l, cx| l.hook_inside(cx));
            }
            // guests' own recordings started and stopped without the app's recording (into
            // Lightair's data folder, guests-check/)
            "guest-rec" => {
                let folder = lightair_platform::paths::data_dir().join("guests-check");
                match rest.trim() {
                    "stop" => service().stop_recording("check-1"),
                    _ => {
                        let r = service().start_recording("check-1", true, &folder);
                        tracing::info!(?r, ?folder, "CHECK guests recording");
                    }
                }
            }
            // the first guest's microphone switched to the one at this place in their page's list
            "guest-mic" => {
                if let Some(s) =
                    workspace.sources.values().find(|s| s.kind == KIND && service().report(&s.id.to_string()).is_some())
                {
                    let key = s.id.to_string();
                    let mics = service().report(&key).map(|r| r.devices["mics"].clone()).unwrap_or_default();
                    let n: usize = rest.trim().parse().unwrap_or(1);
                    let id = mics[n]["id"].as_str().map(str::to_string);
                    tracing::info!(?mics, ?id, "CHECK guest mics");
                    service().control(&key, &host::api::Controls { mic_id: id, ..Default::default() });
                }
            }
            // the show recording, as far as guests' rows go (a check of "Not recording on their side")
            "guest-show-rec" => SHOW_RECORDING.with(|r| r.set(rest.trim() != "off")),
            // the Guest status panel, opened from the footer
            "guest-problems" => {
                self.open_guest_recordings(cx);
                self.guests_ui.overview_from_footer = true;
            }
            "guest-overview" => {
                self.guests_ui.overview = !self.guests_ui.overview;
            }
            "guest-stop-warning" => self.guests_ui.warning = true,
            "guest-settings" => self.open_settings(super::settings::Page::Guests, cx),
            "guest-connect" => self.open_connect_cloudflare(window, cx),
            "guest-token" => self.connect_cloudflare_with(rest.trim(), window, cx),
            "guest-test" => self.test_guest_setting(if rest.trim() == "relay" { "relay" } else { "storage" }, cx),
            "guest-preset" => {
                if let Some(sheet) = &self.guest_sheet
                    && let Some(source) = sheet.source
                    && let Some(s) = workspace.sources.get(&source)
                {
                    let preset = host::api::Preset::from_label(rest.trim());
                    self.set_guest_preset(s.id, preset, cx);
                }
            }
            _ => {
                let Some(source) = named(rest.trim()) else {
                    tracing::warn!("CHECK no guest source");
                    return;
                };
                let key = source.id.to_string();
                match cmd {
                    "guest-admit" => service().admit(&key),
                    "guest-decline" => service().decline(&key),
                    "guest-stop" => self.revoke_guest_link(source.id, cx),
                    "guest-copy" => {
                        self.copy_guest_link(source.id, cx);
                        tracing::info!(link = ?service().link(&key), "CHECK guest link");
                    }
                    _ => {
                        let look = Look::of(&source);
                        tracing::info!(state = ?look.state, line = look.line(), link = ?service().link(&key), "CHECK guest state");
                    }
                }
            }
        }
        cx.notify();
    }
}

/// A guest's state as a check makes it up (`guest-fake`): the phase, their name, the call's
/// numbers, what their page reports, their upload.
fn fake_facts(v: &Value) -> Facts {
    let phase = match v["phase"].as_str().unwrap_or("live") {
        "waiting" => Phase::Waiting,
        "asking" => Phase::Knocking,
        "joining" => Phase::Joining,
        "reconnecting" => Phase::Reconnecting,
        "left" => Phase::Left,
        "ended" => Phase::Ended,
        _ => Phase::Live,
    };
    let route = match v["route"].as_str().unwrap_or("direct") {
        "local" => Route::Local,
        "router" => Route::Router,
        "relayed" => Route::Relayed,
        _ => Route::Direct,
    };
    let num = |k: &str| v[k].as_f64().unwrap_or(0.0);
    let stats = (phase == Phase::Live).then(|| CallStats {
        kbps_in: num("kbps") as u32,
        loss: num("loss") as f32,
        width: num("h") as u32 * 16 / 9,
        height: num("h") as u32,
        fps: num("fps") as f32,
        rtt_ms: num("rtt") as u32,
        codec: "H264",
        route,
    });
    let status = Status {
        phase,
        name: v["name"].as_str().map(str::to_string),
        rtt_ms: v["rtt"].as_u64().map(|r| r as u32),
        route,
        expires_in: Duration::from_secs(3600),
    };
    let now = chrono::Utc::now().timestamp_millis() as u64;
    let report = PageReport {
        os: v["os"].as_str().unwrap_or("macOS").into(),
        mobile: v["mobile"].as_bool().unwrap_or(false),
        cpu: v["cpu"].as_str().map(str::to_string),
        battery: v["battery"].as_f64().map(|b| (b as f32, false)),
        too_loud: v["tooLoud"].as_bool().unwrap_or(false),
        limited_by: v["limited"].as_str().map(str::to_string),
        probe: v["blocked"].as_bool().filter(|b| *b).map(|_| (false, None, 15_000)),
        country: v["country"].as_str().map(str::to_string),
        knocked_at: now.saturating_sub(v["ago"].as_u64().unwrap_or(0) * 1000),
        left_show: v["left"].as_bool().unwrap_or(false),
        recording: v["rec"].clone(),
        devices: v["devices"].clone(),
        ..PageReport::default()
    };
    let upload = v["upload"].is_object().then(|| {
        let u = &v["upload"];
        UploadView {
            rec: u["rec"].as_str().unwrap_or("rec").into(),
            state: u["state"].as_str().unwrap_or("sending").into(),
            reason: u["reason"].as_str().map(str::to_string),
            here: u["here"].as_u64().unwrap_or(0),
            total: u["total"].as_u64().unwrap_or(0),
            kbps: u["kbps"].as_u64().unwrap_or(0) as u32,
            eta_s: u["eta"].as_u64(),
            granted_kbps: None,
            waiting_turn: u["next"].as_bool().unwrap_or(false),
            complete: u["done"].as_bool().unwrap_or(false),
        }
    });
    let echo = v["echo"].as_object().map(|e| Echo {
        on: e.get("on").and_then(Value::as_bool).unwrap_or(true),
        by: match e.get("by").and_then(Value::as_str) {
            Some("guest") => host::api::EchoBy::Guest,
            Some("host") => host::api::EchoBy::Host,
            _ => host::api::EchoBy::Preset,
        },
        seq: 1,
    });
    Facts { status: Some(status), report: Some(report), stats, upload, echo }
}

#[cfg(any(target_os = "macos", windows))]
fn jpeg(w: usize, h: usize, rgba: Vec<u8>) -> Option<Vec<u8>> {
    let img = image::RgbaImage::from_raw(w as u32, h as u32, rgba)?;
    let rgb = image::DynamicImage::ImageRgba8(img).to_rgb8();
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 70).encode_image(&rgb).ok()?;
    Some(out)
}
