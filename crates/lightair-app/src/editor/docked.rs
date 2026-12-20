//! What each of the Editor's dock panels shows (editor/panels): the regions it always had
//! (media, canvas, inspector, timeline), the looks and captions that were tabs of the media
//! panel, the words that were a tab of the inspector, and the panels it didn't have: History,
//! Markers, Mixer and Exports.

use std::path::PathBuf;
use std::rc::Rc;

use gpui_kit::component::Sizable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use lightair_model::Id;
use lightair_render::sequence::{Clip, MediaKind, SeqRef, Sequence, TrackKind};

use super::looks::{self, line};
use super::{EditSession, Pane, Version, short};
use crate::ui::{self, tok};
use crate::ui::ScrollY;

/// A finished export, for the Exports panel: the file, or why it stopped.
pub(super) type ExportDone = Result<PathBuf, String>;

/// The shell's way to put the canvas in a window of its own (its panel's header button).
pub type CanvasOut = Rc<dyn Fn(&mut Window, &mut App)>;

/// A clip as a person names it: its words, or its medium's name.
pub(super) fn clip_name(s: &SeqRef, c: &Clip) -> String {
    if c.adjustment {
        return "Adjustment layer".to_string();
    }
    if let Some(name) = super::multicam_name(s, c) {
        return name;
    }
    match &c.content {
        Some(content) => looks::content_name(content),
        None => match c.compound.and_then(|id| s.compound(id)) {
            Some(inner) => inner.name.clone(),
            None => s.media(c.media).map_or_else(|| "a clip".to_string(), |m| m.name.clone()),
        },
    }
}

/// What changed from `before` to `after`, in a few words ("Split “Intro”", "Moved 3 clips",
/// "New canvas").
pub(super) fn change_name(before: &Version, after: &Version) -> String {
    // a file the step changed (a composition's page): its own name
    if let Some(f) = before.files.first() {
        return f.name.clone();
    }
    let (b, a) = (&before.canvases, &after.canvases);
    if a.len() > b.len() {
        // a copy goes just after the canvas it came from, with that canvas's tracks
        let new = a.iter().position(|c| !b.iter().any(|o| o.id == c.id));
        let from = new.filter(|&i| i > 0).map(|i| (&a[i], &a[i - 1]));
        if let Some((made, source)) = from {
            let clips =
                |c: &lightair_render::sequence::Canvas| c.sequence.tracks.iter().map(|t| t.clips.len()).sum::<usize>();
            if clips(made) > 0 && clips(made) == clips(source) {
                return if made.sequence.size == source.sequence.size {
                    format!("Duplicated “{}”", source.name)
                } else {
                    format!("Copied “{}” to a new size", source.name)
                };
            }
        }
        return "New canvas".to_string();
    }
    if a.len() < b.len() {
        return "Deleted a canvas".to_string();
    }
    if a.iter().zip(b).any(|(x, y)| x.id != y.id) {
        return "Moved a canvas".to_string();
    }
    if a.iter().zip(b).any(|(x, y)| x.name != y.name) {
        return "Renamed a canvas".to_string();
    }
    if before.proxies != after.proxies {
        return "Proxies".to_string();
    }
    // the canvas the change was on (else the first one that differs)
    let canvas = Some(after.canvas)
        .filter(|id| a.iter().zip(b).any(|(x, y)| x.id == *id && x.sequence != y.sequence))
        .or_else(|| a.iter().zip(b).find(|(x, y)| x.sequence != y.sequence).map(|(x, _)| x.id));
    fn seq_of(v: &Version, id: Id) -> Option<SeqRef<'_>> {
        v.canvases.iter().find(|c| c.id == id).map(|c| SeqRef::new(&v.media, &c.sequence))
    }
    match canvas.and_then(|id| seq_of(before, id).zip(seq_of(after, id))) {
        Some((b, a)) => sequence_change(b, a),
        None if before.media.len() < after.media.len() => "Imported media".to_string(),
        None if before.media.len() > after.media.len() => "Removed media".to_string(),
        None => "Change".to_string(),
    }
}

