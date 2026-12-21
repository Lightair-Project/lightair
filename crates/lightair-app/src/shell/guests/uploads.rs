//! Guests' own recordings, from the host's side: each guest's browser records them at full
//! quality while the show records, and sends it here (or to the host's storage). An overview of
//! everyone's (who's sending, who waits their turn, who sends after the show, who's done, and this
//! Mac's download) opens from Record's menu, a guest's Inspector and the raw recording's card;
//! after the show it says what's still coming and from whom; stopping the recording with uploads
//! coming warns once.

use gpui_kit::component::Sizable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use lightair_host::guests::api::{Preset, Route};
use lightair_model::Source;

use super::inspector::{about, size};
use super::{Look, StudioWindow, avatar, preset_of, service, store};
use crate::ui::{self, tok};

/// A guest whose own recording is part of this show.
struct Rec {
    source: Source,
    look: Look,
}

impl Rec {
    fn done(&self) -> bool {
        self.look.facts.upload.as_ref().is_some_and(|u| u.complete)
    }

    /// How long until it's all here, as far as anyone can say.
    fn eta(&self) -> Option<u64> {
        let u = self.look.facts.upload.as_ref()?;
        u.eta_s.or_else(|| (u.kbps > 0).then(|| u.total.saturating_sub(u.here) * 8 / 1000 / u.kbps as u64))
    }

    fn first(&self) -> &str {
        self.source.name.split_whitespace().next().unwrap_or(&self.source.name)
    }
}

impl StudioWindow {
    /// Guests whose own recordings are part of the show now (recording, or sending).
    fn guest_recs(&self, cx: &App) -> Vec<Rec> {
        let workspace = self.studio.read(cx).workspace().clone();
        let mut v: Vec<Rec> = workspace
            .sources
            .values()
            .filter(|s| s.kind == super::KIND)
            .map(|s| Rec { source: (**s).clone(), look: Look::of(s) })
            .filter(|r| {
                r.look.facts.upload.is_some()
                    || r.look.facts.report.as_ref().is_some_and(|p| p.recording["state"].as_str() == Some("recording"))
            })
            .collect();
        v.sort_by(|a, b| a.source.name.cmp(&b.source.name));
        v
    }

    /// The recording guests record for: started and stopped with the raw recording or the
    /// recording (each guest's page records along, and sends it into the recording's folder).
    pub(super) fn sync_guest_recording(&mut self, cx: &mut Context<Self>) {
        let now = self.studio.read(cx).guests_recording();
        let was = self.guests_ui.recording.clone();
        if now.as_ref().map(|n| &n.0) == was.as_ref().map(|w| &w.0) {
            return;
        }
        if let Some((rec, _, _)) = &was {
            service().stop_recording(rec);
            // the show is over unless it's still on air: guests' calls stop, uploads go on
            if !lightair_host::outputs::runtime().any_stream_running() {
                service().show_ended();
            }
        }
        if let Some((rec, raw, folder)) = &now
            && let Err(e) = service().start_recording(rec, *raw, folder)
        {
            tracing::warn!(%e, "guests: their recordings didn't start");
        }
        self.guests_ui.recording = now;
        cx.notify();
    }

    /// Stopping the recording while guests' recordings are still coming: warned once (true when
    /// the warning is shown instead of stopping).
    pub(in crate::shell) fn guests_stop_check(&mut self, cx: &mut Context<Self>) -> bool {
        let Some((rec, _, _)) = self.guests_ui.recording.clone() else { return false };
        if self.guests_ui.warned.as_deref() == Some(rec.as_str()) {
            return false;
        }
        if !self.guest_recs(cx).iter().any(|r| !r.done()) {
            return false;
        }
        self.guests_ui.warned = Some(rec);
        self.guests_ui.warning = true;
        cx.notify();
        true
    }

    /// "Still coming: Leo 20 min, Maya 12 min": after the show, while any guest's recording
    /// isn't all here.
    pub(in crate::shell) fn guests_still_coming(&self, cx: &App) -> Option<String> {
        let recs = self.guest_recs(cx);
        let coming: Vec<String> = recs
            .iter()
            .filter(|r| !r.done())
            .map(|r| match r.eta() {
                Some(s) => format!("{} {} min", r.first(), s.div_ceil(60).max(1)),
                None => r.first().to_string(),
            })
            .collect();
        // the longest waits first; three named, the rest counted
        let mut coming = coming;
        let waits: Vec<u64> = recs.iter().filter(|r| !r.done()).map(|r| r.eta().unwrap_or(0)).collect();
        let mut order: Vec<usize> = (0..coming.len()).collect();
        order.sort_by_key(|i| std::cmp::Reverse(waits[*i]));
        coming = order.into_iter().map(|i| coming[i].clone()).collect();
        let more = coming.len().saturating_sub(3);
        coming.truncate(3);
        if more > 0 {
            coming.push(format!("{more} more"));
        }
        (!coming.is_empty()).then(|| format!("Still coming: {}", coming.join(", ")))
    }

