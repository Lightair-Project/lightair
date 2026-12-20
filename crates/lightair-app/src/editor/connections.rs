//! The Editor's connections to services (docs/plans/editor-connections.md): which ones have a
//! key (Settings › Connections, the keys PiAir keeps), the card that asks once per project
//! before any of the project's sound leaves the computer, and transcribing with a service
//! (ElevenLabs Scribe, Groq, OpenAI; `lightair_voice::transcribe`), its speakers named and
//! renamable in the Transcript panel.

use gpui_kit::component::Sizable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt, DropdownMenu, PopupMenuItem};
use gpui_kit::*;
use lightair_model::Id;
use lightair_render::sequence::Media;
use lightair_render::speech::{Speakers, Transcript, Word};
use lightair_voice::transcribe as stt;

use super::{Done, EditSession};
use crate::ui::{self, tok};

/// The services a key can be kept for that the Editor uses.
const SERVICES: &[&str] = &["elevenlabs", "groq", "openai", "cartesia"];

/// Something that sends the project's sound to a service, waiting for the person's yes.
pub(super) enum Ask {
    Transcribe { engine: String, media: Box<Media> },
    /// Dubbing the canvas's sound (editor/dubbing).
    Dub { languages: Vec<String>, clone_voices: bool },
    /// A word said again in the speaker's own voice (editor/fix_word).
    FixWord { clip: Id, media: Box<Media>, word: usize, text: String },
}

impl Ask {
    pub(super) fn service(&self) -> &str {
        match self {
            Ask::Transcribe { engine, .. } => engine,
            Ask::Dub { .. } => "elevenlabs",
            // (a voice of one's own is asked for on its own)
            Ask::FixWord { .. } => "elevenlabs-voice",
        }
    }
}

/// What a connection's thread says.
pub(super) enum Event {
    /// The services that have a key.
    Keys(Vec<String>),
    /// A medium transcribed by a service: its words and speakers, or why not.
    Heard(Id, Result<(Transcript, Option<Speakers>), String>),
    /// A medium dubbed into a language (its file), or why not; then the dub's end.
    Dubbed(Id, String, Result<std::path::PathBuf, String>),
    DubEnded,
    /// A word said again (editor/fix_word).
    Fixed(Result<Box<super::fix_word::Fixed>, String>),
}

#[derive(Default)]
pub(super) struct ConnUi {
    /// The services that have a key (read off the window's thread); `None`: not read yet.
    pub(super) keys: Option<Vec<String>>,
    asked_keys: bool,
    pub(super) asking: Option<Ask>,
    /// A speaker being renamed: its medium, its place, the field.
    pub(super) rename: Option<(Id, u8, Entity<InputState>)>,
    /// The Dub sheet and a dub running (editor/dubbing).
    pub(super) dub: super::dubbing::DubUi,
    /// A word being retyped (editor/fix_word).
    pub(super) fix: super::fix_word::FixUi,
    _subs: Vec<Subscription>,
}

/// A service's name.
pub(super) fn service_name(id: &str) -> &'static str {
    match id {
        "elevenlabs" => "ElevenLabs",
        "groq" => "Groq",
        "openai" => "OpenAI",
        "cartesia" => "Cartesia",
        _ => "this computer",
    }
}

/// A check run's stand-in for a service (the check driver with `LIGHTAIR_CHECK_SERVICES`, a
/// local server's address): every service's address there, with a stand-in key.
pub(super) fn check_base() -> Option<String> {
    if std::env::var("LIGHTAIR_OPEN").as_deref() != Ok("check-driver") {
        return None;
    }
    std::env::var("LIGHTAIR_CHECK_SERVICES").ok()
}

/// A service's key (a Keychain read: off the window's thread), or a check run's stand-in.
pub(super) fn key(service: &str) -> Option<String> {
    if check_base().is_some() {
        return Some("fake-key".into());
    }
    crate::piair::keys::get(service)
}

