//! The zoom track, as Screen Studio has it: a lane above the tracks with the project's zooms as
//! blocks where they play. A zoom magnifies the whole canvas (every layer, as the frame is
//! composed; lightair-render's `Sequence::zooms`, timeline time). The header's + adds one at the
//! playhead (over a video, picture or take); a press on the lane's empty space only moves the
//! playhead there. A block is picked with a click, moved by dragging it and
//! lengthened by its edges. A zoom either follows the pointer (of a take under it: it needs the
//! take's input log) or shows a region: with a region zoom picked, the player shows the whole
//! frame with the region on it, to drag (inside it to move it, a corner to size it, elsewhere to
//! draw a new one; `stage.rs`). The inspector sets how far it zooms and which of the two it is.
//! A take's own zooms (its look's, the automatic ones) are moved onto the track when it's in a
//! project (`Sequence::absorb_take_zooms`), so the track is where every zoom is.

use super::looks::with_hint;
use super::*;
use gpui_kit::component::menu::PopupMenu;
use lightair_render::edit::{Focus, Loupe, Zoom};

pub(super) const ZOOM_H: f32 = 34.0;
/// A zoom at least this long (ms).
const SHORTEST: u64 = 300;
/// The magnifications a loupe offers (hundredths).
const LOUPE_SCALES: [i32; 5] = [150, 200, 250, 300, 400];
/// A new zoom's length (ms).
const NEW_LEN: u64 = 2_000;

/// Which part of a zoom block is dragged.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum ZoomPart {
    /// The whole block, held `grab` ms after its start.
    Body {
        grab: u64,
    },
    Start,
    End,
}

impl EditSession {
    /// Where a medium's clips are on the picture tracks (timeline ms).
    pub(super) fn spans_of(&self, media: Id) -> Vec<(u64, u64)> {
        let Some(s) = self.seq() else { return Vec::new() };
        s.tracks
            .iter()
            .filter(|t| t.kind == TrackKind::Video)
            .flat_map(|t| &t.clips)
            .filter(|c| c.media == media && c.content.is_none())
            .map(|c| (c.start_ms, c.end_ms()))
            .collect()
    }

    /// How many zooms play over a medium's clips (a take's inspector says).
    pub(super) fn zooms_over(&self, media: Id) -> usize {
        let spans = self.spans_of(media);
        self.zooms().iter().filter(|z| spans.iter().any(|(a, b)| z.start_ms < *b && *a < z.end_ms)).count()
    }

    /// Where the tracks start, from the timeline's top: under the ruler and the lanes tray
    /// (its bar and its lanes as shown: editor/lanes_tray).
    pub(super) fn tracks_top(&self) -> f32 {
        RULER_H + self.tray_h()
    }

    /// A video, picture or take on a picture track: there's something to zoom.
    pub(super) fn has_zoomable(&self) -> bool {
        !self.zoomable_spans().is_empty()
    }

    /// The pictured clips' spans on the timeline (where zooms can go).
    fn zoomable_spans(&self) -> Vec<(u64, u64)> {
        let Some(s) = self.view() else { return Vec::new() };
        s.tracks
            .iter()
            .filter(|t| t.kind == TrackKind::Video && !t.hidden)
            .flat_map(|t| &t.clips)
            .filter(|c| {
                c.is_scene() || c.content.is_none()
                    && s.media(c.media).is_some_and(|m| m.studio_take.is_some() || m.kind != MediaKind::Audio)
            })
            .map(|c| (c.start_ms, c.end_ms()))
            .collect()
    }

    /// Whether a take is under timeline time `t` (a zoom there can follow its pointer).
    fn take_under(&self, t: u64) -> bool {
        self.view().is_some_and(|s| {
            s.tracks.iter().filter(|tr| tr.kind == TrackKind::Video && !tr.hidden).flat_map(|tr| &tr.clips).any(|c| {
                // (a scene: a screen in it)
                let inside = || s.compound(c.compound?).map(|k| k.sequence.tracks.iter().flat_map(|t| &t.clips));
                let screen = |c: &lightair_render::sequence::Clip| c.content.is_none() && s.media(c.media).is_some_and(|m| m.studio_take.is_some());
                c.start_ms <= t && t < c.end_ms() && (screen(c) || c.is_scene() && inside().is_some_and(|mut i| i.any(screen)))
            })
        })
    }