    /// Guests' recordings in this show: how many are all here, of how many (none while there are
    /// none: nothing about them shows).
    pub(in crate::shell) fn guest_recordings_count(&self, cx: &App) -> Option<(usize, usize)> {
        let recs = self.guest_recs(cx);
        (!recs.is_empty()).then(|| (recs.iter().filter(|r| r.done()).count(), recs.len()))
    }

    /// Opens the overview of guests' recordings (from Record's menu, a guest's Inspector, the raw
    /// recording's card).
    pub(in crate::shell) fn open_guest_recordings(&mut self, cx: &mut Context<Self>) {
        self.guests_ui.overview = true;
        cx.notify();
    }

    /// One guest in the overview: who, what their recording is doing, how far, how long.
    fn overview_row(&self, r: &Rec, i: usize, storage: bool) -> Stateful<Div> {
        let look = &r.look;
        let u = look.facts.upload.clone();
        let f = look.uploaded().unwrap_or(0.0);
        let recording = look.facts.report.as_ref().is_some_and(|p| p.recording["state"].as_str() == Some("recording"));
        let to_storage = look.facts.report.as_ref().is_some_and(|p| p.upload["dest"].as_str() == Some("storage"));
        let left = u.as_ref().map_or(0, |u| u.total.saturating_sub(u.here));
        let words = match &u {
            Some(u) if u.complete => "All here".to_string(),
            Some(u) if to_storage && u.state == "done" => "In your storage · fetching to this Mac".into(),
            Some(u) if to_storage && u.state == "sending" => "To your storage".into(),
            Some(u) if to_storage && matches!(u.state.as_str(), "after" | "waiting") => {
                "To your storage, after the show".into()
            }
            Some(u) if look.route() == Route::Relayed && u.state != "sending" => {
                format!("Relayed · after the show · {}", size(left))
            }
            Some(u) if u.waiting_turn && !storage => "Next, when there's room".into(),
            Some(u) => match u.state.as_str() {
                "sending" => "Sending".into(),
                "paused" => "Paused for the call".into(),
                "after" | "waiting" if preset_of(&r.source) == Preset::Max => "After the show · Max quality".into(),
                "after" | "waiting" => "After the show".into(),
                _ => "Sending".into(),
            },
            None if recording => "Recording".into(),
            None => String::new(),
        };
        let right: AnyElement = match &u {
            Some(u) if u.complete => ui::icon("circle-check").size(px(14.)).text_color(tok::ok()).into_any_element(),
            Some(u) if u.state == "paused" => {
                ui::icon("pause").size(px(13.)).text_color(tok::text_tertiary()).into_any_element()
            }
            _ => div()
                .text_size(px(11.5))
                .font_family(crate::ui::MONO)
                .text_color(tok::text_secondary())
                .child(r.eta().map(|s| format!("{} min", s.div_ceil(60).max(1))).unwrap_or_default())
                .into_any_element(),
        };
        let done = u.as_ref().is_some_and(|u| u.complete);
        div()
            .id(("guest-rec-row", i))
            .flex()
            .items_center()
            .gap_2p5()
            .py_1p5()
            .child(avatar(&r.source.name, 24.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .child(
                        div()
                            .flex()
                            .items_baseline()
                            .gap_1p5()
                            .min_w_0()
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .max_w(px(190.))
                                    .truncate()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(r.source.name.clone()),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(11.5))
                                    .text_color(tok::text_tertiary())
                                    .child(words),
                            ),
                    )
                    .child(div().h(px(3.)).w_full().rounded_full().bg(tok::border_strong()).child(
                        div().h_full().w(relative(f)).rounded_full().bg(if done {
                            tok::ok()
                        } else {
                            tok::text_secondary()
                        }),
                    )),
            )
            .child(div().w(px(44.)).flex_none().flex().justify_end().child(right))
    }

    /// The overview of guests' recordings, under its toolbar button.
    pub(super) fn guest_recordings_overview(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.guests_ui.overview {
            return None;
        }
        let recs = self.guest_recs(cx);
        if recs.is_empty() {
            return None;
        }
        let here = recs.iter().filter(|r| r.done()).count();
        let storage = store::settings().dest() == store::Dest::R2 && super::storage_set();
        let after = self.guests_ui.recording.is_none() && recs.iter().any(|r| !r.done());
        let title = match (after, self.guests_still_coming(cx)) {
            (true, Some(t)) => t,
            _ => "Guests' recordings".into(),
        };
        let mut rows = div().flex().flex_col();
        for (i, r) in recs.iter().enumerate() {
            rows = rows.child(self.overview_row(r, i, storage));
        }
        // this Mac's download: the calls and the uploads now
        let calls: u32 = recs.iter().filter_map(|r| r.look.facts.stats.map(|s| s.kbps_in)).sum();
        let ups: u32 = recs.iter().filter_map(|r| r.look.facts.upload.as_ref().map(|u| u.kbps)).sum();
        let footer = if storage {
            let bucket = store::settings().bucket.unwrap_or_else(|| "R2".into());
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(ui::icon("cloud").size(px(13.)).text_color(tok::text_tertiary()))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(11.5))
                        .text_color(tok::text_secondary())
                        .child(format!("Your storage: {bucket} · this Mac fetches when it has room")),
                )
        } else {
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(ui::icon("download").size(px(13.)).text_color(tok::text_tertiary()))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(11.5))
                        .text_color(tok::text_secondary())
                        .child("This Mac's download: calls first, uploads take turns"),
                )
                .child(div().text_size(px(11.5)).font_family(crate::ui::MONO).text_color(tok::text_secondary()).child(
                    match service().upload_budget() {
                        // what uploads send, of what they may use (calls come first)
                        Some((_, budget)) => {
                            format!("{:.0} of {:.0} Mb/s", ups.min(budget) as f64 / 1000.0, budget as f64 / 1000.0)
                        }
                        None => format!("{:.0} Mb/s", (calls + ups) as f64 / 1000.0),
                    },
                ))
        };
        let at = self.guests_ui.chip.get();
        let (top, right) = match at {
            Some(b) => (f32::from(b.origin.y + b.size.height) + 6.0, None),
            None => (52.0, Some(14.0)),
        };
        let left = at.map(|b| (f32::from(b.origin.x + b.size.width) - 400.0).max(8.0));
        Some(
            div()
                .absolute()
                .inset_0()
                .occlude()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.guests_ui.overview = false;
                        cx.notify();
                    }),
                )
                .child(
                    div()
                        .id("guest-recordings-overview")
                        .absolute()
                        .top(px(top))
                        .when_some(left, |d, l| d.left(px(l)))
                        .when_some(right, |d, r| d.right(px(r)))
                        .w(px(400.))
                        .flex()
                        .flex_col()
                        .gap_2()
                        .p_4()
                        .rounded(px(12.))
                        .bg(tok::bg_panel())
                        .border_1()
                        .border_color(tok::border_strong())
                        .shadow_lg()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_size(px(13.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(title),
                                )
                                .when(!after, |d| {
                                    d.child(
                                        div()
                                            .text_size(px(11.5))
                                            .text_color(tok::text_tertiary())
                                            .child(format!("{here} of {} here", recs.len())),
                                    )
                                }),
                        )
                        .when(after, |d| {
                            d.child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(tok::text_secondary())
                                    .child("Their pages must stay open. Edit meanwhile; their files fill in."),
                            )
                        })
                        .child(rows)
                        .child(div().h(px(1.)).bg(tok::border()))
                        .child(footer),
                )
                .into_any_element(),
        )
    }

    /// Stopping the recording with guests' recordings still coming: who, about how long, Keep
    /// recording or Stop recording (nothing is lost either way).
    pub(super) fn guest_stop_warning_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.guests_ui.warning {
            return None;
        }
        let recs: Vec<Rec> = self.guest_recs(cx).into_iter().filter(|r| !r.done()).collect();
        let n = recs.len().max(1);
        let mut list = div().flex().flex_col().gap_1();
        for r in &recs {
            let relayed = r.look.route() == Route::Relayed;
            list = list.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().min_w_0().truncate().text_size(px(12.5)).child(if relayed {
                        format!("{}, through your relay", r.source.name)
                    } else {
                        r.source.name.clone()
                    }))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .font_family(crate::ui::MONO)
                            .text_color(tok::text_secondary())
                            .child(r.eta().map(about).unwrap_or_default()),
                    ),
            );
        }
        let close = |this: &mut Self, cx: &mut Context<Self>| {
            this.guests_ui.warning = false;
            cx.notify();
        };
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .justify_center()
                .items_start()
                .pt(px(120.))
                .bg(tok::scrim())
                .occlude()
                .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, _, cx| close(this, cx)))
                .child(
                    div()
                        .id("guest-stop-warning")
                        .w(px(400.))
                        .flex()
                        .flex_col()
                        .gap_3()
                        .p_4()
                        .rounded(px(12.))
                        .bg(tok::bg_panel())
                        .border_1()
                        .border_color(tok::border_strong())
                        .shadow_lg()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(ui::icon("upload").size(px(15.)).text_color(tok::text()))
                                .child(div().text_size(px(14.)).font_weight(FontWeight::SEMIBOLD).child(if n == 1 {
                                    "A guest is still sending".to_string()
                                } else {
                                    format!("{n} guests are still sending")
                                })),
                        )
                        .child(list)
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(tok::text_secondary())
                                .child("Their pages must stay open. The recording opens now and fills in."),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_end()
                                .gap_2()
                                .child(
                                    Button::new("guest-keep-recording")
                                        .label("Keep recording")
                                        .small()
                                        .ghost()
                                        .on_click(cx.listener(move |this, _, _, cx| close(this, cx))),
                                )
                                .child(
                                    Button::new("guest-stop-recording")
                                        .label("Stop recording")
                                        .small()
                                        .primary()
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            close(this, cx);
                                            this.record_click(cx);
                                        })),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }
}
