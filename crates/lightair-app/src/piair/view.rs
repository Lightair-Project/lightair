//! The AI co-host's settings. In the Inspector, under its Avatar card, a short card: what it uses,
//! a question it's waiting on, and a button that opens its own window, a sheet like Settings with a
//! page per area (Talk, Brain, Voice, Hearing, Persona, Behaviour), so the Inspector isn't crowded.
//! The settings live on its object (the avatar source's `cohost` block), so they're saved with the
//! project and undoable; Lightair passes them on to PiAir. Keys live in Settings → Connections (the
//! Keychain).

use std::sync::atomic::Ordering;
use std::time::Duration;

use gpui_kit::component::Sizable;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input as TextInput, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use lightair_model::{Command, Id};
use serde_json::{Value, json};

use super::voice_sheet::VoiceSheet;
use super::{COHOST, Host, KeyState, Voices, keys};
use crate::studio::Studio;
use crate::ui::{self, tok};
use crate::ui::ScrollY;

const VENDORS: &[(&str, &str)] = &[
    ("cartesia", "Cartesia"),
    ("elevenlabs", "ElevenLabs"),
    ("gemini", "Gemini"),
    ("system", "System voice"),
    ("none", "None"),
];
const CHATTINESS: &[&str] = &["Quiet", "Normal", "Lively", "Chatty"];
/// What moves the co-host's mouth (`cohost.mouth`).
const MOUTHS: &[(&str, &str)] = &[("data", "Voice data"), ("audio", "Sound"), ("tracking", "Face tracking")];
/// Languages a heard track can be held to (codes the engines know; Apple's get a region).
const LANGUAGES: &[(&str, &str)] = &[
    ("en", "English"),
    ("id", "Indonesian"),
    ("ms", "Malay"),
    ("ja", "Japanese"),
    ("ko", "Korean"),
    ("zh", "Chinese"),
    ("th", "Thai"),
    ("vi", "Vietnamese"),
    ("hi", "Hindi"),
    ("es", "Spanish"),
    ("pt", "Portuguese"),
    ("fr", "French"),
    ("de", "German"),
    ("ru", "Russian"),
    ("ar", "Arabic"),
];
/// Lines of the conversation the Talk page shows.
const TALK_LINES: usize = 40;

/// Which of the two places this view draws: the Inspector's card, or the co-host's window.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Card,
    Window,
}

/// The co-host window's pages.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Page {
    Talk,
    Brain,
    Voice,
    Hearing,
    Persona,
    Behaviour,
}

const PAGES: &[(Page, &str, &str)] = &[
    (Page::Talk, "Talk", "message-square"),
    (Page::Brain, "Brain", "sparkles"),
    (Page::Voice, "Voice", "audio-lines"),
    (Page::Hearing, "Hearing", "headphones"),
    (Page::Persona, "Persona", "person-standing"),
    (Page::Behaviour, "Behaviour", "sliders-horizontal"),
];

/// What the co-host's views ask the main window for.
pub enum CohostEvent {
    /// Settings → Connections (to add a key or sign in to a subscription).
    OpenConnections,
    /// The Inspector card's button: open the co-host's window on this page.
    OpenWindow(Page),
}

pub struct CohostView {
    mode: Mode,
    host: Host,
    studio: Entity<Studio>,
    /// The window: open, on which page, its focus (Esc closes it) and its scroll.
    open: bool,
    page: Page,
    focus: FocusHandle,
    scroll: ScrollHandle,
    /// The co-host object's source the Inspector shows, and whether it's the active co-host.
    source: Option<Id>,
    active: bool,
    prompt: Entity<InputState>,
    name: Entity<InputState>,
    personality: Entity<TextareaState>,
    /// The voice picker (a sheet over the window), and the preview last drawn.
    sheet: Entity<VoiceSheet>,
    shown_preview: (Option<String>, Option<String>),
    /// The host's change count this view last saw, and (the card) what of it the card last drew.
    seen: u64,
    card_shown: Option<(Option<String>, Value, Value)>,
    _subs: Vec<Subscription>,
}

impl EventEmitter<CohostEvent> for CohostView {}

