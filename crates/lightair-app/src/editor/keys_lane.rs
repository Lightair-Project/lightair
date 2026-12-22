//! The Keys lane on a take's timeline (docs/plans/small-controls.md): one block for each group of
//! keys the renderer draws, under the zoom track, shown while a take in the project has Show keys
//! on. Drag across it (or click a block) to pick a stretch, ⌫ or the menu hides the keys in it.
//! Hidden stretches stay on the lane, dashed and struck through; Show brings them back. They go
//! in the take's `keys_hidden` (source time), so nothing is deleted from its input log.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use lightair_render::keycaps::{self, KeyEv};
use lightair_render::sequence::Clip;

use super::*;

pub(super) const KEYS_H: f32 = 30.0;

/// Key events by a take's folder and when the medium starts in its log.
type Events = HashMap<(PathBuf, u64), Rc<Vec<KeyEv>>>;

thread_local! {
    /// The key events of each take's input log, by when its medium starts in it, read once.
    static EVENTS: RefCell<Events> = Default::default();
}

fn events_of(folder: &Path, m: &Media) -> Rc<Vec<KeyEv>> {
    EVENTS.with(|e| {
        e.borrow_mut()
            .entry((folder.to_path_buf(), m.screen.as_ref().map_or(0, |s| s.start_ms)))
            .or_insert_with(|| {
                let log = m.take_log();
                Rc::new(log.map(|l| keycaps::events_of(&l)).unwrap_or_default())
            })
            .clone()
    })
}

/// `v` with the stretch `a..b` added (overlaps merged).
fn hide_range(v: &mut Vec<(u64, u64)>, a: u64, b: u64) {
    v.push((a, b));
    v.sort_unstable();
    let mut out: Vec<(u64, u64)> = Vec::new();
    for (x, y) in v.drain(..) {
        match out.last_mut() {
            Some(l) if x <= l.1 => l.1 = l.1.max(y),
            _ => out.push((x, y)),
        }
    }
    *v = out;
}

/// `v` with the stretch `a..b` taken out (a range that covers it splits).
fn show_range(v: &mut Vec<(u64, u64)>, a: u64, b: u64) {
    let mut out = Vec::new();
    for &(x, y) in v.iter() {
        if y <= a || x >= b {
            out.push((x, y));
            continue;
        }
        if x < a {
            out.push((x, a));
        }
        if y > b {
            out.push((b, y));
        }
    }
    *v = out;
}

/// A take's clip on the picture tracks, with its medium.
struct TakeClip {
    clip: Clip,
    media: Media,
    folder: PathBuf,
}

impl EditSession {
    fn take_clips(&self) -> Vec<TakeClip> {
        let Some(s) = self.view() else { return Vec::new() };
        s.tracks
            .iter()
            .filter(|t| t.kind == TrackKind::Video && !t.hidden)
            .flat_map(|t| &t.clips)
            .filter(|c| c.content.is_none())
            .filter_map(|c| {
                let m = s.media(c.media)?;
                let folder = m.studio_take.clone()?;
                Some(TakeClip { clip: c.clone(), media: m.clone(), folder })
            })
            .collect()
    }

    /// Whether the Keys lane shows: a take in the project has Show keys on.
    pub(super) fn has_keys_lane(&self) -> bool {
        self.take_clips().iter().any(|t| self.look_of(&t.media).keys.on)
    }

    /// Timeline time of a take's time (ms), for the clip playing it.
    fn timeline_of(c: &Clip, source: u64) -> f32 {
        c.start_ms as f32 + (source as f32 - c.in_ms as f32) / c.speed.max(0.01)
    }

    /// The take's key groups, with whether each is hidden.
    fn key_groups(&self, t: &TakeClip) -> Vec<(keycaps::Group, bool)> {
        let look = self.look_of(&t.media);
        let hidden = look.keys_hidden.clone();
        let events = events_of(&t.folder, &t.media);
        keycaps::groups(&events, &look.keys, &[])
            .into_iter()
            .map(|g| {
                let h = hidden.iter().any(|&(a, b)| a <= g.start_ms && g.start_ms < b);
                (g, h)
            })
            .collect()
    }

    /// Hides (or shows) the keys in the picked stretch of the timeline: true if there was one.
    pub(super) fn hide_keys_selection(&mut self, hide: bool, cx: &mut Context<Self>) -> bool {
        let Some((a, b)) = self.keys_sel.filter(|(a, b)| b > a) else { return false };
        for t in self.take_clips() {
            let (from, to) = (a.max(t.clip.start_ms), b.min(t.clip.end_ms()));
            if to <= from {
                continue;
            }
            let (sa, sb) = (t.clip.source_held(from), t.clip.source_held(to.saturating_sub(1)) + 1);
            self.change_look(
                t.media.id,
                move |e| {
                    if hide { hide_range(&mut e.keys_hidden, sa, sb) } else { show_range(&mut e.keys_hidden, sa, sb) }
                },
                cx,
            );
        }
        cx.notify();
        true
    }

