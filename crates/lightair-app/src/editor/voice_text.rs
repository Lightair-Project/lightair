//! The Voice-over sheet (docs/plans/editor-connections.md, 3): record from the playhead (as
//! the timeline bar's microphone did), or make it from text in one of the voices of Settings ›
//! Voices (the system's, Cartesia, ElevenLabs, Gemini: `lightair_voice`), listen to it, and add
//! it at the playhead on a free sound track. The made clip's medium remembers its words and
//! voice (`Media::extra["voice_text"]`), so with it picked the sheet opens on them and makes it
//! again in its place.

use std::hash::{Hash, Hasher};
use std::path::PathBuf;

use gpui_kit::component::Sizable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Textarea, TextareaState};
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use lightair_model::Id;
use lightair_render::sequence::Media;
use serde_json::json;

use super::{Done, EditSession, Part, Put};
use crate::ui::{self, tok};

const KEY: &str = "voice_text";

/// What's made from text, then: listened to, added at a time, or put in place of a medium.
#[derive(Clone, Copy)]
pub(super) enum Then {
    Listen,
    Add(u64),
    Replace(Id),
}

/// What making a voice-over says.
pub(super) enum Event {
    /// Made (its cache key and file), or why not.
    Made(u64, Result<PathBuf, String>, Then),
}

#[derive(Default)]
pub(super) struct VoiceUi {
    pub(super) open: bool,
    from_text: bool,
    script: Option<Entity<TextareaState>>,
    /// The voice profile (its id) and the speed.
    profile: Option<String>,
    speed: Option<f32>,
    /// The last made: its key and file (Listen then Add places that same take).
    made: Option<(u64, PathBuf)>,
    making: bool,
    error: Option<String>,
}

/// The words, voice and speed a made voice-over came from.
fn made_from(m: &Media) -> Option<(String, String, f32)> {
    let v = m.extra.get(KEY)?;
    Some((v["text"].as_str()?.to_string(), v["voice"].as_str()?.to_string(), v["speed"].as_f64().unwrap_or(1.0) as f32))
}

fn key_of(text: &str, profile: &str, speed: f32) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (text, profile, (speed * 100.0).round() as i32).hash(&mut h);
    h.finish()
}

impl EditSession {
    /// The microphone's sheet: open (recording: it stops and places the take, as before).
    pub(super) fn open_voice_sheet(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.recorder.is_some() {
            self.voice_over(cx);
            return;
        }
        if self.vt.script.is_none() {
            self.vt.script = Some(cx.new(|cx| TextareaState::new(window, cx).auto_grow(4, 8).placeholder("What it says")));
        }
        // a made voice-over picked: its words and voice, to make again
        if let Some((text, voice, speed)) = self.picked_voice_text() {
            self.vt.from_text = true;
            self.vt.profile = Some(voice);
            self.vt.speed = Some(speed);
            if let Some(s) = self.vt.script.clone() {
                s.update(cx, |s, cx| s.set_value(text, window, cx));
            }
        }
        self.vt.open = true;
        self.vt.error = None;
        cx.notify();
    }

    /// The picked clip's medium, when it's a voice-over made from text: its words, voice, speed.
    fn picked_voice_text(&self) -> Option<(String, String, f32)> {
        let clip = self.selected.and_then(|c| self.seq().and_then(|s| s.clip(c)).cloned())?;
        made_from(self.medium(clip.media)?)
    }

    fn picked_voice_media(&self) -> Option<Id> {
        let clip = self.selected.and_then(|c| self.seq().and_then(|s| s.clip(c)).cloned())?;
        self.medium(clip.media).filter(|m| made_from(m).is_some()).map(|m| m.id)
    }

