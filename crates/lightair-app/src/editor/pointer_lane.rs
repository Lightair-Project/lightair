//! The Pointer lane (docs/plans/screen-studio-leftovers.md, 2): a thin lane under the zoom and
//! layouts lanes with a take's pointer through the timeline. Drag across it to pick a stretch,
//! then ⌫ (or the tip, or the right-click menu) hides the pointer there; ⇧⌫ brings it back.
//! Hidden stretches stay on the lane, struck through; dotted stretches are what While typing
//! and Hide when idle already hide (read-only). Kept in the take's look (`Edit::pointer_hidden`,
//! source time), so the pointer, its click circles and its click sounds are left out of the
//! player and the exports; zooms and loupes that follow the pointer still follow it.

use std::collections::HashMap;
use std::rc::Rc;

use super::looks::with_hint;
use super::*;
use lightair_render::sequence::{Clip, TakeRole};

pub(super) const POINTER_H: f32 = 28.0;
/// A stretch picked at least this long (ms) is one.
const LEAST: u64 = 80;

/// The lane's own state: the stretch picked (timeline ms) and the takes' own-rule hidden
/// stretches, worked out once per take and setting.
/// Worked-out stretches by (clip, its options), kept until the project changes.
type AutoStretches = HashMap<(Id, bool, bool), Rc<Vec<(u64, u64)>>>;

#[derive(Default)]
pub(super) struct PointerLane {
    pub sel: Option<(u64, u64)>,
    auto: std::cell::RefCell<(u64, AutoStretches)>,
}

/// Adds `a..b` to sorted, merged stretches.
pub(super) fn add_range(v: &mut Vec<(u64, u64)>, a: u64, b: u64) {
    v.push((a.min(b), a.max(b)));
    v.sort();
    let mut out: Vec<(u64, u64)> = Vec::with_capacity(v.len());
    for r in v.drain(..) {
        match out.last_mut() {
            Some(l) if r.0 <= l.1 => l.1 = l.1.max(r.1),
            _ => out.push(r),
        }
    }
    *v = out;
}

/// Takes `a..b` out of the stretches (one may split in two).
pub(super) fn remove_range(v: &mut Vec<(u64, u64)>, a: u64, b: u64) {
    let (a, b) = (a.min(b), a.max(b));
    let mut out = Vec::with_capacity(v.len() + 1);
    for &(s, e) in v.iter() {
        if e <= a || s >= b {
            out.push((s, e));
            continue;
        }
        if s < a {
            out.push((s, a));
        }
        if e > b {
            out.push((b, e));
        }
    }
    *v = out;
}

impl EditSession {
    /// The take screens on the picture tracks whose pointer isn't hidden for all of it.
    fn pointer_takes(&self) -> Vec<(Clip, Media)> {
        let Some(s) = self.view() else { return Vec::new() };
        s.tracks
            .iter()
            .filter(|t| t.kind == TrackKind::Video && !t.hidden)
            .flat_map(|t| &t.clips)
            .filter(|c| c.content.is_none() && c.role != Some(TakeRole::Camera))
            .filter_map(|c| {
                let m = s.media(c.media).filter(|m| m.studio_take.is_some())?;
                (!self.look_of(m).pointer.hidden).then(|| (c.clone(), m.clone()))
            })
            .collect()
    }

    /// The Pointer lane shows when a take's pointer isn't hidden for the whole take.
    pub(super) fn has_pointer_lane(&self) -> bool {
        !self.pointer_takes().is_empty()
    }

    fn to_timeline(c: &Clip, s: u64) -> u64 {
        c.start_ms + c.rel_of(s.clamp(c.in_ms, c.out_ms).saturating_sub(c.in_ms) as f64).round() as u64
    }

    fn to_source(c: &Clip, t: u64) -> u64 {
        (c.in_ms + c.advance(t.clamp(c.start_ms, c.end_ms()).saturating_sub(c.start_ms) as f64) as u64).min(c.out_ms)
    }