impl CohostView {
    pub fn new(mode: Mode, host: Host, studio: Entity<Studio>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let prompt = cx.new(|cx| InputState::new(window, cx).placeholder("Talk to your co-host…"));
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("Pi"));
        let personality = cx.new(|cx| {
            TextareaState::new(window, cx).auto_grow(3, 8).placeholder("How it talks: warm, quick and playful…")
        });
        let sheet = {
            let (host, me) = (host.clone(), cx.weak_entity());
            cx.new(|cx| VoiceSheet::new(host, me, window, cx))
        };
        let mut subs = Vec::new();
        subs.push(cx.subscribe_in(&prompt, window, |this, state, ev: &InputEvent, window, cx| {
            if matches!(ev, InputEvent::PressEnter { .. }) {
                let text = state.read(cx).value().trim().to_string();
                if !text.is_empty() {
                    state.update(cx, |s, cx| s.set_value("", window, cx));
                    this.host.prompt(&text);
                }
            }
        }));
        subs.push(cx.subscribe_in(&name, window, |this, state, ev: &InputEvent, _, cx| {
            if matches!(ev, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                let v = state.read(cx).value().trim().to_string();
                if !v.is_empty() && this.setting("/persona/name", cx).as_str() != Some(v.as_str()) {
                    this.set(json!({"persona": {"name": v}}), cx);
                }
            }
        }));
        subs.push(cx.subscribe_in(&personality, window, |this, state, ev: &InputEvent, _, cx| {
            if matches!(ev, InputEvent::Blur) {
                let v = state.read(cx).value().trim().to_string();
                if !v.is_empty() && this.setting("/persona/personality", cx).as_str() != Some(v.as_str()) {
                    this.set(json!({"persona": {"personality": v}}), cx);
                }
            }
        }));
        // what PiAir says shows as it happens; the persona fields show what's set
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(120)).await;
                let ok = this.update_in(cx, |this, window, cx| {
                    let want = this.setting("/persona/name", cx).as_str().unwrap_or("").to_string();
                    let input = this.name.clone();
                    if !want.is_empty()
                        && !input.read(cx).focus_handle(cx).is_focused(window)
                        && input.read(cx).value() != want.as_str()
                    {
                        input.update(cx, |s, cx| s.set_value(want, window, cx));
                    }
                    let want = this.setting("/persona/personality", cx).as_str().unwrap_or("").to_string();
                    let area = this.personality.clone();
                    if !want.is_empty()
                        && !area.read(cx).focus_handle(cx).is_focused(window)
                        && area.read(cx).value() != want.as_str()
                    {
                        area.update(cx, |s, cx| s.set_value(want, window, cx));
                    }
                    // drawn again only for what this view shows: the window while it's open (it's
                    // drawn afresh when it opens), the card when its question or settings changed
                    let window_open = this.mode == Mode::Window && this.open;
                    // a preview started or ended: the window's button shows it
                    let preview = this.host.preview_state();
                    if preview != this.shown_preview {
                        this.shown_preview = preview;
                        if window_open {
                            cx.notify();
                        }
                    }
                    let changes = this.host.0.changes.load(Ordering::Relaxed);
                    if changes != this.seen {
                        this.seen = changes;
                        match this.mode {
                            Mode::Window if window_open => cx.notify(),
                            Mode::Window => {}
                            Mode::Card => {
                                let st = this.host.state();
                                let now = (
                                    st.question.as_ref().map(|q| q.text.clone()),
                                    st.providers.clone(),
                                    st.settings.clone(),
                                );
                                drop(st);
                                if this.card_shown.as_ref() != Some(&now) {
                                    this.card_shown = Some(now);
                                    cx.notify();
                                }
                            }
                        }
                    }
                });
                if ok.is_err() {
                    break;
                }
            }
        })
        .detach();
        CohostView {
            mode,
            host,
            studio,
            open: false,
            page: Page::Talk,
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            source: None,
            active: false,
            prompt,
            name,
            personality,
            sheet,
            shown_preview: (None, None),
            seen: 0,
            card_shown: None,
            _subs: subs,
        }
    }

    /// Opens the voice picker (a development aid for captures).
    pub fn open_voices(&mut self, cx: &mut Context<Self>) {
        let vendor = self.setting("/voice/vendor", cx).as_str().unwrap_or("gemini").to_string();
        self.sheet.update(cx, |s, cx| s.open(&vendor, cx));
    }

    /// Shows this co-host object's settings (`active`: it's the one PiAir runs for).
    pub fn set_source(&mut self, source: Option<Id>, active: bool) {
        self.source = source;
        self.active = active;
    }

    /// The co-host object shown, and whether it's the active co-host.
    pub fn source_shown(&self) -> (Option<Id>, bool) {
        (self.source, self.active)
    }

    /// Opens the window on `page` (the window view).
    pub fn open(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        self.open = true;
        self.page = page;
        NAV_PILL.with(|p| p.set(None));
        self.scroll.set_offset(point(px(0.), px(0.)));
        window.focus(&self.focus, cx);
        cx.notify();
    }

    pub fn close(&mut self, cx: &mut Context<Self>) {
        self.open = false;
        cx.notify();
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    /// The object's `cohost` block, or Null.
    fn cohost(&self, cx: &App) -> Value {
        let Some(id) = self.source else { return Value::Null };
        self.studio.read(cx).workspace().sources.get(&id).map(|s| s.settings[COHOST].clone()).unwrap_or(Value::Null)
    }

    /// A PiAir setting: the object's, else what PiAir is using (its defaults).
    pub(super) fn setting(&self, pointer: &str, cx: &App) -> Value {
        let own = self.cohost(cx)["piair"].pointer(pointer).cloned().filter(|v| !v.is_null());
        own.or_else(|| self.host.state().settings.pointer(pointer).cloned()).unwrap_or(Value::Null)
    }

    /// Changes the object's `cohost` block (one undo step).
    fn set_cohost(&mut self, patch: Value, cx: &mut Context<Self>) {
        let Some(id) = self.source else { return };
        let Some(source) = self.studio.read(cx).workspace().sources.get(&id).cloned() else { return };
        let mut settings = source.settings.clone();
        merge(&mut settings[COHOST], &patch);
        let _ = self.studio.update(cx, |s, cx| s.execute(Command::SetSourceSettings { source: id, settings }, cx));
        cx.notify();
    }

    /// Changes the object's PiAir settings; Lightair passes them on to PiAir.
    pub(super) fn set(&mut self, patch: Value, cx: &mut Context<Self>) {
        self.set_cohost(json!({"piair": patch}), cx);
    }

    /// A page's body: its rows, one under another (the window's title names it).
    fn section(&self, _title: &'static str, body: Vec<AnyElement>, _cx: &mut Context<Self>) -> AnyElement {
        div().flex().flex_col().gap_3().children(body).into_any_element()
    }

    /// A key's state in a line, with a way to Settings → Connections when it's needed.
    fn key_line(&self, service: &'static str, cx: &mut Context<Self>) -> AnyElement {
        let state = self.host.key_state(service);
        let name = keys::name_of(service);
        let (text, colour, needs) = match state {
            KeyState::Saved | KeyState::Works(None) => (format!("{name} key saved"), tok::ok(), false),
            KeyState::Works(Some(note)) => (note, tok::warn(), false),
            KeyState::Checking => ("Checking the key…".into(), tok::warn(), false),
            KeyState::Problem(e) => (e, tok::error(), true),
            KeyState::Missing => (format!("No {name} key"), tok::warn(), true),
            KeyState::Unknown => ("…".into(), tok::text_tertiary(), false),
        };
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(div().flex_none().size(px(7.)).rounded_full().bg(colour))
            .child(div().flex_1().min_w_0().text_size(px(12.)).text_color(tok::text_secondary()).child(text))
            .child(
                Button::new(SharedString::from(format!("cohost-keys-{service}")))
                    .label(if needs { "Add key" } else { "Keys" })
                    .xsmall()
                    .when(needs, |b| b.outline())
                    .when(!needs, |b| b.ghost())
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(CohostEvent::OpenConnections))),
            )
            .into_any_element()
    }

    // ---------------------------------------------------------------- Talk

    fn talk(&self, cx: &mut Context<Self>) -> AnyElement {
        if !self.active {
            let line = div()
                .text_size(px(12.))
                .text_color(tok::text_tertiary())
                .child("Make it the active co-host to talk with it.");
            return self.section("Talk", vec![line.into_any_element()], cx);
        }
        let s = self.host.state();
        let running = s.running;
        let lines: Vec<_> =
            s.log.iter().rev().take(TALK_LINES).cloned().collect::<Vec<_>>().into_iter().rev().collect();
        let question = s.question.as_ref().map(|q| q.text.clone());
        drop(s);
        let name = self.setting("/persona/name", cx).as_str().unwrap_or("Pi").to_string();
        let mut body: Vec<AnyElement> = Vec::new();
        if let Some(q) = question {
            body.push(
                card(tok::warn())
                    .child(div().text_size(px(12.)).child(q))
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(Button::new("cohost-allow").label("Allow").small().primary().on_click(cx.listener(
                                |this, _, _, cx| {
                                    this.host.answer_question(true);
                                    cx.notify();
                                },
                            )))
                            .child(Button::new("cohost-deny").label("Don't").small().outline().on_click(cx.listener(
                                |this, _, _, cx| {
                                    this.host.answer_question(false);
                                    cx.notify();
                                },
                            ))),
                    )
                    .into_any_element(),
            );
        }
        if lines.is_empty() {
            body.push(
                div()
                    .text_size(px(12.))
                    .text_color(tok::text_tertiary())
                    .child(if running {
                        "What it hears and says shows here."
                    } else {
                        "Turn it on to bring your co-host in."
                    })
                    .into_any_element(),
            );
        } else {
            for (i, l) in lines.into_iter().enumerate() {
                let el = if l.role == "tool" {
                    div()
                        .id(("cohost-line", i))
                        .text_size(px(11.))
                        .text_color(tok::text_tertiary())
                        .child(format!("· {}", tool_label(&l.text)))
                } else {
                    let (who, color) = match l.role.as_str() {
                        "piair" => (name.clone(), tok::ok()),
                        "streamer" => ("You".to_string(), tok::text_secondary()),
                        _ => (l.who.clone().unwrap_or_default(), tok::text_secondary()),
                    };
                    div()
                        .id(("cohost-line", i))
                        .text_size(px(12.))
                        .child(div().text_size(px(11.)).font_weight(FontWeight::SEMIBOLD).text_color(color).child(who))
                        .child(div().text_color(tok::text()).child(l.text))
                };
                body.push(el.into_any_element());
            }
        }
        body.push(TextInput::new(&self.prompt).small().disabled(!running).into_any_element());
        self.section("Talk", body, cx)
    }

    // ---------------------------------------------------------------- Brain

    fn brain(&self, cx: &mut Context<Self>) -> AnyElement {
        let st = self.host.state();
        let ready = st.ready;
        let providers = st.providers.as_array().cloned().unwrap_or_default();
        drop(st);
        if !ready {
            let line =
                div().text_size(px(12.)).text_color(tok::text_tertiary()).child("Turn it on to choose its brain.");
            return self.section("Brain", vec![line.into_any_element()], cx);
        }
        let provider = self.setting("/provider", cx).as_str().unwrap_or("").to_string();
        let model = self.setting("/model", cx).as_str().unwrap_or("").to_string();
        let p = providers.iter().find(|x| x["id"] == provider.as_str()).cloned().unwrap_or(Value::Null);
        let signed_in = p["signedIn"].as_bool().unwrap_or(false);
        let oauth = p["auth"].as_array().is_some_and(|a| a.iter().any(|x| x == "oauth"));
        let me = cx.entity().downgrade();
        let provider_menu = {
            let me = me.clone();
            let label =
                p["name"].as_str().unwrap_or(if provider.is_empty() { "Choose" } else { &provider }).to_string();
            let list = providers.clone();
            Button::new("cohost-provider").label(label).xsmall().outline().min_w_0().flex_shrink_1().dropdown_caret(true).dropdown_menu(
                move |mut menu, _, _| {
                    let mut apps_heading = false;
                    for x in &list {
                        let id = x["id"].as_str().unwrap_or("").to_string();
                        // the streamer's own AI apps, after the providers
                        if id.starts_with("cli:") && !apps_heading {
                            apps_heading = true;
                            menu = menu.separator().item(PopupMenuItem::label("AI apps on this computer (your plan)"));
                        }
                        let first = x["models"]
                            .as_array()
                            .and_then(|m| m.first())
                            .and_then(|m| m["id"].as_str())
                            .unwrap_or("")
                            .to_string();
                        let name = format!(
                            "{}{}",
                            x["name"].as_str().unwrap_or(&id),
                            if x["signedIn"].as_bool() == Some(true) { "  ✓" } else { "" }
                        );
                        let me = me.clone();
                        menu = menu.item(PopupMenuItem::new(name).on_click(move |_, _, cx| {
                            if let Some(me) = me.upgrade() {
                                me.update(cx, |this, cx| this.set(json!({"provider": id, "model": first}), cx));
                            }
                        }));
                    }
                    menu
                },
            )
        };
        let model_menu = {
            let me = me.clone();
            let list = p["models"].as_array().cloned().unwrap_or_default();
            let label = list
                .iter()
                .find(|m| m["id"] == model.as_str())
                .and_then(|m| m["name"].as_str())
                .unwrap_or(&model)
                .to_string();
            Button::new("cohost-model").label(label).xsmall().outline().min_w_0().flex_shrink_1().dropdown_caret(true).dropdown_menu(
                move |mut menu, _, _| {
                    for m in list.iter().take(100) {
                        let id = m["id"].as_str().unwrap_or("").to_string();
                        let name = m["name"].as_str().unwrap_or(&id).to_string();
                        let me = me.clone();
                        menu = menu.item(PopupMenuItem::new(name).on_click(move |_, _, cx| {
                            if let Some(me) = me.upgrade() {
                                me.update(cx, |this, cx| this.set(json!({"model": id}), cx));
                            }
                        }));
                    }
                    menu
                },
            )
        };
        let mut body = vec![
            row(
                "Provider",
                Some(
                    "Any provider Pi supports, with an API key or a subscription (Claude Pro/Max, ChatGPT, GitHub Copilot) where it has one: both are set up in Settings → Connections. Or an AI app on this computer (Claude Code, Codex, Antigravity, Grok) on its own plan: it talks, but can't use tools. ✓ marks the ones ready to use.",
                ),
                provider_menu.into_any_element(),
            ),
            row(
                "Model",
                Some(
                    "Newest first: the provider's own current list where Lightair has its key or sign-in (OpenRouter's always), so retired models drop out and new ones appear. A fast model answers sooner. Using the computer needs a model that can see images.",
                ),
                model_menu.into_any_element(),
            ),
        ];
        // signed in, or where to: subscriptions and keys are in Settings → Connections. A
        // subscription signed in for another provider is offered as the one to use.
        let app = provider.starts_with("cli:");
        if app && signed_in {
            body.push(status_line(
                tok::ok(),
                "Signed in. It talks on your plan, but can't remember notes, change Lightair or use the computer: each reply runs the app once.".into(),
            ));
        } else if let Some(hint) = p["hint"].as_str().filter(|h| app && !h.is_empty()) {
            body.push(status_line(tok::warn(), hint.to_string()));
        } else if signed_in {
            body.push(status_line(tok::ok(), "Signed in".into()));
        } else {
            let other = providers
                .iter()
                .filter(|x| x["id"] != provider.as_str() && x["signedIn"].as_bool() == Some(true))
                .filter(|x| x["auth"].as_array().is_some_and(|a| a.iter().any(|k| k == "oauth")))
                .max_by_key(|x| related(&provider, x["id"].as_str().unwrap_or("")))
                .cloned();
            let name = p["name"].as_str().unwrap_or(&provider).to_string();
            let text = match &other {
                Some(o) => format!(
                    "{name} isn't signed in. You're signed in to {}: use it instead?",
                    o["name"].as_str().unwrap_or("a subscription")
                ),
                None if oauth => format!("{name} isn't signed in: sign in or add a key in Connections."),
                None => format!("No {name} key yet: add one in Connections."),
            };
            let line = div()
                .flex()
                .items_start()
                .gap_2()
                .child(div().flex_none().mt(px(5.)).size(px(7.)).rounded_full().bg(tok::warn()))
                .child(div().flex_1().min_w_0().text_size(px(12.)).text_color(tok::text_secondary()).child(text));
            let mut buttons = div().flex().flex_wrap().gap_1p5().pl(px(15.));
            if let Some(o) = other {
                let id = o["id"].as_str().unwrap_or("").to_string();
                let first = o["models"]
                    .as_array()
                    .and_then(|m| m.first())
                    .and_then(|m| m["id"].as_str())
                    .unwrap_or("")
                    .to_string();
                let label = format!("Use {}", o["name"].as_str().unwrap_or(&id));
                buttons = buttons.child(Button::new("cohost-brain-use").label(label).xsmall().primary().on_click(
                    cx.listener(move |this, _, _, cx| this.set(json!({"provider": id, "model": first}), cx)),
                ));
            }
            buttons = buttons.child(
                Button::new("cohost-brain-connections")
                    .label("Open Connections")
                    .xsmall()
                    .outline()
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(CohostEvent::OpenConnections))),
            );
            body.push(div().flex().flex_col().gap_1p5().child(line).child(buttons).into_any_element());
        }
        self.section("Brain", body, cx)
    }

    // ---------------------------------------------------------------- Voice

    fn voice(&self, cx: &mut Context<Self>) -> AnyElement {
        let vendor = self.setting("/voice/vendor", cx).as_str().unwrap_or("gemini").to_string();
        let mut chosen = self.setting("/voice/voice", cx).as_str().unwrap_or("").to_string();
        // Gemini speaks as Puck until another is chosen
        if chosen.is_empty() && vendor == "gemini" {
            chosen = "Puck".into();
        }
        let chips = chips(
            "cohost-vendor",
            VENDORS.iter().map(|(id, name)| (name.to_string(), vendor == *id)).collect(),
            cx,
            |this, i, cx| this.set(json!({"voice": {"vendor": VENDORS[i].0, "voice": ""}}), cx),
        );
        let mut body = vec![stacked(
            "Provider",
            Some(
                "Cartesia and ElevenLabs answer in about a tenth of a second and give timings for the mouth. Gemini works with a Google key. System voice: this computer's own, free and offline (it starts a little later). ChatGPT voice: the live model hears and speaks over a call on your ChatGPT plan (no separate brain, hearing or key). None: it writes in Talk instead of speaking. It plays on the co-host's own mixer track.",
            ),
            chips,
        )];
        // what moves its mouth
        let mouth = self.cohost(cx)["mouth"].as_str().unwrap_or("data").to_string();
        let mouth_chips = crate::piair::view::chips(
            "cohost-mouth",
            MOUTHS.iter().map(|(id, name)| (name.to_string(), mouth == *id)).collect(),
            cx,
            |this, i, cx| this.set_cohost(json!({"mouth": MOUTHS[i].0}), cx),
        );
        let mouth_row = stacked(
            "Mouth",
            Some(
                "Voice data: mouth shapes timed to the words, from the voice service (ElevenLabs and Cartesia send them; with Gemini it follows the sound). Sound: from the voice's loudness alone. Face tracking: the avatar's camera moves the mouth (someone performing it), and the voice never does.",
            ),
            mouth_chips,
        );
        if vendor == "none" {
            body.push(mouth_row);
            return self.section("Voice", body, cx);
        }
        let service = keys::service_for_voice(&vendor);
        body.push(stacked(
            "Voice",
            Some("▶ plays a short sample on this computer, never on stream."),
            self.voice_picker(&vendor, &chosen, cx),
        ));
        if vendor != "system" {
            body.push(self.key_line(service, cx));
        }
        body.push(mouth_row);
        self.section("Voice", body, cx)
    }

    /// The voice picker, a sheet over the window (for the window to draw).
    pub fn sheet(&self) -> Entity<VoiceSheet> {
        self.sheet.clone()
    }

    /// The chosen voice: ▶ to hear it, Change to pick another in the voice sheet.
    fn voice_picker(&self, vendor: &str, chosen: &str, cx: &mut Context<Self>) -> AnyElement {
        let voices = self.host.voices(vendor);
        let (loading, playing) = self.host.preview_state();
        let preview_error = self.host.0.ai.lock().unwrap_or_else(|e| e.into_inner()).preview_error.clone();
        let current = match &voices {
            Voices::Ready(l) => l.iter().find(|v| v.id == chosen).cloned(),
            _ => None,
        };
        let play = current.clone().map(|v| {
            let (is_loading, is_playing) =
                (loading.as_deref() == Some(v.id.as_str()), playing.as_deref() == Some(v.id.as_str()));
            let vendor = vendor.to_string();
            Button::new("cohost-voice-play")
                .icon(ui::icon(if is_playing {
                    "square"
                } else if is_loading {
                    "loader"
                } else {
                    "play"
                }))
                .xsmall()
                .ghost()
                .tooltip(if is_playing { "Stop" } else { "Hear it (on this computer only)" })
                .on_click(cx.listener(move |this, _, _, cx| {
                    if is_playing {
                        this.host.stop_preview();
                    } else {
                        this.host.preview_voice(&vendor, v.clone());
                    }
                    cx.notify();
                }))
        });
        let tags = current.as_ref().filter(|v| !v.tags.is_empty()).map(|v| {
            div().flex().flex_wrap().gap_1().children(v.tags.iter().take(4).map(|t| {
                div()
                    .px_1p5()
                    .rounded(px(4.))
                    .border_1()
                    .border_color(tok::border_strong())
                    .text_size(px(10.))
                    .text_color(tok::text_secondary())
                    .child(t.clone())
            }))
        });
        let card = div()
            .flex()
            .items_center()
            .gap_2()
            .p_2()
            .rounded(px(8.))
            .bg(tok::bg_raised())
            .children(play)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .flex_1()
                    .min_w_0()
                    .child(div().text_size(px(13.)).font_weight(FontWeight::MEDIUM).truncate().child(
                        match (&voices, &current) {
                            (_, Some(v)) => v.name.clone(),
                            (Voices::Loading, _) => "Loading voices…".into(),
                            (Voices::Failed(_), _) => "Voices unavailable".into(),
                            _ if chosen.is_empty() => "No voice chosen".into(),
                            _ => chosen.to_string(),
                        },
                    ))
                    .children(tags),
            )
            .child(
                Button::new("cohost-voice-change")
                    .label(if current.is_some() { "Change" } else { "Choose" })
                    .xsmall()
                    .outline()
                    .on_click({
                        let vendor = vendor.to_string();
                        cx.listener(move |this, _, _, cx| {
                            this.sheet.update(cx, |s, cx| s.open(&vendor, cx));
                        })
                    }),
            );
        let problem = match (&voices, preview_error) {
            (Voices::Failed(e), _) => Some(e.clone()),
            (_, Some(e)) if !self.sheet.read(cx).is_open() => Some(e),
            _ => None,
        };
        div()
            .flex()
            .flex_col()
            .gap_1p5()
            .child(card)
            .children(problem.map(|e| div().text_size(px(11.)).text_color(tok::error()).child(e)))
            .into_any_element()
    }

    // ---------------------------------------------------------------- Persona, Behaviour

    fn persona(&self, cx: &mut Context<Self>) -> AnyElement {
        let ff = self.setting("/persona/familyFriendly", cx).as_bool().unwrap_or(true);
        self.section(
            "Persona",
            vec![
                stacked("Name", Some("Chat that says its name gets an answer first."), TextInput::new(&self.name).small().into_any_element()),
                stacked(
                    "Personality",
                    Some("How it talks and what it's like, in your words: its humour, what it knows about you and your stream, what to avoid."),
                    Textarea::new(&self.personality).into_any_element(),
                ),
                row(
                    "Family friendly",
                    Some("No swearing or adult topics; anything that slips through is cut before it's said."),
                    switch("cohost-ff", ff).on_click(cx.listener(move |this, _, _, cx| this.set(json!({"persona": {"familyFriendly": !ff}}), cx))).into_any_element(),
                ),
            ],
            cx,
        )
    }

    fn behaviour(&self, cx: &mut Context<Self>) -> AnyElement {
        let chattiness = self.setting("/behaviour/chattiness", cx).as_u64().unwrap_or(1) as usize;
        let flag = |pointer: &str, default: bool| self.setting(pointer, cx).as_bool().unwrap_or(default);
        let answer = flag("/behaviour/answerChat", true);
        let chatty = chips(
            "cohost-chatty",
            CHATTINESS.iter().enumerate().map(|(i, n)| (n.to_string(), i == chattiness)).collect(),
            cx,
            |this, i, cx| this.set(json!({"behaviour": {"chattiness": i}}), cx),
        );
        let toggle = |id: &'static str, key: &'static str, on: bool, cx: &mut Context<Self>| {
            switch(id, on)
                .on_click(cx.listener(move |this, _, _, cx| this.set(json!({"behaviour": {key: !on}}), cx)))
                .into_any_element()
        };
        self.section(
            "Behaviour",
            vec![
                stacked("Chattiness", Some("Quiet: only when spoken to. Normal: also picks a chat message, or something playing, now and then. Lively and Chatty: more often."), chatty),
                row("Answer chat", Some("Reads chat from every platform and answers some of it. Chat can never make it change Lightair or use the computer."), toggle("cohost-chat", "answerChat", answer, cx)),
            ],
            cx,
        )
    }

    fn hearing(&self, cx: &mut Context<Self>) -> AnyElement {
        let on = self.setting("/behaviour/stopWhenStreamerTalks", cx).as_bool().unwrap_or(true);
        let yield_ = switch("cohost-yield", on)
            .on_click(cx.listener(move |this, _, _, cx| this.set(json!({"behaviour": {"stopWhenStreamerTalks": !on}}), cx)))
            .into_any_element();
        let mut body = Vec::new();
        body.extend([
            stacked(
                "Hears",
                Some("Mixer tracks it listens to. Me: your own mic; only your words can make it act (use the computer, change Lightair). Guest: someone else talking with it: it answers them, but they can't make it act. Content: something playing (a video, a game): it follows along, may react now and then, and never takes it as someone talking to it."),
                self.hears_list(cx),
            ),
            stacked(
                "Hearing with",
                Some("What turns each kind of track into words. On this Mac: Apple's speech recognition, free and private, one language at a time. ElevenLabs Scribe v3 Live: any language, follows you switching languages mid-sentence, words as you say them (your ElevenLabs key, with Speech to Text). OpenRouter: any of its transcription models, after each sentence (your OpenRouter key). Cloud hearing is billed for the time a track is heard."),
                self.hearing_engines(cx),
            ),
            row("Stop when someone talks", Some("It goes quiet when a conversation track picks someone up."), yield_),
        ]);
        self.section("Hearing", body, cx)
    }

    /// The tracks it hears, each as conversation or content, and a way to add one.
    /// For conversation and for content: the engine and model that hear it, and its language.
    fn hearing_engines(&self, cx: &mut Context<Self>) -> AnyElement {
        let cohost = self.cohost(cx);
        let eleven = self.host.stt_models("elevenlabs").and_then(Result::ok).unwrap_or_default();
        let openrouter = self.host.stt_models("openrouter");
        let me = cx.entity().downgrade();
        let mut out = div().flex().flex_col().gap_1p5();
        for role in [super::Role::Conversation, super::Role::Content] {
            let key = role.key();
            let e = super::Engine::of(&cohost, role);
            let model_name = |list: &[(String, String)], id: &str| {
                list.iter().find(|m| m.0 == id).map(|m| m.1.clone()).unwrap_or_else(|| id.to_string())
            };
            let label = match e.kind.as_str() {
                "elevenlabs" => format!(
                    "ElevenLabs · {}",
                    model_name(&eleven, if e.model.is_empty() { "scribe_v3_live" } else { &e.model })
                        .split(" (")
                        .next()
                        .unwrap_or_default()
                ),
                "openrouter" => {
                    let list = openrouter.clone().and_then(Result::ok).unwrap_or_default();
                    format!(
                        "OpenRouter · {}",
                        if e.model.is_empty() { "choose a model".into() } else { model_name(&list, &e.model) }
                    )
                }
                _ => "On this Mac".to_string(),
            };
            let engine_menu = {
                let (me, eleven, openrouter, language) =
                    (me.clone(), eleven.clone(), openrouter.clone(), e.language.clone());
                Button::new(SharedString::from(format!("cohost-hearing-{key}"))).label(label).xsmall().outline().min_w_0().flex_shrink_1().dropdown_caret(true).dropdown_menu(
                    move |mut menu, _, _| {
                        let pick = |engine: &str, model: &str| {
                            let (me, engine, model, language) = (me.clone(), engine.to_string(), model.to_string(), language.clone());
                            move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                                if let Some(me) = me.upgrade() {
                                    me.update(cx, |this, cx| {
                                        this.set_cohost(
                                            json!({"hearing": {key: {"engine": engine, "model": model, "language": language}}}),
                                            cx,
                                        )
                                    });
                                }
                            }
                        };
                        menu = menu.item(PopupMenuItem::new("On this Mac (free, one language)").on_click(pick("apple", "")));
                        menu = menu.separator().item(PopupMenuItem::label("ElevenLabs"));
                        for (id, name) in &eleven {
                            menu = menu.item(PopupMenuItem::new(name.clone()).on_click(pick("elevenlabs", id)));
                        }
                        menu = menu.separator().item(PopupMenuItem::label("OpenRouter"));
                        match &openrouter {
                            None => menu = menu.item(PopupMenuItem::new("Loading models…").disabled(true)),
                            Some(Err(why)) => menu = menu.item(PopupMenuItem::new(why.clone()).disabled(true)),
                            Some(Ok(list)) => {
                                for (id, name) in list.iter().take(40) {
                                    menu = menu.item(PopupMenuItem::new(name.clone()).on_click(pick("openrouter", id)));
                                }
                            }
                        }
                        menu
                    },
                )
            };
            let language_menu = {
                let me = me.clone();
                let apple = e.kind == "apple";
                let any = if apple { "System language" } else { "Any language" };
                let current = LANGUAGES.iter().find(|l| l.0 == e.language).map_or(any, |l| l.1);
                Button::new(SharedString::from(format!("cohost-hearing-lang-{key}")))
                    .label(current)
                    .xsmall()
                    .ghost()
                    .dropdown_caret(true)
                    .dropdown_menu(move |mut menu, _, _| {
                        for &(code, name) in std::iter::once(&("", any)).chain(LANGUAGES.iter()) {
                            let me = me.clone();
                            menu = menu.item(PopupMenuItem::new(name).on_click(move |_, _, cx| {
                                if let Some(me) = me.upgrade() {
                                    me.update(cx, |this, cx| {
                                        this.set_cohost(json!({"hearing": {key: {"language": code}}}), cx)
                                    });
                                }
                            }));
                        }
                        menu
                    })
            };
            out = out.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .p_2()
                    .rounded(px(7.))
                    .bg(tok::bg_raised())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                ui::icon(if role == super::Role::Content { "monitor-play" } else { "mic" })
                                    .size(px(13.))
                                    .text_color(tok::text_secondary()),
                            )
                            .child(div().flex_1().text_size(px(12.)).child(if role == super::Role::Content {
                                "Content"
                            } else {
                                "Conversation"
                            })),
                    )
                    .child(div().flex().flex_wrap().items_center().gap_1().child(engine_menu).child(language_menu)),
            );
        }
        out.into_any_element()
    }

    fn hears_list(&self, cx: &mut Context<Self>) -> AnyElement {
        let w = self.studio.read(cx).workspace().clone();
        let cohost = self.cohost(cx);
        let hears = super::hearing(&w, &cohost);
        // as it'll be saved: [{track, role}]
        let saved: Vec<Value> = hears
            .iter()
            .map(|h| {
                let role = match h.role {
                    super::Role::Content => "content",
                    _ if h.streamer => "streamer",
                    _ => "conversation",
                };
                json!({"track": h.track.to_string(), "role": role})
            })
            .collect();
        let status = self.host.0.hear_status.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let running = self.active && self.host.running();
        let mut list = div().flex().flex_col().gap_1();
        for (i, h) in hears.iter().enumerate() {
            let content = h.role == super::Role::Content;
            // how listening to it is going (while the co-host is on)
            let line = status.get(&h.track).filter(|_| running).map(|st| {
                let colour = match st.level {
                    0 => tok::ok(),
                    1 => tok::warn(),
                    _ => tok::error(),
                };
                div()
                    .flex()
                    .items_start()
                    .gap_1p5()
                    .child(div().flex_none().mt(px(4.)).size(px(6.)).rounded_full().bg(colour))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(11.))
                            .text_color(if st.level == 2 { tok::error() } else { tok::text_secondary() })
                            .child(st.text.clone()),
                    )
            });
            let set_role = {
                let saved = saved.clone();
                move |this: &mut CohostView, role: &str, cx: &mut Context<CohostView>| {
                    let mut s = saved.clone();
                    s[i]["role"] = json!(role);
                    this.set_cohost(json!({"hears": s}), cx);
                }
            };
            let (to_me, to_conv, to_content) = (set_role.clone(), set_role.clone(), set_role);
            let me = !content && h.streamer;
            let guest = !content && !h.streamer;
            let remove = {
                let mut s = saved.clone();
                s.remove(i);
                s
            };
            let seg =
                |id: &'static str, label: &'static str, on: bool| seg((id, i), label, on).flex_1().justify_center();
            list = list.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .p_2()
                    .rounded(px(7.))
                    .bg(tok::bg_raised())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                ui::icon(if content { "monitor-play" } else { "mic" })
                                    .size(px(13.))
                                    .text_color(tok::text_secondary()),
                            )
                            .child(div().flex_1().min_w_0().truncate().text_size(px(12.)).child(h.name.clone()))
                            .child(
                                div()
                                    .id(("cohost-hears-remove", i))
                                    .cursor_pointer()
                                    .p_0p5()
                                    .child(ui::icon("x").size(px(12.)).text_color(tok::text_tertiary()))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.set_cohost(json!({"hears": remove.clone()}), cx)
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_0p5()
                            .p_0p5()
                            .rounded(px(6.))
                            .bg(tok::bg_panel())
                            // "Me": the streamer's own track, the only one whose words can make the
                            // co-host act; a guest can talk with it, nothing more
                            .child(seg("cohost-hears-me", "Me", me).when(!me, |d| {
                                d.on_click(cx.listener(move |this, _, _, cx| to_me(this, "streamer", cx)))
                            }))
                            .child(seg("cohost-hears-conv", "Guest", guest).when(!guest, |d| {
                                d.on_click(cx.listener(move |this, _, _, cx| to_conv(this, "conversation", cx)))
                            }))
                            .child(seg("cohost-hears-content", "Content", content).when(!content, |d| {
                                d.on_click(cx.listener(move |this, _, _, cx| to_content(this, "content", cx)))
                            })),
                    )
                    .children(line),
            );
        }
        // every mixer track but the co-hosts' own voices and those already heard
        let candidates: Vec<(String, String, bool)> = w
            .tracks
            .iter()
            .filter(|t| !hears.iter().any(|h| h.track == t.id))
            .filter_map(|t| {
                let s = w.sources.get(&t.source)?;
                if s.kind == lightair_host::piair_voice::KIND {
                    return None;
                }
                let talk = s.kind == lightair_model::kinds::MIC || s.kind == lightair_model::kinds::AUDIO_DEVICE;
                Some((t.id.to_string(), t.name.clone(), talk))
            })
            .collect();
        let me = cx.entity().downgrade();
        let add =
            Button::new("cohost-hears-add").label("Add a track").xsmall().outline().dropdown_caret(true).dropdown_menu(
                move |mut menu, _, _| {
                    for (id, name, talk) in &candidates {
                        let (me, id, saved) = (me.clone(), id.clone(), saved.clone());
                        // a mic starts as conversation, anything else as content
                        let role = if *talk { "conversation" } else { "content" };
                        menu = menu.item(PopupMenuItem::new(name.clone()).on_click(move |_, _, cx| {
                            if let Some(me) = me.upgrade() {
                                let mut s = saved.clone();
                                s.push(json!({"track": id, "role": role}));
                                me.update(cx, |this, cx| this.set_cohost(json!({"hears": s}), cx));
                            }
                        }));
                    }
                    menu
                },
            );
        if hears.is_empty() {
            list = list
                .child(div().text_size(px(12.)).text_color(tok::text_tertiary()).child("Nothing: it only reads chat."));
        }
        list.child(div().flex().child(add)).into_any_element()
    }
}

