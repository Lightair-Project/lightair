//! The Editor's Mixer panel (docs/editor-ui.md, Audio mode): a strip per track with sound (its
//! audio effects, a meter, its fader, pan, Solo and Mute) and the master (the export's loudness
//! target, the master fader, and the canvas's loudness as measured). The meters move while it
//! plays: a level-only mix runs beside the player's sound (`meter_while_playing`).

use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui_kit::component::Sizable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use lightair_model::Id;
use lightair_render::loudness::LoudnessTarget;
use lightair_render::sequence::{ClipEffect, MediaKind, TrackKind};

use super::{Done, EditSession, Owned, docked::track_name};
use crate::ui::{self, tok};
use crate::ui::ScrollY;

/// The fader's range (dB) and travel (points).
const DB_MIN: f32 = -60.0;
const DB_MAX: f32 = 12.0;
const FADER_H: f32 = 110.0;

fn db_to_pos(db: f32) -> f32 {
    ((db - DB_MIN) / (DB_MAX - DB_MIN)).clamp(0.0, 1.0)
}

/// A peak (0..1) as dBFS.
fn peak_db(p: f32) -> f32 {
    if p <= 0.000_01 { f32::NEG_INFINITY } else { 20.0 * p.log10() }
}

/// A meter's height for a level (0 to −60 dBFS).
fn meter_frac(db: f32) -> f32 {
    if !db.is_finite() { 0.0 } else { ((db + 60.0) / 60.0).clamp(0.0, 1.0) }
}

/// What a fader drag moves: a track's fader (its place) or the master.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum FaderOf {
    Track(usize),
    Master,
}

/// A fader being dragged: where the pointer began and the level then.
pub(super) struct FaderDrag {
    of: FaderOf,
    y0: f32,
    db0: f32,
}

/// The canvas's loudness as last measured, and the change it was measured at.
pub(super) struct Measured {
    pub revision: u64,
    pub loudness: Option<lightair_render::loudness::Loudness>,
}

