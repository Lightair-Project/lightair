//! Markers (docs/plans/editor-timeline-extras.md, E2-02): timeline markers on the ruler and clip
//! markers on their clips (flags), a popover to name, colour, lengthen and annotate one, and the
//! Markers panel listing both kinds in time order with a search over names and notes.
//!
//! `M` marks the playhead: on the picked clip when there is one (a clip marker, which goes with
//! the clip), else on the timeline; ⇧M marks the other kind; on top of a marker it opens its
//! popover.

use std::rc::Rc;

use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};

use super::docked::{clip_name, empty, scroll};
use super::*;
use lightair_render::sequence::{ClipMarker, Marker};

/// The six marker colours (red, orange, yellow, green, blue, purple), yellow by default.
pub(super) const COLOURS: [u32; 6] = [0xF87171, 0xFB923C, 0xFBBF24, 0x34D399, 0x60A5FA, 0xA78BFA];
const DEFAULT: u32 = 0xFBBF24;

/// Which marker: a timeline marker (by its time), or a clip's (the clip, and its time on the
/// clip's medium).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum MarkerRef {
    Timeline(u64),
    Clip(Id, u64),
}

/// A marker as the panel and the popover show it.
#[derive(Clone, Debug)]
pub(super) struct Row {
    pub r: MarkerRef,
    /// Where it is on the timeline (ms).
    pub time: u64,
    pub name: String,
    pub colour: u32,
    /// Its length as stored (timeline ms; a clip marker's, ms of its medium).
    pub len_ms: u64,
    pub note: String,
    /// The clip it belongs to.
    pub clip: Option<String>,
}

/// The popover open on a marker.
pub(super) struct Open {
    r: MarkerRef,
    /// Where it opened (window points).
    at: Point<Pixels>,
    name: Entity<InputState>,
    note: Entity<TextareaState>,
    _subs: Vec<Subscription>,
}

/// What the Markers panel and popover keep.
#[derive(Default)]
pub(super) struct Ui {
    open: Option<Open>,
    /// The marker picked (its row and its flag are marked).
    sel: Option<MarkerRef>,
    search: Option<Entity<InputState>>,
    /// A popover to open at the next draw (a key can't make its fields: they need the window).
    pending: Option<(MarkerRef, Point<Pixels>)>,
}

/// A marker's fields changed in place.
fn with_marker(s: &mut SeqMut, r: MarkerRef, f: impl FnOnce(&mut String, &mut Option<u32>, &mut u64, &mut String)) {
    match r {
        MarkerRef::Timeline(at) => {
            if let Some(m) = s.markers.iter_mut().find(|m| m.at_ms == at) {
                f(&mut m.name, &mut m.colour, &mut m.len_ms, &mut m.note);
            }
        }
        MarkerRef::Clip(id, at) => {
            if let Some(m) = s.clip_mut(id).and_then(|c| c.markers.iter_mut().find(|m| m.at_ms == at)) {
                f(&mut m.name, &mut m.colour, &mut m.len_ms, &mut m.note);
            }
        }
    }
}

impl EditSession {
    /// Every marker of the canvas shown, in time order.
    pub(super) fn marker_rows(&self) -> Vec<Row> {
        let (Some(seq), Some(view)) = (self.seq(), self.view()) else { return Vec::new() };
        let mut v: Vec<Row> = seq
            .markers
            .iter()
            .map(|m| Row {
                r: MarkerRef::Timeline(m.at_ms),
                time: m.at_ms,
                name: m.name.clone(),
                colour: m.colour.unwrap_or(DEFAULT),
                len_ms: m.len_ms,
                note: m.note.clone(),
                clip: None,
            })
            .collect();
        for c in seq.tracks.iter().flat_map(|t| t.clips.iter()) {
            for m in &c.markers {
                if let Some(time) = c.marker_time(m) {
                    v.push(Row {
                        r: MarkerRef::Clip(c.id, m.at_ms),
                        time,
                        name: m.name.clone(),
                        colour: m.colour.unwrap_or(DEFAULT),
                        len_ms: m.len_ms,
                        note: m.note.clone(),
                        clip: Some(clip_name(&view, c)),
                    });
                }
            }
        }
        v.sort_by_key(|r| r.time);
        v
    }

