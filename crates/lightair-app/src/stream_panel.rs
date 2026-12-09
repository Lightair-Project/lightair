//! The Stream manager panel (docs/plans/stream-manager.md): what's going out (live or not, the
//! time live, viewers across platforms, the bitrate over the last minute), one title, category
//! and tags for every channel signed in, and a card per channel with that platform's own
//! settings and, on Twitch while live, its quick actions. A channel that isn't the account
//! signed in there is only watched. Presets keep a title, category and tags to apply in one go.
//!
//! Platforms are looked up every 30 s while the panel has been on screen in the last ten
//! minutes, and drawn again only when what they say changes (nothing draws at rest).

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::component::Sizable;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input as TextInput, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use lightair_live::stream_info::{self, Category, Settings, StreamInfo, TWITCH_LABELS};
use serde::{Deserialize, Serialize};

use crate::outputs_panel::badge;
use crate::platforms;
use crate::studio::Studio;
use crate::ui::{self, tok};
use crate::ui::ScrollY;

type Key = (String, String);

/// Sign in to a platform (Settings › Connections), asked from the panel's empty state.
pub struct OpenConnections;
impl EventEmitter<OpenConnections> for StreamPanel {}

/// A title, category and tags kept under a name.
#[derive(Clone, Default, Serialize, Deserialize)]
struct Preset {
    name: String,
    title: String,
    category: String,
    tags: Vec<String>,
}

/// What the panel keeps between runs (`stream-manager.json` in the data folder).
#[derive(Clone, Default, Serialize, Deserialize)]
struct Store {
    presets: Vec<Preset>,
    /// Channels with a title of their own ("platform:channel"): the shared title skips them.
    own_titles: Vec<String>,
}

fn store_path() -> std::path::PathBuf {
    lightair_platform::paths::data_dir().join("stream-manager.json")
}

fn key_name(k: &Key) -> String {
    format!("{}:{}", k.0, k.1)
}

/// The languages Twitch's menu offers first: (code, name).
const LANGUAGES: &[(&str, &str)] = &[
    ("en", "English"),
    ("es", "Spanish"),
    ("pt", "Portuguese"),
    ("de", "German"),
    ("fr", "French"),
    ("it", "Italian"),
    ("ja", "Japanese"),
    ("ko", "Korean"),
    ("zh", "Chinese"),
    ("id", "Indonesian"),
    ("ru", "Russian"),
    ("other", "Other"),
];

/// Twitch's ad lengths (seconds).
const AD_LENGTHS: &[u64] = &[30, 60, 90, 120, 180];

#[derive(Clone, Copy, PartialEq)]
enum FormKind {
    Raid,
    Poll,
    Prediction,
}

/// A quick action that needs words first: its fields.
struct Form {
    key: Key,
    kind: FormKind,
    first: Entity<InputState>,
    second: Option<Entity<InputState>>,
}

/// What a lookup found besides the stream: whether the channel can be changed here, and the
/// signed-in account's name.
#[derive(Clone, PartialEq)]
struct Account {
    own: bool,
    name: Option<String>,
}

#[derive(Clone)]
enum Note {
    Saving,
    Failed(String),
}

struct Picker {
    search: Entity<InputState>,
    /// The platform whose categories it searches.
    platform: String,
    results: Vec<Category>,
    /// The search in flight (later ones win).
    seq: u64,
    /// The channel it picks for (None: the shared category).
    for_key: Option<Key>,
}

pub struct StreamPanel {
    studio: Entity<Studio>,
    focus: FocusHandle,
    info: HashMap<Key, Result<StreamInfo, String>>,
    accounts: HashMap<Key, Account>,
    /// Drawn lately (lookups only while it's been on screen).
    drawn: Rc<Cell<Instant>>,
    /// Look the platforms up at the next tick.
    refresh: Rc<Cell<bool>>,
    /// Dashboards open (closed with their windows).
    windows: Vec<Box<dyn lightair_live::pages::Page>>,
    /// Per channel: a change on its way, or why it failed.
    notes: HashMap<Key, Note>,
    /// Bytes sent per stream output when last looked at: (bytes, when, kbps).
    sent: RefCell<HashMap<lightair_model::Id, (u64, Instant, f64)>>,
    /// Kbps sent in all, once a second while streaming (the last minute).
    history: RefCell<VecDeque<f64>>,
    title: Entity<InputState>,
    category: String,
    category_image: Option<String>,
    tags: Vec<String>,
    tag_input: Option<Entity<InputState>>,
    picker: Option<Picker>,
    /// The platforms' values for the shared fields, taken once (in `render`).
    fill: Option<StreamInfo>,
    filled: bool,
    /// Channels with their own title: its field.
    own_titles: HashMap<Key, Entity<InputState>>,
    open: Option<Key>,
    form: Option<Form>,
    preset_name: Option<Entity<InputState>>,
    /// The presets' list is open (under the panel's header).
    presets_open: bool,
    /// The check driver's sample channels (captures only).
    sample: Option<Vec<Key>>,
    store: Store,
    /// Pictures (box art, thumbnails) by address: None while it downloads or if it can't.
    images: HashMap<String, Option<Arc<Image>>>,
    /// Thumbnails put up from here, per channel: a new address each time, so the new one shows.
    thumb_version: HashMap<Key, u32>,
    /// Each card's reveal id (the motion helper names blocks app-wide).
    reveal_ids: RefCell<HashMap<Key, &'static str>>,
    _subs: Vec<Subscription>,
}

/// "4:07", "1:24:07", "2d 3h" past a day.
fn clock(s: i64) -> String {
    if s >= 86_400 {
        format!("{}d {}h", s / 86_400, s / 3600 % 24)
    } else if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

fn since_ms(ms: i64) -> String {
    clock(((lightair_live::event::now_ms() - ms) / 1000).max(0))
}

fn viewers(n: u64) -> String {
    match n {
        n if n >= 10_000 => format!("{:.0}K", n as f64 / 1000.0),
        n if n >= 1000 => format!("{},{:03}", n / 1000, n % 1000),
        n => n.to_string(),
    }
}

/// A lookup's error as the card says it ("Kick didn't answer"); the whole of it on hover.
fn short_error(platform: &str) -> String {
    let name = platforms::by_id(platform).map_or(platform, |p| p.name);
    format!("{name} didn't answer")
}

/// A platform's reason as a sentence (first letter up).
fn sentence(e: &str) -> String {
    let mut c = e.trim().chars();
    c.next().map_or_else(String::new, |f| f.to_uppercase().chain(c).collect())
}

/// The shared category and tags go to these (YouTube has its own list of categories).
fn takes_shared_category(platform: &str) -> bool {
    matches!(platform, "twitch" | "kick")
}

fn label(text: &'static str) -> Div {
    div().text_size(px(11.)).font_weight(FontWeight::MEDIUM).text_color(tok::text_secondary()).child(text)
}

fn chip(id: impl Into<ElementId>, text: impl Into<SharedString>, on: bool) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(24.))
        .px_2()
        .flex()
        .items_center()
        .gap_1p5()
        .rounded(px(4.))
        .border_1()
        .text_size(px(12.))
        .cursor_pointer()
        .map(|d| {
            if on {
                d.bg(tok::bg_selected()).border_color(tok::border_strong()).text_color(tok::text())
            } else {
                d.border_color(tok::border()).text_color(tok::text_secondary()).hover(|d| d.text_color(tok::text()))
            }
        })
        .when(on, |d| d.child(ui::icon("check").size(px(12.))))
        .child(text.into())
}

/// A switch with its label on one row.
fn switch_row(id: impl Into<ElementId>, text: &'static str, on: bool) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .gap_2()
        .cursor_pointer()
        .child(div().flex_1().text_size(px(13.)).text_color(tok::text()).child(text))
        .child(ui::switch_small("switch", on))
}