/// A meter: two bars (left, right) from levels in dBFS.
fn meter(l: f32, r: f32, h: f32) -> Div {
    let bar = |db: f32| {
        let f = meter_frac(db);
        // green, then yellow over −12, red over −3
        let colour = if db > -3.0 {
            rgb(0xF87171)
        } else if db > -12.0 {
            rgb(0xFACC15)
        } else {
            rgb(0x34D399)
        };
        div()
            .relative()
            .w(px(6.))
            .h(px(h))
            .rounded(px(2.))
            .bg(tok::bg_app())
            .child(div().absolute().bottom_0().left_0().w_full().h(px(h * f)).rounded(px(2.)).bg(colour))
    };
    div().flex().gap(px(2.)).child(bar(l)).child(bar(r))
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

    /// One strip per track with sound, then the master.
    pub(super) fn mixer_panel(&mut self, cx: &mut Context<Self>) -> AnyElement {
        self.want_measure(cx);
        let Some(view) = self.view() else { return div().size_full().into_any_element() };
        let seq = view.seq;
        let sounding: Vec<usize> = seq
            .tracks
            .iter()
            .enumerate()
            .filter(|(_, t)| {
                t.kind == TrackKind::Audio
                    || t.clips.iter().any(|c| {
                        !c.muted
                            && view.media(c.media).is_some_and(|m| m.kind == MediaKind::Audio || !m.audio.is_empty())
                    })
            })
            .map(|(i, _)| i)
            .collect();
        let mut row = div().flex().gap_2().p_3().h_full().min_w_0();
        for i in &sounding {
            row = row.child(self.strip(*i, cx));
        }
        if sounding.is_empty() {
            row = row.child(
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(super::looks::line("No sound on this canvas")),
            );
        } else {
            row = row.child(div().flex_1());
        }
        row = row.child(self.ducking_strip(cx)).child(self.master_strip(cx));
        div()
            .id("ed-mixer")
            .size_full()
            .scroll_x("ed-mixer")
            .child(row)
            // a fader dragged: it follows the pointer anywhere over the panel
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| this.fader_move(ev.position.y, cx)))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, cx| this.fader_end(cx)))
            .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _, _, cx| this.fader_end(cx)))
            .into_any_element()
    }

    fn fader_move(&mut self, y: Pixels, cx: &mut Context<Self>) {
        let Some(d) = &self.fader_drag else { return };
        let db = (d.db0 + (d.y0 - f32::from(y)) / FADER_H * (DB_MAX - DB_MIN)).clamp(DB_MIN, DB_MAX);
        // whole tenths, and unity sticks
        let db = if db.abs() < 0.6 { 0.0 } else { (db * 10.0).round() / 10.0 };
        let of = d.of;
        self.set_fader(of, db, cx);
    }

    fn fader_end(&mut self, cx: &mut Context<Self>) {
        if self.fader_drag.take().is_some() {
            crate::number_field::Host::end_gesture(self, cx);
            cx.notify();
        }
    }

    fn set_fader(&mut self, of: FaderOf, db: f32, cx: &mut Context<Self>) {
        self.change(
            |s| match of {
                FaderOf::Track(i) => {
                    if let Some(t) = s.tracks.get_mut(i) {
                        t.gain_db = db;
                    }
                }
                FaderOf::Master => s.master_db = db,
            },
            cx,
        );
    }

    /// A fader: its rail, its cap at the level, dragged up and down.
    fn fader(&self, id: impl Into<ElementId>, of: FaderOf, db: f32, cx: &mut Context<Self>) -> Stateful<Div> {
        let pos = db_to_pos(db);
        div()
            .id(id)
            .relative()
            .w(px(28.))
            .h(px(FADER_H))
            .cursor(CursorStyle::ResizeUpDown)
            .child(div().absolute().left(px(13.)).top_0().w(px(2.)).h_full().rounded_full().bg(tok::bg_app()))
            // unity
            .child(
                div()
                    .absolute()
                    .left(px(8.))
                    .top(px(FADER_H * (1.0 - db_to_pos(0.0))))
                    .w(px(12.))
                    .h(px(1.))
                    .bg(tok::border_strong()),
            )
            .child(
                div()
                    .absolute()
                    .left(px(2.))
                    .top(px(FADER_H * (1.0 - pos) - 7.0))
                    .w(px(24.))
                    .h(px(14.))
                    .rounded(px(3.))
                    .bg(rgb(0xE5E7EB))
                    .border_1()
                    .border_color(tok::border_strong()),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    // a double-click: unity
                    if ev.click_count == 2 {
                        this.set_fader(of, 0.0, cx);
                        return;
                    }
                    crate::number_field::Host::begin_gesture(this, cx);
                    this.fader_drag = Some(FaderDrag { of, y0: f32::from(ev.position.y), db0: db });
                }),
            )
    }

    /// A track's strip.
    fn strip(&self, i: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(seq) = self.seq() else { return div().into_any_element() };
        let t = &seq.tracks[i];
        let (id, gain, pan, muted, solo) = (t.id, t.gain_db, t.pan, t.muted, t.solo);
        let (l, r) = self.levels.get(&id).copied().unwrap_or((0.0, 0.0));
        let name = track_name(seq, i);
        // its effects: a dot to switch one on or off, its name (opens its settings), ×
        let mut fx = div().flex().flex_col().gap_0p5();
        for (n, e) in t.audio_effects.iter().enumerate() {
            let (eid, on) = (e.id, e.on);
            let label = lightair_model::catalog::def(&e.kind).map_or(e.kind.clone(), |d| d.name.to_string());
            let open = self.open_fx == Some(eid);
            fx = fx.child(
                div()
                    .id(("ed-fx", i * 64 + n))
                    .group("ed-fx-row")
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .h(px(24.))
                    .px_1()
                    .rounded(px(4.))
                    .cursor_pointer()
                    .hover(|d| d.bg(tok::bg_selected()))
                    .when(open, |d| d.bg(tok::bg_selected()))
                    .child(
                        div()
                            .id(("ed-fx-dot", i * 64 + n))
                            .size(px(14.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(div().size(px(7.)).rounded_full().bg(if on {
                                tok::ok()
                            } else {
                                tok::text_tertiary()
                            }))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.change(
                                    |s| {
                                        if let Some(e) = s
                                            .tracks
                                            .get_mut(i)
                                            .and_then(|t| t.audio_effects.iter_mut().find(|e| e.id == eid))
                                        {
                                            e.on = !e.on
                                        }
                                    },
                                    cx,
                                );
                            })),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(11.5))
                            .text_color(if on { tok::text() } else { tok::text_tertiary() })
                            .child(label),
                    )
                    .child(
                        div()
                            .id(("ed-fx-x", i * 64 + n))
                            .invisible()
                            .group_hover("ed-fx-row", |d| d.visible())
                            .child(ui::icon("x").size(px(11.)).text_color(tok::text_secondary()))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.change(
                                    |s| {
                                        if let Some(t) = s.tracks.get_mut(i) {
                                            t.audio_effects.retain(|e| e.id != eid)
                                        }
                                    },
                                    cx,
                                );
                            })),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.open_fx = if this.open_fx == Some(eid) { None } else { Some(eid) };
                        cx.notify();
                    })),
            );
            if open {
                fx = fx.child(self.fx_settings(i, e, cx));
            }
        }
        let me = cx.entity().downgrade();
        let add = Button::new(("ed-fx-add", i))
            .icon(ui::icon("plus"))
            .ghost()
            .xsmall()
            .tooltip("Add an effect")
            .dropdown_menu(move |mut menu, _, _| {
                for kind in lightair_render::sound::SOUND_EFFECTS {
                    let Some(def) = lightair_model::catalog::def(kind) else { continue };
                    let me = me.clone();
                    menu = menu.item(PopupMenuItem::new(def.name).on_click(move |_, _, cx| {
                        let _ = me.update(cx, |this, cx| {
                            let e = ClipEffect::new(def.kind, def.defaults());
                            let eid = e.id;
                            this.change(
                                |s| {
                                    if let Some(t) = s.tracks.get_mut(i) {
                                        t.audio_effects.push(e)
                                    }
                                },
                                cx,
                            );
                            this.open_fx = Some(eid);
                        });
                    }));
                }
                menu
            });
        let button = |id: &'static str,
                      label: &'static str,
                      on: bool,
                      cx: &mut Context<Self>,
                      f: fn(&mut lightair_render::sequence::Track)| {
            div()
                .id((id, i))
                .flex_1()
                .h(px(24.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(5.))
                .cursor_pointer()
                .text_size(px(11.))
                .font_weight(FontWeight::BOLD)
                .when(on, |d| d.bg(tok::text()).text_color(tok::bg_app()))
                .when(!on, |d| {
                    d.bg(tok::bg_app()).text_color(tok::text_secondary()).hover(|d| d.text_color(tok::text()))
                })
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.change(
                        |s| {
                            if let Some(t) = s.tracks.get_mut(i) {
                                f(t)
                            }
                        },
                        cx,
                    )
                }))
        };
        let gain_field = crate::number_field::Field {
            key: SharedString::from(format!("ed-gain-{i}")),
            label: div().into_any_element(),
            value: gain,
            text: if muted { "Muted".into() } else { format!("{gain:.1} dB") },
            step: 0.2,
            snap: 0.1,
            reset: Some(0.0),
            apply: Rc::new(move |this: &mut Self, v, cx| {
                this.set_fader(FaderOf::Track(i), v.clamp(DB_MIN, DB_MAX), cx)
            }),
        };
        let pan_field = crate::number_field::Field {
            key: SharedString::from(format!("ed-pan-{i}")),
            label: div().text_size(px(10.)).child("PAN").into_any_element(),
            value: pan * 100.0,
            text: match (pan * 100.0).round() as i32 {
                0 => "C".into(),
                p if p < 0 => format!("L{}", -p),
                p => format!("R{p}"),
            },
            step: 1.0,
            snap: 1.0,
            reset: Some(0.0),
            apply: Rc::new(move |this: &mut Self, v, cx| {
                this.change(
                    |s| {
                        if let Some(t) = s.tracks.get_mut(i) {
                            t.pan = (v / 100.0).clamp(-1.0, 1.0)
                        }
                    },
                    cx,
                )
            }),
        };
        div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(156.))
            .h_full()
            .rounded(px(8.))
            .border_1()
            .border_color(tok::border())
            .bg(tok::bg_raised())
            .child(
                div()
                    .h(px(32.))
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .px_2()
                    .border_b_1()
                    .border_color(tok::border())
                    .text_size(px(12.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(div().min_w_0().truncate().child(name)),
            )
            .child(
                div()
                    .id(("ed-fx-list", i))
                    .flex_1()
                    .min_h(px(40.))
                    .scroll_y(format!("ed-fx-list-{i}"))
                    .p_1()
                    .child(fx)
                    .child(div().flex().justify_center().child(add)),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_end()
                    .gap_2()
                    .px_2()
                    .pt_2()
                    .border_t_1()
                    .border_color(tok::border())
                    .child(meter(peak_db(l), peak_db(r), FADER_H))
                    .child(self.fader(("ed-fader", i), FaderOf::Track(i), gain, cx))
                    .child(div().flex_1()),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_none()
                    .gap_1()
                    .p_2()
                    .child(crate::number_field::field(&self.number_fields, pan_field, cx))
                    .child(crate::number_field::field(&self.number_fields, gain_field, cx))
                    .child(
                        div()
                            .flex()
                            .gap_1()
                            .child(button("ed-solo", "SOLO", solo, cx, |t| t.solo = !t.solo))
                            .child(button("ed-mute", "MUTE", muted, cx, |t| t.muted = !t.muted)),
                    ),
            )
            .into_any_element()
    }

    /// An effect's settings, under it in its strip.
    fn fx_settings(&self, track: usize, e: &ClipEffect, cx: &mut Context<Self>) -> Div {
        let mut body = div().flex().flex_col().gap_1().px_1().pb_1();
        let Some(def) = lightair_model::catalog::def(&e.kind) else { return body };
        let eid = e.id;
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

    /// The master: the export's loudness target, its fader and meter, and the canvas's
    /// loudness as measured.
    fn master_strip(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(seq) = self.seq() else { return div().into_any_element() };
        let master = seq.master_db;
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
        let (l, r) = self.master_level;
        let measured = self.measured.as_ref().filter(|m| m.revision == self.revision).and_then(|m| m.loudness);
        let reading = |label: &'static str, v: Option<f32>, unit: &'static str| {
            div().flex().flex_col().child(div().text_size(px(11.)).text_color(tok::text_tertiary()).child(label)).child(
                div()
                    .text_size(px(15.))
                    .font_family(crate::ui::MONO)
                    .child(v.filter(|v| v.is_finite()).map_or("—".to_string(), |v| format!("{v:.1}{unit}"))),
            )
        };
        div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(220.))
            .h_full()
            .rounded(px(8.))
            .border_1()
            .border_color(tok::border())
            .bg(tok::bg_raised())
            .child(
                div()
                    .h(px(32.))
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .border_b_1()
                    .border_color(tok::border())
                    .text_size(px(12.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Master"),
            )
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
                    .flex_1()
                    .items_end()
                    .gap_2()
                    .p_2()
                    .child(meter(peak_db(l), peak_db(r), FADER_H))
                    .child(self.fader("ed-fader-master", FaderOf::Master, master, cx))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .pb_1()
                            .when(self.measuring && measured.is_none(), |d| d.child(super::looks::line("Measuring…")))
                            .child(reading("Integrated", measured.and_then(|m| m.integrated), ""))
                            .child(reading("Loudest 3 s", measured.and_then(|m| m.short_term_max), ""))
                            .child(reading("True peak", measured.map(|m| m.true_peak_db), " dB")),
                    ),
            )
            .child(
                div()
                    .px_2()
                    .pb_2()
                    .text_size(px(11.))
                    .text_color(tok::text_tertiary())
                    .child(format!("Fader {master:.1} dB")),
            )
            .into_any_element()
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
