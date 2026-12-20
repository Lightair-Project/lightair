//! The player's transport (docs/editor-ui.md, docs/plans/transport-bar.md): in, to the start,
//! back a frame, play, forward a frame, to the end, out, and loop; the marked length; and the in
//! and out marks themselves, shaded on the ruler.
//! An export with marks set takes what's between them unless told otherwise.

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

use super::commands::Cmd;
use super::{EditSession, HEADER_W, RULER_H};
use crate::ui::{self, tok};

impl EditSession {
    /// The in mark (kept with the canvas: `Sequence.range`, its start; none when at 0).
    pub(super) fn mark_in(&self) -> Option<u64> {
        self.seq()?.range.map(|r| r.0).filter(|a| *a > 0)
    }

    /// The out mark (`Sequence.range`, its end; none when open-ended).
    pub(super) fn mark_out(&self) -> Option<u64> {
        self.seq()?.range.map(|r| r.1).filter(|b| *b != u64::MAX)
    }

    /// The in (or out) mark at the playhead; again where it is, it goes. Kept with the canvas
    /// (an undo step).
    pub(super) fn set_mark(&mut self, inward: bool, cx: &mut Context<Self>) {
        let t = self.playhead;
        let (mut a, mut b) = (self.mark_in(), self.mark_out());
        let mark = if inward { &mut a } else { &mut b };
        *mark = if *mark == Some(t) { None } else { Some(t) };
        // an out before the in (or the other way): the other goes
        if let (Some(x), Some(y)) = (a, b)
            && y <= x
        {
            if inward {
                b = None;
            } else {
                a = None;
            }
        }
        let range = (a.is_some() || b.is_some()).then(|| (a.unwrap_or(0), b.unwrap_or(u64::MAX)));
        self.change(|s| s.range = range, cx);
    }

    /// The transport under the player (docs/plans/transport-bar.md): in, to the start, back a
    /// frame, play, forward a frame, to the end, out, then loop; every button the same size and
    /// spacing, Play a rounded square. `narrow`: only back, play, forward and loop (in, out,
    /// start and end keep their keys, I, O, Home and End).
    pub(super) fn transport(&self, narrow: bool, cx: &mut Context<Self>) -> Div {
        let button = |id: &'static str, icon: &'static str, on: bool, cmd: Cmd, cx: &mut Context<Self>| {
            div()
                .id(id)
                .size(px(30.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.))
                .cursor_pointer()
                .when(on, |d| d.bg(tok::bg_selected()))
                .hover(|d| d.bg(tok::bg_raised()))
                .child(ui::icon(icon).size(px(16.)).text_color(if on { tok::text() } else { tok::text_secondary() }))
                .tooltip(ui::tip(Self::tip_for(cmd)))
                .on_click(cx.listener(move |this, _, _, cx| this.run(cmd, cx)))
        };
        // (shuttling with J/K/L counts: the button pauses it)
        let playing = self.playing.is_some() || self.shuttle.is_some();
        let play = div()
            .id("ed-play")
            .mx_1()
            .w(px(40.))
            .h(px(30.))
            .rounded(px(7.))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .bg(tok::text())
            .hover(|d| d.opacity(0.9))
            .child(ui::icon(if playing { "pause" } else { "play" }).size(px(16.)).text_color(tok::bg_app()))
            .tooltip(ui::tip(Self::tip_for(Cmd::Play)))
            .on_click(cx.listener(|this, _, _, cx| this.play(cx)));
        let looping = self.looping;
        let loop_button = div()
            .id("ed-loop")
            .size(px(30.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(6.))
            .cursor_pointer()
            .when(looping, |d| d.bg(tok::live().opacity(0.16)))
            .when(!looping, |d| d.hover(|d| d.bg(tok::bg_raised())))
            .child(ui::icon("repeat").size(px(16.)).text_color(if looping { tok::live() } else { tok::text_secondary() }))
            .tooltip(ui::tip(if looping { "Loop: on" } else { "Loop" }))
            .on_click(cx.listener(|this, _, _, cx| {
                this.looping = !this.looping;
                cx.notify();
            }));
        let (marked_in, marked_out) = (self.mark_in().is_some(), self.mark_out().is_some());
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap_0p5()
            .when(!narrow, |d| {
                d.child(button("ed-mark-in", "lightair-mark-in", marked_in, Cmd::MarkIn, cx))
                    .child(button("ed-to-start", "skip-back", false, Cmd::Start, cx))
            })
            .child(button("ed-frame-back", "chevron-left", false, Cmd::FrameBack, cx))
            .child(play)
            .child(button("ed-frame-forward", "chevron-right", false, Cmd::FrameForward, cx))
            .when(!narrow, |d| {
                d.child(button("ed-to-end", "skip-forward", false, Cmd::End, cx))
                    .child(button("ed-mark-out", "lightair-mark-out", marked_out, Cmd::MarkOut, cx))
            })
            .child(div().w(px(1.)).h(px(16.)).mx_1p5().bg(tok::border()))
            .child(loop_button)
    }

    /// The length between in and out, in blue (as the marks are on the ruler), when both are set.
    pub(super) fn marked_length(&self) -> Option<AnyElement> {
        let (a, b) = (self.mark_in()?, self.mark_out()?);
        Some(
            div()
                .id("ed-marked")
                .flex()
                .flex_none()
                .items_center()
                .gap_1p5()
                .ml_2()
                .px_2()
                .py_0p5()
                .rounded(px(5.))
                .bg(tok::info().opacity(0.14))
                .text_color(tok::info())
                .font_family(crate::ui::MONO)
                .text_size(px(11.5))
                .child(ui::icon("lightair-mark-in").size(px(12.)).text_color(tok::info()))
                .child(self.tc(b.saturating_sub(a)))
                .child(ui::icon("lightair-mark-out").size(px(12.)).text_color(tok::info()))
                .tooltip(ui::tip("Marked: from in to out (an export takes this part)"))
                .into_any_element(),
        )
    }

    /// In and out on the timeline: the range between them shaded under the ruler, a bracket at
    /// each.
    pub(super) fn marks_overlay(&self) -> Option<AnyElement> {
        if self.mark_in().is_none() && self.mark_out().is_none() {
            return None;
        }
        let end = self.seq().map_or(0, |s| s.duration_ms());
        let a = HEADER_W + self.x_of(self.mark_in().unwrap_or(0));
        let b = HEADER_W + self.x_of(self.mark_out().unwrap_or(end));
        let (a, b) = (a.max(HEADER_W), b.max(HEADER_W));
        let bracket = |x: f32, left: bool| {
            div()
                .absolute()
                .top(px(2.))
                .left(px(if left { x } else { x - 7.0 }))
                .w(px(7.))
                .h(px(RULER_H - 4.0))
                .border_color(rgb(0x60A5FA))
                .border_t_2()
                .border_b_2()
                .when(left, |d| d.border_l_2())
                .when(!left, |d| d.border_r_2())
        };
        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .child(
                    div()
                        .absolute()
                        .top(px(0.))
                        .left(px(a))
                        .w(px((b - a).max(0.0)))
                        .h(px(RULER_H))
                        .bg(rgba(0x60A5FA30)),
                )
                .when(self.mark_in().is_some(), |d| d.child(bracket(a, true)))
                .when(self.mark_out().is_some(), |d| d.child(bracket(b, false)))
                .into_any_element(),
        )
    }
}