/// Where a service is (its own address, or a check run's stand-in).
pub(super) fn service_base(service: &str) -> String {
    if let Some(b) = check_base() {
        return format!("{b}/{service}");
    }
    match service {
        "elevenlabs" => lightair_voice::eleven::BASE.into(),
        other => engine_base(other),
    }
}

/// Where a transcribing engine is (its own address, or a check run's stand-in).
fn engine_base(engine: &str) -> String {
    if let Some(b) = check_base() {
        return format!("{b}/{engine}");
    }
    stt::ENGINES.iter().find(|e| e.0 == engine).map_or_else(String::new, |e| e.3.to_string())
}

impl EditSession {
    /// Who transcribes: "local" or a service's id.
    pub(super) fn transcribe_engine(&self) -> String {
        let e = crate::prefs::load_from(&crate::prefs::path()).editor.transcribe_with;
        if e.is_empty() { "local".into() } else { e }
    }

    /// For the check driver: who transcribes.
    pub fn check_engine(&mut self, e: &str, cx: &mut Context<Self>) {
        self.set_transcribe_engine(e, cx);
    }

    /// For the check driver: every sheet over the Editor closed.
    pub fn check_close_sheets(&mut self, cx: &mut Context<Self>) {
        self.conn.asking = None;
        self.conn.dub.open = false;
        self.vt.open = false;
        self.export_panel = None;
        cx.notify();
    }

    fn set_transcribe_engine(&mut self, e: &str, cx: &mut Context<Self>) {
        let mut prefs = crate::prefs::load_from(&crate::prefs::path());
        prefs.editor.transcribe_with = e.to_string();
        let _ = crate::prefs::save_to(&crate::prefs::path(), &prefs);
        cx.notify();
    }

