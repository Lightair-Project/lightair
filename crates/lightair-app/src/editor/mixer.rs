//! The Editor's Mixer panel (docs/plans/live-editor-shared.md, S1): Live's mixer
//! (`crate::mixer`) over the project's sound (`editor::mix_doc`): a strip per track with sound
//! (its effects, polarity and mono, meter, fader, pan and trim, Solo and Mute) and the master
//! fader. Beside it, the Editor's own cards: an effect's settings, the effects to add, ducking,
//! and the export's loudness target with the canvas's loudness as measured. The meters move
//! while it plays: a level-only mix runs beside the player's sound (`meter_while_playing`), its
//! levels sent to the meter bank the mixer reads.

use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui_kit::component::Sizable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use lightair_model::{Command, Effect, Id, MixerStrip};
use lightair_render::loudness::LoudnessTarget;
use lightair_render::sequence::{ClipEffect, TrackKind};

use super::{Done, EditSession, Owned, docked::track_name};
use crate::mixer::{MeterOverlay, MixerDoc, MixerPanel};
use crate::ui::tok;

/// A peak (0..1) as dBFS.
pub(super) fn peak_db(p: f32) -> f32 {
    if p <= 0.000_01 { f32::NEG_INFINITY } else { 20.0 * p.log10() }
}

/// A meter's height for a level (0 to −60 dBFS).
fn meter_frac(db: f32) -> f32 {
    if !db.is_finite() { 0.0 } else { ((db + 60.0) / 60.0).clamp(0.0, 1.0) }
}

/// The canvas's loudness as last measured, and the change it was measured at.
pub(super) struct Measured {
    pub revision: u64,
    pub loudness: Option<lightair_render::loudness::Loudness>,
}

