//! Dubbing (docs/plans/editor-connections.md, 4): Clip › Dub… picks languages; once the
//! project's sound may go to ElevenLabs (asked once, with how much will be sent), each medium
//! with sound on the canvas is dubbed into each language (`lightair_voice::eleven::dub`) and kept
//! with it (`lightair_render::dub`). The canvas plays one language at a time (the menu beside the
//! canvas tabs; `Sequence::language`), its clips playing their own stretch of the dub, so a
//! language follows every edit; Export makes one file per language. Words changed after a dub
//! mark that language out of date (Dub again).

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui_kit::component::{Disableable, Sizable};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use lightair_model::Id;
use lightair_render::dub::{Dub, Dubs, words_of};
use lightair_render::sequence::{Media, MediaKind};
use lightair_voice::eleven;

use super::connections::{Ask, Event};
use super::{Done, EditSession};
use crate::ui::{self, tok};

/// The Dub sheet and a dub running.
#[derive(Default)]
pub(super) struct DubUi {
    pub(super) open: bool,
    /// The languages ticked.
    picked: Vec<String>,
    /// Each speaker keeps their own voice in the new language (else a stock voice).
    plain_voices: bool,
    /// Running: (done, of), and its stop.
    pub(super) running: Option<(usize, usize, Arc<AtomicBool>)>,
}

/// A dub's sound, by its bytes: the file name's extension.
fn ext_of(bytes: &[u8]) -> &'static str {
    match bytes {
        [b'R', b'I', b'F', b'F', ..] => "wav",
        [_, _, _, _, b'f', b't', b'y', b'p', ..] => "m4a",
        _ => "mp3",
    }
}

fn clock(ms: u64) -> String {
    let s = ms / 1000;
    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) } else { format!("{}:{:02}", s / 60, s % 60) }
}

impl EditSession {
    /// The media with sound on the canvas (each once).
    fn dub_media(&self) -> Vec<Media> {
        let Some(seq) = self.seq() else { return Vec::new() };
        let mut out: Vec<Media> = Vec::new();
        for c in seq.tracks.iter().flat_map(|t| t.clips.iter()) {
            if out.iter().any(|m| m.id == c.media) {
                continue;
            }
            if let Some(m) = self.medium(c.media)
                && (m.kind == MediaKind::Audio || (m.kind == MediaKind::Video && !m.audio.is_empty()))
            {
                out.push(m.clone());
            }
        }
        out
    }

    /// The languages the canvas's media are dubbed into.
    pub(super) fn dub_languages(&self) -> Vec<String> {
        lightair_render::dub::languages(self.dub_media().iter())
    }

    pub(super) fn open_dub(&mut self, cx: &mut Context<Self>) {
        if self.dub_media().is_empty() {
            self.note = Some("Put something with sound on the timeline first.".into());
        } else {
            self.conn.dub.open = true;
            if self.conn.dub.picked.is_empty() {
                self.conn.dub.picked = self.dub_languages();
            }
        }
        cx.notify();
    }

    /// The Dub button: asked first (the consent card names how much sound goes), then run.
    fn start_dub(&mut self, cx: &mut Context<Self>) {
        if self.conn.dub.picked.is_empty() || self.conn.dub.running.is_some() {
            return;
        }
        self.conn.dub.open = false;
        let ask = Ask::Dub { languages: self.conn.dub.picked.clone(), clone_voices: !self.conn.dub.plain_voices };
        self.send_or_ask(ask, cx);
    }