impl CohostView {
    /// The Inspector's card: what it uses, a question it's waiting on, and the window's button.
    fn card_view(&self, cx: &mut Context<Self>) -> AnyElement {
        let st = self.host.state();
        let question = st.question.as_ref().map(|q| q.text.clone());
        let provider = self.setting("/provider", cx).as_str().unwrap_or("").to_string();
        let provider_name = st
            .providers
            .as_array()
            .and_then(|a| a.iter().find(|p| p["id"] == provider.as_str()))
            .and_then(|p| p["name"].as_str())
            .map(str::to_string)
            .unwrap_or_else(|| provider.clone());
        drop(st);
        let vendor = self.setting("/voice/vendor", cx).as_str().unwrap_or("gemini").to_string();
        let voice_name = VENDORS.iter().find(|(id, _)| *id == vendor).map_or(vendor.clone(), |(_, n)| n.to_string());
        let model = self.setting("/model", cx).as_str().unwrap_or("").to_string();
        let brain = if provider_name.is_empty() {
            "Not chosen".to_string()
        } else if model.is_empty() || model == "default" {
            provider_name
        } else {
            format!("{provider_name} · {model}")
        };
        let name = self.setting("/persona/name", cx).as_str().unwrap_or("Pi").to_string();
        let workspace = self.studio.read(cx).workspace().clone();
        let hears = crate::piair::hearing(&workspace, &self.cohost(cx));
        let hears = if hears.is_empty() { "Nothing".to_string() } else { hears.iter().map(|h| h.name.clone()).collect::<Vec<_>>().join(", ") };
        let line = |label: &'static str, value: String| {
            div()
                .flex()
                .gap_2()
                .text_size(px(12.))
                .child(div().w(px(64.)).flex_none().text_color(tok::text_tertiary()).child(label))
                .child(div().flex_1().min_w_0().truncate().text_color(tok::text()).child(value))
        };
        let mut card = div().flex().flex_col().gap_1p5().pb_3().border_b_1().border_color(tok::border());
        if let Some(q) = question {
            card = card.child(
                self::card(tok::warn())
                    .mb_1()
                    .child(div().text_size(px(12.)).child(q))
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(Button::new("cohost-allow").label("Allow").small().primary().on_click(cx.listener(|this, _, _, cx| {
                                this.host.answer_question(true);
                                cx.notify();
                            })))
                            .child(Button::new("cohost-deny").label("Don't").small().outline().on_click(cx.listener(|this, _, _, cx| {
                                this.host.answer_question(false);
                                cx.notify();
                            }))),
                    ),
            );
        }
        card.child(line("Name", name))
            .child(line("Brain", brain))
            .child(line("Voice", voice_name))
            .child(line("Hears", hears))
            .child(
                div().pt_1p5().flex().gap_2().child(
                    Button::new("cohost-open-window")
                        .label("Co-host settings…")
                        .small()
                        .outline()
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(CohostEvent::OpenWindow(Page::Brain)))),
                ).child(
                    Button::new("cohost-open-talk")
                        .label("Talk")
                        .small()
                        .outline()
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(CohostEvent::OpenWindow(Page::Talk)))),
                ),
            )
            .into_any_element()
    }

    /// The co-host's window: a sheet over the main window, a page per area down the side.
    fn window_view(&self, cx: &mut Context<Self>) -> AnyElement {
        if !self.open {
            return div().into_any_element();
        }
        let page = self.page;
        // the chosen page's background slides to it (rows 30 px apart by 2, under 8 px of padding)
        let now = std::time::Instant::now();
        let chosen_y = 8.0 + 32.0 * PAGES.iter().position(|(p, ..)| *p == page).unwrap_or(0) as f32;
        let (pill_y, pill_moving) = {
            let mut e = NAV_PILL.with(|p| p.get()).unwrap_or(ui::motion::Eased::new(chosen_y));
            let y = e.toward(chosen_y, now);
            NAV_PILL.with(|p| p.set(Some(e)));
            (y, e.moving(now))
        };
        let mut nav = div()
            .relative()
            .flex()
            .flex_col()
            .gap_0p5()
            .w(px(176.))
            .flex_none()
            .p_2()
            .border_r_1()
            .border_color(tok::border())
            .child(
                div()
                    .absolute()
                    .left(px(8.))
                    .right(px(8.))
                    .top(px(pill_y))
                    .h(px(30.))
                    .rounded(px(6.))
                    .bg(tok::bg_selected()),
            )
            .child(div().absolute().child(ui::motion::ticking(pill_moving)));
        for (i, (p, label, icon)) in PAGES.iter().enumerate() {
            let (on, p) = (*p == page, *p);
            nav = nav.child(
                div()
                    .id(("cohost-page", i))
                    .flex()
                    .items_center()
                    .gap_2()
                    .h(px(30.))
                    .px_2()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .text_size(px(13.))
                    .when(on, |d| d.text_color(tok::text()))
                    .when(!on, |d| d.text_color(tok::text_secondary()).hover(|d| d.bg(tok::bg_raised())))
                    .child(ui::icon(icon).size(px(14.)))
                    .child(*label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.page = p;
                        this.scroll.set_offset(point(px(0.), px(0.)));
                        cx.notify();
                    })),
            );
        }
        let content = match page {
            Page::Talk => self.talk(cx),
            Page::Brain => self.brain(cx),
            Page::Voice => self.voice(cx),
            Page::Hearing => self.hearing(cx),
            Page::Persona => self.persona(cx),
            Page::Behaviour => self.behaviour(cx),
        };
        let title = PAGES.iter().find(|(p, ..)| *p == page).map_or("", |(_, l, _)| *l);
        let name = self.setting("/persona/name", cx).as_str().unwrap_or("Pi").to_string();
        div()
            .absolute()
            .inset_0()
            .flex()
            .justify_center()
            .items_center()
            .bg(tok::scrim())
            .occlude()
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| this.close(cx)))
            .child(
                div()
                    .id("cohost-window")
                    .flex()
                    .w(px(780.))
                    .h(px(600.))
                    .rounded(px(14.))
                    .overflow_hidden()
                    .bg(tok::bg_panel())
                    .border_1()
                    .border_color(tok::border_strong())
                    .shadow_lg()
                    .track_focus(&self.focus)
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                        if ev.keystroke.key == "escape" {
                            this.close(cx);
                        }
                    }))
                    .child(
                        nav.child(div().flex_1()).child(
                            div()
                                .px_2()
                                .pb_1()
                                .text_size(px(11.))
                                .text_color(tok::text_tertiary())
                                .child(format!("AI co-host · {name}")),
                        ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .px_5()
                                    .pt_4()
                                    .pb_3()
                                    .child(div().text_size(px(18.)).font_weight(FontWeight::SEMIBOLD).child(title))
                                    .child(
                                        Button::new("cohost-window-done")
                                            .label("Done")
                                            .small()
                                            .primary()
                                            .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
                                    ),
                            )
                            .child(
                                div()
                                    .id("cohost-window-content")
                                    .flex_1()
                                    .min_h_0()
                                    .scroll_y_with("cohost-window-content", &self.scroll)
                                    .px_5()
                                    .pb_5()
                                    .child(div().child(content)),
                            ),
                    ),
            )
            .into_any_element()
    }
}

