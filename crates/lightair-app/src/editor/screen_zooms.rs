//! A take's screen in the Editor (docs/plans/raw-takes-as-live.md, 1d): its zooms as violet blocks in
//! a band under its clip's frames, each picked, dragged, trimmed, deleted and added there; the picked
//! one's Inspector and its place set in the player; and the Screen tab's "Zoom and clicks", the
//! panel Live has for the same screen (`crate::zoom_clicks`).
//!
//! The zooms are the clip's (`Clip::zooms`, its medium's time): cut or move the clip and they go too.
//! They open as they were live and play so until they're changed. "Move to canvas zooms" puts them
//! on the Zoom lane, over the whole canvas. A setting that makes them again leaves the ones the
//! person changed, added or deleted as they are.

use std::rc::Rc;

use gpui_kit::component::menu::PopupMenu;
use lightair_model::ScreenZoomPointer as Look;
use lightair_render::edit::{Focus, Zoom};
use lightair_render::sequence::{Clip, Project};

use super::model::Model;
use super::zooms::ZoomPart;
use super::*;
use crate::zoom_clicks::{self, Subject};

/// The band's height, under a clip's frames.
pub(super) const BAND_H: f32 = 17.0;
/// A new zoom's length (ms of the medium).
const NEW_LEN: u64 = 2_000;
const SHORTEST: u64 = lightair_render::screen_zoom::SHORTEST_MS;
const VIOLET: u32 = 0x7C3AED;

/// Every clip of `media` in the project, wherever it's edited.
fn clips_of(p: &mut Project, media: Id) -> impl Iterator<Item = &mut Clip> {
    p.canvases
        .iter_mut()
        .chain(p.compounds.iter_mut())
        .flat_map(|c| c.sequence.tracks.iter_mut())
        .flat_map(|t| t.clips.iter_mut())
        .filter(move |c| c.media == media && c.content.is_none() && c.compound.is_none())
}

/// `media`'s screen looks as `look` says from now on, on every canvas: its zooms made again when what
/// makes them changed, the person's own left as they are.
pub(super) fn set_look(p: &mut Project, media: Id, look: Option<Look>) {
    let Some(m) = p.media.iter_mut().find(|m| m.id == media) else { return };
    let Some(s) = &mut m.screen else { return };
    let of = |l: &Option<Look>| l.as_ref().map(|l| (l.zoom, l.zoom_scale, l.zoom_hold_s, l.zoom_motion, l.zoom_typing));
    let again = of(&s.look) != of(&look);
    s.look = look;
    if !again {
        return;
    }
    let made = m.look_zooms();
    for c in clips_of(p, media) {
        c.zooms = lightair_render::screen_zoom::remake(&c.zooms, made.clone(), &c.zooms_gone);
    }
}

/// `media`'s screen as it was live, its zooms too.
pub(super) fn back_to_live(p: &mut Project, media: Id) {
    let Some(m) = p.media.iter_mut().find(|m| m.id == media) else { return };
    let Some(s) = &mut m.screen else { return };
    s.look = s.live.clone();
    s.hide_typing = false;
    let live = m.live_zooms();
    for c in clips_of(p, media) {
        c.zooms = live.clone();
        c.zooms_gone.clear();
    }
}

/// Whether anything of `media`'s screen isn't as it was live.
fn changed(p: &Project, media: Id) -> bool {
    let Some(s) = p.media(media).and_then(|m| m.screen.as_ref()) else { return false };
    let edited = |c: &Clip| !c.zooms_gone.is_empty() || c.zooms.iter().any(|z| !z.auto);
    s.look != s.live
        || s.hide_typing
        || p.canvases
            .iter()
            .chain(&p.compounds)
            .flat_map(|c| &c.sequence.tracks)
            .flat_map(|t| &t.clips)
            .any(|c| c.media == media && edited(c))
}