    /// Makes the script into speech (once for the same words, voice and speed), then `then`.
    fn make_voice(&mut self, then: Then, cx: &mut Context<Self>) {
        let text = self.vt.script.as_ref().map(|s| s.read(cx).value().trim().to_string()).unwrap_or_default();
        if text.is_empty() {
            self.vt.error = Some("Type what it says first.".into());
            cx.notify();
            return;
        }
        let profile = self.vt.profile.clone().unwrap_or_else(|| "system".into());
        let speed = self.vt.speed.unwrap_or(1.0);
        let key = key_of(&text, &profile, speed);
        if let Some((k, file)) = self.vt.made.clone()
            && k == key
            && file.is_file()
        {
            self.take_voice(Event::Made(key, Ok(file), then), cx);
            return;
        }
        let folder = self.studio.read(cx).recording_folder();
        let tx = self.tx.clone();
        self.vt.making = true;
        self.vt.error = None;
        std::thread::spawn(move || {
            let r = speak(&text, &profile, speed, &folder);
            let _ = tx.send(Done::Voice(Event::Made(key, r, then)));
        });
        cx.notify();
    }

    /// A voice-over made: listened to, added, or put in place of the one it was made from.
    pub(super) fn take_voice(&mut self, e: Event, cx: &mut Context<Self>) {
        let Event::Made(key, r, then) = e;
        self.vt.making = false;
        let file = match r {
            Ok(f) => f,
            Err(e) => {
                self.vt.error = Some(e);
                cx.notify();
                return;
            }
        };
        self.vt.made = Some((key, file.clone()));
        let text = self.vt.script.as_ref().map(|s| s.read(cx).value().trim().to_string()).unwrap_or_default();
        let from = json!({"text": text, "voice": self.vt.profile.clone().unwrap_or_else(|| "system".into()), "speed": self.vt.speed.unwrap_or(1.0)});
        // named ✦ and its words: the clip says it was made from text
        let words: String = text.chars().take(48).collect();
        let name = format!("✦ {words}{}", if text.chars().count() > 48 { "…" } else { "" });
        match then {
            Then::Listen => {
                // (a check run says what it would play rather than playing it aloud)
                if std::env::var("LIGHTAIR_OPEN").as_deref() == Ok("check-driver") {
                    tracing::info!(file = %file.display(), "voice-over listen");
                } else {
                    crate::piair::voices::play(&file);
                }
            }
            Then::Add(at) => {
                let tx = self.tx.clone();
                std::thread::spawn(move || {
                    if let Ok(mut m) = Media::from_file(&file) {
                        m.name = name;
                        m.extra.insert(KEY.into(), from);
                        let _ = tx.send(Done::Media(vec![Part::of(m)], Put::At(at), None));
                    }
                });
                self.vt.open = false;
                self.note = Some("Voice-over added at the playhead.".into());
            }
            Then::Replace(media) => {
                let Ok(made) = Media::from_file(&file) else { return };
                let len = made.duration_ms;
                self.change(
                    |s| {
                        if let Some(m) = s.media.iter_mut().find(|m| m.id == media) {
                            m.path = made.path.clone();
                            m.audio = made.audio.clone();
                            m.duration_ms = len;
                            m.name = name;
                            m.extra.insert(KEY.into(), from);
                        }
                        // its clips play the new words whole
                        for t in s.tracks.iter_mut() {
                            for c in t.clips.iter_mut().filter(|c| c.media == media) {
                                c.in_ms = 0;
                                c.out_ms = len;
                            }
                        }
                    },
                    cx,
                );
                self.vt.open = false;
                self.note = Some("Voice-over made again.".into());
            }
        }
        cx.notify();
    }