impl Render for CohostView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        match self.mode {
            Mode::Card => self.card_view(cx),
            Mode::Window => self.window_view(cx),
        }
    }
}

/// How close another provider is to the chosen one, for offering its sign-in instead: the same
/// company's first (`github-copilot` for `github-…`).
fn related(chosen: &str, other: &str) -> u8 {
    let company = |id: &str| id.split('-').next().unwrap_or(id).to_string();
    u8::from(company(chosen) == company(other))
}

/// Deep-merges `patch` into `base` (objects merged key by key, anything else replaced).
fn merge(base: &mut Value, patch: &Value) {
    match (base, patch) {
        (Value::Object(b), Value::Object(p)) => {
            for (k, v) in p {
                merge(b.entry(k.clone()).or_insert(Value::Null), v);
            }
        }
        (b, p) => *b = p.clone(),
    }
}

fn tool_label(name: &str) -> String {
    match name {
        "computer_task" => "Using the computer".into(),
        "computer_screenshot" => "Looking at the screen".into(),
        "computer_click" => "Clicking".into(),
        "computer_type" => "Typing".into(),
        "computer_key" => "Pressing keys".into(),
        "computer_scroll" => "Scrolling".into(),
        "computer_move" => "Pointing".into(),
        "computer_zoom_to" => "Zooming in".into(),
        "remember" => "Remembering".into(),
        "recall" => "Recalling".into(),
        other => other.replace('_', " "),
    }
}