    /// The Keys lane, under the zoom track.
    pub(super) fn keys_lane(&self, cx: &mut Context<Self>) -> Option<Div> {
        let takes: Vec<TakeClip> = self.take_clips().into_iter().filter(|t| self.look_of(&t.media).keys.on).collect();
        if takes.is_empty() {
            return None;
        }
        let mut lane = div().id("ed-keys-lane").relative().flex_1().h_full().overflow_hidden();
        for t in &takes {
            let (l, w) = (self.x_of(t.clip.start_ms), t.clip.len_ms() as f32 / 1000.0 * self.pps());
            lane = lane.child(
                div().absolute().top(px(4.)).bottom(px(4.)).left(px(l)).w(px(w)).rounded(px(4.)).bg(tok::wash_faint()),
            );
            let stay = self.look_of(&t.media).keys.stay_ms as u64;
            for (n, (g, hidden)) in self.key_groups(t).into_iter().enumerate() {
                if g.end_ms < t.clip.in_ms || g.start_ms >= t.clip.out_ms {
                    continue;
                }
                let start = Self::timeline_of(&t.clip, g.start_ms.max(t.clip.in_ms)).max(t.clip.start_ms as f32);
                let end = Self::timeline_of(&t.clip, g.end_ms + stay).min(t.clip.end_ms() as f32);
                let (left, width) = (self.x_of(start as u64), ((end - start) / 1000.0 * self.pps()).max(10.0));
                if left > 4000.0 || left + width < 0.0 {
                    continue;
                }
                let on = self.keys_sel.is_some_and(|(a, b)| (a as f32) < end && start < b as f32 && b > a);
                let (s_ms, e_ms) = (start as u64, end as u64);
                lane = lane.child(
                    div()
                        .id(("ed-key", n))
                        .absolute()
                        .top(px(5.))
                        .bottom(px(5.))
                        .left(px(left))
                        .w(px(width))
                        .rounded(px(4.))
                        .overflow_hidden()
                        .flex()
                        .items_center()
                        .px_1()
                        .font_family(crate::ui::MONO)
                        .text_size(px(11.))
                        .whitespace_nowrap()
                        .border_1()
                        .border_color(if on { rgb(0xFFFFFF) } else { rgba(0x00000000) })
                        .when(!hidden, |d| d.bg(tok::bg_selected()).text_color(tok::text()))
                        .when(hidden, |d| {
                            d.border_dashed().border_color(tok::text_tertiary()).text_color(tok::text_tertiary())
                        })
                        .child({
                            let label = g.caps.join(" ");
                            div().when(hidden, |d| d.line_through()).child(label)
                        })
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.keys_sel = Some((s_ms, e_ms));
                                cx.notify();
                            }),
                        ),
                );
            }
        }
        // the picked stretch, and what to do with it
        if let Some((a, b)) = self.keys_sel.filter(|(a, b)| b > a) {
            let (l, w) = (self.x_of(a), (b - a) as f32 / 1000.0 * self.pps());
            let all_hidden = {
                let mut any = false;
                let mut all = true;
                for t in &takes {
                    for (g, h) in self.key_groups(t) {
                        let at = Self::timeline_of(&t.clip, g.start_ms);
                        if at >= a as f32 && at < b as f32 {
                            any = true;
                            all &= h;
                        }
                    }
                }
                any && all
            };
            lane = lane
                .child(
                    div()
                        .absolute()
                        .top(px(1.))
                        .bottom(px(1.))
                        .left(px(l))
                        .w(px(w.max(2.)))
                        .rounded(px(3.))
                        .border_1()
                        .border_color(rgb(0xFFFFFF)),
                )
                .child(
                    div()
                        .id("ed-keys-tip")
                        .absolute()
                        .top(px(5.))
                        .bottom(px(5.))
                        .left(px(l + w.max(2.) + 4.))
                        .px_2()
                        .flex()
                        .items_center()
                        .rounded(px(4.))
                        .bg(tok::bg_panel())
                        .border_1()
                        .border_color(tok::border())
                        .text_size(px(11.))
                        .text_color(tok::text())
                        .whitespace_nowrap()
                        .cursor_pointer()
                        .child(if all_hidden { "Show these keys" } else { "Hide these keys ⌫" })
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.hide_keys_selection(all_hidden, cx);
                            }),
                        ),
                );
        }
        let lane = lane
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    let Some(t) = this.time_at(ev.position.x) else { return };
                    this.keys_sel = Some((t, t));
                    this.begin_drag(Drag::Keys { anchor: t });
                    cx.notify();
                }),
            )
            .context_menu({
                let ed = cx.entity().downgrade();
                move |m, _, _| {
                    let (hide, show) = (ed.clone(), ed.clone());
                    m.item(PopupMenuItem::new("Hide keys here").icon(ui::icon("eye-off")).on_click(move |_, _, cx| {
                        if let Some(e) = hide.upgrade() {
                            e.update(cx, |e, cx| {
                                e.hide_keys_selection(true, cx);
                            });
                        }
                    }))
                    .item(PopupMenuItem::new("Show keys here").icon(ui::icon("eye")).on_click(
                        move |_, _, cx| {
                            if let Some(e) = show.upgrade() {
                                e.update(cx, |e, cx| {
                                    e.hide_keys_selection(false, cx);
                                });
                            }
                        },
                    ))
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
            .child(ui::icon("keyboard").size(px(13.)).text_color(tok::text_tertiary()))
            .child(div().flex_1().text_size(px(11.)).text_color(tok::text_tertiary()).child("Keys"));
        Some(div().flex().h(px(KEYS_H)).border_b_1().border_color(tok::border()).child(header).child(lane))
    }

    /// A drag across the Keys lane to timeline time `t`.
    pub(super) fn drag_keys(&mut self, anchor: u64, t: u64) {
        self.keys_sel = Some((anchor.min(t), anchor.max(t)));
    }
}