/// What changed on one canvas.
fn sequence_change(before: SeqRef, after: SeqRef) -> String {
    let clips = |s: &SeqRef| -> Vec<(Id, Clip)> {
        s.tracks.iter().flat_map(|t| t.clips.iter().map(|c| (c.id, c.clone()))).collect()
    };
    let (b, a) = (clips(&before), clips(&after));
    let added: Vec<&Clip> = a.iter().filter(|(id, _)| !b.iter().any(|(x, _)| x == id)).map(|(_, c)| c).collect();
    let removed: Vec<&Clip> = b.iter().filter(|(id, _)| !a.iter().any(|(x, _)| x == id)).map(|(_, c)| c).collect();
    let changed: Vec<(&Clip, &Clip)> = a
        .iter()
        .filter_map(|(id, c)| b.iter().find(|(x, _)| x == id).map(|(_, old)| (old, c)))
        .filter(|(old, c)| old != c)
        .collect();
    let quoted = |s: &SeqRef, c: &Clip| format!("“{}”", clip_name(s, c));
    // a split (with its linked clips, as the Split command makes it): each new clip is the rest
    // of one that now ends where it starts
    let split = !added.is_empty()
        && removed.is_empty()
        && added.len() == changed.len()
        && added.iter().all(|n| {
            changed.iter().any(|(old, c)| {
                c.media == n.media && c.end_ms().abs_diff(n.start_ms) <= 2 && old.end_ms().abs_diff(n.end_ms()) <= 2
            })
        });
    if split {
        return format!("Split {}", quoted(&before, changed[0].0));
    }
    match (added.len(), removed.len(), changed.len()) {
        (1, 0, 0) => format!("Added {}", quoted(&after, added[0])),
        (n, 0, _) if n > 1 => format!("Added {n} clips"),
        (0, 1, _) => format!("Deleted {}", quoted(&before, removed[0])),
        (0, n, _) if n > 1 => format!("Deleted {n} clips"),
        (0, 0, 1) => {
            let (old, new) = changed[0];
            let what = if old.start_ms != new.start_ms && old.len_ms() == new.len_ms() {
                "Moved"
            } else if old.in_ms != new.in_ms || old.out_ms != new.out_ms {
                "Trimmed"
            } else {
                "Changed"
            };
            format!("{what} {}", quoted(&after, new))
        }
        (0, 0, n) if n > 1 => {
            let moved = changed.iter().all(|(o, c)| o.start_ms != c.start_ms && o.len_ms() == c.len_ms());
            format!("{} {n} clips", if moved { "Moved" } else { "Changed" })
        }
        (0, 0, 0) if before.tracks.len() != after.tracks.len() => {
            if after.tracks.len() > before.tracks.len() { "Added a track" } else { "Removed a track" }.to_string()
        }
        (0, 0, 0) if before.markers != after.markers => "Markers".to_string(),
        (0, 0, 0) if before.zooms != after.zooms => "Zooms".to_string(),
        (0, 0, 0) if before.size != after.size || before.fps != after.fps => "Canvas settings".to_string(),
        (0, 0, 0) if before.media.len() < after.media.len() => "Imported media".to_string(),
        (0, 0, 0)
            if before
                .tracks
                .iter()
                .zip(&after.tracks)
                .any(|(x, y)| x.muted != y.muted || x.hidden != y.hidden || x.locked != y.locked) =>
        {
            "Track settings".to_string()
        }
        _ => "Change".to_string(),
    }
}

impl EditSession {
    /// The canvas shown, as the timeline's header names it.
    pub(super) fn canvas_name(&self) -> Option<String> {
        self.canvas_label()
    }