    /// The Voice-over sheet.
    pub(super) fn voice_sheet(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.vt.open {
            return None;
        }
        let from_text = self.vt.from_text;
        let tabs = self.segmented("ed-vo-tab".into(), &[("Record", false), ("From text", true)], from_text, |this, v, cx| {
            this.vt.from_text = v;
            cx.notify();
        }, cx);
        let row = |name: &'static str, control: AnyElement| {
            div()
                .flex()
                .items_center()
                .gap_3()
                .min_h(px(30.))
                .child(div().flex_none().w(px(64.)).text_size(px(12.)).text_color(tok::text_secondary()).child(name))
                .child(div().flex().flex_1().min_w_0().child(control))
        };
        let mut body = div().flex().flex_col().gap_2().p_4().child(tabs);
        if !from_text {
            body = body
                .child(div().text_size(px(12.)).text_color(tok::text_secondary()).child("Records your microphone from the playhead while the canvas plays (its sound off). Click the microphone again to stop."))
                .child(div().flex().justify_end().child(Button::new("ed-vo-rec").label("Record from the playhead").icon(ui::icon("mic")).small().primary().on_click(cx.listener(|this, _, _, cx| {
                    this.vt.open = false;
                    this.voice_over(cx);
                }))));
        } else {
            let profiles = crate::voice::profiles();
            let chosen = self.vt.profile.clone().unwrap_or_else(|| "system".into());
            let label = profiles
                .iter()
                .find(|p| p.id == chosen)
                .map_or("System voice".to_string(), |p| if p.vendor == lightair_voice::Vendor::System { p.name.clone() } else { format!("{} · {}", p.name, p.vendor.name()) });
            let me = cx.entity().downgrade();
            let voices = Button::new("ed-vo-voice")
                .label(label)
                .small()
                .outline()
                .w_full()
                .dropdown_caret(true)
                .dropdown_menu(move |mut menu, _, _| {
                    for p in &profiles {
                        let (id, me) = (p.id.clone(), me.clone());
                        let name = if p.vendor == lightair_voice::Vendor::System { p.name.clone() } else { format!("{} · {}", p.name, p.vendor.name()) };
                        menu = menu.item(PopupMenuItem::new(name).checked(p.id == chosen).on_click(move |_, _, cx| {
                            if let Some(me) = me.upgrade() {
                                let id = id.clone();
                                me.update(cx, |this, cx| {
                                    this.vt.profile = Some(id);
                                    cx.notify();
                                });
                            }
                        }));
                    }
                    menu.separator().item(PopupMenuItem::new("Add a voice…").on_click(|_, window, cx| {
                        window.dispatch_action(Box::new(crate::shell::VoicesSettings), cx)
                    }))
                });
            let speed = self.vt.speed.unwrap_or(1.0);
            let now = if speed < 0.95 { 0u8 } else if speed > 1.05 { 2 } else { 1 };
            let replace = self.picked_voice_media();
            body = body
                .children(self.vt.script.as_ref().map(|s| row("Script", Textarea::new(s).small().into_any_element())))
                .child(row("Voice", voices.into_any_element()))
                .child(row(
                    "Speed",
                    div()
                        .flex_1()
                        .child(self.segmented("ed-vo-speed".into(), &[("Slower", 0u8), ("Normal", 1), ("Faster", 2)], now, |this, v, cx| {
                            this.vt.speed = Some([0.85, 1.0, 1.15][v as usize]);
                            cx.notify();
                        }, cx))
                        .into_any_element(),
                ))
                .children(self.vt.error.clone().map(|e| div().text_size(px(11.5)).text_color(tok::error()).child(e)))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .pt_1()
                        .child(div().flex_1().text_size(px(11.)).text_color(tok::text_tertiary()).child(if replace.is_some() { "Made again in place of the picked clip." } else { "Made at the playhead, on a free sound track." }))
                        .child(Button::new("ed-vo-listen").label("▶ Listen").small().outline().loading(self.vt.making).on_click(cx.listener(|this, _, _, cx| this.make_voice(Then::Listen, cx))))
                        .child(match replace {
                            Some(m) => Button::new("ed-vo-add").label("Make again").small().primary().on_click(cx.listener(move |this, _, _, cx| this.make_voice(Then::Replace(m), cx))),
                            None => Button::new("ed-vo-add").label("Add at playhead").small().primary().on_click(cx.listener(|this, _, _, cx| {
                                let at = this.playhead;
                                this.make_voice(Then::Add(at), cx)
                            })),
                        }),
                );
        }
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
                    this.vt.open = false;
                    cx.notify();
                }))
                .child(
                    div()
                        .id("ed-voice-sheet")
                        .w(px(470.))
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
                                .child(div().flex_1().text_size(px(13.)).font_weight(FontWeight::SEMIBOLD).child("Voice-over"))
                                .child(ui::icon_button("ed-vo-x", "x", tok::text_tertiary()).on_click(cx.listener(|this, _, _, cx| {
                                    this.vt.open = false;
                                    cx.notify();
                                }))),
                        )
                        .child(body)
                        .when(self.vt.making, |d| d.child(div().px_4().pb_3().text_size(px(11.)).text_color(tok::text_tertiary()).child("Making it…"))),
                )
                .into_any_element(),
        )
    }

    /// For the check driver: the sheet open on From text with `text`, then `add` makes it and
    /// adds it at the playhead.
    pub fn check_voice_text(&mut self, what: &str, window: &mut Window, cx: &mut Context<Self>) {
        let (cmd, rest) = what.split_once(' ').unwrap_or((what, ""));
        match cmd {
            "open" => {
                self.open_voice_sheet(window, cx);
                self.vt.from_text = true;
                if let Some(s) = self.vt.script.clone() {
                    let rest = rest.to_string();
                    s.update(cx, |s, cx| s.set_value(rest, window, cx));
                }
            }
            "add" => {
                let at = self.playhead;
                self.make_voice(Then::Add(at), cx);
            }
            "listen" => self.make_voice(Then::Listen, cx),
            // the clip `rest` picked, the sheet opened on its words, `again <clip> <new words>`
            "again" => {
                let (clip, words) = rest.split_once(' ').unwrap_or((rest, ""));
                self.selected = serde_json::from_value(json!(clip)).ok();
                self.open_voice_sheet(window, cx);
                if !words.is_empty()
                    && let Some(s) = self.vt.script.clone()
                {
                    let words = words.to_string();
                    s.update(cx, |s, cx| s.set_value(words, window, cx));
                }
                if let Some(m) = self.picked_voice_media() {
                    self.make_voice(Then::Replace(m), cx);
                }
            }
            _ => {}
        }
        cx.notify();
    }
}

