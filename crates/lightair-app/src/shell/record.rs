//! [● Record | ⌄] in the title bar (docs/plans/raw-recording.md, "One Record, with a Raw switch"):
//! Record always gives the finished video; its menu's one switch, Raw, also keeps every part of it for
//! the Editor. The menu stays open as it's switched, and the ⌄ goes while recording. And the card once a
//! recording with its parts is in the Library.

use std::time::Instant;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Selectable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use lightair_host::outputs::OutputState;
use lightair_model::{Command, RecordingSettings};

use super::{Place, StudioWindow};
use crate::ui::{self, tok};

/// The menu's width (Quick Record's is the same).
const MENU_W: f32 = 262.;

/// Record's menu, as the main window keeps it.
#[derive(Default)]
pub(super) struct RecordMenu {
    open: bool,
    /// When a click outside last closed it (that click on the ⌄ mustn't open it again).
    closed: Option<Instant>,
}

impl StudioWindow {
    /// The record button, ⌘R and the menus: starts a recording, or stops the one running.
    pub(crate) fn record_click(&mut self, cx: &mut Context<Self>) {
        // stopping with guests' recordings still coming: warned once
        if self.guests_stop_check(cx) {
            return;
        }
        self.record_menu.open = false;
        self.studio.update(cx, |s, cx| s.toggle_recording(cx));
        cx.notify();
    }

    /// Turns Raw on or off (kept in the workspace; the mixer's REC buttons follow it).
    pub(super) fn set_raw(&mut self, raw: bool, cx: &mut Context<Self>) {
        self.studio.update(cx, |s, cx| {
            let settings = RecordingSettings { raw, ..s.workspace().outputs.recording.clone() };
            let _ = s.execute(Command::SetRecordingSettings { settings }, cx);
        });
        cx.notify();
    }

    /// The shortcut's and the menus' way to turn Raw on or off: said, as the switch isn't in sight.
    pub(super) fn toggle_raw(&mut self, cx: &mut Context<Self>) {
        let raw = !self.studio.read(cx).workspace().outputs.recording.raw;
        self.set_raw(raw, cx);
        self.studio.update(cx, |s, cx| {
            let on = if raw { "Raw is on: every part is kept too, for the Editor" } else { "Raw is off" };
            s.issue = Some(if s.is_recording() { format!("{on}, from the next recording").into() } else { on.into() });
            cx.notify();
        });
    }

    /// For checks: a recording with Raw on started, or the one running stopped.
    pub(crate) fn record_raw_check(&mut self, cx: &mut Context<Self>) {
        if !self.studio.read(cx).is_recording() {
            self.set_raw(true, cx);
        }
        self.studio.update(cx, |s, cx| s.toggle_recording(cx));
        cx.notify();
    }

    /// Opens or closes Record's menu.
    pub(super) fn toggle_record_menu(&mut self, cx: &mut Context<Self>) {
        if self.record_menu.closed.take().is_some_and(|t| t.elapsed().as_millis() < 300) {
            return;
        }
        self.record_menu.open = !self.record_menu.open;
        cx.notify();
    }

    /// [● Record | ⌄]: the record button and its menu.
    /// (`compact`: idle, just its symbol, the label in the tooltip.)
    pub(super) fn record_control(
        &self,
        rec: &lightair_host::outputs::OutputStatus,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let studio = self.studio.read(cx);
        let clock = |t: u64| format!("{:02}:{:02}:{:02}", t / 3600, (t / 60) % 60, t % 60);
        let raw = studio.workspace().outputs.recording.raw;
        let shown_time = |seconds: u64, paused: bool| if paused { format!("❚❚ {}", clock(seconds)) } else { clock(seconds) };
        let stop = |label: String| (true, label, ui::keys_label("Stop recording (⌘R)").into_owned());
        // (stop, label, tooltip); one clock for the video and its parts
        let (active, label, tip): (bool, String, String) = if let Some(t) = studio.studio_take_elapsed() {
            stop(shown_time(t.as_secs(), studio.studio_take_paused()))
        } else {
            match rec.state {
                OutputState::Active { since } | OutputState::Reconnecting { since } => {
                    stop(shown_time(rec.recorded(since).as_secs(), rec.paused))
                }
                OutputState::Starting | OutputState::Stopping => (true, "…".into(), String::new()),
                _ if studio.is_recording() => stop("Audio".into()),
                _ => {
                    let tip = match raw {
                        false => "Record the show as it's on air (⌘R)",
                        true => "Record the show as it's on air (⌘R). Raw is on: every part is kept too, for the Editor",
                    };
                    (false, "Record".into(), ui::keys_label(tip).into_owned())
                }
            }
        };
        // red and the stop square ease in as it records, out as it stops; the button's width
        // follows its label (`revealed`)
        let now = Instant::now();
        let on = ui::motion::remembered(&"record-on".into(), if active { 1.0 } else { 0.0 }, now);
        let t = on.value(now);
        let shown = !compact || active;
        if on.moving(now) {
            self.motion_frame.set(true);
        }
        let symbol = div().flex_none().size(px(10.0 - t)).rounded(px(5.0 - 3.0 * t)).bg(ui::motion::mix_color(
            tok::live(),
            rgb(0xFFFFFF).into(),
            t,
        ));
        let main = div()
            .id("record")
            .flex()
            .items_center()
            .gap_1p5()
            .h_full()
            .pl_2p5()
            .pr_2()
            .rounded_l(px(7.))
            // (its right corners round as the ⌄ beside it goes, while it records)
            .rounded_r(px(7. * t))
            .cursor_pointer()
            .when(t > 0.0, |d| {
                d.bg(ui::motion::mix_color(tok::bg_panel(), tok::live(), t)).text_color(ui::motion::mix_color(
                    tok::text(),
                    rgb(0xFFFFFF).into(),
                    t,
                ))
            })
            .when(t <= 0.0, |d| d.hover(|d| d.bg(tok::bg_selected())))
            .child(symbol)
            .when(shown, |d| {
                d.child(
                    div()
                        .flex_none()
                        .whitespace_nowrap()
                        .text_size(px(13.))
                        .when(active, |d| d.font_family(ui::MONO))
                        .child(label),
                )
            })
            .when(!tip.is_empty(), |d| d.tooltip(ui::tip(tip)))
            .on_click(cx.listener(|this, _, _, cx| this.record_click(cx)));
        let open = self.record_menu.open && !active;
        let chevron = Button::new("record-menu")
            .icon(ui::icon("chevron-down"))
            .xsmall()
            .ghost()
            .selected(open)
            .when(!open, |b| b.tooltip("What a recording keeps"))
            .on_click(cx.listener(|this, _, _, cx| this.toggle_record_menu(cx)));
        div()
            .flex()
            .items_center()
            .h(px(30.))
            .rounded(px(8.))
            .bg(tok::bg_panel())
            .border_1()
            .border_color(ui::motion::mix_color(tok::border(), tok::live(), t))
            // (where it is: guests' recordings open under it)
            .child({
                let at = self.guests_ui.chip.clone();
                canvas(move |b, _, _| at.set(Some(b)), |_, _, _, _| {}).absolute().top_0().left_0().size_full()
            })
            .relative()
            .children(self.revealed("record-main", true, 0.0, false, true, main))
            // (it shrinks away as recording starts)
            .children(self.revealed(
                "record-mode",
                !active,
                0.0,
                false,
                true,
                div()
                    .flex()
                    .items_center()
                    .h_full()
                    .child(div().w(px(1.)).h(px(16.)).bg(tok::border()))
                    .child(div().px_0p5().child(chevron)),
            ))
            .children(open.then(|| self.record_menu_card(raw, cx)))
            .into_any_element()
    }