    pub(super) fn zooms(&self) -> Vec<Zoom> {
        self.seq().map(|s| s.zooms.clone()).unwrap_or_default()
    }

    pub(super) fn picked_zoom(&self) -> Option<(usize, Zoom)> {
        let (_, i) = self.zoom_sel.filter(|(c, _)| *c == Id::nil())?;
        Some((i, self.seq()?.zooms.get(i)?.clone()))
    }

    fn pick_zoom(&mut self, i: Option<usize>, cx: &mut Context<Self>) {
        if i.is_some() {
            self.pick_only(None);
            self.layout_sel = None;
        }
        self.zoom_sel = i.map(|i| (Id::nil(), i));
        // to the zoom, so what it shows (and its region) is in the player
        if let Some(z) = i.and_then(|i| self.zooms().get(i).cloned())
            && (self.playhead < z.start_ms || self.playhead >= z.end_ms)
        {
            self.seek(z.start_ms + (z.end_ms - z.start_ms) / 2, cx);
        }
        cx.notify();
    }

    /// The picked zoom when it shows a region (set on the player): its place and the zoom.
    pub(super) fn region_zoom(&self) -> Option<(usize, Zoom)> {
        if let Some((_, i, z)) = self.picked_screen_zoom() {
            return matches!(z.focus, Focus::Point { .. }).then_some((i, z));
        }
        let (i, z) = self.picked_zoom()?;
        if matches!(z.focus, Focus::Pointer) && self.take_under((z.start_ms + z.end_ms) / 2) {
            return None;
        }
        Some((i, z))
    }

    /// The player with or without the zooms: without while a zoom's region is being set.
    pub(super) fn sync_zoom_view(&mut self) {
        let hide = self.region_zoom().is_some();
        let clip = self.picked_screen_zoom().filter(|_| hide).map(|(c, _, _)| c.id);
        // (the renderer's copy, locked only when it changes: the render thread holds it too)
        if hide == self.player_zooms_hidden && clip == self.player_clip_zooms_hidden {
            return;
        }
        (self.player_zooms_hidden, self.player_clip_zooms_hidden) = (hide, clip);
        {
            let mut p = self.pending.lock().unwrap();
            p.zooms_hidden = hide;
            p.clip_zooms_hidden = clip;
            p.seq = self.owned();
        }
        self.request(self.playhead);
    }

    /// The box a zoom's region is measured in (result pixels): the whole frame, or the screen it's on.
    pub(super) fn zoom_box(&self) -> Option<(f32, f32, f32, f32)> {
        if let Some((c, _, _)) = self.picked_screen_zoom() {
            return self.screen_box(&c);
        }
        let s = self.seq()?;
        Some((0.0, 0.0, s.size.0 as f32, s.size.1 as f32))
    }

    /// A zoom added at timeline time `t` (over a video, picture or take there), picked.
    pub(super) fn add_zoom_at(&mut self, t: u64, cx: &mut Context<Self>) {
        self.add_zoom_kind_at(t, false, cx)
    }

    /// A zoom, or a loupe, added at timeline time `t`: a loupe starts as a circle, 28 % of the
    /// frame's height, 2×.
    pub(super) fn add_zoom_kind_at(&mut self, t: u64, loupe: bool, cx: &mut Context<Self>) {
        if !self.zoomable_spans().iter().any(|(a, b)| *a <= t && t < *b) {
            self.note = Some("Zooms and loupes go over videos, pictures and takes: put the playhead over one.".into());
            cx.notify();
            return;
        }
        let zooms = self.zooms();
        if let Some(i) = zooms.iter().position(|z| z.start_ms <= t && t < z.end_ms) {
            self.pick_zoom(Some(i), cx);
            return;
        }
        // up to the next zoom and the end
        let total = self.seq().map_or(0, |s| s.duration_ms());
        let next = zooms.iter().map(|z| z.start_ms).filter(|st| *st > t).min().unwrap_or(u64::MAX);
        let end = (t + NEW_LEN).min(next).min(total);
        if end < t + SHORTEST {
            self.note = Some(if loupe { "No room for a loupe there." } else { "No room for a zoom there." }.into());
            cx.notify();
            return;
        }
        // over a take it follows the take's pointer; elsewhere a region, at first the middle
        let focus = if self.take_under(t) { Focus::Pointer } else { Focus::Point { x: 0.5, y: 0.5 } };
        let z = Zoom {
            loupe: loupe.then(Loupe::default),
            ..Zoom::new(t, end, lightair_render::zoom::DEFAULT_SCALE, focus)
        };
        self.change(
            |s| {
                s.zooms.push(z.clone());
                s.zooms.sort_by_key(|z| z.start_ms);
            },
            cx,
        );
        let at = self.zooms().iter().position(|x| *x == z);
        self.pick_zoom(at, cx);
    }