/// `text` said by the profile `profile` at `speed`, written as a WAV in `folder`.
fn speak(text: &str, profile: &str, speed: f32, folder: &std::path::Path) -> Result<PathBuf, String> {
    let mut p = crate::voice::find(profile).unwrap_or_default();
    p.speed = (if p.speed > 0.0 { p.speed } else { 1.0 }) * speed;
    let key = p.vendor.key_service().and_then(super::connections::key);
    let voice = lightair_voice::Voice::new(&p, key)?;
    let (tx, rx) = std::sync::mpsc::channel();
    let _u = voice.say_all(text, Box::new(move |e| {
        let _ = tx.send(e);
    }));
    let (mut pcm, mut rate) = (Vec::new(), 24_000);
    loop {
        match rx.recv_timeout(std::time::Duration::from_secs(60)) {
            Ok(lightair_voice::Event::Audio(c)) => {
                rate = c.rate;
                pcm.extend_from_slice(&c.pcm);
            }
            Ok(lightair_voice::Event::Done) => break,
            Ok(lightair_voice::Event::Failed(e)) => return Err(e),
            Err(_) => return Err("the voice didn't answer".into()),
        }
    }
    if pcm.is_empty() {
        return Err("the voice made no sound".into());
    }
    std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
    let path = folder.join(format!("Voice-over {}.wav", chrono::Local::now().format("%Y-%m-%d %H.%M.%S")));
    std::fs::write(&path, lightair_voice::write_wav(&pcm, rate)).map_err(|e| e.to_string())?;
    Ok(path)
}