    /// The buttons in a panel's header.
    pub(super) fn pane_buttons(
        &mut self,
        pane: Pane,
        me: WeakEntity<Self>,
        _: &mut Context<Self>,
    ) -> Option<Vec<Button>> {
        let button = |id: &'static str, icon: &'static str, tip: &'static str| {
            Button::new(id).icon(ui::icon(icon)).ghost().xsmall().tooltip(tip)
        };
        match pane {
            Pane::Media => {
                Some(vec![button("ed-import-files", "plus", "Import files…").on_click(move |_, window, cx| {
                    let _ = me.update(cx, |s, cx| s.import(window, cx));
                })])
            }
            Pane::Canvas => {
                let out = self.canvas_out.clone()?;
                Some(vec![
                    button("ed-canvas-out", "external-link", "In a window of its own")
                        .on_click(move |_, window, cx| out(window, cx)),
                ])
            }
            Pane::Markers => Some(vec![
                button("ed-add-marker", "plus", crate::ui::keys_static("Marker at the playhead (M)")).on_click(
                    move |_, _, cx| {
                        let _ = me.update(cx, |s, cx| s.toggle_marker(cx));
                    },
                ),
            ]),
            Pane::Exports => Some(vec![button("ed-export-new", "plus", "Export…").on_click(move |_, _, cx| {
                let _ = me.update(cx, |s, cx| s.open_export(cx));
            })]),
            _ => None,
        }
    }

    /// The media panel: the workspace's Library as it is now.
    pub(super) fn media_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        self.read_library(cx);
        // its search, made once (it needs the window); typing filters as it goes
        if self.media_search.is_none() {
            let input =
                cx.new(|cx| gpui_kit::component::input::InputState::new(window, cx).placeholder("Search media"));
            let sub = cx.subscribe(&input, |_, _, _: &gpui_kit::component::input::InputEvent, cx| cx.notify());
            self._subscriptions.push(sub);
            self.media_search = Some(input);
        }
        self.media_panel(cx).into_any_element()
    }

    /// The Text panel: the text styles to add.
    pub(super) fn text_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        // its search, made once (it needs the window); typing filters as it goes
        if self.text_search.is_none() {
            let input = cx.new(|cx| gpui_kit::component::input::InputState::new(window, cx).placeholder(format!("Search {} styles", super::text_styles::STYLES.len())));
            let sub = cx.subscribe(&input, |this, _, _: &gpui_kit::component::input::InputEvent, cx| {
                this.text_scroll.set_offset(point(px(0.), px(0.)));
                cx.notify();
            });
            self._subscriptions.push(sub);
            self.text_search = Some(input);
        }
        self.text_panel(cx).into_any_element()
    }

    pub(super) fn looks_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        // its search, made once (it needs the window); typing filters as it goes
        if self.looks_search.is_none() {
            let input = cx.new(|cx| gpui_kit::component::input::InputState::new(window, cx).placeholder("Search"));
            let sub = cx.subscribe(&input, |this, _, _: &gpui_kit::component::input::InputEvent, cx| {
                this.looks_scroll.set_offset(point(px(0.), px(0.)));
                cx.notify();
            });
            self._subscriptions.push(sub);
            self.looks_search = Some(input);
        }
        self.looks_panel(cx).into_any_element()
    }

    /// The player: frames at the size it shows, and the whole picture while a zoom's region
    /// is being set.
    pub(super) fn canvas_pane(&mut self, cx: &mut Context<Self>) -> AnyElement {
        self.sync_zoom_view();
        self.fit_preview();
        div()
            .size_full()
            .flex()
            .flex_col()
            .children(self.newer_banner(cx))
            // the canvas tabs, and the viewers' controls (editor/source)
            .child(div().flex().flex_none().child(div().flex_1().min_w_0().child(self.canvas_tabs(cx))).child(self.viewer_bar(cx)))
            .child(self.player(cx))
            .into_any_element()
    }

    /// The dock's canvas while the canvas is in a window of its own.
    pub(super) fn canvas_away_pane(&mut self, _: &mut Context<Self>) -> AnyElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_1()
            .child(ui::icon("external-link").size(px(18.)).text_color(tok::text_tertiary()))
            .child(div().text_size(px(12.)).text_color(tok::text_secondary()).child("In a window of its own"))
            .into_any_element()
    }

    /// The inspector, its text fields kept in step with what's picked.
    pub(super) fn inspector_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        self.sync_text_input(window, cx);
        // a composition clip's facts and text fields (editor/comp_ui)
        self.want_comp_facts();
        self.sync_comp_inputs(window, cx);
        self.sync_fonts();
        self.sync_fields(window, cx);
        // another clip picked: its sections from the top
        if self.inspector_for != self.selected {
            self.inspector_for = self.selected;
            self.inspector_scroll.set_offset(point(px(0.), px(0.)));
        }
        self.inspector(cx).into_any_element()
    }

    /// The tools over the timeline, its waveforms and filmstrips asked for.
    pub(super) fn timeline_pane(&mut self, cx: &mut Context<Self>) -> AnyElement {
        if !cx.has_active_drag() && std::env::var("LIGHTAIR_OPEN").as_deref() != Ok("editor-ghost") {
            self.ghost = None;
            self.drag_hidden.set(false);
        }
        // what the clips want read (once per change, not on every draw)
        let key = self.project.as_ref().map(|p| (p.id, self.canvas, self.revision));
        if key.is_some() && key != self.wants_for {
            self.wants_for = key;
            self.want_peaks();
            self.want_strips();
            self.want_checks();
            self.want_comp_facts();
        }
        self.duck_for_canvas();
        div()
            .flex()
            .flex_col()
            .size_full()
            // insert, overwrite, lift, extract… (editor/source)
            .child(self.edit_strip(cx))
            .child(self.tools(cx))
            .child(
                div()
                    .id("ed-timeline-wrap")
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .scroll_y("ed-timeline-wrap")
                    .child(self.timeline(cx)),
            )
            .into_any_element()
    }

    /// Over every panel: the export panel, when open.
    pub(super) fn overlay(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.sync_fields(window, cx);
        // (its loudness row says how loud the canvas is now)
        if self.export_panel.is_some() {
            self.want_measure(cx);
        }
        // the Batch tab's and New project's fields (editor/batch, editor/new_sheet)
        self.sync_batch(window, cx);
        self.sync_new_sheet(window, cx);
        self.export_overlay(cx).or_else(|| self.relink_sheet(cx)).or_else(|| self.reframe_sheet(cx)).or_else(|| self.new_project_sheet(cx))
    }

    /// Captions made from the project's sound.
    pub(super) fn captions_pane(&mut self, cx: &mut Context<Self>) -> AnyElement {
        scroll("ed-captions", div().px_3().py_2().child(self.captions_tab(cx)))
    }

    /// The picked clip's words: cut by its transcript.
    pub(super) fn words_pane(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let picked = self.selected.and_then(|id| {
            let s = self.view()?;
            let c = s.clip(id)?.clone();
            let m = s.media(c.media)?.clone();
            (m.kind == MediaKind::Audio || !m.audio.is_empty()).then_some((c, m))
        });
        match picked {
            Some((c, m)) => {
                scroll("ed-words", self.words_section(&c, &m, div().flex().flex_col().gap_2().px_3().py_2(), cx))
            }
            None => empty("Pick a clip with sound to see its words."),
        }
    }

    /// Every change since the project opened, by name: one picked goes back (or forward) to it.
    pub(super) fn history_pane(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let Some(project) = self.project.as_ref().map(|p| p.id) else { return empty("No project open") };
        // the steps' names, worked out again only when a step is made, undone or redone
        let key = (project, self.canvas, self.revision, self.undo.len(), self.redo.len());
        if self.history_names.as_ref().is_none_or(|(k, _)| *k != key) {
            let Some(current) = self.version() else { return empty("No project open") };
            // the states in order: the undo stack, now, then the redo stack (its top is next)
            let mut states: Vec<&Version> = self.undo.iter().collect();
            states.push(&current);
            states.extend(self.redo.iter().rev());
            let names = std::iter::once(SharedString::from("Opened"))
                .chain(states.windows(2).map(|w| change_name(w[0], w[1]).into()))
                .collect();
            self.history_names = Some((key, names));
        }
        let now = self.undo.len();
        let names = self.history_names.as_ref().map(|(_, n)| n.clone()).unwrap_or_default();
        let mut list = div().flex().flex_col().py_1();
        for (i, name) in names.into_iter().enumerate() {
            let (current, ahead) = (i == now, i > now);
            let steps = i as i64 - now as i64;
            list = list.child(
                div()
                    .id(("ed-history", i))
                    .flex()
                    .items_center()
                    .gap_2()
                    .h(px(28.))
                    .px_3()
                    .cursor_pointer()
                    .text_size(px(12.))
                    .text_color(if ahead { tok::text_tertiary() } else { tok::text() })
                    .when(current, |d| d.bg(tok::bg_selected()))
                    .hover(|d| d.bg(tok::bg_selected()))
                    .child(div().w(px(6.)).h(px(6.)).rounded_full().when(current, |d| d.bg(tok::text())))
                    .child(div().flex_1().min_w_0().overflow_hidden().text_ellipsis().whitespace_nowrap().child(name))
                    .on_click(cx.listener(move |this, _, _, cx| this.history_step(steps, cx))),
            );
        }
        scroll("ed-history-list", list)
    }

    /// Back (negative) or forward through the changes.
    fn history_step(&mut self, steps: i64, cx: &mut Context<Self>) {
        for _ in 0..steps.unsigned_abs() {
            self.undo(steps < 0, cx);
        }
    }

    /// The markers, in time: each with its colour (a click changes it), its name (a double-click
    /// types it), where it is (a click goes there), its length and ×.
    pub(super) fn markers_pane(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let markers = self.seq().map(|s| s.markers.clone()).unwrap_or_default();
        if markers.is_empty() {
            return empty("No markers");
        }
        const COLOURS: [u32; 6] = [0xFBBF24, 0xF87171, 0x34D399, 0x60A5FA, 0xA78BFA, 0xF472B6];
        let near = (6.0 / self.pps() * 1000.0) as u64;
        let mut list = div().flex().flex_col().py_1();
        for (n, m) in markers.into_iter().enumerate() {
            let at = m.at_ms;
            let here = self.playhead >= at.saturating_sub(near) && self.playhead <= m.end_ms() + near;
            let colour = m.colour.unwrap_or(COLOURS[0]);
            let naming = self.marker_naming.as_ref().filter(|(t, _)| *t == at).map(|(_, i)| i.clone());
            let name = if m.name.is_empty() { format!("Marker {}", n + 1) } else { m.name.clone() };
            let len = crate::number_field::Field {
                key: SharedString::from(format!("ed-marker-len-{n}")),
                label: ui::icon("move-horizontal").size(px(11.)).into_any_element(),
                value: m.len_ms as f32 / 1000.0,
                text: if m.len_ms == 0 { "point".into() } else { format!("{:.1} s", m.len_ms as f32 / 1000.0) },
                step: 0.05,
                snap: 0.1,
                reset: Some(0.0),
                apply: Rc::new(move |this: &mut Self, v, cx| {
                    this.change(
                        |s| {
                            if let Some(m) = s.markers.iter_mut().find(|m| m.at_ms == at) {
                                m.len_ms = (v.max(0.0) * 1000.0) as u64
                            }
                        },
                        cx,
                    )
                }),
            };
            list = list.child(
                div()
                    .id(("ed-marker", n))
                    .group("ed-marker-row")
                    .flex()
                    .items_center()
                    .gap_2()
                    .h(px(32.))
                    .px_3()
                    .text_size(px(12.))
                    .when(here, |d| d.bg(tok::bg_selected()))
                    .child(
                        div()
                            .id(("ed-marker-colour", n))
                            .size(px(14.))
                            .rounded_full()
                            .cursor_pointer()
                            .bg(rgb(colour))
                            .tooltip(ui::tip("Its colour"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let next = COLOURS
                                    [(COLOURS.iter().position(|c| *c == colour).unwrap_or(0) + 1) % COLOURS.len()];
                                this.change(
                                    |s| {
                                        if let Some(m) = s.markers.iter_mut().find(|m| m.at_ms == at) {
                                            m.colour = Some(next)
                                        }
                                    },
                                    cx,
                                );
                            })),
                    )
                    .child(match naming {
                        Some(input) => div()
                            .flex_1()
                            .min_w_0()
                            .child(gpui_kit::component::input::Input::new(&input).xsmall())
                            .into_any_element(),
                        None => div()
                            .id(("ed-marker-name", n))
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .cursor_pointer()
                            .text_color(if m.name.is_empty() { tok::text_secondary() } else { tok::text() })
                            .child(name)
                            .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                                if ev.click_count() == 2 {
                                    this.start_naming_marker(at, window, cx);
                                } else {
                                    this.seek(at, cx);
                                }
                            }))
                            .into_any_element(),
                    })
                    .child(div().w(px(84.)).flex_none().child(crate::number_field::field(&self.number_fields, len, cx)))
                    .child(
                        div()
                            .w(px(44.))
                            .flex_none()
                            .font_family(crate::ui::MONO)
                            .text_color(tok::text_secondary())
                            .child(short(at)),
                    )
                    .child(
                        div()
                            .id(("ed-marker-x", n))
                            .invisible()
                            .group_hover("ed-marker-row", |d| d.visible())
                            .child(ui::icon("x").size(px(12.)).text_color(tok::text_secondary()))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.change(|s| s.markers.retain(|m| m.at_ms != at), cx);
                            })),
                    ),
            );
        }
        scroll("ed-markers", list)
    }

    /// A marker's name typed in its row.
    fn start_naming_marker(&mut self, at: u64, window: &mut Window, cx: &mut Context<Self>) {
        let name = self
            .seq()
            .and_then(|s| s.markers.iter().find(|m| m.at_ms == at))
            .map(|m| m.name.clone())
            .unwrap_or_default();
        let input = cx.new(|cx| gpui_kit::component::input::InputState::new(window, cx).placeholder("Name"));
        input.update(cx, |s, cx| {
            s.set_value(name, window, cx);
            s.focus(window, cx);
        });
        let sub =
            cx.subscribe_in(&input, window, move |this, input, ev: &gpui_kit::component::input::InputEvent, _, cx| {
                if matches!(
                    ev,
                    gpui_kit::component::input::InputEvent::PressEnter { .. }
                        | gpui_kit::component::input::InputEvent::Blur
                ) {
                    let typed = input.read(cx).value().trim().to_string();
                    this.marker_naming = None;
                    this.change(
                        |s| {
                            if let Some(m) = s.markers.iter_mut().find(|m| m.at_ms == at) {
                                m.name = typed
                            }
                        },
                        cx,
                    );
                    cx.notify();
                }
            });
        self._subscriptions.push(sub);
        self.marker_naming = Some((at, input));
        cx.notify();
    }

    /// The mixer: a strip per track with sound, and the master (editor/mixer).
    pub(super) fn mixer_pane(&mut self, cx: &mut Context<Self>) -> AnyElement {
        if self.project.is_none() {
            return empty("No project open");
        }
        self.mixer_panel(cx)
    }

    /// The export running, and those finished since the Editor opened.
    pub(super) fn exports_pane(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let mut list = div().flex().flex_col().gap_1().p_3();
        if let Some(p) = self.exporting {
            list = list.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .child(
                        div()
                            .flex()
                            .text_size(px(12.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .child(self.project.as_ref().map_or("Export".into(), |p| p.name.clone())),
                            )
                            .child(
                                div().flex_none().text_color(tok::text_secondary()).child(format!("{:.0}%", p * 100.0)),
                            ),
                    )
                    .child(
                        div().h(px(4.)).rounded_full().bg(tok::bg_raised()).child(
                            div().h_full().rounded_full().bg(tok::accent_primary()).w(relative(p.clamp(0.0, 1.0))),
                        ),
                    ),
            );
        }
        for (n, done) in self.exports_done.iter().enumerate().rev() {
            list = list.child(match done {
                Ok(path) => {
                    let (file, reveal) =
                        (path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(), path.clone());
                    div()
                        .id(("ed-exported", n))
                        .flex()
                        .items_center()
                        .gap_2()
                        .h(px(28.))
                        .text_size(px(12.))
                        .child(ui::icon("check").size(px(12.)).text_color(tok::accent_primary()))
                        .child(
                            div().flex_1().min_w_0().overflow_hidden().text_ellipsis().whitespace_nowrap().child(file),
                        )
                        .child(
                            Button::new(("ed-exported-show", n))
                                .label("Show")
                                .xsmall()
                                .ghost()
                                .on_click(move |_, _, cx| cx.reveal_path(&reveal)),
                        )
                }
                Err(e) => div()
                    .id(("ed-exported", n))
                    .flex()
                    .items_center()
                    .gap_2()
                    .min_h(px(28.))
                    .text_size(px(12.))
                    .text_color(tok::text_secondary())
                    .child(ui::icon("triangle-alert").flex_none().size(px(12.)))
                    .child(div().flex_1().min_w_0().child(format!("Stopped: {e}"))),
            });
        }
        if self.exporting.is_none() && self.exports_done.is_empty() {
            return empty("No exports yet");
        }
        let _ = cx;
        scroll("ed-exports", list)
    }
}