    /// The picked zoom changed (no longer automatic).
    pub(super) fn change_zoom(&mut self, f: impl FnOnce(&mut Zoom), cx: &mut Context<Self>) {
        if self.picked_screen_zoom().is_some() {
            return self.change_screen_zoom(f, cx);
        }
        let Some((_, i)) = self.zoom_sel else { return };
        self.change(
            |s| {
                if let Some(z) = s.zooms.get_mut(i) {
                    f(z);
                    z.auto = false;
                }
            },
            cx,
        );
    }

    /// Deletes the picked zoom: true if there was one.
    pub(super) fn delete_zoom(&mut self, cx: &mut Context<Self>) -> bool {
        let Some((_, i)) = self.zoom_sel.take_if(|(c, _)| *c == Id::nil()) else { return false };
        self.change(
            |s| {
                if i < s.zooms.len() {
                    s.zooms.remove(i);
                }
            },
            cx,
        );
        true
    }

    /// A zoom block dragged to timeline time `t` (`media` and `clip` unused: zooms are the
    /// project's).
    pub(super) fn drag_zoom(&mut self, _media: Id, index: usize, _clip: Id, part: ZoomPart, t: u64) {
        let zooms = self.zooms();
        let Some(z) = zooms.get(index).cloned() else { return };
        let total = self.seq().map_or(0, |s| s.duration_ms());
        // its neighbours bound it, and the project's end
        let prev = zooms
            .iter()
            .enumerate()
            .filter(|(i, x)| *i != index && x.end_ms <= z.start_ms)
            .map(|(_, x)| x.end_ms)
            .max()
            .unwrap_or(0);
        let next = zooms
            .iter()
            .enumerate()
            .filter(|(i, x)| *i != index && x.start_ms >= z.end_ms)
            .map(|(_, x)| x.start_ms)
            .min()
            .unwrap_or(total.max(z.end_ms));
        let len = z.end_ms - z.start_ms;
        let (start, end) = match part {
            ZoomPart::Body { grab } => {
                let st = t.saturating_sub(grab).clamp(prev, next.saturating_sub(len).max(prev));
                (st, st + len)
            }
            ZoomPart::Start => (t.clamp(prev, z.end_ms.saturating_sub(SHORTEST)), z.end_ms),
            ZoomPart::End => (z.start_ms, t.clamp(z.start_ms + SHORTEST, next)),
        };
        if (start, end) == (z.start_ms, z.end_ms) {
            return;
        }
        // (a drag: one undo step when it ends)
        if let Some(z) = self.sequence_mut().and_then(|s| s.zooms.get_mut(index)) {
            z.start_ms = start;
            z.end_ms = end;
            z.auto = false;
        }
        self.after_drag_change();
    }

    /// The lane's right-click: a zoom at the playhead (its mode, Zoom or Loupe, set after).
    fn zoom_add_menu(ed: gpui::WeakEntity<Self>, m: PopupMenu) -> PopupMenu {
        m.item(PopupMenuItem::new("Add zoom").icon(ui::icon("zoom-in")).on_click(move |_, _, cx| {
            if let Some(e) = ed.upgrade() {
                e.update(cx, |e, cx| {
                    let t = e.playhead;
                    e.add_zoom_kind_at(t, false, cx)
                });
            }
        }))
    }