    /// Dubs every medium with sound into each language, one after another, on a thread.
    pub(super) fn run_dub(&mut self, languages: Vec<String>, clone_voices: bool, cx: &mut Context<Self>) {
        let media = self.dub_media();
        let folder = self.studio.read(cx).recording_folder();
        let jobs: Vec<(Media, String)> = media.iter().flat_map(|m| languages.iter().map(move |l| (m.clone(), l.clone()))).collect();
        let stop = Arc::new(AtomicBool::new(false));
        self.conn.dub.running = Some((0, jobs.len(), stop.clone()));
        self.note = Some(format!("Dubbing into {}…", languages.iter().map(|l| eleven::language_name(l)).collect::<Vec<_>>().join(", ")).into());
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let Some(key) = super::connections::key("elevenlabs") else {
                let _ = tx.send(Done::Connect(Event::Dubbed(Id::nil(), String::new(), Err("no ElevenLabs key: add one in Settings › Connections".into()))));
                return;
            };
            let base = super::connections::service_base("elevenlabs");
            for (m, lang) in jobs {
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                let r = (|| {
                    let files = if m.audio.is_empty() { vec![m.path.clone()] } else { m.audio.clone() };
                    let pcm = super::connections::mono_at(&files, 24_000)?;
                    let wav = lightair_voice::write_wav(&pcm, 24_000);
                    let mut name = m.name.clone();
                    if !clone_voices {
                        name.push_str(" (stock voices)");
                    }
                    let go_on = || !stop.load(Ordering::Relaxed);
                    let bytes = eleven::dub(&base, &key, &wav, (&name, &lang), (std::time::Duration::from_secs(5), std::time::Duration::from_secs(3 * 3600)), &go_on)?;
                    std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
                    let stem = lightair_model::file_safe(&format!("{} · {}", m.name, eleven::language_name(&lang)));
                    let path: PathBuf = folder.join(format!("{stem}.{}", ext_of(&bytes)));
                    std::fs::write(&path, bytes).map_err(|e| e.to_string())?;
                    Ok(path)
                })();
                let failed = r.is_err();
                let _ = tx.send(Done::Connect(Event::Dubbed(m.id, lang, r)));
                if failed {
                    break;
                }
            }
            let _ = tx.send(Done::Connect(Event::DubEnded));
        });
        cx.notify();
    }

    /// One medium dubbed into one language: kept with it.
    pub(super) fn take_dubbed(&mut self, media: Id, lang: String, r: Result<PathBuf, String>, cx: &mut Context<Self>) {
        match r {
            Ok(file) => {
                self.change(
                    |s| {
                        if let Some(m) = s.media.iter_mut().find(|m| m.id == media) {
                            let mut d = Dubs::of(m);
                            d.languages.insert(lang.clone(), Dub { file, words: words_of(m) });
                            Dubs::set(m, d);
                        }
                    },
                    cx,
                );
                if let Some(run) = &mut self.conn.dub.running {
                    run.0 += 1;
                    self.note = Some(format!("Dubbed {} of {}", run.0, run.1).into());
                }
            }
            Err(e) => {
                self.conn.dub.running = None;
                self.note = Some(format!("The dub stopped: {e}").into());
            }
        }
        cx.notify();
    }

    pub(super) fn dub_ended(&mut self, cx: &mut Context<Self>) {
        if let Some((done, of, _)) = self.conn.dub.running.take() {
            self.note = Some(if done == of { "Dubbed. Pick a language beside the canvas tabs.".into() } else { format!("Dubbed {done} of {of}").into() });
        }
        cx.notify();
    }

    /// How much sound a dub sends: the media's lengths, once per language.
    fn dub_length(&self) -> u64 {
        self.dub_media().iter().map(|m| m.duration_ms).sum::<u64>() * self.conn.dub.picked.len().max(1) as u64
    }

    /// The consent card's words for a dub.
    pub(super) fn dub_consent(&self, languages: &[String]) -> (String, String) {
        let names: Vec<&str> = languages.iter().map(|l| eleven::language_name(l)).collect();
        let len: u64 = self.dub_media().iter().map(|m| m.duration_ms).sum();
        (
            "Send this project’s sound to ElevenLabs to dub it?".into(),
            format!(
                "{} of sound is sent, once per language ({}), to be dubbed; it uses your ElevenLabs credits. The dubs come back and stay in the project. Asked once per project.",
                clock(len),
                names.join(", ")
            ),
        )
    }

    /// The Dub sheet.
    pub(super) fn dub_sheet(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.conn.dub.open {
            return None;
        }
        let have = self.dub_languages();
        let media = self.dub_media();
        let mut list = div().flex().flex_wrap().gap_x_4().gap_y_1();
        for (code, name) in eleven::DUB_LANGUAGES {
            let on = self.conn.dub.picked.iter().any(|l| l == code);
            let state = if have.iter().any(|l| l == code) {
                if media.iter().any(|m| Dubs::out_of_date(m, code)) { Some(("Out of date", tok::warn())) } else { Some(("Dubbed", tok::ok())) }
            } else {
                None
            };
            let code = code.to_string();
            list = list.child(
                div()
                    .id(SharedString::from(format!("ed-dub-{code}")))
                    .w(px(180.))
                    .flex()
                    .items_center()
                    .gap_2()
                    .py_0p5()
                    .cursor_pointer()
                    .child(
                        div()
                            .size(px(15.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(4.))
                            .border_1()
                            .border_color(if on { tok::live() } else { tok::border_strong() })
                            .bg(if on { tok::live() } else { tok::bg_app() })
                            .when(on, |d| d.child(ui::icon("check").size(px(11.)).text_color(gpui_kit::white()))),
                    )
                    .child(div().text_size(px(12.)).child(name.to_string()))
                    .children(state.map(|(t, c)| div().text_size(px(10.5)).text_color(c).child(t)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(i) = this.conn.dub.picked.iter().position(|l| *l == code) {
                            this.conn.dub.picked.remove(i);
                        } else {
                            this.conn.dub.picked.push(code.clone());
                        }
                        cx.notify();
                    })),
            );
        }
        let n = self.conn.dub.picked.len();
        let keep = !self.conn.dub.plain_voices;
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
                    this.conn.dub.open = false;
                    cx.notify();
                }))
                .child(
                    div()
                        .id("ed-dub-sheet")
                        .w(px(440.))
                        .flex()
                        .flex_col()
                        .rounded(px(10.))
                        .bg(tok::bg_panel())
                        .border_1()
                        .border_color(tok::border_strong())
                        .shadow_lg()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .h(px(40.))
                                .px_4()
                                .border_b_1()
                                .border_color(tok::border())
                                .child(div().flex_1().text_size(px(13.)).font_weight(FontWeight::SEMIBOLD).child("Dub"))
                                .child(ui::icon_button("ed-dub-x", "x", tok::text_tertiary()).on_click(cx.listener(|this, _, _, cx| {
                                    this.conn.dub.open = false;
                                    cx.notify();
                                }))),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_2()
                                .p_4()
                                .child(div().text_size(px(10.5)).font_weight(FontWeight::SEMIBOLD).text_color(tok::text_tertiary()).child("LANGUAGES"))
                                .child(list)
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .pt_1()
                                        .child(ui::switch_small("ed-dub-voices", keep).on_click(cx.listener(move |this, _, _, cx| {
                                            this.conn.dub.plain_voices = keep;
                                            cx.notify();
                                        })))
                                        .child(div().text_size(px(12.)).child("Keep each speaker’s voice")),
                                )
                                .child(div().text_size(px(11.5)).line_height(px(16.)).text_color(tok::text_tertiary()).child(format!(
                                    "The music and the room stay as they are; only the speech is replaced. Sends {} to ElevenLabs; the consent card shows first.",
                                    clock(self.dub_length())
                                )))
                                .child(
                                    div()
                                        .flex()
                                        .justify_end()
                                        .gap_2()
                                        .pt_1()
                                        .child(Button::new("ed-dub-cancel").label("Cancel").small().ghost().on_click(cx.listener(|this, _, _, cx| {
                                            this.conn.dub.open = false;
                                            cx.notify();
                                        })))
                                        .child(
                                            Button::new("ed-dub-go")
                                                .label(match n {
                                                    0 => "Dub".to_string(),
                                                    1 => "Dub 1 language".to_string(),
                                                    n => format!("Dub {n} languages"),
                                                })
                                                .small()
                                                .primary()
                                                .disabled(n == 0)
                                                .on_click(cx.listener(|this, _, _, cx| this.start_dub(cx))),
                                        ),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }

    /// Beside the canvas tabs: the language the canvas plays (when it's dubbed).
    pub(super) fn language_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let langs = self.dub_languages();
        if langs.is_empty() {
            return None;
        }
        let now = self.seq().and_then(|s| s.language.clone());
        let label = now.as_deref().map_or("Original", eleven::language_name).to_string();
        let me = cx.entity().downgrade();
        Some(
            Button::new("ed-language")
                .label(label)
                .icon(ui::icon("languages"))
                .xsmall()
                .ghost()
                .dropdown_caret(true)
                .tooltip("The language the canvas plays and exports")
                .dropdown_menu(move |mut menu, _, _| {
                    let set = |l: Option<String>| {
                        let me = me.clone();
                        move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                            if let Some(me) = me.upgrade() {
                                let l = l.clone();
                                me.update(cx, |this, cx| this.change(|s| s.language = l, cx));
                            }
                        }
                    };
                    menu = menu.item(PopupMenuItem::new("Original").checked(now.is_none()).on_click(set(None)));
                    for l in &langs {
                        menu = menu.item(PopupMenuItem::new(eleven::language_name(l).to_string()).checked(now.as_deref() == Some(l.as_str())).on_click(set(Some(l.clone()))));
                    }
                    menu
                })
                .into_any_element(),
        )
    }

    /// For the check driver: the Dub sheet open with `langs` ticked; `go` dubs (asked first).
    pub fn check_dub(&mut self, what: &str, cx: &mut Context<Self>) {
        let (cmd, rest) = what.split_once(' ').unwrap_or((what, ""));
        match cmd {
            "open" => {
                self.open_dub(cx);
                self.conn.dub.picked = rest.split_whitespace().map(String::from).collect();
            }
            "go" => self.start_dub(cx),
            "language" => {
                let l = Some(rest.trim().to_string()).filter(|l| !l.is_empty() && l != "original");
                self.change(|s| s.language = l, cx);
            }
            _ => {}
        }
        cx.notify();
    }
}