    /// The stretches a take's own rules hide (While typing, Hide when idle), in source time.
    fn auto_hidden(&self, m: &Media) -> Rc<Vec<(u64, u64)>> {
        let look = self.look_of(m);
        let (idle, typing) = (look.pointer.idle_hide, look.pointer.hide_typing);
        if !idle && !typing {
            return Rc::new(Vec::new());
        }
        let mut cache = self.pointer_lane.auto.borrow_mut();
        if cache.0 != self.revision {
            *cache = (self.revision, HashMap::new());
        }
        cache
            .1
            .entry((m.id, idle, typing))
            .or_insert_with(|| {
                let Some(log) = m
                    .studio_take
                    .as_ref()
                    .and_then(|t| lightair_store::input_log::Log::read(&t.join("input.bin")).ok())
                else {
                    return Rc::new(Vec::new());
                };
                let track = lightair_render::pointer::Track::build_with(&log, m.duration_ms, &look.pointer);
                Rc::new(track.auto_hidden(m.duration_ms))
            })
            .clone()
    }

    /// The picked stretch hidden (or shown again), in every take it covers.
    pub(super) fn hide_pointer_range(&mut self, (a, b): (u64, u64), hide: bool, cx: &mut Context<Self>) {
        if b < a + LEAST {
            return;
        }
        for (c, m) in self.pointer_takes() {
            let (from, to) = (a.max(c.start_ms), b.min(c.end_ms()));
            if to <= from {
                continue;
            }
            let (sa, sb) = (Self::to_source(&c, from), Self::to_source(&c, to));
            if sb <= sa {
                continue;
            }
            self.change_look(
                m.id,
                move |e| {
                    if hide {
                        add_range(&mut e.pointer_hidden, sa, sb)
                    } else {
                        remove_range(&mut e.pointer_hidden, sa, sb)
                    }
                },
                cx,
            );
        }
    }

    /// ⌫ with a stretch picked on the pointer lane hides the pointer there: true if it did.
    pub(super) fn hide_picked_pointer(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(sel) = self.pointer_lane.sel.filter(|s| s.1 >= s.0 + LEAST) else { return false };
        self.hide_pointer_range(sel, true, cx);
        true
    }

    /// ⇧⌫: the pointer shown again over the picked stretch.
    pub(super) fn show_picked_pointer(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(sel) = self.pointer_lane.sel.filter(|s| s.1 >= s.0 + LEAST) else { return false };
        self.hide_pointer_range(sel, false, cx);
        true
    }

    /// Every take's pointer shown again (the inspector's Show all).
    pub(super) fn show_all_pointer(&mut self, media: Id, cx: &mut Context<Self>) {
        self.change_look(media, |e| e.pointer_hidden.clear(), cx);
    }

    /// A drag along the lane: the stretch from where it began to `t`.
    pub(super) fn drag_pointer_sel(&mut self, from: u64, t: u64) {
        let total = self.seq().map_or(0, |s| s.duration_ms());
        self.pointer_lane.sel = Some((from.min(t), from.max(t).min(total)));
    }

    /// The lane's blocks: each take's hidden stretches on the timeline, (start, end, chosen).
    fn pointer_blocks(&self) -> Vec<(u64, u64, bool)> {
        let mut out = Vec::new();
        for (c, m) in self.pointer_takes() {
            let look = self.look_of(&m);
            let auto = self.auto_hidden(&m);
            let mut push = |r: &(u64, u64), chosen: bool| {
                let (a, b) = (r.0.max(c.in_ms), r.1.min(c.out_ms));
                if b > a {
                    out.push((Self::to_timeline(&c, a), Self::to_timeline(&c, b), chosen));
                }
            };
            auto.iter().for_each(|r| push(r, false));
            look.pointer_hidden.iter().for_each(|r| push(r, true));
        }
        out
    }