    /// The zoom lane, above the tracks.
    pub(super) fn zoom_lane(&self, cx: &mut Context<Self>) -> Option<Div> {
        if !self.has_zoomable() {
            return None;
        }
        let mut lane =
            div().id("ed-zoom-lane").relative().flex_1().h_full().overflow_hidden().cursor(CursorStyle::PointingHand);
        // where zooms can go: over the videos, pictures and takes
        for (a, b) in self.zoomable_spans() {
            let (l, w) = (self.x_of(a), (b - a) as f32 / 1000.0 * self.pps());
            lane = lane.child(
                div().absolute().top(px(5.)).bottom(px(5.)).left(px(l)).w(px(w)).rounded(px(5.)).bg(tok::wash_faint()),
            );
        }
        let picked = self.zoom_sel.filter(|(c, _)| *c == Id::nil()).map(|(_, i)| i);
        for (index, zoom) in self.zooms().into_iter().enumerate() {
            let (left, width) =
                (self.x_of(zoom.start_ms), ((zoom.end_ms - zoom.start_ms) as f32 / 1000.0 * self.pps()).max(6.0));
            if left > 4000.0 || left + width < 0.0 {
                continue;
            }
            let on = picked == Some(index);
            let pointer = matches!(zoom.focus, Focus::Pointer) && self.take_under((zoom.start_ms + zoom.end_ms) / 2);
            let is_loupe = zoom.loupe.is_some();
            let text = format!(
                "{}{:.1}×{}",
                if is_loupe { "Loupe · " } else { "" },
                zoom.scale,
                if zoom.auto { " · Auto" } else { "" }
            );
            let mut block = div()
                .id(SharedString::from(format!("ed-zoom-{index}-{}", zoom.start_ms)))
                .absolute()
                .top(px(4.))
                .bottom(px(4.))
                .left(px(left))
                .w(px(width))
                .rounded(px(5.))
                // one kind of clip whatever its mode (Zoom or Loupe): its icon tells them apart
                .bg(rgb(0x7C3AED))
                .border_2()
                .border_color(if on { rgb(0xFFFFFF) } else { rgba(0x00000000) })
                .overflow_hidden()
                .flex()
                .items_center()
                .gap_1()
                .px_1p5()
                .text_size(px(11.))
                .text_color(rgb(0xFFFFFF))
                .cursor(CursorStyle::OpenHand)
                .child(ui::icon(if is_loupe { "search" } else { "zoom-in" }).size(px(11.)))
                .child(div().whitespace_nowrap().child(text))
                .child(ui::icon(if pointer { "mouse-pointer-2" } else { "scan" }).size(px(10.)).opacity(0.8))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        this.pick_zoom(Some(index), cx);
                        let Some(t) = this.time_at(ev.position.x) else { return };
                        let x = this.x_of(t);
                        let (l, r) = (this.x_of(zoom.start_ms), this.x_of(zoom.end_ms));
                        let part = if x - l < EDGE {
                            ZoomPart::Start
                        } else if r - x < EDGE {
                            ZoomPart::End
                        } else {
                            ZoomPart::Body { grab: t.saturating_sub(zoom.start_ms) }
                        };
                        this.begin_drag(Drag::Zoom { media: Id::nil(), index, clip: Id::nil(), part });
                    }),
                )
                .on_mouse_down(MouseButton::Right, cx.listener(move |this, _, _, cx| this.pick_zoom(Some(index), cx)))
                .context_menu({
                    let ed = cx.entity().downgrade();
                    move |m, _, _| {
                        let ed = ed.clone();
                        m.item(PopupMenuItem::new(if is_loupe { "Delete loupe" } else { "Delete zoom" }).icon(ui::icon("trash")).on_click(move |_, _, cx| {
                            if let Some(e) = ed.upgrade() {
                                e.update(cx, |e, cx| {
                                    e.delete_zoom(cx);
                                });
                            }
                        }))
                    }
                });
            // its edges lengthen it
            for left_edge in [true, false] {
                block = block.child(
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .when(left_edge, |d| d.left_0())
                        .when(!left_edge, |d| d.right_0())
                        .w(px(EDGE))
                        .cursor(CursorStyle::ResizeLeftRight),
                );
            }
            lane = lane.child(block);
        }
        let lane = lane.on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                // the lane's empty space: no zoom picked, the playhead there (zooms are added
                // with the header's +; a tap that adds one is the phones' way)
                cx.stop_propagation();
                this.pick_zoom(None, cx);
                if let Some(t) = this.time_at(ev.position.x) {
                    this.seek(t.min(this.seq().map_or(0, |s| s.duration_ms())), cx);
                }
            }),
        );
        let lane = lane.context_menu({
            let ed = cx.entity().downgrade();
            move |m, _, _| Self::zoom_add_menu(ed.clone(), m)
        });
        let hidden = self.seq().is_some_and(|s| s.zooms_hidden);
        let header = div()
            .flex()
            .items_center()
            .gap_1()
            .w(px(HEADER_W))
            .flex_none()
            .h_full()
            .px_1()
            .border_r_1()
            .border_color(tok::border())
            .child(ui::icon("zoom-in").size(px(13.)).text_color(tok::text_tertiary()))
            .child(div().flex_1().text_size(px(11.)).text_color(tok::text_tertiary()).child("Zoom"))
            // the zoom track switched off (its zooms kept, not drawn) or on
            .child(
                ui::icon_button("ed-zoom-hide", if hidden { "eye-off" } else { "eye" }, tok::text_secondary())
                    .on_click(cx.listener(|this, _, _, cx| this.change(|s| s.zooms_hidden = !s.zooms_hidden, cx))),
            )
            .child(
                ui::icon_button("ed-zoom-add", "plus", tok::text_secondary())
                    .tooltip(ui::tip("Add a zoom at the playhead (its Mode, Zoom or Loupe, is in the inspector)"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        let t = this.playhead;
                        this.add_zoom_kind_at(t, false, cx)
                    })),
            );
        Some(
            div()
                .flex()
                .h(px(ZOOM_H))
                .border_b_1()
                .border_color(tok::border())
                .bg(rgba(0x7C3AED10))
                .child(header)
                // switched off: kept, faded
                .child(lane.when(hidden, |l| l.opacity(0.4))),
        )
    }

    /// The inspector for the picked zoom: its head and body.
    pub(super) fn zoom_inspector(&self, cx: &mut Context<Self>) -> Option<(AnyElement, Div)> {
        let (_, z) = self.picked_zoom()?;
        let loupe = z.loupe;
        let head = self.inspector_head(
            if loupe.is_some() { "search" } else { "zoom-in" },
            if loupe.is_some() { "Loupe" } else { "Zoom" }.into(),
            format!(
                "{} · {:.1} s{}",
                match loupe {
                    Some(l) => format!("{} · {:.0}%", if l.circle { "Circle" } else { "Rounded" }, l.size * 100.0),
                    None => "The whole frame".into(),
                },
                (z.end_ms - z.start_ms) as f32 / 1000.0,
                if z.auto { " · Automatic" } else { "" }
            ),
        );
        let scale = (z.scale * 100.0).round() as i32;
        let take = self.take_under((z.start_ms + z.end_ms) / 2);
        let pointer = take && matches!(z.focus, Focus::Pointer);
        let at = match z.focus {
            Focus::Point { x, y } => (x, y),
            Focus::Pointer => (0.5, 0.5),
        };
        // where it looks: a picture of the frame, a click on a spot looks there
        let (cols, rows) = (8usize, 5usize);
        let mut spots = div()
            .relative()
            .w_full()
            .aspect_ratio(16.0 / 9.0)
            .rounded(px(6.))
            .overflow_hidden()
            .bg(tok::bg_canvas_well())
            .border_1()
            .border_color(tok::border())
            .flex()
            .flex_col();
        for r in 0..rows {
            let mut row = div().flex().flex_1();
            for k in 0..cols {
                let (fx, fy) = ((k as f32 + 0.5) / cols as f32, (r as f32 + 0.5) / rows as f32);
                row = row.child(
                    div()
                        .id(("ed-zoom-spot", r * cols + k))
                        .flex_1()
                        .cursor_pointer()
                        .hover(|d| d.bg(rgba(0x7C3AED40)))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.change_zoom(|z| z.focus = Focus::Point { x: fx, y: fy }, cx)
                        })),
                );
            }
            spots = spots.child(row);
        }
        if !pointer {
            // what it shows, and its centre
            let (w, h) = (1.0 / z.scale.max(1.0), 1.0 / z.scale.max(1.0));
            let (x0, y0) = ((at.0 - w / 2.0).clamp(0.0, 1.0 - w), (at.1 - h / 2.0).clamp(0.0, 1.0 - h));
            spots = spots
                .child(
                    div()
                        .absolute()
                        .left(relative(x0))
                        .top(relative(y0))
                        .w(relative(w))
                        .h(relative(h))
                        .border_1()
                        .border_color(rgb(0xA78BFA))
                        .bg(rgba(0x7C3AED30)),
                )
                .child(
                    div()
                        .absolute()
                        .left(relative(at.0))
                        .top(relative(at.1))
                        .ml(px(-4.))
                        .mt(px(-4.))
                        .size(px(8.))
                        .rounded_full()
                        .bg(rgb(0xFFFFFF)),
                );
        }
        let body = div()
            .flex()
            .flex_col()
            .gap_2()
            .px_3()
            .pb_4()
            .child(label_hint("ZOOM", "On the zoom track: drag a zoom to move it, its edges to lengthen it; click the track over a video, picture or take to add one. Its Mode makes it a whole-frame zoom or a loupe."))
            .child(with_hint(
                div().text_size(px(12.)).text_color(tok::text_secondary()).child("Mode"),
                "One zoom, two ways: Zoom magnifies the whole frame; Loupe magnifies a circle or rounded box through glass and leaves the rest as it is.",
            ))
            .child(self.chips("ed-zoom-type", &[("Zoom", false), ("Loupe", true)], loupe.is_some(), |this, v, cx| {
                this.change_zoom(
                    |z| {
                        z.loupe = v.then(|| z.loupe.unwrap_or_default());
                        // a loupe starts at 2×; a zoom keeps what it had
                        if v && !LOUPE_SCALES.contains(&((z.scale * 100.0).round() as i32)) {
                            z.scale = 2.0;
                        }
                    },
                    cx,
                )
            }, cx))
            .when_some(loupe, |d, l| {
                d.child(div().text_size(px(12.)).text_color(tok::text_secondary()).child("Shape"))
                    .child(self.chips("ed-loupe-shape", &[("Circle", true), ("Rounded", false)], l.circle, |this, v, cx| {
                        this.change_zoom(|z| z.loupe = z.loupe.map(|l| Loupe { circle: v, ..l }), cx)
                    }, cx))
                    .child(with_hint(
                        self.number(
                            SharedString::from("ed-loupe-size"),
                            "Size",
                            l.size * 100.0,
                            format!("{:.0}%", l.size * 100.0),
                            0.5,
                            1.0,
                            Some(28.0),
                            std::rc::Rc::new(|this: &mut Self, v: f32, cx: &mut Context<Self>| {
                                this.change_zoom(|z| z.loupe = z.loupe.map(|l| Loupe { size: (v / 100.0).clamp(0.1, 0.5), ..l }), cx)
                            }),
                            cx,
                        ),
                        "How large the loupe is, as a share of the picture's height.",
                    ))
                    .child(div().text_size(px(12.)).text_color(tok::text_secondary()).child("Magnification"))
            })
            .child(if loupe.is_some() {
                self.chips("ed-zoom-scale", &[("1.5×", 150), ("2×", 200), ("2.5×", 250), ("3×", 300), ("4×", 400)], scale, |this, v, cx| this.change_zoom(|z| z.scale = v as f32 / 100.0, cx), cx)
            } else {
                self.chips("ed-zoom-scale", &[("1.25×", 125), ("1.5×", 150), ("2×", 200), ("2.5×", 250), ("3×", 300), ("4×", 400)], scale, |this, v, cx| this.change_zoom(|z| z.scale = v as f32 / 100.0, cx), cx)
            })
            .child(label_hint(
                if loupe.is_some() { "FOLLOWS" } else { "SHOWS" },
                if loupe.is_some() {
                    "Pointer keeps the loupe on the pointer as it moves. A region fixes it on one spot: drag on the player or click a spot here."
                } else if pointer {
                    "The view follows the take's pointer while it's zoomed."
                } else {
                    "A region of the whole frame: drag on the player (inside it to move it, a corner to size it, elsewhere to draw a new one), or click here where it should look."
                },
            ))
            .when(take, |d| {
                d.child(self.segmented("ed-zoom-focus".into(), &[(if loupe.is_some() { "Pointer" } else { "Follow pointer" }, true), ("A region", false)], pointer, move |this, v, cx| {
                    this.change_zoom(|z| z.focus = if v { Focus::Pointer } else { Focus::Point { x: at.0, y: at.1 } }, cx)
                }, cx))
            })
            .when(!pointer, |d| d.child(spots))
            .children(self.canvas_zoom_more(&z, cx))
            .child(
                div().flex().pt_2().child(Button::new("ed-zoom-del").label(if loupe.is_some() { "Delete loupe" } else { "Delete zoom" }).icon(ui::icon("trash")).xsmall().outline().on_click(cx.listener(|this, _, _, cx| {
                    this.delete_zoom(cx);
                }))),
            );
        Some((head, body))
    }
}