    fn marker_row(&self, r: MarkerRef) -> Option<Row> {
        self.marker_rows().into_iter().find(|row| row.r == r)
    }

    /// A marker's fields changed (one undo step).
    fn set_marker(&mut self, r: MarkerRef, f: impl FnOnce(&mut String, &mut Option<u32>, &mut u64, &mut String), cx: &mut Context<Self>) {
        self.change(|s| with_marker(s, r, f), cx);
    }

    /// A marker taken away.
    fn delete_marker(&mut self, r: MarkerRef, cx: &mut Context<Self>) {
        if self.markers_ui.sel == Some(r) {
            self.markers_ui.sel = None;
        }
        self.change(
            |s| match r {
                MarkerRef::Timeline(at) => s.markers.retain(|m| m.at_ms != at),
                MarkerRef::Clip(id, at) => {
                    if let Some(c) = s.clip_mut(id) {
                        c.markers.retain(|m| m.at_ms != at);
                    }
                }
            },
            cx,
        );
    }

    /// `M` (or ⇧M with `other`): a marker at the playhead. On top of one, its popover opens
    /// instead. A picked clip under the playhead gets a clip marker, else the timeline a
    /// timeline marker; ⇧M swaps them.
    pub(super) fn add_marker_here(&mut self, other: bool, cx: &mut Context<Self>) {
        let (t, near) = (self.playhead, (6.0 / self.pps() * 1000.0) as u64);
        let on_clip = self.selected.and_then(|id| self.seq().and_then(|s| s.clip(id).cloned())).filter(|c| c.source_at(t).is_some());
        let want_clip = on_clip.is_some() != other;
        // one already there: its popover
        let rows = self.marker_rows();
        if let Some(row) = rows.iter().find(|r| r.time.abs_diff(t) <= near && matches!(r.r, MarkerRef::Clip(..)) == want_clip) {
            let (r, at) = (row.r, self.marker_anchor(row.time));
            self.markers_ui.sel = Some(r);
            self.markers_ui.pending = Some((r, at));
            cx.notify();
            return;
        }
        if want_clip {
            let Some(c) = on_clip.or_else(|| self.selected.and_then(|id| self.seq().and_then(|s| s.clip(id).cloned()))) else {
                self.note = Some("Pick a clip to mark it.".into());
                cx.notify();
                return;
            };
            let Some(src) = c.source_at(t) else {
                self.note = Some("The playhead isn't on the clip.".into());
                cx.notify();
                return;
            };
            let id = c.id;
            self.change(
                |s| {
                    if let Some(c) = s.clip_mut(id) {
                        c.markers.push(ClipMarker::at(src));
                        c.markers.sort_by_key(|m| m.at_ms);
                    }
                },
                cx,
            );
            self.markers_ui.sel = Some(MarkerRef::Clip(id, src));
        } else {
            self.change(|s| s.add_marker(Marker::at(t)), cx);
            self.markers_ui.sel = Some(MarkerRef::Timeline(t));
        }
        cx.notify();
    }

    /// Where a marker's popover opens: under the ruler at its time (window points).
    fn marker_anchor(&self, time: u64) -> Point<Pixels> {
        let b = self.timeline_bounds.borrow().unwrap_or_default();
        point(b.origin.x + px(HEADER_W + self.x_of(time) + 6.0), b.origin.y + px(RULER_H + 4.0))
    }