    pub(super) fn pointer_lane(&self, cx: &mut Context<Self>) -> Option<Div> {
        let takes = self.pointer_takes();
        if takes.is_empty() {
            return None;
        }
        let mut lane =
            div().id("ed-pointer-lane").relative().flex_1().h_full().overflow_hidden().cursor(CursorStyle::Crosshair);
        for (c, _) in &takes {
            let (l, w) = (self.x_of(c.start_ms), (c.end_ms() - c.start_ms) as f32 / 1000.0 * self.pps());
            lane = lane.child(
                div().absolute().top(px(7.)).bottom(px(7.)).left(px(l)).w(px(w)).rounded(px(3.)).bg(tok::wash_faint()),
            );
        }
        for (n, (a, b, chosen)) in self.pointer_blocks().into_iter().enumerate() {
            let (left, width) = (self.x_of(a), ((b - a) as f32 / 1000.0 * self.pps()).max(4.0));
            if left > 4000.0 || left + width < 0.0 {
                continue;
            }
            // chosen: hatched, dashed, struck through, "Hidden"; its own rules': dotted, quiet
            let block = div()
                .id(("ed-pointer-hidden", n))
                .absolute()
                .top(px(4.))
                .bottom(px(4.))
                .left(px(left))
                .w(px(width))
                .rounded(px(4.))
                .overflow_hidden()
                .border_1()
                .when(chosen, |d| d.border_dashed().border_color(rgb(0xF87171)).bg(rgba(0xF8717126)))
                .when(!chosen, |d| {
                    d.border_dashed().border_color(tok::text_tertiary()).bg(rgba(0xFFFFFF0A)).opacity(0.7)
                })
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(10.))
                .text_color(if chosen { rgb(0xFCA5A5) } else { tok::text_tertiary().into() })
                .when(chosen && width > 46.0, |d| d.child(div().whitespace_nowrap().child("Hidden")))
                // the strike through
                .child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .top_1_2()
                        .h(px(1.))
                        .bg(if chosen { rgb(0xF87171) } else { tok::text_tertiary().into() })
                        .opacity(0.8),
                );
            lane = lane.child(block);
        }
        if let Some((a, b)) = self.pointer_lane.sel.filter(|s| s.1 >= s.0 + LEAST) {
            let (left, width) = (self.x_of(a), ((b - a) as f32 / 1000.0 * self.pps()).max(2.0));
            lane = lane.child(
                div()
                    .absolute()
                    .top(px(2.))
                    .bottom(px(2.))
                    .left(px(left))
                    .w(px(width))
                    .rounded(px(4.))
                    .border_1()
                    .border_color(rgb(0xFFFFFF))
                    .bg(rgba(0xFFFFFF22)),
            );
            // the tip: what ⌫ does here
            let over_hidden = self.pointer_blocks().iter().any(|(x, y, chosen)| *chosen && *x <= a && b <= *y);
            lane = lane.child(
                div()
                    .id("ed-pointer-tip")
                    .absolute()
                    .top(px(3.))
                    .left(px(left + width + 6.0))
                    .h(px(22.))
                    .px_2()
                    .flex()
                    .items_center()
                    .gap_1()
                    .rounded(px(5.))
                    .bg(tok::bg_panel())
                    .border_1()
                    .border_color(tok::border())
                    .text_size(px(11.))
                    .text_color(tok::text())
                    .cursor_pointer()
                    .child(if over_hidden { "Show pointer ⇧⌫" } else { "Hide pointer ⌫" })
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if over_hidden {
                            this.show_picked_pointer(cx);
                        } else {
                            this.hide_picked_pointer(cx);
                        }
                    })),
            );
        }
        let lane = lane
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    let Some(t) = this.time_at(ev.position.x) else { return };
                    // (nothing else is picked while the lane is)
                    this.pick_only(None);
                    this.zoom_sel = None;
                    this.layout_sel = None;
                    this.keys_sel = None;
                    // a hidden stretch is picked whole (to show it again)
                    if let Some((a, b, _)) =
                        this.pointer_blocks().into_iter().find(|(a, b, chosen)| *chosen && *a <= t && t < *b)
                    {
                        this.pointer_lane.sel = Some((a, b));
                        cx.notify();
                        return;
                    }
                    this.pointer_lane.sel = None;
                    this.begin_drag(Drag::PointerSel { from: t });
                    cx.notify();
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                    // right-click on a stretch picks it; elsewhere it leaves the pick as it is
                    if let Some(t) = this.time_at(ev.position.x)
                        && !this.pointer_lane.sel.is_some_and(|(a, b)| a <= t && t <= b)
                    {
                        this.pointer_lane.sel = None;
                        let hit = this.pointer_blocks().into_iter().find(|(a, b, chosen)| *chosen && *a <= t && t < *b);
                        this.pointer_lane.sel = hit.map(|(a, b, _)| (a, b));
                        cx.notify();
                    }
                }),
            )
            .context_menu({
                let ed = cx.entity().downgrade();
                move |m, _, _| {
                    let (hide, show) = (ed.clone(), ed.clone());
                    m.item(PopupMenuItem::new("Hide pointer here  ⌫").icon(ui::icon("eye-off")).on_click(
                        move |_, _, cx| {
                            if let Some(e) = hide.upgrade() {
                                e.update(cx, |e, cx| {
                                    e.hide_picked_pointer(cx);
                                });
                            }
                        },
                    ))
                    .item(
                        PopupMenuItem::new("Show pointer here  ⇧⌫").icon(ui::icon("eye")).on_click(move |_, _, cx| {
                            if let Some(e) = show.upgrade() {
                                e.update(cx, |e, cx| {
                                    e.show_picked_pointer(cx);
                                });
                            }
                        }),
                    )
                }
            });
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
            .child(ui::icon("mouse-pointer-2").size(px(13.)).text_color(tok::text_tertiary()))
            .child(with_hint(
                div().text_size(px(11.)).text_color(tok::text_tertiary()).child("Pointer"),
                "Drag across the lane to select a stretch, then press ⌫ to hide the pointer there. Hidden stretches stay on the lane, struck through; ⇧⌫ brings them back. Dotted stretches are hidden by While typing or Hide when idle.",
            ));
        Some(
            div()
                .flex()
                .h(px(POINTER_H))
                .border_b_1()
                .border_color(tok::border())
                .bg(rgba(0xF8717110))
                .child(header)
                .child(lane),
        )
    }
}