/// `z` changed by the person: theirs from here on. One its look had made isn't made there again.
pub(super) fn edit_zoom(c: &mut Clip, i: usize, f: impl FnOnce(&mut Zoom)) {
    let Some(z) = c.zooms.get_mut(i) else { return };
    let was = (z.auto, z.start_ms, z.end_ms);
    f(z);
    z.edited();
    if was.0 {
        c.zooms_gone.push((was.1, was.2));
    }
}

pub(super) fn remove_zoom(c: &mut Clip, i: usize) {
    if i >= c.zooms.len() {
        return;
    }
    let z = c.zooms.remove(i);
    if z.auto {
        c.zooms_gone.push((z.start_ms, z.end_ms));
    }
}

/// The medium's time `c` is at, at timeline time `t`.
pub(super) fn medium_at(c: &Clip, t: u64) -> u64 {
    (c.in_ms + c.advance(t.clamp(c.start_ms, c.end_ms()).saturating_sub(c.start_ms) as f64) as u64).min(c.out_ms)
}

/// Where the medium's time `s` is on the timeline, in `c` (at its ends outside what it plays).
pub(super) fn timeline_at(c: &Clip, s: u64) -> u64 {
    c.start_ms + c.rel_of(s.clamp(c.in_ms, c.out_ms).saturating_sub(c.in_ms) as f64).round() as u64
}

/// The zooms of `c` it shows some of: their places among its zooms.
pub(super) fn shown_zooms(c: &Clip) -> Vec<usize> {
    let there = |z: &Zoom| z.start_ms < c.out_ms && z.end_ms > c.in_ms;
    c.zooms.iter().enumerate().filter(|(_, z)| there(z)).map(|(i, _)| i).collect()
}

impl Model {
    /// `clip`, when it shows a take's screen that has its zooms on it.
    pub(super) fn screen_clip(&self, clip: Id) -> Option<(Clip, Media)> {
        let c = self.seq()?.clip(clip)?;
        let m = self.medium(c.media).filter(|m| m.screen.is_some())?;
        (c.content.is_none() && c.compound.is_none()).then(|| (c.clone(), m.clone()))
    }

    /// Whether `a..b` (the medium's ms) has room in `c`'s zooms, but for the one at `but`.
    pub(super) fn zoom_fits(c: &Clip, (a, b): (u64, u64), but: Option<usize>) -> bool {
        !c.zooms.iter().enumerate().any(|(i, z)| Some(i) != but && z.start_ms < b && a < z.end_ms)
    }
}

impl zoom_clicks::Host for EditSession {
    fn zoom_clicks(&self) -> &zoom_clicks::State<Self> {
        &self.zoom_clicks
    }
}

impl EditSession {
    /// The picked zoom when it's on a screen's clip: the clip, its place among the clip's, and it.
    pub(super) fn picked_screen_zoom(&self) -> Option<(Clip, usize, Zoom)> {
        let (clip, i) = self.zoom_sel.filter(|(c, _)| *c != Id::nil())?;
        let c = self.seq()?.clip(clip)?.clone();
        let z = c.zooms.get(i)?.clone();
        Some((c, i, z))
    }

    pub(super) fn pick_screen_zoom(&mut self, clip: Id, i: usize, cx: &mut Context<Self>) {
        self.pick_only(None);
        self.layout_sel = None;
        self.picked_tracks.clear();
        self.zoom_sel = Some((clip, i));
        // to the zoom, so what it shows (and its place) is in the player
        if let Some((c, _, z)) = self.picked_screen_zoom() {
            let (a, b) = (timeline_at(&c, z.start_ms), timeline_at(&c, z.end_ms));
            if self.playhead < a || self.playhead >= b {
                self.seek(a + (b - a) / 2, cx);
            }
        }
        cx.notify();
    }

    /// The picked screen zoom changed: it's the Editor's own from then on.
    pub(super) fn change_screen_zoom(&mut self, f: impl FnOnce(&mut Zoom), cx: &mut Context<Self>) {
        let Some((c, i, _)) = self.picked_screen_zoom() else { return };
        self.change(
            |s| {
                if let Some(c) = s.clip_mut(c.id) {
                    edit_zoom(c, i, f);
                }
            },
            cx,
        );
    }