    /// The menu: Raw, a switch. It stays open as it's switched; a click elsewhere closes it.
    fn record_menu_card(&self, raw: bool, cx: &mut Context<Self>) -> AnyElement {
        let card = div()
            .id("record-menu-card")
            .w(px(MENU_W))
            .p(px(5.))
            .rounded(px(11.))
            .bg(tok::bg_raised())
            .border_1()
            .border_color(tok::border_strong())
            .shadow_lg()
            .text_color(tok::text())
            .occlude()
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.record_menu.closed = Some(Instant::now());
                this.record_menu.open = false;
                cx.notify();
            }))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .pt(px(5.))
                    .pb(px(6.))
                    .px(px(8.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .text_size(px(13.))
                            .child(div().flex_1().font_weight(FontWeight::SEMIBOLD).child("Raw"))
                            .child(ui::switch_small("record-raw", raw).on_click(cx.listener(move |this, _, _, cx| this.set_raw(!raw, cx)))),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .line_height(px(16.))
                            .text_color(tok::text_secondary())
                            .child("Also keep every part, for the Editor"),
                    ),
            );
        div()
            .absolute()
            .top(px(36.))
            .right_0()
            .size_0()
            .child(deferred(anchored().anchor(Anchor::TopRight).snap_to_window_with_margin(px(8.)).child(card)).with_priority(1))
            .into_any_element()
    }

    /// After a recording with its parts: where it went.
    pub(super) fn recording_card(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.studio.read(cx).last_studio_take.as_ref()?;
        let coming = self.guests_still_coming(cx);
        // (not over the Editor's timeline: whoever is there has found it)
        if self.place == super::Place::Editor && coming.is_none() {
            return None;
        }
        let detail = match &coming {
            // guests' own recordings, still on their way
            Some(coming) => format!("{coming} · their pages must stay open"),
            None if self.guest_recordings_count(cx).is_some() => {
                "In the Library, with its parts and its guests' own recordings".into()
            }
            None => "In the Library, with its parts for the Editor".into(),
        };
        Some(
            div()
                .absolute()
                .right(px(16.))
                .bottom(px(40.))
                .flex()
                .items_center()
                .gap_3()
                .p_3()
                .rounded(px(12.))
                .bg(tok::bg_panel())
                .border_1()
                .border_color(tok::border_strong())
                .shadow_lg()
                .child(ui::icon("circle-check").size(px(18.)).text_color(tok::ok()))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .child(div().font_weight(FontWeight::MEDIUM).child("Recording saved"))
                        .child(div().text_size(px(11.)).text_color(tok::text_tertiary()).child(detail)),
                )
                .when(coming.is_some(), |d| {
                    d.child(
                        Button::new("take-card-guests")
                            .label("Guests' recordings")
                            .small()
                            .ghost()
                            .on_click(cx.listener(|this, _, _, cx| this.open_guest_recordings(cx))),
                    )
                })
                .child(Button::new("take-card-library").label("Show").small().outline().on_click(cx.listener(
                    |this, _, _, cx| {
                        this.studio.update(cx, |s, _| s.last_studio_take = None);
                        this.show_place(Place::Library, cx);
                    },
                )))
                .child(ui::icon_button("take-card-close", "x", tok::text_tertiary()).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.studio.update(cx, |s, _| s.last_studio_take = None);
                        cx.notify();
                    },
                )))
                .into_any_element(),
        )
    }
}