fn row(text: &'static str, control: impl IntoElement) -> Div {
    div()
        .flex()
        .items_center()
        .gap_2()
        .child(div().flex_1().text_size(px(13.)).text_color(tok::text()).child(text))
        .child(control)
}

/// Box art, or its first letter on a tile while it loads (or when there's none).
fn art(image: Option<Arc<Image>>, width: f32, name: &str) -> AnyElement {
    let h = width * 4.0 / 3.0;
    match image {
        Some(i) => img(i).w(px(width)).h(px(h)).flex_none().rounded(px(3.)).object_fit(ObjectFit::Cover).into_any_element(),
        None => div()
            .w(px(width))
            .h(px(h))
            .flex_none()
            .rounded(px(3.))
            .bg(tok::bg_selected())
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(11.))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(tok::text_tertiary())
            .child(name.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default())
            .into_any_element(),
    }
}

impl StreamPanel {
    pub fn new(studio: Entity<Studio>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        // drawn again only when the destinations or their outputs changed (not for a selection)
        let seen = Rc::new(Cell::new(studio.read(cx).outputs_seen()));
        cx.observe(&studio, move |_, studio, cx| {
            let now = studio.read(cx).outputs_seen();
            if seen.replace(now) != now {
                cx.notify();
            }
        })
        .detach();
        let drawn = Rc::new(Cell::new(Instant::now() - Duration::from_secs(3600)));
        let refresh = Rc::new(Cell::new(false));
        let (seen, again) = (drawn.clone(), refresh.clone());
        cx.spawn(async move |this, cx| {
            let mut last_lookup: Option<Instant> = None;
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                if this.upgrade().is_none() {
                    break;
                }
                // the clock, the viewers and the bitrate move while streaming and shown
                let shown = seen.get().elapsed() < Duration::from_secs(5);
                let _ = this.update(cx, |this, cx| {
                    if this.sample(cx) && shown {
                        cx.notify();
                    }
                });
                let on_screen = seen.get().elapsed() < Duration::from_secs(600);
                let due = last_lookup.is_none_or(|t| t.elapsed() >= Duration::from_secs(30));
                if !again.replace(false) && !(on_screen && due) {
                    continue;
                }
                last_lookup = Some(Instant::now());
                let channels = this.update(cx, |this, cx| this.channels(cx)).unwrap_or_default();
                for key in channels {
                    let k = key.clone();
                    let (info, account) = cx
                        .background_executor()
                        .spawn(async move {
                            let own = stream_info::can_change(&k.0, &k.1);
                            let name = own.then(|| crate::sign_in::account_name(&k.0)).flatten();
                            (stream_info::info(&k.0, &k.1), Account { own, name })
                        })
                        .await;
                    let _ = this.update(cx, |this, cx| this.found(key, info, account, cx));
                }
            }
        })
        .detach();
        let title = cx.new(|cx| InputState::new(window, cx).placeholder("Title"));
        let subs = vec![cx.subscribe_in(&title, window, |this, _, ev: &InputEvent, _, cx| {
            if matches!(ev, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                this.apply_title(cx);
            }
        })];
        let store: Store = std::fs::read(store_path()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        StreamPanel {
            studio,
            focus: cx.focus_handle(),
            info: HashMap::new(),
            accounts: HashMap::new(),
            drawn,
            refresh,
            windows: Vec::new(),
            notes: HashMap::new(),
            sent: Default::default(),
            history: Default::default(),
            title,
            category: String::new(),
            category_image: None,
            tags: Vec::new(),
            tag_input: None,
            picker: None,
            fill: None,
            filled: false,
            own_titles: HashMap::new(),
            open: None,
            form: None,
            preset_name: None,
            presets_open: false,
            sample: None,
            store,
            images: HashMap::new(),
            thumb_version: HashMap::new(),
            reveal_ids: Default::default(),
            _subs: subs,
        }
    }

    /// The check driver: a platform's card open, or the presets' list.
    pub(crate) fn check_open(&mut self, what: &str, cx: &mut Context<Self>) {
        if what == "presets" {
            self.presets_open = !self.presets_open;
        } else if what == "sample" {
            // signed-in channels as a platform would answer, for captures
            let live = |title: &str, category: &str, viewers: u64, settings: Settings| StreamInfo {
                live: true,
                title: title.into(),
                category: category.into(),
                viewers: Some(viewers),
                started_ms: Some(lightair_live::event::now_ms() - 5_047_000),
                description: None,
                settings,
                thumbnail: None,
            };
            let title = "Building a stream manager in Rust · !discord !repo";
            let samples = [
                (("twitch", "moongoblindev"), "moongoblindev", Ok(live(title, "Software and Game Development", 912, Settings {
                    tags: Some(vec!["Rust".into(), "Programming".into(), "English".into()]),
                    language: Some("en".into()),
                    labels: Some(vec!["ProfanityVulgarity".into()]),
                    branded: Some(false),
                    ..Default::default()
                }))),
                (("youtube", "UCmoongoblin"), "MoonGoblin Dev", Ok(live(title, "Science & Technology", 301, Settings {
                    privacy: Some("public".into()),
                    made_for_kids: Some(false),
                    ..Default::default()
                }))),
                (("kick", "moongoblindev"), "moongoblindev", Err("https://api.kick.com/public/v1/channels: no answer".to_string())),
            ];
            let mut keys = Vec::new();
            for ((p, c), name, mut info) in samples {
                if let Ok(i) = &mut info
                    && p == "youtube"
                {
                    i.thumbnail = Some("https://i.ytimg.com/vi/aqz-KE-bpKQ/mqdefault.jpg".into());
                }
                let key = (p.to_string(), c.to_string());
                self.accounts.insert(key.clone(), Account { own: true, name: Some(name.into()) });
                if let Ok(i) = &info && self.fill.is_none() {
                    self.fill = Some(i.clone());
                }
                self.info.insert(key.clone(), info);
                keys.push(key);
            }
            self.category_image = Some("https://static-cdn.jtvnw.net/ttv-boxart/1469308723-144x192.jpg".into());
            self.sample = Some(keys);
        } else {
            self.open = self.accounts.iter().find(|(k, a)| k.0 == what && a.own).map(|(k, _)| k.clone());
        }
        cx.notify();
    }

    /// Looks the platforms up now (someone signed in or out).
    pub fn look_again(&mut self) {
        self.refresh.set(true);
    }

    /// Every destination's channel: its Chat field, or the account signed in there.
    fn channels(&self, cx: &App) -> Vec<Key> {
        let mut out: Vec<Key> = self.sample.clone().unwrap_or_default();
        for d in &self.studio.read(cx).workspace().outputs.destinations {
            let Some(platform) = d.platform.clone() else { continue };
            let Some(channel) = platforms::destination_channel(&platform, d.chat.as_deref()) else { continue };
            let key = (platform, channel);
            if !out.contains(&key) {
                out.push(key);
            }
        }
        out
    }

    fn own(&self, key: &Key) -> bool {
        self.accounts.get(key).is_some_and(|a| a.own)
    }

    /// What a lookup brought back: kept, and drawn only if it changed.
    fn found(&mut self, key: Key, info: Result<StreamInfo, String>, account: Account, cx: &mut Context<Self>) {
        if self.sample.as_ref().is_some_and(|s| s.contains(&key)) {
            return;
        }
        let mut changed = self.accounts.get(&key) != Some(&account);
        // the shared fields start from the platforms (Twitch's or Kick's first: they have tags)
        if account.own
            && !self.filled
            && let Ok(i) = &info
            && (self.fill.is_none() || takes_shared_category(&key.0))
            && self.fill.as_ref().is_none_or(|f| f.settings.tags.is_none())
        {
            self.fill = Some(i.clone());
            changed = true;
        }
        self.accounts.insert(key.clone(), account);
        if self.info.get(&key) != Some(&info) {
            self.info.insert(key, info);
            changed = true;
        }
        if changed {
            cx.notify();
        }
    }