thread_local! {
    /// The co-host window's nav pill; forgotten when the window opens so it starts in place.
    static NAV_PILL: std::cell::Cell<Option<ui::motion::Eased>> = const { std::cell::Cell::new(None) };
}

/// One choice of a small segmented control.
fn seg(id: impl Into<ElementId>, label: &'static str, on: bool) -> Stateful<Div> {
    let id = id.into();
    let now = std::time::Instant::now();
    let e = ui::motion::remembered(&id, if on { 1.0 } else { 0.0 }, now);
    let lit = e.value(now);
    div()
        .id(id)
        .px_2()
        .h(px(20.))
        .flex()
        .items_center()
        .rounded(px(5.))
        .text_size(px(11.))
        .bg(tok::bg_selected().opacity(lit))
        .text_color(ui::motion::mix_color(tok::text_secondary(), tok::text(), lit))
        .when(!on, |d| d.cursor_pointer().hover(|d| d.bg(tok::bg_raised())))
        .child(label)
        .child(div().absolute().child(ui::motion::ticking(e.moving(now))))
}

fn card(color: Hsla) -> Div {
    div().p_3().rounded(px(8.)).border_1().border_color(color).bg(tok::bg_raised()).flex().flex_col().gap_2()
}

fn label(name: &str, detail: Option<&str>) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap_1()
        .child(div().text_size(px(12.)).text_color(tok::text_secondary()).child(name.to_string()))
        .children(detail.map(|d| ui::info(SharedString::from(format!("cohost-tip-{name}")), d.to_string())))
}