impl EditSession {
    /// A level-only mix beside the player's sound, while it plays: the strips' and the tracks'
    /// meters (sent as `Done::Levels`, every 50 ms, for where the sound is).
    pub(super) fn meter_while_playing(&self, from: u64, stop: Arc<AtomicBool>, clock: super::speaker::Clock) {
        let Some(o): Option<Owned> = self.owned() else { return };
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let rate = 48_000;
            let Ok(Some(mix)) = lightair_render::mix::Mix::new(o.view(), rate) else { return };
            let frames = (rate / 20) as usize;
            while !stop.load(Ordering::Relaxed) {
                std::thread::sleep(std::time::Duration::from_millis(50));
                let t = from + clock.heard_ms().unwrap_or(0);
                let (samples, levels) = mix.render_levels(t, frames);
                let (mut l, mut r) = (0f32, 0f32);
                for pair in samples.as_chunks::<2>().0 {
                    l = l.max(pair[0].abs());
                    r = r.max(pair[1].abs());
                }
                let tracks = levels.into_iter().map(|t| (t.track, t.peak)).collect();
                if tx.send(Done::Levels(tracks, (l, r))).is_err() {
                    break;
                }
            }
        });
    }

    /// The canvas's loudness, measured again on a thread once it has changed (a moment after
    /// the last change).
    pub(super) fn want_measure(&mut self, cx: &mut Context<Self>) {
        if self.measuring || self.measured.as_ref().is_some_and(|m| m.revision == self.revision) {
            return;
        }
        let Some(o) = self.owned() else { return };
        self.measuring = true;
        let (rev, tx) = (self.revision, self.tx.clone());
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(800)).await;
            // (changed again meanwhile: measured next time)
            let still = this.update(cx, |this, _| this.revision == rev).unwrap_or(false);
            if !still {
                let _ = this.update(cx, |this, _| this.measuring = false);
                return;
            }
            std::thread::spawn(move || {
                let end = o.seq.duration_ms();
                let l = lightair_render::sound::loudness(o.view(), (0, end)).ok().flatten();
                let _ = tx.send(Done::Measured(rev, l));
            });
        })
        .detach();
    }

    /// Live's mixer over the project's sound, and the Editor's cards beside it.
    pub(super) fn mixer_panel(&mut self, cx: &mut Context<Self>) -> AnyElement {
        self.want_measure(cx);
        if self.mixer.is_none() {
            let doc = MixerDoc::Editor(cx.entity().downgrade());
            let panel = cx.new(|cx| MixerPanel::new(doc, Default::default(), cx));
            let overlay = MeterOverlay::of(&panel, cx);
            self.mixer = Some((panel, overlay));
        }
        let Some((panel, overlay)) = self.mixer.clone() else { return div().into_any_element() };
        div()
            .id("ed-mixer")
            .flex()
            .size_full()
            .child(div().relative().flex_1().min_w_0().h_full().child(panel).child(div().absolute().inset_0().child(overlay)))
            .children(self.effect_card(cx))
            .children(self.add_effect_card(cx))
            .child(div().flex_none().h_full().py_2().pr_2().child(self.ducking_strip(cx)))
            .child(div().flex_none().h_full().py_2().pr_3().child(self.loudness_card(cx)))
            .into_any_element()
    }

    /// A card's frame: its title, and what's in it.
    fn card(title: impl Into<SharedString>, w: f32) -> Div {
        div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(w))
            .h_full()
            .rounded(px(8.))
            .border_1()
            .border_color(tok::border())
            .bg(tok::bg_raised())
            .child(
                div()
                    .h(px(30.))
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .border_b_1()
                    .border_color(tok::border())
                    .text_size(px(12.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title.into()),
            )
    }

    /// The opened effect's settings (a strip's effect clicked), with its track's name.
    fn effect_card(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let open = self.open_fx?;
        let seq = self.seq()?;
        let (i, e) = seq
            .tracks
            .iter()
            .enumerate()
            .find_map(|(i, t)| t.audio_effects.iter().find(|e| e.id == open).map(|e| (i, e.clone())))?;
        let plugin = e.kind == lightair_render::plugin_host::KIND;
        let name = match e.settings.get("name").and_then(serde_json::Value::as_str) {
            Some(n) if plugin => n.to_string(),
            _ => lightair_model::catalog::def(&e.kind).map_or_else(|| e.kind.clone(), |d| d.name.to_string()),
        };
        let track = super::docked::track_name(seq, i);
        let eid = e.id;
        Some(
            div()
                .flex_none()
                .h_full()
                .py_2()
                .pr_2()
                .child(
                    Self::card(format!("{name} · {track}"), 220.0).child(
                        div()
                            .id("ed-fx-card")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .p_2()
                            // a plugin: its own window, as Live's Inspector opens it
                            .when(plugin, |d| {
                                d.child(div().pb_2().child(
                                    Button::new("ed-fx-plugin-open")
                                        .label(if plugin_window_open(eid) { "Show editor" } else { "Open editor" })
                                        .icon(crate::ui::icon("square-arrow-out-up-right"))
                                        .xsmall()
                                        .outline()
                                        .on_click(cx.listener(move |this, _, _, cx| this.open_plugin_window(i, eid, cx))),
                                ))
                            })
                            .child(self.fx_settings(i, &e, cx))
                            .child(
                                div().flex().justify_end().pt_1().child(
                                    Button::new("ed-fx-close").label("Done").xsmall().outline().on_click(cx.listener(
                                        |this, _, _, cx| {
                                            this.open_fx = None;
                                            cx.notify();
                                        },
                                    )),
                                ),
                            ),
                    ),
                )
                .into_any_element(),
        )
    }

    /// A plugin effect's own window, for the Editor's own instance (the one the player plays, or
    /// one made for it): loaded off the main thread, opened as Live opens one, and when it closes
    /// the plugin's state is saved into the effect (one step to undo).
    pub fn open_plugin_window(&mut self, track: usize, effect: Id, cx: &mut Context<Self>) {
        if PLUGIN_WINDOWS.with(|w| w.borrow().get(&effect).filter(|ed| ed.is_open()).map(|ed| ed.front()).is_some()) {
            return;
        }
        let Some(seq) = self.seq() else { return };
        let Some(e) = seq.tracks.get(track).and_then(|t| t.audio_effects.iter().find(|e| e.id == effect)).cloned() else { return };
        let name = e.settings.get("name").and_then(serde_json::Value::as_str).unwrap_or("Plugin").to_string();
        let title = format!("{name} — {}", track_name(seq, track));
        let settings = e.settings.clone();
        let rate = lightair_render::sound::RATE;
        cx.spawn(async move |this, cx| {
            let hosted = cx
                .background_executor()
                .spawn(async move { lightair_host::plugins::editor_instance(effect, &settings, rate) })
                .await;
            let Some(hosted) = hosted else {
                let _ = this.update(cx, |this, cx| {
                    this.note = Some(format!("{name} couldn't be opened.").into());
                    cx.notify();
                });
                return;
            };
            let editor = match &hosted {
                lightair_host::plugins::Hosted::Vst3(p) => crate::plugin_editor::Editor::open_vst3(p.clone(), &title),
                #[cfg(target_os = "macos")]
                lightair_host::plugins::Hosted::Au(unit) => {
                    let made = crate::plugin_editor::request(unit);
                    // an AUv3 answers on its own time
                    let mut got = None;
                    for _ in 0..100 {
                        if let Ok(m) = made.try_recv() {
                            got = Some(m);
                            break;
                        }
                        cx.background_executor().timer(std::time::Duration::from_millis(30)).await;
                    }
                    crate::plugin_editor::Editor::open_au(unit.clone(), got.unwrap_or(crate::plugin_editor::Made::Generic), &title)
                }
            };
            let Some(editor) = editor else { return };
            PLUGIN_WINDOWS.with(|w| w.borrow_mut().insert(effect, editor));
            let _ = this.update(cx, |_, cx| cx.notify());
            // closed: what it changed saved into the effect
            loop {
                cx.background_executor().timer(std::time::Duration::from_millis(400)).await;
                if PLUGIN_WINDOWS.with(|w| w.borrow().get(&effect).is_some_and(|ed| ed.is_open())) {
                    continue;
                }
                PLUGIN_WINDOWS.with(|w| w.borrow_mut().remove(&effect));
                let state = hosted.state();
                let _ = this.update(cx, |this, cx| {
                    if let Some(state) = state {
                        this.change(
                            |s| {
                                if let Some(e) = s.tracks.iter_mut().flat_map(|t| t.audio_effects.iter_mut()).find(|e| e.id == effect)
                                    && e.settings.get("state").and_then(serde_json::Value::as_str) != Some(state.as_str())
                                {
                                    e.settings.insert("state".into(), serde_json::Value::String(state));
                                }
                            },
                            cx,
                        );
                    }
                    cx.notify();
                });
                break;
            }
        })
        .detach();
    }

    /// The check driver's `editor-plugin-window <track> <n>`: the nth sound effect of the track
    /// with that index, a plugin, in its own window.
    pub fn check_plugin_window(&mut self, line: &str, cx: &mut Context<Self>) {
        let mut w = line.split_whitespace().filter_map(|x| x.parse::<usize>().ok());
        let (Some(track), Some(n)) = (w.next(), w.next()) else { return };
        if let Some(e) = self.seq().and_then(|s| s.tracks.get(track)).and_then(|t| t.audio_effects.get(n)).map(|e| e.id) {
            self.open_plugin_window(track, e, cx);
        }
    }

    /// The check driver's `editor-fx-card <track> <n>`: the card of the nth sound effect of the
    /// track with that index (as clicking it in the mixer opens it).
    pub fn check_fx_card(&mut self, line: &str, cx: &mut Context<Self>) {
        let mut w = line.split_whitespace().filter_map(|x| x.parse::<usize>().ok());
        let (Some(track), Some(n)) = (w.next(), w.next()) else { return };
        if let Some(e) = self.seq().and_then(|s| s.tracks.get(track)).and_then(|t| t.audio_effects.get(n)).map(|e| e.id) {
            self.open_fx = Some(e);
            self.mixer_adding = None;
            cx.notify();
        }
    }

    /// The check driver's `editor-fx-add <n> [plugins]`: the add card for the mixer's nth strip
    /// (scrolled to its plugins).
    pub fn check_fx_add(&mut self, line: &str, cx: &mut Context<Self>) {
        let mut words = line.split_whitespace();
        let n = words.next().and_then(|w| w.parse::<usize>().ok()).unwrap_or(0);
        let ws = self.mixer_workspace();
        if let Some(t) = ws.tracks.get(n) {
            self.mixer_adding = Some(t.id);
            self.open_fx = None;
            if words.next() == Some("plugins") {
                // (the heading after the sound effects)
                let at = lightair_render::sound::SOUND_EFFECTS.len();
                ADD_LIST.with(|h| h.scroll_to_top_of_item(at));
            }
            cx.notify();
        }
    }

    /// The effects to add to the track whose + was clicked.
    fn add_effect_card(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let track = self.mixer_adding?;
        let mut list = div()
            .id("ed-fx-add-list")
            .flex()
            .flex_col()
            .gap_0p5()
            .p_1()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&ADD_LIST.with(|h| h.clone()));
        for (n, kind) in lightair_render::sound::SOUND_EFFECTS.iter().enumerate() {
            let Some(def) = lightair_model::catalog::def(kind) else { continue };
            list = list.child(
                div()
                    .id(("ed-fx-add", n))
                    .h(px(26.))
                    .px_2()
                    .flex()
                    .items_center()
                    .rounded(px(5.))
                    .text_size(px(12.))
                    .cursor_pointer()
                    .hover(|d| d.bg(tok::bg_selected()))
                    .child(def.name)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let e = ClipEffect::new(def.kind, def.defaults());
                        let effect = Effect {
                            id: e.id,
                            name: def.name.to_string(),
                            kind: def.kind.to_string(),
                            enabled: true,
                            settings: serde_json::Value::Object(e.settings.clone()),
                        };
                        this.mixer_adding = None;
                        this.mixer_execute(
                            Command::AddStripEffect { strip: MixerStrip::Track(track), effect, index: None },
                            cx,
                        );
                        this.open_fx = Some(e.id);
                        cx.notify();
                    })),
            );
        }
        // the installed plugins, as Live's effect catalog lists them (read once, then kept)
        static PLUGINS: std::sync::Mutex<Option<Vec<lightair_host::plugins::PluginInfo>>> = std::sync::Mutex::new(None);
        let plugins = PLUGINS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_or_insert_with(|| {
                let mut all: Vec<_> =
                    lightair_host::plugins::scan_audio_units().into_iter().chain(crate::shell::api_mixer::cached_vst3()).collect();
                all.sort_by_key(|p| (p.name.to_lowercase(), p.vendor.to_lowercase()));
                all
            })
            .clone();
        if !plugins.is_empty() {
            list = list.child(
                div()
                    .pt_2()
                    .px_2()
                    .text_size(px(10.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(tok::text_tertiary())
                    .child("PLUGINS"),
            );
        }
        for (n, info) in plugins.into_iter().enumerate() {
            let label = if info.vendor.is_empty() { info.name.clone() } else { format!("{} · {}", info.name, info.vendor) };
            list = list.child(
                div()
                    .id(("ed-fx-add-plugin", n))
                    .h(px(26.))
                    .px_2()
                    .flex()
                    .items_center()
                    .rounded(px(5.))
                    .text_size(px(12.))
                    .cursor_pointer()
                    .hover(|d| d.bg(tok::bg_selected()))
                    .child(div().min_w_0().truncate().child(label))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let mut effect = lightair_model::catalog::plugin_effect(&info.format, &info.id, &info.name, &info.vendor);
                        if !info.path.is_empty() {
                            effect.settings["path"] = serde_json::Value::String(info.path.clone());
                        }
                        this.mixer_adding = None;
                        this.mixer_execute(
                            Command::AddStripEffect { strip: MixerStrip::Track(track), effect, index: None },
                            cx,
                        );
                        cx.notify();
                    })),
            );
        }
        Some(
            div()
                .flex_none()
                .h_full()
                .py_2()
                .pr_2()
                .child(
                    Self::card("Add an effect", 200.0).child(list).child(
                        div().flex().justify_end().p_2().child(
                            Button::new("ed-fx-add-cancel").label("Cancel").xsmall().ghost().on_click(cx.listener(
                                |this, _, _, cx| {
                                    this.mixer_adding = None;
                                    cx.notify();
                                },
                            )),
                        ),
                    ),
                )
                .into_any_element(),
        )
    }

    /// The export's loudness target and the canvas's loudness as measured (the master fader is
    /// the mixer's master strip).
    fn loudness_card(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(seq) = self.seq() else { return div().into_any_element() };
        let target = seq.export.unwrap_or_default().loudness;
        let me = cx.entity().downgrade();
        let name = LoudnessTarget::ALL
            .iter()
            .find(|(_, t)| *t == target)
            .map_or_else(|| format!("{:.0} LUFS", target.lufs().unwrap_or(0.0)), |(n, _)| n.to_string());
        let picker =
            Button::new("ed-loudness").label(name).small().outline().w_full().dropdown_caret(true).dropdown_menu(
                move |mut menu, _, _| {
                    for (n, t) in LoudnessTarget::ALL {
                        let me = me.clone();
                        menu = menu.item(PopupMenuItem::new(n).checked(t == target).on_click(move |_, _, cx| {
                            let _ = me.update(cx, |this, cx| {
                                this.change(
                                    |s| {
                                        let mut e = s.export.unwrap_or_default();
                                        e.loudness = t;
                                        s.export = Some(e);
                                    },
                                    cx,
                                )
                            });
                        }));
                    }
                    menu
                },
            );
        let measured = self.measured.as_ref().filter(|m| m.revision == self.revision).and_then(|m| m.loudness);
        let reading = |label: &'static str, v: Option<f32>, unit: &'static str| {
            div().flex().flex_col().child(div().text_size(px(11.)).text_color(tok::text_tertiary()).child(label)).child(
                div()
                    .text_size(px(15.))
                    .font_family(crate::ui::MONO)
                    .child(v.filter(|v| v.is_finite()).map_or("—".to_string(), |v| format!("{v:.1}{unit}"))),
            )
        };
        Self::card("Loudness", 180.0)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .p_2()
                    .border_b_1()
                    .border_color(tok::border())
                    .child(div().text_size(px(11.)).text_color(tok::text_secondary()).child("Export loudness"))
                    .child(picker),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_2()
                    .when(self.measuring && measured.is_none(), |d| d.child(super::looks::line("Measuring…")))
                    .child(reading("Integrated", measured.and_then(|m| m.integrated), ""))
                    .child(reading("Loudest 3 s", measured.and_then(|m| m.short_term_max), ""))
                    .child(reading("True peak", measured.map(|m| m.true_peak_db), " dB")),
            )
            .into_any_element()
    }

    /// An effect's settings, under it in its strip.
    fn fx_settings(&self, track: usize, e: &ClipEffect, cx: &mut Context<Self>) -> Div {
        let mut body = div().flex().flex_col().gap_1().px_1().pb_1();
        let Some(def) = lightair_model::catalog::def(&e.kind) else { return body };
        let eid = e.id;
        // a key track (a ducker's "when this plays"): the project's other tracks as chips, as
        // Live's Inspector has them
        for c in def.controls {
            let lightair_model::catalog::Control::Track { key, label } = *c else { continue };
            let current = e.settings.get(key).and_then(serde_json::Value::as_str).unwrap_or("").to_string();
            let Some(seq) = self.seq() else { continue };
            let mut row = div().flex().flex_wrap().gap_1();
            for (n, t) in seq.tracks.iter().enumerate().filter(|(n, t)| *n != track && t.kind == TrackKind::Audio) {
                let (id, name) = (t.id.0.to_string(), track_name(seq, n));
                let on = id == current;
                row = row.child(
                    div()
                        .id(SharedString::from(format!("ed-fx-key-{eid}-{n}")))
                        .px_2()
                        .h(px(22.))
                        .flex()
                        .items_center()
                        .rounded(px(5.))
                        .text_size(px(11.))
                        .cursor_pointer()
                        .when(on, |d| d.bg(tok::bg_selected()).text_color(tok::text()))
                        .when(!on, |d| d.text_color(tok::text_secondary()).hover(|d| d.bg(tok::bg_raised())))
                        .child(name)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let id = id.clone();
                            this.change(
                                |s| {
                                    if let Some(e) =
                                        s.tracks.get_mut(track).and_then(|t| t.audio_effects.iter_mut().find(|e| e.id == eid))
                                    {
                                        e.settings.insert(key.to_string(), serde_json::json!(if on { String::new() } else { id }));
                                    }
                                },
                                cx,
                            )
                        })),
                );
            }
            body = body.child(div().text_size(px(10.)).text_color(tok::text_secondary()).child(label)).child(row);
        }
        for (n, sl) in def.sliders().enumerate() {
            let v = e.settings.get(sl.key).and_then(serde_json::Value::as_f64).unwrap_or(sl.default) as f32;
            let key = sl.key;
            let field = crate::number_field::Field {
                key: SharedString::from(format!("ed-tfx-{eid}-{n}")),
                label: div().text_size(px(10.)).child(sl.label).into_any_element(),
                value: v,
                text: sl.display(v as f64),
                step: ((sl.max - sl.min) / 150.0) as f32,
                snap: if sl.int { 1.0 } else { sl.step as f32 },
                reset: Some(sl.default as f32),
                apply: Rc::new(move |this: &mut Self, v, cx| {
                    let v = v.clamp(sl.min as f32, sl.max as f32);
                    this.change(
                        |s| {
                            if let Some(e) =
                                s.tracks.get_mut(track).and_then(|t| t.audio_effects.iter_mut().find(|e| e.id == eid))
                            {
                                e.settings.insert(
                                    key.to_string(),
                                    if sl.int { serde_json::json!(v.round() as i64) } else { serde_json::json!(v) },
                                );
                            }
                        },
                        cx,
                    )
                }),
            };
            body = body.child(crate::number_field::field(&self.number_fields, field, cx));
        }
        body
    }

}