    /// Bytes sent since the last look, per stream output: the bitrate line and each card's
    /// health. True while anything streams.
    fn sample(&mut self, cx: &App) -> bool {
        use lightair_host::outputs::{OutputKey, OutputState, runtime};
        let now = Instant::now();
        let mut total = 0.0;
        let mut any = false;
        let mut sent = self.sent.borrow_mut();
        for d in &self.studio.read(cx).workspace().outputs.destinations {
            let st = runtime().get(OutputKey::Stream(d.id));
            if !matches!(st.state, OutputState::Active { .. } | OutputState::Reconnecting { .. }) {
                sent.remove(&d.id);
                continue;
            }
            any = true;
            let kbps = match sent.get(&d.id) {
                Some((b, t, _)) if st.bytes >= *b => {
                    (st.bytes - b) as f64 * 8.0 / 1000.0 / now.duration_since(*t).as_secs_f64().max(0.001)
                }
                _ => 0.0,
            };
            sent.insert(d.id, (st.bytes, now, kbps));
            total += kbps;
        }
        let mut history = self.history.borrow_mut();
        if any {
            history.push_back(total);
            while history.len() > 60 {
                history.pop_front();
            }
        } else {
            history.clear();
        }
        any
    }

    /// How a channel's stream is going: a line and its colour (None while not streaming).
    fn health(&self, key: &Key, cx: &App) -> Option<(String, Hsla)> {
        use lightair_host::outputs::{OutputKey, OutputState, runtime};
        let sent = self.sent.borrow();
        for d in &self.studio.read(cx).workspace().outputs.destinations {
            if d.platform.as_deref() != Some(key.0.as_str())
                || platforms::destination_channel(&key.0, d.chat.as_deref()).as_deref() != Some(key.1.as_str())
            {
                continue;
            }
            let st = runtime().get(OutputKey::Stream(d.id));
            let dropped =
                if st.total_frames > 0 { st.dropped_frames as f64 * 100.0 / st.total_frames as f64 } else { 0.0 };
            let kbps = sent.get(&d.id).map_or(0.0, |s| s.2);
            return match &st.state {
                OutputState::Active { .. } => {
                    let colour = if dropped >= 5.0 || (kbps > 0.0 && kbps < 300.0) {
                        tok::error()
                    } else if dropped >= 1.0 {
                        tok::warn()
                    } else {
                        tok::ok()
                    };
                    let line = if dropped >= 1.0 {
                        format!("{:.1} Mbps · {dropped:.1}% dropped", kbps / 1000.0)
                    } else {
                        format!("{:.1} Mbps", kbps / 1000.0)
                    };
                    Some((line, colour))
                }
                OutputState::Reconnecting { .. } => Some(("Reconnecting…".into(), tok::warn())),
                OutputState::Starting => Some(("Starting…".into(), tok::text_tertiary())),
                OutputState::Failed(why) => Some((format!("Stopped: {why}"), tok::error())),
                _ => None,
            };
        }
        None
    }

    /// When Lightair started streaming (the earliest output on air).
    fn on_air_since(&self, cx: &App) -> Option<Instant> {
        use lightair_host::outputs::{OutputKey, OutputState, runtime};
        self.studio
            .read(cx)
            .workspace()
            .outputs
            .destinations
            .iter()
            .filter_map(|d| match runtime().get(OutputKey::Stream(d.id)).state {
                OutputState::Active { since } | OutputState::Reconnecting { since } => Some(since),
                _ => None,
            })
            .min()
    }

    fn open_dashboard(&mut self, url: String, name: String) {
        let Ok(host) = lightair_live::pages::host() else { return };
        self.windows.push(host.open_window(&url, &format!("{name} · Lightair"), Arc::new(|| {})));
    }

    fn save_store(&self) {
        if let Ok(json) = serde_json::to_vec_pretty(&self.store) {
            let _ = std::fs::write(store_path(), json);
        }
    }

    /// Runs `change` for each of `keys` off the main thread, the card saying so meanwhile, then
    /// looks the channel up again.
    fn change(
        &mut self,
        keys: Vec<Key>,
        change: impl Fn(&Key) -> Result<String, String> + Send + Sync + 'static,
        cx: &mut Context<Self>,
    ) {
        let change = Arc::new(change);
        for key in keys {
            self.notes.insert(key.clone(), Note::Saving);
            let change = change.clone();
            cx.spawn(async move |this, cx| {
                let k = key.clone();
                let (result, info) = cx
                    .background_executor()
                    .spawn(async move {
                        let r = change(&k);
                        (r, stream_info::info(&k.0, &k.1))
                    })
                    .await;
                let _ = this.update(cx, |this, cx| {
                    match result {
                        Ok(_) => this.notes.remove(&key),
                        Err(e) => this.notes.insert(key.clone(), Note::Failed(e)),
                    };
                    this.info.insert(key, info);
                    cx.notify();
                });
            })
            .detach();
        }
        cx.notify();
    }

    /// The channels the shared fields go to (`category`: the shared category and tags).
    fn shared_keys(&self, category: bool) -> Vec<Key> {
        self.accounts
            .iter()
            .filter(|(k, a)| a.own && (!category || takes_shared_category(&k.0)))
            .map(|(k, _)| k.clone())
            .collect()
    }

    fn apply_title(&mut self, cx: &mut Context<Self>) {
        let title = self.title.read(cx).value().trim().to_string();
        if title.is_empty() {
            return;
        }
        let keys: Vec<Key> = self
            .shared_keys(false)
            .into_iter()
            .filter(|k| !self.store.own_titles.contains(&key_name(k)))
            .filter(|k| self.info.get(k).and_then(|i| i.as_ref().ok()).is_none_or(|i| i.title != title))
            .collect();
        self.change(keys, move |k| stream_info::edit(&k.0, &k.1, Some(&title), None, None), cx);
    }

    fn apply_category(&mut self, category: Category, cx: &mut Context<Self>) {
        self.category = category.name.clone();
        self.category_image = category.image.clone();
        let name = category.name;
        let keys = self.shared_keys(true);
        self.change(keys, move |k| stream_info::edit(&k.0, &k.1, None, None, Some(&name)), cx);
    }

    fn apply_tags(&mut self, cx: &mut Context<Self>) {
        let tags = self.tags.clone();
        let keys = self.shared_keys(true);
        self.change(
            keys,
            move |k| stream_info::set(&k.0, &k.1, &Settings { tags: Some(tags.clone()), ..Default::default() }),
            cx,
        );
    }

    /// One channel's own setting: shown at once, then sent.
    fn set_one(&mut self, key: Key, settings: Settings, cx: &mut Context<Self>) {
        if let Some(Ok(i)) = self.info.get_mut(&key) {
            let s = &mut i.settings;
            if settings.labels.is_some() {
                s.labels = settings.labels.clone();
            }
            if settings.language.is_some() {
                s.language = settings.language.clone();
            }
            if settings.branded.is_some() {
                s.branded = settings.branded;
            }
            if settings.privacy.is_some() {
                s.privacy = settings.privacy.clone();
            }
            if settings.made_for_kids.is_some() {
                s.made_for_kids = settings.made_for_kids;
            }
        }
        self.change(vec![key], move |k| stream_info::set(&k.0, &k.1, &settings), cx);
    }