    /// The popover on a marker: name, colour, length, note, and Delete.
    pub(super) fn open_marker(&mut self, r: MarkerRef, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        self.close_marker(cx);
        let Some(row) = self.marker_row(r) else { return };
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("Name"));
        name.update(cx, |s, cx| {
            s.set_value(row.name.clone(), window, cx);
            s.focus(window, cx);
        });
        let note = cx.new(|cx| TextareaState::new(window, cx).auto_grow(2, 6).placeholder("Note"));
        note.update(cx, |s, cx| s.set_value(row.note.clone(), window, cx));
        let subs = vec![
            cx.subscribe_in(&name, window, |this, _, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                    this.commit_marker_text(cx);
                }
            }),
            cx.subscribe_in(&note, window, |this, _, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Blur) {
                    this.commit_marker_text(cx);
                }
            }),
        ];
        self.markers_ui.sel = Some(r);
        self.markers_ui.open = Some(Open { r, at, name, note, _subs: subs });
        cx.notify();
    }

    /// What was typed in the popover, kept.
    fn commit_marker_text(&mut self, cx: &mut Context<Self>) {
        let Some(o) = &self.markers_ui.open else { return };
        let (r, name, note) = (o.r, o.name.read(cx).value().trim().to_string(), o.note.read(cx).value().to_string());
        let Some(row) = self.marker_row(r) else { return };
        if row.name != name || row.note != note {
            self.set_marker(
                r,
                |n, _, _, t| {
                    *n = name;
                    *t = note;
                },
                cx,
            );
        }
    }

    pub(super) fn close_marker(&mut self, cx: &mut Context<Self>) {
        if self.markers_ui.open.is_some() {
            self.commit_marker_text(cx);
            self.markers_ui.open = None;
            cx.notify();
        }
    }

    /// A marker's popover (over every panel), when open.
    pub(super) fn marker_popover(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        if let Some((r, at)) = self.markers_ui.pending.take() {
            self.open_marker(r, at, window, cx);
        }
        let (r, at, name, note) = {
            let o = self.markers_ui.open.as_ref()?;
            (o.r, o.at, o.name.clone(), o.note.clone())
        };
        let Some(row) = self.marker_row(r) else {
            self.markers_ui.open = None;
            return None;
        };
        let swatches = COLOURS.iter().enumerate().fold(div().flex().items_center().gap_2(), |d, (n, c)| {
            let c = *c;
            d.child(
                div()
                    .id(("ed-marker-swatch", n))
                    .size(px(18.))
                    .rounded_full()
                    .cursor_pointer()
                    .bg(rgb(c))
                    .border_2()
                    .border_color(if row.colour == c { tok::text() } else { rgba(0x00000000).into() })
                    .on_click(cx.listener(move |this, _, _, cx| this.set_marker(r, |_, col, _, _| *col = Some(c), cx))),
            )
        });
        let len = crate::number_field::Field {
            key: SharedString::from("ed-marker-len"),
            label: ui::icon("move-horizontal").size(px(11.)).into_any_element(),
            value: row.len_ms as f32 / 1000.0,
            text: if row.len_ms == 0 { "point".into() } else { format!("{:.2} s", row.len_ms as f32 / 1000.0) },
            step: 0.05,
            snap: 0.05,
            reset: Some(0.0),
            apply: Rc::new(move |this: &mut Self, v, cx| this.set_marker(r, |_, _, l, _| *l = (v.max(0.0) * 1000.0) as u64, cx)),
        };
        let card = div()
            .id("ed-marker-popover")
            .occlude()
            .w(px(280.))
            .p_3()
            .flex()
            .flex_col()
            .gap_3()
            .rounded(px(10.))
            .bg(tok::bg_raised())
            .border_1()
            .border_color(tok::border())
            .shadow_lg()
            .text_size(px(12.))
            .text_color(tok::text())
            .on_mouse_down_out(cx.listener(|this, _, _, cx| this.close_marker(cx)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().size(px(10.)).flex_none().rounded_full().bg(rgb(row.colour)))
                    .child(div().flex_1().min_w_0().child(Input::new(&name).xsmall()))
                    .child(div().flex_none().font_family(crate::ui::MONO).text_color(tok::text_secondary()).child(self.tc(row.time))),
            )
            .child(swatches)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().text_color(tok::text_secondary()).child("Length"))
                    .child(ui::info("ed-marker-len-info", "Make it cover a stretch, such as a part to cut or a chapter."))
                    .child(div().flex_1())
                    .child(div().w(px(96.)).child(crate::number_field::field(&self.number_fields, len, cx))),
            )
            .child(Textarea::new(&note).small())
            .when_some(row.clip.clone(), |d, clip| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .text_color(tok::text_secondary())
                        .child(ui::icon("clapperboard").size(px(11.)))
                        .child(div().min_w_0().truncate().child(format!("On clip: {clip}"))),
                )
            })
            .child(
                div().flex().justify_end().child(
                    Button::new("ed-marker-delete").label("Delete").icon(ui::icon("trash")).xsmall().ghost().on_click(cx.listener(
                        move |this, _, _, cx| {
                            this.markers_ui.open = None;
                            this.delete_marker(r, cx);
                        },
                    )),
                ),
            );
        Some(div().absolute().size_0().child(deferred(anchored().position(at).anchor(Anchor::TopLeft).snap_to_window_with_margin(px(8.)).child(card)).with_priority(2)).into_any_element())
    }

    /// The ruler's flag for a timeline marker: a click goes there and picks it, a double-click
    /// opens its popover.
    pub(super) fn ruler_flag(&self, n: usize, m: &Marker, x: f32, len: f32, cx: &mut Context<Self>) -> AnyElement {
        let (at, colour) = (m.at_ms, m.colour.unwrap_or(DEFAULT));
        let r = MarkerRef::Timeline(at);
        let picked = self.markers_ui.sel == Some(r);
        div()
            .id(("ed-ruler-marker", n))
            .absolute()
            .top(px(2.))
            .left(px(x - 5.0))
            .h(px(16.))
            .flex()
            .items_center()
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(div().p_0p5().rounded(px(3.)).when(picked, |d| d.bg(tok::bg_selected())).child(ui::icon("flag").size(px(11.)).text_color(rgb(colour))))
            .when(len > 1.0, |d| d.child(div().h(px(4.)).w(px(len - 6.0)).rounded_full().bg(rgb(colour).opacity(0.6))))
            .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                this.markers_ui.sel = Some(r);
                if ev.click_count() == 2 {
                    this.open_marker(r, ev.position(), window, cx);
                } else {
                    this.seek(at, cx);
                }
            }))
            .into_any_element()
    }

    /// A clip's markers as small flags on it (`x` and `w`: where it is and how wide).
    pub(super) fn clip_flags(&self, c: &lightair_render::sequence::Clip, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let pps = self.pps();
        c.markers
            .iter()
            .filter_map(|m| {
                let at = c.marker_time(m)?;
                let x = (at - c.start_ms) as f32 / 1000.0 * pps;
                let (cid, src) = (c.id, m.at_ms);
                let r = MarkerRef::Clip(cid, src);
                let picked = self.markers_ui.sel == Some(r);
                Some(
                    div()
                        .id(SharedString::from(format!("ed-cflag-{cid:?}-{src}")))
                        .absolute()
                        .top(px(1.))
                        .left(px((x - 3.0).max(0.0)))
                        .p_0p5()
                        .rounded(px(3.))
                        .cursor_pointer()
                        .when(picked, |d| d.bg(rgba(0x000000A0)))
                        .child(ui::icon("flag").size(px(11.)).text_color(rgb(m.colour.unwrap_or(DEFAULT))))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                            this.markers_ui.sel = Some(r);
                            if ev.click_count() == 2 {
                                this.open_marker(r, ev.position(), window, cx);
                            } else if let Some(c) = this.seq().and_then(|s| s.clip(cid)).cloned() {
                                if let Some(t) = c.marker_time(&ClipMarker::at(src)) {
                                    this.seek(t, cx);
                                }
                            }
                        }))
                        .into_any_element(),
                )
            })
            .collect()
    }

    /// The Markers panel: the count, a search over names and notes, and every marker in time
    /// order (a click goes there, a double-click edits it).
    pub(super) fn markers_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if self.markers_ui.search.is_none() {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder("Search names and notes"));
            let sub = cx.subscribe(&input, |_, _, _: &InputEvent, cx| cx.notify());
            self._subscriptions.push(sub);
            self.markers_ui.search = Some(input);
        }
        let search = self.markers_ui.search.clone().unwrap();
        let rows = self.marker_rows();
        if rows.is_empty() {
            return empty("No markers");
        }
        let total = rows.len();
        let q = search.read(cx).value().trim().to_lowercase();
        let near = (6.0 / self.pps() * 1000.0) as u64;
        let sel = self.markers_ui.sel;
        // the one nearest the playhead is marked while nothing is picked
        let rows: Vec<(usize, Row)> = rows
            .into_iter()
            .enumerate()
            .filter(|(_, r)| q.is_empty() || r.name.to_lowercase().contains(&q) || r.note.to_lowercase().contains(&q))
            .collect();
        let mut list = div().flex().flex_col().py_1();
        for (n, row) in rows {
            let r = row.r;
            let here = sel == Some(r) || (sel.is_none() && self.playhead >= row.time.saturating_sub(near) && self.playhead <= row.time + near);
            let title = if row.name.is_empty() { format!("Marker {}", n + 1) } else { row.name.clone() };
            let first = row.note.lines().next().unwrap_or("").to_string();
            let time = row.time;
            list = list.child(
                div()
                    .id(("ed-marker", n))
                    .group("ed-marker-row")
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_1()
                    .min_h(px(32.))
                    .text_size(px(12.))
                    .cursor_pointer()
                    .when(here, |d| d.bg(tok::bg_selected()))
                    .hover(|d| d.bg(tok::bg_selected()))
                    .child(div().size(px(10.)).flex_none().rounded_full().bg(rgb(row.colour)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .child(
                                        div()
                                            .min_w_0()
                                            .truncate()
                                            .text_color(if row.name.is_empty() { tok::text_secondary() } else { tok::text() })
                                            .child(title),
                                    )
                                    .when(row.clip.is_some(), |d| d.child(ui::icon("clapperboard").size(px(10.)).text_color(tok::text_tertiary()))),
                            )
                            .when(!first.is_empty(), |d| d.child(div().min_w_0().truncate().text_size(px(11.)).text_color(tok::text_tertiary()).child(first))),
                    )
                    .child(div().flex_none().font_family(crate::ui::MONO).text_color(tok::text_secondary()).child(self.tc(time)))
                    .child(
                        div()
                            .id(("ed-marker-x", n))
                            .invisible()
                            .group_hover("ed-marker-row", |d| d.visible())
                            .child(ui::icon("x").size(px(12.)).text_color(tok::text_secondary()))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.delete_marker(r, cx);
                            })),
                    )
                    .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                        this.markers_ui.sel = Some(r);
                        this.seek(time, cx);
                        if ev.click_count() == 2 {
                            this.open_marker(r, ev.position(), window, cx);
                        }
                    })),
            );
        }
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .px_3()
                    .pt_2()
                    .pb_1()
                    .child(div().text_size(px(11.)).text_color(tok::text_secondary()).child(if total == 1 { "1 marker".to_string() } else { format!("{total} markers") }))
                    .child(Input::new(&search).xsmall()),
            )
            .child(div().flex_1().min_h_0().child(scroll("ed-markers", list)))
            .into_any_element()
    }

    /// For the check driver: a marker made (`clip` on the first clip, else on the timeline) with a
    /// note, and its popover opened.
    pub fn check_marker(&mut self, what: &str, window: &mut Window, cx: &mut Context<Self>) {
        let first = self.seq().and_then(|s| s.tracks.iter().flat_map(|t| t.clips.iter()).next().map(|c| (c.id, c.start_ms, c.len_ms())));
        match what.split_whitespace().next().unwrap_or("") {
            "add" => {
                if let Some((id, start, len)) = first {
                    self.pick_only(Some(id));
                    self.playhead = start + len / 3;
                    self.add_marker_here(false, cx);
                    self.playhead = start + len * 2 / 3;
                    self.add_marker_here(true, cx);
                    self.playhead = start + len / 2;
                    self.add_marker_here(true, cx);
                    let rows = self.marker_rows();
                    let notes = ["Check the colour here", "", "Chapter: the reveal\nSecond line"];
                    for (row, note) in rows.iter().zip(notes) {
                        self.set_marker(row.r, |n, c, l, t| {
                            *n = format!("Beat {}", row.time / 100);
                            *c = Some(COLOURS[(row.time as usize / 100) % 6]);
                            *l = if matches!(row.r, MarkerRef::Timeline(_)) { 1500 } else { 0 };
                            *t = note.to_string();
                        }, cx);
                    }
                }
            }
            "open" => {
                let first = self.marker_rows().into_iter().next();
                if let Some(row) = first {
                    let at = self.marker_anchor(row.time);
                    self.open_marker(row.r, at, window, cx);
                }
            }
            "close" => self.close_marker(cx),
            _ => {}
        }
        cx.notify();
    }
}