    /// Deletes the picked screen zoom: true if there was one.
    pub(super) fn delete_screen_zoom(&mut self, cx: &mut Context<Self>) -> bool {
        let Some((c, i, _)) = self.picked_screen_zoom() else { return false };
        self.zoom_sel = None;
        self.change(
            |s| {
                if let Some(c) = s.clip_mut(c.id) {
                    remove_zoom(c, i);
                }
            },
            cx,
        );
        true
    }

    /// A zoom added on a screen's clip at timeline time `t`, as far in as its look goes, following
    /// the pointer; picked.
    pub(super) fn add_screen_zoom(&mut self, clip: Id, t: u64, cx: &mut Context<Self>) {
        let Some((c, m)) = self.screen_clip(clip) else { return };
        let start = medium_at(&c, t);
        if let Some(i) = c.zooms.iter().position(|z| z.start_ms <= start && start < z.end_ms) {
            self.pick_screen_zoom(clip, i, cx);
            return;
        }
        let next = c.zooms.iter().map(|z| z.start_ms).filter(|s| *s > start).min().unwrap_or(u64::MAX);
        let end = (start + NEW_LEN).min(next).min(c.out_ms);
        if end < start + SHORTEST {
            self.note = Some("No room for a zoom there.".into());
            cx.notify();
            return;
        }
        let far = m.screen.as_ref().and_then(|s| s.look.as_ref()).map_or(2.0, |l| l.zoom_scale);
        let z = Zoom::new(start, end, far, Focus::Pointer);
        self.change(
            |s| {
                if let Some(c) = s.clip_mut(clip) {
                    c.zooms.push(z.clone());
                    c.zooms.sort_by_key(|z| z.start_ms);
                }
            },
            cx,
        );
        let at = self.seq().and_then(|s| s.clip(clip)).and_then(|c| c.zooms.iter().position(|x| *x == z));
        if let Some(i) = at {
            self.pick_screen_zoom(clip, i, cx);
        }
    }

    /// The picked screen zoom (or, with `all`, every one its clip shows) moved to the canvas's Zoom
    /// lane, one undo step; the first of them picked there.
    pub(super) fn move_to_canvas(&mut self, clip: Id, only: Option<usize>, cx: &mut Context<Self>) {
        let before = self.zooms();
        let mut moved = 0;
        self.zoom_sel = None;
        self.change(|s| moved = s.zooms_to_canvas(clip, only), cx);
        let first = self.zooms().iter().position(|z| !before.contains(z));
        if let Some(i) = first {
            self.zoom_sel = Some((Id::nil(), i));
            if self.lanes_folded() {
                self.toggle_lanes_tray(cx);
            }
        }
        let asked = only
            .map_or_else(|| self.seq().and_then(|s| s.clip(clip)).map_or(0, |c| shown_zooms(c).len()) + moved, |_| 1);
        self.note = (moved < asked).then(|| {
            match (moved, asked) {
                (0, 1) => "Another zoom is on the Zoom lane there.".to_string(),
                _ => format!("{} of {asked} stayed: other zooms are on the Zoom lane there.", asked - moved),
            }
            .into()
        });
        cx.notify();
    }