    /// The services with a key, read once (off the window's thread).
    pub(super) fn want_keys(&mut self) {
        if self.conn.asked_keys {
            return;
        }
        self.conn.asked_keys = true;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let have = SERVICES.iter().filter(|s| key(s).is_some()).map(|s| s.to_string()).collect();
            let _ = tx.send(Done::Connect(Event::Keys(have)));
        });
    }

    /// Whether this project's sound may go to `service` (asked once per project).
    fn may_send(&self, service: &str) -> bool {
        let Some(p) = &self.project else { return false };
        let id = p.id.to_string();
        crate::prefs::load_from(&crate::prefs::path()).editor.sends.iter().any(|(pr, s)| *pr == id && s == service)
    }

    fn allow_send(&mut self, service: &str) {
        let Some(p) = &self.project else { return };
        let mut prefs = crate::prefs::load_from(&crate::prefs::path());
        let entry = (p.id.to_string(), service.to_string());
        if !prefs.editor.sends.contains(&entry) {
            prefs.editor.sends.push(entry);
            let _ = crate::prefs::save_to(&crate::prefs::path(), &prefs);
        }
    }

    /// Does `ask` now when the project's sound may go to its service, else asks first.
    pub(super) fn send_or_ask(&mut self, ask: Ask, cx: &mut Context<Self>) {
        if self.may_send(ask.service()) {
            self.run_ask(ask, cx);
        } else {
            self.conn.asking = Some(ask);
        }
        cx.notify();
    }

    fn run_ask(&mut self, ask: Ask, cx: &mut Context<Self>) {
        match ask {
            Ask::Transcribe { engine, media } => self.transcribe_with(&engine, &media, cx),
            Ask::Dub { languages, clone_voices } => self.run_dub(languages, clone_voices, cx),
            Ask::FixWord { clip, media, word, text } => self.run_fix(clip, *media, word, text, cx),
        }
    }

    /// Transcribes a medium's sound with a service, on a thread: its files mixed to 16 kHz mono,
    /// sent, the words and speakers back.
    fn transcribe_with(&mut self, engine: &str, media: &Media, cx: &mut Context<Self>) {
        if self.transcribing.is_some() {
            return;
        }
        let files = if media.audio.is_empty() { vec![media.path.clone()] } else { media.audio.clone() };
        let (id, tx, engine) = (media.id, self.tx.clone(), engine.to_string());
        self.transcribing = Some(id);
        self.note = Some(format!("Sending “{}” to {}…", media.name, service_name(&engine)).into());
        std::thread::spawn(move || {
            let r = (|| {
                let key = key(&engine).ok_or_else(|| format!("no {} key: add one in Settings › Connections", service_name(&engine)))?;
                let pcm = mono_16k(&files)?;
                let heard = stt::transcribe(&engine, &engine_base(&engine), &key, &pcm, &mut |_, _| {})?;
                Ok(transcript_of(&engine, heard))
            })();
            let _ = tx.send(Done::Connect(Event::Heard(id, r)));
        });
        cx.notify();
    }

    /// A connection's thread's news.
    pub(super) fn take_connect(&mut self, e: Event, cx: &mut Context<Self>) {
        match e {
            Event::Keys(k) => self.conn.keys = Some(k),
            Event::Dubbed(m, l, r) => self.take_dubbed(m, l, r, cx),
            Event::DubEnded => self.dub_ended(cx),
            Event::Fixed(r) => self.take_fixed(r, cx),
            Event::Heard(media, r) => {
                self.transcribing = None;
                match r {
                    Ok((t, speakers)) => {
                        let n = t.words.len();
                        self.change(
                            |s| {
                                if let Some(m) = s.media.iter_mut().find(|m| m.id == media) {
                                    m.transcript = Some(t);
                                    Speakers::set(m, speakers);
                                }
                            },
                            cx,
                        );
                        self.note = Some(format!("{n} words heard").into());
                    }
                    Err(e) => self.note = Some(format!("It couldn't be transcribed: {e}").into()),
                }
            }
        }
        cx.notify();
    }

    /// The Transcript panel's menu: who transcribes.
    pub(super) fn engine_menu(&mut self, cx: &mut Context<Self>) -> AnyElement {
        self.want_keys();
        let now = self.transcribe_engine();
        let label = if now == "local" { "On this computer" } else { stt::ENGINES.iter().find(|e| e.0 == now).map_or("On this computer", |e| e.1) };
        let me = cx.entity().downgrade();
        let have: Vec<String> = self.conn.keys.clone().unwrap_or_default();
        Button::new("ed-tr-engine")
            .label(label)
            .xsmall()
            .outline()
            .dropdown_caret(true)
            .tooltip("Who transcribes: this computer (offline), or a service that's more accurate and tells speakers apart")
            .dropdown_menu(move |mut menu, _, _| {
                let pick = |id: &'static str| {
                    let me = me.clone();
                    move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                        if let Some(me) = me.upgrade() {
                            me.update(cx, |this, cx| this.set_transcribe_engine(id, cx));
                        }
                        let _ = window;
                    }
                };
                menu = menu.item(PopupMenuItem::new("On this computer · Whisper").checked(now == "local").on_click(pick("local")));
                for (id, name, speakers, _) in stt::ENGINES {
                    let label = format!("{name}{}", if *speakers { " · speakers" } else { "" });
                    if have.iter().any(|h| h == id) || check_base().is_some() {
                        menu = menu.item(PopupMenuItem::new(label).checked(now == *id).on_click(pick(id)));
                    } else {
                        menu = menu.item(PopupMenuItem::new(format!("{name} · Connect…")).on_click(|_, window, cx| {
                            window.dispatch_action(Box::new(crate::shell::ConnectionsSettings), cx)
                        }));
                    }
                }
                menu
            })
            .into_any_element()
    }

    /// The card that asks before the project's sound goes to a service.
    pub(super) fn send_sheet(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let ask = self.conn.asking.as_ref()?;
        let service = service_name(ask.service());
        let (title, body) = match ask {
            Ask::Dub { languages, .. } => self.dub_consent(languages),
            Ask::FixWord { media, .. } => self.fix_consent(media),
            Ask::Transcribe { media, .. } => (
                format!("Send this project’s speech to {service}?"),
                format!(
                    "Only the sound of “{}” is sent, once, to be transcribed. The transcript comes back and stays in the project. Asked once per project.",
                    media.name
                ),
            ),
        };
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(hsla(0., 0., 0., 0.5))
                .occlude()
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| {
                    this.conn.asking = None;
                    cx.notify();
                }))
                .child(
                    div()
                        .id("ed-send-sheet")
                        .w(px(380.))
                        .flex()
                        .flex_col()
                        .gap_2()
                        .p_4()
                        .rounded(px(10.))
                        .bg(tok::bg_panel())
                        .border_1()
                        .border_color(tok::border_strong())
                        .shadow_lg()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(div().text_size(px(13.)).font_weight(FontWeight::SEMIBOLD).child(title))
                        .child(div().text_size(px(12.)).line_height(px(17.)).text_color(tok::text_secondary()).child(body))
                        .child(
                            div()
                                .flex()
                                .justify_end()
                                .gap_2()
                                .pt_1()
                                .child(Button::new("ed-send-cancel").label("Cancel").small().ghost().on_click(cx.listener(|this, _, _, cx| {
                                    this.conn.asking = None;
                                    cx.notify();
                                })))
                                .child(Button::new("ed-send-go").label("Send").small().primary().on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(ask) = this.conn.asking.take() {
                                        this.allow_send(ask.service());
                                        this.run_ask(ask, cx);
                                    }
                                    cx.notify();
                                }))),
                        ),
                )
                .into_any_element(),
        )
    }

    /// A speaker's chip in the Transcript panel: its name (click to rename), or its field.
    pub(super) fn speaker_chip(&self, media: Id, speaker: u8, name: &str, key: usize, cx: &mut Context<Self>) -> AnyElement {
        if let Some((m, s, input)) = &self.conn.rename
            && *m == media
            && *s == speaker
        {
            return div().w(px(140.)).child(Input::new(input).xsmall()).into_any_element();
        }
        // a colour per speaker, from the design's two
        let bg = [rgb(0x3A2F55), rgb(0x24443A), rgb(0x4A3A24), rgb(0x2A3D52)][speaker as usize % 4];
        let me = self.medium(media).and_then(Speakers::of).is_some_and(|s| s.me.contains(&speaker));
        let weak = cx.entity().downgrade();
        div()
            .id(("ed-tr-speaker", key))
            .flex_none()
            .px_2()
            .py_0p5()
            .rounded(px(5.))
            .bg(bg)
            .text_size(px(11.))
            .text_color(tok::text())
            .cursor_pointer()
            .tooltip(ui::tip("Click to rename; right-click to mark the speaker as you (only your own voice can say a changed word)"))
            .child(if me { format!("{name} · you") } else { name.to_string() })
            .on_click(cx.listener(move |this, _, window, cx| this.start_speaker_rename(media, speaker, window, cx)))
            .context_menu(move |menu, _, _| {
                let (a, b) = (weak.clone(), weak.clone());
                menu.item(PopupMenuItem::new("This is me").checked(me).on_click(move |_, _, cx| {
                    let _ = a.update(cx, |this, cx| this.set_me(media, speaker, !me, cx));
                }))
                .item(PopupMenuItem::new("Rename…").on_click(move |_, window, cx| {
                    let _ = b.update(cx, |this, cx| this.start_speaker_rename(media, speaker, window, cx));
                }))
            })
            .into_any_element()
    }

    /// A speaker's new name (empty: kept as it was).
    pub(super) fn rename_speaker(&mut self, media: Id, speaker: u8, name: String, cx: &mut Context<Self>) {
        if !name.is_empty() {
            self.change(
                |s| {
                    if let Some(m) = s.media.iter_mut().find(|m| m.id == media)
                        && let Some(mut sp) = Speakers::of(m)
                        && let Some(n) = sp.names.get_mut(speaker as usize)
                    {
                        *n = name;
                        Speakers::set(m, Some(sp));
                    }
                },
                cx,
            );
        }
        cx.notify();
    }

    /// For the check driver: `rename <n> <name>` renames speaker n of the first medium with
    /// speakers (as its chip's field does); `connect` is the Connect… entry (Settings ›
    /// Connections).
    pub fn check_speaker(&mut self, what: &str, window: &mut Window, cx: &mut Context<Self>) {
        let parts: Vec<&str> = what.splitn(3, ' ').collect();
        match parts.as_slice() {
            ["rename", n, name] => {
                let media = self.project.as_ref().and_then(|p| p.media.iter().find(|m| Speakers::of(m).is_some()).map(|m| m.id));
                if let (Some(m), Ok(n)) = (media, n.parse()) {
                    self.rename_speaker(m, n, name.to_string(), cx);
                }
            }
            ["connect"] => window.dispatch_action(Box::new(crate::shell::ConnectionsSettings), cx),
            _ => {}
        }
    }

    fn start_speaker_rename(&mut self, media: Id, speaker: u8, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.medium(media).and_then(Speakers::of).and_then(|s| s.names.get(speaker as usize).cloned()).unwrap_or_default();
        let input = cx.new(|cx| InputState::new(window, cx));
        input.update(cx, |s, cx| {
            s.set_value(name, window, cx);
            s.focus(window, cx);
        });
        let sub = cx.subscribe_in(&input, window, move |this, input, ev: &InputEvent, _, cx| {
            if matches!(ev, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                let name = input.read(cx).value().trim().to_string();
                this.conn.rename = None;
                this.rename_speaker(media, speaker, name, cx);
            }
        });
        self.conn._subs = vec![sub];
        self.conn.rename = Some((media, speaker, input));
        cx.notify();
    }
}