/// A setting as the Inspector shows one: its name (with an ⓘ) left, its control right.
fn row(name: &str, detail: Option<&str>, control: AnyElement) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap_2()
        .min_h(px(28.))
        .child(label(name, detail))
        .child(div().flex_1().min_w_0().flex().justify_end().child(control))
        .into_any_element()
}

/// A setting whose control takes the whole width, under its name (text, choices).
fn stacked(name: &str, detail: Option<&str>, control: AnyElement) -> AnyElement {
    div().flex().flex_col().gap_1p5().child(label(name, detail)).child(control).into_any_element()
}

fn status_line(colour: Hsla, text: String) -> AnyElement {
    div()
        .flex()
        .items_start()
        .gap_2()
        .child(div().flex_none().mt(px(5.)).size(px(7.)).rounded_full().bg(colour))
        .child(div().flex_1().min_w_0().text_size(px(12.)).text_color(tok::text_secondary()).child(text))
        .into_any_element()
}

/// The house switch (`ui::switch`).
pub(crate) fn switch(id: impl Into<ElementId>, on: bool) -> Stateful<Div> {
    crate::ui::switch(id, on)
}

fn chips(
    id: &'static str,
    options: Vec<(String, bool)>,
    cx: &mut Context<CohostView>,
    pick: impl Fn(&mut CohostView, usize, &mut Context<CohostView>) + Clone + 'static,
) -> AnyElement {
    let mut row = div().flex().gap_0p5().p_0p5().rounded(px(7.)).bg(tok::bg_panel());
    for (i, (label, on)) in options.into_iter().enumerate() {
        let pick = pick.clone();
        row = row.child(
            div()
                .id((id, i))
                .flex_1()
                .px_1()
                .h(px(22.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(5.))
                .text_size(px(11.))
                .when(on, |d| d.bg(tok::bg_selected()).text_color(tok::text()))
                .when(!on, |d| d.cursor_pointer().text_color(tok::text_secondary()).hover(|d| d.bg(tok::bg_raised())))
                .child(label)
                .when(!on, |d| d.on_click(cx.listener(move |this, _, _, cx| pick(this, i, cx)))),
        );
    }
    row.into_any_element()
}