impl EditSession {
    /// What a zoom of the whole canvas has besides, on a timeline where it moves everything: the
    /// cameras that stay put through it, and how it moves and blurs.
    fn canvas_zoom_more(&self, z: &Zoom, cx: &mut Context<Self>) -> Option<Div> {
        let s = self.seq().filter(|s| s.version >= lightair_render::sequence::SEQUENCE_VERSION)?;
        if z.loupe.is_some() {
            return None;
        }
        let cameras: Vec<crate::zoom_clicks::Camera> = s
            .cameras()
            .into_iter()
            .filter_map(|id| {
                let of = |t: &&lightair_render::sequence::Track| t.clips.iter().any(|c| c.media == id);
                let name = s.tracks.iter().find(of).and_then(|t| t.name.clone()).or_else(|| Some(self.medium(id)?.name.clone()))?;
                Some(crate::zoom_clicks::Camera { id, name, icon: "video" })
            })
            .collect();
        let feel = z.canvas_feel();
        let mut out = div().flex().flex_col().gap_2();
        if !cameras.is_empty() {
            let some = cameras.iter().any(|c| z.stay.contains(&c.id));
            out = out.child(label_hint(
                "CAMERAS THAT STAY PUT",
                "The zoom moves everything on the canvas. A ticked camera stays where it is and gets smaller instead, towards the corner it's nearest.",
            ));
            out = out.children(cameras.iter().map(|c| {
                let (id, on) = (c.id, z.stay.contains(&c.id));
                crate::zoom_clicks::ticked(&format!("ed-zoom-stay-{id}"), c, on).on_click(cx.listener(move |this, _, _, cx| {
                    this.change_zoom(
                        |z| {
                            z.stay.retain(|x| *x != id);
                            if !on {
                                z.stay.push(id);
                            }
                        },
                        cx,
                    )
                }))
            }));
            let to = self.number(
                SharedString::from("ed-zoom-stay-to"),
                "Shrink to",
                z.stay_to * 100.0,
                format!("{:.0}%", z.stay_to * 100.0),
                0.5,
                5.0,
                Some(65.0),
                std::rc::Rc::new(|this: &mut Self, v: f32, cx: &mut Context<Self>| {
                    this.change_zoom(|z| z.stay_to = (v / 100.0).clamp(0.3, 1.0), cx)
                }),
                cx,
            );
            out = out.child(ui::motion::reveal("ed-zoom-stay-size", 6., some, move || div().child(to)));
        }
        let set = |f: fn(&mut lightair_render::edit::CanvasFeel, f32)| {
            std::rc::Rc::new(move |this: &mut Self, v: f32, cx: &mut Context<Self>| {
                this.change_zoom(
                    |z| {
                        let mut feel = z.canvas_feel();
                        f(&mut feel, v);
                        z.feel = Some(feel);
                    },
                    cx,
                )
            })
        };
        let shutter = self.number(
            SharedString::from("ed-zoom-shutter"),
            "Shutter",
            feel.shutter,
            format!("{:.0}°", feel.shutter),
            1.0,
            5.0,
            Some(180.0),
            set(|f, v| f.shutter = v.clamp(0.0, 360.0)),
            cx,
        );
        let shutter = with_hint(shutter, "How long the shutter stays open for each frame, in degrees. 180° is the film look; 360° is the most blur; 0° is none.");
        let blur = set(|f, v| f.motion_blur = v > 0.5);
        Some(
            out.child(label_hint("MOVEMENT", "How this zoom goes in and out, and moves between places."))
                .child(self.chips(
                    "ed-zoom-cut",
                    &[("Smooth", 0), ("Springy", 1), ("Instant", 2)],
                    if feel.instant { 2 } else { feel.springy as i32 },
                    |this, v, cx| {
                        this.change_zoom(
                            |z| {
                                let feel = z.canvas_feel();
                                z.feel = Some(lightair_render::edit::CanvasFeel { springy: v == 1, instant: v == 2, ..feel });
                            },
                            cx,
                        )
                    },
                    cx,
                ))
                .when(!feel.instant, |d| {
                    d.child(with_hint(
                        self.number(
                            SharedString::from("ed-zoom-speed"),
                            "Speed",
                            feel.speed,
                            format!("{:.1}×", feel.speed),
                            0.02,
                            0.1,
                            Some(1.0),
                            set(|f, v| f.speed = v.clamp(0.4, 2.5)),
                            cx,
                        ),
                        "How fast the picture zooms in and out and moves between places.",
                    ))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .min_h(px(28.))
                            .child(
                                with_hint(
                                    div().text_size(px(12.)).text_color(tok::text_secondary()).child("Motion blur"),
                                    "Blurs the move the way a film camera does. Nothing changes while the picture is still.",
                                )
                                .flex_1(),
                            )
                            .child(ui::switch_small("ed-zoom-blur", feel.motion_blur).on_click(cx.listener(
                                move |this, _, _, cx| blur(this, if feel.motion_blur { 0.0 } else { 1.0 }, cx),
                            ))),
                    )
                    .child(ui::motion::reveal("ed-zoom-shutter-row", 6., feel.motion_blur, move || div().child(shutter)))
                }),
        )
    }

    /// For the check hook: a zoom added at 2 s, made a region; then moved, lengthened, undone
    /// and deleted, each logged.
    pub fn hook_zooms(&mut self, cx: &mut Context<Self>) {
        let count = |this: &Self| this.zooms().len();
        let n0 = count(self);
        self.add_zoom_at(2_000, cx);
        let Some((i, z)) = self.picked_zoom() else {
            tracing::info!("CHECK zoom: none added");
            return;
        };
        tracing::info!(
            before = n0,
            after = count(self),
            start = z.start_ms,
            end = z.end_ms,
            lane = self.tracks_top() > RULER_H,
            "CHECK zoom added"
        );
        self.change_zoom(|z| z.focus = Focus::Point { x: 0.3, y: 0.35 }, cx);
        // a region now: the player shows the whole frame to set it on
        self.sync_zoom_view();
        tracing::info!(
            region = self.region_zoom().is_some(),
            zooms_hidden = self.pending.lock().unwrap().zooms_hidden,
            "CHECK zoom region"
        );
        // dragged: held 500 ms in, to 3.5 s; then its end to 5.6 s
        self.begin_drag(Drag::Zoom { media: Id::nil(), index: i, clip: Id::nil(), part: ZoomPart::Body { grab: 500 } });
        self.drag_zoom(Id::nil(), i, Id::nil(), ZoomPart::Body { grab: 500 }, 3_500);
        self.drag_end(cx);
        let moved = self.picked_zoom().map(|(_, z)| (z.start_ms, z.end_ms));
        self.begin_drag(Drag::Zoom { media: Id::nil(), index: i, clip: Id::nil(), part: ZoomPart::End });
        self.drag_zoom(Id::nil(), i, Id::nil(), ZoomPart::End, 5_600);
        self.drag_end(cx);
        let longer = self.picked_zoom().map(|(_, z)| (z.start_ms, z.end_ms));
        self.undo(true, cx);
        let undone = self.picked_zoom().map(|(_, z)| (z.start_ms, z.end_ms));
        tracing::info!(?moved, ?longer, ?undone, "CHECK zoom dragged");
        self.delete_selected(cx);
        tracing::info!(after_delete = count(self), picked = ?self.zoom_sel, "CHECK zoom deleted");
        self.undo(true, cx);
        self.zoom_sel = Some((Id::nil(), i));
        self.seek(3_000, cx);
    }
}