/// `files` decoded and mixed to 16 kHz mono 16-bit.
pub(super) fn mono_16k(files: &[std::path::PathBuf]) -> Result<Vec<i16>, String> {
    mono_at(files, stt::RATE)
}

/// `files` decoded and mixed to mono 16-bit at `rate`.
pub(super) fn mono_at(files: &[std::path::PathBuf], rate: u32) -> Result<Vec<i16>, String> {
    let mut mix: Vec<f32> = Vec::new();
    for f in files {
        let s = lightair_render::sound::decode_track(f, None, rate, 1).map_err(|e| e.to_string())?;
        if mix.len() < s.len() {
            mix.resize(s.len(), 0.0);
        }
        for (a, b) in mix.iter_mut().zip(s) {
            *a += b;
        }
    }
    Ok(mix.into_iter().map(|v| (v.clamp(-1.0, 1.0) * 32767.0) as i16).collect())
}

/// What a service heard, as the project keeps it: the transcript, and its speakers (named
/// "Speaker 1"… in the order they first speak) when the service told them apart.
fn transcript_of(engine: &str, h: stt::Heards) -> (Transcript, Option<Speakers>) {
    let mut names: Vec<String> = Vec::new();
    let mut ids: Vec<String> = Vec::new();
    let mut of_word = Vec::new();
    for w in &h.words {
        if let Some(s) = &w.speaker {
            let i = ids.iter().position(|x| x == s).unwrap_or_else(|| {
                ids.push(s.clone());
                names.push(format!("Speaker {}", ids.len()));
                ids.len() - 1
            });
            of_word.push(i as u8);
        } else {
            of_word.push(0);
        }
    }
    let words = h.words.into_iter().map(|w| Word { start_ms: w.start_ms, end_ms: w.end_ms, text: w.text }).collect();
    let speakers = (!ids.is_empty()).then(|| Speakers { by: engine.to_string(), names, of_word, me: Vec::new() });
    (Transcript { language: h.language, words }, speakers)
}