    fn set_own_title(&mut self, key: Key, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        let name = key_name(&key);
        self.store.own_titles.retain(|k| *k != name);
        if on {
            self.store.own_titles.push(name);
            self.own_title_input(&key, window, cx);
        } else {
            self.own_titles.remove(&key);
            let title = self.title.read(cx).value().trim().to_string();
            if !title.is_empty() {
                self.change(vec![key], move |k| stream_info::edit(&k.0, &k.1, Some(&title), None, None), cx);
            }
        }
        self.save_store();
        cx.notify();
    }

    fn own_title_input(&mut self, key: &Key, window: &mut Window, cx: &mut Context<Self>) -> Entity<InputState> {
        if let Some(i) = self.own_titles.get(key) {
            return i.clone();
        }
        let now = self.info.get(key).and_then(|i| i.as_ref().ok()).map(|i| i.title.clone()).unwrap_or_default();
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Its own title").default_value(now));
        let k = key.clone();
        self._subs.push(cx.subscribe_in(&input, window, move |this, state, ev: &InputEvent, _, cx| {
            if matches!(ev, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                let t = state.read(cx).value().trim().to_string();
                let same = this.info.get(&k).and_then(|i| i.as_ref().ok()).is_some_and(|i| i.title == t);
                if !t.is_empty() && !same {
                    this.change(vec![k.clone()], move |k| stream_info::edit(&k.0, &k.1, Some(&t), None, None), cx);
                }
            }
        }));
        self.own_titles.insert(key.clone(), input.clone());
        input
    }

    fn open_picker(&mut self, for_key: Option<Key>, window: &mut Window, cx: &mut Context<Self>) {
        if self.picker.as_ref().is_some_and(|p| p.for_key == for_key) {
            self.picker = None;
            return cx.notify();
        }
        let platform = match &for_key {
            Some(k) => k.0.clone(),
            None => {
                let shared = self.shared_keys(true);
                shared.iter().find(|k| k.0 == "twitch").or(shared.first()).map_or("twitch".into(), |k| k.0.clone())
            }
        };
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search categories"));
        search.update(cx, |s, cx| s.focus(window, cx));
        self._subs.push(cx.subscribe_in(&search, window, |this, state, ev: &InputEvent, _, cx| match ev {
            InputEvent::Change => {
                let q = state.read(cx).value().to_string();
                this.search(q, cx);
            }
            InputEvent::PressEnter { .. } => {
                if let Some(first) = this.picker.as_ref().and_then(|p| p.results.first().cloned()) {
                    this.pick(first, cx);
                }
            }
            _ => {}
        }));
        self.picker = Some(Picker { search, platform, results: Vec::new(), seq: 0, for_key });
        self.search(String::new(), cx);
        cx.notify();
    }

    fn search(&mut self, query: String, cx: &mut Context<Self>) {
        let Some(p) = &mut self.picker else { return };
        p.seq += 1;
        let (seq, platform) = (p.seq, p.platform.clone());
        cx.spawn(async move |this, cx| {
            // a moment's pause while typing
            if !query.is_empty() {
                cx.background_executor().timer(Duration::from_millis(250)).await;
            }
            let still = this.update(cx, |this, _| this.picker.as_ref().is_some_and(|p| p.seq == seq)).unwrap_or(false);
            if !still {
                return;
            }
            let found = cx.background_executor().spawn(async move { stream_info::categories(&platform, &query) }).await;
            let _ = this.update(cx, |this, cx| {
                if let Some(p) = &mut this.picker
                    && p.seq == seq
                {
                    p.results = found.unwrap_or_default();
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn pick(&mut self, category: Category, cx: &mut Context<Self>) {
        let Some(p) = self.picker.take() else { return };
        match p.for_key {
            Some(key) => {
                let name = category.name;
                self.change(vec![key], move |k| stream_info::edit(&k.0, &k.1, None, None, Some(&name)), cx);
            }
            None => self.apply_category(category, cx),
        }
    }

    /// A picture chosen on disk, put up as the channel's thumbnail.
    fn choose_thumbnail(&mut self, key: Key, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Use as thumbnail".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            let _ = this.update(cx, |this, cx| {
                *this.thumb_version.entry(key.clone()).or_default() += 1;
                this.change(vec![key], move |k| stream_info::set_thumbnail(&k.0, &k.1, &path), cx);
            });
        })
        .detach();
    }

    /// A picture by address: downloaded once, drawn when it's there.
    fn image(&mut self, url: &str, cx: &mut Context<Self>) -> Option<Arc<Image>> {
        if let Some(i) = self.images.get(url) {
            return i.clone();
        }
        self.images.insert(url.to_string(), None);
        let u = url.to_string();
        cx.spawn(async move |this, cx| {
            let v = u.clone();
            let bytes =
                cx.background_executor().spawn(async move { lightair_live::net::download(&v, 2_000_000) }).await;
            if let Err(e) = &bytes {
                tracing::warn!(%e, "a picture for the Stream panel didn't download");
            }
            let image = bytes.ok().and_then(|b| {
                let format = match b.get(..4) {
                    Some([0x89, b'P', b'N', b'G']) => ImageFormat::Png,
                    Some([0xFF, 0xD8, ..]) => ImageFormat::Jpeg,
                    Some(b"RIFF") => ImageFormat::Webp,
                    _ => return None,
                };
                Some(Arc::new(Image::from_bytes(format, b)))
            });
            let _ = this.update(cx, |this, cx| {
                this.images.insert(u, image);
                cx.notify();
            });
        })
        .detach();
        None
    }

    fn add_tag(&mut self, cx: &mut Context<Self>) {
        let Some(input) = self.tag_input.take() else { return };
        // Twitch's tags: letters and digits, no spaces, 25 at most
        let tag: String = input.read(cx).value().chars().filter(|c| c.is_alphanumeric()).take(25).collect();
        if !tag.is_empty() && !self.tags.iter().any(|t| t.eq_ignore_ascii_case(&tag)) && self.tags.len() < 10 {
            self.tags.push(tag);
            self.apply_tags(cx);
        }
        cx.notify();
    }

    fn start_tag(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Tag"));
        input.update(cx, |i, cx| i.focus(window, cx));
        self._subs.push(cx.subscribe_in(&input, window, |this, _, ev: &InputEvent, _, cx| match ev {
            InputEvent::PressEnter { .. } => this.add_tag(cx),
            InputEvent::Blur => {
                this.tag_input = None;
                cx.notify();
            }
            _ => {}
        }));
        self.tag_input = Some(input);
        cx.notify();
    }

    fn apply_preset(&mut self, preset: Preset, window: &mut Window, cx: &mut Context<Self>) {
        self.title.update(cx, |t, cx| t.set_value(preset.title.clone(), window, cx));
        self.tags = preset.tags.clone();
        self.apply_title(cx);
        if !preset.category.is_empty() {
            self.apply_category(Category { name: preset.category, ..Default::default() }, cx);
        }
        self.apply_tags(cx);
    }

    fn start_preset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Preset name"));
        input.update(cx, |i, cx| i.focus(window, cx));
        self._subs.push(cx.subscribe_in(&input, window, |this, _, ev: &InputEvent, _, cx| {
            if let InputEvent::PressEnter { .. } = ev {
                this.save_preset(cx);
            }
        }));
        self.preset_name = Some(input);
        cx.notify();
    }

    fn save_preset(&mut self, cx: &mut Context<Self>) {
        let Some(input) = self.preset_name.take() else { return };
        let name = input.read(cx).value().trim().to_string();
        if !name.is_empty() {
            let preset = Preset {
                name: name.clone(),
                title: self.title.read(cx).value().trim().to_string(),
                category: self.category.clone(),
                tags: self.tags.clone(),
            };
            // the same name: replaced
            self.store.presets.retain(|p| p.name != name);
            self.store.presets.push(preset);
            self.save_store();
        }
        cx.notify();
    }

    fn remove_preset(&mut self, name: &str, cx: &mut Context<Self>) {
        self.store.presets.retain(|p| p.name != name);
        self.save_store();
        cx.notify();
    }

    fn start_form(&mut self, key: Key, kind: FormKind, window: &mut Window, cx: &mut Context<Self>) {
        if self.form.as_ref().is_some_and(|f| f.key == key && f.kind == kind) {
            self.form = None;
            return cx.notify();
        }
        let (a, b) = match kind {
            FormKind::Raid => ("Channel to raid", None),
            FormKind::Poll => ("Question", Some("Choices, separated by commas")),
            FormKind::Prediction => ("Question", Some("Outcomes, separated by commas")),
        };
        let first = cx.new(|cx| InputState::new(window, cx).placeholder(a));
        first.update(cx, |i, cx| i.focus(window, cx));
        let second = b.map(|b| cx.new(|cx| InputState::new(window, cx).placeholder(b)));
        self.form = Some(Form { key, kind, first, second });
        cx.notify();
    }

    fn run_form(&mut self, cx: &mut Context<Self>) {
        let Some(f) = self.form.take() else { return };
        let first = f.first.read(cx).value().trim().to_string();
        let second = f.second.as_ref().map(|s| s.read(cx).value().to_string()).unwrap_or_default();
        let list: Vec<String> = second.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
        let (method, params) = match f.kind {
            FormKind::Raid => ("twitch.raid", serde_json::json!({"channel": first})),
            FormKind::Poll => ("twitch.poll", serde_json::json!({"title": first, "choices": list, "seconds": 120})),
            FormKind::Prediction => {
                ("twitch.prediction", serde_json::json!({"title": first, "outcomes": list, "seconds": 120}))
            }
        };
        self.action(f.key, method, params, cx);
    }

    fn action(&mut self, key: Key, method: &'static str, params: serde_json::Value, cx: &mut Context<Self>) {
        self.change(vec![key], move |_| lightair_live::official::action(method, &params).map(|_| String::new()), cx);
    }

    fn reveal_id(&self, key: &Key) -> &'static str {
        *self
            .reveal_ids
            .borrow_mut()
            .entry(key.clone())
            .or_insert_with(|| Box::leak(format!("stream-card-{}", key_name(key)).into_boxed_str()))
    }
}