/// A track's name, or what it is ("Video 2", "Sound 1").
pub(super) fn track_name(seq: &Sequence, i: usize) -> String {
    let t = &seq.tracks[i];
    if let Some(n) = t.name.as_ref().filter(|n| !n.trim().is_empty()) {
        return n.clone();
    }
    // (video tracks count up from the bottom one, as editors number them; sound down from the top)
    let n = match t.kind {
        TrackKind::Video => seq.tracks[i..].iter().filter(|x| x.kind == t.kind).count(),
        TrackKind::Audio => seq.tracks[..=i].iter().filter(|x| x.kind == t.kind).count(),
    };
    match t.kind {
        TrackKind::Video => format!("Video {n}"),
        TrackKind::Audio => format!("Sound {n}"),
    }
}

/// A panel's body, scrolling.
fn scroll(id: &'static str, body: impl IntoElement) -> AnyElement {
    div().id(id).size_full().scroll_y(id).child(body).into_any_element()
}

/// A panel with nothing to show yet: one short line, in the middle.
fn empty(text: &'static str) -> AnyElement {
    div().size_full().flex().items_center().justify_center().child(line(text)).into_any_element()
}

impl EditSession {
    /// The media panel's search and its kinds (All, Takes, Video, Sound, Pictures).
    pub(super) fn media_filters(&self, cx: &mut Context<Self>) -> Div {
        use super::MediaFilter;
        let mut chips = div().flex().flex_wrap().gap_1().pt_2();
        for (n, (name, kind)) in [
            ("All", MediaFilter::All),
            ("Takes", MediaFilter::Takes),
            ("Video", MediaFilter::Video),
            ("Sound", MediaFilter::Sound),
            ("Pictures", MediaFilter::Pictures),
        ]
        .into_iter()
        .enumerate()
        {
            let on = self.media_kind == kind;
            chips = chips.child(
                div()
                    .id(("ed-media-kind", n))
                    .h(px(24.))
                    .px_2p5()
                    .flex()
                    .items_center()
                    .rounded(px(12.))
                    .cursor_pointer()
                    .text_size(px(12.))
                    .when(on, |d| d.bg(tok::text()).text_color(tok::bg_app()))
                    .when(!on, |d| {
                        d.bg(tok::bg_raised()).text_color(tok::text_secondary()).hover(|d| d.text_color(tok::text()))
                    })
                    .child(name)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.media_kind = kind;
                        cx.notify();
                    })),
            );
        }
        div()
            .flex()
            .flex_col()
            .pt_1()
            .children(self.media_search.as_ref().map(|i| {
                gpui_kit::component::input::Input::new(i)
                    .small()
                    .prefix(ui::icon("search").size(px(13.)).text_color(tok::text_tertiary()))
            }))
            .child(chips)
    }
}