impl EditSession {
    /// The Click sounds fold of a take's Screen tab: a sound at each mouse click, made from the
    /// take's click log when it plays or exports (docs/plans/screen-studio-leftovers.md, 6).
    pub(super) fn take_clicks_section(&self, m: &Media, body: Div, cx: &mut Context<Self>) -> Div {
        use lightair_model::{ClickKind, ClickSound};
        let c: ClickSound = self.look_of(m).click_sound;
        let mid = m.id;
        let summary = if c.on { format!("{} · {:.0}%", c.kind.name(), c.volume * 100.0) } else { "Off".to_string() };
        let more =
            {
                let kinds: Vec<(&'static str, ClickKind)> = ClickKind::ALL.iter().map(|k| (k.name(), *k)).collect();
                let kind = c.kind;
                let volume = c.volume;
                div()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .child(with_hint(
                        div().text_size(px(12.)).text_color(tok::text_secondary()).child("Sound"),
                        "Soft is a low thump, Tick is short and dry, Key is a press and its release, Pop is a bubble.",
                    ))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(div().flex_1().child(self.chips(
                                "ed-click-kind",
                                &kinds,
                                c.kind,
                                move |this, v, cx| this.change_look(mid, |e| e.click_sound.kind = v, cx),
                                cx,
                            )))
                            .child(ui::icon_button("ed-click-play", "play", tok::text_secondary()).on_click(
                                cx.listener(move |_, _, _, _| lightair_render::clicks::preview(kind, volume)),
                            )),
                    )
                    .child(self.number(
                        SharedString::from("ed-click-volume"),
                        "Volume",
                        c.volume * 100.0,
                        format!("{:.0}%", c.volume * 100.0),
                        0.5,
                        5.0,
                        Some(35.0),
                        Rc::new(move |this: &mut Self, v: f32, cx: &mut Context<Self>| {
                            this.change_look(mid, |e| e.click_sound.volume = (v / 100.0).clamp(0.0, 1.0), cx)
                        }),
                        cx,
                    ))
            };
        let on_row = div()
            .flex()
            .items_center()
            .gap_2()
            .min_h(px(28.))
            .child(
                with_hint(
                    div().text_size(px(12.)).text_color(tok::text_secondary()).child("Play on click"),
                    "Plays a soft click sound at each mouse click in the take. Hide the pointer for a stretch (Pointer lane) to silence it there.",
                )
                .flex_1(),
            )
            .child(ui::switch_small("ed-click-on", c.on).on_click(cx.listener(move |this, _, _, cx| {
                this.change_look(mid, |e| e.click_sound.on = !e.click_sound.on, cx)
            })));
        let open = self.look_open.contains("clicks");
        body.child(self.fold("clicks", "Click sounds", summary, cx)).child(ui::motion::reveal(
            "ed-look-clicks",
            8.,
            open,
            move || {
                div().flex().flex_col().gap_1p5().child(on_row).child(ui::motion::reveal(
                    "ed-click-more",
                    6.,
                    c.on,
                    move || more,
                ))
            },
        ))
    }
}