// ---- drawing ----

impl StreamPanel {
    /// What's going out: live or not, since when, viewers in all, the bitrate's last minute.
    fn summary(&self, own: &[Key], cx: &mut Context<Self>) -> Div {
        let since = self.on_air_since(cx);
        let infos: Vec<&StreamInfo> = own.iter().filter_map(|k| self.info.get(k)?.as_ref().ok()).collect();
        let live = since.is_some() || infos.iter().any(|i| i.live);
        let started = since
            .map(|s| clock(s.elapsed().as_secs() as i64))
            .or_else(|| infos.iter().filter(|i| i.live).filter_map(|i| i.started_ms).min().map(since_ms));
        let watching: u64 = infos.iter().filter(|i| i.live).filter_map(|i| i.viewers).sum();
        let pill = div()
            .h(px(22.))
            .px_2()
            .flex()
            .items_center()
            .gap_1p5()
            .rounded(px(4.))
            .text_size(px(11.))
            .font_weight(FontWeight::SEMIBOLD)
            .map(|d| {
                if live {
                    d.bg(tok::live())
                        .text_color(rgb(0xFFFFFF))
                        .child("LIVE")
                        .children(started.map(|t| div().font_family(ui::MONO).text_size(px(12.)).child(t)))
                } else {
                    d.bg(tok::bg_raised()).text_color(tok::text_secondary()).child("OFF AIR")
                }
            });
        let history = self.history.borrow();
        let peak = history.iter().copied().fold(1.0, f64::max);
        let latest = history.back().copied().unwrap_or(0.0);
        let bars = (!history.is_empty()).then(|| {
            div()
                .flex()
                .items_center()
                .gap_2p5()
                .child(
                    div()
                        .flex_1()
                        .h(px(22.))
                        .flex()
                        .items_end()
                        .gap(px(1.))
                        .border_b_1()
                        .border_color(tok::border())
                        .children(
                            history
                                .iter()
                                .map(|k| div().flex_1().h(px((20.0 * (k / peak)).max(1.0) as f32)).bg(tok::ok().opacity(0.7))),
                        ),
                )
                .child(
                    div()
                        .flex_none()
                        .font_family(ui::MONO)
                        .text_size(px(12.))
                        .text_color(tok::text_secondary())
                        .child(format!("{:.1} Mbps", latest / 1000.0)),
                )
        });
        div()
            .p_3()
            .flex()
            .flex_col()
            .gap_2p5()
            .border_b_1()
            .border_color(tok::border())
            .child(div().flex().items_center().gap_2().child(pill).child(div().flex_1()).when(live && watching > 0, |d| {
                d.child(ui::icon("eye").size(px(14.)).text_color(tok::text_secondary())).child(
                    div().font_family(ui::MONO).text_size(px(15.)).text_color(tok::text()).child(viewers(watching)),
                )
            }))
            .children(bars)
    }