    /// A block of a screen clip's band dragged to timeline time `t`.
    pub(super) fn drag_screen_zoom(&mut self, clip: Id, i: usize, part: ZoomPart, t: u64) {
        let Some((c, _)) = self.screen_clip(clip) else { return };
        let Some(z) = c.zooms.get(i) else { return };
        // its neighbours bound it, and what the clip plays
        let others = || c.zooms.iter().enumerate().filter(|(k, _)| *k != i).map(|(_, x)| x);
        let prev =
            others().map(|x| x.end_ms).filter(|e| *e <= z.start_ms).max().unwrap_or(0).max(c.in_ms.min(z.start_ms));
        let next = others()
            .map(|x| x.start_ms)
            .filter(|s| *s >= z.end_ms)
            .min()
            .unwrap_or(u64::MAX)
            .min(c.out_ms.max(z.end_ms));
        let len = z.end_ms - z.start_ms;
        let (start, end) = match part {
            ZoomPart::Body { grab } => {
                let st = medium_at(&c, t.saturating_sub(grab)).clamp(prev, next.saturating_sub(len).max(prev));
                (st, st + len)
            }
            ZoomPart::Start => (medium_at(&c, t).clamp(prev, z.end_ms.saturating_sub(SHORTEST).max(prev)), z.end_ms),
            ZoomPart::End => (z.start_ms, medium_at(&c, t).clamp((z.start_ms + SHORTEST).min(next), next)),
        };
        if (start, end) == (z.start_ms, z.end_ms) {
            return;
        }
        // (a drag: one undo step when it ends)
        if let Some(c) = self.sequence_mut().and_then(|s| s.clip_mut(clip)) {
            edit_zoom(c, i, |z| (z.start_ms, z.end_ms) = (start, end));
        }
        self.after_drag_change();
    }