impl EditSession {
    /// A medium into a bin (`None`: out of its bin).
    pub(super) fn set_bin(&mut self, id: lightair_model::Id, bin: Option<String>, cx: &mut Context<Self>) {
        self.change_project(
            |p| {
                if let Some(m) = p.media.iter_mut().find(|m| m.id == id) {
                    m.bin = bin.filter(|b| !b.trim().is_empty());
                }
            },
            cx,
        );
    }

    /// A new bin's name (or a medium's tags, comma-separated) typed at the top of the media panel.
    pub(super) fn start_media_naming(
        &mut self,
        id: lightair_model::Id,
        tags: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use gpui_kit::component::input::{InputEvent, InputState};
        let current = if tags { self.medium(id).map(|m| m.tags.join(", ")).unwrap_or_default() } else { String::new() };
        let input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(if tags { "Tags, separated by commas" } else { "New bin's name" })
        });
        input.update(cx, |s, cx| {
            s.set_value(current, window, cx);
            s.focus(window, cx);
        });
        let sub = cx.subscribe_in(&input, window, move |this, input, ev: &InputEvent, _, cx| match ev {
            InputEvent::PressEnter { .. } => {
                let typed = input.read(cx).value().trim().to_string();
                this.media_naming = None;
                if tags {
                    let list: Vec<String> =
                        typed.split(',').map(|t| t.trim().to_string()).filter(|t| !t.is_empty()).collect();
                    this.change_project(
                        |p| {
                            if let Some(m) = p.media.iter_mut().find(|m| m.id == id) {
                                m.tags = list
                            }
                        },
                        cx,
                    );
                } else if !typed.is_empty() {
                    this.set_bin(id, Some(typed), cx);
                }
                cx.notify();
            }
            InputEvent::Blur => {
                this.media_naming = None;
                cx.notify();
            }
            _ => {}
        });
        self._subscriptions.push(sub);
        self.media_naming = Some((id, tags, input));
        cx.notify();
    }
}