    /// One title, category and tags for every channel signed in.
    fn shared(&mut self, cx: &mut Context<Self>) -> Div {
        let picker_open = self.picker.as_ref().is_some_and(|p| p.for_key.is_none());
        let image = self.category_image.clone().and_then(|u| self.image(&u, cx));
        let title_len = self.title.read(cx).value().chars().count();
        let category = div()
            .id("stream-category")
            .h(px(40.))
            .pl_1()
            .pr_2()
            .flex()
            .items_center()
            .gap_2p5()
            .rounded(px(6.))
            .border_1()
            .border_color(if picker_open { tok::border_strong() } else { tok::border() })
            .bg(tok::bg_raised())
            .cursor_pointer()
            .on_click(cx.listener(|this, _, window, cx| this.open_picker(None, window, cx)))
            .child(art(image, 24., &self.category))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(13.))
                    .text_color(if self.category.is_empty() { tok::text_tertiary() } else { tok::text() })
                    .child(if self.category.is_empty() { "Choose a category".to_string() } else { self.category.clone() }),
            )
            .child(ui::disclosure(if picker_open { 1.0 } else { 0.0 }).size(px(14.)).text_color(tok::text_secondary()));
        let tags = div()
            .flex()
            .flex_wrap()
            .gap_1p5()
            .children(self.tags.clone().into_iter().enumerate().map(|(i, t)| {
                chip(("stream-tag", i), t.clone(), false)
                    .child(ui::icon("x").size(px(12.)).text_color(tok::text_tertiary()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.tags.retain(|x| *x != t);
                        this.apply_tags(cx);
                    }))
            }))
            .child(match &self.tag_input {
                Some(input) => div().w(px(120.)).child(TextInput::new(input).xsmall()).into_any_element(),
                None if self.tags.len() < 10 => div()
                    .id("stream-tag-add")
                    .h(px(24.))
                    .px_2()
                    .flex()
                    .items_center()
                    .rounded(px(4.))
                    .border_1()
                    .border_dashed()
                    .border_color(tok::border_strong())
                    .text_size(px(12.))
                    .text_color(tok::text_secondary())
                    .cursor_pointer()
                    .hover(|d| d.text_color(tok::text()))
                    .on_click(cx.listener(|this, _, window, cx| this.start_tag(window, cx)))
                    .child("Add tag")
                    .into_any_element(),
                None => div().into_any_element(),
            });
        let list = picker_open.then(|| self.picker_list(cx));
        div()
            .p_3()
            .flex()
            .flex_col()
            .gap_3()
            .border_b_1()
            .border_color(tok::border())
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .child(
                        div().flex().items_baseline().child(label("Title").flex_1()).child(
                            div()
                                .font_family(ui::MONO)
                                .text_size(px(11.))
                                .text_color(if title_len > 140 { tok::error() } else { tok::text_tertiary() })
                                .child(format!("{title_len}/140")),
                        ),
                    )
                    .child(TextInput::new(&self.title).small()),
            )
            .child(div().flex().flex_col().gap_1p5().child(label("Category")).child(category).children(list))
            .child(div().flex().flex_col().gap_1p5().child(label("Tags")).child(tags))
    }

    /// The category search and what it found, box art beside each.
    fn picker_list(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let Some(p) = &self.picker else { return div().into_any_element() };
        let (search, results) = (p.search.clone(), p.results.clone());
        let rows: Vec<AnyElement> = results
            .into_iter()
            .take(8)
            .enumerate()
            .map(|(i, c)| {
                let image = c.image.clone().and_then(|u| self.image(&u, cx));
                let name = c.name.clone();
                div()
                    .id(("stream-category-result", i))
                    .h(px(44.))
                    .px_1p5()
                    .flex()
                    .items_center()
                    .gap_2p5()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .hover(|d| d.bg(tok::bg_selected()))
                    .on_click(cx.listener(move |this, _, _, cx| this.pick(c.clone(), cx)))
                    .child(art(image, 27., &name))
                    .child(div().flex_1().min_w_0().truncate().text_size(px(13.)).text_color(tok::text()).child(name))
                    .into_any_element()
            })
            .collect();
        div()
            .p_1p5()
            .flex()
            .flex_col()
            .gap_1()
            .rounded(px(10.))
            .border_1()
            .border_color(tok::border_strong())
            .bg(tok::bg_raised())
            .child(TextInput::new(&search).small())
            .children(rows)
            .into_any_element()
    }

    fn card(&mut self, key: &Key, index: usize, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = platforms::by_id(&key.0)?;
        let own = self.own(key);
        let open = own && self.open.as_ref() == Some(key);
        let info = self.info.get(key).cloned();
        let s = info.as_ref().and_then(|r| r.as_ref().ok()).cloned();
        let account = self.accounts.get(key).and_then(|a| a.name.clone()).unwrap_or_else(|| key.1.clone());
        let health = self.health(key, cx);
        let note = self.notes.get(key).cloned();
        let own_title = self.store.own_titles.contains(&key_name(key));
        // the line under the name: what's particular to this channel
        let mut sub: Vec<String> = Vec::new();
        if !own {
            if let Some(t) = s.as_ref().map(|s| s.title.clone()).filter(|t| !t.is_empty()) {
                sub.push(t);
            }
        } else {
            if own_title {
                sub.push("Own title".into());
            }
            if let Some(s) = &s {
                if let Some(privacy) = &s.settings.privacy {
                    sub.push(sentence(privacy));
                }
                let differs = !takes_shared_category(&key.0)
                    || (!self.category.is_empty() && !s.category.eq_ignore_ascii_case(&self.category));
                if differs && !s.category.is_empty() {
                    sub.push(s.category.clone());
                }
            }
        }
        let (sub_text, sub_colour, tip) = match (&note, info.as_ref(), &health) {
            (Some(Note::Saving), _, _) => ("Saving…".to_string(), tok::text_tertiary(), None),
            (Some(Note::Failed(e)), _, _) => (sentence(e), tok::error(), Some(e.clone())),
            (_, Some(Err(e)), _) => (short_error(&key.0), tok::error(), Some(e.clone())),
            (_, _, Some((line, colour))) if *colour != tok::ok() => (line.clone(), *colour, None),
            (_, _, Some((line, _))) => {
                (std::iter::once(line.clone()).chain(sub).collect::<Vec<_>>().join(" · "), tok::text_tertiary(), None)
            }
            _ => (sub.join(" · "), tok::text_tertiary(), None),
        };
        let failed = matches!(info, Some(Err(_)));
        let live = s.as_ref().is_some_and(|s| s.live);
        let dot = match &health {
            Some((_, c)) => Some(*c),
            None if live => Some(tok::live()),
            None => None,
        };
        let k = key.clone();
        let header = div()
            .id(("stream-card", index))
            .min_h(px(44.))
            .px_2p5()
            .py_1p5()
            .flex()
            .items_center()
            .gap_2p5()
            .rounded(px(10.))
            .when(own, |d| d.cursor_pointer().hover(|d| d.bg(tok::bg_raised())))
            .on_click(cx.listener(move |this, _, _, cx| {
                if this.own(&k) {
                    this.open = if this.open.as_ref() == Some(&k) { None } else { Some(k.clone()) };
                    cx.notify();
                }
            }))
            .child(badge(p, 20.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(13.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(tok::text())
                            .child(account),
                    )
                    .when(!sub_text.is_empty(), |d| {
                        d.child(
                            div()
                                .id(("stream-card-sub", index))
                                .min_w_0()
                                .truncate()
                                .text_size(px(11.))
                                .text_color(sub_colour)
                                .child(sub_text)
                                .when_some(tip, |d, t| d.tooltip(ui::tip(t))),
                        )
                    }),
            )
            .when(failed, |d| {
                d.child(Button::new(("stream-retry", index)).label("Try again").xsmall().outline().on_click(cx.listener(
                    |this, _, _, cx| {
                        this.refresh.set(true);
                        cx.stop_propagation();
                    },
                )))
            })
            .children(dot.map(|c| div().flex_none().size(px(6.)).rounded_full().bg(c)))
            .children(s.as_ref().filter(|s| s.live).and_then(|s| s.viewers).map(|v| {
                div()
                    .flex_none()
                    .min_w(px(28.))
                    .text_right()
                    .font_family(ui::MONO)
                    .text_size(px(12.))
                    .text_color(tok::text_secondary())
                    .child(viewers(v))
            }))
            .when(own, |d| {
                d.child(ui::disclosure(if open { 1.0 } else { 0.0 }).size(px(14.)).text_color(tok::text_tertiary()))
            });
        let body = own.then(|| self.card_body(key, s.as_ref(), live, own_title, window, cx));
        let id = self.reveal_id(key);
        Some(
            div()
                .flex()
                .flex_col()
                .rounded(px(10.))
                .border_1()
                .border_color(tok::border())
                .when(open, |d| d.bg(tok::bg_raised()))
                .child(header)
                .children(body.map(|body| ui::motion::reveal(id, 0., open, move || body)))
                .into_any_element(),
        )
    }

    /// An open card: the platform's own settings, its title if it has its own, the dashboard.
    fn card_body(
        &mut self,
        key: &Key,
        s: Option<&StreamInfo>,
        live: bool,
        own_title: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let settings = s.map(|s| s.settings.clone()).unwrap_or_default();
        let mut body = div().px_2p5().pb_3().pt_0p5().flex().flex_col().gap_3();
        // Twitch's quick actions, while live
        if key.0 == "twitch" && live {
            body = body.child(self.actions(key, cx));
        }
        if let Some(on) = settings.labels.clone() {
            let k = key.clone();
            body = body.child(div().flex().flex_col().gap_1p5().child(label("Content labels")).child(
                div().flex().flex_wrap().gap_1p5().children(TWITCH_LABELS.iter().enumerate().map(|(i, (id, name))| {
                    let is_on = on.iter().any(|x| x == id);
                    let (k, on) = (k.clone(), on.clone());
                    chip(("stream-label", i), *name, is_on).on_click(cx.listener(move |this, _, _, cx| {
                        let mut next: Vec<String> = on.iter().filter(|x| *x != id).cloned().collect();
                        if !is_on {
                            next.push(id.to_string());
                        }
                        this.set_one(k.clone(), Settings { labels: Some(next), ..Default::default() }, cx);
                    }))
                })),
            ));
        }
        if let Some(lang) = settings.language.clone() {
            let current = LANGUAGES.iter().find(|(c, _)| *c == lang).map_or(lang.clone(), |(_, n)| n.to_string());
            let me = cx.entity().downgrade();
            let k = key.clone();
            body = body.child(row(
                "Language",
                Button::new("stream-language").label(current).small().outline().dropdown_caret(true).dropdown_menu(
                    move |mut menu, _, _| {
                        for (code, name) in LANGUAGES {
                            let (me, k) = (me.clone(), k.clone());
                            menu = menu.item(PopupMenuItem::new(*name).checked(lang == *code).on_click(move |_, _, cx| {
                                if let Some(me) = me.upgrade() {
                                    me.update(cx, |this, cx| {
                                        let s = Settings { language: Some(code.to_string()), ..Default::default() };
                                        this.set_one(k.clone(), s, cx)
                                    });
                                }
                            }));
                        }
                        menu
                    },
                ),
            ));
        }
        if let Some(branded) = settings.branded {
            let k = key.clone();
            body = body.child(switch_row("stream-branded", "Branded content", branded).on_click(cx.listener(
                move |this, _, _, cx| {
                    this.set_one(k.clone(), Settings { branded: Some(!branded), ..Default::default() }, cx);
                },
            )));
        }
        if let Some(privacy) = settings.privacy.clone() {
            let k = key.clone();
            let segments =
                div().flex().gap(px(2.)).p(px(2.)).rounded(px(7.)).bg(tok::bg_app()).children(
                    ["public", "unlisted", "private"].into_iter().enumerate().map(|(i, v)| {
                        let on = privacy == v;
                        let k = k.clone();
                        div()
                            .id(("stream-privacy", i))
                            .h(px(24.))
                            .px_2p5()
                            .flex()
                            .items_center()
                            .rounded(px(5.))
                            .text_size(px(12.))
                            .cursor_pointer()
                            .map(|d| {
                                if on {
                                    d.bg(tok::bg_selected()).text_color(tok::text()).font_weight(FontWeight::MEDIUM)
                                } else {
                                    d.text_color(tok::text_secondary()).hover(|d| d.text_color(tok::text()))
                                }
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.set_one(k.clone(), Settings { privacy: Some(v.to_string()), ..Default::default() }, cx);
                            }))
                            .child(sentence(v))
                    }),
                );
            body = body.child(row("Visibility", segments));
            // YouTube's own list of categories
            let picking = self.picker.as_ref().is_some_and(|p| p.for_key.as_ref() == Some(key));
            let current = s.map(|s| s.category.clone()).filter(|c| !c.is_empty()).unwrap_or_else(|| "Choose".into());
            let k2 = key.clone();
            let list = picking.then(|| self.picker_list(cx));
            body = body.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .child(row(
                        "Category",
                        Button::new("stream-yt-category")
                            .label(current)
                            .small()
                            .outline()
                            .dropdown_caret(true)
                            .on_click(cx.listener(move |this, _, window, cx| this.open_picker(Some(k2.clone()), window, cx))),
                    ))
                    .children(list),
            );
        }
        if let Some(kids) = settings.made_for_kids {
            let k = key.clone();
            body = body.child(switch_row("stream-kids", "Made for kids", kids).on_click(cx.listener(
                move |this, _, _, cx| {
                    this.set_one(k.clone(), Settings { made_for_kids: Some(!kids), ..Default::default() }, cx);
                },
            )));
        }
        if key.0.starts_with("youtube") {
            let url = s.and_then(|s| s.thumbnail.clone()).map(|u| match self.thumb_version.get(key) {
                Some(n) => format!("{u}{}lightair={n}", if u.contains('?') { '&' } else { '?' }),
                None => u,
            });
            let picture = url.and_then(|u| self.image(&u, cx));
            let k = key.clone();
            body = body.child(row(
                "Thumbnail",
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(match picture {
                        Some(i) => img(i).w(px(64.)).h(px(36.)).rounded(px(4.)).object_fit(ObjectFit::Cover).into_any_element(),
                        None => div().w(px(64.)).h(px(36.)).rounded(px(4.)).bg(tok::bg_selected()).into_any_element(),
                    })
                    .child(
                        Button::new("stream-thumbnail")
                            .label("Change")
                            .small()
                            .outline()
                            .tooltip("A JPEG or PNG, 2 MB at most (1280 × 720 is best)")
                            .on_click(cx.listener(move |this, _, window, cx| this.choose_thumbnail(k.clone(), window, cx))),
                    ),
            ));
        }
        // its own title, or the shared one
        let k = key.clone();
        if own_title {
            let input = self.own_title_input(key, window, cx);
            body = body.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .child(div().flex().items_center().child(label("Its own title").flex_1()).child(
                        Button::new("stream-shared-title").label("Use the shared one").xsmall().ghost().on_click(
                            cx.listener(move |this, _, window, cx| this.set_own_title(k.clone(), false, window, cx)),
                        ),
                    ))
                    .child(TextInput::new(&input).small()),
            );
        }
        let dashboard = stream_info::dashboard(&key.0, &key.1);
        let name = platforms::by_id(&key.0).map_or(key.0.clone(), |p| p.name.to_string());
        let k = key.clone();
        body.child(
            div()
                .flex()
                .flex_wrap()
                .gap_1()
                .ml(px(-6.))
                .when(!own_title, |d| {
                    d.child(
                        Button::new("stream-own-title")
                            .label("Own title")
                            .icon(ui::icon("pencil"))
                            .xsmall()
                            .ghost()
                            .on_click(cx.listener(move |this, _, window, cx| this.set_own_title(k.clone(), true, window, cx))),
                    )
                })
                .children(dashboard.map(|url| {
                    Button::new("stream-dashboard")
                        .label(format!("{name} dashboard"))
                        .icon(ui::icon("external-link"))
                        .xsmall()
                        .ghost()
                        .on_click(cx.listener(move |this, _, _, _| this.open_dashboard(url.clone(), name.clone())))
                })),
        )
    }

    /// Twitch's quick actions, and the words one needs first.
    fn actions(&mut self, key: &Key, cx: &mut Context<Self>) -> Div {
        let button = |id: &'static str, icon: &'static str, text: &'static str| {
            Button::new(id).label(text).icon(ui::icon(icon)).small().ghost().w_full().bg(tok::bg_panel())
        };
        let me = cx.entity().downgrade();
        let (marker, clip, ad, poll, prediction, raid) =
            (key.clone(), key.clone(), key.clone(), key.clone(), key.clone(), key.clone());
        let grid = div()
            .grid()
            .grid_cols(3)
            .gap_1p5()
            .child(button("stream-marker", "flag", "Marker").on_click(cx.listener(move |this, _, _, cx| {
                this.action(marker.clone(), "twitch.marker", serde_json::json!({}), cx)
            })))
            .child(button("stream-clip", "scissors", "Clip").on_click(cx.listener(move |this, _, _, cx| {
                this.action(clip.clone(), "twitch.clip", serde_json::json!({}), cx)
            })))
            .child(button("stream-ad", "megaphone", "Ad").dropdown_menu(move |mut menu, _, _| {
                for s in AD_LENGTHS {
                    let (me, k) = (me.clone(), ad.clone());
                    menu = menu.item(PopupMenuItem::new(format!("{s} seconds")).on_click(move |_, _, cx| {
                        if let Some(me) = me.upgrade() {
                            me.update(cx, |this, cx| {
                                this.action(k.clone(), "twitch.ad", serde_json::json!({"seconds": s}), cx)
                            });
                        }
                    }));
                }
                menu
            }))
            .child(button("stream-poll", "chart-bar", "Poll").on_click(cx.listener(move |this, _, window, cx| {
                this.start_form(poll.clone(), FormKind::Poll, window, cx)
            })))
            .child(button("stream-prediction", "trending-up", "Prediction").on_click(cx.listener(
                move |this, _, window, cx| this.start_form(prediction.clone(), FormKind::Prediction, window, cx),
            )))
            .child(button("stream-raid", "arrow-right", "Raid").on_click(cx.listener(move |this, _, window, cx| {
                this.start_form(raid.clone(), FormKind::Raid, window, cx)
            })));
        let form = self.form.as_ref().filter(|f| f.key == *key).map(|f| {
            let go = match f.kind {
                FormKind::Raid => "Raid",
                FormKind::Poll => "Start poll",
                FormKind::Prediction => "Start prediction",
            };
            div()
                .flex()
                .flex_col()
                .gap_1p5()
                .child(TextInput::new(&f.first).small())
                .children(f.second.as_ref().map(|s| TextInput::new(s).small()))
                .child(
                    div()
                        .flex()
                        .gap_1p5()
                        .child(
                            Button::new("stream-form-go")
                                .label(go)
                                .small()
                                .primary()
                                .on_click(cx.listener(|this, _, _, cx| this.run_form(cx))),
                        )
                        .child(Button::new("stream-form-cancel").label("Cancel").small().ghost().on_click(cx.listener(
                            |this, _, _, cx| {
                                this.form = None;
                                cx.notify();
                            },
                        ))),
                )
        });
        div().flex().flex_col().gap_2().child(grid).children(form)
    }

    /// The presets: apply one, save these, remove one.
    fn presets_list(&self, cx: &mut Context<Self>) -> Div {
        let item = |id: ElementId| {
            div()
                .id(id)
                .min_h(px(28.))
                .px_2()
                .py_1()
                .flex()
                .items_center()
                .gap_2()
                .rounded(px(6.))
                .cursor_pointer()
                .hover(|d| d.bg(tok::bg_selected()))
        };
        let rows = self.store.presets.iter().enumerate().map(|(i, p)| {
            let (apply, name) = (p.clone(), p.name.clone());
            let detail = std::iter::once(p.category.clone()).chain(p.tags.iter().cloned()).filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" · ");
            item(("stream-preset", i).into())
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.presets_open = false;
                    this.apply_preset(apply.clone(), window, cx);
                }))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(div().truncate().text_size(px(13.)).text_color(tok::text()).child(p.name.clone()))
                        .when(!detail.is_empty(), |d| d.child(div().truncate().text_size(px(11.)).text_color(tok::text_tertiary()).child(detail))),
                )
                .child(
                    div()
                        .id(("stream-preset-remove", i))
                        .flex_none()
                        .p_1()
                        .rounded(px(4.))
                        .text_color(tok::text_tertiary())
                        .hover(|d| d.text_color(tok::text()))
                        .tooltip(ui::tip("Remove"))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.remove_preset(&name, cx);
                        }))
                        .child(ui::icon("x").size(px(12.))),
                )
        });
        div()
            .p_1()
            .flex()
            .flex_col()
            .border_b_1()
            .border_color(tok::border())
            .children(rows)
            .child(
                item("stream-preset-new".into())
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.presets_open = false;
                        this.start_preset(window, cx);
                    }))
                    .child(ui::icon("plus").size(px(14.)).text_color(tok::text_secondary()))
                    .child(div().text_size(px(13.)).text_color(tok::text()).child("Save these as a preset")),
            )
    }

    fn empty(&self, cx: &mut Context<Self>) -> Div {
        let marks: Vec<Div> =
            ["twitch", "youtube", "kick"].iter().filter_map(|id| platforms::by_id(id)).map(|p| badge(p, 28.)).collect();
        div()
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_3()
            .p_6()
            .child(div().flex().gap_1p5().children(marks))
            .child(
                div()
                    .max_w(px(260.))
                    .text_center()
                    .text_size(px(13.))
                    .text_color(tok::text_secondary())
                    .child("Sign in to Twitch, YouTube or Kick to set your title and category here."),
            )
            .child(
                Button::new("stream-sign-in")
                    .label("Sign in")
                    .small()
                    .primary()
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(OpenConnections))),
            )
    }
}