    /// The band under a screen clip's frames, `width` wide: its zooms, over an empty strip that
    /// takes a double-click.
    pub(super) fn zoom_band(
        &self,
        c: &Clip,
        width: f32,
        locked: bool,
        cx: &mut Context<Self>,
    ) -> Option<Stateful<Div>> {
        self.medium(c.media).filter(|m| m.screen.is_some() && c.content.is_none())?;
        let clip = c.id;
        let picked = self.zoom_sel.filter(|(id, _)| *id == clip).map(|(_, i)| i);
        let hollow = self.dragging_zoom();
        let mut band = div()
            .id(SharedString::from(format!("ed-band-{clip}")))
            .absolute()
            .left_0()
            .bottom_0()
            .w(px(width))
            .h(px(BAND_H))
            .bg(rgb(0x17121F))
            .when(!locked, |d| {
                d.on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                        // (one click is the clip's, as anywhere on it)
                        if ev.click_count >= 2
                            && let Some(t) = this.time_at(ev.position.x)
                        {
                            cx.stop_propagation();
                            this.drag = None;
                            this.drag_before = None;
                            this.add_screen_zoom(clip, t, cx);
                        }
                    }),
                )
            });
        let left = self.x_of(c.start_ms);
        for i in shown_zooms(c) {
            let z = &c.zooms[i];
            let (a, b) = (timeline_at(c, z.start_ms), timeline_at(c, z.end_ms));
            let (x, w) = (self.x_of(a) - left, ((b - a) as f32 / 1000.0 * self.pps()).max(6.0));
            if left + x > 4000.0 || left + x + w < 0.0 {
                continue;
            }
            let on = picked == Some(i);
            let far = crate::zoom_clicks::times(z.scale);
            band = band.child(
                div()
                    .id(SharedString::from(format!("ed-band-{clip}-{i}")))
                    .absolute()
                    .top(px(1.))
                    .bottom(px(1.))
                    .left(px(x))
                    .w(px(w))
                    .rounded(px(4.))
                    .bg(rgb(VIOLET))
                    .border_1()
                    .border_color(if on { rgb(0xFFFFFF) } else { rgba(0x00000000) })
                    .overflow_hidden()
                    .flex()
                    .items_center()
                    .gap_1()
                    .px_1()
                    .text_size(px(10.))
                    .text_color(rgb(0xFFFFFF))
                    .cursor(if hollow { CursorStyle::ClosedHand } else { CursorStyle::OpenHand })
                    .when(w > 16.0, |d| d.child(ui::icon("zoom-in").flex_none().size(px(10.))))
                    .when(w > 38.0, |d| d.child(div().flex_none().whitespace_nowrap().child(far)))
                    .children(
                        (!locked)
                            .then(|| {
                                [true, false].map(|start| {
                                    div()
                                        .absolute()
                                        .top_0()
                                        .bottom_0()
                                        .when(start, |d| d.left_0())
                                        .when(!start, |d| d.right_0())
                                        .w(px(EDGE.min(w / 3.0)))
                                        .cursor(CursorStyle::ResizeLeftRight)
                                })
                            })
                            .into_iter()
                            .flatten(),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            this.pick_screen_zoom(clip, i, cx);
                            if locked {
                                return;
                            }
                            let Some(t) = this.time_at(ev.position.x) else { return };
                            let (at, l, r) = (this.x_of(t), this.x_of(a), this.x_of(b));
                            let edge = EDGE.min((r - l) / 3.0);
                            let part = if at - l < edge {
                                ZoomPart::Start
                            } else if r - at < edge {
                                ZoomPart::End
                            } else {
                                ZoomPart::Body { grab: t.saturating_sub(a) }
                            };
                            this.begin_drag(Drag::Zoom { media: Id::nil(), index: i, clip, part });
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.pick_screen_zoom(clip, i, cx)
                        }),
                    )
                    .context_menu({
                        let ed = cx.entity().downgrade();
                        let all = shown_zooms(c).len();
                        move |m, _, _| Self::screen_zoom_menu(m, ed.clone(), clip, i, all, locked)
                    }),
            );
        }
        Some(band)
    }

    /// A zoom block is being dragged.
    fn dragging_zoom(&self) -> bool {
        matches!(self.drag, Some(Drag::Zoom { part: ZoomPart::Body { .. }, .. }))
    }

    fn screen_zoom_menu(
        m: PopupMenu,
        ed: gpui::WeakEntity<Self>,
        clip: Id,
        i: usize,
        all: usize,
        locked: bool,
    ) -> PopupMenu {
        if locked {
            return m;
        }
        let item = |name: String, ed: gpui::WeakEntity<Self>, f: Rc<dyn Fn(&mut Self, &mut Context<Self>)>| {
            PopupMenuItem::new(name).on_click(move |_, _, cx| {
                if let Some(e) = ed.upgrade() {
                    e.update(cx, |e, cx| f(e, cx));
                }
            })
        };
        let m = m.item(item(
            "Move to canvas zooms".into(),
            ed.clone(),
            Rc::new(move |e, cx| e.move_to_canvas(clip, Some(i), cx)),
        ));
        let m = match all {
            0 | 1 => m,
            n => m.item(item(
                format!("Move all {n} to canvas zooms"),
                ed.clone(),
                Rc::new(move |e, cx| e.move_to_canvas(clip, None, cx)),
            )),
        };
        m.separator().item(
            item(
                "Delete".into(),
                ed,
                Rc::new(move |e, cx| {
                    e.delete_screen_zoom(cx);
                }),
            )
            .icon(ui::icon("trash")),
        )
    }

    /// The Inspector of the picked zoom on a screen's clip: its head and body.
    pub(super) fn screen_zoom_inspector(&self, cx: &mut Context<Self>) -> Option<(AnyElement, Div)> {
        let (c, i, z) = self.picked_screen_zoom()?;
        let clip = c.id;
        let m = self.medium(c.media)?;
        let name = self
            .seq()
            .and_then(|s| s.find(clip).and_then(|(t, _)| s.tracks[t].name.clone()))
            .unwrap_or_else(|| m.name.clone());
        let (a, b) = (timeline_at(&c, z.start_ms), timeline_at(&c, z.end_ms));
        let head = self.inspector_head("zoom-in", "Zoom".into(), format!("On {name} · {} to {}", short(a), short(b)));
        let far = [("1.5×", 1.5f32), ("2×", 2.0), ("2.5×", 2.5), ("3×", 3.0)];
        let fars = far.map(|(n, v)| (n, (z.scale - v).abs() < 0.01)).to_vec();
        let pointer = matches!(z.focus, Focus::Pointer);
        // where it looks when that's one place: what it shows the middle of now
        let here = match z.focus {
            Focus::Point { x, y } => (x, y),
            Focus::Pointer => self.pointer_on(&c, m, a + (b - a) / 2).unwrap_or((0.5, 0.5)),
        };
        let looks = vec![("Pointer", pointer), ("One place", !pointer)];
        let panels = m.screen.as_ref().and_then(|s| s.look.as_ref()).map_or(0.5, |l| l.zoom_motion);
        let motion = z.motion.unwrap_or(panels);
        let mut motions: Vec<(&'static str, bool)> = Vec::new();
        let was_live = z.live.is_some();
        if was_live {
            motions.push(("As live", z.as_live));
        }
        let own = |on: bool| on && !z.as_live;
        motions.extend([
            ("Focused", own(motion < 0.34)),
            ("Balanced", own((0.34..0.67).contains(&motion))),
            ("Smooth", own(motion >= 0.67)),
        ]);
        let body = div()
            .flex()
            .flex_col()
            .gap_2()
            .px_3()
            .pt_1()
            .pb_4()
            .child(zoom_clicks::row(
                "How far",
                "",
                zoom_clicks::choices("ed-sz-far", fars, move |this: &mut Self, n, cx| this.change_screen_zoom(|z| z.scale = far[n].1, cx), cx),
            ))
            .child(zoom_clicks::row(
                "Looks at",
                "Pointer: the view follows it. One place: drag the frame in the player to where it should look, its corners to say how far.",
                zoom_clicks::choices(
                    "ed-sz-looks",
                    looks,
                    move |this: &mut Self, n, cx| {
                        let to = if n == 0 { Focus::Pointer } else { Focus::Point { x: here.0, y: here.1 } };
                        this.change_screen_zoom(|z| z.focus = to, cx)
                    },
                    cx,
                ),
            ))
            .child(zoom_clicks::row(
                "Motion",
                "As live plays the move just as it was. Changing how far, where or when makes it the Editor's own.",
                zoom_clicks::choices(
                    "ed-sz-motion",
                    motions,
                    move |this: &mut Self, n, cx| {
                        if was_live && n == 0 {
                            this.change(
                                |s| {
                                    if let Some(z) = s.clip_mut(clip).and_then(|c| c.zooms.get_mut(i)) {
                                        z.back_to_live();
                                    }
                                },
                                cx,
                            );
                            return;
                        }
                        let v = [0.15, 0.5, 0.85][n - was_live as usize];
                        this.change_screen_zoom(|z| z.motion = Some(v), cx)
                    },
                    cx,
                ),
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .pt_2()
                    .child(Button::new("ed-sz-canvas").label("Move to canvas zooms").small().outline().on_click(cx.listener(move |this, _, _, cx| {
                        this.move_to_canvas(clip, Some(i), cx)
                    })))
                    .child(Button::new("ed-sz-del").label("Delete").small().outline().on_click(cx.listener(|this, _, _, cx| {
                        this.delete_screen_zoom(cx);
                    }))),
            );
        Some((head, body))
    }

    /// Where the pointer is on `c`'s screen at timeline time `t` (shares of it).
    fn pointer_on(&self, c: &Clip, m: &Media, t: u64) -> Option<(f32, f32)> {
        let log = m.take_log()?;
        let size = m.take_inputs()?.points;
        let (x, y) = log.pointer_at(std::time::Duration::from_millis(medium_at(c, t)))?;
        Some(((x / size.0.max(1.0)).clamp(0.0, 1.0), (y / size.1.max(1.0)).clamp(0.0, 1.0)))
    }

    /// The box `c`'s screen fills on the canvas at the playhead (result pixels), for setting where
    /// a zoom on it looks.
    pub(super) fn screen_box(&self, c: &Clip) -> Option<(f32, f32, f32, f32)> {
        let v = self.view()?;
        let m = v.media(c.media)?;
        let t = self.playhead.clamp(c.start_ms, c.end_ms());
        let (w, h) = (v.size.0 as f32, v.size.1 as f32);
        let (a, b) = (v.point_of(c, m, (0.0, 0.0), t), v.point_of(c, m, (1.0, 1.0), t));
        let (x0, x1) = (a.0.min(b.0) * w, a.0.max(b.0) * w);
        let (y0, y1) = (a.1.min(b.1) * h, a.1.max(b.1) * h);
        Some((x0, y0, x1 - x0, y1 - y0))
    }

    /// "Zoom and clicks" for a take's screen: Live's panel under its heading, with the switch, and
    /// the way back to how it was live once it's anything else.
    pub(super) fn screen_look_section(&self, m: &Media, mut body: Div, cx: &mut Context<Self>) -> Div {
        let Some(s) = &m.screen else { return body };
        let mid = m.id;
        let now = s.look.clone();
        let on = now.is_some();
        let differs = self.project.as_ref().is_some_and(|p| changed(p, mid));
        body = body.child(
            div()
                .mt_2()
                .pt_3()
                .border_t_1()
                .border_color(tok::border())
                .flex()
                .items_center()
                .gap_2()
                .child(div().flex_1().min_w_0().child(label("ZOOM AND CLICKS")))
                .when(differs, |d| {
                    d.child(
                        ui::icon_button("ed-zc-live", "rotate-ccw", tok::text_secondary())
                            .tooltip(ui::tip("Back to how it was live, its zooms too"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.zoom_sel = None;
                                this.change_project(|p| back_to_live(p, mid), cx)
                            })),
                    )
                })
                .child(ui::switch_small("ed-zc-on", on).on_click(cx.listener(move |this, _, _, cx| {
                    let look = this.zoom_clicks.flipped(mid, now.as_ref());
                    this.change_project(|p| set_look(p, mid, look), cx)
                }))),
        );
        let Some(look) = &s.look else { return body };
        // the cameras beside it in its scene, by the objects they were
        let cameras = s
            .cameras
            .iter()
            .map(|(id, name)| zoom_clicks::Camera { id: *id, name: name.clone(), icon: "video" })
            .collect();
        let hidden = s.pointer_hidden.len();
        let typing = s.hide_typing;
        let more = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(zoom_clicks::row(
                "While typing",
                "Hides the pointer while keys are pressed, until it moves again.",
                zoom_clicks::choices(
                    "ed-zc-typing",
                    vec![("Show", !typing), ("Hide", typing)],
                    move |this: &mut Self, n, cx| this.change_look(mid, |e| e.pointer.hide_typing = n == 1, cx),
                    cx,
                ),
            ))
            .when(hidden > 0, |d| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(div().flex_1().min_w_0().text_size(px(12.)).text_color(tok::text_secondary()).child(
                            match hidden {
                                1 => "Hidden for 1 stretch".to_string(),
                                n => format!("Hidden for {n} stretches"),
                            },
                        ))
                        .child(
                            Button::new("ed-zc-show-all")
                                .label("Show all")
                                .xsmall()
                                .outline()
                                .on_click(cx.listener(move |this, _, _, cx| this.show_all_pointer(mid, cx))),
                        ),
                )
            });
        // (offered only to a take recorded with it: there's no key to press here)
        let toggle = s.live.as_ref().is_some_and(|l| l.zoom == Look::ZOOM_TOGGLE);
        let subject = Subject {
            id: mid,
            look,
            cameras,
            toggle: None,
            toggles: toggle,
            badge: false,
            live: false,
            keys_stay: true,
            pointer_more: Some(more.into_any_element()),
        };
        let change: zoom_clicks::Change<Self> =
            Rc::new(move |this, look, cx| this.change_project(|p| set_look(p, mid, Some(look)), cx));
        body.child(zoom_clicks::panel(&self.zoom_clicks, subject, change, cx).rows)
    }
}