/// A track's level bar for its timeline header: its loudest channel, 0 to −60 dBFS.
pub(super) fn level_bar(peak: (f32, f32), w: f32) -> Div {
    let db = peak_db(peak.0.max(peak.1));
    let f = meter_frac(db);
    let colour = if db > -3.0 {
        rgb(0xF87171)
    } else if db > -12.0 {
        rgb(0xFACC15)
    } else {
        rgb(0x34D399)
    };
    div()
        .w(px(w))
        .h(px(3.))
        .rounded_full()
        .bg(tok::bg_app())
        .child(div().h_full().w(px(w * f)).rounded_full().bg(colour))
}

/// Track ids with their levels (for the session's map).
pub(super) type Levels = Vec<(Id, (f32, f32))>;

thread_local! {
    /// Where the add card's list is scrolled to.
    static ADD_LIST: ScrollHandle = ScrollHandle::new();
    /// The Editor's plugin windows by effect (main thread).
    static PLUGIN_WINDOWS: std::cell::RefCell<std::collections::HashMap<Id, crate::plugin_editor::Editor>> =
        Default::default();
}

/// Whether a plugin effect's own window is open.
fn plugin_window_open(effect: Id) -> bool {
    PLUGIN_WINDOWS.with(|w| w.borrow().get(&effect).is_some_and(|ed| ed.is_open()))
}