impl Render for StreamPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.drawn.set(Instant::now());
        // the platforms' values, once, into the shared fields
        if let Some(i) = self.fill.take() {
            if self.title.read(cx).value().is_empty() {
                self.title.update(cx, |t, cx| t.set_value(i.title.clone(), window, cx));
            }
            if self.category.is_empty() {
                self.category = i.category.clone();
            }
            if self.tags.is_empty() {
                self.tags = i.settings.tags.clone().unwrap_or_default();
            }
            self.filled = true;
        }
        let keys = self.channels(cx);
        let own: Vec<Key> = keys.iter().filter(|k| self.own(k)).cloned().collect();
        let any_signed_in = !own.is_empty();
        let body = if keys.is_empty() {
            self.empty(cx).into_any_element()
        } else {
            let cards: Vec<AnyElement> =
                keys.iter().enumerate().filter_map(|(i, k)| self.card(k, i, window, cx)).collect();
            let naming = self.preset_name.clone().map(|input| {
                div()
                    .p_3()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .border_b_1()
                    .border_color(tok::border())
                    .child(div().flex_1().child(TextInput::new(&input).small()))
                    .child(
                        Button::new("stream-preset-save")
                            .label("Save")
                            .small()
                            .primary()
                            .on_click(cx.listener(|this, _, _, cx| this.save_preset(cx))),
                    )
                    .child(Button::new("stream-preset-cancel").label("Cancel").small().ghost().on_click(cx.listener(
                        |this, _, _, cx| {
                            this.preset_name = None;
                            cx.notify();
                        },
                    )))
            });
            let presets = self.presets_open.then(|| self.presets_list(cx));
            let top = any_signed_in.then(|| (self.summary(&own, cx), self.shared(cx)));
            div()
                .id("stream-scroll")
                .flex_1()
                .min_h_0()
                .scroll_y("stream-scroll")
                .flex()
                .flex_col()
                .children(presets)
                .children(naming)
                .children(top.map(|(a, b)| div().flex().flex_col().child(a).child(b)))
                .child(div().p_2().flex().flex_col().gap_1p5().children(cards))
                .into_any_element()
        };
        div().flex().flex_col().size_full().bg(tok::bg_panel()).child(body)
    }
}

impl gpui_kit::component::dock::BasePanel for StreamPanel {
    fn panel_name(&self) -> &'static str {
        "stream"
    }
}

impl gpui_kit::component::dock::Panel for StreamPanel {
    fn tab_name(&self, _: &App) -> Option<SharedString> {
        None
    }
    fn title(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        ui::panel_title("radio", "Stream")
    }
    fn title_style(&self, _: &App) -> Option<gpui_kit::component::dock::TitleStyle> {
        Some(ui::panel_header_style())
    }
    fn toolbar_buttons(&mut self, _: &mut Window, cx: &mut Context<Self>) -> Option<Vec<Button>> {
        if !self.accounts.values().any(|a| a.own) {
            return None;
        }
        let me = cx.entity().downgrade();
        Some(vec![Button::new("stream-presets").icon(ui::icon("bookmark")).ghost().xsmall().tooltip("Presets").on_click(
            move |_, _, cx| {
                if let Some(me) = me.upgrade() {
                    me.update(cx, |this, cx| {
                        this.presets_open = !this.presets_open;
                        cx.notify();
                    });
                }
            },
        )])
    }
    fn zoom_control(&self, _: &App) -> Option<gpui_kit::component::dock::PanelControl> {
        None
    }
    fn inner_padding(&self, _: &App) -> bool {
        false
    }
}

impl EventEmitter<gpui_kit::component::dock::PanelEvent> for StreamPanel {}

impl Focusable for StreamPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}
